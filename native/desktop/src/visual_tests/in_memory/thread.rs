//! Exercise the thread's real list rows, handlers and label transitions.
use super::{CASES, Harness, Message, MouseButton, bounds, px, size};

#[test]
fn thread_link_menu_keeps_only_copy_available_for_files_without_a_workspace() {
    let file = "C:/notes/readme.txt:8";
    let mut h = Harness::new(
        false,
        true,
        680.,
        640.,
        vec![Message::Assistant(format!("[Notes]({file})"))],
    );
    h.update(|app, _, cx| {
        app.sessions[0].project.clear();
        cx.notify();
    });
    h.draw();
    let point = h.read(|app, _| app.thread.visible_link(file)).unwrap();
    h.window.simulate_click(point, MouseButton::Right);
    h.draw();
    for id in ["link-menu-open", "link-menu-reveal"] {
        h.window
            .simulate_click(bounds(id).unwrap().center(), MouseButton::Left);
        h.draw();
        assert!(h.read(|app, _| app.links.showing()));
    }
    h.window.simulate_keystroke("down");
    h.window.simulate_keystroke("enter");
    h.draw();
    h.read(|app, cx| {
        assert!(!app.links.showing());
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().as_deref(),
            Some(r"C:\notes\readme.txt")
        );
    });
}

#[test]
fn thread_link_menu_copies_the_clicked_target_and_visible_label() {
    let address = "https://example.org/a(b)?view=full#read";
    let file = "file:///C:/demo/my%20guide.md#L4";
    let reply = format!("[Guide]({file}) · [Docs **for** `Rust`]({address})");
    let mut h = Harness::new(true, false, 680., 640., vec![Message::Assistant(reply)]);
    h.update(|app, _, cx| {
        app.sessions[0].project = "C:/demo".into();
        cx.notify();
    });
    h.draw();
    for (link, item, expected) in [
        (file, "link-menu-path", r"C:\demo\my guide.md"),
        (address, "link-menu-copy", address),
        (
            address,
            "link-menu-markdown",
            r"[Docs for Rust](https://example.org/a\(b\)?view=full#read)",
        ),
    ] {
        let point = h.read(|app, _| app.thread.visible_link(link)).unwrap();
        h.window.simulate_click(point, MouseButton::Right);
        h.draw();
        h.window
            .simulate_click(bounds(item).unwrap().center(), MouseButton::Left);
        h.draw();
        h.read(|app, cx| {
            assert!(!app.links.showing());
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().as_deref(),
                Some(expected)
            );
        });
    }
}

#[test]
fn chat_math_fraction_paints_a_rule_and_copies_the_selected_tex() {
    let latex = "\\frac{\\text{first\nline}}{c}";
    let mut h = Harness::new(
        true,
        true,
        680.,
        640.,
        vec![Message::Assistant(format!("$$\n{latex}\n$$"))],
    );
    let formula = bounds("math-display").unwrap();
    h.window.update(|_, window, _| {
        let area = formula.scale(window.scale_factor());
        assert!(window.painted_quads().iter().any(|quad| {
            area.contains(&quad.bounds.center())
                && quad.bounds.size.width > area.size.width * 0.8
                && quad.bounds.size.height < area.size.height * 0.1
        }));
    });
    let start = gpui::point(formula.left() + px(1.), formula.center().y);
    let end = gpui::point(formula.right() - px(1.), formula.center().y);
    h.window.simulate_mouse_down(start, MouseButton::Left);
    h.window.simulate_event(gpui::MouseMoveEvent {
        position: end,
        pressed_button: Some(MouseButton::Left),
        modifiers: Default::default(),
    });
    h.window.simulate_mouse_up(end, MouseButton::Left);
    h.draw();
    h.update(|app, _, cx| {
        assert!(app.copy_thread_selection(cx));
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().as_deref(),
            Some(latex)
        );
    });
}

