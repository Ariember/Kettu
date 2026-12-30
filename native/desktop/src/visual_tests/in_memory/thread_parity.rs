//! Transcript controls through the live thread and native pointer dispatch.
use super::{CASES, Harness, Message, MouseButton, bounds, host::Request, thread_images::connect};
use gpui::px;
use serde_json::json;
use std::time::Duration;

#[test]
fn changes_card_keeps_the_full_path_and_separates_file_and_turn_actions() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        h.update(|app, _, _| app.sessions[0].project = r"E:\work".into());
        let path = r"E:\work\src\改动.rs";
        let (_requests, _) = connect(
            &mut h,
            json!([
                {"kind":"user","text":"Update"},
                {"kind":"tool","title":"Edit","body":"","anchor":"a".repeat(64),
                 "info":{"kind":"edit","status":"completed","path":path,"changes":[
                     {"path":path,"created":true,"additions":2,"deletions":0,
                      "preview":"@@ -0,0 +1,2 @@\n+one\n+two"}
                 ]}},
                {"kind":"assistant","text":"Done","anchor":"b".repeat(64)}
            ]),
        );
        let click = |h: &mut Harness, id: &str, button| {
            h.window
                .simulate_click(bounds(id).unwrap().center(), button);
            h.draw();
        };
        click(&mut h, "changes-file", MouseButton::Right);
        assert!(bounds("changes-row-open").is_ok() && bounds("changes-row-git").is_ok());
        click(&mut h, "changes-row-copy", MouseButton::Left);
        h.read(|app, cx| {
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().as_deref(),
                Some(path)
            );
            assert_eq!(app.displayed_changes_state(0, 2), (false, false, 0));
        });
        click(&mut h, "changes-file", MouseButton::Left);
        h.read(|app, _| assert_eq!(app.displayed_changes_state(0, 2), (false, false, 1)));
        click(&mut h, "changes-toggle", MouseButton::Left);
        h.read(|app, _| assert_eq!(app.displayed_changes_state(0, 2), (true, false, 0)));
        click(&mut h, "changes-menu", MouseButton::Left);
        assert!(bounds("changes-open").is_ok() && bounds("changes-commit-files").is_ok());
        h.read(|app, _| assert!(app.pane.is_none()));
    }
}

#[test]
fn long_prompt_clamps_only_the_body_and_search_reveals_the_last_line() {
    for (zh, dark, width, height) in [(true, true, 680., 720.), (false, false, 1240., 850.)] {
        let prompt = format!(
            "{}needle",
            if zh { "继续\n" } else { "Continue\n" }.repeat(18)
        );
        let mut h = Harness::new(zh, dark, width, height, vec![Message::User(prompt.clone())]);
        h.draw();
        let height = || bounds("user-message-clip").unwrap().size.height;
        assert_eq!(height(), px(300.));
        let copy = bounds("message-action-0-1").unwrap();
        h.window.simulate_mouse_move(copy.center());
        h.draw();
        h.window.simulate_click(copy.center(), MouseButton::Left);
        h.draw();
        h.read(|_, cx| {
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().as_deref(),
                Some(prompt.as_str())
            )
        });

        let toggle = || bounds("user-message-toggle").unwrap().center();
        h.window.simulate_click(toggle(), MouseButton::Left);
        h.draw();
        let expanded = height();
        assert!(expanded > px(324.));
        h.window.simulate_click(toggle(), MouseButton::Left);
        h.draw();
        assert_eq!(height(), px(300.));
        h.update(|app, window, cx| app.open_thread_find(window, cx));
        h.draw();
        h.window.simulate_input("needle");
        h.draw();
        assert_eq!(height(), expanded);
        h.read(|app, _| assert_eq!(app.thread.find.outline_hits(0, 0..1), Some((1, true))));
    }
}

