use super::{CASES, Harness, bounds};
use crate::{Message, Session, actions::Overlay, search::Mode};
use gpui::{EntityInputHandler, KeyDownEvent, Keystroke, MouseButton, point, px};
use std::time::Duration;

fn open_plan() -> Message {
    Message::Tool {
        title: "Plan".into(),
        body: "[>] Review".into(),
        info: None,
        expanded: false,
    }
}

fn show_plan_popup(h: &mut Harness, pinned: bool) {
    let trigger = bounds("header-plan").unwrap().center();
    h.window.simulate_mouse_move(trigger);
    h.draw();
    if pinned {
        h.window.simulate_click(trigger, MouseButton::Left);
    } else {
        h.app.advance_clock(Duration::from_millis(220));
    }
    h.draw();
    assert!(bounds("header-popup").is_ok());
}

fn repeat_escape(h: &mut Harness) {
    h.window.simulate_event(KeyDownEvent {
        keystroke: Keystroke::parse("escape").unwrap(),
        is_held: true,
        prefer_character_input: false,
    });
    h.draw();
}

#[test]
fn held_escape_after_header_dismissal_does_not_stop_the_running_conversation() {
    let mut h = Harness::new(
        true,
        true,
        1120.,
        820.,
        vec![Message::User("Review".into()), open_plan()],
    );
    h.update(|app, window, cx| {
        app.sessions[0].running = true;
        app.composer.focus(window, cx);
        app.composer.simulate_preedit("候选", window, cx);
        cx.notify();
    });
    h.draw();
    show_plan_popup(&mut h, false);
    h.read(|app, cx| assert!(app.composer.is_composing(cx)));
    h.window.simulate_keystroke("escape");
    h.draw();
    assert!(bounds("header-popup").is_ok());
    h.read(|app, cx| {
        assert!(!app.composer.is_composing(cx));
        assert_eq!(app.composer.value(cx), "候选");
    });
    h.window.simulate_keystroke("escape");
    h.draw();
    assert!(bounds("header-popup").is_err());
    repeat_escape(&mut h);
    h.update(|app, window, cx| {
        assert!(app.composer.editor_focused(window, cx));
        assert!(app.sessions[0].running);
        assert_eq!(app.composer.value(cx), "候选");
    });
    h.window.simulate_keystroke("escape");
    h.draw();
    h.read(|app, _| assert!(!app.sessions[0].running));
}

#[test]
fn escape_finishes_preedit_then_dismisses_the_header_before_conversation_find() {
    for pinned in [false, true] {
        let mut h = Harness::new(
            true,
            pinned,
            1120.,
            820.,
            vec![Message::User("查找".into()), open_plan()],
        );
        h.update(|app, _, cx| {
            app.sessions[0].running = true;
            cx.notify();
        });
        h.draw();
        h.window.simulate_keystroke("ctrl-f");
        h.draw();
        h.window.simulate_input("查");
        h.draw();
        show_plan_popup(&mut h, pinned);
        if pinned {
            h.update(|app, window, cx| app.composer.focus(window, cx));
            h.draw();
            h.update(|app, window, cx| assert!(!app.thread_find_input_focused(window, cx)));
        } else {
            h.update(|app, window, cx| {
                assert!(app.thread_find_input_focused(window, cx));
                app.thread_find_input().unwrap().update(cx, |state, cx| {
                    state.replace_and_mark_text_in_range(None, "找", Some(1..1), window, cx);
                });
            });
            h.draw();
            h.window.simulate_keystroke("escape");
            h.draw();
            assert!(bounds("header-popup").is_ok());
            h.read(|app, cx| assert!(!app.thread_find_input().unwrap().read(cx).is_composing()));
        }
        h.window.simulate_keystroke("escape");
        h.draw();
        assert!(bounds("header-popup").is_err());
        repeat_escape(&mut h);
        h.update(|app, window, cx| {
            let input = app.thread_find_input().unwrap().read(cx);
            assert_eq!(input.value().as_ref(), if pinned { "查" } else { "查找" });
            assert_eq!(app.thread_find_input_focused(window, cx), !pinned);
            assert_eq!(app.thread.find.outline_hits(0, 0..1), Some((1, true)));
        });
        h.window.simulate_keystroke("escape");
        h.draw();
        h.read(|app, _| {
            assert!(!app.is_thread_find_open());
            assert!(app.sessions[0].running);
        });
    }
}

