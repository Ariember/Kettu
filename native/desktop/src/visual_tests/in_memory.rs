//! Exercise GPUI's event dispatch without a native window or a service process.
mod artifact_gallery;
mod artifacts;
mod catalog_market;
mod client_runtime;
mod composer;
mod composer_parity;
mod files_parity;
mod genui;
mod header;
mod history;
mod layout;
mod market_parity;
mod onboarding;
mod outline;
mod pages;
mod panel_tabs;
mod reply_cards;
mod requests;
mod routines;
mod settings;
mod settings_parity;
mod sidebar;
mod sidebar_parity;
mod thread;
mod thread_images;
mod thread_parity;
mod toasts;

use super::controls::bounds;
use crate::{
    Message, Options, Pane, Scene, Session, Theme, Workbench, host, settings::Settings,
    sidechat::Route, ui,
};
use gpui::{
    App, AppContext as _, Bounds, Context, Entity, Focusable as _, MouseButton, NoopTextSystem,
    TestApp, TestAppWindow, Window, WindowBounds, WindowOptions, px, size,
};
use gpui_component::Root;
use std::sync::Arc;

struct Harness {
    app: TestApp,
    window: TestAppWindow<Root>,
    view: Entity<Workbench>,
}

impl Harness {
    fn new(zh: bool, dark: bool, width: f32, height: f32, messages: Vec<Message>) -> Self {
        let options = Options::parse(
            [
                "--demo",
                "--reduce-motion",
                if zh { "--zh" } else { "--en" },
                if dark { "--dark" } else { "--light" },
            ]
            .into_iter()
            .map(str::to_owned),
        )
        .unwrap();
        assert_eq!(options.scene, Scene::Workbench);
        let theme = Theme {
            dark,
            zh,
            ui: 13.,
            prose: 14.,
            reduce_motion: true,
            reduce_transparency: false,
        };
        // The Windows headless platform still creates an HWND. TestApp uses TestPlatform.
        let mut app = TestApp::with_text_system_and_assets(
            Arc::new(NoopTextSystem::new()),
            Arc::new(ui::Assets),
        );
        app.update(|cx| {
            assert!(cx.is_test());
            crate::init_components(cx);
            theme.install(&Settings::default(), cx);
        });
        let window = app.open_window_with_options(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Default::default(),
                    size: size(px(width), px(height)),
                })),
                focus: false,
                show: false,
                ..Default::default()
            },
            |window, cx| {
                let view = cx.new(|cx| {
                    let mut this =
                        Workbench::new(&options, theme, host::Shutdown::default(), window, cx);
                    assert!(this.live.is_none() && this.host.is_none());
                    this.sessions =
                        vec![Session::new(String::new(), "Test", "CodexMark", messages)];
                    this.active = 0;
                    this.pane = None;
                    this
                });
                Root::new(view, window, cx)
            },
        );
        let view = window.read(|root, _| root.view().clone().downcast::<Workbench>().unwrap());
        let mut harness = Self { app, window, view };
        harness.draw();
        harness
    }

    fn draw(&mut self) {
        self.window.draw();
        self.app.run_until_parked();
    }

    fn activate(&mut self) {
        // GPUI activates a focused button on release if focus stayed put.
        // TestApp's simulate_keystroke only dispatches the key-down event.
        self.window.simulate_keystroke("enter");
        self.window.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
        });
    }

    fn read<R>(&self, f: impl FnOnce(&Workbench, &App) -> R) -> R {
        self.app.read_entity(&self.view, f)
    }

    fn update<R>(
        &mut self,
        f: impl FnOnce(&mut Workbench, &mut Window, &mut Context<Workbench>) -> R,
    ) -> R {
        self.window
            .update(|_, window, cx| self.view.update(cx, |this, cx| f(this, window, cx)))
    }
}

const CASES: [(bool, bool, f32, f32); 8] = [
    (false, false, 1380., 860.),
    (false, true, 1380., 860.),
    (true, false, 1380., 860.),
    (true, true, 1380., 860.),
    (false, false, 680., 640.),
    (false, true, 680., 640.),
    (true, false, 680., 640.),
    (true, true, 680., 640.),
];

