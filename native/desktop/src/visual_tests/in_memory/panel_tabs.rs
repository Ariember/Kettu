use super::{CASES, Harness, bounds};
use crate::{
    Message, Pane,
    layout::{CAPTION_ROOM, GAP, TerminalPlacement},
    shell::terminal_dock::{BOTTOM_HEIGHT_KEY_STEP, DEFAULT_BOTTOM_HEIGHT},
};
use gpui::{MouseButton, px};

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
