use super::{CASES, Harness, bounds};
use crate::{Message, actions::Overlay, search::Mode};
use gpui::{MouseButton, point, px};
use std::time::Duration;

#[test]
fn hover_list_keeps_the_pointed_turn_and_selects_its_first_find_hit() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![
                Message::User("First question".into()),
                Message::Assistant("Only the answer contains the token.".into()),
                Message::User("Second question".into()),
                Message::Assistant("Another token.".into()),
                Message::User("Third question".into()),
                Message::Assistant("Closing reply.".into()),
            ],
        );
        h.update(|app, window, cx| app.open_thread_find(window, cx));
        h.draw();
        h.window.simulate_input("token");
        h.draw();
        h.read(|app, _| {
            assert_eq!(app.thread.find.outline_hits(0, 1..2), Some((1, false)));
            assert_eq!(app.thread.find.outline_hits(0, 3..4), Some((1, true)));
        });
        let rail = bounds("outline-rail").unwrap();
        let first = point(rail.center().x, rail.top() + px(2.5));
        h.window.simulate_mouse_move(first);
        h.draw();
        h.app.advance_clock(Duration::from_millis(100));
        h.draw();
        assert!(bounds("outline-popup").is_err());
        h.app.advance_clock(Duration::from_millis(75));
        h.draw();
        let popup = bounds("outline-popup").unwrap();
        let across = point(popup.center().x, first.y);
        h.window.simulate_mouse_move(across);
        h.draw();
        h.app.advance_clock(Duration::from_millis(240));
        h.draw();
        assert!(bounds("outline-popup").is_ok());
        h.window.simulate_click(across, MouseButton::Left);
        h.draw();
        h.update(|app, window, cx| {
            assert_eq!(app.thread.find.outline_hits(0, 1..2), Some((1, true)));
            assert_eq!(app.thread.find.outline_hits(0, 3..4), Some((1, false)));
            assert!(app.thread_find_input_focused(window, cx));
        });
    }
}

#[test]
fn shortcut_filters_the_outline_and_jumps_to_a_loaded_prompt() {
    for (zh, dark, width, height) in CASES {
        let mut messages = vec![Message::User("Unique prompt".into())];
        messages.extend((1..60).map(|i| Message::User(format!("Prompt {i}"))));
        let mut h = Harness::new(zh, dark, width, height, messages);
        h.update(|app, window, cx| app.composer.focus(window, cx));
        h.draw();
        h.window.simulate_keystroke("ctrl-shift-j");
        h.draw();
        h.read(|app, _| assert!(app.overlay == Some(Overlay::Find(Mode::Outline))));
        h.window.simulate_input("unique");
        h.draw();
        h.window.simulate_keystroke("enter");
        h.draw();
        h.read(|app, _| {
            assert!(app.overlay.is_none());
            assert_eq!(app.sessions[0].list.logical_scroll_top().item_ix, 0);
            assert!(!app.sessions[0].list.is_following_tail());
        });
    }
}

#[test]
fn a_turn_can_jump_to_a_reply_that_matched_after_the_previous_frame() {
    let mut h = Harness::new(
        false,
        true,
        1200.,
        780.,
        vec![
            Message::User("First question".into()),
            Message::Assistant("token".into()),
            Message::User("Second question".into()),
            Message::Assistant("Answer in progress".into()),
        ],
    );
    h.update(|app, window, cx| app.open_thread_find(window, cx));
    h.draw();
    h.window.simulate_input("token");
    h.draw();
    h.update(|app, window, cx| {
        assert_eq!(app.thread.find.outline_hits(0, 2..4), Some((0, false)));
        let session = &mut app.sessions[0];
        session.invalidate_messages(3);
        session.messages[3] = Message::Assistant("Found the token".into());
        app.thread.changed(0, 3, 0);
        app.reveal_outline_turn(0, 2..4, window, cx);
        assert_eq!(app.thread.find.outline_hits(0, 2..4), Some((1, true)));
        assert!(app.thread_find_input_focused(window, cx));
    });
}