#[test]
fn startup_accepts_profile_before_settings_and_forwards_window_visibility() {
    use host::{Host, Request};
    use serde_json::json;

    let mut h = Harness::new(true, false, 1024., 760., vec![]);
    let (host, commands) = Host::fixture();
    h.update(|app, window, cx| {
        app.host = Some(host);
        app.live = Some(Default::default());
        app.fixture_update(
            json!({"op":"catalog","projects":[],"sessions":[]}),
            window,
            cx,
        );
        let mut settings = None;
        let mut account = None;
        while let Ok(command) = commands.try_recv() {
            if let Request::Service {
                service,
                token,
                data,
            } = command.request
            {
                match (service, data["action"].as_str()) {
                    ("settings", Some("get")) => settings = Some((command.id, token)),
                    ("account", Some("profile")) => account = Some((command.id, token)),
                    _ => {}
                }
            }
        }
        let (id, token) = account.expect("profile should start without waiting for settings");
        app.receive_account(
            id,
            token,
            Ok(json!({
                "revision": 1, "cloud": false, "account": {"state": "signed-out"}
            })),
            window,
            cx,
        );
        assert!(app.live_account_loaded() && !app.live_settings.loaded());
        let (id, token) = settings.unwrap();
        let saved = crate::settings_live::capture(&app.settings);
        app.receive_settings(id, token, Ok(saved), window, cx);
        assert!(app.live_settings.loaded() && app.live_account_loaded());
        while let Ok(command) = commands.try_recv() {
            assert!(
                !matches!(command.request, Request::Service { service: "account", data, .. }
                if data["action"] == "profile")
            );
        }
    });
    h.update(|app, _, cx| app.sync_host_visibility(true, cx));
    h.app.run_until_parked();
    while commands.try_recv().is_ok() {}
    for expected in [false, true] {
        h.update(|app, _, cx| app.sync_host_visibility(expected, cx));
        h.app.run_until_parked();
        let mut sent = vec![];
        while let Ok(command) = commands.try_recv() {
            if let Request::Visibility { visible } = command.request {
                sent.push(visible);
            }
        }
        assert_eq!(sent, [expected]);
    }
}

#[test]
fn sidebar_navigation_stays_put_while_folders_scroll_and_locate_reveals_the_session() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![Message::User("Review".into())],
        );
        let list = h.update(|app, _, cx| {
            app.sessions[0].project = "active".into();
            for i in 1..36 {
                app.sessions.push(Session::new(
                    format!("project-{i:02}"),
                    "Example",
                    "CodexMark",
                    vec![Message::User("Review".into())],
                ));
            }
            if app.layout.narrow {
                app.toggle_sidebar(cx);
            }
            cx.notify();
            app.sidebar.scroll_handle.clone()
        });
        h.draw();
        let nav = bounds("nav-new").unwrap();
        let folder = bounds("folder-btn:active").unwrap();
        assert!(folder.top() > nav.bottom());
        h.window.simulate_mouse_move(folder.center());
        h.window.simulate_click(folder.center(), MouseButton::Left);
        h.draw();
        h.read(|app, _| assert!(app.sidebar.collapsed_projects.contains("active")));
        let bottom = list.max_offset().y;
        assert!(bottom > list.bounds().size.height);
        list.set_offset(gpui::point(px(0.), -bottom));
        h.draw();
        assert_eq!(bounds("nav-new").unwrap(), nav);
        h.update(|app, _, cx| app.locate_active_session(cx));
        h.draw();
        h.draw();
        h.read(|app, _| assert!(!app.sidebar.collapsed_projects.contains("active")));
        assert!(list.offset().y > -bottom);
        assert_eq!(bounds("nav-new").unwrap(), nav);
    }
}

#[test]
fn clicking_a_session_title_renames_in_place_without_changing_the_prompt() {
    use crate::actions::Overlay;

    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![Message::User("Review".into())],
        );
        let title = if zh { "审阅记录" } else { "Review notes" };
        h.update(|this, window, cx| {
            this.composer
                .set_value_with_selection("draft".into(), 5..5, window, cx);
            cx.notify();
        });
        h.draw();
        let name = bounds("session-title-name").unwrap();
        let more = bounds("session-more").unwrap();
        assert!(name.right() <= more.left());
        h.window.simulate_mouse_move(name.center());
        h.draw();
        assert!(bounds("title-fill").unwrap().contains(&name.center()));
        h.window.simulate_click(name.center(), MouseButton::Left);
        h.draw();
        h.read(|this, _| assert_eq!(this.overlay, Some(Overlay::Rename(0, true))));
        h.window.simulate_input(title);
        h.window.simulate_keystroke("enter");
        h.draw();
        h.read(|this, cx| {
            assert!(this.overlay.is_none());
            assert_eq!(this.sessions[0].title, title);
            assert_eq!(this.composer.value(cx), "draft");
        });
        let more = bounds("session-more").unwrap().center();
        h.window.simulate_mouse_move(more);
        h.window.simulate_click(more, MouseButton::Left);
        h.draw();
        h.read(|this, _| assert!(matches!(this.overlay, Some(Overlay::SessionMore(0, _)))));
    }
}

#[test]
fn side_suggestion_appends_at_the_caret_and_protects_whitespace() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![Message::User("Review".into())],
        );
        let (mut fixture, requests) = host::Host::fixture();
        fixture.ready = true;
        let input = h.update(|this, window, cx| {
            this.host = Some(fixture);
            this.sessions[0].side_chat.chat.route = Route::Hidden;
            this.show_pane(Some(Pane::SideChat), cx);
            this.ensure_side_session(0, window, cx)
        });
        h.draw();
        let button = bounds("side-suggestion-0").unwrap().center();
        h.window.simulate_mouse_move(button);
        h.window.simulate_click(button, MouseButton::Left);
        h.draw();
        let prompt = if zh {
            "现在做到哪了？"
        } else {
            "Where are we now?"
        };
        h.update(|_, window, cx| {
            let editor = input.read(cx);
            assert!(editor.focus_handle(cx).is_focused(window));
            assert_eq!(editor.text().to_string(), prompt);
            assert_eq!(editor.selected_range(), prompt.len()..prompt.len());
        });
        h.window.simulate_input("x");
        h.read(|this, cx| {
            assert_eq!(input.read(cx).text().to_string(), format!("{prompt}x"));
            assert!(this.composer.value(cx).is_empty());
            assert!(!this.sessions[0].side_chat.pending());
        });
        h.window.simulate_keystrokes("ctrl-a space");
        h.draw();
        h.read(|_, cx| assert_eq!(input.read(cx).text().to_string(), " "));
        assert!(bounds("side-suggestion-0").is_err());
        h.window.simulate_keystroke("backspace");
        h.draw();
        assert!(bounds("side-suggestion-0").is_ok());
        assert!(requests.is_empty());
    }
}

