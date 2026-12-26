use super::{CASES, Harness, bounds};
use crate::{Message, Session, composer::ComposerMenu};
use gpui::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, point, px};

#[test]
fn cache_notice_keeps_both_actions_inline_and_distinguishes_dismiss_from_disable() {
    use crate::session::PromptCacheExpiry;

    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![Message::User("Earlier".into())],
        );
        let (mut fixture, _requests) = super::host::Host::fixture();
        fixture.ready = true;
        let cache = PromptCacheExpiry {
            used: 21_000,
            last_request_at: 1_000,
            expires_at: 301_000,
            estimate: true,
        };
        h.update(|app, window, cx| {
            app.demo = false;
            app.host = Some(fixture);
            app.live = Some(Default::default());
            app.settings.usage_local_scan = false;
            app.settings.prompt_cache_notices = true;
            app.sessions[0]
                .live
                .bind_test_hierarchy("cached", None, true);
            app.sessions[0].host_info.cache_expiry = Some(cache);
            app.composer.set_value("Continue".into(), window, cx);
            cx.notify();
        });
        h.draw();
        let notice = bounds("cache-expiry-notice").unwrap();
        let text = bounds("cache-expiry-text").unwrap();
        let disable = bounds("cache-expiry-disable").unwrap();
        let dismiss = bounds("cache-expiry-dismiss").unwrap();
        assert!(notice.size.height <= px(32.));
        assert!(text.right() <= disable.left() && disable.right() <= dismiss.left());
        for rect in [text, disable, dismiss] {
            assert!(notice.contains(&rect.center()));
            assert!((rect.center().y - notice.center().y).abs() <= px(1.));
        }
        h.window.simulate_click(dismiss.center(), MouseButton::Left);
        h.draw();
        assert!(bounds("cache-expiry-notice").is_err());
        h.read(|app, _| assert!(app.settings.prompt_cache_notices));

        h.update(|app, _, cx| {
            app.sessions[0].host_info.cache_expiry = Some(PromptCacheExpiry {
                last_request_at: 302_000,
                expires_at: 602_000,
                estimate: false,
                ..cache
            });
            cx.notify();
        });
        h.draw();
        let disable = bounds("cache-expiry-disable").unwrap();
        h.window.simulate_click(disable.center(), MouseButton::Left);
        h.draw();
        assert!(bounds("cache-expiry-notice").is_err());
        h.read(|app, cx| {
            assert!(!app.settings.prompt_cache_notices);
            assert_eq!(app.composer.value(cx), "Continue");
        });
    }
}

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
fn prompt_drag_batches_motion_and_release_wins_over_a_queued_frame() {
    use std::{cell::Cell, rc::Rc};
    let mut h = Harness::new(
        true,
        false,
        1380.,
        860.,
        vec![Message::User("Review".into())],
    );
    let edge = bounds("composer-resize").unwrap().center();
    h.window.simulate_mouse_move(edge);
    h.window.simulate_mouse_down(edge, MouseButton::Left);
    h.window
        .update(|_, window, cx| window.simulate_next_frame(cx));
    h.draw();
    let updates = Rc::new(Cell::new(0));
    let _watch = h.update(|_, _, cx| {
        let updates = updates.clone();
        cx.observe(&cx.entity(), move |_, _, _| updates.set(updates.get() + 1))
    });
    let move_to = |h: &mut Harness, up| {
        h.window.simulate_event(MouseMoveEvent {
            position: point(edge.x, edge.y - px(up)),
            pressed_button: Some(MouseButton::Left),
            modifiers: Default::default(),
        });
    };
    for up in 1..=64 {
        move_to(&mut h, up as f32);
    }
    assert_eq!(updates.get(), 0);
    h.window
        .update(|_, window, cx| window.simulate_next_frame(cx));
    assert_eq!(updates.get(), 1);
    h.draw();
    let at = |up| (bounds("composer-resize").unwrap().center().y - (edge.y - px(up))).abs();
    assert!(at(64.) <= px(1.));
    move_to(&mut h, 80.);
    h.window
        .simulate_mouse_up(point(edge.x, edge.y - px(44.)), MouseButton::Left);
    h.window
        .update(|_, window, cx| window.simulate_next_frame(cx));
    h.draw();
    assert!(at(44.) <= px(1.));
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
        for up in [2., 6., 76., 48.] {
            h.window.simulate_event(MouseMoveEvent {
                position: point(edge.x, edge.y - px(up)),
                pressed_button: Some(MouseButton::Left),
                modifiers: Default::default(),
            });
            h.window
                .update(|_, window, cx| window.simulate_next_frame(cx));
            h.draw();
            let y = bounds("composer-resize").unwrap().center().y;
            assert!(
                (y - (edge.y - px(up))).abs() <= px(1.),
                "{edge:?} {up} {y:?}"
            );
            h.read(|_, cx| assert!(!cx.has_active_drag()));
        }
        // Release may be ahead of the last delivered movement.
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