#[test]
fn chat_math_and_svg_paint_in_prose_and_keep_source_available() {
    let svg = r#"<svg width="100%" viewBox="0 0 600 220"><path d="M10 10L590 180" stroke="currentColor"/></svg>"#;
    for (zh, dark, width, height) in CASES {
        let reply =
            format!("A `code` \\(\\omega=0\\) 处，\n\\[\n2\\omega_c<B\n\\]\n\n```svg\n{svg}\n```");
        let mut h = Harness::new(zh, dark, width, height, vec![Message::Assistant(reply)]);
        h.draw();
        let inline = bounds("math-inline").unwrap();
        let display = bounds("math-display").unwrap();
        let graphic = bounds("svg-preview").unwrap();
        assert!(inline.size.width > px(0.) && display.size.width > inline.size.width);
        assert!(inline.bottom() <= display.top() && display.bottom() <= graphic.top());
        assert!((graphic.size.height - graphic.size.width * (220. / 600.)).abs() < px(2.));
        assert!(!h.read(|app, _| app.thread.painted_in_thread("<path")));
        h.window
            .simulate_click(bounds("code-copy").unwrap().center(), MouseButton::Left);
        h.read(|_, cx| {
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().unwrap().trim(),
                svg
            )
        });
        h.window.simulate_click(
            bounds("mermaid-source-toggle").unwrap().center(),
            MouseButton::Left,
        );
        h.draw();
        assert!(h.read(|app, _| app.thread.painted_in_thread("<path")));
        assert!(bounds("svg-preview").is_err());
    }
}

#[test]
fn typing_keeps_the_visible_reply_and_paused_scroll_position() {
    for (zh, dark, width, height) in CASES {
        let reply: String = (0..60)
            .map(|ix| format!("## Section {ix:03}\n\nRead **item {ix}** and `inline code`.\n\n"))
            .collect();
        let mut h = Harness::new(zh, dark, width, height, vec![Message::Assistant(reply)]);
        let list = h.update(|app, window, cx| {
            app.composer.focus(window, cx);
            let list = app.sessions[0].list.clone();
            list.pause_following_tail();
            list.scroll_to(gpui::ListOffset::default());
            cx.notify();
            list
        });
        h.draw();
        let anchor = list.logical_scroll_top();
        let draft = "nativeinputduringstream";
        for (ix, key) in draft.chars().enumerate() {
            crate::visual_tests::timing::key(ix + 1);
            h.window.simulate_keystroke(&key.to_string());
            h.app.run_until_parked();
            assert!(crate::visual_tests::timing::complete());
            assert_eq!(list.logical_scroll_top(), anchor);
            h.read(|app, cx| {
                assert_eq!(app.composer.value(cx), &draft[..=ix]);
                assert!(app.thread.painted_in_thread("Section 000"));
            });
        }
        eprintln!(
            "Typing {width} {zh} {dark} {}",
            crate::visual_tests::timing::take()
        );

        // A scroll and an edit can invalidate the same frame in either order.
        h.update(|app, _, cx| {
            list.scroll_to_end();
            app.redraw_chat(cx);
            app.redraw_composer(cx);
        });
        h.read(|app, _| assert!(app.thread.painted_in_thread("Section 059")));
        h.window.simulate_input("abc");
        h.update(|app, _, cx| {
            list.pause_following_tail();
            list.scroll_to(anchor);
            app.redraw_composer(cx);
            app.redraw_chat(cx);
        });
        h.read(|app, _| assert!(app.thread.painted_in_thread("Section 000")));
    }
}

