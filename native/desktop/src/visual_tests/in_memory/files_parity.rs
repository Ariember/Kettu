use super::{CASES, Harness, Message, MouseButton, bounds, px};
use crate::{
    files_live::{Action, Document, ExtendedAction, Pending, PendingExtended, Tree},
    host::{CommandLine, Host, Request},
};
use gpui::{Focusable as _, Modifiers, MouseDownEvent, MouseUpEvent};
use serde_json::{Value, json};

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

fn file_request(requests: &async_channel::Receiver<CommandLine>, action: &str) -> (u32, Value) {
    while let Ok(line) = requests.try_recv() {
        if let Request::Service {
            service: "files",
            token,
            data,
        } = line.request
            && data["action"] == action
        {
            return (token, data);
        }
    }
    panic!("missing files request: {action}");
}

fn load_text(h: &mut Harness, requests: &async_channel::Receiver<CommandLine>, path: &str) {
    h.update(|app, _, cx| assert!(app.open_live_file(path, false, cx)));
    h.draw();
    let (token, data) = file_request(requests, "read");
    assert_eq!(data["path"], path);
    h.update(|app, window, cx| {
        app.receive_files(
            0,
            token,
            Ok(json!({
                "kind":"text", "text":"base", "size":4, "version":"a".repeat(64), "redacted":false
            })),
            window,
            cx,
        );
        let ws = &app.live_files.projects[&app.file_project_index().unwrap()];
        let Document::Text(text) = &ws.documents[path] else {
            panic!("expected text")
        };
        text.editor.read(cx).focus_handle(cx).focus(window, cx);
    });
    h.draw();
    key(h, "ctrl-end");
}

fn pending_ext(h: &mut Harness, action: ExtendedAction) -> u32 {
    h.update(|app, _, cx| {
        let index = app.file_project_index().unwrap();
        let ws = app.live_files.projects.get_mut(&index).unwrap();
        ws.ext_pending.insert(
            u32::MAX,
            PendingExtended {
                id: 0,
                project: "E:/project".into(),
                action,
            },
        );
        cx.notify();
    });
    u32::MAX
}

#[test]
fn editing_after_rename_or_folder_move_saves_the_new_path_on_close() {
    const PATH: &str = "sample-dir/inside.txt";
    for (zh, dark, width, height) in CASES {
        let (mut h, requests) = files(zh, dark, width, height);
        load_text(&mut h, &requests, PATH);
        h.window.simulate_input(" one");
        h.draw();
        let moved = if zh {
            "dst/sample-dir/inside.txt"
        } else {
            "renamed.txt"
        };
        if zh {
            let token = pending_ext(
                &mut h,
                ExtendedAction::Move {
                    paths: vec!["sample-dir".into()],
                    folder: "dst".into(),
                },
            );
            h.update(|app, window, cx| {
                app.receive_files(
                    0,
                    token,
                    Ok(json!({"paths":["dst/sample-dir"]})),
                    window,
                    cx,
                );
            });
        } else {
            h.update(|app, window, cx| {
                let index = app.file_project_index().unwrap();
                app.live_files
                    .projects
                    .get_mut(&index)
                    .unwrap()
                    .pending
                    .insert(
                        u32::MAX,
                        Pending {
                            id: 0,
                            project: "E:/project".into(),
                            action: Action::Rename {
                                from: PATH.into(),
                                to: moved.into(),
                            },
                        },
                    );
                app.receive_files(0, u32::MAX, Ok(Value::Null), window, cx);
            });
        }
        h.draw();
        key(&mut h, "ctrl-s");
        let (token, first) = file_request(&requests, "write");
        assert_eq!(first["path"], moved);
        assert_eq!(first["text"], "base one");
        h.update(|app, window, cx| {
            app.receive_files(
                0,
                token,
                Ok(json!({"version":"b".repeat(64),"size":8})),
                window,
                cx,
            );
        });
        h.draw();
        h.window.simulate_input(" two");
        h.draw();
        h.update(|app, window, cx| {
            let ws = &app.live_files.projects[&app.file_project_index().unwrap()];
            assert!(ws.documents[moved].dirty());
            assert!(app.close_active_file(window, cx));
            assert_eq!(app.file_tab_state().0, 1);
        });
        let (token, second) = file_request(&requests, "write");
        assert_eq!(second["path"], moved);
        assert_eq!(second["version"], "b".repeat(64));
        assert_eq!(second["text"], "base one two");
        h.update(|app, window, cx| {
            app.receive_files(
                0,
                token,
                Ok(json!({"version":"c".repeat(64),"size":12})),
                window,
                cx,
            );
            assert_eq!(app.file_tab_state().0, 0);
        });
    }
}