#[test]
fn escape_restores_the_composer_draft_before_stopping_a_running_turn() {
    for (zh, dark, width, height) in CASES {
        let recalled = if zh {
            "上一个问题"
        } else {
            "Previous question"
        };
        let draft = if zh {
            "草稿\n第二行"
        } else {
            "Draft\nSecond line"
        };
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![Message::User(recalled.into())],
        );
        h.update(|this, window, cx| {
            this.sessions[0].running = true;
            this.composer
                .set_value_with_selection(draft.into(), 0..0, window, cx);
            this.composer.focus(window, cx);
            cx.notify();
        });
        h.draw();
        h.window.simulate_keystroke("up");
        h.read(|this, cx| assert_eq!(this.composer.value(cx), recalled));
        h.window.simulate_keystroke("escape");
        h.read(|this, cx| {
            assert_eq!(this.composer.value(cx), draft);
            assert_eq!(this.composer.selected_range(cx), 0..0);
            assert!(this.sessions[0].running);
        });
    }
}

#[test]
fn git_list_keeps_keyboard_focus_across_recycled_rows() {
    use gpui::{ListAlignment, ListState};
    use serde_json::json;

    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![Message::User("Review".into())],
        );
        let (mut fixture, _requests) = host::Host::fixture();
        fixture.ready = true;
        let mut files = (0..100)
            .map(|i| {
                json!({
                    "path": format!("src/item-{i}.rs"), "status": "modified",
                    "insertions": 1, "deletions": 0,
                })
            })
            .collect::<Vec<_>>();
        files[0] = json!({"path":"src/item-0.rs","status":"deleted","insertions":0,"deletions":1});
        files[1] =
            json!({"path":"src/item-0.rs","status":"untracked","insertions":1,"deletions":0});
        let list = ListState::new(files.len(), ListAlignment::Top, px(100.));
        list.reset_with_uniform_height(files.len(), px(30.));
        h.update(|this, _, cx| {
            this.host = Some(fixture);
            this.live = Some(Default::default());
            this.settings.usage_local_scan = false;
            this.sessions[0].project = "fixture".into();
            this.live_git.bind_for_board_test(0, "fixture");
            this.live_git.status = Some(
                serde_json::from_value(json!({
                    "kind": "repo", "branch": "main", "oid": "abc", "detached": false,
                    "conflicts": 0, "insertions": files.len(), "deletions": 0, "commits": [],
                    "files": files, "omitted": 0,
                }))
                .unwrap(),
            );
            this.live_git.list = Some(list.clone());
            this.show_pane(Some(Pane::Git), cx);
            cx.notify();
        });
        h.draw();
        for (index, selected) in [(0, 1), (1, 2), (0, 1), (1, 0)] {
            let bounds = list.bounds_for_item(index).expect("Git row");
            let checkbox = gpui::point(bounds.left() + px(12.), bounds.center().y);
            h.window.simulate_mouse_move(checkbox);
            h.window.simulate_click(checkbox, MouseButton::Left);
            h.draw();
            h.read(|this, _| {
                let state = &this.live_git;
                assert_eq!(state.active_selected().len(), selected);
                assert_eq!(
                    state
                        .active_repo_view()
                        .unwrap()
                        .ambiguous_commit(Some(state.active_selected())),
                    selected > 0,
                );
            });
        }
        let first = list.bounds_for_item(0).expect("first Git file").center();
        h.window.simulate_mouse_move(first);
        h.window.simulate_click(first, MouseButton::Left);
        h.draw();
        h.read(|this, _| assert_eq!(this.live_git.active_expanded(), Some(0)));
        for (key, expanded) in [
            ("down", Some(0)),
            ("enter", Some(1)),
            ("end", Some(1)),
            ("right", Some(99)),
            ("left", None),
            ("home", None),
            ("enter", Some(0)),
        ] {
            h.window.simulate_keystroke(key);
            h.draw();
            h.read(|this, _| assert_eq!(this.live_git.active_expanded(), expanded, "{key}"));
            if key == "end" {
                let row = list.bounds_for_item(99).unwrap();
                assert!(row.top() >= list.viewport_bounds().top());
                assert!(row.top() + px(30.) <= list.viewport_bounds().bottom());
            }
        }
    }
}