#[test]
fn long_markdown_scroll_preserves_height_and_visible_text() {
    let mut reply = String::new();
    for ix in 0..100 {
        reply.push_str(&format!(
            "## Section {ix:03}\n\nRead **item {ix}** with `inline code` and [a link](https://example.org).\n\n\
             | Key | Value |\n| --- | --- |\n| Index | {ix} |\n\n\
             ```rust\nlet n = {ix};\n```\n\n"
        ));
    }
    reply.push_str("End of the long reply.");
    let mut h = Harness::new(false, true, 1100., 720., vec![Message::Assistant(reply)]);
    let list = h.read(|app, _| app.sessions[0].list.clone());
    let scroll = |h: &mut Harness, offset| {
        h.update(|_, _, cx| {
            list.pause_following_tail();
            list.scroll_to(gpui::ListOffset {
                item_ix: 0,
                offset_in_item: offset,
            });
            cx.notify();
        });
        h.draw();
        list.bounds_for_item(0).unwrap().size.height
    };
    let height = scroll(&mut h, px(0.));
    assert!(height > list.viewport_bounds().size.height * 10.);
    h.read(|app, _| assert!(app.thread.painted_in_thread("Section 000")));
    let start = std::time::Instant::now();
    for pos in [1., 2., 5., 8., 3., 9., 4., 2., 1., 0.] {
        let measured = scroll(&mut h, height * (pos / 10.));
        assert!(
            (measured - height).abs() <= px(1.),
            "{measured:?} vs {height:?}"
        );
        h.read(|app, _| assert!(app.thread.painted_in_thread("Section ")));
    }
    eprintln!("10 long Markdown scrolls: {:?}", start.elapsed());
    h.read(|app, _| assert!(app.thread.painted_in_thread("Section 000")));
    h.update(|app, _, cx| app.jump_thread_to_bottom(cx));
    h.draw();
    h.read(|app, _| assert!(app.thread.painted_in_thread("End of the long reply.")));
}

#[test]
fn reading_a_live_reply_preserves_the_anchor_across_appends_and_jump_to_latest() {
    let mut h = Harness::new(true, false, 1160., 760., Vec::new());
    let (_requests, epoch) = super::thread_images::connect(
        &mut h,
        serde_json::json!([{"kind":"user", "text":"Review"}]),
    );
    let text: String = (0..100)
        .map(|i| format!("## Section {i:03}\n\nRead **item {i}**.\n\n"))
        .collect();
    let mut bytes = text.len();
    let info = serde_json::json!({"status":"running", "model":"Codex", "title":"Review"});
    let list = h.update(|app, window, cx| {
        app.fixture_update(
            serde_json::json!({
                "op":"thread", "id":0, "epoch":epoch, "from":1,
                "messages":[{"kind":"assistant", "anchor":"a", "text":text}],
                "info":info, "running":true, "more":false, "queue":[], "paused":false
            }),
            window,
            cx,
        );
        app.sessions[0].list.clone()
    });
    h.draw();
    let height = list.bounds_for_item(1).unwrap().size.height;
    h.update(|_, _, cx| {
        list.pause_following_tail();
        list.scroll_to(gpui::ListOffset {
            item_ix: 1,
            offset_in_item: height * 0.45,
        });
        cx.notify();
    });
    h.draw();
    let top = list.logical_scroll_top();
    let heading = h.read(|app, _| {
        (0..100)
            .map(|i| format!("Section {i:03}"))
            .find(|label| app.thread.painted_in_thread(label))
            .unwrap()
    });
    for delta in [
        "More text",
        " arrives.\n\n",
        "## Latest update",
        "\n\nEnd of reply.",
    ] {
        h.update(|app, window, cx| {
            app.fixture_update(
                serde_json::json!({
                    "op":"thread", "id":0, "epoch":epoch, "from":2, "messages":[],
                    "append":{"kind":"assistant", "index":1, "anchor":"a",
                        "baseBytes":bytes, "text":delta},
                    "info":info, "running":true, "more":false, "queue":[], "paused":false
                }),
                window,
                cx,
            );
        });
        bytes += delta.len();
        assert_eq!(list.logical_scroll_top(), top);
        h.read(|app, _| assert!(app.thread.painted_in_thread(&heading)));
    }
    h.draw();
    let extended = list.bounds_for_item(1).unwrap().size.height;
    assert!(extended > height);
    h.update(|app, _, cx| app.jump_thread_to_bottom(cx));
    h.draw();
    assert!(list.is_following_tail());
    assert!((list.bounds_for_item(1).unwrap().size.height - extended).abs() <= px(1.));
    h.read(|app, _| assert!(app.thread.painted_in_thread("End of reply.")));
}

