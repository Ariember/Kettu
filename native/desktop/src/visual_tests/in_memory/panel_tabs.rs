use super::{CASES, Harness, bounds};
use crate::{
    Message, Pane, Session,
    layout::{CAPTION_ROOM, GAP, TerminalPlacement},
    shell::terminal_dock::{BOTTOM_HEIGHT_KEY_STEP, DEFAULT_BOTTOM_HEIGHT},
};
use gpui::{MouseButton, px};

#[test]
fn surfaces_resize_in_place_and_open_files_by_click() {
    for (zh, dark) in [(false, true), (true, false)] {
        let mut h = Harness::new(zh, dark, 1440., 760., vec![]);
        h.update(|app, window, cx| {
            app.sessions[0].project = "fixture".into();
            app.layout.panel_width = Some(360.);
            app.toggle_panel(window, cx);
        });
        h.draw();
        let terminal = bounds("surface-terminal").unwrap();
        let files = bounds("surface-files").unwrap();
        let git = bounds("surface-git").unwrap();
        assert_eq!(terminal.top(), files.top());
        assert_eq!(terminal.left(), git.left());
        assert!(terminal.bottom() < git.top());
        assert!(terminal.right() < files.left());
        h.window.simulate_click(
            bounds("surface-devices").unwrap().center(),
            MouseButton::Left,
        );
        h.draw();
        h.read(|app, _| assert_eq!(app.pane, Some(Pane::Surfaces)));
        h.update(|app, _, cx| {
            app.layout.panel_width = Some(650.);
            cx.notify();
        });
        h.draw();
        assert_eq!(
            bounds("surface-terminal").unwrap().top(),
            bounds("surface-git").unwrap().top()
        );
        h.window
            .simulate_click(bounds("surface-files").unwrap().center(), MouseButton::Left);
        h.draw();
        h.read(|app, _| assert_eq!(app.pane, Some(Pane::Files)));
        h.window
            .simulate_click(bounds("add-pane").unwrap().center(), MouseButton::Left);
        h.draw();
        assert!(bounds("surface-computer").is_ok());
        h.window.simulate_keystroke("g");
        h.draw();
        h.read(|app, _| assert_eq!(app.pane, Some(Pane::Git)));
    }
}

#[test]
fn live_launcher_loads_one_preview_and_only_offers_usable_session_tools() {
    use crate::host::{Host, Request};
    use serde_json::json;
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![Message::User("Review".into())],
        );
        let (mut host, commands) = Host::fixture();
        host.ready = true;
        h.update(|app, window, cx| {
            app.host = Some(host);
            app.settings.usage_local_scan = false;
            app.settings.board_placement_floating = true;
            app.sessions[0].project = "E:/project".into();
            app.sessions[0]
                .live
                .bind_test_hierarchy("example", None, false);
            app.live.get_or_insert_default().projects.push(
                serde_json::from_value(
                    json!({"path":"E:/project","name":"project","missing":false}),
                )
                .unwrap(),
            );
            app.layout.panel_width = Some(560.);
            app.toggle_panel(window, cx);
        });
        h.draw();
        let mut previews = 0;
        let mut probes = 0;
        h.update(|app, window, cx| {
            while let Ok(command) = commands.try_recv() {
                if let Request::Service {
                    service,
                    token,
                    data,
                } = command.request
                {
                    match service {
                        "files" => {
                            previews += 1;
                            assert_eq!(data, json!({"action":"launcher","project":"E:/project"}));
                            app.receive_files(
                                0,
                                token,
                                Ok(json!({
                                    "branch":"feature/panel","clean":true,"changes":[],
                                    "roots":[{"name":"assets","folder":true}]
                                })),
                                window,
                                cx,
                            );
                        }
                        "devices" => {
                            probes += 1;
                            assert_eq!(data, json!({"action":"list"}));
                            app.receive_devices(
                                0,
                                token,
                                Ok(json!({
                                    "action":"list","session":"example","revision":1,
                                    "environment":{"ios":false,"android":false,"iosStream":false},
                                    "devices":[]
                                })),
                                window,
                                cx,
                            );
                        }
                        _ => {}
                    }
                }
            }
            assert!(app.launcher_missing_sdk());
        });
        assert_eq!((previews, probes), (1, 1));
        h.draw();
        assert!(bounds("surface-side-chat").is_err());
        assert!(bounds("surface-swarm").is_err());
        assert!(bounds("surface-requests").is_ok());
        h.window.simulate_keystroke("d");
        h.draw();
        h.read(|app, _| assert_eq!(app.pane, Some(Pane::Surfaces)));
        while let Ok(command) = commands.try_recv() {
            assert!(!matches!(
                command.request,
                Request::Service {
                    service: "files" | "devices",
                    ..
                }
            ));
        }
        h.window.simulate_keystroke("r");
        h.draw();
        h.read(|app, _| assert_eq!(app.pane, Some(Pane::Requests)));
    }
}

