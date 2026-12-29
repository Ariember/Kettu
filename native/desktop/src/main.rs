#![cfg_attr(test, recursion_limit = "256")]
#![cfg_attr(
    all(windows, not(debug_assertions), not(feature = "visual-tests")),
    windows_subsystem = "windows"
)]

mod access_live;
mod account_live;
mod actions;
mod admin_live;
mod artifacts_live;
mod base64;
mod board;
mod board_live;
mod bots_live;
mod browser_live;
mod catalog;
mod channels;
mod commands_live;
mod composer;
mod deck;
mod deep_links;
mod devices_live;
mod drafts_live;
mod export;
mod files_live;
mod genui;
mod git_live;
mod handoff_live;
mod host;
mod hosts_live;
mod inbox_live;
mod inline_surface;
mod keys;
mod layout;
mod linkpreview_live;
mod links;
mod market_live;
mod memory_live;
mod migration_live;
mod onboarding;
mod pages;
mod panes;
mod providers_live;
mod queue;
mod queueundo_live;
mod recovery_live;
mod reminders_live;
mod requests;
mod review_live;
mod rewind_live;
mod roles_live;
mod routines_live;
mod search;
use kettu_servo_protocol as servo_protocol;
mod servo_surface;
mod session;
mod session_controls;
mod settings;
mod settings_live;
mod sharing_live;
mod shell;
mod sideagents_live;
mod sidebar;
mod sidechat;
mod split;
mod ssh_live;
mod surfaces;
mod tasks_live;
mod terminal_live;
mod thread;
mod thread_insights;
mod turnundo_live;
mod ui;
mod usage_live;
#[cfg(feature = "visual-tests")]
mod visual_tests;
mod window_bounds;
mod workflows_live;
mod worktrees_live;

