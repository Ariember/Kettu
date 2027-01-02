use super::{CASES, Harness, bounds};
use crate::{Message, Session, composer::ComposerMenu};
use gpui::{
    ExternalPaths, FileDropEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, point,
    px,
};

#[test]
fn composer_aligns_the_host_mark_with_add_in_drafts_and_conversations() {
    for (zh, dark, width, height) in CASES {
        for messages in [vec![], vec![Message::User("Review".into())]] {
            let mut h = Harness::new(zh, dark, width, height, messages);
            h.draw();
            let add = bounds("composer-plus-btn").unwrap();
            let host = bounds("composer-tray-host").unwrap();
            assert!(host.top() > add.bottom());
            assert!(
                (add.center().x - host.center().x).abs() <= px(1.),
                "{add:?} {host:?}"
            );
        }
    }
}

#[test]
fn file_drop_follows_the_pointer_and_attaches_once_after_keyboard_input() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("clip.mp4");
    let project = temp.path().join("project");
    let folder = project.join("docs");
    let picture = temp.path().join("image.png");
    std::fs::File::create(&file)
        .unwrap()
        .set_len(5_500_000)
        .unwrap();
    std::fs::create_dir_all(&folder).unwrap();
    image::DynamicImage::new_rgb8(2, 2).save(&picture).unwrap();
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let (mut fixture, _requests) = super::host::Host::fixture();
        fixture.ready = true;
        h.update(|app, window, cx| {
            app.demo = false;
            app.host = Some(fixture);
            app.live = Some(Default::default());
            app.sessions[0].project = project.to_str().unwrap().to_owned();
            app.composer.set_value("Keep me".into(), window, cx);
            app.reveal_composer(window, cx);
        });
        h.draw();
        h.window.simulate_keystroke("left");
        let send = bounds("composer-send-btn").unwrap().center();
        let position = point(send.x, px(110.));
        let enter = || FileDropEvent::Entered {
            position,
            paths: ExternalPaths(
                [file.clone(), folder.clone(), picture.clone()]
                    .into_iter()
                    .collect(),
            ),
        };
        h.window.simulate_event(enter());
        h.draw();
        let overlay = bounds("file-drop-overlay").unwrap();
        assert!(overlay.contains(&position) && overlay.contains(&send));
        let outside = point(px(10.), px(20.));
        h.window
            .simulate_event(FileDropEvent::Pending { position: outside });
        h.draw();
        assert!(bounds("file-drop-overlay").is_err());
        h.window
            .simulate_event(FileDropEvent::Pending { position: send });
        h.draw();
        assert_eq!(bounds("file-drop-overlay").unwrap(), overlay);
        h.window.simulate_event(FileDropEvent::Exited);
        h.draw();
        assert!(bounds("file-drop-overlay").is_err());
        h.read(|app, _| assert!(app.draft_attachment_names(0).is_empty()));

        h.window.simulate_event(enter());
        h.draw();
        h.window.simulate_event(FileDropEvent::Submit { position });
        h.draw();
        assert!(bounds("file-drop-overlay").is_err());
        h.read(|app, cx| {
            assert_eq!(
                app.draft_attachment_names(0),
                ["clip.mp4", "docs", "image.png"]
            );
            assert!(app.latest_image_attachment_id().is_some());
            assert_eq!(app.composer.value(cx), "Keep me");
            assert!(app.sessions[0].is_draft());
        });
    }
}

#[test]
fn file_drop_respects_read_only_sessions_startup_and_the_draft_limit() {
    use crate::{composer::ATTACHMENT_LIMIT, host::live::Status};

    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("one.txt");
    std::fs::write(&file, "one").unwrap();
    let mut h = Harness::new(
        false,
        false,
        1380.,
        860.,
        vec![Message::User("First".into())],
    );
    let position = point(px(640.), px(220.));
    let enter = |count| FileDropEvent::Entered {
        position,
        paths: ExternalPaths(std::iter::repeat_n(file.clone(), count).collect()),
    };
    for origin in ["bot_work", "subagent"] {
        h.update(|app, _, cx| {
            app.sessions[0].live.source.origin = Some(origin.into());
            cx.notify();
        });
        h.draw();
        h.window.simulate_event(enter(1));
        h.draw();
        assert!(bounds("file-drop-overlay").is_err());
        h.window.simulate_event(FileDropEvent::Submit { position });
        h.draw();
        h.read(|app, _| assert!(app.draft_attachment_names(0).is_empty()));
    }
    h.update(|app, _, cx| {
        app.sessions[0].live.source.origin = None;
        app.sessions[0].host_info.status = Some(Status::Starting);
        cx.notify();
    });
    h.draw();
    h.window.simulate_event(enter(1));
    h.draw();
    assert!(bounds("file-drop-overlay").unwrap().contains(&position));
    h.window.simulate_event(FileDropEvent::Submit { position });
    h.draw();
    h.read(|app, _| assert!(app.draft_attachment_names(0).is_empty()));
    h.update(|app, _, cx| {
        app.sessions[0].host_info.status = Some(Status::Ready);
        cx.notify();
    });
    h.draw();
    for count in [1, ATTACHMENT_LIMIT] {
        h.window.simulate_event(enter(count));
        h.window.simulate_event(FileDropEvent::Submit { position });
        h.draw();
    }
    h.read(|app, _| {
        assert_eq!(app.draft_attachment_names(0).len(), ATTACHMENT_LIMIT);
        assert_eq!(
            app.toasts.message(),
            Some("Only 20 attachments fit in one message")
        );
    });
}

#[test]
fn file_drop_targets_only_the_hovered_split_even_before_the_next_frame() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("report.txt");
    std::fs::write(&file, "report").unwrap();
    let mut h = Harness::new(true, true, 1600., 860., vec![Message::User("First".into())]);
    h.update(|app, window, cx| {
        app.sessions.push(Session::new(
            String::new(),
            "Other",
            "CodexMark",
            vec![Message::User("Other".into())],
        ));
        app.open_session_in_split(1, false, window, cx);
        app.composer.set_value("Other draft".into(), window, cx);
    });
    h.draw();
    let left = point(px(540.), px(200.));
    let right = bounds("composer-send-btn").unwrap().center();
    let enter = |position| FileDropEvent::Entered {
        position,
        paths: ExternalPaths([file.clone()].into_iter().collect()),
    };
    h.window.simulate_event(enter(right));
    h.draw();
    assert!(bounds("file-drop-overlay").unwrap().contains(&right));
    h.window
        .simulate_event(FileDropEvent::Pending { position: left });
    h.draw();
    let overlay = bounds("file-drop-overlay").unwrap();
    assert!(overlay.contains(&left) && !overlay.contains(&right));
    h.read(|app, _| assert_eq!(app.active, 1));
    h.window
        .simulate_event(FileDropEvent::Submit { position: left });
    h.draw();
    h.read(|app, _| {
        assert_eq!(app.active, 0);
        assert_eq!(app.draft_attachment_names(0), ["report.txt"]);
        assert!(app.draft_attachment_names(1).is_empty());
        assert_eq!(app.sessions[1].draft, "Other draft");
    });
    let composer = bounds("composer-send-btn").unwrap().center();
    h.window.simulate_event(enter(composer));
    h.window
        .simulate_event(FileDropEvent::Submit { position: composer });
    h.draw();
    h.read(|app, _| assert_eq!(app.draft_attachment_names(0), ["report.txt", "report.txt"]));
}