fn waiting_review() -> Harness {
    let mut h = Harness::new(
        false,
        false,
        1120.,
        860.,
        vec![
            Message::User("Review".into()),
            open_plan(),
            Message::Permission {
                title: "Edit".into(),
                detail: "example.rs".into(),
                approved: None,
            },
        ],
    );
    h.update(|app, window, cx| app.composer.focus(window, cx));
    h.draw();
    h
}

#[test]
fn escape_in_an_empty_composer_closes_find_before_answering_a_waiting_review() {
    let mut h = waiting_review();
    h.window.simulate_keystroke("ctrl-f");
    h.draw();
    h.window.simulate_input("review");
    h.draw();
    h.update(|app, window, cx| {
        assert!(app.thread_find_input_focused(window, cx));
        app.composer.focus(window, cx);
    });
    h.draw();
    show_plan_popup(&mut h, false);
    h.window.simulate_keystroke("escape");
    h.draw();
    assert!(bounds("header-popup").is_err());
    repeat_escape(&mut h);
    h.update(|app, window, cx| {
        assert!(app.composer.editor_focused(window, cx));
        assert!(app.composer.value(cx).is_empty());
        assert_eq!(
            app.thread_find_input().unwrap().read(cx).value().as_ref(),
            "review"
        );
        assert!(app.sessions[0].messages[2].pending());
    });
    h.window.simulate_keystroke("escape");
    h.draw();
    assert!(bounds("thread-inpage-find-bar").is_err());
    repeat_escape(&mut h);
    h.update(|app, window, cx| {
        assert!(app.composer.editor_focused(window, cx));
        assert!(app.sessions[0].waiting && app.sessions[0].messages[2].pending());
    });
    h.window.simulate_keystroke("escape");
    h.draw();
    h.read(|app, _| {
        assert!(matches!(
            app.sessions[0].messages[2],
            Message::Permission {
                approved: Some(false),
                ..
            }
        ));
    });
}

#[test]
fn escape_dismisses_a_hovered_plan_before_rejecting_a_visible_review() {
    let mut h = waiting_review();
    show_plan_popup(&mut h, false);
    h.window.simulate_keystroke("escape");
    h.draw();
    assert!(bounds("header-popup").is_err());
    h.update(|app, window, cx| {
        assert!(app.composer.editor_focused(window, cx));
        assert!(app.sessions[0].messages[2].pending());
        assert!(app.sessions[0].waiting);
    });
    h.window.simulate_keystroke("escape");
    h.draw();
    h.read(|app, _| {
        assert!(matches!(
            app.sessions[0].messages[2],
            Message::Permission {
                approved: Some(false),
                ..
            }
        ));
        assert!(!app.sessions[0].waiting);
    });
}

#[test]
fn split_find_tracks_only_the_focused_thread_and_moves_one_match_per_key() {
    for (zh, dark) in [(true, true), (false, false)] {
        let word = if zh { "查" } else { "match" };
        let mut h = Harness::new(zh, dark, 1380., 860., vec![Message::User(word.into())]);
        h.update(|app, window, cx| {
            app.theme.ui = 16.;
            app.sessions.push(Session::new(
                "sample".into(),
                "Second",
                "CodexMark",
                vec![Message::User(word.into()), Message::Assistant(word.into())],
            ));
            app.open_session_in_split(1, true, window, cx);
            app.composer.set_value("draft".into(), window, cx);
        });
        h.draw();
        h.window.simulate_keystroke("ctrl-f");
        h.draw();
        let bar = bounds("thread-inpage-find-bar").unwrap();
        h.update(|app, window, cx| {
            assert_eq!(app.active, 1);
            assert!(app.overlay.is_none() && app.split.is_split());
            assert!(app.thread_find_input_focused(window, cx));
            let top = app.sessions[0].list.viewport_bounds();
            let bottom = app.sessions[1].list.viewport_bounds();
            assert!(bar.top() >= bottom.top() && bar.bottom() <= bottom.bottom());
            assert!(bar.top() > top.bottom());
            assert_eq!(bar.size.height, px(36.));
            assert!(bar.size.width > px(400.));
        });
        h.window.simulate_input(word);
        h.draw();
        for (key, active) in [("", 1), ("enter", 0), ("shift-enter", 1)] {
            if !key.is_empty() {
                h.window.simulate_keystroke(key);
                h.draw();
            }
            h.update(|app, window, cx| {
                assert!(app.thread_find_input_focused(window, cx));
                assert_eq!(app.thread.find.outline_hits(0, 0..1), None);
                for i in 0..2 {
                    assert_eq!(
                        app.thread.find.outline_hits(1, i..i + 1),
                        Some((1, i == active)),
                        "{key}"
                    );
                }
                assert_eq!(app.composer.value(cx), "draft");
            });
        }
        h.window.simulate_keystroke("escape");
        h.draw();
        assert!(bounds("thread-inpage-find-bar").is_err());
        h.read(|app, cx| {
            assert_eq!(app.active, 1);
            assert!(app.split.is_split() && !app.is_thread_find_open());
            assert_eq!(app.thread.find.outline_hits(1, 0..2), None);
            assert_eq!(app.composer.value(cx), "draft");
        });
        h.window.simulate_keystroke("ctrl-w");
        h.draw();
        h.read(|app, _| {
            assert_eq!(app.active, 0);
            assert!(!app.split.is_split());
        });
    }
}

