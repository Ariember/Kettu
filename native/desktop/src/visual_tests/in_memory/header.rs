use super::{CASES, Harness, Message, MouseButton, bounds, px};
use crate::host::{CommandLine, Host, Request};
use async_channel::Receiver;
use serde_json::{Value, json};
use std::time::Duration;

fn open_epoch(commands: &Receiver<CommandLine>, id: usize) -> u32 {
    std::iter::from_fn(|| commands.try_recv().ok())
        .find_map(|line| match line.request {
            Request::Open { epoch, .. } if line.id == id => Some(epoch),
            _ => None,
        })
        .expect("opening a family member subscribes to its thread")
}

fn show_thread(h: &mut Harness, id: usize, epoch: u32, messages: Value, more: bool) {
    h.update(|app, window, cx| {
        app.fixture_update(
            json!({
                "op":"thread", "id":id, "epoch":epoch, "from":0, "messages":messages,
                "info":{"status":"ready","model":"Codex","contextUsed":46000,"contextSize":256000},
                "running":false, "more":more, "queue":[], "paused":false
            }),
            window,
            cx,
        );
        cx.notify();
    });
    h.draw();
}

fn click(h: &mut Harness, name: &str) {
    let at = bounds(name).unwrap().center();
    h.window.simulate_mouse_move(at);
    h.window.simulate_click(at, MouseButton::Left);
    h.draw();
}

fn open_family(h: &mut Harness) -> (Receiver<CommandLine>, usize, usize) {
    let (host, commands) = Host::fixture();
    let (root, child) = h.update(|app, window, cx| {
        app.demo = false;
        app.host = Some(host);
        app.live = Some(Default::default());
        app.settings.usage_local_scan = false;
        let session = |id: &str, parent: Option<&str>, status: &str| json!({
            "id":id,"handle":format!("handle-{id}"),"projectPath":"example","agentId":"codex",
            "title":id,"createdAt":100,"updatedAt":500,"permissionCount":0,
            "parentId":parent,"child":parent.is_some(),"status":status,
            "origin":if parent.is_some() { "subagent" } else { "user" },
            "digest":{"tools":9,"durationMs":115000}
        });
        app.fixture_update(json!({
            "op":"catalog","projects":[{"path":"example","name":"Example","missing":false,"handle":"example"}],
            "sessions":[session("root", None, "ready"),session("reference", Some("root"), "ready"),
                        session("worker", Some("root"), "running")]
        }),window,cx);
        let root = app.session_index_by_key("root").unwrap();
        let child = app.subagent_index(root, "reference").unwrap();
        assert!(app.subagent_index(child, "worker").is_none());
        assert_eq!(app.sessions[child].live.digest.tools, Some(9));
        app.open_session(root,window,cx);
        (root,child)
    });
    (commands, root, child)
}

fn family(h: &mut Harness) -> (Receiver<CommandLine>, usize, usize) {
    let (commands, root, child) = open_family(h);
    let epoch = open_epoch(&commands, root);
    show_thread(
        h,
        root,
        epoch,
        json!([
            {"kind":"user","text":"Review"},
            {"kind":"subagent","sessionId":"reference"},
            {"kind":"subagent","sessionId":"worker"}
        ]),
        false,
    );
    (commands, root, child)
}

#[test]
fn native_shell_reply_offers_put_in_terminal_without_execution() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let (requests, id, _) = open_family(&mut h);
        let epoch = open_epoch(&requests, id);
        show_thread(
            &mut h,
            id,
            epoch,
            json!([
                {"kind":"user","text":"Check"},
                {"kind":"assistant","text":"```sh\ngit status\n```","anchor":"b".repeat(64)}
            ]),
            false,
        );
        h.read(|app, _| {
            assert!(
                app.live_reply_command_context(id, 1, width, false)
                    .is_some()
            )
        });
        assert!(bounds("code-reply-run-group").is_ok());
        h.update(|app, window, cx| {
            app.fixture_native_host(window, cx);
            cx.notify();
        });
        h.draw();
        assert!(bounds("code-reply-run-group").is_err());
        click(&mut h, "code-reply-put");
        let actions: Vec<_> = std::iter::from_fn(|| requests.try_recv().ok())
            .filter_map(|line| match line.request {
                Request::Service {
                    service: "terminal",
                    data,
                    ..
                } => Some(data),
                _ => None,
            })
            .collect();
        assert!(actions.iter().all(|data| data["action"] != "runReply"));
        assert!(
            actions.iter().any(|data| data["action"] == "create"
                && data["command"] == json!({"text":"git status","run":false})),
            "{actions:?}"
        );
    }
}

