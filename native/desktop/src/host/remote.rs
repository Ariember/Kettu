//! Remote host workspace windows over the main window's `remote` service.
//! Each remote window runs an isolated `Workbench` (`Scene::Empty`, no local host
//! launch) wired to its own `transport::Connection`, fenced by a monotonic
//! generation, with strict service/operation whitelists and zero local fallback.
mod folder_picker;
mod protocol;

use async_channel::{Receiver, Sender, WeakSender, bounded};
use gpui::{
    AnyWindowHandle, App, Bounds, Context, TitlebarOptions, WeakEntity, Window, WindowBounds,
    WindowDecorations, WindowOptions, point, prelude::*, px, size,
};
use gpui_component::Root;
use serde_json::{Value, json};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

use super::{CommandLine, Request, Response, Shutdown, VERSION, live, transport};
use crate::{Options, Scene, Workbench};
use protocol::{
    CloseTarget, OpenOutcome, Registry, RemoteHostMeta, RemotePush, RemoteReply, SendOutcome,
};

const REMOTE_EVENT_CAPACITY: usize = 512;

pub(super) enum RemoteGate {
    Allow,
    IgnoreSilently,
    Deny(&'static str),
}

struct RemoteChannel {
    window: Option<AnyWindowHandle>,
    view: Option<WeakEntity<Workbench>>,
    responses: Sender<transport::Event>,
    commands: WeakSender<CommandLine>,
    done: Sender<Result<(), &'static str>>,
    generation: u64,
}

impl RemoteChannel {
    fn fail_and_close(&self, reason: &'static str) {
        if let Some(commands) = self.commands.upgrade() {
            commands.close();
        }
        let _ = self.responses.try_send(Err(reason));
        self.responses.close();
        let _ = self.done.try_send(Ok(()));
        self.done.close();
    }

    fn close_silently(&self) {
        if let Some(commands) = self.commands.upgrade() {
            commands.close();
        }
        self.responses.close();
        let _ = self.done.try_send(Ok(()));
        self.done.close();
    }
}

#[derive(Default)]
struct MainState {
    registry: Registry,
    channels: HashMap<u64, RemoteChannel>,
}

struct RemoteWindowState {
    client_id: u64,
    main_view: WeakEntity<Workbench>,
    main_window: AnyWindowHandle,
    closing: bool,
    folder_picker: folder_picker::FolderPickerState,
}

enum Mode {
    Local(MainState),
    Remote(RemoteWindowState),
}

impl Default for Mode {
    fn default() -> Self {
        Self::Local(MainState::default())
    }
}

#[derive(Default)]
pub(crate) struct State {
    mode: Mode,
}

impl State {
    fn is_remote(&self) -> bool {
        matches!(self.mode, Mode::Remote(_))
    }

    fn main(&self) -> Option<&MainState> {
        match &self.mode {
            Mode::Local(main) => Some(main),
            Mode::Remote(_) => None,
        }
    }

    fn main_mut(&mut self) -> Option<&mut MainState> {
        match &mut self.mode {
            Mode::Local(main) => Some(main),
            Mode::Remote(_) => None,
        }
    }

    fn remote(&self) -> Option<&RemoteWindowState> {
        match &self.mode {
            Mode::Remote(remote) => Some(remote),
            Mode::Local(_) => None,
        }
    }

    fn remote_mut(&mut self) -> Option<&mut RemoteWindowState> {
        match &mut self.mode {
            Mode::Remote(remote) => Some(remote),
            Mode::Local(_) => None,
        }
    }

    fn folder_picker(&self) -> Option<&folder_picker::FolderPickerState> {
        self.remote().map(|remote| &remote.folder_picker)
    }

    fn folder_picker_mut(&mut self) -> Option<&mut folder_picker::FolderPickerState> {
        self.remote_mut().map(|remote| &mut remote.folder_picker)
    }
}

impl Workbench {
    pub(crate) fn is_remote_workspace(&self) -> bool {
        self.live_remote.is_remote()
    }