#[test]
fn thread_find_keeps_preedit_out_of_results_and_confirms_it_before_navigation() {
    for key in ["enter", "escape"] {
        let mut h = Harness::new(
            true,
            false,
            980.,
            720.,
            vec![
                Message::User("查找".into()),
                Message::Assistant("查找".into()),
                Message::User("查询".into()),
            ],
        );
        h.update(|app, window, cx| app.open_thread_find(window, cx));
        h.draw();
        h.window.simulate_input("查");
        h.draw();
        h.update(|app, window, cx| {
            app.thread_find_input().unwrap().update(cx, |state, cx| {
                state.replace_and_mark_text_in_range(None, "找", Some(1..1), window, cx);
            });
            cx.notify();
        });
        h.draw();
        h.read(|app, cx| {
            assert!(app.thread_find_input().unwrap().read(cx).is_composing());
            assert_eq!(app.thread.find.outline_hits(0, 2..3), Some((1, true)));
        });
        // The Windows adapter sends a physical Enter without a key character.
        h.window.simulate_event(KeyDownEvent {
            keystroke: Keystroke {
                key_char: None,
                ..Keystroke::parse(key).unwrap()
            },
            is_held: false,
            prefer_character_input: false,
        });
        h.draw();
        h.update(|app, window, cx| {
            assert!(app.thread_find_input_focused(window, cx));
            let input = app.thread_find_input().unwrap().read(cx);
            assert!(!input.is_composing());
            assert_eq!(input.value().as_ref(), "查找");
            assert_eq!(app.thread.find.outline_hits(0, 2..3), Some((0, false)));
            assert_eq!(app.thread.find.outline_hits(0, 1..2), Some((1, true)));
        });
        h.window.simulate_keystroke("enter");
        h.draw();
        h.read(|app, _| assert_eq!(app.thread.find.outline_hits(0, 0..1), Some((1, true))));
    }
}

#[test]
fn global_search_keeps_focus_while_changing_scope_and_clears_before_dismissing() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![Message::User("Question".into())],
        );
        h.update(|app, window, cx| {
            app.theme.ui = 16.;
            app.begin_search(Mode::Global, window, cx);
        });
        h.draw();
        let header = bounds("global-search-dialog").unwrap();
        let scale = 16. / 13.;
        assert!((header.size.width.as_f32() - (width - 32.).min(600. * scale)).abs() <= 1.);
        assert!((header.size.height.as_f32() - 48. * scale).abs() <= 1.);
        let tab = bounds("global-scope-1").unwrap();
        h.window.simulate_click(tab.center(), MouseButton::Left);
        h.draw();
        assert!(bounds("global-scope-active-1").is_ok());
        let archived = bounds("global-search-archived").unwrap();
        h.window
            .simulate_click(archived.center(), MouseButton::Left);
        h.draw();
        h.window.simulate_input("Test");
        h.draw();
        assert!(bounds("global-search-clear").is_ok());
        assert!(bounds("global-selected-item").is_ok());
        h.window.simulate_keystroke("tab");
        h.draw();
        assert!(bounds("global-scope-active-2").is_ok());
        assert!(bounds("global-search-archived").is_err());
        h.window.simulate_keystroke("shift-tab");
        h.draw();
        assert!(bounds("global-scope-active-1").is_ok());
        assert!(bounds("global-search-archived").is_ok());
        h.window.simulate_keystroke("escape");
        h.draw();
        assert!(bounds("global-search-clear").is_err());
        assert!(bounds("global-search-dialog").is_ok());
        h.window.simulate_keystroke("escape");
        h.draw();
        h.window.simulate_input("draft");
        h.read(|app, cx| {
            assert!(app.overlay.is_none());
            assert_eq!(app.composer.value(cx), "draft");
        });
    }
}