#[test]
fn completed_subagents_leave_no_strip_above_the_composer() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let (_commands, root, child) = family(&mut h);
        h.update(|app, _, cx| {
            assert!(!app.sessions[child].subagent_running());
            assert!(app.render_session_controls(root, width, cx).is_none());
        });
        for (references, visible) in [
            (
                json!([{"label":"Example","url":"https://example.com"}]),
                true,
            ),
            (json!([]), false),
        ] {
            h.update(|app, window, cx| {
                app.fixture_update(
                    json!({
                        "op":"service", "service":"sessions", "id":0, "token":0,
                        "data":{"event":"controlPatch","handle":"handle-root","references":references}
                    }),
                    window,
                    cx,
                );
                assert_eq!(app.render_session_controls(root, width, cx).is_some(), visible);
            });
            h.draw();
        }
    }
}

#[test]
fn provider_session_can_return_to_the_default_from_the_model_picker() {
    let mut h = Harness::new(true, false, 960., 760., vec![]);
    let (commands, root, _) = open_family(&mut h);
    let token = std::iter::from_fn(|| commands.try_recv().ok())
        .find_map(|line| match line.request {
            Request::Service {
                service: "sessions",
                token,
                data,
            } if line.id == root && data["action"] == "readControlState" => Some(token),
            _ => None,
        })
        .expect("opening a session reads its controls");
    h.update(|app, window, cx| {
        assert!(app.session_controls.is_busy(root));
        app.fixture_update(
            json!({
                "op":"service","service":"sessions","id":root,"token":token,
                "data":{"action":"readControlState","state":{"handle":"handle-root",
                        "provider":{"providerId":"relay","model":"vendor/model"}}}
            }),
            window,
            cx,
        );
        assert!(!app.session_controls.is_busy(root));
        assert!(app.render_session_controls(root, 960., cx).is_none());
    });
    let epoch = open_epoch(&commands, root);
    show_thread(
        &mut h,
        root,
        epoch,
        json!([{"kind":"user","text":"Test"}]),
        false,
    );
    click(&mut h, "composer-model-btn");
    click(&mut h, "sc-clear-provider");
    let reset = std::iter::from_fn(|| commands.try_recv().ok())
        .find_map(|line| match line.request {
            Request::Service {
                service: "sessions",
                data,
                ..
            } if line.id == root && data["action"] == "setProvider" => Some(data),
            _ => None,
        })
        .expect("reset the active session's provider");
    assert_eq!(
        reset,
        json!({
            "action":"setProvider","handle":"handle-root","provider":null,"sameProtocol":true
        })
    );
}

#[test]
fn provider_session_omits_unsupported_reset_on_the_native_host() {
    let mut h = Harness::new(false, true, 680., 640., vec![]);
    let (fixture, _, mut dispatch) = Host::native_fixture(false, true);
    h.update(|app, window, cx| {
        app.demo = false;
        app.host = Some(fixture);
        app.live = Some(Default::default());
        app.page = crate::Page::Chat;
        dispatch(app, window, cx);
        let id = app.session_index_by_key("active-example").unwrap();
        let handle = app.sessions[id].live.live_handle().unwrap();
        app.fixture_update(
            json!({
                "op":"service","service":"sessions","id":0,"token":0,
                "data":{"event":"controlPatch","handle":handle,
                        "provider":{"providerId":"relay","model":"vendor/model"}}
            }),
            window,
            cx,
        );
        assert!(app.native_host());
        assert!(app.session_controls.row(id).unwrap().provider.is_some());
        assert!(app.provider_reset_button(id, cx).is_none());
    });
}