#[test]
fn file_editor_keeps_verbatim_source_through_edit_and_save() {
    use crate::{
        files_live::Document,
        host::{Host, Request},
    };
    use gpui::Focusable as _;
    use serde_json::json;

    const ROOT: &str = "E:/project";
    const PATH: &str = "src/live-settings.ts";
    const SOURCE: &str = "const token: string = 'example'\nconst label = '<redacted>'";
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![Message::User("Test".into())]);
        let (mut host, requests) = Host::fixture();
        host.ready = true;
        h.update(|app, _, cx| {
            app.host = Some(host);
            app.settings.usage_local_scan = false;
            app.sessions[0].project = ROOT.into();
            app.live.get_or_insert_default().projects.push(
                serde_json::from_value(json!({"path": ROOT, "name": "project", "missing": false}))
                    .unwrap(),
            );
            assert!(app.open_live_file(PATH, true, cx));
        });
        h.draw();
        let file_request = |action: &str| {
            while let Ok(line) = requests.try_recv() {
                if let Request::Service {
                    service: "files",
                    token,
                    data,
                } = line.request
                    && data["action"] == action
                {
                    assert_eq!(data["path"], PATH);
                    assert_eq!(data["editor"], true);
                    return (token, data);
                }
            }
            panic!("missing files request: {action}");
        };
        let (token, _) = file_request("read");
        h.update(|app, window, cx| {
            app.receive_files(
                0,
                token,
                Ok(json!({
                    "kind":"text", "text":SOURCE, "size":SOURCE.len(),
                    "version":"a".repeat(64), "redacted":false
                })),
                window,
                cx,
            );
        });
        h.draw();
        h.update(|app, window, cx| {
            let workspace = &app.live_files.projects[&app.file_project_index().unwrap()];
            let Document::Text(doc) = &workspace.documents[PATH] else {
                panic!("expected a text editor");
            };
            assert!(!doc.redacted && doc.version.is_some());
            let editor = doc.editor.read(cx);
            assert_eq!(editor.language_name().as_ref(), "typescript");
            assert_eq!(editor.value().as_ref(), SOURCE);
            editor.focus_handle(cx).focus(window, cx);
        });
        h.draw();
        h.window.simulate_keystroke("ctrl-end");
        h.window.simulate_input(" // edit");
        h.draw();
        h.window.simulate_keystroke("ctrl-s");
        h.draw();
        let (_, saved) = file_request("write");
        assert_eq!(saved["version"], "a".repeat(64));
        assert_eq!(saved["text"], format!("{SOURCE} // edit"));
    }
}

#[test]
fn tab_context_menu_returns_focus_for_keyboard_navigation() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![Message::User("Test".into())]);
        h.update(|app, _, cx| {
            app.show_pane(Some(Pane::Git), cx);
            app.show_pane(Some(Pane::Files), cx);
        });
        h.draw();
        let files = bounds("tab-Files").unwrap();
        h.window.simulate_click(files.center(), MouseButton::Right);
        h.draw();
        assert!(bounds("tab-action-0").is_ok());
        h.window.simulate_keystroke("escape");
        h.draw();
        assert!(bounds("tab-action-0").is_err());
        for (key, expected) in [
            ("left", Pane::Git),
            ("left", Pane::Files),
            ("home", Pane::Git),
            ("end", Pane::Files),
            ("right", Pane::Git),
        ] {
            h.window.simulate_keystroke(key);
            h.draw();
            h.read(|app, _| assert_eq!(app.pane, Some(expected), "{key}"));
        }
    }
}

#[test]
fn keyboard_menu_skips_unavailable_actions_and_returns_to_the_selected_tab() {
    for (zh, dark) in [(true, false), (false, true)] {
        let mut h = Harness::new(zh, dark, 1380., 820., vec![Message::User("Test".into())]);
        h.update(|app, _, cx| {
            app.show_pane(Some(Pane::Git), cx);
            app.show_pane(Some(Pane::Files), cx);
        });
        h.draw();
        let files = bounds("tab-Files").unwrap();
        h.window.simulate_click(files.center(), MouseButton::Right);
        h.draw();
        h.window.simulate_keystroke("escape");
        h.draw();
        let focused = h.update(|_, window, cx| window.focused(cx).unwrap());
        assert!(focused.tab_stop);
        h.window.simulate_keystroke("shift-f10");
        h.draw();
        assert!(bounds("tab-action-0").unwrap().top() >= files.bottom());
        assert!(bounds("tab-action-2").is_ok());
        h.window.simulate_keystroke("end");
        h.window.simulate_keystroke("enter");
        h.draw();
        h.update(|app, window, _| {
            assert!(focused.is_focused(window));
            assert_eq!(app.sessions[0].panel.tabs, [Pane::Files]);
            assert_eq!(app.pane, Some(Pane::Files));
        });
    }
}