use gpui::{
    App, Bounds, Context, Entity, FocusHandle, TitlebarOptions, Window, WindowBounds,
    WindowDecorations, WindowOptions, point, prelude::*, px, size,
};
use gpui_component::{
    Root,
    input::{InputEvent, InputState},
};
use session::{Message, Session};
use std::{cell::Cell, process::ExitCode, rc::Rc};
use ui::Theme;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Chat,
    Overview,
    Artifacts,
    Routines,
    Marketplace,
    Usage,
    Settings,
    RemoteDesktop,
    Bots,
    PluginView,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pane {
    Board,
    Browser,
    Computer,
    Deck,
    Devices,
    Files,
    Git,
    Diff,
    Terminal,
    SideChat,
    Swarm,
    Requests,
    Surfaces,
    Artifacts,
    Plugin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scene {
    Workbench,
    #[cfg(feature = "visual-tests")]
    ReplyCards,
    #[cfg(feature = "visual-tests")]
    Mermaid,
    Empty,
    Welcome,
    History,
    Permissions,
    Host,
    Local,
    Live,
}

struct Options {
    opened_at_login: bool,
    safe_theme: bool,
    width: f32,
    height: f32,
    explicit_size: bool,
    dark: Option<bool>,
    zh: Option<bool>,
    scene: Scene,
    reduced: bool,
    #[cfg(feature = "visual-tests")]
    capture: Option<std::path::PathBuf>,
    #[cfg(feature = "visual-tests")]
    suite: visual_tests::Suite,
}

impl Options {
    #[cfg(test)]
    fn parse(args: impl Iterator<Item = String>) -> Result<Self, String> {
        Self::parse_with_deep_link(args).map(|(options, _)| options)
    }

    fn parse_with_deep_link(
        mut args: impl Iterator<Item = String>,
    ) -> Result<(Self, Option<String>), String> {
        let mut result = Self {
            opened_at_login: false,
            safe_theme: false,
            explicit_size: false,
            width: 1280.,
            height: 820.,
            dark: None,
            zh: None,
            scene: if cfg!(feature = "bundled-host") {
                Scene::Local
            } else {
                Scene::Workbench
            },
            reduced: false,
            #[cfg(feature = "visual-tests")]
            capture: None,
            #[cfg(feature = "visual-tests")]
            suite: visual_tests::Suite::Initial,
        };
        let mut scene_selected = false;
        let mut debug_run = false;
        let mut deep_link: Option<String> = None;
        while let Some(arg) = args.next() {
            if matches!(
                arg.as_str(),
                "--demo"
                    | "--reply-cards"
                    | "--mermaid"
                    | "--empty"
                    | "--welcome"
                    | "--history"
                    | "--permissions"
                    | "--test-host"
                    | "--local"
                    | "--live"
            ) {
                if scene_selected {
                    return Err("Choose only one starting scene.".into());
                }
                scene_selected = true;
            }
            match arg.as_str() {
                "--dark" => result.dark = Some(true),
                "--light" => result.dark = Some(false),
                "--zh" => result.zh = Some(true),
                "--en" => result.zh = Some(false),
                "--demo" => result.scene = Scene::Workbench,
                #[cfg(feature = "visual-tests")]
                "--reply-cards" => result.scene = Scene::ReplyCards,
                #[cfg(feature = "visual-tests")]
                "--mermaid" => result.scene = Scene::Mermaid,
                "--empty" => result.scene = Scene::Empty,
                "--welcome" => result.scene = Scene::Welcome,
                "--history" => result.scene = Scene::History,
                "--permissions" => result.scene = Scene::Permissions,
                "--test-host" if cfg!(feature = "bundled-host") => {
                    return Err("The test host is only available in a development build.".into());
                }
                "--test-host" => result.scene = Scene::Host,
                "--local" => result.scene = Scene::Local,
                "--live" => result.scene = Scene::Live,
                "--debug-run" if !debug_run => debug_run = true,
                "--opened-at-login" if cfg!(feature = "bundled-host") => {
                    result.opened_at_login = true;
                }
                "--reduce-motion" => result.reduced = true,
                "--" => {
                    for tail in args {
                        if deep_link.is_none() && deep_links::is_kettu_deep_link(&tail) {
                            deep_link = Some(tail.trim().to_owned());
                        }
                    }
                    break;
                }
                "--safe-theme" | "--safe-mode" => result.safe_theme = true,
                flag if flag.starts_with("--safe-theme=") || flag.starts_with("--safe-mode=") => {
                    let value = flag.split_once('=').unwrap().1.to_ascii_lowercase();
                    result.safe_theme |= !matches!(value.as_str(), "" | "0" | "off" | "false");
                }
                "--size" => {
                    let invalid = || "Expected --size WIDTHxHEIGHT (at least 640x600)".to_string();
                    let value = args.next().ok_or_else(invalid)?;
                    let (w, h) = value.split_once('x').ok_or_else(invalid)?;
                    let w = w.parse::<u16>().map_err(|_| invalid())?;
                    let h = h.parse::<u16>().map_err(|_| invalid())?;
                    if w < 640 || h < 600 {
                        return Err(invalid());
                    }
                    result.explicit_size = true;
                    result.width = w as f32;
                    result.height = h as f32;
                }
                #[cfg(feature = "visual-tests")]
                "--capture" | "--capture-suite" | "--capture-settings" | "--capture-uia"
                | "--capture-usage" | "--capture-startup" | "--capture-services"
                | "--capture-browser" | "--capture-panel" | "--capture-remote"
                | "--capture-pairing" | "--check-services" => {
                    result.capture = Some(args.next().ok_or("Missing capture directory")?.into());
                    result.suite = match arg.as_str() {
                        "--capture-uia" => visual_tests::Suite::Accessibility,
                        "--capture-startup" => visual_tests::Suite::Startup,
                        "--capture-services" => visual_tests::Suite::Services,
                        "--capture-browser" => visual_tests::Suite::Browser,
                        "--capture-panel" => visual_tests::Suite::Panel,
                        "--capture-remote" => visual_tests::Suite::Remote,
                        "--capture-pairing" => visual_tests::Suite::Pairing,
                        "--check-services" => visual_tests::Suite::CheckServices,
                        "--capture-suite" => visual_tests::Suite::Full,
                        "--capture-settings" => visual_tests::Suite::Settings,
                        "--capture-usage" => visual_tests::Suite::Usage,
                        _ => visual_tests::Suite::Initial,
                    };
                }
                link if deep_links::is_kettu_deep_link(link) => {
                    if deep_link.is_none() {
                        deep_link = Some(link.trim().to_owned());
                    }
                }
                _ => return Err("Unknown option. Use --help to see supported options.".into()),
            }
        }
        if result.opened_at_login && result.scene != Scene::Live {
            return Err("A login launch needs the local service.".into());
        }
        if debug_run && (result.opened_at_login || result.scene != Scene::Live) {
            return Err("Debug mode needs an explicit local restart.".into());
        }
        #[cfg(feature = "visual-tests")]
        if matches!(result.scene, Scene::Live | Scene::Local) && result.capture.is_some() {
            return Err("Live sessions cannot be captured by the preview test suites.".into());
        }
        #[cfg(feature = "visual-tests")]
        if result.suite == visual_tests::Suite::Accessibility && result.scene != Scene::Host {
            return Err("--capture-uia needs --test-host".into());
        }
        #[cfg(feature = "visual-tests")]
        if result.suite == visual_tests::Suite::Usage && result.scene != Scene::Workbench {
            return Err("--capture-usage needs --demo".into());
        }
        #[cfg(feature = "visual-tests")]
        if result.suite == visual_tests::Suite::Settings
            && !matches!(result.scene, Scene::Workbench | Scene::Empty)
        {
            return Err("--capture-settings needs --demo or --empty".into());
        }
        #[cfg(feature = "visual-tests")]
        if matches!(
            result.suite,
            visual_tests::Suite::Startup
                | visual_tests::Suite::Services
                | visual_tests::Suite::Browser
                | visual_tests::Suite::Panel
                | visual_tests::Suite::CheckServices
                | visual_tests::Suite::Remote
                | visual_tests::Suite::Pairing
        ) && result.scene != Scene::Empty
        {
            return Err(if result.suite == visual_tests::Suite::Remote {
                "--capture-remote needs --empty".into()
            } else {
                "Service checks need --empty".into()
            });
        }
        #[cfg(feature = "visual-tests")]
        if result.scene == Scene::ReplyCards && result.suite == visual_tests::Suite::Full {
            result.suite = visual_tests::Suite::ReplyCards;
        }
        #[cfg(feature = "visual-tests")]
        if result.scene == Scene::Mermaid && result.suite == visual_tests::Suite::Full {
            result.suite = visual_tests::Suite::Mermaid;
        }
        Ok((result, deep_link))
    }
}

struct Workbench {
    theme: Theme,
    demo: bool,
    page: Page,
    pane: Option<Pane>,
    active: usize,
    sessions: Vec<Session>,
    composer: composer::Composer,
    thread: thread::ThreadState,
    links: links::Links,
    requests: requests::Requests,
    surfaces: surfaces::Surfaces,
    tab_strip: shell::tabs::TabStrip,
    artifact_panel: panes::artifacts::ArtifactPanel,
    sidebar: sidebar::SidebarState,
    split: split::Split,
    board: board::BoardState,
    deck: deck::DeckState,
    panes: panes::Panes,
    channels: channels::Channels,
    finder: search::Search,
    pages: pages::Pages,
    catalog: catalog::Catalog,
    settings: settings::Settings,
    onboarding: Option<onboarding::Onboarding>,
    layout: layout::Layout,
    glide: shell::glide::Glide,
    panel_frames: shell::glide::PanelFrames,
    stream_paint: host::live::StreamPaint,
    stop_shortcut: keys::StopShortcut,
    header_hover: Option<(usize, &'static str)>,
    header_popup: shell::header::Popup,
    sidebar_glide: shell::glide::SidebarGlide,
    drawer_glide: shell::glide::DrawerGlide,
    bottom_dock_glide: shell::glide::SessionRevealGlide,
    floating_board_glide: shell::glide::SessionRevealGlide,
    greetings: shell::greeting::Greetings,
    history: actions::History,
    overlay: Option<actions::Overlay>,
    query: Entity<InputState>,
    focus: FocusHandle,
    toasts: shell::toasts::Stack,
    host: Option<host::Host>,
    shutdown: host::Shutdown,
    live: Option<host::live::Live>,
    live_access: access_live::State,
    live_account: account_live::State,
    live_admin: admin_live::State,
    live_artifacts: artifacts_live::State,
    live_board: board_live::State,
    live_bots: bots_live::State,
    live_commands: commands_live::State,
    live_devices: devices_live::State,
    live_drafts: drafts_live::State,
    live_files: files_live::State,
    live_git: git_live::State,
    live_handoff: handoff_live::State,
    live_hosts: hosts_live::State,
    live_inbox: inbox_live::State,
    live_linkpreview: linkpreview_live::State,
    live_market: market_live::State,
    live_export: export::State,
    live_memory: memory_live::State,
    live_providers: providers_live::State,
    live_queueundo: queueundo_live::State,
    live_recovery: recovery_live::State,
    live_reminders: reminders_live::State,
    live_migration: migration_live::State,
    session_controls: session_controls::State,
    pub(crate) session_browser: browser_live::State,
    thread_insights: thread_insights::State,
    live_remote: host::remote::State,
    live_review: review_live::State,
    live_rewind: rewind_live::State,
    live_roles: roles_live::State,
    live_routines: routines_live::State,
    live_settings: settings_live::State,
    live_sharing: sharing_live::State,
    live_sideagents: sideagents_live::State,
    live_ssh: ssh_live::State,
    live_tasks: tasks_live::State,
    live_terminal: terminal_live::State,
    live_turnundo: turnundo_live::State,
    live_usage: usage_live::State,
    live_workflows: workflows_live::State,
    live_worktrees: worktrees_live::State,
    deep_links: deep_links::State,
    window_bounds: window_bounds::Tracker,
    next_queue_token: u32,
}

impl Workbench {
    fn new(
        options: &Options,
        theme: Theme,
        shutdown: host::Shutdown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (mut sessions, active) = match options.scene {
            Scene::Empty | Scene::Welcome | Scene::Host | Scene::Local | Scene::Live => {
                (vec![Session::blank(String::new(), theme)], 0)
            }
            Scene::Workbench => (session::examples(theme), 2),
            #[cfg(feature = "visual-tests")]
            Scene::ReplyCards => (visual_tests::reply_cards::sessions(theme), 0),
            #[cfg(feature = "visual-tests")]
            Scene::Mermaid => (visual_tests::mermaid::sessions(theme), 0),
            Scene::History | Scene::Permissions => (session::examples(theme), 0),
        };
        if options.scene == Scene::History {
            sessions[0] = session::large_history(theme);
        }
        if options.scene == Scene::Permissions {
            sessions[0].append(["src/streaks.ts", "src/streaks.test.ts"].map(|file| {
                Message::Permission {
                    title: theme.tr("Allow this edit?", "允许此次编辑？").into(),
                    detail: file.into(),
                    approved: None,
                }
            }));
        }

        let pane = sessions[active].panel.current;
        let focus = cx.focus_handle();
        let query = cx.new(|cx| InputState::new(window, cx));
        cx.subscribe_in(
            &query,
            window,
            |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    if this.overlay == Some(actions::Overlay::History) {
                        this.history.reset_cursor();
                        if !input.read(cx).value().trim().is_empty() {
                            this.history.cursor = Some(0);
                        }
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } if !input.read(cx).is_composing() => {
                    this.accept_input(window, cx)
                }
                _ => {}
            },
        )
        .detach();

        let composer = composer::Composer::new(window, cx);
        let onboarding = matches!(options.scene, Scene::Welcome | Scene::Local)
            .then(onboarding::Onboarding::default);
        if onboarding.is_some() {
            focus.focus(window, cx);
        } else {
            composer.focus(window, cx);
        }
        let demo = matches!(
            options.scene,
            Scene::Workbench | Scene::History | Scene::Permissions
        );
        let mut settings = settings::Settings::default();
        if options.scene == Scene::Empty {
            settings.preview_agents.clear();
            settings.default_agent_id = None;
        }
        settings.set_system_motion(theme.reduce_motion);
        if options.safe_theme {
            settings.launch_safe_theme();
        }
        cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.stop_shortcut = Default::default();
            }
            this.observe_hosting_window_activation(window, cx);
            this.overview_presence(window.is_window_active());
            cx.notify();
        })
        .detach();
        cx.observe_window_visibility(window, |this, visibility, window, cx| {
            this.overview_presence(visibility.is_visible() && window.is_window_active());
            if !visibility.is_visible() {
                this.stream_paint = Default::default();
                this.stop_shortcut = Default::default();
            }
            this.sync_host_visibility(visibility.is_visible(), cx);
            this.toasts.set_hidden(!visibility.is_visible(), cx);
            if visibility.is_visible() {
                cx.notify();
            } else {
                inline_surface::publish(window, true);
            }
        })
        .detach();
        cx.observe_window_appearance(window, |this, window, cx| {
            if this.settings.color_mode == settings::ColorMode::System {
                this.apply_color_mode(window, cx);
            }
        })
        .detach();
        if let Some(zh) = options.zh {
            settings.language = if zh {
                settings::LanguagePref::Chinese
            } else {
                settings::LanguagePref::English
            };
        }
        if let Some(dark) = options.dark {
            settings.color_mode = if dark {
                settings::ColorMode::Dark
            } else {
                settings::ColorMode::Light
            };
        }
        let mut app = Self {
            theme,
            demo,
            page: Page::Chat,
            pane,
            active,
            sessions,
            composer,
            thread: Default::default(),
            links: Default::default(),
            requests: Default::default(),
            surfaces: Default::default(),
            tab_strip: Default::default(),
            artifact_panel: Default::default(),
            sidebar: Default::default(),
            board: Default::default(),
            split: Default::default(),
            deck: Default::default(),
            panes: panes::Panes::new(demo),
            pages: Default::default(),
            catalog: Default::default(),
            settings,
            channels: Default::default(),
            finder: Default::default(),
            onboarding,
            layout: Default::default(),
            glide: Default::default(),
            panel_frames: shell::glide::PanelFrames::new(cx),
            stream_paint: Default::default(),
            stop_shortcut: Default::default(),
            header_hover: None,
            header_popup: Default::default(),
            sidebar_glide: Default::default(),
            drawer_glide: Default::default(),
            bottom_dock_glide: Default::default(),
            floating_board_glide: Default::default(),
            greetings: Default::default(),
            history: Default::default(),
            overlay: None,
            query,
            focus,
            toasts: shell::toasts::Stack::new(cx),
            host: None,
            shutdown,
            live: matches!(options.scene, Scene::Live | Scene::Local)
                .then(host::live::Live::default),
            live_access: Default::default(),
            live_account: Default::default(),
            live_admin: Default::default(),
            live_artifacts: Default::default(),
            live_board: Default::default(),
            live_bots: Default::default(),
            live_commands: Default::default(),
            live_devices: Default::default(),
            live_drafts: Default::default(),
            live_files: Default::default(),
            live_git: Default::default(),
            live_handoff: Default::default(),
            live_hosts: Default::default(),
            live_inbox: Default::default(),
            live_linkpreview: Default::default(),
            live_market: Default::default(),
            live_export: Default::default(),
            live_memory: Default::default(),
            live_providers: Default::default(),
            live_queueundo: Default::default(),
            live_recovery: Default::default(),
            live_reminders: Default::default(),
            live_migration: Default::default(),
            session_controls: Default::default(),
            session_browser: Default::default(),
            thread_insights: Default::default(),
            live_remote: Default::default(),
            live_review: Default::default(),
            live_rewind: Default::default(),
            live_roles: Default::default(),
            live_routines: Default::default(),
            live_settings: settings_live::State::new(options),
            live_sharing: Default::default(),
            live_sideagents: Default::default(),
            live_ssh: Default::default(),
            live_tasks: Default::default(),
            live_terminal: Default::default(),
            live_turnundo: Default::default(),
            live_usage: Default::default(),
            live_workflows: Default::default(),
            live_worktrees: Default::default(),
            deep_links: Default::default(),
            window_bounds: window_bounds::Tracker::isolated(),
            next_queue_token: 0,
        };
        app.init_workspace_selection();
        if options.scene == Scene::Welcome {
            app.scan_commands(cx);
        }
        let presence_window_id = window.window_handle().window_id().as_u64();
        cx.on_release(move |this, cx| {
            this.release_hosting_window_presence(presence_window_id, cx);
        })
        .detach();
        let initial_presence_view = cx.weak_entity();
        window.on_next_frame(move |window, cx| {
            let _ = initial_presence_view.update(cx, |app, cx| {
                app.observe_hosting_window_activation(window, cx)
            });
        });
        if app.live.is_some() {
            app.register_local_hosting_presence(window, cx);
            let view = cx.weak_entity();
            window.on_window_should_close(cx, move |window, cx| {
                view.update(cx, |app, cx| {
                    let allow = app.can_close_window(window, cx);
                    app.handle_hosting_window_close(window, allow, cx);
                    allow
                })
                .unwrap_or(true)
            });
        }
        app
    }

    fn apply_theme(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.theme.install(&self.settings, cx);
        for session in &mut self.sessions {
            session.list.remeasure();
            if session.is_draft() {
                session.title = self.theme.tr("New session", "新建会话").into();
            }
        }
        cx.notify();
    }

    fn finish_onboarding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.onboarding = None;
        self.check_initial_agent(cx);
        self.composer.focus(window, cx);
        cx.notify();
    }
}