#[test]
fn subagent_card_navigates_and_reveals_the_original_across_pages() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let (commands, root, child) = family(&mut h);
        let first = bounds("thread-subagent-1").unwrap();
        let second = bounds("thread-subagent-2").unwrap();
        assert!(first.bottom() <= second.top() && first.size.height >= px(40.));
        click(&mut h, "thread-subagent-1");
        h.read(|app, _| assert_eq!(app.active, child));
        let epoch = open_epoch(&commands, child);
        show_thread(
            &mut h,
            child,
            epoch,
            json!([{"kind":"assistant","text":"Done"}]),
            false,
        );
        assert!(bounds("subagent-bar").is_ok());
        assert!(bounds("subagent-stop").is_err());
        click(&mut h, "header-parent");
        assert!(bounds("family-summary").is_ok());
        assert!(bounds(&format!("child-session-{root}")).is_ok());
        click(&mut h, &format!("child-session-{child}"));
        assert!(bounds("header-popup").is_err());
        click(&mut h, "session-more");
        click(&mut h, "session-show-in-parent");
        h.read(|app, _| {
            assert_eq!(app.active, root);
            assert!(app.search_reveal_active(root));
        });
        let epoch = open_epoch(&commands, root);
        show_thread(
            &mut h,
            root,
            epoch,
            json!([{"kind":"assistant","text":"Later"}]),
            true,
        );
        assert!(
            std::iter::from_fn(|| commands.try_recv().ok())
                .any(|line| line.id == root && matches!(line.request, Request::Page))
        );
        show_thread(
            &mut h,
            root,
            epoch,
            json!([
                {"kind":"subagent","sessionId":"reference"},
                {"kind":"assistant","text":"Later"}
            ]),
            false,
        );
        h.read(|app, _| assert!(!app.search_reveal_active(root)));
        assert!(bounds("thread-subagent-0").is_ok());
    }
}

#[test]
fn subagent_family_opens_from_header_and_uses_real_member_handles() {
    let mut h = Harness::new(true, false, 1380., 860., vec![]);
    let (commands, root, child) = family(&mut h);
    assert!(bounds(&format!("sidebar-subagents-{root}")).is_ok());
    click(&mut h, "header-family");
    let token = std::iter::from_fn(|| commands.try_recv().ok())
        .find_map(|line| match line.request {
            Request::Service {
                service: "insights",
                token,
                data,
            } if data["action"] == "usages" => {
                assert_eq!(line.id, root);
                assert_eq!(
                    data["handles"],
                    json!(["handle-root", "handle-reference", "handle-worker"])
                );
                Some(token)
            }
            _ => None,
        })
        .unwrap();
    h.update(|app, window, cx| {
        app.fixture_update(
            json!({
                "op":"service","service":"insights","id":root,"token":token,
                "data":{"action":"usages","items":[
                    {"handle":"handle-root","usage":{"used":46000,"size":256000}},
                    {"handle":"handle-reference","usage":null},
                    {"handle":"handle-worker","usage":null}
                ],"rollup":{"memberCount":3,"tokensKnown":0,"tokensMissing":3,"tokensPartial":false,
                    "costKnown":0,"costMissing":3,"costPartial":false,"costs":[]}}
            }),
            window,
            cx,
        );
        assert_eq!(app.thread_insights.row(root).unwrap().usages.items.len(), 3);
    });
    h.draw();
    click(&mut h, &format!("child-session-{child}"));
    h.read(|app, _| assert_eq!(app.active, child));
    click(&mut h, "subagent-back");
    h.read(|app, _| assert_eq!(app.active, root));
    click(&mut h, &format!("sidebar-subagents-{root}"));
    assert!(bounds("sidebar-subagents-popup").is_ok());
}

#[test]
fn opening_a_child_from_a_hovered_split_keeps_the_other_pane_and_its_draft() {
    let mut h = Harness::new(
        true,
        false,
        1600.,
        860.,
        vec![Message::User("parent".into())],
    );
    h.update(|app, window, cx| {
        app.sessions[0]
            .live
            .bind_test_hierarchy("root", None, false);
        for title in ["Other", "Child"] {
            app.sessions.push(crate::Session::new(
                String::new(),
                title,
                "CodexMark",
                vec![Message::User(title.into())],
            ));
        }
        app.sessions[2]
            .live
            .bind_test_hierarchy("child", Some("root"), false);
        app.open_session_in_split(1, false, window, cx);
        app.composer.set_value("draft in other".into(), window, cx);
    });
    h.draw();
    let trigger = bounds("header-family").unwrap();
    h.window.simulate_mouse_move(trigger.center());
    h.draw();
    h.app.advance_clock(Duration::from_millis(225));
    h.draw();
    h.read(|app, _| assert_eq!(app.active, 1));
    let child = bounds("child-session-2").unwrap().center();
    h.window.simulate_mouse_move(child);
    h.window.simulate_click(child, MouseButton::Left);
    h.draw();
    h.read(|app, _| {
        assert_eq!(app.active, 2);
        assert!(app.split.contains(1) && app.split.contains(2));
        assert!(!app.split.contains(0));
        assert_eq!(app.sessions[1].draft, "draft in other");
    });
    h.update(|app, window, cx| app.focus_split(1, window, cx));
    h.read(|app, cx| assert_eq!(app.composer.value(cx), "draft in other"));
}

