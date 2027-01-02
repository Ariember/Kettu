mod deletion;
mod upstream;

use super::{CASES, Harness, bounds};
use crate::{Message, Session, actions::Overlay};
use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, point, px};
use std::time::Duration;

#[test]
fn generated_title_updates_the_background_row_and_animates_once() {
    use crate::host::Host;
    use serde_json::json;

    for (zh, dark, width, height) in CASES {
        let motion = zh == dark;
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let (host, _commands) = Host::fixture();
        let [first, second] = h.update(|app, window, cx| {
            app.demo = false;
            app.host = Some(host);
            app.live = Some(Default::default());
            app.settings.usage_local_scan = false;
            app.fixture_native_host(window, cx);
            let sessions = ["first", "second"].map(|id| json!({
                "id":id, "handle":id, "projectPath":"example", "agentId":"codex",
                "title":null, "createdAt":100, "updatedAt":500, "permissionCount":0, "status":"closed"
            }));
            app.fixture_update(json!({
                "op":"catalog","projects":[{"path":"example","name":"Example","missing":false,"handle":"example"}],
                "sessions":sessions
            }),window,cx);
            let ids = ["first", "second"].map(|key| app.session_index_by_key(key).unwrap());
            for id in ids {
                app.open_session(id, window, cx);
            }
            if app.layout.narrow && !app.layout.drawer {
                app.toggle_sidebar(cx);
            }
            ids
        });
        // Open the narrow drawer before enabling motion so its rows are in view.
        h.draw();
        h.update(|app, _, cx| {
            app.settings.set_system_motion(!motion);
            app.settings.always_reduce_motion = !motion;
            app.settings.background_motion = motion;
            cx.set_reduce_motion(!motion);
            cx.notify();
        });
        h.draw();
        let row = format!("sidebar-session-{first}");
        let animation = format!("title-transition-{first}");
        let before = bounds(&row).unwrap();
        let title = if zh {
            "检查标题更新"
        } else {
            "Review title updates"
        };
        h.update(|app, window, cx| {
            assert_eq!(app.active, second);
            let other = app.sessions[second].title.clone();
            app.fixture_session_title("first", "first", title, window, cx);
            app.fixture_session_title("first", "stale", "Wrong title", window, cx);
            assert_eq!(app.sessions[first].title, title);
            assert_eq!(app.sessions[second].title, other);
            assert_eq!(app.active, second);
        });
        h.draw();
        assert_eq!(
            bounds(&animation).is_ok(),
            motion,
            "erase {width} {zh} {dark} {before:?}"
        );
        h.app.advance_clock(Duration::from_millis(220));
        h.draw();
        assert_eq!(
            bounds(&animation).is_ok(),
            motion,
            "reveal {width} {zh} {dark}"
        );
        assert_eq!(bounds(&row).unwrap(), before);
        h.app.advance_clock(Duration::from_millis(250));
        h.update(|app, window, cx| {
            app.fixture_session_title("first", "first", title, window, cx);
        });
        h.draw();
        assert!(bounds(&animation).is_err());
        assert_eq!(bounds(&row).unwrap(), before);
    }
}

fn connect_archive_fixture(h: &mut Harness) -> async_channel::Receiver<super::host::CommandLine> {
    use crate::host::{Host, Request};
    use serde_json::json;

    let (host, requests) = Host::fixture();
    h.update(|app, window, cx| {
        app.demo = false;
        app.host = Some(host);
        app.live = Some(Default::default());
        app.settings.usage_local_scan = false;
        app.fixture_update(
            json!({"op":"catalog","projects":[],"sessions":[]}),
            window,
            cx,
        );
        let (id, token) = std::iter::from_fn(|| requests.try_recv().ok())
            .find_map(|line| match line.request {
                Request::Service {
                    service: "settings",
                    token,
                    data,
                } if data["action"] == "get" => Some((line.id, token)),
                _ => None,
            })
            .expect("load settings");
        let saved = crate::settings_live::capture(&app.settings);
        app.receive_settings(id, token, Ok(saved), window, cx);
        assert!(app.live_settings.loaded());
        if app.layout.narrow && !app.layout.drawer {
            app.toggle_sidebar(cx);
        }
    });
    h.draw();
    requests
}

fn assert_archive_settings(
    h: &Harness,
    requests: &async_channel::Receiver<super::host::CommandLine>,
) {
    use crate::{
        host::Request,
        settings::{SectionId, SubPage},
    };

    h.read(|app, _| {
        assert_eq!(app.overlay, Some(Overlay::Settings));
        assert_eq!(app.settings.section, SectionId::Storage);
        assert_eq!(app.settings.subpage, Some(SubPage::ArchivedSessions));
    });
    let list = std::iter::from_fn(|| requests.try_recv().ok())
        .find_map(|command| match command.request {
            Request::Service {
                service: "sessions",
                data,
                ..
            } if data["action"] == "archives" && data["request"] == "list" => Some(data),
            _ => None,
        })
        .expect("settings archive list");
    assert!(list.get("projectHandle").is_none());
}

#[test]
fn archived_sessions_open_from_storage_without_extra_sidebar_navigation() {
    use crate::{Page, settings::SectionId};

    for (zh, dark, width, height) in CASES {
        let mut h = sidebar(zh, dark, width, height);
        let list_top = h.read(|app, _| app.sidebar.scroll_handle.bounds().top());
        let requests = connect_archive_fixture(&mut h);
        h.read(|app, _| assert_eq!(app.sidebar.scroll_handle.bounds().top(), list_top));
        projects_click(&mut h, "projects-more");
        projects_click(&mut h, "projects-only");
        assert!(bounds("projects-unread").is_ok());
        assert!(bounds("projects-archives").is_err());
        h.update(|app, window, cx| {
            app.close_sidebar_popups(cx);
            app.settings.open_section(SectionId::Storage);
            app.navigate(Page::Settings, window, cx);
            app.flash_setting("storage-sessions", cx);
        });
        h.draw();
        projects_click(&mut h, "flashed-storage-sessions");
        assert_archive_settings(&h, &requests);
    }
}

#[test]
fn archived_projects_link_opens_storage_without_a_project_filter() {
    use crate::sidebar::projects::ArchivedProject;

    let mut h = sidebar(true, false, 1280., 820.);
    let requests = connect_archive_fixture(&mut h);
    h.update(|app, _, cx| {
        app.sidebar.projects.meta.archived_projects = vec![ArchivedProject {
            path: "example".into(),
            name: "Example".into(),
            missing: false,
            archived_at: 1,
            handle: "project".into(),
        }];
        cx.notify();
    });
    h.draw();
    projects_click(&mut h, "sidebar-archived-projects-link");
    assert_archive_settings(&h, &requests);
}