    pub(super) fn check_remote_request(&self, request: &Request) -> RemoteGate {
        let t = self.theme;
        match request {
            Request::Service { service, .. } => {
                if protocol::is_allowed_remote_service(service) {
                    RemoteGate::Allow
                } else if protocol::is_silent_local_service(service) {
                    RemoteGate::IgnoreSilently
                } else {
                    RemoteGate::Deny(protocol::remote_restricted_notice(service, t.zh))
                }
            }
            Request::AddProject { .. } => RemoteGate::Deny(t.tr(
                "Adding local folders is unavailable in a remote host window.",
                "远端主机窗口不支持添加本地文件夹。",
            )),
            Request::Create { text, .. }
            | Request::Prompt { text }
            | Request::Queue { text, .. }
                if text.has_files() =>
            {
                RemoteGate::Deny(t.tr(
                    "Local attachments are unavailable in a remote host window.",
                    "远端主机窗口暂不支持本地附件。",
                ))
            }
            Request::CheckAgent { .. }
            | Request::Open { .. }
            | Request::Detach { .. }
            | Request::Retry { .. }
            | Request::Create { .. }
            | Request::Context
            | Request::SideAsk { .. }
            | Request::SideStop { .. }
            | Request::SideClear { .. }
            | Request::SideUnqueue { .. }
            | Request::Requests { .. }
            | Request::Prompt { .. }
            | Request::Queue { .. }
            | Request::Unqueue { .. }
            | Request::SendNow { .. }
            | Request::Resume
            | Request::Choose { .. }
            | Request::Cancel
            | Request::Page => RemoteGate::Allow,
            Request::Watch | Request::WorkingDiff { .. } | Request::Records { .. } => {
                RemoteGate::Deny(t.tr(
                    "This feature is unavailable in a remote host window.",
                    "远端主机窗口暂不支持此功能。",
                ))
            }
        }
    }

    pub(super) fn clear_remote_settings_failure(&mut self) {
        if self.is_remote_workspace() {
            self.live_settings.failed = false;
        }
    }