pub(super) fn connect_session_fixture(
    h: &mut Harness,
) -> async_channel::Receiver<super::host::CommandLine> {
    let (mut fixture, requests) = super::host::Host::fixture();
    fixture.ready = true;
    h.update(|app, window, cx| {
        app.demo = false;
        app.host = Some(fixture);
        app.live = Some(Default::default());
        app.settings.usage_local_scan = false;
        app.sessions[0]
            .live
            .bind_test_hierarchy("files", None, false);
        app.sync_live_sessions(cx);
        let epoch = std::iter::from_fn(|| requests.try_recv().ok())
            .find_map(|line| match line.request {
                super::host::Request::Open { epoch, .. } => Some(epoch),
                _ => None,
            })
            .expect("open session");
        app.fixture_update(
            serde_json::json!({
                "op": "thread", "id": 0, "epoch": epoch, "from": 0,
                "messages": [{"kind":"user", "text":"Test"}],
                "info": {"status":"ready","model":"Codex"},
                "running": false, "more": false, "queue": [], "paused": false
            }),
            window,
            cx,
        );
        assert!(app.sessions[0].live.current());
    });
    requests
}

#[test]
fn keyboard_stash_menu_previews_deletes_and_restores_without_sending() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        h.update(|app, window, cx| {
            app.sessions[0].project = "example".into();
            app.settings.send_with_enter = true;
            for text in ["first", "second"] {
                app.composer.set_value(text.into(), window, cx);
                app.stash_shortcut(window, cx);
            }
            app.stash_shortcut(window, cx);
        });
        h.draw();
        h.window.simulate_keystroke("down");
        h.draw();
        h.read(|app, cx| {
            assert_eq!(app.stash_state(0), (2, true));
            assert!(app.composer.value(cx).is_empty());
        });
        h.window.simulate_keystroke("delete");
        h.draw();
        h.read(|app, _| {
            assert_eq!(app.stash_state(0), (1, true));
            assert_eq!(app.prompt_stash(0).manual_plain_texts(), ["second"]);
        });
        h.window.simulate_keystroke("enter");
        h.draw();
        h.read(|app, cx| {
            assert_eq!(app.stash_state(0), (0, false));
            assert_eq!(app.composer.value(cx), "second");
            assert!(app.sessions[0].messages.is_empty());
        });
    }
}

#[test]
fn first_send_keeps_other_stashed_prompts_in_the_project_draft() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        h.update(|app, window, cx| {
            app.sessions[0].project = "example".into();
            app.settings.send_with_enter = true;
            for text in ["send this", "save for later"] {
                app.composer.set_value(text.into(), window, cx);
                app.stash_shortcut(window, cx);
            }
            app.restore_stash(1, window, cx);
            assert_eq!(app.composer.value(cx), "send this");
        });
        h.draw();
        h.window.simulate_keystroke("enter");
        h.draw();
        h.update(|app, window, cx| {
            assert!(
                matches!(app.sessions[0].messages.first(), Some(Message::User(s)) if s == "send this")
            );
            assert_eq!(app.stash_state(0).0, 0);
            app.composer.set_value("follow-up".into(), window, cx);
            app.stash_shortcut(window, cx);
            app.new_session(Some("another".into()), window, cx);
            assert!(app.sessions[app.active].is_draft());
            assert_eq!(app.stash_state(app.active).0, 0);
            app.new_session(Some("example".into()), window, cx);
        });
        h.draw();
        h.update(|app, window, cx| {
            assert!(app.sessions[app.active].is_draft());
            assert!(app.composer.value(cx).is_empty());
            assert_eq!(
                app.prompt_stash(app.active).manual_plain_texts(),
                ["save for later"]
            );
            app.restore_stash(0, window, cx);
            assert_eq!(app.composer.value(cx), "save for later");
            assert!(!app.composer.has_new_session_stash());
            app.open_session(0, window, cx);
            assert_eq!(app.sessions[0].stash.manual_plain_texts(), ["follow-up"]);
        });
    }
}

#[test]
fn scratch_stash_survives_a_failed_create_and_a_retry() {
    use super::host::Request;
    use serde_json::json;

    let mut h = Harness::new(true, false, 960., 760., vec![]);
    let (mut fixture, requests) = super::host::Host::fixture();
    fixture.ready = true;
    h.update(|app, window, cx| {
        app.demo = false;
        app.host = Some(fixture);
        app.live = Some(Default::default());
        app.sessions[0].live.agent_id = "codex".into();
        app.sessions[0].live.checked = Some(
            serde_json::from_value(json!({
                "id":"codex", "name":"Codex", "state":"available", "models":[], "modes":[]
            }))
            .unwrap(),
        );
        app.composer.set_value("later".into(), window, cx);
        app.stash_shortcut(window, cx);
        app.composer.set_value("first".into(), window, cx);
    });
    let create = || {
        std::iter::from_fn(|| requests.try_recv().ok())
            .find_map(|line| match line.request {
                Request::Create { epoch, text, .. } => {
                    assert_eq!(text.text, "first");
                    Some(epoch)
                }
                _ => None,
            })
            .expect("create session")
    };
    h.draw();
    h.window.simulate_keystroke("enter");
    h.draw();
    h.update(|app, window, cx| {
        app.fixture_update(
            json!({
                "op":"failure", "id":0, "epoch":create(), "action":"create", "error":"request_failed"
            }),
            window,
            cx,
        );
        assert_eq!(app.composer.value(cx), "first");
        assert_eq!(app.prompt_stash(0).manual_plain_texts(), ["later"]);
    });
    h.draw();
    h.window.simulate_keystroke("enter");
    h.draw();
    create();
    h.update(|app, window, cx| {
        app.fixture_update(
            json!({"op":"created", "id":0, "session":{
                "id":"created", "agentId":"codex", "projectPath":"/scratch", "scratch":true,
                "createdAt":1, "updatedAt":2, "permissionCount":0, "status":"running"
            }}),
            window,
            cx,
        );
        assert_eq!(app.stash_state(0).0, 0);
        assert!(app.composer.has_new_session_stash());
        app.leave_active_session(window, cx);
        app.restore_stash(0, window, cx);
        assert_eq!(app.composer.value(cx), "later");
    });
}