#[test]
fn remote_access_shortcut_opens_settings_in_both_sidebar_styles() {
    use crate::settings::SectionId;

    for (zh, dark, width, height) in CASES {
        for activity in [false, true] {
            let mut h = sidebar(zh, dark, width, height);
            h.update(|app, _, cx| {
                app.settings.activity_sidebar = activity;
                app.live = Some(Default::default());
                app.demo = false;
                cx.notify();
            });
            h.draw();
            assert!(bounds("sidebar-host-switcher").is_err());
            let button = bounds("sidebar-remote-access").unwrap();
            assert!(button.top() > px(height / 2.) && button.bottom() <= px(height));
            assert_eq!(button.size.width, px(if activity { 36. } else { 28. }));
            h.window.simulate_click(button.center(), MouseButton::Left);
            h.draw();
            h.read(|app, _| {
                assert_eq!(app.overlay, Some(Overlay::Settings));
                assert_eq!(app.settings.section, SectionId::Remote);
                assert!(!app.layout.drawer);
                assert!(!app.settings.remote_access);
            });
        }
    }
}

#[test]
fn remote_access_shortcut_tracks_paired_devices_before_opening_settings() {
    use crate::host::{Host, Request};
    use serde_json::json;

    for zh in [false, true] {
        let mut h = sidebar(zh, false, 1280., 820.);
        let (host, commands) = Host::fixture();
        h.update(|app, window, cx| {
            app.demo = false;
            app.host = Some(host);
            app.live = Some(Default::default());
            app.fixture_update(
                json!({"op":"catalog","projects":[],"sessions":[]}),
                window,
                cx,
            );
        });
        let status = std::iter::from_fn(|| commands.try_recv().ok())
            .filter_map(|line| match line.request {
                Request::Service {
                    service: "hosting",
                    token,
                    data,
                } => {
                    assert_eq!(line.id, 0);
                    assert_eq!(data, json!({"action":"status"}));
                    Some(token)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(status.len(), 1);
        let phone = json!({"id":"phone","name":"Phone","platform":"ios","online":false});
        let mut pc = json!({"id":"pc","name":"PC","platform":"win32","online":true});
        let both = json!([phone, pc]);
        pc["online"] = json!(false);
        let t = h.read(|app, _| app.theme);
        let none = t.tr("Remote access", "远程访问");
        let one = t.tr("Remote access: 1 device", "远程访问：1 台设备");
        let two = t.tr("Remote access: 2 devices", "远程访问：2 台设备");
        for (revision, devices, expected, online) in [
            (1, json!([]), none, false),
            (2, json!([phone]), one, false),
            (3, both, two, true),
            (4, json!([phone, pc]), two, false),
        ] {
            h.update(|app, window, cx| {
                let token = if revision == 1 { status[0] } else { 0 };
                app.fixture_update(
                    json!({
                        "op":"service","id":0,"service":"hosting","token":token,
                        "data":{"revision":revision,"state":"off","enabled":revision > 2,"devices":devices}
                    }),
                    window,
                    cx,
                );
            });
            h.draw();
            h.read(|app, _| {
                let (label, dot) = app.sidebar_remote_access_status();
                assert_eq!(label.as_str(), expected);
                assert_eq!(dot, online);
            });
        }
    }
}

#[test]
fn sidebar_account_menu_fits_above_the_footer_and_opens_shortcuts() {
    for (zh, dark, width, height) in CASES {
        for activity in [false, true] {
            let mut h = sidebar(zh, dark, width, height);
            h.update(|app, _, cx| {
                app.settings.activity_sidebar = activity;
                cx.notify();
            });
            h.draw();
            projects_click(&mut h, "sidebar-account");
            let button = bounds("sidebar-account").unwrap();
            let mut prev = px(60.);
            for id in [
                "acc-header",
                "devices",
                "storage",
                "points",
                "acc-usage",
                "acc-updates",
                "acc-shortcuts",
                "acc-docs",
                "acc-sign-out",
            ] {
                let rect = bounds(id).unwrap();
                assert!(
                    rect.top() >= prev && rect.bottom() <= px(height),
                    "{id} {rect:?}"
                );
                assert!(rect.left() >= px(8.) && rect.right() <= px(width - 8.));
                assert!(rect.size.width >= px(249.));
                if activity {
                    assert!(rect.left() >= button.right());
                } else {
                    assert!(rect.bottom() < button.top());
                }
                prev = rect.bottom();
            }
            projects_click(&mut h, "acc-shortcuts");
            h.read(|app, _| {
                assert_eq!(app.overlay, Some(Overlay::Shortcuts));
                assert!(!app.sidebar.has_popup());
            });
        }
    }
}

#[test]
fn sidebar_account_quota_goes_to_its_setting_and_docs_open_the_readme() {
    use crate::settings::SectionId;

    for id in ["devices", "storage", "points"] {
        let mut h = sidebar(true, false, 1280., 820.);
        projects_click(&mut h, "sidebar-account");
        projects_click(&mut h, id);
        h.read(|app, _| {
            assert_eq!(app.overlay, Some(Overlay::Settings));
            assert_eq!(app.settings.section, SectionId::Account);
            assert_eq!(app.settings.row_state().flashed, Some(id));
        });
    }
    let mut h = sidebar(false, true, 1280., 820.);
    h.update(|app, _, _| app.links.intercepted = Some(Vec::new()));
    projects_click(&mut h, "sidebar-account");
    projects_click(&mut h, "acc-docs");
    h.read(|app, _| {
        assert!(!app.sidebar.has_popup());
        assert_eq!(
            app.links.intercepted.as_ref().unwrap(),
            &["https://github.com/Ariember/Oinas#readme"]
        );
    });
    projects_click(&mut h, "sidebar-account");
    projects_click(&mut h, "acc-usage");
    h.read(|app, _| assert_eq!(app.page, crate::Page::Usage));
}

#[test]
fn sidebar_account_uses_the_local_profile_and_waits_for_sign_out() {
    use crate::host::{Host, Request};
    use serde_json::json;

    let mut h = sidebar(true, false, 1280., 820.);
    let (host, commands) = Host::fixture();
    let request = |action: &str| {
        std::iter::from_fn(|| commands.try_recv().ok())
            .find_map(|command| match command.request {
                Request::Service {
                    service: "account",
                    token,
                    data,
                } if data["action"] == action => Some((command.id, token)),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no account request for {action}"))
    };
    let profile = |revision, hidden| {
        json!({
            "revision": revision, "cloud": true, "hideAccount": hidden,
            "account": {
                "state": "signed-in", "name": "Reviewer", "email": "test@example.invalid",
                "plan": "example", "subscription": "active", "plainText": false,
                "devices": 9, "maxDevices": null, "storageBytes": 1024, "maxStorageBytes": 2048,
                "points": 0
            }
        })
    };
    h.update(|app, window, cx| {
        app.demo = false;
        app.host = Some(host);
        app.live = Some(Default::default());
        app.fixture_update(
            json!({"op":"catalog","projects":[],"sessions":[]}),
            window,
            cx,
        );
        let (id, token) = request("profile");
        app.receive_account(id, token, Ok(profile(1, false)), window, cx);
        assert_eq!(app.account_name(true), "Reviewer");
    });
    h.draw();
    projects_click(&mut h, "sidebar-account");
    h.update(|app, window, cx| {
        let (id, token) = request("refresh");
        app.refresh_sidebar_account(cx);
        assert_eq!(app.account_name(true), "Reviewer");
        app.receive_account(id, token, Ok(profile(2, true)), window, cx);
        assert_eq!(app.account_name(true), crate::account_live::ACCOUNT_MASK);
        let _ = app.render_live_account(cx);
    });
    h.draw();
    projects_click(&mut h, "acc-header");
    h.read(|app, _| assert!(app.sidebar.has_popup()));
    projects_click(&mut h, "sidebar-account");
    projects_click(&mut h, "sidebar-account");
    while let Ok(command) = commands.try_recv() {
        assert!(!matches!(
            command.request,
            Request::Service {
                service: "account",
                ..
            }
        ));
    }
    projects_click(&mut h, "acc-sign-out");
    h.update(|app, window, cx| {
        let (id, token) = request("sign-out");
        assert!(app.live_account_signed_in());
        assert!(!app.sidebar.has_popup());
        app.receive_account(
            id,
            token,
            Ok(json!({
                "revision": 3, "cloud": true, "account": {"state": "signed-out"}
            })),
            window,
            cx,
        );
        assert!(!app.live_account_signed_in());
    });
    h.draw();
    projects_click(&mut h, "sidebar-account");
    assert!(bounds("devices").is_err() && bounds("acc-sign-out").is_err());
    projects_click(&mut h, "acc-sign-in");
    request("sign-in");
}

fn sidebar(zh: bool, dark: bool, width: f32, height: f32) -> Harness {
    let mut h = Harness::new(
        zh,
        dark,
        width,
        height,
        vec![Message::User("Review".into())],
    );
    h.update(|app, window, cx| {
        app.sessions[0].project = "example".into();
        app.composer
            .set_value_with_selection("draft".into(), 5..5, window, cx);
        if app.layout.narrow {
            app.toggle_sidebar(cx);
        }
        cx.notify();
    });
    h.draw();
    h
}

fn click_row(h: &mut Harness, count: usize, modifiers: Modifiers) {
    let rect = bounds("sidebar-session-0").unwrap();
    let position = point(rect.left() + px(8.), rect.center().y);
    h.window.simulate_mouse_move(position);
    h.draw();
    h.window.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position,
        modifiers,
        click_count: count,
        first_mouse: false,
    });
    h.window.simulate_event(MouseUpEvent {
        button: MouseButton::Left,
        position,
        modifiers,
        click_count: count,
    });
    h.draw();
}

#[test]
fn sidebar_preview_waits_for_intent_and_stays_open_across_the_gap() {
    for (zh, dark, width, height) in CASES {
        let mut h = sidebar(zh, dark, width, height);
        let row = bounds("sidebar-session-0").unwrap();
        h.window
            .simulate_mouse_move(point(row.left() + px(8.), row.center().y));
        h.draw();
        h.app.advance_clock(Duration::from_millis(550));
        h.draw();
        assert!(bounds("sidebar-session-card").is_err());
        h.app.advance_clock(Duration::from_millis(75));
        h.draw();
        let card = bounds("sidebar-session-card").unwrap();
        assert!(card.left() > row.right());
        assert!(card.right() <= px(width));
        let gap = point(card.left() - px(5.), card.center().y);
        h.window.simulate_mouse_move(gap);
        h.draw();
        h.app.advance_clock(Duration::from_millis(75));
        h.window.simulate_mouse_move(card.center());
        h.draw();
        h.app.advance_clock(Duration::from_millis(200));
        h.draw();
        assert!(bounds("sidebar-session-card").is_ok());
        h.window
            .simulate_mouse_move(point(px(width - 5.), px(height - 5.)));
        h.draw();
        h.app.advance_clock(Duration::from_millis(175));
        h.draw();
        assert!(bounds("sidebar-session-card").is_err());
    }
}

#[test]
fn sidebar_hover_paints_the_current_row_on_entry_and_rapid_reversals() {
    for (zh, dark, width, height) in CASES {
        let mut h = sidebar(zh, dark, width, height);
        add_second_folder(&mut h);
        h.update(|app, _, cx| {
            app.settings.set_system_motion(false);
            app.settings.always_reduce_motion = false;
            app.settings.background_motion = true;
            cx.set_reduce_motion(false);
            cx.notify();
        });
        h.draw();
        let color = h.read(|app, _| {
            assert!(!app.theme.reduce_motion);
            gpui::Background::from(app.theme.c("shell-hover"))
        });
        for index in [1, 2, 1] {
            let point = bounds(&format!("sidebar-session-{index}"))
                .unwrap()
                .center();
            h.window.simulate_mouse_move(point);
            h.draw();
            assert!(bounds("sidebar-fill").unwrap().contains(&point));
            h.window.update(|_, window, _| {
                let point = point.scale(window.scale_factor());
                assert!(window.painted_quads().iter().any(|quad| {
                    quad.background == color
                        && quad.bounds.contains(&point)
                        && quad.content_mask.bounds.contains(&point)
                }));
            });
            h.app.advance_clock(Duration::from_millis(8));
        }
        h.window.simulate_mouse_move(point(px(width - 4.), px(4.)));
        h.draw();
        h.app.advance_clock(Duration::from_millis(50));
        h.draw();
        assert!(bounds("sidebar-fill").is_err());
    }
}

#[test]
fn compact_sidebar_actions_do_not_queue_an_animation_frame_per_row() {
    let mut h = sidebar(true, false, 680., 640.);
    h.update(|app, _, cx| {
        app.settings.set_system_motion(false);
        app.settings.always_reduce_motion = false;
        app.settings.background_motion = true;
        cx.set_reduce_motion(false);
        cx.notify();
    });
    h.draw();
    h.read(|app, cx| assert!(!app.theme.reduce_motion && !cx.reduce_motion()));
    let mut grow = |count| {
        h.window
            .update(|_, window, cx| window.simulate_next_frame(cx));
        let list = h.update(|app, _, cx| {
            for index in app.sessions.len()..count {
                app.sessions.push(Session::new(
                    format!("project-{index:02}"),
                    "Review",
                    "CodexMark",
                    vec![Message::User("Review".into())],
                ));
            }
            cx.notify();
            app.sidebar.scroll_handle.clone()
        });
        h.draw();
        assert!(list.max_offset().y > list.bounds().size.height);
        let frames = h
            .window
            .update(|_, window, cx| window.simulate_next_frame(cx));
        (list.max_offset().y, frames)
    };
    // Both lists overflow. Mounting more off-screen folders and sessions should
    // not add work to the next frame when their actions are always visible.
    let (short, baseline) = grow(16);
    let (long, callbacks) = grow(80);
    assert!(long > short);
    assert!(
        callbacks <= baseline,
        "{callbacks} callbacks, previously {baseline}"
    );
    let list = h.read(|app, _| app.sidebar.scroll_handle.clone());
    list.set_offset(point(px(0.), -long));
    h.draw();
    let more = bounds("sidebar-more-79").unwrap().center();
    assert!(list.bounds().contains(&more));
    h.window.simulate_mouse_move(more);
    h.draw();
    h.window.simulate_click(more, MouseButton::Left);
    h.draw();
    h.read(|app, _| assert!(matches!(app.overlay, Some(Overlay::Session(79, _)))));
}

#[test]
fn sidebar_moving_to_row_tools_cancels_the_delayed_preview() {
    let mut h = sidebar(false, true, 1280., 820.);
    let row = bounds("sidebar-session-0").unwrap();
    h.window
        .simulate_mouse_move(point(row.left() + px(8.), row.center().y));
    h.draw();
    h.app.advance_clock(Duration::from_millis(450));
    let button = bounds("sidebar-more-0").unwrap().center();
    h.window.simulate_mouse_move(button);
    h.draw();
    h.app.advance_clock(Duration::from_millis(300));
    h.draw();
    assert!(bounds("sidebar-session-card").is_err());
    h.window.simulate_click(button, MouseButton::Left);
    h.draw();
    h.read(|app, _| assert!(matches!(app.overlay, Some(Overlay::Session(0, _)))));
}

fn show_preview(h: &mut Harness) {
    let row = bounds("sidebar-session-0").unwrap();
    h.window
        .simulate_mouse_move(point(row.left() + px(8.), row.center().y));
    h.draw();
    h.app.advance_clock(Duration::from_millis(625));
    h.draw();
    assert!(bounds("sidebar-session-card").is_ok());
}

fn repeat_escape(h: &mut Harness) {
    h.window.simulate_event(gpui::KeyDownEvent {
        keystroke: gpui::Keystroke::parse("escape").unwrap(),
        is_held: true,
        prefer_character_input: false,
    });
    h.draw();
}

#[test]
fn sidebar_escape_closes_the_preview_without_stopping_the_turn() {
    for composer in [true, false] {
        let mut h = sidebar(true, true, 1280., 820.);
        h.update(|app, window, cx| {
            app.sessions[0].running = true;
            if composer {
                app.composer.focus(window, cx);
            } else {
                app.focus.focus(window, cx);
            }
            cx.notify();
        });
        h.draw();
        show_preview(&mut h);
        h.window.simulate_keystroke("escape");
        h.draw();
        assert!(bounds("sidebar-session-card").is_err());
        repeat_escape(&mut h);
        h.update(|app, window, cx| {
            assert!(app.sessions[0].running);
            assert_eq!(app.composer.value(cx), "draft");
            assert_eq!(app.composer.editor_focused(window, cx), composer);
        });
        h.window.simulate_keystroke("escape");
        h.draw();
        h.read(|app, _| assert!(!app.sessions[0].running));
    }
}

#[test]
fn sidebar_preview_leaves_preedit_and_find_to_the_focused_input() {
    let mut h = sidebar(true, false, 1280., 820.);
    h.update(|app, window, cx| {
        app.composer.focus(window, cx);
        app.composer.simulate_preedit("候选", window, cx);
    });
    h.draw();
    show_preview(&mut h);
    h.read(|app, cx| assert!(app.composer.is_composing(cx)));
    h.window.simulate_keystroke("escape");
    h.draw();
    assert!(bounds("sidebar-session-card").is_ok());
    h.read(|app, cx| {
        assert!(!app.composer.is_composing(cx));
        assert_eq!(app.composer.value(cx), "draft候选");
    });
    h.window.simulate_keystroke("escape");
    h.draw();
    assert!(bounds("sidebar-session-card").is_err());
    h.window.simulate_keystroke("ctrl-f");
    h.draw();
    h.window.simulate_input("review");
    h.draw();
    show_preview(&mut h);
    h.window.simulate_keystroke("escape");
    h.draw();
    assert!(bounds("sidebar-session-card").is_err());
    repeat_escape(&mut h);
    h.update(|app, window, cx| {
        assert!(app.thread_find_input_focused(window, cx));
        assert_eq!(
            app.thread_find_input().unwrap().read(cx).value().as_ref(),
            "review"
        );
    });
}

#[test]
fn sidebar_preview_dismisses_before_an_empty_composer_can_reject_a_review() {
    let mut h = Harness::new(
        false,
        true,
        1280.,
        820.,
        vec![
            Message::User("Review".into()),
            Message::Permission {
                title: "Edit".into(),
                detail: "example.rs".into(),
                approved: None,
            },
        ],
    );
    h.update(|app, window, cx| app.composer.focus(window, cx));
    h.draw();
    show_preview(&mut h);
    h.window.simulate_keystroke("escape");
    h.draw();
    assert!(bounds("sidebar-session-card").is_err());
    repeat_escape(&mut h);
    h.update(|app, window, cx| {
        assert!(app.composer.editor_focused(window, cx));
        assert!(app.composer.value(cx).is_empty());
        assert!(app.sessions[0].waiting && app.sessions[0].messages[1].pending());
    });
    h.window.simulate_keystroke("escape");
    h.draw();
    h.read(|app, _| {
        assert!(matches!(
            app.sessions[0].messages[1],
            Message::Permission {
                approved: Some(false),
                ..
            }
        ))
    });
}

fn projects_click(h: &mut Harness, id: &str) {
    let position = bounds(id).unwrap().center();
    h.window.simulate_mouse_move(position);
    h.draw();
    h.window.simulate_click(position, MouseButton::Left);
    h.draw();
}

fn add_second_folder(h: &mut Harness) {
    h.update(|app, _, cx| {
        for title in ["One", "Two"] {
            app.sessions.push(Session::new(
                "second".into(),
                title,
                "CodexMark",
                vec![Message::User(title.into())],
            ));
        }
        cx.notify();
    });
    h.draw();
    h.read(|app, _| assert_eq!(app.visible_sidebar_sessions(), [0, 1, 2]));
}

#[test]
fn typing_preserves_sidebar_hit_targets_and_the_previous_draft() {
    for (zh, dark, width, height) in [(false, false, 1380., 860.), (true, true, 1040., 690.)] {
        let mut h = sidebar(zh, dark, width, height);
        add_second_folder(&mut h);
        h.update(|app, window, cx| app.reveal_composer(window, cx));
        h.draw();
        let center = bounds("sidebar-session-1").unwrap().center();
        for key in ["x", "y", "z"] {
            h.window.simulate_keystroke(key);
        }
        h.window.simulate_click(center, MouseButton::Left);
        h.draw();
        h.read(|app, _| {
            assert_eq!(app.active, 1);
            assert_eq!(app.sessions[0].draft, "draftxyz");
        });
    }
}

fn move_folder(h: &mut Harness, position: gpui::Point<gpui::Pixels>) {
    h.window.simulate_event(MouseMoveEvent {
        position,
        pressed_button: Some(MouseButton::Left),
        modifiers: Default::default(),
    });
    h.draw();
}

fn start_folder_drag(h: &mut Harness, id: &str, target: gpui::Point<gpui::Pixels>) {
    let start = bounds(id).unwrap().center();
    h.window.simulate_mouse_move(start);
    h.draw();
    h.window.simulate_mouse_down(start, MouseButton::Left);
    h.draw();
    let step = if start.y > target.y { -8. } else { 8. };
    move_folder(h, point(start.x, start.y + px(step)));
    h.read(|_, cx| assert!(cx.has_active_drag()));
    move_folder(h, target);
}

fn drag_second_folder_before_first(h: &mut Harness, release_outside: bool) {
    let first = bounds("folder-btn:example").unwrap();
    assert!(bounds("folder-btn:second").unwrap().top() > first.bottom());
    let mut target = point(first.center().x, first.top() + px(4.));
    start_folder_drag(h, "folder-btn:second", target);
    assert!(bounds("folder-btn:second").unwrap().top() < first.bottom());
    assert!(bounds("folder-btn:example").unwrap().top() > first.bottom());
    if release_outside {
        target.x = h.read(|app, _| app.sidebar.scroll_handle.bounds().right() + px(50.));
        move_folder(h, target);
    }
    h.window.simulate_mouse_up(target, MouseButton::Left);
    h.draw();
}

#[test]
fn sidebar_folder_drag_sends_handles_and_restores_the_host_order() {
    use crate::host::{Host, Request};
    use serde_json::json;

    for pinned in [false, true] {
        let mut h = sidebar(true, false, 1280., 820.);
        let (host, commands) = Host::fixture();
        h.update(|app, window, cx| {
            app.demo = false;
            app.settings.activity_sidebar = pinned;
            app.host = Some(host);
            app.live = Some(Default::default());
            app.fixture_update(
                json!({"op":"catalog","projects":[
                    {"path":"example","name":"A","missing":false,"handle":"a","pinnedAt":pinned.then_some(1)},
                    {"path":"second","name":"B","missing":false,"handle":"b","pinnedAt":pinned.then_some(2)}
                ],"sessions":[]}),
                window, cx,
            );
        });
        h.draw();
        let request = |action: &str| {
            std::iter::from_fn(|| commands.try_recv().ok())
                .find_map(|line| match line.request {
                    Request::Service {
                        service: "projects",
                        token,
                        data,
                    } if data["action"] == action => Some((token, data)),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {action} request"))
        };
        let reply = |h: &mut Harness, token: u32, action: &str, reversed: bool| {
            let order = if reversed {
                ["second", "example"]
            } else {
                ["example", "second"]
            };
            h.update(|app, window, cx| {
                app.fixture_update(
                    json!({
                        "op":"service","service":"projects","id":0,"token":token,
                        "data":{"action":action,"groups":[],"projects":[
                            {"path":"example","name":"A","order":usize::from(reversed)},
                            {"path":"second","name":"B","order":usize::from(!reversed)}
                        ],"noProject":{"pinnedProjectOrder":order}}
                    }),
                    window,
                    cx,
                );
            });
            h.draw();
        };
        reply(&mut h, request("list").0, "list", false);
        drag_second_folder_before_first(&mut h, false);
        let action = if pinned { "setPinnedOrder" } else { "move" };
        let (token, data) = request(action);
        let expected = if pinned {
            json!({"action":action,"handles":["b","a"]})
        } else {
            json!({"action":action,"handle":"b","beforeHandle":"a"})
        };
        assert_eq!(data, expected);
        reply(&mut h, token, action, true);
        assert!(
            bounds("folder-btn:second").unwrap().top()
                < bounds("folder-btn:example").unwrap().top()
        );
        h.update(|app, _, cx| app.load_live_projects_meta(cx));
        reply(&mut h, request("list").0, "list", true);
        assert!(
            bounds("folder-btn:second").unwrap().top()
                < bounds("folder-btn:example").unwrap().top()
        );
    }
}

#[test]
fn sidebar_folder_drag_moves_sessions_and_navigation_together() {
    for (zh, dark, width, height) in CASES {
        let mut h = sidebar(zh, dark, width, height);
        add_second_folder(&mut h);
        drag_second_folder_before_first(&mut h, false);
        let rows = [
            "folder-btn:",
            "folder-btn:second",
            "sidebar-session-1",
            "sidebar-session-2",
            "folder-btn:example",
            "sidebar-session-0",
        ]
        .map(|id| bounds(id).unwrap().center().y);
        assert!(rows.windows(2).all(|pair| pair[0] < pair[1]), "{rows:?}");
        h.read(|app, cx| {
            assert_eq!(app.visible_sidebar_sessions(), [1, 2, 0]);
            assert_eq!(app.active, 0);
            assert_eq!(app.composer.value(cx), "draft");
        });
        let end = bounds("sidebar-session-0").unwrap().center();
        start_folder_drag(&mut h, "folder-btn:second", end);
        h.window.simulate_mouse_up(end, MouseButton::Left);
        h.draw();
        h.read(|app, _| assert_eq!(app.visible_sidebar_sessions(), [0, 1, 2]));
    }
}

#[test]
fn short_sidebar_scrolls_the_last_session_clear_of_pending_requests() {
    for (zh, dark, ui) in [(false, true, 13), (true, false, 16)] {
        let mut h = sidebar(zh, dark, 860., 600.);
        let list = h.update(|app, _, cx| {
            app.settings.ui_size = ui;
            app.theme.ui = f32::from(ui);
            app.theme.install(&app.settings, cx);
            for i in 1..10 {
                app.sessions.push(Session::new(
                    format!("project-{i}"),
                    "Review",
                    "CodexMark",
                    vec![Message::Permission {
                        title: "Inspect files".into(),
                        detail: "List the working directory".into(),
                        approved: None,
                    }],
                ));
            }
            cx.notify();
            app.sidebar.scroll_handle.clone()
        });
        h.draw();
        let last = h.read(|app, _| *app.visible_sidebar_sessions().last().unwrap());
        let bar = bounds("sidebar-request-bar").unwrap();
        assert!(list.bounds().bottom() + px(8.) <= bar.top());
        assert!(list.max_offset().y > px(0.));
        let center = list.bounds().center();
        h.window.simulate_mouse_move(center);
        h.window.simulate_scroll(center, point(px(0.), px(-1500.)));
        h.draw();
        let row = bounds(&format!("sidebar-session-{last}")).unwrap();
        assert!(row.top() >= list.bounds().top() && row.bottom() <= list.bounds().bottom());
        assert_eq!(bounds("sidebar-request-bar").unwrap(), bar);
        h.window.simulate_click(row.center(), MouseButton::Left);
        h.draw();
        h.read(|app, _| assert_eq!(app.active, last));
    }
}

#[test]
fn sidebar_folder_drag_scrolls_at_the_edge_and_escape_cancels() {
    let mut h = sidebar(false, true, 1280., 820.);
    let list = h.update(|app, _, cx| {
        for i in 1..20 {
            app.sessions.push(Session::new(
                format!("folder-{i}"),
                "Test",
                "CodexMark",
                vec![Message::User("test".into())],
            ));
        }
        cx.notify();
        app.sidebar.scroll_handle.clone()
    });
    h.draw();
    let start = bounds("folder-btn:example").unwrap().center();
    let edge = point(start.x, list.bounds().bottom() - px(6.));
    let original = h.read(|app, _| app.visible_sidebar_sessions());
    start_folder_drag(&mut h, "folder-btn:example", edge);
    assert!(list.offset().y < px(0.));
    h.window.simulate_keystroke("escape");
    h.draw();
    h.read(|_, cx| assert!(!cx.has_active_drag()));
    h.window.simulate_mouse_up(edge, MouseButton::Left);
    h.draw();
    h.read(|app, _| assert_eq!(app.visible_sidebar_sessions(), original));
}

#[test]
fn sidebar_folder_drag_cancels_outside_and_preserves_collapse_on_drop() {
    let mut h = sidebar(true, true, 1280., 820.);
    add_second_folder(&mut h);
    projects_click(&mut h, "folder-btn:second");
    h.read(|app, _| assert_eq!(app.visible_sidebar_sessions(), [0]));
    let first = || bounds("folder-btn:example").unwrap().top();
    let second = || bounds("folder-btn:second").unwrap().top();
    drag_second_folder_before_first(&mut h, true);
    assert!(first() < second());
    drag_second_folder_before_first(&mut h, false);
    assert!(second() < first());
    h.read(|app, _| assert_eq!(app.visible_sidebar_sessions(), [0]));
    projects_click(&mut h, "folder-btn:second");
    h.read(|app, _| assert_eq!(app.visible_sidebar_sessions(), [1, 2, 0]));
}

#[test]
fn projects_menu_groups_actions_and_opens_submenus_in_both_sidebars() {
    for (zh, dark, width, height) in CASES {
        for activity in [false, true] {
            let mut h = sidebar(zh, dark, width, height);
            h.update(|app, _, cx| {
                app.settings.activity_sidebar = activity;
                app.sessions.push(Session::new(
                    "second".into(),
                    "Other",
                    "CodexMark",
                    vec![Message::User("Other".into())],
                ));
                cx.notify();
            });
            h.draw();
            let more = bounds("projects-more").unwrap();
            let add = bounds("projects-add").unwrap();
            assert!(more.right() <= add.left());
            assert_eq!(more.center().y, add.center().y);
            projects_click(&mut h, "projects-more");
            let rows = [
                "projects-locate",
                "projects-sort",
                "projects-only",
                "projects-fold",
                "projects-group",
                "projects-import",
            ]
            .map(|id| bounds(id).unwrap());
            assert!(rows[0].top() >= more.bottom());
            for (i, pair) in rows.windows(2).enumerate() {
                let gap = pair[1].top() - pair[0].bottom();
                assert_eq!(gap > px(4.), matches!(i, 0 | 2 | 4));
            }
            assert!(rows[5].bottom() <= px(height));
            projects_click(&mut h, "projects-group");
            projects_click(&mut h, "projects-import");
            h.read(|app, _| assert!(app.sidebar.has_popup() && !app.migration_dialog_open()));
            h.window.simulate_mouse_move(rows[1].center());
            h.draw();
            let recent = bounds("projects-recent").unwrap();
            assert!(recent.left() >= rows[1].right() || recent.right() <= rows[1].left());
            assert!(recent.left() >= px(0.) && recent.right() <= px(width));
            projects_click(&mut h, "projects-recent");
            h.read(|app, _| {
                assert!(!app.sidebar.has_popup());
                assert_eq!(
                    app.project_sort_mode(),
                    crate::sidebar::ProjectSortMode::Activity
                );
            });
            projects_click(&mut h, "projects-more");
            projects_click(&mut h, "projects-fold");
            h.read(|app, _| {
                for key in ["", "example", "second"] {
                    assert!(app.sidebar.collapsed_projects.contains(key));
                }
            });
            projects_click(&mut h, "projects-more");
            projects_click(&mut h, "projects-locate");
            h.read(|app, _| {
                assert!(!app.sidebar.collapsed_projects.contains("example"));
                assert!(app.sidebar.collapsed_projects.contains("second"));
            });
            projects_click(&mut h, "projects-more");
            projects_click(&mut h, "projects-more");
            h.read(|app, _| assert!(!app.sidebar.has_popup()));
        }
    }
}

#[test]
fn projects_menu_filters_rows_and_navigation_and_recovers_hidden_sessions() {
    let mut h = sidebar(true, false, 680., 640.);
    h.update(|app, _, cx| {
        for i in 1..=8 {
            let mut s = Session::new(
                "other".into(),
                "Other",
                "CodexMark",
                vec![Message::User("Other".into())],
            );
            s.running = i <= 6;
            s.waiting = i == 7;
            app.sessions.push(s);
        }
        cx.notify();
    });
    h.draw();
    let filter = |h: &mut Harness, id| {
        projects_click(h, "projects-more");
        projects_click(h, "projects-only");
        projects_click(h, id);
    };
    filter(&mut h, "projects-running");
    assert!(bounds("folder-btn:example").is_err());
    assert!(bounds("sidebar-session-6").is_ok());
    assert!(bounds("sidebar-session-7").is_err());
    h.read(|app, _| assert_eq!(app.visible_sidebar_sessions(), (1..=6).collect::<Vec<_>>()));
    filter(&mut h, "projects-waiting");
    assert!(bounds("sidebar-session-7").is_ok());
    h.read(|app, _| assert_eq!(app.visible_sidebar_sessions(), (1..=7).collect::<Vec<_>>()));
    projects_click(&mut h, "projects-more");
    projects_click(&mut h, "projects-locate");
    assert!(bounds("folder-btn:example").is_ok());
    assert!(bounds("projects-clear").is_err());
    filter(&mut h, "projects-unread");
    h.read(|app, _| assert!(app.visible_sidebar_sessions().is_empty()));
    h.update(|app, _, cx| {
        for session in &mut app.sessions[1..=6] {
            session.running = false;
            session.unread = true;
        }
        cx.notify();
    });
    h.draw();
    assert!(bounds("sidebar-session-6").is_ok());
    h.read(|app, _| assert_eq!(app.visible_sidebar_sessions(), (1..=6).collect::<Vec<_>>()));
    projects_click(&mut h, "projects-clear");
    assert!(bounds("sidebar-session-0").is_ok());
    assert!(bounds("sidebar-session-6").is_err());
    for _ in 0..2 {
        projects_click(&mut h, "projects-more");
        projects_click(&mut h, "projects-fold");
    }
    h.read(|app, _| assert!(app.sidebar.collapsed_projects.is_empty()));
    projects_click(&mut h, "projects-more");
    projects_click(&mut h, "projects-sort");
    let header = bounds("projects-more").unwrap();
    let outside = point(header.left() - px(20.), header.center().y);
    h.window.simulate_mouse_move(outside);
    h.window.simulate_click(outside, MouseButton::Left);
    h.draw();
    h.read(|app, _| assert!(!app.sidebar.has_popup()));
    projects_click(&mut h, "projects-more");
    projects_click(&mut h, "projects-only");
    h.window.simulate_keystroke("escape");
    h.draw();
    h.read(|app, _| assert!(!app.sidebar.has_popup() && app.layout.drawer));
}

fn open_project_menu(h: &mut Harness) {
    let folder = bounds("folder-btn:example").unwrap().center();
    h.window.simulate_mouse_move(folder);
    h.window.simulate_click(folder, MouseButton::Right);
    h.draw();
    h.read(|app, _| assert!(app.sidebar.has_popup()));
}

#[test]
fn drawer_escape_closes_the_confirmation_then_project_menu_then_drawer() {
    let mut h = sidebar(false, false, 680., 640.);
    open_project_menu(&mut h);
    h.update(|app, _, cx| {
        app.session_controls.idle_archive_prompt =
            Some(crate::session_controls::IdleArchivePrompt { days: 30, count: 2 });
        cx.notify();
    });
    h.draw();
    h.window.simulate_keystroke("escape");
    h.draw();
    repeat_escape(&mut h);
    h.read(|app, _| {
        assert!(app.session_controls.idle_archive_prompt.is_none());
        assert!(app.sidebar.has_popup() && app.layout.drawer);
    });
    h.window.simulate_keystroke("escape");
    h.draw();
    repeat_escape(&mut h);
    h.read(|app, _| assert!(!app.sidebar.has_popup() && app.layout.drawer));
    assert!(bounds("folder-btn:example").is_ok());
    h.window.simulate_keystroke("escape");
    h.draw();
    h.read(|app, _| assert!(!app.layout.drawer));
    assert!(bounds("folder-btn:example").is_err());
}

#[test]
fn collapsing_the_wide_sidebar_leaves_keyboard_focus_in_the_main_page() {
    let mut h = sidebar(false, false, 1280., 640.);
    h.update(|app, window, cx| app.focus.focus(window, cx));
    h.draw();
    h.window.simulate_keystroke("ctrl-b");
    h.draw();
    h.update(|app, window, _| {
        assert!(app.layout.collapsed && !app.layout.narrow);
        assert!(app.focus.is_focused(window));
    });
}

#[test]
fn hiding_the_sidebar_by_shortcut_or_resize_does_not_revive_a_project_menu() {
    for resize in [false, true] {
        let mut h = sidebar(true, true, if resize { 1280. } else { 680. }, 640.);
        open_project_menu(&mut h);
        if resize {
            // TestAppWindow::simulate_resize holds the app borrow needed by its resize callback.
            h.window.update(|_, window, cx| {
                let size = gpui::size(px(680.), px(640.));
                window.resize(size);
                window.bounds_changed(cx);
                assert_eq!(window.viewport_size(), size);
            });
        } else {
            h.window.simulate_keystroke("ctrl-b");
            h.read(|app, _| assert!(!app.sidebar.has_popup()));
        }
        h.draw();
        h.update(|app, window, cx| {
            assert!(app.layout.narrow && !app.layout.drawer, "resize={resize}");
            assert!(!app.sidebar.has_popup());
            assert!(app.composer.editor_focused(window, cx), "resize={resize}");
        });
        h.window.simulate_keystroke("ctrl-b");
        h.draw();
        h.read(|app, _| assert!(app.layout.drawer && !app.sidebar.has_popup()));
        assert!(bounds("folder-btn:example").is_ok());
    }
}

#[test]
fn sidebar_menu_highlight_tracks_keyboard_selection_inside_the_viewport() {
    for (zh, dark, width, height) in CASES {
        let mut h = sidebar(zh, dark, width, height);
        let row = bounds("sidebar-session-0").unwrap();
        h.window.simulate_mouse_move(row.center());
        h.window.simulate_click(row.center(), MouseButton::Right);
        h.draw();
        h.read(|app, _| assert!(matches!(app.overlay, Some(Overlay::Session(0, _)))));
        h.window.simulate_keystroke("home");
        h.draw();
        let first = bounds("menu-fill").unwrap();
        assert!(first.left() >= px(0.) && first.right() <= px(width));
        h.window.simulate_keystroke("down");
        h.draw();
        let next = bounds("menu-fill").unwrap();
        assert!(next.top() > first.top());
        h.window.simulate_keystroke("end");
        h.draw();
        let last = bounds("menu-fill").unwrap();
        assert!(last.top() >= next.top() && last.bottom() <= px(height));
        if width < 720. {
            repeat_escape(&mut h);
            h.read(|app, _| assert!(matches!(app.overlay, Some(Overlay::Session(0, _)))));
        }
        h.window.simulate_keystroke("escape");
        h.draw();
        assert!(bounds("menu-fill").is_err());
        h.read(|app, _| assert!(app.overlay.is_none()));
        if width < 720. {
            repeat_escape(&mut h);
            h.update(|app, window, _| {
                assert!(app.layout.drawer);
                assert!(
                    app.layout
                        .sidebar_focus
                        .as_ref()
                        .unwrap()
                        .is_focused(window)
                );
            });
            h.window.simulate_keystroke("escape");
            h.draw();
            h.read(|app, _| assert!(!app.layout.drawer));
        }
        h.update(|app, window, cx| assert!(app.composer.editor_focused(window, cx)));
    }
}

#[test]
fn sidebar_click_opens_and_double_click_renames_without_losing_the_draft() {
    for (zh, dark, width, height) in CASES {
        let mut h = sidebar(zh, dark, width, height);
        if width < 720. {
            // The drawer closes on a click. Its menu stays accessible without hover.
            let more = bounds("sidebar-more-0").unwrap().center();
            assert!(bounds("sidebar-archive-0").is_err());
            h.window.simulate_mouse_move(more);
            h.window.simulate_click(more, MouseButton::Left);
            h.draw();
            h.read(|app, _| assert!(matches!(app.overlay, Some(Overlay::Session(0, _)))));
            continue;
        }
        assert!(bounds("sidebar-more-0").is_err());
        click_row(&mut h, 1, Modifiers::default());
        h.read(|app, _| {
            assert_eq!(app.active, 0);
            assert!(app.overlay.is_none());
        });
        click_row(&mut h, 2, Modifiers::default());
        h.read(|app, _| assert_eq!(app.overlay, Some(Overlay::Rename(0, false))));
        let title = if zh { "新的名称" } else { "New title" };
        h.window.simulate_input(title);
        h.window.simulate_keystroke("enter");
        h.draw();
        h.read(|app, cx| {
            assert_eq!(app.sessions[0].title, title);
            assert_eq!(app.composer.value(cx), "draft");
            assert!(app.overlay.is_none());
        });
    }
}

#[test]
fn sidebar_selection_does_not_start_rename_and_f2_only_edits_the_focused_row() {
    let mut h = sidebar(true, false, 1280., 820.);
    let modifiers = Modifiers {
        control: !cfg!(target_os = "macos"),
        platform: cfg!(target_os = "macos"),
        ..Default::default()
    };
    click_row(&mut h, 2, modifiers);
    h.read(|app, _| {
        assert!(app.is_session_selected(0));
        assert!(app.overlay.is_none());
    });
    h.window.simulate_keystroke("f2");
    h.draw();
    h.read(|app, _| assert_eq!(app.overlay, Some(Overlay::Rename(0, false))));
    h.window.simulate_input("Cancelled");
    h.window.simulate_keystroke("escape");
    h.draw();
    h.read(|app, cx| {
        assert!(app.overlay.is_none());
        assert_eq!(app.sessions[0].title, "Test");
        assert_eq!(app.composer.value(cx), "draft");
    });
}

#[test]
fn sidebar_hover_archive_is_undoable_and_unavailable_during_work() {
    let mut h = sidebar(false, true, 1280., 820.);
    h.update(|app, _, cx| {
        app.sessions.push(Session::new(
            "example".into(),
            "Another",
            "CodexMark",
            vec![Message::User("One more".into())],
        ));
        app.sessions[1].running = true;
        cx.notify();
    });
    h.draw();
    for (id, running) in [(1, true), (0, false)] {
        let rect = bounds(&format!("sidebar-session-{id}")).unwrap();
        h.window
            .simulate_mouse_move(point(rect.left() + px(8.), rect.center().y));
        h.draw();
        let more = bounds(&format!("sidebar-more-{id}")).unwrap();
        let title = bounds(&format!("sidebar-session-{id}")).unwrap();
        assert!(title.right() <= more.left());
        let archive = bounds(&format!("sidebar-archive-{id}"));
        assert_eq!(archive.is_err(), running);
        if let Ok(archive) = archive {
            let button = archive.center();
            h.window.simulate_mouse_move(button);
            h.window.simulate_click(button, MouseButton::Left);
            h.draw();
        }
    }
    h.read(|app, _| {
        assert!(app.sessions[0].archived);
        assert!(!app.sessions[1].archived);
        assert_eq!(
            app.sidebar.selection.archive_undo.active().unwrap().items[0].id,
            0
        );
    });
    let undo = bounds("archive-undo-action").unwrap().center();
    h.window.simulate_mouse_move(undo);
    h.window.simulate_click(undo, MouseButton::Left);
    h.draw();
    h.read(|app, _| {
        assert!(!app.sessions[0].archived);
        assert!(app.sidebar.selection.archive_undo.active().is_none());
    });
}

#[test]
fn project_more_menu_matches_upstream_layout_and_submenus_across_themes_and_locales() {
    use crate::{Page, files_live::ExternalEditor, host::Host};
    use serde_json::json;

    let project_path = if cfg!(windows) {
        r"E:\code\Kettu"
    } else {
        "/work/Kettu"
    };

    for (zh, dark, width, height) in CASES {
        let mut h = sidebar(zh, dark, width, height);
        let (host, _commands) = Host::fixture();
        h.update(|app, window, cx| {
            app.demo = false;
            app.host = Some(host);
            app.live = Some(Default::default());
            app.live_files.editors.loaded = true;
            app.live_files.editors.editors = vec![ExternalEditor {
                id: "vscode".into(),
                name: "VS Code".into(),
            }];
            app.live_files.editors.last = Some("vscode".into());
            app.fixture_update(
                json!({
                    "op": "catalog",
                    "projects": [{
                        "path": project_path,
                        "name": "Kettu",
                        "missing": false,
                        "git": true,
                        "handle": "proj-h1",
                        "pinnedAt": null
                    }],
                    "sessions": [{
                        "id": "sess-1",
                        "handle": "sess-1",
                        "title": "Done session",
                        "projectPath": project_path,
                        "agentId": "codex",
                        "status": "closed",
                        "createdAt": 100,
                        "updatedAt": 500,
                        "permissionCount": 0
                    }]
                }),
                window,
                cx,
            );
            app.sidebar.projects.meta.loaded = true;
            app.sidebar.projects.meta.groups = vec![crate::sidebar::projects::ProjectGroup {
                id: "grp-1".into(),
                name: "Core".into(),
                order: 0,
            }];
            if app.layout.narrow {
                app.layout.drawer = true;
            }
            cx.notify();
        });
        h.draw();

        let folder_btn = bounds(&format!("folder-btn:{project_path}")).unwrap();
        h.window
            .simulate_mouse_move(point(folder_btn.left() + px(8.), folder_btn.center().y));
        h.draw();

        let more = bounds(&format!("folder-more:{project_path}")).unwrap();
        h.window.simulate_mouse_move(more.center());
        h.window.simulate_click(more.center(), MouseButton::Left);
        h.draw();

        let menu = bounds("popup-project-menu").unwrap();
        if more.bottom() + px(4.) + menu.size.height + px(8.) <= px(height) {
            assert!(menu.top() >= more.bottom());
        }
        assert!(menu.top() >= px(0.));
        assert!(menu.bottom() <= px(height));
        assert!(menu.right() <= px(width));

        let ordered_ids = [
            "proj-menu-new",
            "proj-menu-new-routine",
            "proj-menu-pin",
            "proj-menu-group",
            "proj-menu-open-with",
            "proj-menu-import-sessions",
            "proj-menu-archive-finished",
            "proj-menu-show-archived",
            "proj-menu-settings",
            "proj-menu-change-folder",
            "proj-menu-archive",
            "proj-menu-remove",
        ];
        let mut prev_bottom = menu.top();
        for id in ordered_ids {
            let rect = bounds(id).unwrap_or_else(|_| panic!("missing {id}"));
            assert!(
                rect.top() >= prev_bottom,
                "{id} overlapped previous row ({:?} < {:?})",
                rect.top(),
                prev_bottom
            );
            assert!(rect.bottom() <= menu.bottom());
            prev_bottom = rect.bottom();
        }

        // Hover Move to group -> opens group submenu to the right.
        let group_row = bounds("proj-menu-group").unwrap();
        h.window.simulate_mouse_move(group_row.center());
        h.draw();
        let group_sub = bounds("proj-group-submenu").unwrap();
        assert!(group_sub.left() >= menu.right());
        assert!(group_sub.right() <= px(width));

        // Hover Open with -> closes group submenu and opens Open with submenu.
        let open_with_row = bounds("proj-menu-open-with").unwrap();
        h.window.simulate_mouse_move(open_with_row.center());
        h.draw();
        assert!(bounds("proj-group-submenu").is_err());
        let open_sub = bounds("proj-open-with-submenu").unwrap();
        assert!(open_sub.left() >= menu.right());
        assert!(open_sub.right() <= px(width));

        // Hover Open in editor -> opens third-level editor submenu.
        let editor_row = bounds("proj-open-editor").unwrap();
        h.window.simulate_mouse_move(editor_row.center());
        h.draw();
        let editor_sub = bounds("proj-editor-submenu").unwrap();
        assert!(editor_sub.right() <= px(width));
        assert!(editor_sub.bottom() <= px(height));

        // Click New Routine... -> closes menu and opens a new routine draft targeting this project.
        let routine_row = bounds("proj-menu-new-routine").unwrap();
        h.window.simulate_mouse_move(routine_row.center());
        h.window
            .simulate_click(routine_row.center(), MouseButton::Left);
        h.draw();
        assert!(bounds("popup-project-menu").is_err());
        h.read(|app, _| {
            assert_eq!(app.page, Page::Routines);
            assert_eq!(
                app.live_routines.draft.project_path.as_deref(),
                Some(project_path)
            );
        });
    }
}
