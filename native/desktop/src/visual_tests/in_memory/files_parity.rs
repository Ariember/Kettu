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

#[test]
fn file_upload_resumes_on_return_and_advances_after_late_conflicts() {
    use crate::files_live::{ReplaceChoice, UploadItem, UploadSource};
    for (zh, dark, width, height) in CASES {
        let (mut h, requests) = files(zh, dark, width, height);
        let index = h.update(|app, _, cx| {
            app.sessions.push(super::Session::new(
                "E:/other".into(),
                "Other",
                "CodexMark",
                vec![],
            ));
            let index = app.file_project_index().unwrap();
            let items =
                ["first.txt", "second.txt", "third.txt", "last.txt"].map(|name| UploadItem {
                    name: name.into(),
                    folder_entry: false,
                    source: UploadSource::Base64 {
                        data: "YQ==".into(),
                        size: 1,
                    },
                });
            app.live_files
                .projects
                .get_mut(&index)
                .unwrap()
                .upload
                .start(String::new(), "project".into(), items.into());
            cx.notify();
            index
        });
        h.draw();
        let (first, data) = file_request(&requests, "upload");
        assert_eq!(data["name"], "first.txt");
        h.update(|app, window, cx| {
            app.active = 1;
            app.receive_files(
                0,
                first,
                Ok(json!({"path":"first.txt","size":1})),
                window,
                cx,
            );
            cx.notify();
        });
        h.draw();
        assert!(h.read(|app, _| app.live_files.projects[&index].upload.ready()));
        h.update(|app, _, cx| {
            app.active = 0;
            cx.notify();
        });
        h.draw();
        let (second, data) = file_request(&requests, "upload");
        assert_eq!(data["name"], "second.txt");
        assert_eq!(data["project"], "E:/project");
        h.update(|app, window, cx| {
            app.receive_files(0, second, Err("conflict".into()), window, cx)
        });
        h.draw();
        h.update(|app, _, cx| {
            let queue = &mut app.live_files.projects.get_mut(&index).unwrap().upload;
            assert_eq!(queue.asking().unwrap().name, "second.txt");
            assert!(!queue.ready());
            queue.answer_conflict(ReplaceChoice::Skip, true);
            cx.notify();
        });
        h.draw();
        let (third, data) = file_request(&requests, "upload");
        assert_eq!(data["name"], "third.txt");
        h.update(|app, window, cx| app.receive_files(0, third, Err("conflict".into()), window, cx));
        let (last, data) = file_request(&requests, "upload");
        assert_eq!(data["name"], "last.txt");
        h.update(|app, window, cx| {
            app.receive_files(0, last, Ok(json!({"path":"last.txt","size":1})), window, cx);
            assert!(!app.live_files.projects[&index].upload.active());
        });
    }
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
fn file_rail_more_menu_toggles_ignored_entries() {
    let (mut h, _requests) = files(true, false, 1380., 860.);
    for shown in [true, false] {
        h.window.simulate_click(
            bounds("files-rail-more").unwrap().center(),
            MouseButton::Left,
        );
        h.draw();
        h.window.simulate_click(
            bounds("files-rail-menu-ViewIcon").unwrap().center(),
            MouseButton::Left,
        );
        h.draw();
        h.read(|app, _| {
            let ws = &app.live_files.projects[&app.file_project_index().unwrap()];
            let visible = ws.visible.as_ref().unwrap();
            assert_eq!(visible.show_ignored, shown);
            assert_eq!(visible.rows.iter().any(|row| row.entry.ignored), shown);
        });
    }
}

#[test]
fn file_rail_resizes_and_keeps_its_width_when_reopened() {
    for (zh, dark, width, height) in CASES {
        let (mut h, _requests) = files(zh, dark, width, height);
        let grip = || bounds("files-rail-resizer").unwrap().center();
        let start = grip();
        let toggle = bounds("files-toggle-rail").unwrap().center();
        assert!(bounds("files-rail-more").is_ok());
        h.window.simulate_mouse_down(start, MouseButton::Left);
        for delta in [8., 32.] {
            h.window.simulate_event(gpui::MouseMoveEvent {
                position: gpui::point(start.x + px(delta), start.y),
                pressed_button: Some(MouseButton::Left),
                modifiers: Default::default(),
            });
            h.draw();
        }
        let resized = grip();
        assert!((resized.x - start.x - px(32.)).abs() <= px(1.));
        h.window.simulate_mouse_up(resized, MouseButton::Left);
        h.draw();
        h.window.simulate_click(toggle, MouseButton::Left);
        h.draw();
        assert!(bounds("files-rail-resizer").is_err());
        h.window.simulate_click(toggle, MouseButton::Left);
        h.draw();
        assert_eq!(grip(), resized);
        h.window.simulate_click(grip(), MouseButton::Left);
        key(&mut h, "left");
        assert_eq!(grip().x, resized.x - px(16.));
        key(&mut h, "home");
        assert_eq!(grip(), start);
    }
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

fn open_encoding_menu(h: &mut Harness) {
    let more = bounds("live-stage-more").unwrap().center();
    h.window.simulate_click(more, MouseButton::Left);
    h.draw();
    let encoding = bounds("live-more-encoding-toggle").unwrap().center();
    h.window.simulate_mouse_move(encoding);
    h.draw();
    assert!(bounds("live-enc-auto").is_ok());
}

#[test]
fn escape_dismisses_file_menus_before_restoring_the_maximized_panel() {
    let (mut h, requests) = files(true, false, 1380., 860.);
    load_text(&mut h, &requests, "doc-00.txt");
    h.update(|app, _, cx| {
        app.layout.maximized = true;
        cx.notify();
    });
    h.draw();
    open_encoding_menu(&mut h);
    key(&mut h, "escape");
    assert!(bounds("live-enc-auto").is_err());
    assert!(bounds("live-more-copy-abs").is_ok());
    key(&mut h, "escape");
    assert!(bounds("live-more-copy-abs").is_err());
    assert!(h.read(|app, _| app.layout.maximized));
    key(&mut h, "escape");
    assert!(!h.read(|app, _| app.layout.maximized));
}

#[test]
fn closing_a_file_does_not_transfer_its_encoding_menu_to_the_next_tab() {
    let (mut h, requests) = files(false, true, 680., 640.);
    load_text(&mut h, &requests, "doc-00.txt");
    h.update(|app, _, cx| assert!(app.open_live_file("doc-00.txt", true, cx)));
    load_text(&mut h, &requests, "doc-01.txt");
    open_encoding_menu(&mut h);
    key(&mut h, "ctrl-w");
    h.read(|app, _| assert_eq!(app.file_tab_state(), (1, Some("doc-00.txt"))));
    assert!(bounds("live-enc-auto").is_err());
    assert!(bounds("live-more-copy-abs").is_err());
}

fn click(h: &mut Harness, id: &str) {
    h.window
        .simulate_click(bounds(id).unwrap().center(), MouseButton::Left);
    h.draw();
}

#[test]
fn static_html_files_offer_only_inline_scripts_from_the_current_draft() {
    for (zh, dark, width, height) in [(true, true, 680., 640.), (false, false, 1380., 860.)] {
        let (mut h, requests) = files(zh, dark, width, height);
        load_text(&mut h, &requests, "demo.html");
        h.window
            .simulate_input("<script>throw Error('only after approval')</script>");
        h.draw();
        click(&mut h, "live-preview");
        wait_for_html(&mut h, "html-trust-run");
        assert!(bounds("html-stop").is_err() && bounds("html-preview-error").is_err());
        assert!(bounds("html-trust-run").unwrap().right() <= px(width));
        click(&mut h, "live-source");
        key(&mut h, "ctrl-end");
        h.window.simulate_input("<script src='app.js'></script>");
        h.draw();
        click(&mut h, "live-preview");
        wait_for_html(&mut h, "html-preview-status");
        assert!(bounds("html-trust-run").is_err());
        assert!(bounds("live-html-preview").is_ok());
        while let Ok(command) = requests.try_recv() {
            assert!(
                !matches!(command.request, Request::Service { service: "files", data, .. }
                if matches!(data["action"].as_str(), Some("htmlPreview" | "read" | "write")))
            );
        }
        click(&mut h, "live-html-preview");
        let (_, request) = file_request(&requests, "htmlPreview");
        assert_eq!(
            request,
            json!({"action": "htmlPreview", "path": "demo.html", "project": "E:/project"})
        );
    }
}

fn wait_for_html(h: &mut Harness, target: &str) {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while bounds(target).is_err() {
        assert!(std::time::Instant::now() < end, "missing {target}");
        std::thread::sleep(std::time::Duration::from_millis(10));
        h.draw();
    }
}

#[test]
#[ignore = "requires gpui-html-script-host next to the test executable"]
fn trusted_html_interaction_changes_pixels_and_stop_restores_the_snapshot() {
    fn marker(h: &mut Harness, color: u32) -> gpui::Point<gpui::Pixels> {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            h.draw();
            if let Ok(area) = bounds("static-html-content")
                && let Some(center) = h.update(|_, window, _| {
                    let scale = window.scale_factor();
                    let area = area.scale(scale);
                    window
                        .painted_quads()
                        .iter()
                        .find(|q| {
                            q.background == gpui::Background::from(gpui::rgb(color))
                                && area.contains(&q.bounds.center())
                        })
                        .map(|q| q.bounds.center().map(|p| px(p.0 / scale)))
                })
            {
                return center;
            }
            assert!(std::time::Instant::now() < end, "missing marker {color:x}");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    let (mut h, requests) = files(false, false, 1380., 860.);
    load_text(&mut h, &requests, "counter.html");
    h.window.simulate_input(
        r#"<style>
        button { width:110px; height:48px; background:#35b481 }
        button.ready { background:#a35813 }
        button.done { background:#236cb3 }
        </style><button id="b">Press</button><script>
        const b = document.getElementById('b');
        b.classList.add('ready');
        b.addEventListener('click', () => b.classList.add('done'));
        </script>"#,
    );
    h.draw();
    click(&mut h, "live-preview");
    wait_for_html(&mut h, "html-trust-run");
    marker(&mut h, 0x35b481);
    click(&mut h, "html-trust-run");
    let pos = marker(&mut h, 0xa35813);
    h.window.simulate_mouse_move(pos);
    h.draw();
    h.window.simulate_click(pos, MouseButton::Left);
    marker(&mut h, 0x236cb3);
    click(&mut h, "html-stop");
    marker(&mut h, 0x35b481);
    assert!(bounds("html-stop").is_err());
    click(&mut h, "html-trust-run");
    marker(&mut h, 0xa35813);
    click(&mut h, "live-source");
    click(&mut h, "live-preview");
    wait_for_html(&mut h, "html-trust-run");
    marker(&mut h, 0x35b481);
}

#[test]
#[ignore = "requires gpui-html-script-host next to the test executable"]
fn trusted_html_script_failure_preserves_the_static_page_and_requires_new_approval() {
    let (mut h, requests) = files(true, true, 680., 640.);
    load_text(&mut h, &requests, "error.html");
    h.window
        .simulate_input("<p>Report</p><script>throw Error('test')</script>");
    h.draw();
    click(&mut h, "live-preview");
    wait_for_html(&mut h, "html-trust-run");
    click(&mut h, "html-trust-run");
    wait_for_html(&mut h, "html-preview-error");
    wait_for_html(&mut h, "static-html-content");
    assert!(bounds("html-trust-run").is_ok() && bounds("html-stop").is_err());
    assert!(bounds("html-preview-error").is_ok());
}

#[test]
fn static_html_preview_uses_unsaved_edits_without_opening_the_browser() {
    for (zh, dark, width, height) in CASES {
        let (mut h, requests) = files(zh, dark, width, height);
        let path = if zh { "report.HTM" } else { "report.html" };
        load_text(&mut h, &requests, path);
        let mut expected = String::from("base");
        for addition in ["<h1>Report</h1>", "<p>Details</p>"] {
            assert!(bounds("static-html-preview").is_err());
            h.window.simulate_input(addition);
            h.draw();
            expected.push_str(addition);
            click(&mut h, "live-preview");
            let area = bounds("static-html-preview").unwrap();
            assert!(area.left() >= px(0.) && area.right() <= px(width));
            assert!(area.top() >= px(0.) && area.bottom() <= px(height));
            h.read(|app, _| {
                let ws = &app.live_files.projects[&app.file_project_index().unwrap()];
                let Document::Text(text) = &ws.documents[path] else {
                    panic!("expected editable HTML")
                };
                assert!(text.dirty);
                assert_eq!(text.preview_edits.get().unwrap().as_ref(), expected);
                assert_eq!(text.baseline.as_ref(), "base");
            });
            click(&mut h, "live-source");
        }
        click(&mut h, "live-preview");
        h.update(|app, window, cx| assert!(app.open_live_file_at_line(path, 1, true, window, cx)));
        h.draw();
        assert!(bounds("static-html-preview").is_err());
        while let Ok(command) = requests.try_recv() {
            assert!(!matches!(
                command.request,
                Request::Service { service: "files", data, .. }
                    if matches!(data["action"].as_str(), Some("htmlPreview" | "read" | "write"))
            ));
        }
    }
}

#[test]
fn static_html_preview_requires_complete_unmasked_text() {
    let (mut h, requests) = files(false, false, 1380., 860.);
    for (path, reply) in [
        (
            "masked.html",
            json!({"kind":"text","text":"***","size":3,"redacted":true}),
        ),
        ("binary.html", json!({"kind":"binary","size":100})),
        ("large.html", json!({"kind":"too-large","size":11_000_000})),
    ] {
        h.update(|app, _, cx| assert!(app.open_live_file(path, false, cx)));
        h.draw();
        let (token, request) = file_request(&requests, "read");
        assert_eq!(request["path"], path);
        h.update(|app, window, cx| app.receive_files(0, token, Ok(reply), window, cx));
        h.draw();
        assert!(bounds("live-preview").is_err());
        assert!(bounds("static-html-preview").is_err());
    }
}

#[test]
fn markdown_tools_switch_modes_and_open_encoding_beside_the_document_menu() {
    for (zh, dark, width, height) in CASES {
        let (mut h, requests) = files(zh, dark, width, height);
        let path = "CONTRIBUTING.md";
        load_text(&mut h, &requests, path);
        assert!(h.read(|app, _| app.active_files_markdown_preview().is_some()));
        click(&mut h, "live-source");
        assert!(h.read(|app, _| app.active_files_markdown_preview().is_none()));
        click(&mut h, "live-preview");
        assert!(h.read(|app, _| app.active_files_markdown_preview().is_some()));
        click(&mut h, "live-source");
        let toolbar = bounds("live-stage-more").unwrap();
        click(&mut h, "live-stage-more");
        let copy = bounds("live-more-copy-abs").unwrap();
        let encoding = bounds("live-more-encoding-toggle").unwrap();
        assert!(copy.top() >= toolbar.bottom() && copy.bottom() < encoding.top());
        h.window.simulate_mouse_move(encoding.center());
        h.draw();
        let automatic = bounds("live-enc-auto").unwrap();
        assert!(automatic.right() < encoding.left() || automatic.left() > toolbar.right());
        assert!(automatic.top() >= px(0.));
        assert!(bounds("windows-1251").unwrap().bottom() <= px(height));
        assert_eq!(bounds("live-stage-more").unwrap(), toolbar);
        click(&mut h, "gb18030");
        let (_, data) = file_request(&requests, "setEncoding");
        assert_eq!(data["path"], path);
        assert_eq!(data["encoding"], "gb18030");
        assert!(bounds("live-enc-auto").is_err());
        assert!(bounds("live-more-copy-abs").is_err());
    }
}