#[test]
fn ctrl_enter_sends_the_draft_then_one_queued_message_per_press() {
    use super::host::Request;
    use serde_json::json;

    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![Message::User("Test".into())]);
        let requests = connect_session_fixture(&mut h);
        let next = || {
            std::iter::from_fn(|| requests.try_recv().ok())
                .map(|line| line.request)
                .find(|request| match request {
                    Request::Service { service, .. } => *service == "queueundo",
                    Request::Queue { .. } | Request::SendNow { .. } | Request::Prompt { .. } => {
                        true
                    }
                    _ => false,
                })
        };
        let reply = |h: &mut Harness, token, data| {
            h.update(|app, window, cx| app.receive_queueundo(0, token, Ok(data), window, cx));
            h.draw();
        };
        let enter = |is_held| gpui::KeyDownEvent {
            keystroke: gpui::Keystroke::parse("ctrl-enter").unwrap(),
            is_held,
            prefer_character_input: false,
        };
        h.update(|app, window, cx| {
            let session = &mut app.sessions[0];
            session.running = true;
            session.live.agent_id = "codex".into();
            session.host_info.status = Some(crate::host::live::Status::Running);
            session.queue.items = ["first", "second"]
                .map(|entry| crate::queue::Item {
                    entry: entry.into(),
                    text: entry.into(),
                    editable: true,
                })
                .into();
            app.settings.send_with_enter = true;
            app.settings.queue_while_running = true;
            app.composer.set_value("Draft".into(), window, cx);
            app.composer.focus(window, cx);
            cx.notify();
        });
        h.draw();
        for entry in ["first", "second"] {
            let Some(Request::Service { token, data, .. }) = next() else {
                panic!("expected queue capabilities");
            };
            assert_eq!(data["action"], "capabilities");
            reply(
                &mut h,
                token,
                json!({
                    "kind":"capabilities", "agentId":"codex", "steering":true,
                    "canInterruptOrSteer":true, "activeRunning":true, "firstSendableEntry":entry
                }),
            );
            if entry == "first" {
                h.window.simulate_event(enter(false));
                h.draw();
                let Some(Request::Queue { text, now, token }) = next() else {
                    panic!("expected the draft");
                };
                assert!(now);
                assert_eq!(text.text, "Draft");
                h.update(|app, _, cx| {
                    assert!(app.composer.value(cx).is_empty());
                    app.sessions[0].queue.accept(token, None);
                });
            } else {
                h.update(|app, window, cx| {
                    app.sessions[0].draft = "Saved before switching sessions".into();
                    app.composer.set_value("Keep for later".into(), window, cx);
                    app.stash_shortcut(window, cx);
                });
                h.draw();
            }
            h.window.simulate_event(enter(true));
            h.draw();
            assert!(next().is_none());
            h.window.simulate_event(enter(false));
            h.draw();
            let Some(Request::Service { token, data, .. }) = next() else {
                panic!("expected the first queued message");
            };
            assert_eq!(
                data,
                json!({"action":"sendFirst", "expectedEntry":entry, "mode":"steer"})
            );
            assert!(next().is_none());
            reply(&mut h, token, json!({"kind":"steered", "entry":entry}));
            h.update(|app, _, _| assert_eq!(app.sessions[0].queue.items.remove(0).entry, entry));
            reply(&mut h, 0, json!({"kind":"capabilitiesChanged"}));
        }
        h.window.simulate_event(enter(false));
        h.draw();
        assert!(next().is_none());
        h.read(|app, _| {
            assert_eq!(
                app.sessions[0].stash.manual_plain_texts(),
                ["Keep for later"]
            )
        });
    }
}

#[test]
fn dropping_mixed_attachments_keeps_large_video_and_allows_individual_removal() {
    use std::fs;

    let project = tempfile::tempdir().unwrap();
    let video = project.path().join("screen recording.MP4");
    let other = project.path().join("payload");
    fs::File::create(&video)
        .unwrap()
        .set_len(21 * 1024 * 1024)
        .unwrap();
    fs::write(&other, [0, 255, 1]).unwrap();
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![Message::User("Test".into())]);
        h.update(|app, _, _| app.sessions[0].project = project.path().to_str().unwrap().into());
        let _requests = connect_session_fixture(&mut h);
        h.update(|app, window, cx| {
            app.composer.set_value("draft".into(), window, cx);
            app.composer.focus(window, cx);
            cx.notify();
        });
        h.draw();
        let position = bounds("composer-plus-btn").unwrap().center();
        h.window.simulate_event(FileDropEvent::Entered {
            position,
            paths: ExternalPaths([video.clone(), other.clone()].into_iter().collect()),
        });
        h.draw();
        h.window.simulate_event(FileDropEvent::Submit { position });
        h.draw();
        h.draw();
        h.read(|app, _| {
            assert!(app.composer.has_selected_file("screen recording.MP4"));
            assert!(app.composer.has_selected_file("payload"));
        });
        // The selection operation reserves the first ID before the two tiles.
        let first = bounds("composer-att-file-2").unwrap();
        let second = bounds("composer-att-file-3").unwrap();
        let remove = bounds("composer-att-rm-2").unwrap().center();
        assert!(first.right() < remove.x && first.top() <= remove.y && remove.y <= first.bottom());
        assert!(first.right() <= second.left() || first.bottom() <= second.top());
        h.window.simulate_mouse_move(remove);
        h.window.simulate_click(remove, MouseButton::Left);
        h.draw();
        assert!(bounds("composer-att-file-2").is_err());
        assert!(bounds("composer-att-file-3").is_ok());
        h.read(|app, cx| {
            assert!(!app.composer.has_selected_file("screen recording.MP4"));
            assert!(app.composer.has_selected_file("payload"));
            assert_eq!(app.composer.value(cx), "draft");
        });
    }
}

#[test]
fn side_attachment_paste_sends_a_local_file_link_and_clears_on_acceptance() {
    use crate::{Pane, host::Request, sidechat::Route};
    use gpui::{ClipboardEntry, ClipboardItem};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("demo #2.mp4");
    std::fs::write(&path, [0, 1, 2]).unwrap();
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![Message::User("Test".into())]);
        let requests = connect_session_fixture(&mut h);
        let input = h.update(|app, window, cx| {
            app.sessions[0].side_chat.chat.route = Route::Hidden;
            app.show_pane(Some(Pane::SideChat), cx);
            let input = app.ensure_side_session(0, window, cx);
            input.update(cx, |editor, cx| {
                editor.set_value("Review", window, cx);
                editor.focus(window, cx);
            });
            cx.write_to_clipboard(ClipboardItem {
                entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths(
                    [path.clone()].into_iter().collect(),
                ))],
            });
            input
        });
        h.draw();
        h.window.simulate_keystroke("ctrl-v");
        h.draw();
        h.draw();
        let send = bounds("side-send").unwrap().center();
        h.window.simulate_mouse_move(send);
        h.window.simulate_click(send, MouseButton::Left);
        h.draw();
        let token = std::iter::from_fn(|| requests.try_recv().ok())
            .find_map(|line| match line.request {
                Request::SideAsk {
                    token,
                    question,
                    images,
                    ..
                } => {
                    assert!(images.is_empty());
                    assert!(question.starts_with("Review\nfile:///"), "{question}");
                    assert!(question.ends_with("/demo%20%232.mp4"));
                    Some(token)
                }
                _ => None,
            })
            .expect("side question");
        h.update(|app, window, cx| {
            assert_eq!(input.read(cx).text().to_string(), "Review");
            app.side_ack(0, token, true, window, cx);
            assert_eq!(input.read(cx).text().len(), 0);
        });
        h.draw();
        assert!(bounds("side-suggestion-0").is_ok());
    }
}