#[test]
fn copy_feedback_keeps_the_adjacent_quote_button_in_place() {
    for (zh, dark, width, height) in CASES {
        let reply = if zh {
            "已完成检查。"
        } else {
            "Checked the change."
        };
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![
                Message::User("Review".into()),
                Message::Assistant(reply.into()),
            ],
        );
        let copy = bounds("message-action-1-0").unwrap();
        let quote = bounds("message-action-1-1").unwrap();
        assert_eq!(copy.size, size(px(28.), px(28.)));
        assert_eq!(quote.left() - copy.right(), px(2.));
        h.window.simulate_mouse_move(copy.center());
        h.draw();
        h.window.simulate_click(copy.center(), MouseButton::Left);
        h.draw();
        h.read(|_, cx| {
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().as_deref(),
                Some(reply)
            )
        });
        assert_eq!(bounds("message-action-1-1").unwrap(), quote);
        h.window.simulate_mouse_move(quote.center());
        h.window.simulate_click(quote.center(), MouseButton::Left);
        h.draw();
        h.read(|app, _| {
            let quotes = app.composer.persisted_draft_quotes(0, 0);
            assert_eq!(quotes.len(), 1);
            assert_eq!(quotes[0].text, reply);
            assert_eq!(app.sessions[0].messages.len(), 2);
        });
    }
}

#[test]
fn sent_quote_clamps_at_four_lines_and_keeps_full_copy_text() {
    for (zh, dark, width, height) in CASES {
        let prompt = if zh {
            "> 甲\n> 乙\n> 丙\n> 丁\n> 戊\n> 己\n继续"
        } else {
            "> a\n> b\n> c\n> d\n> e\n> f\nContinue"
        };
        let mut h = Harness::new(zh, dark, width, height, vec![Message::User(prompt.into())]);
        let collapsed = bounds("user-quote").unwrap().size.height;
        let line = px((14. - 1.5) * 1.45);
        assert!((collapsed - (line * 4. + px(2.))).abs() <= px(1.));
        let toggle = bounds("user-quote-toggle").unwrap();
        h.window.simulate_click(toggle.center(), MouseButton::Left);
        h.draw();
        let expanded = bounds("user-quote").unwrap().size.height;
        assert!((expanded - collapsed - line * 2.).abs() <= px(1.));
        h.window.simulate_click(
            bounds("user-quote-toggle").unwrap().center(),
            MouseButton::Left,
        );
        h.draw();
        assert_eq!(bounds("user-quote").unwrap().size.height, collapsed);
        let copy = bounds("message-action-0-1").unwrap();
        h.window.simulate_mouse_move(copy.center());
        h.draw();
        h.window.simulate_click(copy.center(), MouseButton::Left);
        h.read(|_, cx| {
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().as_deref(),
                Some(prompt)
            )
        });
    }
}

#[test]
fn dragging_past_the_fourth_quote_line_copies_only_visible_text() {
    for (zh, dark, width, height) in CASES {
        let (prompt, visible, full) = if zh {
            (
                "> 甲\n> 乙\n> 丙\n> 丁\n> 戊\n> 己",
                "甲\n乙\n丙\n丁",
                "甲\n乙\n丙\n丁\n戊\n己",
            )
        } else {
            (
                "> a\n> b\n> c\n> d\n> e\n> f",
                "a\nb\nc\nd",
                "a\nb\nc\nd\ne\nf",
            )
        };
        let mut h = Harness::new(zh, dark, width, height, vec![Message::User(prompt.into())]);
        for expected in [visible, full] {
            let quote = bounds("user-quote").unwrap();
            let start = gpui::point(quote.left() + px(11.), quote.top() + px(5.));
            let end = gpui::point(start.x, quote.bottom() + px(1.));
            h.window.simulate_mouse_down(start, MouseButton::Left);
            h.window.simulate_event(gpui::MouseMoveEvent {
                position: end,
                pressed_button: Some(MouseButton::Left),
                modifiers: Default::default(),
            });
            h.window.simulate_mouse_up(end, MouseButton::Left);
            h.draw();
            h.update(|app, _, cx| {
                assert!(app.copy_thread_selection(cx));
                assert_eq!(
                    cx.read_from_clipboard().unwrap().text().as_deref(),
                    Some(expected)
                );
            });
            if expected == visible {
                h.window.simulate_click(
                    bounds("user-quote-toggle").unwrap().center(),
                    MouseButton::Left,
                );
                h.draw();
            }
        }
    }
}