fn init_components(cx: &mut App) {
    gpui_component::init(cx);
    // Textarea submit actions run before raw key events. Empty composers
    // need the raw event (including OS repeat) for reviews and queue sends.
    let confirm = if cx.platform_info().is_mac() {
        "cmd-enter"
    } else {
        "ctrl-enter"
    };
    cx.bind_keys(
        ["enter", confirm, "escape"].map(|key| {
            gpui::KeyBinding::new(key, gpui::NoAction {}, Some("WaitingComposer > Input"))
        }),
    );
    cx.bind_keys([gpui::KeyBinding::new(
        confirm,
        gpui::NoAction {},
        Some("QueuedComposer > Input"),
    )]);
    // The window owns focus for the lifetime of the confirmation.
    // Keep Tab out of the workbench's normal focus traversal.
    cx.bind_keys(
        ["tab", "shift-tab", "enter", "space", "escape"]
            .map(|key| gpui::KeyBinding::new(key, gpui::NoAction {}, Some("LinkConfirmation"))),
    );
    // Settings handles traversal and scrolling together. Keep the root Tab
    // action out of its way while preserving multiline editors' own bindings.
    cx.bind_keys(
        ["tab", "shift-tab"]
            .map(|key| gpui::KeyBinding::new(key, gpui::NoAction {}, Some("SettingsDialog"))),
    );
}