#[test]
fn cache_notice_keeps_both_actions_inline_and_distinguishes_dismiss_from_disable() {
    use crate::session::PromptCacheExpiry;

    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![Message::User("Earlier".into())],
        );
        let (mut fixture, _requests) = super::host::Host::fixture();
        fixture.ready = true;
        let cache = PromptCacheExpiry {
            used: 21_000,
            last_request_at: 1_000,
            expires_at: 301_000,
            estimate: true,
        };
        h.update(|app, window, cx| {
            app.demo = false;
            app.host = Some(fixture);
            app.live = Some(Default::default());
            app.settings.usage_local_scan = false;
            app.settings.prompt_cache_notices = true;
            app.sessions[0]
                .live
                .bind_test_hierarchy("cached", None, true);
            app.sessions[0].host_info.cache_expiry = Some(cache);
            app.composer.set_value("Continue".into(), window, cx);
            cx.notify();
        });
        h.draw();
        let notice = bounds("cache-expiry-notice").unwrap();
        let text = bounds("cache-expiry-text").unwrap();
        let disable = bounds("cache-expiry-disable").unwrap();
        let dismiss = bounds("cache-expiry-dismiss").unwrap();
        assert!(notice.size.height <= px(32.));
        assert!(text.right() <= disable.left() && disable.right() <= dismiss.left());
        for rect in [text, disable, dismiss] {
            assert!(notice.contains(&rect.center()));
            assert!((rect.center().y - notice.center().y).abs() <= px(1.));
        }
        h.window.simulate_click(dismiss.center(), MouseButton::Left);
        h.draw();
        assert!(bounds("cache-expiry-notice").is_err());
        h.read(|app, _| assert!(app.settings.prompt_cache_notices));

        h.update(|app, _, cx| {
            app.sessions[0].host_info.cache_expiry = Some(PromptCacheExpiry {
                last_request_at: 302_000,
                expires_at: 602_000,
                estimate: false,
                ..cache
            });
            cx.notify();
        });
        h.draw();
        let disable = bounds("cache-expiry-disable").unwrap();
        h.window.simulate_click(disable.center(), MouseButton::Left);
        h.draw();
        assert!(bounds("cache-expiry-notice").is_err());
        h.read(|app, cx| {
            assert!(!app.settings.prompt_cache_notices);
            assert_eq!(app.composer.value(cx), "Continue");
        });
    }
}

fn open_draft_slash(
    h: &mut Harness,
) -> (async_channel::Receiver<super::host::CommandLine>, u32, u32) {
    use serde_json::json;

    let (mut host, requests) = super::host::Host::fixture();
    host.ready = true;
    h.update(|app, window, cx| {
        app.demo = false;
        app.host = Some(host);
        app.live = Some(Default::default());
        app.sessions[0].project = "/repo".into();
        app.sessions[0].live.agent_id = "codex".into();
        app.sessions[0].live.checked = Some(
            serde_json::from_value(json!({
                "id":"codex", "name":"Codex", "state":"available", "models":[], "modes":[]
            }))
            .unwrap(),
        );
        app.on_new_session_entered(0, cx);
        app.composer.focus(window, cx);
    });
    let (prepare, data) = slash_request(&requests, "sessions");
    assert_eq!(
        data,
        json!({"action":"prepare","agentId":"codex","projectPath":"/repo"})
    );
    h.draw();
    h.window.simulate_input("/");
    h.draw();
    let (files, data) = slash_request(&requests, "commands");
    assert_eq!(data, json!({"action":"list"}));
    (requests, prepare, files)
}

fn slash_request(
    requests: &async_channel::Receiver<super::host::CommandLine>,
    name: &str,
) -> (u32, serde_json::Value) {
    use super::host::Request;
    std::iter::from_fn(|| requests.try_recv().ok())
        .find_map(|line| match line.request {
            Request::Service {
                service,
                token,
                data,
            } if service == name => Some((token, data)),
            Request::Create { .. } => panic!("completion submitted the draft"),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing {name} request"))
}

#[test]
fn draft_slash_refreshes_open_commands_and_only_sends_after_acceptance() {
    use super::host::Request;
    use serde_json::json;

    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let (requests, prepare, files) = open_draft_slash(&mut h);
        h.update(|app, window, cx| {
            app.receive_commands(
                0,
                files,
                Ok(json!({
                    "action":"list","agentState":"draft","commands":[]
                })),
                window,
                cx,
            );
        });
        h.draw();
        h.window.simulate_keystroke("enter");
        h.read(|app, cx| assert_eq!(app.composer.value(cx), "/"));

        let prepared = |handle: &str| {
            json!({
                "preparedHandle":"session","agentId":"codex","projectPath":"/repo",
                "commandsHandle":handle,"commandCount":2
            })
        };
        h.update(|app, window, cx| {
            app.fixture_update(
                json!({
                    "op":"service","service":"sessions","id":0,"token":prepare,
                    "data":{"action":"prepare","prepared":prepared("first")}
                }),
                window,
                cx,
            );
        });
        h.draw();
        let (old, data) = slash_request(&requests, "commands");
        assert_eq!(data, json!({"action":"list","commandsHandle":"first"}));
        h.update(|app, window, cx| {
            app.fixture_update(
                json!({
                    "op":"service","service":"sessions","id":0,"token":0,
                    "data":{"event":"preparedChanged","prepared":prepared("latest")}
                }),
                window,
                cx,
            );
        });
        h.draw();
        let (latest, data) = slash_request(&requests, "commands");
        assert_eq!(data, json!({"action":"list","commandsHandle":"latest"}));
        h.update(|app, window, cx| {
            app.receive_commands(
                0,
                latest,
                Ok(json!({
                    "action":"list","agentState":"loaded","sessionBound":false,"agentId":"codex","commands":[
                        {"name":"review","sourceKind":"agent"},
                        {"name":"audit","sourceKind":"agent","kind":"skill"}
                    ]
                })),
                window,
                cx,
            );
            app.receive_commands(0, old, Err("conflict".into()), window, cx);
            assert_eq!(app.highlighted_completion(cx).as_deref(), Some("/review"));
        });
        h.draw();
        if dark {
            h.window.simulate_keystroke("down");
            h.window
                .simulate_keystroke(if zh { "enter" } else { "tab" });
        } else {
            let point = bounds("composer-slash-item-1").unwrap().center();
            h.window.simulate_mouse_move(point);
            h.window.simulate_click(point, MouseButton::Left);
        }
        h.draw();
        h.read(|app, cx| {
            assert_eq!(app.composer.value(cx), "/audit ");
            assert_eq!(app.composer.open_menu, None);
            assert!(app.sessions[0].is_draft());
        });
        h.window.simulate_input("src");
        h.window.simulate_keystroke("enter");
        h.draw();
        let sent =
            std::iter::from_fn(|| requests.try_recv().ok()).find_map(|line| match line.request {
                Request::Create { text, .. } => Some(text.text),
                _ => None,
            });
        assert_eq!(sent.as_deref(), Some("/audit src"));
    }
}

#[test]
fn draft_slash_retries_preparation_and_ignores_the_previous_project() {
    use serde_json::json;

    let mut h = Harness::new(true, false, 960., 760., vec![]);
    let (requests, prepare, files) = open_draft_slash(&mut h);
    h.update(|app, window, cx| {
        app.receive_commands(0, files, Ok(json!({
            "action":"list","agentState":"draft","commands":[{"name":"help","sourceKind":"user"}]
        })), window, cx);
        app.fixture_update(json!({
            "op":"service","service":"sessions","id":0,"token":prepare,"error":"agent_unavailable"
        }), window, cx);
        assert_eq!(app.highlighted_completion(cx).as_deref(), Some("/help"));
    });
    h.draw();
    h.window.simulate_input("rev");
    h.draw();
    h.window.simulate_keystroke("enter");
    let (retry, data) = slash_request(&requests, "sessions");
    assert_eq!(data["replace"], true);
    h.update(|app, window, cx| {
        assert_eq!(app.composer.value(cx), "/rev");
        app.sessions[0].project = "/new".into();
        app.on_new_session_entered(0, cx);
        app.fixture_update(json!({
            "op":"service","service":"sessions","id":0,"token":retry,
            "data":{"action":"prepare","prepared":{
                "preparedHandle":"old","agentId":"codex","projectPath":"/repo","commandsHandle":"old-list"
            }}
        }), window, cx);
        app.fixture_update(json!({
            "op":"service","service":"sessions","id":0,"token":0,
            "data":{"event":"preparedChanged","prepared":null,"exited":true}
        }), window, cx);
        assert!(matches!(app.draft_preparation(0), Some(crate::session_controls::PreparedPhase::Opening { .. })));
    });
    let (new, data) = slash_request(&requests, "sessions");
    assert_eq!(data["projectPath"], "/new");
    h.update(|app, window, cx| {
        app.fixture_update(json!({
            "op":"service","service":"sessions","id":0,"token":new,
            "data":{"action":"prepare","prepared":{
                "preparedHandle":"new","agentId":"codex","projectPath":"/new","commandsHandle":"new-list"
            }}
        }), window, cx);
    });
    h.draw();
    assert_eq!(
        slash_request(&requests, "commands").1["commandsHandle"],
        "new-list"
    );
}

#[test]
fn mention_navigation_in_newline_mode_wraps_files_and_preserves_the_prefix() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![Message::User("Earlier".into())],
        );
        h.update(|app, window, cx| {
            app.demo = true;
            app.sessions[0].project = "habit-tracker".into();
            app.settings.send_with_enter = false;
            app.composer.set_submit_on_enter(false, cx);
            app.composer.set_value("检查 ".into(), window, cx);
            app.composer.focus(window, cx);
            cx.notify();
        });
        h.draw();
        h.window.simulate_input("@");
        h.draw();
        h.window.simulate_keystroke("up");
        h.draw();
        h.read(|app, cx| assert_eq!(app.highlighted_completion(cx).as_deref(), Some("README.md")));
        h.window.simulate_keystrokes("down down tab");
        h.draw();
        h.read(|app, cx| {
            assert_eq!(app.composer.value(cx), "检查 @src/calendar.ts ");
            assert_eq!(app.composer.open_menu, None);
            assert_eq!(app.sessions[0].messages.len(), 1);
        });
    }
}