#[test]
fn find_highlights_matches_in_a_quote_and_the_following_text_of_one_message() {
    for (zh, dark, width, height) in CASES {
        let prompt = "> a\n> b\n> c\n> d\n> needle in the quote\nneedle in the body";
        let mut h = Harness::new(zh, dark, width, height, vec![Message::User(prompt.into())]);
        let folded = bounds("user-quote").unwrap().size.height;
        h.update(|app, window, cx| app.open_thread_find(window, cx));
        h.draw();
        h.window.simulate_input("needle");
        h.draw();
        for key in [None, Some("enter"), Some("shift-enter")] {
            if let Some(key) = key {
                h.window.simulate_keystroke(key);
                h.draw();
            }
            h.read(|app, _| assert_eq!(app.thread.find.outline_hits(0, 0..1), Some((2, true))));
            assert!(bounds("user-quote").unwrap().size.height > folded);
        }
        h.window.simulate_keystroke("escape");
        h.draw();
        assert_eq!(bounds("user-quote").unwrap().size.height, folded);
    }
}

#[test]
fn streaming_reply_keeps_the_status_below_plain_unmarked_text() {
    for (zh, dark, width, height) in CASES {
        let reply = if zh { "第一行。" } else { "First line." };
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![
                Message::User("Review".into()),
                Message::Assistant(String::new()),
            ],
        );
        for text in ["", reply] {
            h.update(|app, _, cx| {
                let session = &mut app.sessions[0];
                session.running = true;
                session.messages[1] = Message::Assistant(text.into());
                cx.notify();
            });
            h.draw();
            let status = bounds("writing-label").unwrap();
            let fox = h.read(|app, _| {
                if !text.is_empty() {
                    assert!(app.thread.painted_in_thread(text));
                }
                gpui::Background::from(app.theme.c("thread-fox"))
            });
            h.window.update(|_, window, _| {
                let scale = window.scale_factor();
                assert!(
                    !window.painted_quads().iter().any(|quad| {
                        quad.background == fox
                            && quad.bounds.size == size(px(6.), px(6.)).scale(scale)
                            && quad.bounds.bottom() <= status.top().scale(scale)
                    }),
                    "unexpected streaming caret after {text:?}"
                );
            });
        }
    }
}

#[test]
fn one_turn_mark_follows_thinking_streaming_waiting_and_completion() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![
                Message::User("Review".into()),
                Message::Assistant("First line".into()),
            ],
        );
        for (running, waiting, thinking, writing, progress) in [
            (true, false, Some(32), false, true),
            (true, false, None, true, false),
            (true, true, None, false, true),
            (true, false, None, true, false),
            (false, false, None, false, false),
        ] {
            h.update(|app, _, cx| {
                let session = &mut app.sessions[0];
                session.running = running;
                session.waiting = waiting;
                session.host_info.thinking_tokens = thinking;
                cx.notify();
            });
            h.draw();
            assert_eq!(bounds("writing-label").is_ok(), writing);
            assert_eq!(bounds("turn-progress").is_ok(), progress);
            assert_eq!(bounds("message-action-1-0").is_ok(), !running);
        }
    }
}