#[test]
fn floating_plan_folds_as_one_card_without_activating_the_thread_behind_it() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![Message::User("Review".into())],
        );
        h.update(|app, window, cx| {
            app.sessions[0].set_fixture_plan("[x] Explore\n[>] Verify\n[ ] Export");
            app.settings.board_placement_floating = true;
            app.sessions[0].project = "habit-tracker".into();
            app.toggle_board(Some(true), window, cx);
        });
        h.draw();
        let rail = bounds("floating-board-region").unwrap();
        let expanded = bounds("floating-board-card-0").unwrap();
        assert_eq!(expanded.left(), rail.left() + px(5.));
        assert_eq!(expanded.right(), rail.right() - px(5.));
        let toggle = gpui::point(expanded.center().x, expanded.top() + px(18.));
        let anchor = h.read(|app, _| app.sessions[0].list.logical_scroll_top());
        h.window.simulate_click(toggle, MouseButton::Left);
        h.draw();
        let collapsed = bounds("floating-board-card-0").unwrap();
        assert_eq!(collapsed.origin, expanded.origin);
        assert!(collapsed.size.height + px(50.) < expanded.size.height);
        h.window.simulate_click(toggle, MouseButton::Left);
        h.draw();
        assert_eq!(bounds("floating-board-card-0").unwrap(), expanded);
        h.read(|app, _| {
            assert!(app.board_is_open(0));
            assert_eq!(app.sessions[0].list.logical_scroll_top(), anchor);
            assert_eq!(app.sessions[0].messages.len(), 1);
        });
    }
}

#[test]
fn hovering_a_paged_plan_tracks_the_current_step_and_closes_on_leave() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![Message::Assistant("Working".into())],
        );
        let update = |h: &mut Harness, body: &str| {
            h.update(|app, _, cx| {
                let s = &mut app.sessions[0];
                s.running = true;
                s.apply_host_info(
                    serde_json::from_value(serde_json::json!({
                        "taskPlan": { "current": true, "body": body, "updatedAt": 1000 }
                    }))
                    .unwrap(),
                );
                cx.notify();
            });
            h.draw();
        };
        update(&mut h, "[>] Read\n[ ] Test");
        let trigger = bounds("header-plan").unwrap();
        h.window.simulate_mouse_move(trigger.center());
        h.draw();
        h.app.advance_clock(Duration::from_millis(125));
        h.draw();
        let popup = bounds("header-popup").unwrap();
        assert!(bounds("plan-updated").is_ok());
        let first = bounds("plan-running").unwrap();
        h.window.simulate_mouse_move(popup.center());
        h.draw();
        h.app.advance_clock(Duration::from_millis(250));
        h.draw();
        assert!(bounds("header-popup").is_ok());
        update(&mut h, "[x] Read\n[>] Test");
        assert!(bounds("plan-running").unwrap().top() > first.top());
        h.window
            .simulate_mouse_move(gpui::point(px(10.), px(height - 12.)));
        h.draw();
        h.app.advance_clock(Duration::from_millis(250));
        h.draw();
        assert!(bounds("header-popup").is_err());
        assert!(bounds("header-plan").is_ok());
    }
}

#[test]
fn plan_links_show_waiting_children_across_collapsed_steps_and_jump_to_the_session() {
    let mut h = Harness::new(false, true, 1280., 780., vec![]);
    let (_commands, root, child) = family(&mut h);
    h.update(|app, _, cx| {
        app.sessions[child].waiting = true;
        let parent = &mut app.sessions[root];
        parent.running = true;
        parent.apply_host_info(
            serde_json::from_value(json!({
                "taskPlan": {
                    "current": true,
                    "body": "[x] Draft\n[>] Review",
                    "steps": [{"children":["reference"]}, {"children":["foreign"]}]
                }
            }))
            .unwrap(),
        );
        cx.notify();
    });
    h.draw();
    click(&mut h, "header-plan");
    assert!(bounds("plan-panel-fact").is_ok());
    assert!(bounds("plan-kid-2").is_err());
    click(&mut h, "plan-line-0");
    assert!(bounds("plan-kid-2").is_ok());
    click(&mut h, "plan-kid-2");
    h.read(|app, _| assert_eq!(app.active, child));
    assert!(bounds("header-popup").is_err());
}