#[test]
fn project_search_keeps_the_draft_and_reveals_the_keyboard_choice_beyond_the_first_page() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        h.update(|app, window, cx| {
            for i in 0..34 {
                app.sessions.push(Session::new(
                    format!("fixture-{i:02}"),
                    "Review",
                    "CodexMark",
                    vec![Message::User("Review".into())],
                ));
            }
            app.composer
                .set_value_with_selection("draft".into(), 2..2, window, cx);
            app.composer.focus(window, cx);
            cx.notify();
        });
        h.draw();
        let project = bounds("composer-tray-project-new").unwrap().center();
        h.window.simulate_mouse_move(project);
        h.window.simulate_click(project, MouseButton::Left);
        h.draw();
        h.read(|app, _| assert_eq!(app.composer.open_menu, Some(ComposerMenu::Project)));
        h.window.simulate_input("fixture");
        h.draw();
        let first = bounds("composer-project-highlight").unwrap();
        h.window.simulate_keystroke("up");
        h.draw();
        h.draw();
        let last = bounds("composer-project-highlight").unwrap();
        assert!(last.top() > first.bottom());
        h.window.simulate_keystroke("enter");
        h.draw();
        h.update(|app, window, cx| {
            assert_eq!(app.composer.open_menu, None);
            assert_eq!(app.sessions[0].project, "fixture-33");
            assert!(app.sessions[0].messages.is_empty());
            assert!(app.composer.editor_focused(window, cx));
            assert_eq!(app.composer.value(cx), "draft");
            assert_eq!(app.composer.selected_range(cx), 2..2);
        });
    }
}

#[test]
fn new_session_uses_the_last_used_agent_without_restarting() {
    use super::host::Request;
    use serde_json::json;

    let mut h = Harness::new(true, false, 960., 760., vec![Message::User("Test".into())]);
    let requests = connect_session_fixture(&mut h);
    h.update(|app, window, cx| {
        app.load_live_settings(cx);
        let token = std::iter::from_fn(|| requests.try_recv().ok())
            .find_map(|line| match line.request {
                Request::Service {
                    service: "settings",
                    token,
                    data,
                } if data["action"] == "get" => Some(token),
                _ => None,
            })
            .expect("load settings");
        let mut saved = crate::settings_live::capture(&app.settings);
        saved["general"]["defaultAgent"] = json!(null);
        saved["general"]["defaultAgentUnset"] = json!("last");
        saved["general"]["lastUsedAgent"] = json!("codex");
        app.receive_settings(0, token, Ok(saved.clone()), window, cx);
        app.fixture_update(
            json!({"op":"agents","agents":[
                {"id":"codex","name":"Codex","state":"available","models":[],"modes":[]},
                {"id":"claude-code","name":"Claude Code","state":"available","models":[],"modes":[]}
            ]}),
            window,
            cx,
        );

        saved["general"]["lastUsedAgent"] = json!("claude-code");
        app.receive_settings(
            0,
            0,
            Ok(json!({"event":"updated","revision":2,"settings":saved})),
            window,
            cx,
        );
        app.new_session(None, window, cx);
        assert!(app.composer.open_menu.is_none());
        assert_eq!(app.sessions[app.active].live.agent_id, "claude-code");
        assert!(app.sessions[app.active].live.checking.is_some());

        app.fixture_native_host(window, cx);
        let draft = app.active;
        let mut agent = json!({"id":"claude-code","name":"Claude Code","state":"available",
            "model":"one","models":[{"id":"one","name":"One"},{"id":"two","name":"Two"}],"modes":[]});
        let token = app.sessions[draft].live.checking.unwrap();
        app.fixture_update(
            json!({"op":"agent","id":draft,"token":token,"agent":agent}),
            window,
            cx,
        );
        app.open_session(0, window, cx);
        agent["model"] = json!("two");
        app.fixture_update(json!({"op":"agents","agents":[agent]}), window, cx);
        app.new_session(None, window, cx);
        assert_eq!(app.active, draft);
        let token = app.sessions[draft].live.checking.expect("refresh reused draft");
        app.fixture_update(
            json!({"op":"agent","id":draft,"token":token,"agent":agent}),
            window,
            cx,
        );
        let slot = &mut app.sessions[draft].live;
        assert_eq!(slot.checked.as_ref().unwrap().model.as_deref(), Some("two"));
        slot.picked_model = true;
        slot.checked.as_mut().unwrap().model = Some("one".into());
        app.open_session(0, window, cx);
        app.new_session(None, window, cx);
        let slot = &app.sessions[draft].live;
        assert!(slot.checking.is_none());
        assert_eq!(slot.checked.as_ref().unwrap().model.as_deref(), Some("one"));
    });
}

fn next_option_request(
    requests: &async_channel::Receiver<super::host::CommandLine>,
) -> (u32, serde_json::Value) {
    std::iter::from_fn(|| requests.try_recv().ok())
        .find_map(|line| match line.request {
            super::host::Request::Service {
                service: "options",
                token,
                data,
            } => Some((token, data)),
            _ => None,
        })
        .expect("option request")
}