#[test]
fn folded_code_keeps_the_full_copy_and_wrap_position() {
    let code = (1..=21)
        .map(|i| format!("let line_{i} = {i};"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut h = Harness::new(
        false,
        true,
        1100.,
        840.,
        vec![Message::Assistant(format!(
            "```rust startLine=99\n{code}\n```"
        ))],
    );
    h.update(|app, _, cx| {
        app.settings.expand_long_code_blocks = false;
        app.settings.wrap_code_blocks = false;
        cx.notify();
    });
    h.draw();
    h.read(|app, _| {
        assert!(app.thread.painted_in_thread("line_7"));
        assert!(!app.thread.painted_in_thread("line_8"));
    });
    let copy = bounds("code-copy").unwrap();
    let wrap = bounds("code-wrap").unwrap();
    h.window.simulate_mouse_move(copy.center());
    h.draw();
    h.window.simulate_click(copy.center(), MouseButton::Left);
    h.draw();
    h.read(|_, cx| {
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().as_deref(),
            Some(code.as_str())
        );
    });
    assert_eq!(bounds("code-wrap").unwrap(), wrap);
    h.window
        .simulate_click(bounds("code-fold").unwrap().center(), MouseButton::Left);
    h.draw();
    h.read(|app, _| assert!(app.thread.painted_in_thread("line_21")));
}

#[test]
fn tool_group_releases_its_rows_after_the_header_closes() {
    let tool = |file| Message::Tool {
        title: format!("Read {file}"),
        body: "Source".into(),
        info: None,
        expanded: false,
    };
    let mut h = Harness::new(
        false,
        false,
        1000.,
        740.,
        vec![
            Message::User("Review".into()),
            tool("a.rs"),
            tool("b.rs"),
            Message::Assistant("Done".into()),
        ],
    );
    let list = h.update(|app, _, cx| {
        app.settings.set_system_motion(false);
        app.settings.always_reduce_motion = false;
        app.settings.background_motion = true;
        app.settings.collapse_after_turn = true;
        cx.set_reduce_motion(false);
        cx.notify();
        app.sessions[0].list.clone()
    });
    h.draw();
    let height = || list.bounds_for_item(1).unwrap().size.height;
    let folded = height();
    let header = bounds("tool-group-summary").unwrap();
    h.window.simulate_click(header.center(), MouseButton::Left);
    h.draw();
    let opened = height();
    assert!(opened > folded);
    h.window.simulate_click(
        bounds("tool-group-open").unwrap().center(),
        MouseButton::Left,
    );
    h.draw();
    assert!(bounds("tool-group-summary").is_ok());
    h.app.advance_clock(Duration::from_millis(90));
    h.draw();
    assert!(height() > folded && height() < opened);
    h.app.advance_clock(Duration::from_millis(220));
    h.draw();
    assert_eq!(height(), folded);
    assert_eq!(bounds("tool-group-summary").unwrap(), header);
}

#[test]
fn cancelled_edit_follows_the_last_turn_and_steering_keeps_the_original_target() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let anchor = "a".repeat(64);
        let (requests, epoch) = connect(
            &mut h,
            json!([
                {"kind":"user", "anchor":anchor, "text":"Check the main branch",
                 "turnEnd":{"stopReason":"cancelled","durationMs":900}},
                {"kind":"user", "anchor":"b".repeat(64), "text":"Keep the changes", "steered":true,
                 "at":1_700_000_000_000_i64, "deviceName":"iPad Pro", "noEdit":true}
            ]),
        );
        let edit = bounds("cancelled-edit").unwrap();
        assert!(bounds("message-action-0-1").is_err());
        let steered = bounds("steered-edit").unwrap();
        h.window.simulate_mouse_move(steered.center());
        h.draw();
        let device = bounds("sent-device").unwrap();
        let time = bounds("sent-time").unwrap();
        assert!(device.right() <= time.left() && time.right() <= steered.left());
        h.window.simulate_click(steered.center(), MouseButton::Left);
        h.draw();
        let inspections = || {
            std::iter::from_fn(|| requests.try_recv().ok())
                .filter_map(|line| match line.request {
                    Request::Service {
                        service: "rewind",
                        data,
                        ..
                    } if data["action"] == "inspect" => Some(data),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert!(inspections().is_empty());
        h.window.simulate_click(edit.center(), MouseButton::Left);
        h.draw();
        assert_eq!(inspections(), [json!({"action":"inspect","anchor":anchor})]);
        h.update(|app, window, cx| {
            app.fixture_update(
                json!({
                    "op":"thread","id":0,"epoch":epoch,"from":2,
                    "messages":[{"kind":"user","anchor":"c".repeat(64),"text":"Continue"}],
                    "info":{"status":"ready","model":"Codex"},"running":false,
                    "more":false,"queue":[],"paused":false
                }),
                window,
                cx,
            );
            cx.notify();
        });
        h.draw();
        assert!(bounds("cancelled-edit").is_err());
        assert!(bounds("message-action-0-1").is_ok());
    }
}

#[test]
fn background_ended_marker_renders_as_centered_separator_divider() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let label_text = if zh {
            "后台任务结束"
        } else {
            "Background task ended"
        };
        connect(
            &mut h,
            json!([
                {"kind":"user", "anchor":"1".repeat(64), "text":"Run tests"},
                {"kind":"assistant", "anchor":"2".repeat(64), "text":"Waiting for background tests."},
                {"kind":"marker", "anchor":"3".repeat(64), "text":label_text, "roundBreak":true},
                {"kind":"assistant", "anchor":"4".repeat(64), "text":"All checks passed."}
            ]),
        );
        let row = bounds("thread-marker-2").unwrap();
        let label = bounds("thread-marker-label-2").unwrap();
        assert!(row.size.width > label.size.width + px(40.));
        assert!(row.size.height <= px(24.));
        let left_gap = label.left() - row.left();
        let right_gap = row.right() - label.right();
        assert!(
            (left_gap - right_gap).abs() <= px(2.0),
            "expected centered marker label, left_gap={left_gap:?} right_gap={right_gap:?}"
        );
        // Marker row must not carry assistant reply action buttons.
        assert!(bounds("message-action-2-0").is_err());
        assert!(bounds("message-action-1-0").is_ok());
        assert!(bounds("message-action-3-0").is_ok());
    }
}

