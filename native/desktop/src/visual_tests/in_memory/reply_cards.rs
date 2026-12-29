//! Reply cards through the real GPUI list, focus handlers and host receipts.
use super::{CASES, Harness, Message, MouseButton, bounds, host::Request, thread_images::connect};
use serde_json::json;

fn click(h: &mut Harness, label: &str) {
    let rect =
        bounds(&format!("reply-card-{label}")).unwrap_or_else(|_| panic!("missing button {label}"));
    h.window.simulate_click(rect.center(), MouseButton::Left);
    h.draw();
}

#[test]
fn reply_cards_openui_waits_for_confirmation_and_keeps_the_draft() {
    let program = r#"~~~openui
root = Button("Pick", @ToAssistant("Picked", {count:2}), "solid", "primary", "md", "", false, true)
~~~"#;
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let (requests, _) = connect(&mut h, json!([{"kind":"assistant","text":program}]));
        h.update(|app, window, cx| {
            app.composer.set_value("draft".to_string(), window, cx);
            cx.notify();
        });
        h.draw();
        let prompt = || {
            std::iter::from_fn(|| requests.try_recv().ok()).find_map(|line| match line.request {
                Request::Prompt { text } => Some(text.text),
                _ => None,
            })
        };
        click(&mut h, "openui");
        assert_eq!(prompt(), None);
        click(&mut h, if zh { "取消" } else { "Cancel" });
        assert_eq!(prompt(), None);
        click(&mut h, "openui");
        click(&mut h, if zh { "发送回答" } else { "Reply" });
        let expected = "Picked\n\n{\"count\":2}";
        assert_eq!(prompt().as_deref(), Some(expected));
        let reply = if zh { "发送回答" } else { "Reply" };
        assert!(bounds(&format!("reply-card-{reply}")).is_err());
        h.update(|app, window, cx| {
            app.fixture_update(
                json!({"op":"failure","id":0,"action":"prompt","error":"request_failed"}),
                window,
                cx,
            )
        });
        h.draw();
        click(&mut h, reply);
        assert_eq!(prompt().as_deref(), Some(expected));
        h.update(|app, window, cx| app.fixture_update(json!({"op":"accepted","id":0}), window, cx));
        h.draw();
        click(&mut h, if zh { "修改回答" } else { "Edit answer" });
        assert!(bounds(&format!("reply-card-{reply}")).is_ok());
        assert_eq!(prompt(), None);
        h.read(|app, cx| assert_eq!(app.composer.value(cx), "draft"));
    }
}

#[test]
fn reply_cards_rewritten_programs_discard_stale_previews() {
    let mut h = Harness::new(false, false, 1180., 800., vec![]);
    let source = "~~~openui\nroot=Button(\"Preview\", @ToAssistant(\"Original\"), \"solid\", \"primary\", \"md\", \"\", false, true)\n~~~";
    let (requests, epoch) = connect(&mut h, json!([{"kind":"assistant","text":source}]));
    h.draw();
    click(&mut h, "openui");
    assert!(bounds("reply-card-Reply").is_ok());
    for text in ["Replacement", source] {
        h.update(|app, window, cx| {
            app.fixture_update(
                json!({
                    "op":"thread","id":0,"epoch":epoch,"from":0,
                    "messages":[{"kind":"assistant","text":text}],
                    "info":{"status":"ready","model":"Codex"}, "running":false,
                    "more":false,"queue":[],"paused":false
                }),
                window,
                cx,
            );
        });
        h.draw();
        h.draw();
        assert!(bounds("reply-card-Reply").is_err());
    }
    assert!(bounds("reply-card-openui").is_ok());
    assert!(
        !std::iter::from_fn(|| requests.try_recv().ok())
            .any(|cmd| matches!(cmd.request, Request::Prompt { .. }))
    );
}

#[test]
fn reply_cards_openui_mounts_only_complete_enabled_fences() {
    let mut h = Harness::new(false, false, 1180., 800., vec![]);
    let mut show = |source: &str, enabled: bool| {
        h.update(|app, _, cx| {
            app.settings.reply_cards = if enabled { "auto" } else { "off" }.into();
            let session = &mut app.sessions[0];
            session.invalidate_message_history();
            session.messages = vec![Message::Assistant(source.into())];
            if session.list.item_count() == 1 {
                session.list.remeasure_items(0..1);
            }
            cx.notify();
        });
        h.draw();
        h.draw();
        bounds("reply-card-openui").is_ok()
    };
    assert!(!show("~~~oui\nroot=Text(\"in progress\")", true));
    for lang in ["openui", "openui-lang", "oui"] {
        let text = format!("~~~{lang}\nroot=Text(\"hello\")\n~~~");
        assert!(show(&text, true));
        assert!(!show(&text, false));
    }
    assert!(!show("> ~~~openui\n> root=Text(\"example\")\n> ~~~", true));
    assert!(!show("~~~ui line\nunit: s\n|X|Y|\n|A|1|\n|B|2|\n~~~", true));
    assert!(!show("~~~ui line\n|X|Y|\n|A|1|\n|B|2|\n~~~", true));
    assert!(show(
        "~~~openui\nroot=Chart(\"line\", [{x:\"A\",y:1},{x:\"B\",y:2}], \"x\", [\"y\"])\n~~~",
        true
    ));
    click(&mut h, "Source");
    assert!(bounds("reply-card-openui").is_err());
    click(&mut h, "Preview");
    assert!(bounds("reply-card-openui").is_ok());
}

#[test]
fn reply_cards_openui_toolbar_switches_views_and_copies_only_the_source() {
    let source = "root = Text($name)\n$name = \"Kettu\"\n";
    for (zh, dark, width, height) in CASES {
        let message = Message::Assistant(format!("~~~openui\n{source}~~~"));
        let mut h = Harness::new(zh, dark, width, height, vec![message]);
        h.draw();
        assert!(bounds("reply-card-openui").is_ok());
        click(&mut h, if zh { "源码" } else { "Source" });
        assert!(bounds("reply-card-openui").is_err());
        click(&mut h, if zh { "预览" } else { "Preview" });
        assert!(bounds("reply-card-openui").is_ok());

        click(&mut h, if zh { "复制" } else { "Copy" });
        assert!(
            bounds(if zh {
                "reply-card-已复制"
            } else {
                "reply-card-Copied"
            })
            .is_ok()
        );
        h.read(|_, cx| {
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().as_deref(),
                Some(source)
            );
        });
    }
}