#[test]
fn model_picker_shows_the_session_model_default_before_open_and_during_load() {
    use serde_json::json;
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![Message::User("Test".into())]);
        let requests = connect_session_fixture(&mut h);
        h.update(|app, window, cx| {
            app.sessions[0].live.agent_id = "codex".into();
            app.sessions[0].host_info.model = Some("gpt-6.3-astra".into());
            app.fixture_update(
                json!({"op":"agents","agents":[{
                    "id":"codex","name":"Codex","state":"unchecked","modes":[],
                    "models":[{"id":"gpt-6.3-astra","name":"Astra","defaultEffort":"Medium"}]
                }]}),
                window,
                cx,
            );
        });
        h.draw();
        let target = bounds("composer-model-effort").unwrap().center();
        h.window.simulate_mouse_move(target);
        h.window.simulate_click(target, MouseButton::Left);
        h.draw();
        assert!(bounds("composer-model-effort").is_ok());
        let (token, _) = next_option_request(&requests);
        h.update(|app, window, cx| {
            app.receive_options(
                0,
                token,
                Ok(json!({"revision":"ready","groups":[
                    {"kind":"effort","disabled":false,"choices":[
                        {"name":"High","selected":true,"pending":false}
                    ]}
                ]})),
                window,
                cx,
            );
        });
        h.draw();
        assert!(bounds("composer-model-effort").is_ok());
        assert!(bounds("live-effort-row").is_ok());
    }
}

#[test]
fn native_startup_shows_draft_effort_before_opening_the_model_picker() {
    use super::host::{Host, Request};
    use serde_json::json;

    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let (fixture, requests, mut dispatch) = Host::native_fixture(zh, false);
        h.update(|app, window, cx| {
            let theme = app.theme;
            app.demo = false;
            app.host = Some(fixture);
            app.live = Some(Default::default());
            app.page = crate::Page::Chat;
            app.begin_startup(window, cx);
            dispatch(app, window, cx);
            assert!(app.native_host());
            app.theme = theme;
            app.theme.install(&app.settings, cx);
            app.settings.default_agent_id = Some("codex".into());
            let agent = json!({
                "id":"codex","name":"Codex","state":"unchecked","modes":[],
                "model":"m","models":[{"id":"m","name":"Model"}]
            });
            app.fixture_update(json!({"op":"agents","agents":[agent]}), window, cx);
            let token = app.sessions[app.active]
                .live
                .checking
                .expect("default agent");
            app.fixture_update(
                json!({"op":"agent","id":app.active,"token":token,"agent":agent}),
                window,
                cx,
            );
        });
        h.draw();
        assert!(bounds("composer-model-effort").is_err());
        let (token, data) = next_option_request(&requests);
        assert_eq!(data, json!({"action":"draft","model":"m"}));
        h.update(|app, window, cx| {
            app.receive_options(
                app.active,
                token,
                Ok(json!({"revision":"draft","groups":[
                    {"kind":"effort","disabled":false,"choices":[
                        {"name":"Low","selected":false,"pending":false},
                        {"name":"High","selected":true,"pending":false}
                    ]}
                ]})),
                window,
                cx,
            );
        });
        h.draw();
        h.read(|app, _| {
            assert!(app.composer.open_menu.is_none());
            assert_eq!(app.sessions[app.active].draft_effort(), Some("High"));
        });
        let effort = bounds("composer-model-effort").unwrap();
        h.window.simulate_mouse_move(effort.center());
        h.window.simulate_click(effort.center(), MouseButton::Left);
        h.draw();
        assert!(bounds("live-effort-row").is_ok());
        assert!(
            !std::iter::from_fn(|| requests.try_recv().ok()).any(|line| matches!(
                line.request,
                Request::Service {
                    service: "options",
                    ..
                }
            ))
        );

        h.update(|app, _, cx| app.preview_agent("antigravity".into(), cx));
        let preview = std::iter::from_fn(|| requests.try_recv().ok())
            .find_map(|line| match line.request {
                Request::CheckAgent {
                    preview: true,
                    token,
                    ..
                } => Some(token),
                _ => None,
            })
            .unwrap();
        let mut agent = json!({"id":"antigravity","name":"Google Antigravity","state":"unchecked",
            "modes":[],"model":"cached","models":[{"id":"cached","name":"Cached"}]});
        for refreshed in [false, true] {
            if refreshed {
                agent["models"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"id":"fresh","name":"Fresh"}));
            }
            h.update(|app, window, cx| {
                app.fixture_update(
                    json!({"op":"agent","id":app.active,"token":preview,"agent":agent}),
                    window,
                    cx,
                );
                assert_eq!(app.sessions[app.active].draft_effort(), Some("High"));
            });
            h.draw();
            assert!(bounds("picker-first").is_ok());
            assert_eq!(bounds("picker-second").is_ok(), refreshed);
        }
        let second = bounds("picker-second").unwrap().center();
        h.window.simulate_mouse_move(second);
        h.window.simulate_click(second, MouseButton::Left);
        assert!(std::iter::from_fn(|| requests.try_recv().ok()).any(|line| matches!(
            line.request,
            Request::CheckAgent {accept:Some(token),model:Some(model),..} if token == preview && model == "fresh"
        )));
    }
}

#[test]
fn provider_session_shows_only_pending_switches_and_references_above_the_composer() {
    use crate::session_controls::{PendingProvider, ReferenceItem, SessionProvider};
    use serde_json::json;

    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![Message::User("Test".into())]);
        let requests = connect_session_fixture(&mut h);
        h.update(|app, window, cx| {
            let id = "kettu-provider:relay/codex/gpt-6.3-astra";
            app.sessions[0].live.agent_id = "claude-code".into();
            app.sessions[0].host_info.model = Some(id.into());
            app.fixture_update(
                json!({"op":"agents","agents":[{
                    "id":"claude-code","name":"Claude Code","state":"available","modes":[],
                    "models":[{"id":id,"name":"GPT-6.3 Astra","origin":{
                        "source":"Relay","upstream":"codex/gpt-6.3-astra"
                    }}]
                }]}),
                window,
                cx,
            );
            let ctrl = app.session_controls.rows.entry(0).or_default();
            ctrl.provider = Some(SessionProvider {
                provider_id: "relay".into(),
                model: "codex/gpt-6.3-astra".into(),
                protocol: None,
            });
            ctrl.pending_provider = Some(PendingProvider {
                provider: None,
                same_protocol: true,
            });
            assert!(app.render_session_controls(0, width, cx).is_some());
            let ctrl = app.session_controls.rows.get_mut(&0).unwrap();
            ctrl.pending_provider = None;
            ctrl.references.push(ReferenceItem {
                label: "Example".into(),
                url: "https://example.com".into(),
            });
            assert!(app.render_session_controls(0, width, cx).is_some());
            app.session_controls
                .rows
                .get_mut(&0)
                .unwrap()
                .references
                .clear();
            assert!(app.render_session_controls(0, width, cx).is_none());
            assert_eq!(app.session_agent_model(0).2, "GPT-6.3 Astra");
            cx.notify();
        });
        h.draw();
        let click = |h: &mut Harness, target| {
            let center = bounds(target).unwrap().center();
            h.window.simulate_mouse_move(center);
            h.window.simulate_click(center, MouseButton::Left);
            h.draw();
        };
        click(&mut h, "composer-model-btn");
        let (token, list) = next_option_request(&requests);
        assert_eq!(list["action"], "list");
        h.update(|app, window, cx| {
            app.receive_options(
                0,
                token,
                Ok(json!({"revision":"live","groups":[
                    {"kind":"model","disabled":false,"choices":[
                        {"name":"GPT-6.3 Astra","selected":true,"pending":false},
                        {"name":"Sonnet","selected":false,"pending":false}
                    ]}
                ]})),
                window,
                cx,
            );
        });
        h.draw();
        click(&mut h, "picker-second");
        let (_, pick) = next_option_request(&requests);
        assert_eq!(
            pick,
            json!({"action":"set","epoch":list["epoch"],"revision":"live","kind":"model","index":1})
        );
    }
}