fn memory_row(id: &str, status: &str, step: bool) -> serde_json::Value {
    let mut review = json!({
        "kind":"memory", "digest":id.repeat(64), "status":status, "op":"update",
        "memory":{"layer":if step { "project" } else { "global" }, "step":step,
            "title":"GPUI / Windows 离线交互卡、内嵌视图与 WebView2 ".repeat(6)}
    });
    if status == "applied" {
        review["botLinks"] =
            json!([{"key":"open_memory", "kind":"memory", "label":"GPUI", "clickable":true}]);
        if step {
            review["actions"] = json!([{"id":"undo", "style":"secondary"}]);
        }
    } else if status == "pending" {
        review["preview"] = json!("A short proposal.");
        review["actions"] =
            json!([{"id":"skip", "style":"secondary"}, {"id":"remember", "style":"primary"}]);
    }
    json!({
        "kind":"tool", "anchor":id.repeat(64), "title":"Memory", "body":"Layer: Project",
        "info":{"kind":"other", "status":"completed", "path":null, "changes":[], "review":review}
    })
}

#[test]
fn memory_step_keeps_the_title_and_undo_separate_at_both_widths() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let (requests, _) = connect(&mut h, json!([memory_row("a", "applied", true)]));
        let head = bounds("memory-step-0").unwrap();
        let undo = bounds("memory-undo-0").unwrap();
        assert!(head.size.height <= px(34.) && head.size.width > px(80.));
        assert!(head.right() <= undo.left() && undo.right() <= px(width));
        assert!((head.center().y - undo.center().y).abs() <= px(1.));
        for target in [head, undo, undo] {
            h.window.simulate_click(target.center(), MouseButton::Left);
            h.draw();
        }
        let requests: Vec<_> = std::iter::from_fn(|| requests.try_recv().ok())
            .filter_map(|line| match line.request {
                Request::Service {
                    service: "review",
                    data,
                    ..
                } => Some(data),
                _ => None,
            })
            .collect();
        let key = "a".repeat(64);
        assert_eq!(
            requests,
            [
                json!({"action":"botLink","anchor":key,"digest":key,"target":"open_memory"}),
                json!({"action":"decide","anchor":key,"digest":key,"decision":"undo"}),
            ]
        );
    }
}