#[test]
fn board_mark_distinguishes_new_work_from_waiting_children_and_clears_when_read() {
    let mut h = Harness::new(true, true, 1540., 860., vec![Message::User("Test".into())]);
    h.update(|app, _, cx| {
        app.layout.panel_width = Some(650.);
        app.sessions[0].live.bind_test_hierarchy("root", None, true);
        let mut child = Session::new(
            String::new(),
            "Child",
            "CodexMark",
            vec![Message::User("Continue".into())],
        );
        child.live.bind_test_hierarchy("worker", Some("root"), true);
        app.sessions.push(child);
        app.show_pane(Some(Pane::Board), cx);
        app.show_pane(Some(Pane::Git), cx);
    });
    h.draw();
    assert!(bounds("tab-status-Board").is_err());
    h.update(|app, _, cx| {
        app.sessions[1].running = true;
        cx.notify();
    });
    h.draw();
    let mark = bounds("tab-status-Board").unwrap();
    let icon = bounds("tab-Board").unwrap();
    assert!(mark.left() > icon.right());
    h.window.simulate_mouse_move(icon.center());
    h.draw();
    assert!(bounds("tab-status-Board").is_err());
    h.window
        .simulate_mouse_move(bounds("tab-Git").unwrap().center());
    h.draw();
    assert!(bounds("tab-status-Board").is_ok());
    h.update(|app, _, cx| {
        app.sessions[1].waiting = true;
        cx.notify();
    });
    h.draw();
    assert!(bounds("tab-number-Board").is_ok());
    assert!(bounds("tab-status-Board").is_err());
    h.window.simulate_click(icon.center(), MouseButton::Left);
    h.draw();
    h.read(|app, _| assert_eq!(app.pane, Some(Pane::Board)));
    assert!(bounds("tab-number-Board").is_err());
    h.update(|app, _, cx| {
        app.sessions[1].waiting = false;
        app.sessions[1].running = false;
        app.show_pane(Some(Pane::Git), cx);
    });
    h.draw();
    assert!(bounds("tab-status-Board").is_err());
}

#[test]
fn compact_tabs_leave_add_and_overflow_controls_reachable() {
    for (zh, dark) in [(false, false), (true, true)] {
        let mut h = Harness::new(zh, dark, 1380., 860., vec![Message::User("Test".into())]);
        h.update(|app, _, cx| {
            app.layout.panel_width = Some(360.);
            app.sessions[app.active].panel.tabs = vec![
                Pane::Git,
                Pane::Artifacts,
                Pane::Requests,
                Pane::Board,
                Pane::Files,
            ];
            app.show_pane(Some(Pane::Files), cx);
        });
        h.draw();
        let add = bounds("add-pane").unwrap();
        let list = bounds("panel-tabs-list").unwrap();
        let close = bounds("close-side-panel").unwrap();
        assert!(add.right() < list.left() && list.right() < close.left());
        h.window.simulate_click(list.center(), MouseButton::Left);
        h.draw();
        assert!(bounds("tab-group-0").is_ok());
        assert!(bounds("tab-action-4").is_ok());
        h.window.simulate_keystroke("home");
        h.window.simulate_keystroke("enter");
        h.draw();
        h.read(|app, _| assert_eq!(app.pane, Some(Pane::Git)));
        assert!(bounds("tab-action-0").is_err());
    }
}