#[test]
fn running_model_picker_sends_the_clicked_effort_for_the_open_session() {
    use serde_json::json;

    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![Message::User("Test".into())]);
        let requests = connect_session_fixture(&mut h);
        h.update(|app, _, cx| {
            let session = &mut app.sessions[0];
            session.running = true;
            session.live.agent_id = "codex".into();
            session.host_info.status = Some(crate::host::live::Status::Running);
            session.host_info.effort = Some("Persistent".into());
            cx.notify();
        });
        h.draw();
        let trigger = bounds("composer-model-btn").unwrap().center();
        h.window.simulate_mouse_move(trigger);
        h.window.simulate_click(trigger, MouseButton::Left);
        h.draw();
        let (load, list) = next_option_request(&requests);
        assert_eq!(list["action"], "list");
        h.update(|app, window, cx| {
            app.receive_options(
                0,
                load,
                Ok(json!({"revision":"live","groups":[
                    {"kind":"model","disabled":false,"choices":[
                        {"name":"Codex","selected":true,"pending":false}
                    ]},
                    {"kind":"effort","disabled":false,"choices":[
                        {"name":"High","selected":false,"pending":false},
                        {"name":"Persistent","selected":true,"pending":false}
                    ]}
                ]})),
                window,
                cx,
            );
        });
        h.draw();
        let row = bounds("live-effort-row").unwrap();
        h.window.simulate_mouse_move(row.center());
        h.draw();
        let thumb = bounds("effort-thumb").unwrap();
        assert!(thumb.center().x > row.center().x);
        let high = point(thumb.center().x - thumb.size.width, thumb.center().y);
        h.window.simulate_mouse_move(high);
        h.window.simulate_click(high, MouseButton::Left);
        h.draw();
        let (_, pick) = next_option_request(&requests);
        assert_eq!(
            pick,
            json!({"action":"set","epoch":list["epoch"],"revision":"live","kind":"effort","index":0})
        );
    }
}

#[test]
fn model_picker_effort_and_fast_mode_labels_align_across_ui_sizes() {
    use serde_json::json;

    for (zh, dark, width, height) in CASES {
        for ui in [13_f32, 16_f32] {
            let mut h = Harness::new(zh, dark, width, height, vec![Message::User("Test".into())]);
            let requests = connect_session_fixture(&mut h);
            h.update(|app, _, cx| {
                app.settings.ui_size = ui as u8;
                app.theme.ui = ui;
                app.theme.install(&app.settings, cx);
                app.sessions[0].live.agent_id = "codex".into();
                cx.notify();
            });
            h.draw();
            let trigger = bounds("composer-model-btn").unwrap().center();
            h.window.simulate_mouse_move(trigger);
            h.window.simulate_click(trigger, MouseButton::Left);
            h.draw();
            let (load, list) = next_option_request(&requests);
            assert_eq!(list["action"], "list");
            h.update(|app, window, cx| {
                app.receive_options(
                    0,
                    load,
                    Ok(json!({"revision":"live","groups":[
                        {"kind":"model","disabled":false,"choices":[
                            {"name":"Codex","selected":true,"pending":false}
                        ]},
                        {"kind":"effort","disabled":false,"choices":[
                            {"name":"High","selected":false,"pending":false},
                            {"name":"Xhigh","selected":true,"pending":false}
                        ]},
                        {"kind":"speed","toggle":false,"disabled":false,"choices":[
                            {"name":"Standard","selected":true,"pending":false},
                            {"name":"Fast","selected":false,"pending":false}
                        ]}
                    ]})),
                    window,
                    cx,
                );
            });
            h.draw();
            let effort = bounds("live-effort-label").unwrap();
            let speed = bounds("live-speed-label").unwrap();
            assert!((effort.left() - speed.left()).abs() <= px(0.5));
            assert!((effort.size.height - speed.size.height).abs() <= px(0.5));
            assert!(
                bounds("live-effort-row").unwrap().bottom()
                    <= bounds("live-speed-toggle").unwrap().top() + px(1.)
            );
        }
    }
}

#[test]
fn collaboration_picker_changes_only_the_draft_option_and_keeps_focus() {
    use crate::host::live::options::Collaboration;
    use serde_json::json;

    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let (mut fixture, requests) = super::host::Host::fixture();
        fixture.ready = true;
        h.update(|app, window, cx| {
            app.demo = false;
            app.host = Some(fixture);
            app.live = Some(Default::default());
            app.settings.workflow.enabled = false;
            app.sessions[0].live.agent_id = "codex".into();
            app.sessions[0].live.checked = Some(
                serde_json::from_value(json!({
                    "id":"codex", "name":"Codex", "state":"available",
                    "models":[], "mode":"agent", "modes":[{"id":"agent", "name":"Auto review"}]
                }))
                .unwrap(),
            );
            app.composer.set_value("draft".into(), window, cx);
            app.composer.focus(window, cx);
            app.ensure_draft_options(cx);
        });
        let menu = |plan: bool| {
            json!({
                "revision":"draft",
                "groups":[{"kind":"collaboration", "disabled":false, "choices":[
                    {"name":"default","selected":!plan,"pending":false},
                    {"name":"plan","selected":plan,"pending":false}
                ]}]
            })
        };
        let (load, data) = next_option_request(&requests);
        assert_eq!(data, json!({"action":"draft"}));
        h.draw();
        assert!(bounds("composer-collaboration-btn").is_err());
        h.update(|app, window, cx| app.receive_options(0, load, Ok(menu(false)), window, cx));
        h.draw();
        assert!(bounds("composer-mode-track").is_err());
        let trigger = bounds("composer-collaboration-btn").unwrap();
        assert!(bounds("composer-permission-btn").unwrap().right() <= trigger.left());
        let model = bounds("composer-model-btn").unwrap();
        assert!(trigger.right() <= model.left());
        assert!(model.right() <= bounds("composer-send-btn").unwrap().left());
        h.window.simulate_mouse_move(trigger.center());
        h.window.simulate_click(trigger.center(), MouseButton::Left);
        h.draw();
        h.window.simulate_keystroke("escape");
        h.draw();
        h.read(|app, _| assert_eq!(app.composer.open_menu, None));
        h.window.simulate_click(trigger.center(), MouseButton::Left);
        h.draw();
        let plan = bounds("composer-collaboration-plan").unwrap();
        assert!(bounds("composer-collaboration-default").unwrap().bottom() < plan.top());
        assert!(plan.bottom() < trigger.top());
        if dark {
            h.window.simulate_keystrokes("down enter");
        } else {
            h.window.simulate_mouse_move(plan.center());
            h.window.simulate_click(plan.center(), MouseButton::Left);
        }
        h.draw();
        let (save, data) = next_option_request(&requests);
        assert_eq!(
            data,
            json!({
                "action":"setDraft", "revision":"draft", "kind":"collaboration", "index":1
            })
        );
        h.window.simulate_keystroke("enter");
        h.update(|app, window, cx| {
            assert_eq!(app.composer.open_menu, None);
            assert!(app.composer.editor_focused(window, cx));
            assert_eq!(app.composer.value(cx), "draft");
            assert!(app.sessions[0].is_draft());
            assert_eq!(
                app.sessions[0].collaboration_mode(),
                Some(Collaboration::Default)
            );
            app.receive_options(0, save, Ok(menu(true)), window, cx);
            assert_eq!(
                app.sessions[0].collaboration_mode(),
                Some(Collaboration::Plan)
            );
            assert_eq!(
                app.sessions[0]
                    .live
                    .checked
                    .as_ref()
                    .unwrap()
                    .mode
                    .as_deref(),
                Some("agent")
            );
            app.settings.workflow.enabled = true;
            app.sessions[0].project = "fixture".into();
            cx.notify();
        });
        h.draw();
        assert!(bounds("composer-mode-track").is_ok());
        h.update(|app, _, cx| app.select_workflow_mode(cx));
        h.draw();
        assert!(bounds("composer-collaboration-btn").is_err());
    }
}