#[test]
fn memory_proposals_stay_outside_folded_writes_and_send_the_selected_decision() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let (requests, _) = connect(
            &mut h,
            json!([
                memory_row("a", "applied", true),
                memory_row("b", "undone", true),
                memory_row("c", "applied", false),
                memory_row("d", "pending", false)
            ]),
        );
        let summary = bounds("tool-group-summary").unwrap();
        assert!(bounds("memory-step-0").is_err());
        assert!(bounds("access-settled-2").is_ok());
        assert!(bounds("access-card-3").is_ok());
        h.window.simulate_click(summary.center(), MouseButton::Left);
        h.draw();
        assert!(bounds("tool-group-open").is_ok());
        assert!(bounds("memory-undo-0").is_ok());
        assert!(bounds("memory-step-1").is_ok());
        assert!(bounds("memory-undo-1").is_err());
        let (button, decision) = if dark {
            ("access-deny-3", "skip")
        } else {
            ("access-allow-3", "remember")
        };
        if dark && width > 1000. {
            let card = bounds("access-card-3").unwrap();
            h.window.simulate_click(
                card.origin + gpui::point(px(20.), px(20.)),
                MouseButton::Left,
            );
            h.draw();
            h.update(|_, window, cx| window.focus_next(cx));
            h.draw();
            h.activate();
        } else {
            h.window
                .simulate_click(bounds(button).unwrap().center(), MouseButton::Left);
        }
        h.draw();
        let decisions: Vec<_> = std::iter::from_fn(|| requests.try_recv().ok())
            .filter_map(|line| match line.request {
                Request::Service {
                    service: "review",
                    data,
                    ..
                } => Some(data),
                _ => None,
            })
            .collect();
        let key = "d".repeat(64);
        assert_eq!(
            decisions,
            [json!({"action":"decide","anchor":key,"digest":key,"decision":decision})]
        );
    }
}