#[test]
fn long_plan_folds_its_prefix_and_pins_when_expanded() {
    let mut h = Harness::new(
        true,
        false,
        1120.,
        740.,
        vec![Message::User("Review".into())],
    );
    let body = format!("{}[>] Review\n[ ] Finish", "[x] Done\n".repeat(7));
    h.update(|app, _, cx| {
        let s = &mut app.sessions[0];
        s.running = true;
        s.waiting = true;
        s.set_fixture_plan(&body);
        cx.notify();
    });
    h.draw();
    h.window
        .simulate_mouse_move(bounds("header-plan").unwrap().center());
    h.draw();
    h.app.advance_clock(Duration::from_millis(125));
    h.draw();
    assert!(bounds("plan-panel-fact").is_ok());
    assert!(bounds("plan-line-0").is_err());
    assert!(bounds("plan-line-6").is_ok());
    h.window.simulate_click(
        bounds("plan-fold-early").unwrap().center(),
        MouseButton::Left,
    );
    h.draw();
    assert!(bounds("plan-line-0").is_ok());
    h.window.simulate_mouse_move(gpui::point(px(10.), px(720.)));
    h.draw();
    h.app.advance_clock(Duration::from_millis(250));
    h.draw();
    assert!(bounds("header-popup").is_ok());
    h.window.simulate_click(
        bounds("plan-fold-early").unwrap().center(),
        MouseButton::Left,
    );
    h.draw();
    assert!(bounds("plan-line-0").is_err());
}

#[test]
fn long_plans_render_the_visible_rows_and_scroll_without_moving_the_thread() {
    let items = (0..240)
        .map(|i| format!("[ ] Step {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut h = Harness::new(
        false,
        true,
        1120.,
        740.,
        vec![Message::User("Review".into())],
    );
    h.update(|app, _, cx| {
        app.sessions[0].set_fixture_plan(&items);
        app.sessions[0].running = true;
        cx.notify();
    });
    h.draw();
    let trigger = bounds("header-plan").unwrap();
    h.window.simulate_click(trigger.center(), MouseButton::Left);
    h.draw();
    let surface = bounds("header-popup").unwrap();
    assert!(bounds("plan-line-0").is_ok());
    assert!(bounds("plan-line-239").is_err());
    let before = h.read(|app, _| app.sessions[0].list.logical_scroll_top());
    h.window.simulate_mouse_move(surface.center());
    h.window
        .simulate_scroll(surface.center(), gpui::point(px(0.), px(-340.)));
    h.draw();
    assert!(bounds("plan-line-0").is_err());
    assert!(bounds("plan-line-12").is_ok());
    h.read(|app, _| assert_eq!(before, app.sessions[0].list.logical_scroll_top()));
    h.window
        .simulate_click(bounds("plan-line-12").unwrap().center(), MouseButton::Left);
    h.draw();
    assert!(bounds("header-popup").is_ok());
    h.read(|app, _| assert_eq!(before, app.sessions[0].list.logical_scroll_top()));
    h.window.simulate_keystroke("escape");
    h.draw();
    assert!(bounds("header-popup").is_err());
}

#[test]
fn title_bar_plan_opens_without_covering_controls_and_dismisses_before_escape_stops_the_turn() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![Message::User("Review".into())],
        );
        h.update(|app, _, cx| {
            app.sessions[0].set_fixture_plan(
                "[x] Read\n[>] Check a long task name in both languages 检查任务\n[ ] Save",
            );
            app.sessions[0].running = true;
            cx.notify();
        });
        h.draw();
        let trigger = bounds("header-plan").unwrap();
        assert!(trigger.left() > bounds("session-more").unwrap().right());
        assert!(trigger.right() < bounds("toggle-panel").unwrap().left());
        h.window.simulate_mouse_move(trigger.center());
        h.window.simulate_click(trigger.center(), MouseButton::Left);
        h.draw();
        let popup = bounds("header-popup").unwrap();
        assert!(popup.top() > trigger.bottom() && popup.right() <= px(width));
        h.window.simulate_keystroke("escape");
        h.draw();
        assert!(bounds("header-popup").is_err());
        h.read(|app, _| assert!(app.sessions[0].running));
        h.update(|app, _, cx| {
            let s = &mut app.sessions[0];
            s.running = false;
            s.set_fixture_plan("[x] Read\n[x] Checked\n[x] Saved");
            cx.notify();
        });
        h.draw();
        assert!(bounds("header-plan").is_err());
    }
}
