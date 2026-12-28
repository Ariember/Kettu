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
fn reply_cards_choice_waits_for_receipt_and_preserves_the_draft() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let (requests, _) = connect(
            &mut h,
            json!([{"kind":"assistant","text":"```ui choice\ntitle: Target\n|Option|Why|\n|A|One|\n|/api|Two|\n```"}]),
        );
        h.update(|app, window, cx| {
            app.composer.set_value("draft".to_string(), window, cx);
            cx.notify();
        });
        h.draw();
        let reply = if zh { "发送回答" } else { "Reply" };
        click(&mut h, "○ /api");
        click(&mut h, reply);
        let prompt = || {
            std::iter::from_fn(|| requests.try_recv().ok()).find_map(|line| match line.request {
                Request::Prompt { text } => Some(text.text),
                _ => None,
            })
        };
        assert_eq!(prompt().as_deref(), Some(" /api"));
        h.read(|app, cx| assert_eq!(app.composer.value(cx), "draft"));
        assert!(bounds(&format!("reply-card-{reply}")).is_err());
        h.update(|app, window, cx| {
            app.fixture_update(
                json!({"op":"failure","id":0,"action":"prompt","error":"request_failed"}),
                window,
                cx,
            )
        });
        h.draw();
        h.read(|app, cx| assert_eq!(app.composer.value(cx), "draft"));
        click(&mut h, reply);
        assert_eq!(prompt().as_deref(), Some(" /api"));
        h.update(|app, window, cx| app.fixture_update(json!({"op":"accepted","id":0}), window, cx));
        h.draw();
        click(&mut h, if zh { "修改回答" } else { "Edit answer" });
        h.read(|app, cx| assert_eq!(app.composer.value(cx), "draft"));
        assert!(bounds(&format!("reply-card-{reply}")).is_ok());
    }
}

#[test]
fn reply_cards_all_views_draw_in_both_languages_and_sizes() {
    let cards = [
        ("stats", "|Name|Value|Change|\n|Speed|43|+6%|\n|Jobs|20|-1|"),
        ("usage", "|What|Used|Limit|Note|\n|Disk|30|100|GB|"),
        ("points", "|Point|Why|Figure|\n|Fast|Cached|2x|"),
        ("facts", "|Name|Value|\n|OS|Windows|"),
        ("checks", "|Name|State|Detail|\n|CI|failed|retry|"),
        ("steps", "- [x] Read\n- [ ] Build"),
        ("compare", "best: A\n|What|A|B|\n|Cost|2|3|"),
        (
            "timeline",
            "|Time|What|Detail|State|\n|09:00-10:00|Plan|UI|done|",
        ),
        (
            "links",
            "|Name|URL|State|Note|\n|Docs|https://example.org|open|docs|",
        ),
        ("files", "|Path|Changes|Note|\n|main.rs|+2 −1|UI|"),
        ("gallery", "|File|Caption|\n|local.png|Local|"),
        ("table", "|Name|Value|\n|A|9|\n|B|17|"),
        (
            "code",
            "lang: rs\nfile: main.rs\nfn main() {} // (1)\n|Mark|Note|\n|1|Run|",
        ),
        ("draft", "to: Team\nsubject: Release\n---\nAll set."),
        ("todo", "|What|How|\n|Run tests|$ cargo test|"),
        ("choice", "|Option|Why|\n|A|Test|"),
        ("ask", "|Question|Options|Suggested|\n|Where|A, B|B|"),
        (
            "form",
            "out: Total = n * 3\n|Name|Key|Control|Value|\n|Jobs|n|1..5/1|2|\n|Use|use|switch|on|",
        ),
    ];
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let mut show = |kind: &str, body: &str| {
            h.update(|app, _, cx| {
                let session = &mut app.sessions[0];
                session.invalidate_message_history();
                session.messages = vec![Message::Assistant(format!(
                    "```ui {kind}\ntitle: Example\n{body}\n```"
                ))];
                if session.list.item_count() == 1 {
                    session.list.remeasure_items(0..1);
                }
                cx.notify();
            });
            h.draw();
            let target = if zh {
                "reply-card-复制"
            } else {
                "reply-card-Copy"
            };
            assert!(bounds(target).is_ok(), "missing {kind} at {width}");
        };
        for (kind, body) in cards {
            show(kind, body);
        }
        for chart in [
            "bar", "column", "line", "area", "stacked", "scatter", "share",
        ] {
            show(
                "chart",
                &format!("kind: {chart}\n|X|A|B|\n|1|4|2|\n|2|6|3|"),
            );
        }
        click(&mut h, if zh { "表格" } else { "Table" });
        click(&mut h, "A");
        click(&mut h, if zh { "图表" } else { "Chart" });
        h.update(|app, _, cx| {
            app.settings.reply_cards = "off".into();
            cx.notify()
        });
        h.draw();
        assert!(
            bounds(if zh {
                "reply-card-复制"
            } else {
                "reply-card-Copy"
            })
            .is_err()
        );
    }
}

#[test]
fn reply_cards_submit_edits_as_user_messages() {
    for (kind, body, tap, expected) in [
        (
            "form",
            "|Name|Value|Unit|\n|Jobs|2|items|",
            Some("+"),
            "Jobs: 3 items",
        ),
        (
            "ask",
            "|Question|Options|Suggested|\n|Where|A,B|A|",
            Some("B"),
            "Where B",
        ),
        (
            "todo",
            "|What|How|\n|Build|$ pnpm build|",
            Some("□ Build"),
            "Completed: Build",
        ),
        ("draft", "to: Jane\n---\nHello", None, "Hello"),
    ] {
        let mut h = Harness::new(false, false, 1180., 800., vec![]);
        let text = format!("```ui {kind}\n{body}\n```");
        let (requests, _) = connect(&mut h, json!([{"kind":"assistant","text":text}]));
        if let Some(label) = tap {
            click(&mut h, label);
        }
        click(&mut h, "Reply");
        let answer = std::iter::from_fn(|| requests.try_recv().ok())
            .find_map(|r| match r.request {
                Request::Prompt { text } => Some(text.text),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no {kind} prompt"));
        assert!(answer.contains(expected), "{kind}: {answer}");
    }
}