#[test]
fn minimum_side_terminal_keeps_the_selected_tab_and_tools_in_view() {
    for (zh, dark, ui_size, zoom) in [
        (true, false, 16, 100),
        (false, true, 16, 200),
        (true, true, 12, 80),
    ] {
        let mut h = Harness::new(zh, dark, 1380., 600., vec![Message::User("Test".into())]);
        h.update(|app, _, cx| {
            app.settings.ui_size = ui_size;
            app.settings.zoom_pct = zoom;
            app.settings.sync_typography_to_theme(&mut app.theme);
            app.layout.panel_width = Some(360.);
            let mut tabs = vec![Pane::Git];
            if zoom == 200 {
                tabs.extend([
                    Pane::Board,
                    Pane::Deck,
                    Pane::Artifacts,
                    Pane::Devices,
                    Pane::Swarm,
                    Pane::SideChat,
                    Pane::Requests,
                    Pane::Files,
                ]);
            }
            app.sessions[app.active].panel.tabs = tabs;
            app.new_terminal_tab(cx);
        });
        h.draw();
        let face = bounds("selected-tab-face").unwrap();
        let terminal = bounds("tab-Terminal").unwrap();
        let close = bounds("tab-close").unwrap();
        let add = bounds("add-pane").unwrap();
        let list = bounds("panel-tabs-list").unwrap();
        let dock = bounds("move-terminal-bottom").unwrap();
        let expand = bounds("expand-pane").unwrap();
        let hide = bounds("close-side-panel").unwrap();
        assert!(face.left() >= px(1380. - GAP - 360.) && face.right() < add.left());
        assert!(face.contains(&terminal.center()) && face.contains(&close.center()));
        assert!(terminal.right() < close.left());
        assert!(add.right() < list.left() && list.right() < dock.left());
        assert!(dock.right() < expand.left() && expand.right() < hide.left());
        assert!(hide.right() <= px(1380. - GAP - CAPTION_ROOM));

        h.window.simulate_click(list.center(), MouseButton::Left);
        h.draw();
        assert!(bounds("tab-action-0").is_ok());
        if zoom == 200 {
            h.window.simulate_keystroke("end");
            h.draw();
            let last = bounds("tab-action-9").unwrap();
            assert!(last.top() > px(0.) && last.bottom() < px(600.));
        }
        h.window.simulate_keystroke("home");
        h.draw();
        h.window.simulate_keystroke("enter");
        h.draw();
        h.read(|app, _| assert_eq!(app.pane, Some(Pane::Git)));
        h.window
            .simulate_click(bounds("tab-Git").unwrap().center(), MouseButton::Right);
        h.draw();
        h.window.simulate_keystroke("escape");
        h.draw();
        h.window.simulate_keystroke("end");
        h.draw();
        h.read(|app, _| assert_eq!(app.pane, Some(Pane::Terminal)));
        h.window
            .simulate_click(bounds("tab-close").unwrap().center(), MouseButton::Left);
        h.draw();
        h.read(|app, _| {
            assert!(
                !app.sessions[app.active]
                    .panel
                    .tabs
                    .contains(&Pane::Terminal)
            );
            assert_eq!(
                app.pane,
                Some(if zoom == 200 { Pane::Files } else { Pane::Git })
            );
        });
    }
}

#[test]
fn bottom_terminal_combines_the_strip_and_tools_and_preserves_tabs_when_moved() {
    for (zh, dark) in [(false, false), (true, true)] {
        let mut h = Harness::new(zh, dark, 1380., 860., vec![Message::User("Test".into())]);
        h.update(|app, _, cx| app.new_terminal_tab(cx));
        h.draw();
        let count = h.read(|app, _| app.terminal_tab_state().0);
        assert!(count > 0);
        assert!(bounds("move-terminal-to-side").is_err());
        let move_down = bounds("move-terminal-bottom").unwrap();
        h.window
            .simulate_click(move_down.center(), MouseButton::Left);
        h.draw();
        h.read(|app, _| {
            assert_eq!(app.layout.terminal_placement, TerminalPlacement::Bottom);
            assert!(app.terminal_bottom_open());
            assert_eq!(app.terminal_tab_state().0, count);
        });
        let strip = bounds("terminal-strip").unwrap();
        let hide = bounds("hide-bottom-terminal").unwrap();
        let side = bounds("move-terminal-to-side").unwrap();
        assert_eq!(strip.size.height, px(38.));
        assert!((strip.center().y - hide.center().y).abs() <= px(1.));
        assert!(strip.right() <= side.left() && side.right() <= hide.left());
        let divider = bounds("resize-bottom-terminal").unwrap();
        assert!((strip.top() - divider.bottom()).abs() <= px(2.));
        h.window.simulate_mouse_move(divider.center());
        h.draw();
        let grip = bounds("bottom-terminal-grip").unwrap();
        assert_eq!(grip.size, gpui::size(px(48.), px(4.)));
        h.window.simulate_click(divider.center(), MouseButton::Left);
        h.window.simulate_keystroke("up");
        h.draw();
        h.read(|app, _| {
            assert_eq!(
                app.layout.bottom_terminal_height,
                DEFAULT_BOTTOM_HEIGHT + BOTTOM_HEIGHT_KEY_STEP
            );
        });
        h.window.simulate_keystroke("home");
        h.draw();
        h.read(|app, _| assert_eq!(app.layout.bottom_terminal_height, DEFAULT_BOTTOM_HEIGHT));
        h.window.simulate_click(
            bounds("move-terminal-to-side").unwrap().center(),
            MouseButton::Left,
        );
        h.draw();
        h.update(|app, window, cx| {
            assert_eq!(app.layout.terminal_placement, TerminalPlacement::Side);
            assert_eq!(app.pane, Some(Pane::Terminal));
            assert_eq!(app.terminal_tab_state().0, count);
            assert!(app.terminal_inner_focused(window, cx));
        });
        assert!(bounds("hide-bottom-terminal").is_err());
    }
}