fn main() -> ExitCode {
    #[cfg(all(windows, not(debug_assertions), not(feature = "visual-tests")))]
    {
        use windows_sys::Win32::System::Console::{
            ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
        };
        // Keep redirected output and use a launcher console when one exists.
        // Starting the app from Explorer must not create a console window.
        unsafe {
            if GetStdHandle(STD_OUTPUT_HANDLE).is_null() {
                AttachConsole(ATTACH_PARENT_PROCESS);
            }
        }
    }
    let args: Vec<_> = std::env::args().skip(1).collect();
    if matches!(args.as_slice(), [flag] if matches!(flag.as_str(), "--version" | "-V")) {
        let build = if cfg!(feature = "bundled-host") {
            "standalone"
        } else {
            "development"
        };
        println!("Kettu GPUI {} ({build})", env!("KETTU_APP_VERSION"));
        return ExitCode::SUCCESS;
    }
    if args
        .iter()
        .any(|arg| matches!(arg.as_str(), "-h" | "--help"))
    {
        println!(
            "Kettu GPUI desktop {}\n\n  --local | --live | --demo | --empty | --welcome | --history | --permissions\n  --light | --dark    --en | --zh    --size WIDTHxHEIGHT    --reduce-motion\n  --safe-theme | --safe-mode   Start with the built-in theme.\n  --version           Print the app version and build type.\n\n--local asks on first connection and resumes a configured profile. --live connects immediately to local agents in a separate GPUI profile.",
            env!("KETTU_APP_VERSION")
        );
        if cfg!(feature = "bundled-host") {
            println!("The packaged app defaults to --local and includes its own Node runtime.");
        } else {
            println!(
                "Development builds default to --demo. --test-host uses a temporary project and the fake agent. Hosts require Node and development dependencies."
            );
        }
        #[cfg(feature = "visual-tests")]
        println!(
            "  --reply-cards       Open isolated reply card examples.\n  --capture DIR       Capture the initial GPUI frame and exit.\n  --capture-suite DIR Capture the current scenario and test interactions.\n  --capture-usage DIR Test the usage dashboard with --demo.\n  --capture-settings DIR Test all settings sections with --demo or --empty.\n  --capture-uia DIR   Test accessible tool search with --test-host.\n  --capture-startup DIR Test startup with --empty and isolated data.\n  --capture-services DIR Capture service controls with --empty and isolated data.\n  --capture-panel DIR Test the side panel with --empty.\n  --capture-browser DIR Test local browser controls with --empty.\n  --capture-remote DIR Capture remote host, remote desktop and provider views with --empty.\n  --capture-pairing DIR Test phone pairing with --empty.\n  --check-services DIR Test the real local host in a temporary profile with --empty."
        );
        return ExitCode::SUCCESS;
    }
    let (mut options, initial_deep_link) = match Options::parse_with_deep_link(args.into_iter()) {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    };
    let single_instance_eligible = {
        #[cfg(feature = "visual-tests")]
        let capturing = options.capture.is_some();
        #[cfg(not(feature = "visual-tests"))]
        let capturing = false;
        matches!(options.scene, Scene::Local | Scene::Live) && !capturing
    };
    let profile_dir = window_bounds::persistence_allowed(single_instance_eligible, false, false)
        .then(window_bounds::resolve_profile_dir)
        .flatten();
    let mut _instance_guard = None;
    let mut launch_rx = None;
    let mut open_url_tx = None;
    if let Some(dir) = profile_dir.as_deref() {
        let profile = deep_links::instance::ProfileIdentity::for_live_launch(dir);
        let initial_urls: Vec<String> = initial_deep_link.iter().cloned().collect();
        if deep_links::instance::try_forward_to_existing(
            &profile,
            &initial_urls,
            options.safe_theme,
        ) == deep_links::instance::ForwardResult::Forwarded
        {
            return ExitCode::SUCCESS;
        }
        let (tx, rx) = deep_links::instance::launch_channel();
        _instance_guard = deep_links::instance::bind_instance_listener_into(&profile, tx.clone());
        open_url_tx = Some(tx);
        launch_rx = Some(rx);
    }
    let state_path = profile_dir.map(|dir| dir.join(window_bounds::WINDOW_STATE_FILE));
    if options.scene == Scene::Local
        && state_path
            .as_deref()
            .is_some_and(onboarding::local_setup_complete)
    {
        options.scene = Scene::Live;
    }
    let state_path = state_path.filter(|_| !options.explicit_size);
    let saved_bounds = state_path
        .as_deref()
        .and_then(window_bounds::load_saved_state);
    let writer = state_path.and_then(|path| match window_bounds::WindowStateWriter::start(path) {
        Ok(writer) => Some(writer),
        Err(error) => {
            eprintln!(
                "Could not initialize window position storage ({:?})",
                error.kind()
            );
            None
        }
    });
    let tracker = writer
        .as_ref()
        .map(|writer| window_bounds::Tracker::for_profile(writer, saved_bounds));
    let result = Rc::new(Cell::new(ExitCode::SUCCESS));
    let exit = result.clone();
    let shutdown = host::Shutdown::default();
    let hosts = shutdown.clone();
    // Overlap the host module load with GPUI, font and window initialization.
    let startup_host = host::StartupHost::launch(&options, &shutdown);
    let app = gpui_platform::application().with_assets(ui::Assets);
    if let Some(tx) = open_url_tx {
        app.on_open_urls(move |urls| {
            let kettu_urls: Vec<String> = urls
                .into_iter()
                .filter(|u| deep_links::is_kettu_deep_link(u))
                .collect();
            if !kettu_urls.is_empty() {
                let _ = tx.try_send(deep_links::ForwardedLaunch {
                    urls: kettu_urls,
                    safe_theme: false,
                    activate: true,
                });
            }
        });
    }
    app.run(move |cx: &mut App| {
        // Match the renderer's antialiasing on composited Windows surfaces.
        #[cfg(windows)]
        cx.set_text_rendering_mode(gpui::TextRenderingMode::Grayscale);
        if let Err(error) = ui::register_fonts(cx) {
            eprintln!("Could not load Kettu fonts: {error}");
            exit.set(ExitCode::FAILURE);
            cx.quit();
            return;
        }
        init_components(cx);
        let mut theme = Theme::system(cx);
        theme.dark = options.dark.unwrap_or(theme.dark);
        theme.zh = options.zh.unwrap_or(theme.zh);
        theme.reduce_motion |= options.reduced;
        theme.install(&settings::Settings::default(), cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let (display_id, bounds) = if single_instance_eligible && !options.explicit_size {
            let (display_id, bounds, _) =
                window_bounds::resolve_gpui_startup_bounds(saved_bounds.as_ref(), None, cx);
            (display_id, bounds)
        } else {
            (
                None,
                WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(options.width), px(options.height)),
                    cx,
                )),
            )
        };
        let window_options = WindowOptions {
            // Ordinary captures dispatch their own input. Avoid a foreground change
            // and blur during shortcut recording. Host benchmarks need live presents
            // and the browser forwards user input only from an active window.
            #[cfg(all(windows, feature = "visual-tests"))]
            focus: options.capture.is_none()
                || options.scene == Scene::Host
                || options.suite == visual_tests::Suite::Browser,
            display_id,
            window_bounds: Some(bounds),
            window_min_size: Some(size(px(640.), px(600.))),
            titlebar: Some(TitlebarOptions {
                title: Some("Kettu · GPUI".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(18.), px(27.))),
            }),
            app_owns_titlebar_drag: true,
            window_decorations: Some(WindowDecorations::Client),
            app_id: Some("sh.kettu.gpui".into()),
            ..Default::default()
        };
        #[cfg(feature = "visual-tests")]
        let test_exit = exit.clone();
        let opening = cx.open_window(window_options, move |window, cx| {
            let view = cx.new(|cx| {
                let mut view = Workbench::new(&options, theme, hosts, window, cx);
                if startup_host.is_some() || options.scene == Scene::Host {
                    view.connect_host_with(startup_host, window, cx);
                }
                if options.opened_at_login {
                    window.minimize_window();
                }
                if let Some(tracker) = tracker {
                    view.window_bounds = tracker;
                    cx.observe_window_bounds(window, |this, window, cx| {
                        this.window_bounds
                            .schedule_capture(window, cx, |this, window, cx| {
                                this.window_bounds.capture_now(window, cx)
                            });
                    })
                    .detach();
                    let weak = cx.weak_entity();
                    window.on_next_frame(move |_, cx| {
                        let _ = weak.update(cx, |this, _| this.window_bounds.finish_restore());
                    });
                }
                view
            });
            if let Some(rx) = launch_rx {
                view.update(cx, |app, cx| app.attach_forwarded_launches(rx, window, cx));
            }
            if let Some(url) = initial_deep_link.as_deref() {
                view.update(cx, |app, cx| {
                    app.handle_deep_link(url, window, cx);
                });
            }
            #[cfg(feature = "visual-tests")]
            if let Some(path) = options.capture {
                visual_tests::capture(path, &view, options.suite, window, cx, test_exit);
            }
            cx.new(|cx| Root::new(view, window, cx))
        });
        cx.spawn(async move |cx| {
            if let Err(err) = opening.await {
                eprintln!("Kettu could not open a GPUI window: {err:#}");
                exit.set(ExitCode::FAILURE);
                cx.update(|cx| cx.quit());
                return;
            }
            cx.update(|cx| cx.activate(true));
        })
        .detach();
    });
    if let Some(writer) = writer {
        writer.finish();
    }
    if let Err(reason) = shutdown.finish() {
        eprintln!("{reason}");
        return ExitCode::FAILURE;
    }
    result.get()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_theme_flags_respect_explicit_false_values_and_option_terminator() {
        let safe = |args: &str| {
            Options::parse(args.split_whitespace().map(str::to_owned))
                .unwrap()
                .safe_theme
        };
        for args in [
            "--safe-theme",
            "--live --safe-mode",
            "--local --safe-mode=yes",
            "--safe-theme=ON --safe-mode=false",
            "--safe-theme=1 --",
        ] {
            assert!(safe(args), "{args}");
        }
        for args in [
            "",
            "--safe-mode=off",
            "--safe-theme=FALSE",
            "--safe-mode=",
            "--safe-theme=0",
            "-- --safe-mode",
        ] {
            assert!(!safe(args), "{args}");
        }
    }

    #[test]
    fn startup_validates_size_and_keeps_local_data_isolated() {
        let parse = |values: &str| Options::parse(values.split_whitespace().map(str::to_owned));
        if cfg!(feature = "bundled-host") {
            assert_eq!(parse("").unwrap().scene, Scene::Local);
            assert!(parse("--test-host").is_err());
        } else {
            assert_eq!(parse("").unwrap().scene, Scene::Workbench);
            assert_eq!(parse("--test-host").unwrap().scene, Scene::Host);
        }
        assert_eq!(
            parse("--empty --zh --size 640x600").unwrap().scene,
            Scene::Empty
        );
        assert_eq!(parse("--local --en").unwrap().scene, Scene::Local);
        assert!(parse("--local --demo").is_err());
        assert!(parse("--reply-cards --live").is_err());
        assert!(parse("--test-host --reply-cards").is_err());
        assert_eq!(
            parse("--reply-cards").is_ok(),
            cfg!(feature = "visual-tests")
        );
        #[cfg(feature = "visual-tests")]
        assert_eq!(
            parse("--reply-cards --capture-suite cards").unwrap().suite,
            visual_tests::Suite::ReplyCards
        );
        assert!(parse("--welcome --local").is_err());
        assert!(parse("--local --capture frames").is_err());
        assert_eq!(parse("--live --zh").unwrap().scene, Scene::Live);
        assert!(parse("--debug-run").is_err());
        assert!(parse("--local --debug-run").is_err());
        assert!(parse("--live --debug-run --debug-run").is_err());
        assert_eq!(parse("--live --debug-run").unwrap().scene, Scene::Live);
        assert!(parse("--test-host --live").is_err());
        assert!(parse("--live --empty").is_err());
        assert!(parse("--live --capture-suite frames").is_err());
        assert!(parse("--live --capture-settings frames").is_err());
        assert!(parse("--live --capture-usage frames").is_err());
        assert!(parse("--empty --capture-usage frames").is_err());
        assert!(parse("--welcome --capture-settings frames").is_err());
        assert!(parse("--live --capture-services frames").is_err());
        assert!(parse("--live --capture-panel frames").is_err());
        assert!(parse("--demo --capture-panel frames").is_err());
        assert_eq!(
            parse("--empty --capture-panel frames").is_ok(),
            cfg!(feature = "visual-tests")
        );
        assert!(parse("--live --capture-startup frames").is_err());
        assert!(parse("--local --capture-startup frames").is_err());
        assert!(parse("--demo --capture-startup frames").is_err());
        assert_eq!(
            parse("--empty --capture-startup frames").is_ok(),
            cfg!(feature = "visual-tests")
        );
        assert!(parse("--live --capture-remote frames").is_err());
        assert!(parse("--live --capture-pairing frames").is_err());
        assert!(parse("--demo --capture-pairing frames").is_err());
        assert_eq!(
            parse("--empty --capture-pairing frames").is_ok(),
            cfg!(feature = "visual-tests")
        );
        assert!(parse("--local --capture-remote frames").is_err());
        assert!(parse("--live --check-services frames").is_err());
        assert!(parse("--test-host --check-services frames").is_err());
        assert!(parse("--demo --capture-services frames").is_err());
        assert!(parse("--demo --capture-remote frames").is_err());
        assert!(parse("--capture-remote frames").is_err());
        #[cfg(feature = "visual-tests")]
        {
            assert_eq!(
                parse("--demo --capture-settings frames").unwrap().suite,
                visual_tests::Suite::Settings
            );
            assert_eq!(
                parse("--empty --capture-services frames").unwrap().suite,
                visual_tests::Suite::Services
            );
            assert_eq!(
                parse("--empty --capture-remote frames").unwrap().suite,
                visual_tests::Suite::Remote
            );
            assert!(parse("--empty --capture-remote").is_err());
        }
        #[cfg(not(feature = "visual-tests"))]
        {
            assert!(parse("--empty --capture-services frames").is_err());
            assert!(parse("--empty --capture-remote frames").is_err());
        }
        assert!(parse("--capture-uia frames").is_err());
        #[cfg(all(feature = "visual-tests", not(feature = "bundled-host")))]
        assert_eq!(
            parse("--test-host --capture-uia frames").unwrap().suite,
            visual_tests::Suite::Accessibility
        );
        #[cfg(any(not(feature = "visual-tests"), feature = "bundled-host"))]
        assert!(parse("--test-host --capture-uia frames").is_err());
        for line in [
            "--size",
            "--size 639x600",
            "--size 1024x0",
            "--size 9999999x9999999",
            "unknown",
        ] {
            assert!(parse(line).is_err());
        }
    }

    #[test]
    fn cli_accepts_kettu_deep_links_without_breaking_scene_isolation() {
        let parse_link = |values: &str| {
            Options::parse_with_deep_link(values.split_whitespace().map(str::to_owned))
        };
        let (opts, link) = parse_link("--local kettu://session/sess-1").unwrap();
        assert_eq!(opts.scene, Scene::Local);
        assert_eq!(link.as_deref(), Some("kettu://session/sess-1"));

        let (opts_live, link_live) =
            parse_link("--live -- kettu://provider/import?preset=deepseek").unwrap();
        assert_eq!(opts_live.scene, Scene::Live);
        assert_eq!(
            link_live.as_deref(),
            Some("kettu://provider/import?preset=deepseek")
        );

        let (opts_demo, link_demo) = parse_link("--demo kettu://project/Kettu").unwrap();
        assert_eq!(opts_demo.scene, Scene::Workbench);
        assert_eq!(link_demo.as_deref(), Some("kettu://project/Kettu"));
    }
}