    pub(crate) fn open_remote_workspace(
        &mut self,
        host_id: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        if self.is_remote_workspace() {
            self.notice(
                t.tr(
                    "Open remote workspaces from the main local window.",
                    "请从本机主窗口打开远端工作区。",
                ),
                cx,
            );
            return;
        }
        if protocol::validate_host_id(&host_id).is_err() {
            self.notice(t.tr("Invalid remote host.", "无效的远端主机。"), cx);
            return;
        }
        if !self.services_ready() {
            self.notice(
                t.tr("Connect to local services first.", "请先连接本机服务。"),
                cx,
            );
            return;
        }

        let label = protocol::sanitize_host_label(&name, &host_id);

        // Reuse and focus an existing live remote window for the same hostId.
        let existing_id = self
            .live_remote
            .main()
            .and_then(|main| main.registry.find_by_host(&host_id));
        if let Some(existing_id) = existing_id {
            let (handle, remote_view, needs_reconnect) = {
                let main = self.live_remote.main().unwrap();
                let ch = main.channels.get(&existing_id);
                let slot = main.registry.get(existing_id);
                (
                    ch.and_then(|c| c.window),
                    ch.and_then(|c| c.view.clone()),
                    slot.is_some_and(|s| !s.connected && s.open_token.is_none()),
                )
            };
            match handle {
                Some(win) => {
                    if win
                        .update(cx, |_, win, cx| {
                            win.activate_window();
                            if needs_reconnect && let Some(view) = remote_view {
                                let _ = view.update(cx, |app, cx| {
                                    app.reconnect_remote_workspace(win, cx);
                                });
                            }
                        })
                        .is_ok()
                    {
                        return;
                    }
                    self.close_remote_slot(existing_id, cx);
                }
                None => {
                    // Window creation is already in flight for this hostId.
                    return;
                }
            }
        }

        let (client_id, generation) = {
            let Some(main) = self.live_remote.main_mut() else {
                return;
            };
            main.registry.allocate_slot(host_id.clone(), label.clone())
        };

        let Some(token) = self.send_service(
            "remote",
            0,
            json!({
                "action": "open",
                "hostId": host_id,
                "generation": generation,
            }),
            cx,
        ) else {
            if let Some(main) = self.live_remote.main_mut() {
                let _ = main.registry.remove_slot(client_id);
            }
            self.notice(
                t.tr(
                    "Could not reach the remote workspace service.",
                    "无法连接远端工作区服务。",
                ),
                cx,
            );
            return;
        };

        let (commands, requests) = bounded::<CommandLine>(32);
        let (responses, events) = bounded::<transport::Event>(REMOTE_EVENT_CAPACITY);
        let (done, exited) = bounded::<Result<(), &'static str>>(1);
        let connection = transport::Connection {
            commands: commands.clone(),
            events,
            exited,
        };

        if let Some(main) = self.live_remote.main_mut() {
            main.registry.begin_open(client_id, token);
            main.channels.insert(
                client_id,
                RemoteChannel {
                    window: None,
                    view: None,
                    responses,
                    commands: commands.downgrade(),
                    done: done.clone(),
                    generation,
                },
            );
        }

        self.spawn_remote_command_pump(client_id, generation, requests, done, window, cx);

        let theme = self.theme;
        let main_weak = cx.weak_entity();
        let main_window = window.window_handle();
        let captured_view: Rc<RefCell<Option<WeakEntity<Workbench>>>> = Rc::new(RefCell::new(None));
        let view_slot = captured_view.clone();

        let title = protocol::format_window_title(&label, &host_id, theme.zh);
        let bounds = Bounds::centered(None, size(px(1280.), px(820.)), cx);
        let window_options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(640.), px(600.))),
            titlebar: Some(TitlebarOptions {
                title: Some(title.into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(18.), px(27.))),
            }),
            app_owns_titlebar_drag: true,
            window_decorations: Some(WindowDecorations::Client),
            app_id: Some("sh.kettu.gpui".into()),
            ..Default::default()
        };

        let host_id_for_window = host_id;
        let label_for_window = label;
        let opening = cx.open_window(window_options, move |remote_window, cx| {
            let options = Options {
                opened_at_login: false,
                safe_theme: false,
                width: 1280.,
                height: 820.,
                dark: Some(theme.dark),
                zh: Some(theme.zh),
                scene: Scene::Empty,
                reduced: theme.reduce_motion,
                #[cfg(feature = "visual-tests")]
                capture: None,
                #[cfg(feature = "visual-tests")]
                suite: crate::visual_tests::Suite::Initial,
            };
            let view = cx.new(|cx| {
                let mut app =
                    Workbench::new(&options, theme, Shutdown::default(), remote_window, cx);
                app.configure_remote_window(
                    client_id,
                    host_id_for_window,
                    label_for_window,
                    main_weak,
                    main_window,
                    connection,
                    remote_window,
                    cx,
                );
                app
            });
            *view_slot.borrow_mut() = Some(view.downgrade());
            cx.new(|cx| Root::new(view, remote_window, cx))
        });

        cx.spawn_in(window, async move |weak_main, cx| {
            let opened = opening.await.ok().map(Into::into);
            let remote_view = captured_view.borrow_mut().take();
            let _ = cx.update(|_, cx| {
                let _ = weak_main.update(cx, |main, cx| {
                    main.finish_remote_window_open(client_id, opened, remote_view, cx);
                });
            });
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    fn configure_remote_window(
        &mut self,
        client_id: u64,
        host_id: String,
        label: String,
        main_view: WeakEntity<Workbench>,
        main_window: AnyWindowHandle,
        connection: transport::Connection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut live = live::Live::default();
        live.discovering = true;
        self.live = Some(live);
        if let Some(first) = self.sessions.get_mut(self.active) {
            first.agent = live::mark("");
        }
        self.sidebar.host_name =
            protocol::format_sidebar_host_name(&label, &host_id, self.theme.zh);
        self.live_remote = State {
            mode: Mode::Remote(RemoteWindowState {
                client_id,
                main_view,
                main_window,
                closing: false,
                folder_picker: Default::default(),
            }),
        };
        self.live_review.set_remote_workspace(true);

        let remote_weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            remote_weak
                .update(cx, |this, cx| this.can_close_window(window, cx))
                .unwrap_or(true)
        });
        cx.on_release(|this, cx| {
            this.release_remote_window(cx);
        })
        .detach();

        self.bind_remote_host(connection, window, cx);
    }

    fn take_remote_close_target(
        &mut self,
    ) -> Option<(u64, WeakEntity<Workbench>, AnyWindowHandle)> {
        let remote = self.live_remote.remote_mut()?;
        if remote.closing {
            return None;
        }
        remote.closing = true;
        remote.folder_picker.close();
        let target = (
            remote.client_id,
            remote.main_view.clone(),
            remote.main_window,
        );
        if let Some(host) = &mut self.host {
            host.ready = false;
            host.connection.close();
        }
        Some(target)
    }

    pub(crate) fn begin_remote_window_close(&mut self, cx: &mut Context<Self>) {
        let Some((client_id, main_view, main_window)) = self.take_remote_close_target() else {
            return;
        };
        cx.spawn(async move |_, cx| {
            cx.update(|cx| {
                let _ = main_window.update(cx, |_, _, cx| {
                    let _ = main_view.update(cx, |main, cx| {
                        main.close_remote_slot(client_id, cx);
                    });
                });
            });
        })
        .detach();
    }

    fn release_remote_window(&mut self, cx: &mut App) {
        let Some((client_id, main_view, main_window)) = self.take_remote_close_target() else {
            return;
        };
        cx.spawn(async move |cx| {
            cx.update(|cx| {
                let _ = main_window.update(cx, |_, _, cx| {
                    let _ = main_view.update(cx, |main, cx| {
                        main.close_remote_slot(client_id, cx);
                    });
                });
            });
        })
        .detach();
    }

    pub(super) fn reconnect_remote_workspace(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (client_id, main_view, main_window) = {
            let Some(remote) = self.live_remote.remote_mut() else {
                return;
            };
            if remote.closing {
                return;
            }
            remote.folder_picker.close();
            (
                remote.client_id,
                remote.main_view.clone(),
                remote.main_window,
            )
        };

        if let Some(live) = &mut self.live {
            live.error = None;
            live.agents = None;
            live.discovering = true;
            live.default_agent = None;
            if self.sessions[self.active].is_draft() {
                self.sessions[self.active].agent = live::mark("");
            }
        }

        let (commands, requests) = bounded::<CommandLine>(32);
        let (responses, events) = bounded::<transport::Event>(REMOTE_EVENT_CAPACITY);
        let (done, exited) = bounded::<Result<(), &'static str>>(1);
        let commands_weak = commands.downgrade();
        let responses_for_fail = responses.clone();
        let done_for_fail = done.clone();
        let connection = transport::Connection {
            commands,
            events,
            exited,
        };
        self.bind_remote_host(connection, window, cx);

        cx.spawn(async move |weak_remote, cx| {
            let reconnected = cx.update(|cx| {
                main_window
                    .update(cx, |_, main_win, cx| {
                        main_view
                            .update(cx, |main, cx| {
                                main.reconnect_remote_slot(
                                    client_id,
                                    requests,
                                    responses,
                                    commands_weak,
                                    done,
                                    main_win,
                                    cx,
                                )
                            })
                            .ok()
                            .flatten()
                    })
                    .ok()
                    .flatten()
            });

            if reconnected.is_none() {
                let _ = weak_remote.update(cx, |this, cx| {
                    let _ = responses_for_fail.try_send(Err("Agent host disconnected"));
                    responses_for_fail.close();
                    let _ = done_for_fail.try_send(Ok(()));
                    done_for_fail.close();
                    this.notice(
                        this.theme.tr(
                            "Main window services are unavailable. Reconnect local services first.",
                            "主窗口服务不可用，请先重新连接本机服务。",
                        ),
                        cx,
                    );
                });
            }
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    fn reconnect_remote_slot(
        &mut self,
        client_id: u64,
        requests: Receiver<CommandLine>,
        responses: Sender<transport::Event>,
        commands: WeakSender<CommandLine>,
        done: Sender<Result<(), &'static str>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        if self.is_remote_workspace() || !self.services_ready() {
            return None;
        }
        let (host_id, next_gen, old_target) = {
            let main = self.live_remote.main_mut()?;
            main.registry.prepare_reconnect(client_id)?
        };
        if let Some(old_target) = old_target {
            self.send_remote_close(old_target, cx);
        }
        let token = self.send_service(
            "remote",
            0,
            json!({
                "action": "open",
                "hostId": host_id,
                "generation": next_gen,
            }),
            cx,
        )?;
        let (existing_window, existing_view) = {
            let main = self.live_remote.main_mut()?;
            let prev = main.channels.remove(&client_id);
            let meta = prev.as_ref().map(|ch| (ch.window, ch.view.clone()));
            if let Some(old_channel) = prev {
                old_channel.close_silently();
            }
            main.registry.begin_open(client_id, token);
            meta.unwrap_or((None, None))
        };
        if let Some(main) = self.live_remote.main_mut() {
            main.channels.insert(
                client_id,
                RemoteChannel {
                    window: existing_window,
                    view: existing_view,
                    responses,
                    commands,
                    done: done.clone(),
                    generation: next_gen,
                },
            );
        }
        self.spawn_remote_command_pump(client_id, next_gen, requests, done, window, cx);
        Some(next_gen)
    }

    fn finish_remote_window_open(
        &mut self,
        client_id: u64,
        opened: Option<AnyWindowHandle>,
        remote_view: Option<WeakEntity<Workbench>>,
        cx: &mut Context<Self>,
    ) {
        match opened {
            Some(any_handle) => {
                let sync_label = {
                    let Some(main) = self.live_remote.main_mut() else {
                        let _ = any_handle.update(cx, |_, win, _| win.remove_window());
                        return;
                    };
                    if let Some(channel) = main.channels.get_mut(&client_id) {
                        channel.window = Some(any_handle);
                        channel.view = remote_view;
                        let _ = any_handle.update(cx, |_, win, _| win.activate_window());
                        main.registry
                            .get(client_id)
                            .map(|slot| (slot.host_id.clone(), slot.name.clone()))
                    } else {
                        let _ = any_handle.update(cx, |_, win, _| win.remove_window());
                        None
                    }
                };
                if let Some((host_id, label)) = sync_label {
                    self.update_remote_window_host_label(client_id, &host_id, &label, cx);
                }
            }
            None => {
                self.close_remote_slot(client_id, cx);
                self.notice(
                    self.theme.tr(
                        "Could not open the remote host window.",
                        "无法打开远端主机窗口。",
                    ),
                    cx,
                );
            }
        }
    }

    fn spawn_remote_command_pump(
        &self,
        client_id: u64,
        generation: u64,
        requests: Receiver<CommandLine>,
        done: Sender<Result<(), &'static str>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |weak_main, cx| {
            while let Ok(command) = requests.recv().await {
                if requests.is_closed() {
                    break;
                }
                let Ok(value) = serde_json::to_value(&command) else {
                    break;
                };
                let forwarded = cx
                    .update(|_, cx| {
                        weak_main
                            .update(cx, |main, cx| {
                                main.forward_remote_command(client_id, generation, value, cx)
                            })
                            .unwrap_or(false)
                    })
                    .unwrap_or(false);
                if !forwarded {
                    break;
                }
            }
            let _ = done.try_send(Ok(()));
            done.close();
            let _ = cx.update(|_, cx| {
                let _ = weak_main.update(cx, |main, cx| {
                    main.handle_remote_pump_ended(client_id, generation, cx);
                });
            });
        })
        .detach();
    }

    fn forward_remote_command(
        &mut self,
        client_id: u64,
        generation: u64,
        request: Value,
        cx: &mut Context<Self>,
    ) -> bool {
        let workspace_id = {
            let Some(main) = self.live_remote.main() else {
                return false;
            };
            let Some(slot) = main.registry.get(client_id) else {
                return false;
            };
            if !slot.connected || slot.generation != generation {
                return false;
            }
            let Some(ws_id) = slot.workspace_id.as_deref() else {
                return false;
            };
            ws_id.to_owned()
        };
        let Some(token) = self.send_service(
            "remote",
            0,
            json!({
                "action": "send",
                "workspaceId": workspace_id,
                "generation": generation,
                "request": request,
            }),
            cx,
        ) else {
            return false;
        };
        if let Some(main) = self.live_remote.main_mut() {
            let _ = main.registry.track_send(client_id, generation, token);
        }
        true
    }

    fn handle_remote_pump_ended(
        &mut self,
        client_id: u64,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        let handle = {
            let Some(main) = self.live_remote.main() else {
                return;
            };
            if !main
                .registry
                .get(client_id)
                .is_some_and(|slot| slot.generation == generation)
            {
                return;
            }
            main.channels.get(&client_id).and_then(|ch| ch.window)
        };
        let window_alive = handle.is_some_and(|win| win.update(cx, |_, _, _| ()).is_ok());
        let close_target = {
            let Some(main) = self.live_remote.main_mut() else {
                return;
            };
            if !main
                .registry
                .get(client_id)
                .is_some_and(|slot| slot.generation == generation)
            {
                return;
            }
            if window_alive {
                main.registry.mark_disconnected(client_id, generation)
            } else {
                if let Some(ch) = main.channels.remove(&client_id) {
                    ch.close_silently();
                }
                main.registry.remove_slot(client_id)
            }
        };
        if let Some(target) = close_target {
            self.send_remote_close(target, cx);
        }
    }

    fn close_remote_slot(&mut self, client_id: u64, cx: &mut Context<Self>) {
        let close_target = {
            let Some(main) = self.live_remote.main_mut() else {
                return;
            };
            if let Some(channel) = main.channels.remove(&client_id) {
                channel.close_silently();
            }
            main.registry.remove_slot(client_id)
        };
        if let Some(target) = close_target {
            self.send_remote_close(target, cx);
        }
    }

    fn send_remote_close(&mut self, target: CloseTarget, cx: &mut Context<Self>) {
        let _ = self.send_service(
            "remote",
            0,
            json!({
                "action": "close",
                "workspaceId": target.workspace_id,
                "generation": target.generation,
            }),
            cx,
        );
    }

    fn update_remote_window_host_label(
        &mut self,
        client_id: u64,
        host_id: &str,
        label: &str,
        cx: &mut Context<Self>,
    ) {
        let Some((window_handle, remote_view)) = self
            .live_remote
            .main()
            .and_then(|main| main.channels.get(&client_id))
            .map(|ch| (ch.window, ch.view.clone()))
        else {
            return;
        };
        let Some(window_handle) = window_handle else {
            return;
        };
        let zh = self.theme.zh;
        let window_title = protocol::format_window_title(label, host_id, zh);
        let sidebar_label = protocol::format_sidebar_host_name(label, host_id, zh);
        let _ = window_handle.update(cx, |_, remote_win, cx| {
            remote_win.set_window_title(&window_title);
            if let Some(view) = remote_view {
                let _ = view.update(cx, |app, cx| {
                    app.sidebar.host_name = sidebar_label;
                    cx.notify();
                });
            }
        });
    }

    fn notify_remote_window(
        &mut self,
        client_id: u64,
        message: &'static str,
        cx: &mut Context<Self>,
    ) {
        let Some((window_handle, remote_view)) = self
            .live_remote
            .main()
            .and_then(|main| main.channels.get(&client_id))
            .map(|ch| (ch.window, ch.view.clone()))
        else {
            return;
        };
        let (Some(window_handle), Some(remote_view)) = (window_handle, remote_view) else {
            return;
        };
        let _ = window_handle.update(cx, |_, _, cx| {
            let _ = remote_view.update(cx, |app, cx| {
                app.notice(message, cx);
            });
        });
    }

    pub(crate) fn receive_remote(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_remote_workspace() || id != 0 {
            return;
        }
        if token == 0 {
            let Ok(value) = result else { return };
            let Ok(push) = serde_json::from_value::<RemotePush>(value) else {
                return;
            };
            self.handle_remote_push(push, cx);
            return;
        }

        let parsed: Result<RemoteReply, String> = result.and_then(|val| {
            serde_json::from_value::<RemoteReply>(val).map_err(|_| "unsupported_version".to_owned())
        });

        let open_outcome = self
            .live_remote
            .main_mut()
            .map(|main| main.registry.confirm_open(token, parsed.clone()));

        match open_outcome {
            Some(OpenOutcome::OrphanOpen(target)) => {
                self.send_remote_close(target, cx);
                return;
            }
            Some(OpenOutcome::Opened {
                client_id,
                host: Some(RemoteHostMeta { id, name, .. }),
                ..
            }) => {
                let label = protocol::sanitize_host_label(&name, &id);
                self.update_remote_window_host_label(client_id, &id, &label, cx);
                return;
            }
            Some(OpenOutcome::Opened { .. }) => return,
            Some(OpenOutcome::Failed {
                client_id,
                generation,
                code,
            }) => {
                let reason = protocol::remote_reason_static(&code);
                let msg = protocol::remote_open_failure_notice(&code, self.theme.zh);
                if let Some(channel) = self
                    .live_remote
                    .main()
                    .and_then(|main| main.channels.get(&client_id))
                    .filter(|ch| ch.generation == generation)
                {
                    channel.fail_and_close(reason);
                }
                self.notify_remote_window(client_id, msg, cx);
                self.notice(msg, cx);
                return;
            }
            Some(OpenOutcome::Ignored) | None => {}
        }

        let send_outcome = self
            .live_remote
            .main_mut()
            .map(|main| main.registry.confirm_send(token, parsed));
        if let Some(SendOutcome::Failed {
            client_id,
            generation,
            code,
        }) = send_outcome
        {
            if matches!(code.as_str(), "session_closed" | "not_found") {
                let target = self
                    .live_remote
                    .main_mut()
                    .and_then(|main| main.registry.mark_disconnected(client_id, generation));
                if let Some(channel) = self
                    .live_remote
                    .main()
                    .and_then(|main| main.channels.get(&client_id))
                    .filter(|ch| ch.generation == generation)
                {
                    channel.fail_and_close("Agent host disconnected");
                }
                if let Some(target) = target {
                    self.send_remote_close(target, cx);
                }
            } else {
                let msg = if code == "operation_restricted" {
                    self.theme.tr(
                        "This action is unavailable in a remote host window.",
                        "远端主机窗口暂不支持此操作。",
                    )
                } else {
                    self.theme
                        .tr("Remote host request failed.", "远端主机请求失败。")
                };
                self.notify_remote_window(client_id, msg, cx);
            }
        }
    }

    fn handle_remote_push(&mut self, push: RemotePush, cx: &mut Context<Self>) {
        match push {
            RemotePush::Frame {
                workspace_id,
                generation,
                frame,
            } => {
                let Some(client_id) = self
                    .live_remote
                    .main()
                    .and_then(|main| main.registry.route_frame(&workspace_id, generation))
                else {
                    return;
                };
                let parsed = match serde_json::from_value::<Response>(frame) {
                    Ok(resp) if resp.v == VERSION => Ok(resp),
                    Ok(_) => Err("Incompatible agent host version"),
                    Err(_) => Err("Invalid agent host frame"),
                };
                let mut failed = false;
                if let Some(channel) = self
                    .live_remote
                    .main()
                    .and_then(|main| main.channels.get(&client_id))
                    .filter(|ch| ch.generation == generation)
                {
                    match parsed {
                        Err(reason) => {
                            channel.fail_and_close(reason);
                            failed = true;
                        }
                        Ok(resp) => {
                            if channel.responses.try_send(Ok(resp)).is_err() {
                                channel.fail_and_close("Agent host disconnected");
                                failed = true;
                            }
                        }
                    }
                }
                if failed {
                    let target = self
                        .live_remote
                        .main_mut()
                        .and_then(|main| main.registry.mark_disconnected(client_id, generation));
                    if let Some(target) = target {
                        self.send_remote_close(target, cx);
                    }
                }
            }
            RemotePush::Closed {
                workspace_id,
                generation,
                reason,
            }
            | RemotePush::Resync {
                workspace_id,
                generation,
                reason,
            } => {
                let Some(client_id) = self
                    .live_remote
                    .main_mut()
                    .and_then(|main| main.registry.apply_terminal_push(&workspace_id, generation))
                else {
                    return;
                };
                let static_reason = protocol::remote_reason_static(&reason);
                if let Some(channel) = self
                    .live_remote
                    .main()
                    .and_then(|main| main.channels.get(&client_id))
                    .filter(|ch| ch.generation == generation)
                {
                    channel.fail_and_close(static_reason);
                }
            }
            RemotePush::Host {
                workspace_id,
                generation,
                host,
            } => {
                let updated = self.live_remote.main_mut().and_then(|main| {
                    main.registry
                        .apply_host_update(&workspace_id, generation, &host)
                });
                if let Some((client_id, host_id, label)) = updated {
                    self.update_remote_window_host_label(client_id, &host_id, &label, cx);
                }
            }
        }
    }

    pub(crate) fn disconnect_remote(&mut self) {
        let Some(main) = self.live_remote.main_mut() else {
            return;
        };
        let ids = main.registry.disconnect_all();
        for client_id in ids {
            if let Some(channel) = main.channels.get(&client_id) {
                channel.fail_and_close("Agent host disconnected");
            }
        }
    }
}