#[test]
fn jump_to_latest_restores_tail_following_in_a_running_turn() {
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
        let list = h.update(|app, _, cx| {
            let session = &mut app.sessions[0];
            session.running = true;
            session.list.pause_following_tail();
            session.list.scroll_to(gpui::ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            });
            cx.notify();
            session.list.clone()
        });
        h.draw();
        h.draw();
        assert!(!list.is_following_tail());
        let jump = bounds("jump-to-latest").unwrap();
        assert_eq!(jump.size, size(px(34.), px(34.)));
        h.window.simulate_mouse_move(jump.center());
        h.draw();
        h.window.simulate_click(jump.center(), MouseButton::Left);
        h.draw();
        assert!(list.is_following_tail());
        assert!(bounds("jump-to-latest").is_err());
        assert!(bounds("turn-progress").is_ok());
    }
}

#[test]
fn live_tool_group_grows_and_keeps_manual_disclosures_until_the_reply() {
    let call = |title: &str, status: &str| Message::Tool {
        title: title.into(),
        body: "Command output".into(),
        expanded: false,
        info: Some(std::sync::Arc::new(crate::session::ToolInfo {
            kind: "execute".into(),
            status: status.into(),
            ..Default::default()
        })),
    };
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![
                Message::User("Inspect".into()),
                call("Run first", "completed"),
            ],
        );
        h.update(|app, _, cx| {
            app.settings.auto_expand_tools_mode = 1;
            app.settings.collapse_after_turn = true;
            app.sessions[0].running = true;
            cx.notify();
        });
        h.draw();
        assert!(bounds("tool-group-summary").is_err());
        h.update(|app, _, cx| {
            app.sessions[0]
                .messages
                .push(call("Run second", "in_progress"));
            app.thread.changed(0, 2, 0);
            cx.notify();
        });
        h.draw();
        let summary = bounds("tool-group-summary").unwrap();
        assert!(bounds("turn-progress").unwrap().top() > summary.bottom());
        h.window.simulate_click(summary.center(), MouseButton::Left);
        h.draw();
        let header = bounds("tool-group-open").unwrap();
        let footer = bounds("tool-group-end").unwrap();
        let mut second = footer.center();
        second.y = footer.top() - px(15.);
        h.window.simulate_click(second, MouseButton::Left);
        h.draw();
        assert!(bounds("tool-group-end").unwrap().top() > footer.top());
        h.window.simulate_click(header.center(), MouseButton::Left);
        h.draw();
        assert!(bounds("tool-group-end").is_err());
        h.update(|app, _, cx| {
            app.sessions[0].messages[2] = call("Run second", "failed");
            app.sessions[0]
                .messages
                .push(call("Run third", "completed"));
            app.thread.changed(0, 2, 0);
            cx.notify();
        });
        h.draw();
        assert_eq!(bounds("tool-group-summary").unwrap(), summary);
        assert!(bounds("tool-group-open").is_err());
        assert!(bounds("turn-progress").is_ok());
        h.update(|app, _, cx| {
            app.sessions[0]
                .messages
                .push(Message::Assistant("Done".into()));
            app.sessions[0].running = false;
            app.thread.changed(0, 4, 0);
            cx.notify();
        });
        h.draw();
        assert!(bounds("tool-group-summary").is_ok());
        assert!(bounds("turn-progress").is_err());
    }
}