#[test]
fn collaboration_picker_refreshes_an_open_session_and_does_not_submit_while_loading() {
    use serde_json::json;

    let mut h = Harness::new(true, false, 1024., 760., vec![Message::User("Test".into())]);
    let requests = connect_session_fixture(&mut h);
    h.update(|app, window, cx| {
        app.sessions[0].host_info.collaboration =
            Some(crate::host::live::options::Collaboration::Plan);
        app.composer.set_value("draft".into(), window, cx);
        app.composer.focus(window, cx);
        cx.notify();
    });
    h.draw();
    let trigger = bounds("composer-collaboration-btn").unwrap().center();
    h.window.simulate_mouse_move(trigger);
    h.window.simulate_click(trigger, MouseButton::Left);
    h.draw();
    let (load, data) = next_option_request(&requests);
    assert_eq!(data["action"], "list");
    h.window.simulate_keystroke("enter");
    h.update(|app, window, cx| {
        assert_eq!(app.composer.value(cx), "draft");
        assert_eq!(app.composer.open_menu, Some(ComposerMenu::Collaboration));
        app.receive_options(
            0,
            load,
            Ok(json!({
                "revision":"live",
                "groups":[{"kind":"collaboration", "disabled":false, "choices":[
                    {"name":"plan","selected":true,"pending":false},
                    {"name":"default","selected":false,"pending":false}
                ]}]
            })),
            window,
            cx,
        );
    });
    h.draw();
    let default = bounds("composer-collaboration-default").unwrap().center();
    h.window.simulate_mouse_move(default);
    h.window.simulate_click(default, MouseButton::Left);
    h.draw();
    let (_, pick) = next_option_request(&requests);
    assert_eq!(
        pick,
        json!({
            "action":"set", "epoch":data["epoch"], "revision":"live","kind":"collaboration","index":1
        })
    );
}

#[test]
fn permission_picker_is_dismissible_and_cannot_send_a_draft_while_navigating() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![Message::User("Review".into())],
        );
        h.update(|app, window, cx| {
            app.composer
                .set_value_with_selection("draft".into(), 1..3, window, cx);
            app.composer.focus(window, cx);
            cx.notify();
        });
        h.draw();
        let permission = bounds("composer-permission-btn").unwrap();
        let model = bounds("composer-model-btn").unwrap();
        let send = bounds("composer-send-btn").unwrap();
        assert!(permission.right() <= model.left() && model.right() <= send.left());
        h.window.simulate_mouse_move(permission.center());
        h.window
            .simulate_click(permission.center(), MouseButton::Left);
        h.draw();
        h.read(|app, _| assert_eq!(app.composer.open_menu, Some(ComposerMenu::Permission)));
        h.window.simulate_keystrokes("down escape");
        h.draw();
        h.update(|app, window, cx| {
            assert_eq!(app.composer.open_menu, None);
            assert!(app.composer.editor_focused(window, cx));
            assert_eq!(app.composer.value(cx), "draft");
            assert_eq!(app.composer.selected_range(cx), 1..3);
            assert_eq!(app.sessions[0].messages.len(), 1);
        });
        assert_eq!(bounds("composer-send-btn").unwrap(), send);
    }
}

#[test]
fn prompt_drag_batches_motion_and_release_wins_over_a_queued_frame() {
    use std::{cell::Cell, rc::Rc};
    let mut h = Harness::new(
        true,
        false,
        1380.,
        860.,
        vec![Message::User("Review".into())],
    );
    let edge = bounds("composer-resize").unwrap().center();
    h.window.simulate_mouse_move(edge);
    h.window.simulate_mouse_down(edge, MouseButton::Left);
    h.window
        .update(|_, window, cx| window.simulate_next_frame(cx));
    h.draw();
    let updates = Rc::new(Cell::new(0));
    let _watch = h.update(|_, _, cx| {
        let updates = updates.clone();
        cx.observe(&cx.entity(), move |_, _, _| updates.set(updates.get() + 1))
    });
    let move_to = |h: &mut Harness, up| {
        h.window.simulate_event(MouseMoveEvent {
            position: point(edge.x, edge.y - px(up)),
            pressed_button: Some(MouseButton::Left),
            modifiers: Default::default(),
        });
    };
    for up in 1..=64 {
        move_to(&mut h, up as f32);
    }
    assert_eq!(updates.get(), 0);
    h.window
        .update(|_, window, cx| window.simulate_next_frame(cx));
    assert_eq!(updates.get(), 1);
    h.draw();
    let at = |up| (bounds("composer-resize").unwrap().center().y - (edge.y - px(up))).abs();
    assert!(at(64.) <= px(1.));
    move_to(&mut h, 80.);
    h.window
        .simulate_mouse_up(point(edge.x, edge.y - px(44.)), MouseButton::Left);
    h.window
        .update(|_, window, cx| window.simulate_next_frame(cx));
    h.draw();
    assert!(at(44.) <= px(1.));
}

#[test]
fn dragging_the_prompt_edge_keeps_the_toolbar_fixed_and_double_click_restores_auto_height() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![Message::User("Review".into())],
        );
        h.update(|app, window, cx| {
            app.composer
                .set_value_with_selection("draft".into(), 2..2, window, cx);
            app.composer.focus(window, cx);
            cx.notify();
        });
        h.draw();
        let edge = bounds("composer-resize").unwrap().center();
        let plus = bounds("composer-plus-btn").unwrap().center();
        h.window.simulate_mouse_move(edge);
        h.window.simulate_mouse_down(edge, MouseButton::Left);
        for up in [2., 6., 76., 48.] {
            h.window.simulate_event(MouseMoveEvent {
                position: point(edge.x, edge.y - px(up)),
                pressed_button: Some(MouseButton::Left),
                modifiers: Default::default(),
            });
            h.window
                .update(|_, window, cx| window.simulate_next_frame(cx));
            h.draw();
            let y = bounds("composer-resize").unwrap().center().y;
            assert!(
                (y - (edge.y - px(up))).abs() <= px(1.),
                "{edge:?} {up} {y:?}"
            );
            h.read(|_, cx| assert!(!cx.has_active_drag()));
        }
        // Release may be ahead of the last delivered movement.
        let position = point(edge.x, edge.y - px(76.));
        h.window.simulate_mouse_up(position, MouseButton::Left);
        h.draw();
        let resized = bounds("composer-resize").unwrap().center();
        assert!(
            (resized.y - position.y).abs() <= px(2.),
            "{edge:?} -> {resized:?}"
        );
        assert_eq!(bounds("composer-plus-btn").unwrap().center(), plus);

        h.window.simulate_mouse_move(resized);
        h.window.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: resized,
            modifiers: Default::default(),
            click_count: 2,
            first_mouse: false,
        });
        h.window.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position: resized,
            modifiers: Default::default(),
            click_count: 2,
        });
        h.draw();
        assert_eq!(bounds("composer-resize").unwrap().center(), edge);
        h.read(|app, cx| {
            assert_eq!(app.composer.value(cx), "draft");
            assert_eq!(app.composer.selected_range(cx), 2..2);
        });
    }
}
