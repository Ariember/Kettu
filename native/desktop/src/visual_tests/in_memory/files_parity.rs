use super::{CASES, Harness, Message, MouseButton, bounds, px};
use crate::{
    files_live::Tree,
    host::{CommandLine, Host},
};
use gpui::{Modifiers, MouseDownEvent, MouseUpEvent};
use serde_json::json;

fn files(
    zh: bool,
    dark: bool,
    width: f32,
    height: f32,
) -> (Harness, async_channel::Receiver<CommandLine>) {
    let mut h = Harness::new(
        zh,
        dark,
        width,
        height,
        vec![Message::User("Review".into())],
    );
    let (mut host, requests) = Host::fixture();
    host.ready = true;
    h.update(|app, window, cx| {
        app.host = Some(host);
        app.settings.usage_local_scan = false;
        app.sessions[0].project = "E:/project".into();
        app.live.get_or_insert_default().projects.push(
            serde_json::from_value(json!({"path":"E:/project", "name":"project", "missing":false}))
                .unwrap(),
        );
        app.focus_file_search(window, cx);
        let index = app.file_project_index().unwrap();
        let mut paths = (0..40)
            .map(|i| format!("doc-{i:02}.txt"))
            .collect::<Vec<_>>();
        paths.push("sample-dir/inside.txt".into());
        app.live_files.projects.entry(index).or_default().tree = Some(
            Tree::parse(
                json!({
                    "paths":paths, "ignored":["hidden.txt"],
                    "externalSymlinks":["outside"], "truncated":false
                }),
                None,
            )
            .unwrap(),
        );
    });
    h.draw();
    (h, requests)
}

fn key(h: &mut Harness, key: &str) {
    h.window.simulate_keystroke(key);
    h.draw();
}

#[test]
fn tree_selection_extends_from_anchor_across_virtual_rows_without_opening_them() {
    for (zh, dark, width, height) in CASES {
        let (mut h, _requests) = files(zh, dark, width, height);
        h.update(|app, window, cx| app.focus_file_search(window, cx));
        h.draw();
        let before = h.read(|app, _| app.file_tab_state().0);
        let wide = h.read(|app, _| {
            let ws = &app.live_files.projects[&app.file_project_index().unwrap()];
            let visible = ws.visible.as_ref().unwrap();
            assert_eq!(visible.rows.len(), 42);
            assert_eq!(visible.rows[0].entry.path.as_ref(), "sample-dir");
            ws.wide.unwrap()
        });
        let folder = bounds("live-file-row-0").unwrap();
        h.window.simulate_click(folder.center(), MouseButton::Left);
        h.draw();
        h.read(|app, _| {
            let ws = &app.live_files.projects[&app.file_project_index().unwrap()];
            let visible = ws.visible.as_ref().unwrap();
            assert_eq!(visible.rows.len(), 43, "width={width}, wide={wide}");
            assert!(visible.rows[0].expanded);
            assert_eq!(visible.rows[1].entry.path.as_ref(), "sample-dir/inside.txt");
        });
        assert_eq!(bounds("files-narrow-rail").is_ok(), !wide);
        assert!(bounds("live-file-row-42").is_err());
        let position = bounds("live-file-row-1").unwrap().center();
        let modifiers = Modifiers {
            control: true,
            ..Default::default()
        };
        h.window.simulate_event(MouseDownEvent {
            position,
            button: MouseButton::Left,
            modifiers,
            click_count: 1,
            first_mouse: false,
        });
        h.window.simulate_event(MouseUpEvent {
            position,
            button: MouseButton::Left,
            modifiers,
            click_count: 1,
        });
        h.draw();
        let selected = |h: &Harness| {
            h.read(|app, _| {
                app.live_files.projects[&app.file_project_index().unwrap()]
                    .operations
                    .selection
                    .clone()
            })
        };
        let chosen = selected(&h);
        assert_eq!(chosen.len(), 2);
        assert!(chosen.contains("sample-dir") && chosen.contains("sample-dir/inside.txt"));
        key(&mut h, "shift-down");
        let chosen = selected(&h);
        assert_eq!(chosen.len(), 2);
        assert!(chosen.contains("doc-00.txt") && chosen.contains("sample-dir/inside.txt"));
        key(&mut h, "shift-end");
        assert_eq!(selected(&h).len(), 41);
        assert!(bounds("live-file-row-42").unwrap().bottom() <= px(height));
        key(&mut h, "ctrl-a");
        let all = selected(&h);
        assert_eq!(all.len(), 42);
        assert!(!all.contains("outside") && !all.contains("hidden.txt"));
        key(&mut h, "shift-up");
        let range = selected(&h);
        assert_eq!(range.len(), 2);
        assert!(range.contains("doc-38.txt") && range.contains("doc-39.txt"));
        assert_eq!(h.read(|app, _| app.file_tab_state().0), before);
        key(&mut h, "home");
        key(&mut h, "left");
        key(&mut h, "right");
        key(&mut h, "right");
        key(&mut h, "enter");
        h.read(|app, _| assert_eq!(app.file_tab_state().1, Some("inside.txt")));
        if !wide {
            h.update(|app, window, cx| app.focus_file_search(window, cx));
            h.draw();
            let rail = bounds("files-narrow-rail").unwrap();
            let outside = gpui::point(rail.left() - px(8.), rail.center().y);
            h.window.simulate_click(outside, MouseButton::Left);
            h.draw();
            assert!(bounds("files-narrow-rail").is_err());
            h.read(|app, _| assert_eq!(app.file_tab_state().1, Some("inside.txt")));
        }
    }
}

#[test]
fn newly_selected_tab_scrolls_into_view_and_reveals_close_on_hover() {
    for (zh, dark, width, height) in CASES {
        let (mut h, _requests) = files(zh, dark, width, height);
        h.update(|app, _, cx| {
            for i in 0..12 {
                assert!(app.open_live_file(&format!("doc-{i:02}.txt"), true, cx));
            }
        });
        h.draw();
        let count = h.read(|app, _| app.file_tab_state().0);
        let tab = format!("files-tab-{}", count - 1);
        let close = format!("files-close-tab-{}", count - 1);
        let icon = bounds(&tab).unwrap();
        assert!(icon.left() >= px(0.) && icon.right() < px(width));
        h.window.simulate_mouse_move(icon.center());
        h.draw();
        assert_eq!(bounds(&tab).unwrap(), icon);
        let target = bounds(&close).unwrap();
        assert!(target.right() < px(width));
        h.window.simulate_click(target.center(), MouseButton::Left);
        h.draw();
        h.read(|app, _| assert_eq!(app.file_tab_state(), (count - 1, Some("doc-10.txt"))));
    }
}