#[test]
fn encoding_change_blocks_input_and_preserves_a_racing_edit() {
    let path = "doc-00.txt";
    let (mut h, requests) = files(false, true, 1380., 860.);
    load_text(&mut h, &requests, path);
    let change = || ExtendedAction::SetEncoding {
        path: path.into(),
        encoding: None,
        repository: false,
    };
    let token = pending_ext(&mut h, change());
    h.draw();
    h.window.simulate_input(" blocked");
    h.update(|app, window, cx| {
        let ws = &app.live_files.projects[&app.file_project_index().unwrap()];
        let Document::Text(text) = &ws.documents[path] else {
            panic!("expected text")
        };
        assert_eq!(text.editor.read(cx).value().as_ref(), "base");
        app.receive_files(0, token, Err("request_failed".into()), window, cx);
    });
    h.draw();
    h.window.simulate_input(" kept");
    h.draw();
    let token = pending_ext(&mut h, change());
    h.update(|app, window, cx| {
        app.receive_files(0, token, Ok(Value::Null), window, cx);
        let ws = &app.live_files.projects[&app.file_project_index().unwrap()];
        let Document::Text(text) = &ws.documents[path] else {
            panic!("expected text")
        };
        assert!(text.dirty);
        assert_eq!(text.editor.read(cx).value().as_ref(), "base kept");
    });
}

#[test]
fn saved_copy_and_watch_events_follow_the_attached_root() {
    let (mut h, requests) = files(true, false, 1380., 860.);
    load_text(&mut h, &requests, "doc-00.txt");
    let token = pending_ext(
        &mut h,
        ExtendedAction::SaveCopy {
            source_path: "E:/other\0doc.txt".into(),
        },
    );
    h.update(|app, window, cx| {
        app.receive_files(
            0,
            token,
            Ok(json!({"path":"doc-00.txt","version":"a".repeat(64),"size":4})),
            window,
            cx,
        );
    });
    h.draw();
    let (token, data) = file_request(&requests, "read");
    assert_eq!(data["root"], "E:/other");
    assert_eq!(data["path"], "doc-00.txt");
    let change = json!({"event":"changed","project":"E:/project","root":"E:/other"});
    let reply =
        json!({"kind":"text","version":"a".repeat(64),"text":"copy","size":4,"redacted":false});
    h.update(|app, window, cx| {
        app.receive_files(0, token, Ok(reply.clone()), window, cx);
        app.receive_files(0, 0, Ok(change.clone()), window, cx);
    });
    h.draw();
    let (token, data) = file_request(&requests, "read");
    assert_eq!(data["root"], "E:/other");
    h.update(|app, window, cx| {
        app.receive_files(0, token, Ok(reply), window, cx);
        let ws = &app.live_files.projects[&app.file_project_index().unwrap()];
        assert!(ws.documents.contains_key("doc-00.txt"));
        let Document::Text(text) = &ws.documents["E:/other\0doc-00.txt"] else {
            panic!("expected text")
        };
        text.editor.read(cx).focus_handle(cx).focus(window, cx);
    });
    h.draw();
    h.window.simulate_input("edited");
    h.draw();
    h.update(|app, window, cx| app.receive_files(0, 0, Ok(change), window, cx));
    h.draw();
    let (_, data) = file_request(&requests, "probe");
    assert_eq!(data["root"], "E:/other");
    assert_eq!(data["path"], "doc-00.txt");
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