#[test]
fn tool_group_opens_from_summary_and_collapses_from_footer_at_larger_text_size() {
    for (zh, dark, width, height) in CASES {
        let read = |name| Message::Tool {
            title: format!("Read {name}"),
            body: "export const value = 1".into(),
            expanded: false,
            info: None,
        };
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![
                Message::User("Review".into()),
                read("a.ts"),
                read("b.ts"),
                Message::Assistant("Done.".into()),
            ],
        );
        h.update(|app, _, cx| {
            app.settings.collapse_after_turn = true;
            app.theme.ui *= 1.5;
            cx.notify();
        });
        h.draw();
        let summary = bounds("tool-group-summary").unwrap();
        assert_eq!(summary.size.height, px(48.));
        h.window.simulate_click(summary.center(), MouseButton::Left);
        h.draw();
        let header = bounds("tool-group-open").unwrap();
        assert_eq!(header.size.height, summary.size.height);
        let end = bounds("tool-group-end").unwrap();
        assert_eq!(end.size.height, px(42.));
        assert!(end.top() > header.bottom());
        h.window.simulate_click(end.center(), MouseButton::Left);
        h.draw();
        assert!(bounds("tool-group-end").is_err());
        assert_eq!(bounds("tool-group-summary").unwrap(), summary);
    }
}

#[test]
fn session_launching_keeps_stable_bounds_and_transitions_to_inline_progress() {
    use crate::host::live::Status;

    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        h.update(|app, _, cx| {
            app.settings.set_system_motion(false);
            app.settings.always_reduce_motion = false;
            app.settings.background_motion = true;
            cx.set_reduce_motion(false);
            let session = &mut app.sessions[0];
            session.agent = "CodexMark";
            session.running = true;
            session.live.set_test_launching(1, false);
            cx.notify();
        });
        h.draw();
        let launch_card = bounds("session-launching").unwrap();
        assert!(launch_card.size.width > px(160.));
        assert!(launch_card.size.height > px(64.));
        assert!(launch_card.center().y < px(height * 0.7));
        assert!(bounds("turn-progress").is_err());
        assert!(bounds("composer-starting-btn").is_ok());

        let dots = |h: &mut Harness| {
            h.window.update(|_, window, _| {
                let scale = window.scale_factor();
                let area = launch_card.scale(scale);
                window
                    .painted_quads()
                    .into_iter()
                    .filter(|q| {
                        area.contains(&q.bounds.center())
                            && q.bounds.size.width <= px(6.).scale(scale)
                    })
                    .map(|q| (q.bounds, q.background))
                    .collect::<Vec<_>>()
            })
        };
        assert!(!dots(&mut h).is_empty(), "first frame has a visible mark");
        h.app.advance_clock(std::time::Duration::from_millis(360));
        h.draw();
        assert_eq!(bounds("session-launching").unwrap(), launch_card);
        let moving = dots(&mut h);
        assert!(!moving.is_empty());
        h.app.advance_clock(std::time::Duration::from_millis(240));
        h.draw();
        assert_ne!(dots(&mut h), moving);

        h.update(|app, _, cx| {
            app.settings.always_reduce_motion = true;
            cx.set_reduce_motion(true);
            cx.notify();
        });
        h.draw();
        assert_eq!(bounds("session-launching").unwrap(), launch_card);
        let still = dots(&mut h);
        assert_eq!(still.len(), moving.len());
        h.app.advance_clock(std::time::Duration::from_millis(240));
        h.draw();
        assert_eq!(dots(&mut h), still);

        // Once the first message arrives while the agent is still starting, switch to inline progress.
        h.update(|app, _, cx| {
            app.settings.always_reduce_motion = false;
            cx.set_reduce_motion(false);
            let session = &mut app.sessions[0];
            session.live = Default::default();
            session.host_info.status = Some(Status::Starting);
            session.running = false;
            session.append([Message::User("Hello".into())]);
            app.thread.changed(0, 0, 0);
            cx.notify();
        });
        h.draw();
        assert!(bounds("session-launching").is_err());
        assert!(bounds("turn-progress").is_ok());
        assert!(bounds("composer-starting-btn").is_ok());

        // Once the agent transitions to running, the starting button hands off cleanly.
        h.update(|app, _, cx| {
            let session = &mut app.sessions[0];
            session.host_info.status = Some(Status::Running);
            session.running = true;
            cx.notify();
        });
        h.draw();
        assert!(bounds("session-launching").is_err());
        assert!(bounds("turn-progress").is_ok());
        assert!(bounds("composer-starting-btn").is_err());
    }
}