#[test]
fn global_search_enter_follows_a_reordered_result_and_skips_a_lost_one_once() {
    for (zh, dark, width, remove) in [(false, false, 1380., false), (true, true, 680., true)] {
        let mut h = Harness::new(zh, dark, width, 640., vec![Message::User("Start".into())]);
        h.update(|app, window, cx| {
            for title in ["Choice A", "Choice B"] {
                app.sessions.push(Session::new(
                    "sample".into(),
                    title,
                    "CodexMark",
                    vec![Message::User(title.into())],
                ));
            }
            app.begin_search(Mode::Global, window, cx);
        });
        h.draw();
        h.window.simulate_keystroke("tab");
        h.draw();
        h.window.simulate_input("Choice");
        h.draw();
        h.window.simulate_keystroke("down");
        h.draw();
        h.update(|app, _, cx| {
            if remove {
                app.sessions[2].archived = true;
            } else {
                app.sessions[2].pinned = true;
            }
            cx.notify();
        });
        h.draw();
        h.window.simulate_keystroke("enter");
        h.draw();
        if remove {
            h.read(|app, _| {
                assert_eq!(app.active, 0);
                assert_eq!(app.overlay, Some(Overlay::Find(Mode::Global)));
            });
            h.window.simulate_keystroke("enter");
            h.draw();
        }
        h.read(|app, _| assert_eq!(app.active, if remove { 1 } else { 2 }));
    }
}

#[test]
fn repeated_ctrl_f_in_the_search_dialog_selects_the_current_query() {
    use gpui::AppContext as _;
    use gpui_component::WindowExt as _;

    let mut h = Harness::new(true, true, 680., 640., vec![Message::User("查找".into())]);
    // focused_input reads Root, which Harness::update already holds mutably.
    let focused_query = |h: &mut Harness| {
        let handle = h.window.handle().into();
        h.app.update(|cx| {
            cx.update_window(handle, |_, window, cx| {
                window.focused_input(cx).unwrap().value(cx)
            })
            .unwrap()
        })
    };
    h.update(|app, window, cx| app.begin_search(Mode::Global, window, cx));
    h.draw();
    h.window.simulate_keystroke("ctrl-f");
    h.draw();
    h.window.simulate_input("first");
    h.draw();
    h.window.simulate_keystroke("ctrl-f");
    h.draw();
    assert_eq!(focused_query(&mut h).as_str(), "first");
    h.window.simulate_input("second");
    h.draw();
    h.read(|app, _| assert_eq!(app.overlay, Some(Overlay::Find(Mode::Find))));
    assert_eq!(focused_query(&mut h).as_str(), "second");
}

#[test]
fn outline_clear_stays_in_the_filter_and_close_returns_to_the_composer() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            (0..48)
                .map(|i| Message::User(format!("Prompt {i}")))
                .collect(),
        );
        h.update(|app, window, cx| {
            app.theme.ui = 16.;
            app.begin_search(Mode::Outline, window, cx);
        });
        h.draw();
        let header = bounds("outline-dialog").unwrap();
        assert!((header.size.height.as_f32() - 42. * 16. / 13.).abs() <= 1.);
        assert!(header.left() >= px(16.) && header.right() <= px(width - 16.));
        h.window.simulate_input("prompt");
        h.draw();
        let clear = bounds("outline-filter-clear").unwrap();
        h.window.simulate_click(clear.center(), MouseButton::Left);
        h.draw();
        assert!(bounds("outline-filter-clear").is_err());
        h.window.simulate_input("47");
        h.draw();
        assert!(bounds("outline-filter-clear").is_ok());
        let close = bounds("outline-filter-close").unwrap();
        h.window.simulate_click(close.center(), MouseButton::Left);
        h.draw();
        h.window.simulate_input("next");
        h.read(|app, cx| {
            assert!(app.overlay.is_none());
            assert_eq!(app.composer.value(cx), "next");
        });
    }
}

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