#[test]
fn project_mcp_renders_upstream_settled_and_pending_access_cards() {
    for (zh, dark, width, height) in [(true, false, 960., 760.), (false, true, 960., 760.)] {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let settled_anchor = "1".repeat(64);
        let pending_anchor = "2".repeat(64);
        let trust_anchor = "3".repeat(64);
        let notice_anchor = "4".repeat(64);
        let settled_digest = "a".repeat(64);
        let pending_digest = "b".repeat(64);
        let trust_digest = "c".repeat(64);
        let notice_digest = "d".repeat(64);
        let (requests, _epoch) = connect(
            &mut h,
            json!([
                {
                    "kind": "tool",
                    "anchor": settled_anchor,
                    "title": "Project config approval",
                    "body": "",
                    "info": {
                        "kind": "other",
                        "status": "completed",
                        "path": null,
                        "changes": [],
                        "review": {
                            "kind": "project_mcp",
                            "status": "applied",
                            "digest": settled_digest,
                            "risk": "info",
                            "op": "project_config",
                            "summary": "Decision: all",
                            "rows": [],
                            "actions": [],
                            "projectMcp": {
                                "mode": "settings",
                                "decision": "all",
                                "files": ["AGENTS.md"],
                                "items": [{ "kind": "setting", "name": "AGENTS.md" }]
                            }
                        }
                    }
                },
                {
                    "kind": "tool",
                    "anchor": pending_anchor,
                    "title": "Project config approval",
                    "body": "",
                    "info": {
                        "kind": "other",
                        "status": "completed",
                        "path": null,
                        "changes": [],
                        "review": {
                            "kind": "project_mcp",
                            "status": "pending",
                            "digest": pending_digest,
                            "risk": "high",
                            "op": "project_config",
                            "summary": "2 declared items",
                            "rows": [],
                            "actions": [
                                { "id": "use", "style": "primary" },
                                { "id": "all", "style": "danger" },
                                { "id": "skip", "style": "secondary" }
                            ],
                            "projectMcp": {
                                "mode": "settings",
                                "decision": null,
                                "files": [".mcp.json", "AGENTS.md"],
                                "items": [
                                    { "kind": "server", "name": "docs", "target": "npx docs-mcp" },
                                    { "kind": "setting", "name": "AGENTS.md" }
                                ]
                            }
                        }
                    }
                },
                {
                    "kind": "tool",
                    "anchor": trust_anchor,
                    "title": "Project config approval",
                    "body": "",
                    "info": {
                        "kind": "other",
                        "status": "completed",
                        "path": null,
                        "changes": [],
                        "review": {
                            "kind": "project_mcp",
                            "status": "pending",
                            "digest": trust_digest,
                            "risk": "high",
                            "op": "project_config",
                            "summary": "1 declared item",
                            "rows": [],
                            "actions": [
                                { "id": "use", "style": "primary" },
                                { "id": "skip", "style": "secondary" }
                            ],
                            "projectMcp": {
                                "mode": "instructions",
                                "decision": null,
                                "files": ["AGENTS.md"],
                                "items": [{ "kind": "setting", "name": "AGENTS.md" }]
                            }
                        }
                    }
                },
                {
                    "kind": "tool",
                    "anchor": notice_anchor,
                    "title": "Project config approval",
                    "body": "",
                    "info": {
                        "kind": "other",
                        "status": "completed",
                        "path": null,
                        "changes": [],
                        "review": {
                            "kind": "project_mcp",
                            "status": "info",
                            "digest": notice_digest,
                            "risk": "info",
                            "op": "project_config",
                            "summary": "Project config active in harness",
                            "rows": [],
                            "actions": [],
                            "projectMcp": {
                                "mode": "notice",
                                "decision": null,
                                "files": [".mcp.json"],
                                "items": [{ "kind": "server", "name": "docs" }]
                            }
                        }
                    }
                }
            ]),
        );

        let settled = bounds("access-settled-0").unwrap();
        assert!(
            settled.size.height <= px(64.),
            "settled access card should fold into a compact single-row card, got {:?}",
            settled.size.height
        );
        assert!(bounds("access-card-1").is_ok());
        assert!(bounds("access-deny-1").is_ok());
        assert!(bounds("access-allow-1").is_ok());
        assert!(bounds("access-always-1").is_ok());
        assert!(bounds("access-card-2").is_ok());
        assert!(bounds("access-allow-2").is_ok());
        assert!(bounds("access-deny-2").is_ok());
        assert!(bounds("access-always-2").is_err());

        let allow = bounds("access-allow-1").unwrap();
        h.window.simulate_click(allow.center(), MouseButton::Left);
        h.draw();
        let decisions: Vec<_> = std::iter::from_fn(|| requests.try_recv().ok())
            .filter_map(|line| match line.request {
                Request::Service {
                    service: "review",
                    data,
                    ..
                } if data["action"] == "decide" => Some(data),
                _ => None,
            })
            .collect();
        assert_eq!(
            decisions,
            [json!({
                "action": "decide",
                "anchor": pending_anchor,
                "digest": pending_digest,
                "decision": "use"
            })]
        );
    }
}
