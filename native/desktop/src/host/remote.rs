//! Remote host workspace windows over the main window's `remote` service.
//! Each remote window runs an isolated `Workbench` (`Scene::Empty`, no local host
//! launch) wired to its own `transport::Connection`, fenced by a monotonic
//! generation, with strict service/operation whitelists and zero local fallback.
mod folder_picker;
mod load_view;
mod protocol;

use async_channel::{Receiver, Sender, WeakSender, bounded};
use gpui::{
    AnyWindowHandle, App, Context, Task, TitlebarOptions, WeakEntity, Window, WindowDecorations,
    WindowOptions, point, prelude::*, px, size,
};
use gpui_component::Root;
use serde_json::{Value, json};
use std::{cell::RefCell, collections::HashMap, rc::Rc, time::Duration};

use super::{CommandLine, Request, Response, Shutdown, VERSION, live, transport};
use crate::{Options, Scene, Workbench};
use protocol::{
    CloseTarget, LoadWatchOutcome, OpenOutcome, Registry, RemoteHostMeta, RemotePush, RemoteReply,
    SendOutcome,
};

const REMOTE_EVENT_CAPACITY: usize = 512;
const HOST_LOAD_SPARK_MS: i64 = 10 * 60 * 1_000;
const MAX_HOST_LOAD_SAMPLES: usize = 300;
/// Renew before the host's 30 s `LOAD_LEASE_MS` expires (matches upstream `RENEW_MS`).
const HOST_LOAD_RENEW_MS: u64 = 20_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RemoteConnectionStatus {
    Connecting,
    Online,
    Disconnected,
}

pub(super) enum RemoteGate {
    Allow,
    IgnoreSilently,
    Deny(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RemotePluginSearchTarget {
    pub(crate) plugin_id: String,
    pub(crate) entry_id: String,
    pub(crate) row_id: String,
    pub(crate) open_home: bool,
    pub(crate) view: Option<String>,
    pub(crate) params: std::collections::BTreeMap<String, String>,
    pub(crate) url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RemoteTarget {
    Workspace {
        kind: String,
        id: String,
    },
    WorkspaceArchivedSession {
        session_id: String,
    },
    PluginSearchResult(RemotePluginSearchTarget),
    DeepLinkProject {
        path: Option<String>,
        id: Option<String>,
    },
    DeepLinkSession {
        session_id: String,
    },
}

struct RemoteChannel {
    window: Option<AnyWindowHandle>,
    view: Option<WeakEntity<Workbench>>,
    pending_target: Option<RemoteTarget>,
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

#[derive(Default)]
struct HostLoadTracker {
    watching: bool,
    unsupported: bool,
    error: Option<String>,
    last_disconnect_reason: Option<String>,
    load: Option<protocol::HostLoad>,
    recent: Vec<(i64, f32)>,
}

impl HostLoadTracker {
    fn record_load(&mut self, load: protocol::HostLoad) {
        let at = load.at;
        let cpu = load.cpu.percent;
        let keep = self.recent.last().is_none_or(|(last_at, _)| at > *last_at);
        if keep {
            self.recent.push((at, cpu));
            let cutoff = at.saturating_sub(HOST_LOAD_SPARK_MS);
            self.recent.retain(|(ts, _)| *ts > cutoff);
            if self.recent.len() > MAX_HOST_LOAD_SAMPLES {
                let drop_n = self.recent.len() - MAX_HOST_LOAD_SAMPLES;
                self.recent.drain(..drop_n);
            }
        }
        self.unsupported = false;
        self.error = None;
        self.load = Some(load);
    }

    fn clear_load(&mut self) {
        self.load = None;
        self.recent.clear();
        self.error = None;
    }

    fn mark_disconnected(&mut self, reason: Option<String>) {
        self.clear_load();
        self.unsupported = false;
        self.last_disconnect_reason = reason;
    }
}

struct RemoteWindowState {
    target: Option<RemoteTarget>,
    client_id: u64,
    main_view: WeakEntity<Workbench>,
    main_window: AnyWindowHandle,
    closing: bool,
    folder_picker: folder_picker::FolderPickerState,
    load_renew_task: Option<Task<()>>,
    telemetry: HostLoadTracker,
}

impl RemoteWindowState {
    fn record_host_load(&mut self, load: protocol::HostLoad) {
        self.telemetry.record_load(load);
    }

    fn clear_host_load(&mut self) {
        self.telemetry.clear_load();
    }

    fn handle_disconnected(&mut self, reason: Option<String>) {
        self.load_renew_task = None;
        self.telemetry.mark_disconnected(reason);
    }
}

enum Mode {
    Local(MainState),
    Remote(Box<RemoteWindowState>),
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
            Mode::Remote(remote) => Some(remote.as_ref()),
            Mode::Local(_) => None,
        }
    }

    fn remote_mut(&mut self) -> Option<&mut RemoteWindowState> {
        match &mut self.mode {
            Mode::Remote(remote) => Some(remote.as_mut()),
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

#[derive(Clone, Debug, PartialEq, Eq)]
enum WorkspaceTargetEntry {
    Sessions {
        navigate_chat: bool,
        id: Option<String>,
    },
    Tasks {
        id: Option<String>,
    },
    Routines {
        navigate: bool,
        id: Option<String>,
    },
    Artifacts {
        navigate: bool,
        id: Option<String>,
    },
    Bots {
        navigate: bool,
        id: Option<String>,
    },
    Plugins {
        navigate: bool,
        id: Option<String>,
    },
    Workflows {
        open_subpage: bool,
        id: Option<String>,
    },
    Projects {
        navigate_chat: bool,
        id: Option<String>,
    },
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DeferredTargetOutcome {
    Open,
    Wait,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PluginSearchTargetPlan {
    OpenHome(String),
    OpenView {
        plugin_id: String,
        view_id: String,
        params: std::collections::BTreeMap<String, String>,
    },
    OpenUrl(String),
    InvokeSlot,
    WaitForSlots,
    Unavailable,
}

fn plan_plugin_search_target(
    target: &RemotePluginSearchTarget,
    slot_found: bool,
    slots_loaded: bool,
    slots_failed: bool,
) -> PluginSearchTargetPlan {
    let plugin_id = target.plugin_id.trim();
    if target.open_home {
        return if plugin_id.is_empty() {
            PluginSearchTargetPlan::Unavailable
        } else {
            PluginSearchTargetPlan::OpenHome(plugin_id.to_owned())
        };
    }
    if let Some(view_id) = target
        .view
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        return if plugin_id.is_empty() {
            PluginSearchTargetPlan::Unavailable
        } else {
            PluginSearchTargetPlan::OpenView {
                plugin_id: plugin_id.to_owned(),
                view_id: view_id.to_owned(),
                params: target.params.clone(),
            }
        };
    }
    if let Some(url) = target
        .url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
    {
        return PluginSearchTargetPlan::OpenUrl(url.to_owned());
    }
    if plugin_id.is_empty() || target.entry_id.trim().is_empty() || target.row_id.trim().is_empty()
    {
        return PluginSearchTargetPlan::Unavailable;
    }
    match resolve_deferred_target(slot_found, !slots_loaded && !slots_failed) {
        DeferredTargetOutcome::Open => PluginSearchTargetPlan::InvokeSlot,
        DeferredTargetOutcome::Wait => PluginSearchTargetPlan::WaitForSlots,
        DeferredTargetOutcome::Unavailable => PluginSearchTargetPlan::Unavailable,
    }
}

fn plan_workspace_target_entry(
    kind: &str,
    id: &str,
    current_page: crate::Page,
    workflows_visible: bool,
) -> WorkspaceTargetEntry {
    use crate::Page;
    let trimmed = id.trim();
    let target_id = (!trimmed.is_empty()).then(|| trimmed.to_owned());
    match kind {
        "sessions" => WorkspaceTargetEntry::Sessions {
            navigate_chat: current_page != Page::Chat,
            id: target_id,
        },
        "tasks" => WorkspaceTargetEntry::Tasks { id: target_id },
        "routines" => WorkspaceTargetEntry::Routines {
            navigate: current_page != Page::Routines,
            id: target_id,
        },
        "artifacts" => WorkspaceTargetEntry::Artifacts {
            navigate: current_page != Page::Artifacts,
            id: target_id,
        },
        "bots" => WorkspaceTargetEntry::Bots {
            navigate: current_page != Page::Bots,
            id: target_id,
        },
        "plugins" => WorkspaceTargetEntry::Plugins {
            navigate: current_page != Page::Marketplace || workflows_visible,
            id: target_id,
        },
        "workflows" => WorkspaceTargetEntry::Workflows {
            open_subpage: current_page != Page::Marketplace || !workflows_visible,
            id: target_id,
        },
        "projects" => WorkspaceTargetEntry::Projects {
            navigate_chat: current_page != Page::Chat,
            id: target_id,
        },
        _ => WorkspaceTargetEntry::Unknown,
    }
}

fn resolve_deferred_target(exists: bool, should_wait: bool) -> DeferredTargetOutcome {
    if exists {
        DeferredTargetOutcome::Open
    } else if should_wait {
        DeferredTargetOutcome::Wait
    } else {
        DeferredTargetOutcome::Unavailable
    }
}

fn resolve_remote_project_path(projects: &[live::Project], requested: &str) -> Option<String> {
    let trimmed = requested.trim();
    if trimmed.is_empty() {
        return None;
    }
    projects
        .iter()
        .find(|p| {
            !p.missing
                && (live::projects::same_project_path(&p.path, trimmed)
                    || p.added_folders().into_iter().any(|folder| {
                        !p.is_folder_missing(folder)
                            && live::projects::same_project_path(folder, trimmed)
                    }))
        })
        .map(|p| p.path.clone())
}

impl Workbench {
    pub(crate) fn is_remote_workspace(&self) -> bool {
        self.live_remote.is_remote()
    }

    pub(crate) fn remote_connection_status(&self) -> RemoteConnectionStatus {
        let host_ready = self
            .host
            .as_ref()
            .is_some_and(|h| h.ready && !h.disconnected());
        let host_disconnected = self.host.as_ref().is_none_or(|h| h.disconnected());
        let live_error = self.live.as_ref().is_some_and(|l| l.error.is_some());
        let discovering = self.live.as_ref().is_some_and(|l| l.discovering);
        if host_ready && !live_error {
            RemoteConnectionStatus::Online
        } else if !host_disconnected && !live_error && discovering {
            RemoteConnectionStatus::Connecting
        } else {
            RemoteConnectionStatus::Disconnected
        }
    }

    pub(crate) fn remote_disconnect_reason(&self) -> Option<&str> {
        self.live_remote
            .remote()
            .and_then(|remote| remote.telemetry.last_disconnect_reason.as_deref())
    }

    pub(crate) fn remote_host_load(&self) -> Option<&protocol::HostLoad> {
        self.live_remote
            .remote()
            .and_then(|remote| remote.telemetry.load.as_ref())
    }

    pub(crate) fn remote_host_load_history(&self) -> &[(i64, f32)] {
        self.live_remote
            .remote()
            .map_or(&[], |remote| remote.telemetry.recent.as_slice())
    }

    pub(crate) fn remote_host_load_unsupported(&self) -> bool {
        self.live_remote
            .remote()
            .is_some_and(|remote| remote.telemetry.unsupported)
    }

    pub(crate) fn remote_host_load_error(&self) -> Option<&str> {
        self.live_remote
            .remote()
            .and_then(|remote| remote.telemetry.error.as_deref())
    }

    pub(crate) fn watch_remote_host_load(&mut self, cx: &mut Context<Self>) {
        {
            let Some(remote) = self.live_remote.remote_mut() else {
                return;
            };
            if remote.closing {
                return;
            }
            remote.telemetry.watching = true;
            remote.telemetry.error = None;
        }
        self.start_remote_load_renewal(cx);
        if self.remote_connection_status() == RemoteConnectionStatus::Online {
            self.send_remote_load_action("loadWatch", cx);
        }
        cx.notify();
    }

    pub(crate) fn unwatch_remote_host_load(&mut self, cx: &mut Context<Self>) {
        let was_watching = {
            let Some(remote) = self.live_remote.remote_mut() else {
                return;
            };
            let prev = remote.telemetry.watching;
            remote.telemetry.watching = false;
            remote.load_renew_task = None;
            remote.clear_host_load();
            prev
        };
        if was_watching {
            self.send_remote_load_action("loadUnwatch", cx);
        }
        cx.notify();
    }

    fn start_remote_load_renewal(&mut self, cx: &mut Context<Self>) {
        let task = cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(HOST_LOAD_RENEW_MS))
                    .await;
                let keep_going = weak
                    .update(cx, |this, cx| {
                        let Some(remote) = this.live_remote.remote() else {
                            return false;
                        };
                        if remote.closing
                            || !remote.telemetry.watching
                            || remote.telemetry.unsupported
                        {
                            return false;
                        }
                        if !this.sidebar.is_host_popup_open() {
                            this.unwatch_remote_host_load(cx);
                            return false;
                        }
                        if this.remote_connection_status() == RemoteConnectionStatus::Online {
                            this.send_remote_load_action("loadWatch", cx);
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        });
        if let Some(remote) = self.live_remote.remote_mut() {
            remote.load_renew_task = Some(task);
        }
    }

    fn send_remote_load_action(&self, action: &'static str, cx: &mut Context<Self>) {
        let Some(remote) = self.live_remote.remote() else {
            return;
        };
        if remote.closing {
            return;
        }
        let client_id = remote.client_id;
        let main_view = remote.main_view.clone();
        let main_window = remote.main_window;
        cx.spawn(async move |_, cx| {
            cx.update(|cx| {
                let _ = main_window.update(cx, |_, _, cx| {
                    let _ = main_view.update(cx, |main, cx| {
                        main.dispatch_remote_load_action(client_id, action, cx);
                    });
                });
            });
        })
        .detach();
    }

    fn dispatch_remote_load_action(
        &mut self,
        client_id: u64,
        action: &'static str,
        cx: &mut Context<Self>,
    ) {
        let Some((workspace_id, generation)) = self
            .live_remote
            .main()
            .and_then(|main| main.registry.get(client_id))
            .filter(|slot| slot.connected)
            .and_then(|slot| {
                slot.workspace_id
                    .as_ref()
                    .map(|ws| (ws.clone(), slot.generation))
            })
        else {
            return;
        };
        let Some(token) = self.send_service(
            "remote",
            0,
            json!({
                "action": action,
                "workspaceId": workspace_id,
                "generation": generation,
            }),
            cx,
        ) else {
            return;
        };
        if action == "loadWatch"
            && let Some(main) = self.live_remote.main_mut()
        {
            main.registry.track_load_watch(client_id, generation, token);
        }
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
            Request::Visibility { .. }
            | Request::AddProject { .. }
            | Request::CheckAgent { .. }
            | Request::Open { .. }
            | Request::Detach { .. }
            | Request::Retry { .. }
            | Request::Create { .. }
            | Request::Context
            | Request::ThreadMedia { .. }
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

    pub(crate) fn send_takeover_to_main(
        &mut self,
        request: crate::bots_live::BotTakeoverRequest,
        cx: &mut Context<Self>,
    ) {
        let Some(remote) = self.live_remote.remote() else {
            return;
        };
        let view = remote.main_view.clone();
        let window = remote.main_window;
        cx.spawn(async move |source, cx| {
            let started = cx.update(|cx| {
                window
                    .update(cx, |_, _, cx| {
                        view.update(cx, |main, cx| {
                            main.request_local_takeover(request, source.clone(), cx)
                        })
                        .unwrap_or(false)
                    })
                    .unwrap_or(false)
            });
            if !started {
                let _ = source.update(cx, |this, cx| {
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

    fn resolve_online_remote_host(
        &mut self,
        host_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<(String, String)> {
        let Some(host) = self
            .live_hosts
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.hosts.iter().find(|h| h.id == host_id))
            .cloned()
        else {
            self.notice(self.theme.tr("Computer not found.", "未找到该电脑。"), cx);
            return None;
        };
        if host.is_removed() {
            self.notice(
                self.theme
                    .tr("That computer is not available.", "该电脑当前不可用。"),
                cx,
            );
            return None;
        }
        if !host.online {
            self.notice(
                self.theme
                    .tr("This computer is offline.", "这台电脑已离线。"),
                cx,
            );
            return None;
        }
        Some((host.id, host.name))
    }

    pub(crate) fn open_workspace_target(
        &mut self,
        host_id: String,
        kind: String,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((id_host, name)) = self.resolve_online_remote_host(&host_id, cx) else {
            return;
        };
        self.open_remote_at(
            id_host,
            name,
            Some(RemoteTarget::Workspace { kind, id }),
            window,
            cx,
        );
    }

    pub(crate) fn open_remote_archived_session(
        &mut self,
        host_id: String,
        session_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((id_host, name)) = self.resolve_online_remote_host(&host_id, cx) else {
            return;
        };
        self.open_remote_at(
            id_host,
            name,
            Some(RemoteTarget::WorkspaceArchivedSession { session_id }),
            window,
            cx,
        );
    }

    pub(crate) fn open_remote_plugin_search_result(
        &mut self,
        host_id: String,
        target: RemotePluginSearchTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((id_host, name)) = self.resolve_online_remote_host(&host_id, cx) else {
            return;
        };
        self.open_remote_at(
            id_host,
            name,
            Some(RemoteTarget::PluginSearchResult(target)),
            window,
            cx,
        );
    }

    pub(crate) fn open_remote_session_deep_link(
        &mut self,
        host_id: String,
        session_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((id_host, name)) = self.resolve_online_remote_host(&host_id, cx) else {
            return;
        };
        self.open_remote_at(
            id_host,
            name,
            Some(RemoteTarget::DeepLinkSession { session_id }),
            window,
            cx,
        );
    }

    pub(crate) fn open_remote_project_deep_link(
        &mut self,
        host_id: String,
        path: Option<String>,
        id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((id_host, name)) = self.resolve_online_remote_host(&host_id, cx) else {
            return;
        };
        self.open_remote_at(
            id_host,
            name,
            Some(RemoteTarget::DeepLinkProject { path, id }),
            window,
            cx,
        );
    }

    /// Locates an already-open remote host window that owns `session_id`, enabling
    /// host-unspecified `kettu://session/<id>` links to focus the matching remote workspace.
    pub(crate) fn find_open_remote_host_for_session(
        &self,
        session_id: &str,
        cx: &Context<Self>,
    ) -> Option<String> {
        let main = self.live_remote.main()?;
        let self_id = cx.entity_id();
        for (&client_id, channel) in &main.channels {
            let Some(slot) = main.registry.get(client_id) else {
                continue;
            };
            let Some(view) = channel.view.as_ref().and_then(WeakEntity::upgrade) else {
                continue;
            };
            if view.entity_id() == self_id {
                continue;
            }
            let has_session =
                view.read(cx).sessions.iter().any(|row| {
                    row.session_available() && row.live.session_key() == Some(session_id)
                });
            if has_session {
                return Some(slot.host_id.clone());
            }
        }
        None
    }

    fn rearm_workspace_target(&mut self, target: RemoteTarget) {
        if let Mode::Remote(remote) = &mut self.live_remote.mode {
            remote.target = Some(target);
        }
    }

    fn notice_workspace_item_unavailable(&mut self, cx: &mut Context<Self>) {
        self.notice(
            self.theme.tr(
                "The item could not be opened on this computer.",
                "未能在该电脑打开此条目。",
            ),
            cx,
        );
    }

    pub(crate) fn follow_workspace_target(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.services_ready() {
            return;
        }
        let Mode::Remote(remote) = &mut self.live_remote.mode else {
            return;
        };
        let Some(target) = remote.target.take() else {
            return;
        };
        use crate::Page;
        let (kind, id) = match target {
            RemoteTarget::DeepLinkSession { session_id } => {
                self.with_automatic_deep_link_navigation(|this| {
                    if this.page != Page::Chat {
                        this.navigate(Page::Chat, window, cx);
                    }
                    this.open_local_session_deep_link(&session_id, window, cx);
                });
                return;
            }
            RemoteTarget::DeepLinkProject { path, id } => {
                self.open_local_project_deep_link(path.as_deref(), id.as_deref(), window, cx);
                return;
            }
            RemoteTarget::WorkspaceArchivedSession { session_id } => {
                if self.page != Page::Chat {
                    self.navigate(Page::Chat, window, cx);
                }
                if !session_id.is_empty()
                    && self.sessions.iter().any(|row| {
                        row.session_available()
                            && !row.archived
                            && row.live.session_key() == Some(session_id.as_str())
                    })
                {
                    let _ = self.open_linked_session(&session_id, window, cx);
                    return;
                }
                if self.layout.narrow {
                    self.layout.drawer = true;
                } else if self.layout.collapsed {
                    self.layout.collapsed = false;
                }
                self.load_archives(0, cx);
                self.load_live_projects_meta(cx);
                self.notice(
                    self.theme.tr(
                        "Opened archived sessions on this computer. Restore a session to view its thread.",
                        "已打开该电脑的已归档会话列表，恢复会话即可查看对话。",
                    ),
                    cx,
                );
                return;
            }
            RemoteTarget::PluginSearchResult(plugin_target) => {
                let matched_entry = self
                    .plugin_slots("search.source")
                    .find(|entry| {
                        entry.plugin_id == plugin_target.plugin_id
                            && entry.id == plugin_target.entry_id
                    })
                    .cloned();
                match plan_plugin_search_target(
                    &plugin_target,
                    matched_entry.is_some(),
                    self.live_market.slots.is_loaded(),
                    self.live_market.slots.is_failed(),
                ) {
                    PluginSearchTargetPlan::OpenHome(plugin_id) => {
                        self.navigate(Page::Marketplace, window, cx);
                        self.open_market_views(plugin_id, window, cx);
                    }
                    PluginSearchTargetPlan::OpenView {
                        plugin_id,
                        view_id,
                        params,
                    } => {
                        self.navigate(Page::Marketplace, window, cx);
                        self.open_market_view(plugin_id, view_id, params, window, cx);
                    }
                    PluginSearchTargetPlan::OpenUrl(url) => {
                        self.request_link(&url, window, cx);
                    }
                    PluginSearchTargetPlan::InvokeSlot => {
                        if let Some(entry) = matched_entry {
                            self.invoke_plugin_slot(
                                entry,
                                json!({ "kind": "result", "id": plugin_target.row_id }),
                                window,
                                cx,
                            );
                        }
                    }
                    PluginSearchTargetPlan::WaitForSlots => {
                        self.ensure_workbench_slots(cx);
                        self.rearm_workspace_target(RemoteTarget::PluginSearchResult(
                            plugin_target,
                        ));
                    }
                    PluginSearchTargetPlan::Unavailable => {
                        self.notice_workspace_item_unavailable(cx);
                    }
                }
                return;
            }
            RemoteTarget::Workspace { kind, id } => (kind, id),
        };
        match plan_workspace_target_entry(&kind, &id, self.page, self.live_workflows.visible) {
            WorkspaceTargetEntry::Sessions { navigate_chat, id } => {
                if navigate_chat {
                    self.navigate(Page::Chat, window, cx);
                }
                if let Some(session_id) = id
                    && !self.open_linked_session(&session_id, window, cx)
                {
                    self.notice_workspace_item_unavailable(cx);
                }
            }
            WorkspaceTargetEntry::Tasks { id } => {
                self.open_live_tasks(id, window, cx);
            }
            WorkspaceTargetEntry::Routines { navigate, id } => {
                if navigate {
                    self.navigate(Page::Routines, window, cx);
                }
                if let Some(routine_id) = id {
                    match resolve_deferred_target(
                        self.live_routines.routine(&routine_id).is_some(),
                        !self.live_routines.loaded && self.live_routines.load_error.is_none(),
                    ) {
                        DeferredTargetOutcome::Open => {
                            self.open_live_routine_detail(&routine_id, window, cx);
                        }
                        DeferredTargetOutcome::Wait => {
                            self.ensure_live_routines_loaded(cx);
                            self.rearm_workspace_target(RemoteTarget::Workspace {
                                kind,
                                id: routine_id,
                            });
                        }
                        DeferredTargetOutcome::Unavailable => {
                            self.notice_workspace_item_unavailable(cx);
                        }
                    }
                }
            }
            WorkspaceTargetEntry::Artifacts { navigate, id } => {
                if navigate {
                    self.navigate(Page::Artifacts, window, cx);
                }
                if let Some(artifact_id) = id {
                    self.open_live_artifact(artifact_id, cx);
                }
            }
            WorkspaceTargetEntry::Bots { navigate, id } => {
                if navigate {
                    self.navigate(Page::Bots, window, cx);
                }
                if let Some(bot_id) = id {
                    match resolve_deferred_target(
                        self.live_bots.bots.iter().any(|b| b.id == bot_id),
                        !self.live_bots.is_loaded_for(self.active) && !self.live_bots.load_failed,
                    ) {
                        DeferredTargetOutcome::Open => {
                            self.select_live_bot(bot_id, window, cx);
                        }
                        DeferredTargetOutcome::Wait => {
                            self.ensure_live_bots_loaded(cx);
                            self.rearm_workspace_target(RemoteTarget::Workspace {
                                kind,
                                id: bot_id,
                            });
                        }
                        DeferredTargetOutcome::Unavailable => {
                            self.notice_workspace_item_unavailable(cx);
                        }
                    }
                }
            }
            WorkspaceTargetEntry::Plugins { navigate, id } => {
                if navigate {
                    self.navigate(Page::Marketplace, window, cx);
                }
                if let Some(plugin_id) = id {
                    self.open_live_market_detail(
                        crate::market_live::LiveDetailTarget::InstalledPlugin(plugin_id),
                        cx,
                    );
                }
            }
            WorkspaceTargetEntry::Workflows { open_subpage, id } => {
                if open_subpage {
                    self.open_live_workflows(window, cx);
                } else {
                    self.ensure_live_workflows_loaded(cx);
                }
                if let Some(workflow_id) = id {
                    match resolve_deferred_target(
                        self.live_workflows.workflow_by_id(&workflow_id).is_some(),
                        self.live_workflows.is_list_loading(),
                    ) {
                        DeferredTargetOutcome::Open => {
                            self.select_live_workflow(workflow_id, cx);
                        }
                        DeferredTargetOutcome::Wait => {
                            self.rearm_workspace_target(RemoteTarget::Workspace {
                                kind,
                                id: workflow_id,
                            });
                        }
                        DeferredTargetOutcome::Unavailable => {
                            self.notice_workspace_item_unavailable(cx);
                        }
                    }
                }
            }
            WorkspaceTargetEntry::Projects { navigate_chat, id } => {
                if let Some(project_id) = id {
                    let matched = self
                        .live
                        .as_ref()
                        .and_then(|live| resolve_remote_project_path(&live.projects, &project_id));
                    if let Some(project_path) = matched {
                        self.new_session(Some(project_path), window, cx);
                    } else {
                        if navigate_chat {
                            self.navigate(Page::Chat, window, cx);
                        }
                        self.notice_workspace_item_unavailable(cx);
                    }
                } else if navigate_chat {
                    self.navigate(Page::Chat, window, cx);
                }
            }
            WorkspaceTargetEntry::Unknown => {
                self.notice(
                    self.theme
                        .tr("Unknown workspace item.", "未知的工作区条目。"),
                    cx,
                );
            }
        }
    }

    pub(crate) fn open_remote_workspace(
        &mut self,
        host_id: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_remote_at(host_id, name, None, window, cx);
    }

    fn open_remote_at(
        &mut self,
        host_id: String,
        name: String,
        target: Option<RemoteTarget>,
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
        self.deep_links.on_manual_navigation(true);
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
                            cx.activate(true);
                            win.activate_window();
                            if let Some(view) = remote_view {
                                let _ = view.update(cx, |app, cx| {
                                    if let Some(next_target) = target.clone()
                                        && let Mode::Remote(remote) = &mut app.live_remote.mode
                                    {
                                        remote.target = Some(next_target);
                                    }
                                    if needs_reconnect {
                                        app.reconnect_remote_workspace(win, cx);
                                    } else if app.services_ready() {
                                        app.follow_workspace_target(win, cx);
                                    }
                                    cx.notify();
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
                    // Window creation is already in flight for this hostId; keep the latest target
                    // so it runs as soon as the window finishes opening.
                    if let Some(next_target) = target
                        && let Some(ch) = self
                            .live_remote
                            .main_mut()
                            .and_then(|main| main.channels.get_mut(&existing_id))
                    {
                        ch.pending_target = Some(next_target);
                    }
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
                    pending_target: None,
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
        let (display_id, bounds) =
            crate::window_bounds::resolve_gpui_cascaded_bounds(window, cx.windows().len(), cx);
        let window_options = WindowOptions {
            display_id,
            window_bounds: Some(bounds),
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
                explicit_size: false,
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
                if let Mode::Remote(remote) = &mut app.live_remote.mode {
                    remote.target = target;
                }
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
            mode: Mode::Remote(Box::new(RemoteWindowState {
                target: None,
                client_id,
                main_view,
                main_window,
                closing: false,
                folder_picker: Default::default(),
                load_renew_task: None,
                telemetry: HostLoadTracker::default(),
            })),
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
        remote.telemetry.watching = false;
        remote.load_renew_task = None;
        remote.clear_host_load();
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

    pub(crate) fn reconnect_remote_workspace(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (client_id, main_view, main_window) = {
            let Some(remote) = self.live_remote.remote_mut() else {
                return;
            };
            if remote.closing {
                return;
            }
            remote.folder_picker.close();
            remote.load_renew_task = None;
            remote.telemetry.unsupported = false;
            remote.telemetry.last_disconnect_reason = None;
            remote.clear_host_load();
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
        let (existing_window, existing_view, pending_target) = {
            let main = self.live_remote.main_mut()?;
            let prev = main.channels.remove(&client_id);
            let meta = prev
                .as_ref()
                .map(|ch| (ch.window, ch.view.clone(), ch.pending_target.clone()));
            if let Some(old_channel) = prev {
                old_channel.close_silently();
            }
            main.registry.begin_open(client_id, token);
            meta.unwrap_or((None, None, None))
        };
        if let Some(main) = self.live_remote.main_mut() {
            main.channels.insert(
                client_id,
                RemoteChannel {
                    window: existing_window,
                    view: existing_view,
                    pending_target,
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
                let (sync_label, pending_apply) = {
                    let Some(main) = self.live_remote.main_mut() else {
                        let _ = any_handle.update(cx, |_, win, _| win.remove_window());
                        return;
                    };
                    if let Some(channel) = main.channels.get_mut(&client_id) {
                        channel.window = Some(any_handle);
                        channel.view = remote_view.clone();
                        let pending_target = channel.pending_target.take();
                        let label = main
                            .registry
                            .get(client_id)
                            .map(|slot| (slot.host_id.clone(), slot.name.clone()));
                        (label, Some((any_handle, remote_view, pending_target)))
                    } else {
                        let _ = any_handle.update(cx, |_, win, _| win.remove_window());
                        (None, None)
                    }
                };
                if let Some((any_handle, remote_view, pending_target)) = pending_apply {
                    let _ = any_handle.update(cx, |_, win, cx| {
                        cx.activate(true);
                        win.activate_window();
                        if let Some(next_target) = pending_target
                            && let Some(view) = remote_view
                        {
                            let _ = view.update(cx, |app, cx| {
                                if let Mode::Remote(remote) = &mut app.live_remote.mode {
                                    remote.target = Some(next_target);
                                }
                                if app.services_ready() {
                                    app.follow_workspace_target(win, cx);
                                }
                                cx.notify();
                            });
                        }
                    });
                }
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

    fn update_remote_window_host_load(
        &mut self,
        client_id: u64,
        load: protocol::HostLoad,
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
                if let Some(remote) = app.live_remote.remote_mut() {
                    remote.record_host_load(load);
                    cx.notify();
                }
            });
        });
    }

    fn update_remote_window_load_outcome(
        &mut self,
        outcome: LoadWatchOutcome,
        cx: &mut Context<Self>,
    ) {
        match outcome {
            LoadWatchOutcome::Loaded { client_id, load } => {
                self.update_remote_window_host_load(client_id, load, cx);
            }
            LoadWatchOutcome::Unsupported { client_id } => {
                let Some((Some(window_handle), Some(remote_view))) = self
                    .live_remote
                    .main()
                    .and_then(|main| main.channels.get(&client_id))
                    .map(|ch| (ch.window, ch.view.clone()))
                else {
                    return;
                };
                let _ = window_handle.update(cx, |_, _, cx| {
                    let _ = remote_view.update(cx, |app, cx| {
                        if let Some(remote) = app.live_remote.remote_mut() {
                            remote.telemetry.unsupported = true;
                            remote.load_renew_task = None;
                            remote.clear_host_load();
                            cx.notify();
                        }
                    });
                });
            }
            LoadWatchOutcome::Failed { client_id, code } => {
                let Some((Some(window_handle), Some(remote_view))) = self
                    .live_remote
                    .main()
                    .and_then(|main| main.channels.get(&client_id))
                    .map(|ch| (ch.window, ch.view.clone()))
                else {
                    return;
                };
                let _ = window_handle.update(cx, |_, _, cx| {
                    let _ = remote_view.update(cx, |app, cx| {
                        if let Some(remote) = app.live_remote.remote_mut() {
                            remote.telemetry.error = Some(code);
                            cx.notify();
                        }
                    });
                });
            }
        }
    }

    fn notify_remote_window_opened(&mut self, client_id: u64, cx: &mut Context<Self>) {
        let Some((Some(window_handle), Some(remote_view))) = self
            .live_remote
            .main()
            .and_then(|main| main.channels.get(&client_id))
            .map(|ch| (ch.window, ch.view.clone()))
        else {
            return;
        };
        let _ = window_handle.update(cx, |_, _, cx| {
            let _ = remote_view.update(cx, |app, cx| {
                let should_rewatch = app
                    .live_remote
                    .remote_mut()
                    .map(|remote| {
                        remote.telemetry.last_disconnect_reason = None;
                        remote.telemetry.unsupported = false;
                        remote.telemetry.watching && app.sidebar.is_host_popup_open()
                    })
                    .unwrap_or(false);
                if should_rewatch {
                    app.watch_remote_host_load(cx);
                } else {
                    cx.notify();
                }
            });
        });
    }

    fn notify_remote_window_disconnected(
        &mut self,
        client_id: u64,
        reason: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some((Some(window_handle), Some(remote_view))) = self
            .live_remote
            .main()
            .and_then(|main| main.channels.get(&client_id))
            .map(|ch| (ch.window, ch.view.clone()))
        else {
            return;
        };
        let _ = window_handle.update(cx, |_, _, cx| {
            let _ = remote_view.update(cx, |app, cx| {
                if let Some(remote) = app.live_remote.remote_mut() {
                    remote.handle_disconnected(reason);
                    cx.notify();
                }
            });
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
                self.notify_remote_window_opened(client_id, cx);
                return;
            }
            Some(OpenOutcome::Opened { client_id, .. }) => {
                self.notify_remote_window_opened(client_id, cx);
                return;
            }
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
                self.notify_remote_window_disconnected(client_id, Some(msg.to_owned()), cx);
                self.notify_remote_window(client_id, msg, cx);
                self.notice(msg, cx);
                return;
            }
            Some(OpenOutcome::Ignored) | None => {}
        }

        if let Some(outcome) = self
            .live_remote
            .main_mut()
            .and_then(|main| main.registry.confirm_load_watch(token, &parsed))
        {
            self.update_remote_window_load_outcome(outcome, cx);
            return;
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
                self.notify_remote_window_disconnected(client_id, None, cx);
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
                self.notify_remote_window_disconnected(client_id, None, cx);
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
            RemotePush::HostLoad {
                workspace_id,
                generation,
                load,
            } => {
                let Some(client_id) = self
                    .live_remote
                    .main()
                    .and_then(|main| main.registry.route_frame(&workspace_id, generation))
                else {
                    return;
                };
                self.update_remote_window_host_load(client_id, load, cx);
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

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::{HostLoad, HostLoadCpu, HostLoadMemory};

    fn load_at(at: i64, cpu: f32) -> HostLoad {
        HostLoad {
            at,
            cpu: HostLoadCpu {
                percent: cpu,
                cores: 8,
            },
            memory: HostLoadMemory {
                used: 4_000_000_000,
                total: 16_000_000_000,
                state: "normal".into(),
            },
            disk: None,
            io: None,
            network: None,
            battery: None,
            power: None,
            container: None,
        }
    }

    #[test]
    fn mode_enum_keeps_remote_state_boxed_and_compact() {
        assert!(
            std::mem::size_of::<Mode>() < std::mem::size_of::<RemoteWindowState>(),
            "Mode should box RemoteWindowState to avoid large_enum_variant"
        );
    }

    #[test]
    fn host_load_tracker_enforces_monotonic_sparkline_window_and_disconnect_cleanup() {
        let mut tracker = HostLoadTracker {
            watching: true,
            ..Default::default()
        };
        tracker.record_load(load_at(10_000, 15.0));
        // Stale/out-of-order reading must not be appended to sparkline history.
        tracker.record_load(load_at(9_000, 99.0));
        assert_eq!(tracker.recent, vec![(10_000, 15.0)]);

        // Advancing beyond HOST_LOAD_SPARK_MS trims expired samples.
        tracker.record_load(load_at(10_000 + HOST_LOAD_SPARK_MS + 2_000, 42.0));
        assert_eq!(
            tracker.recent,
            vec![(10_000 + HOST_LOAD_SPARK_MS + 2_000, 42.0)]
        );

        // Disconnecting clears readings & unsupported flag while preserving watching intent
        // so reconnect can automatically resume the watch when the popover stays open.
        tracker.unsupported = true;
        tracker.mark_disconnected(Some("Offline".into()));
        assert!(tracker.watching);
        assert!(!tracker.unsupported);
        assert!(tracker.load.is_none());
        assert!(tracker.recent.is_empty());
        assert_eq!(tracker.last_disconnect_reason.as_deref(), Some("Offline"));
    }

    fn test_project(path: &str, name: &str, missing: bool) -> live::Project {
        serde_json::from_value(json!({
            "path": path,
            "name": name,
            "missing": missing,
        }))
        .expect("valid project fixture")
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum SimEvent {
        Navigate(crate::Page),
        OpenSession(String),
        OpenTasks(Option<String>),
        OpenRoutine(String),
        EnsureRoutines,
        OpenArtifact(String),
        SelectBot(String),
        EnsureBots,
        OpenPlugin(String),
        OpenWorkflowsPage,
        EnsureWorkflows,
        SelectWorkflow(String),
        NewSessionForProject(String),
        Unavailable,
        Unknown,
    }

    struct RemoteTargetSim {
        services_ready: bool,
        page: crate::Page,
        workflows_visible: bool,
        target: Option<(String, String)>,
        projects: Vec<live::Project>,
        workflows: Vec<String>,
        workflows_loaded: bool,
        workflows_load_failed: bool,
        workflows_list_loading: bool,
        bots: Vec<String>,
        bots_loaded: bool,
        bots_load_failed: bool,
        routines: Vec<String>,
        routines_loaded: bool,
        routines_load_failed: bool,
        events: Vec<SimEvent>,
    }

    impl RemoteTargetSim {
        fn new() -> Self {
            Self {
                services_ready: true,
                page: crate::Page::Chat,
                workflows_visible: false,
                target: None,
                projects: Vec::new(),
                workflows: Vec::new(),
                workflows_loaded: false,
                workflows_load_failed: false,
                workflows_list_loading: false,
                bots: Vec::new(),
                bots_loaded: false,
                bots_load_failed: false,
                routines: Vec::new(),
                routines_loaded: false,
                routines_load_failed: false,
                events: Vec::new(),
            }
        }

        fn ensure_workflows(&mut self) {
            self.events.push(SimEvent::EnsureWorkflows);
            if !self.workflows_loaded && !self.workflows_load_failed && !self.workflows_list_loading
            {
                self.workflows_list_loading = true;
            }
        }

        fn tick(&mut self) {
            use crate::Page;
            if !self.services_ready {
                return;
            }
            let Some((kind, id)) = self.target.take() else {
                return;
            };
            match plan_workspace_target_entry(&kind, &id, self.page, self.workflows_visible) {
                WorkspaceTargetEntry::Sessions { navigate_chat, id } => {
                    if navigate_chat {
                        self.page = Page::Chat;
                        self.workflows_visible = false;
                        self.events.push(SimEvent::Navigate(Page::Chat));
                    }
                    if let Some(session_id) = id {
                        self.events.push(SimEvent::OpenSession(session_id));
                    }
                }
                WorkspaceTargetEntry::Tasks { id } => {
                    self.page = Page::Overview;
                    self.workflows_visible = false;
                    self.events.push(SimEvent::OpenTasks(id));
                }
                WorkspaceTargetEntry::Routines { navigate, id } => {
                    if navigate {
                        self.page = Page::Routines;
                        self.workflows_visible = false;
                        self.events.push(SimEvent::Navigate(Page::Routines));
                    }
                    if let Some(routine_id) = id {
                        match resolve_deferred_target(
                            self.routines.contains(&routine_id),
                            !self.routines_loaded && !self.routines_load_failed,
                        ) {
                            DeferredTargetOutcome::Open => {
                                self.events.push(SimEvent::OpenRoutine(routine_id));
                            }
                            DeferredTargetOutcome::Wait => {
                                self.events.push(SimEvent::EnsureRoutines);
                                self.target = Some((kind, routine_id));
                            }
                            DeferredTargetOutcome::Unavailable => {
                                self.events.push(SimEvent::Unavailable);
                            }
                        }
                    }
                }
                WorkspaceTargetEntry::Artifacts { navigate, id } => {
                    if navigate {
                        self.page = Page::Artifacts;
                        self.workflows_visible = false;
                        self.events.push(SimEvent::Navigate(Page::Artifacts));
                    }
                    if let Some(artifact_id) = id {
                        self.events.push(SimEvent::OpenArtifact(artifact_id));
                    }
                }
                WorkspaceTargetEntry::Bots { navigate, id } => {
                    if navigate {
                        self.page = Page::Bots;
                        self.workflows_visible = false;
                        self.events.push(SimEvent::Navigate(Page::Bots));
                    }
                    if let Some(bot_id) = id {
                        match resolve_deferred_target(
                            self.bots.contains(&bot_id),
                            !self.bots_loaded && !self.bots_load_failed,
                        ) {
                            DeferredTargetOutcome::Open => {
                                self.events.push(SimEvent::SelectBot(bot_id));
                            }
                            DeferredTargetOutcome::Wait => {
                                self.events.push(SimEvent::EnsureBots);
                                self.target = Some((kind, bot_id));
                            }
                            DeferredTargetOutcome::Unavailable => {
                                self.events.push(SimEvent::Unavailable);
                            }
                        }
                    }
                }
                WorkspaceTargetEntry::Plugins { navigate, id } => {
                    if navigate {
                        self.page = Page::Marketplace;
                        self.workflows_visible = false;
                        self.events.push(SimEvent::Navigate(Page::Marketplace));
                    }
                    if let Some(plugin_id) = id {
                        self.events.push(SimEvent::OpenPlugin(plugin_id));
                    }
                }
                WorkspaceTargetEntry::Workflows { open_subpage, id } => {
                    if open_subpage {
                        self.page = Page::Marketplace;
                        self.workflows_visible = true;
                        self.events.push(SimEvent::OpenWorkflowsPage);
                    }
                    self.ensure_workflows();
                    if let Some(workflow_id) = id {
                        match resolve_deferred_target(
                            self.workflows.contains(&workflow_id),
                            self.workflows_list_loading,
                        ) {
                            DeferredTargetOutcome::Open => {
                                self.events.push(SimEvent::SelectWorkflow(workflow_id));
                            }
                            DeferredTargetOutcome::Wait => {
                                self.target = Some((kind, workflow_id));
                            }
                            DeferredTargetOutcome::Unavailable => {
                                self.events.push(SimEvent::Unavailable);
                            }
                        }
                    }
                }
                WorkspaceTargetEntry::Projects { navigate_chat, id } => {
                    if let Some(project_id) = id {
                        if let Some(canonical) =
                            resolve_remote_project_path(&self.projects, &project_id)
                        {
                            self.page = Page::Chat;
                            self.workflows_visible = false;
                            self.events.push(SimEvent::NewSessionForProject(canonical));
                        } else {
                            if navigate_chat {
                                self.page = Page::Chat;
                                self.workflows_visible = false;
                                self.events.push(SimEvent::Navigate(Page::Chat));
                            }
                            self.events.push(SimEvent::Unavailable);
                        }
                    } else if navigate_chat {
                        self.page = Page::Chat;
                        self.workflows_visible = false;
                        self.events.push(SimEvent::Navigate(Page::Chat));
                    }
                }
                WorkspaceTargetEntry::Unknown => {
                    self.events.push(SimEvent::Unknown);
                }
            }
        }
    }

    #[test]
    fn remote_workflow_target_waits_for_list_and_opens_selected_workflow() {
        let mut sim = RemoteTargetSim::new();
        sim.services_ready = false;
        sim.target = Some(("workflows".into(), "wf-deploy".into()));

        // Target remains queued until remote services become ready.
        sim.tick();
        assert!(sim.events.is_empty());
        assert_eq!(sim.target, Some(("workflows".into(), "wf-deploy".into())));

        // First ready tick opens Workflows subpage, starts loading, and re-arms target.
        sim.services_ready = true;
        sim.tick();
        assert_eq!(sim.page, crate::Page::Marketplace);
        assert!(sim.workflows_visible);
        assert!(sim.workflows_list_loading);
        assert_eq!(sim.target, Some(("workflows".into(), "wf-deploy".into())));
        assert_eq!(
            sim.events,
            vec![SimEvent::OpenWorkflowsPage, SimEvent::EnsureWorkflows]
        );

        // Intermediate render while still loading does not re-navigate or emit an error.
        sim.events.clear();
        sim.tick();
        assert_eq!(sim.events, vec![SimEvent::EnsureWorkflows]);
        assert_eq!(sim.target, Some(("workflows".into(), "wf-deploy".into())));

        // Once the remote host returns the workflow list, the target selects and clears.
        sim.events.clear();
        sim.workflows_list_loading = false;
        sim.workflows_loaded = true;
        sim.workflows = vec!["wf-deploy".into(), "wf-review".into()];
        sim.tick();
        assert_eq!(
            sim.events,
            vec![
                SimEvent::EnsureWorkflows,
                SimEvent::SelectWorkflow("wf-deploy".into()),
            ]
        );
        assert!(sim.target.is_none());
    }

    #[test]
    fn remote_workflow_target_handles_header_missing_item_and_load_failure() {
        // Host header click (empty or whitespace id) opens Workflows subpage cleanly.
        let mut header_sim = RemoteTargetSim::new();
        header_sim.target = Some(("workflows".into(), "   ".into()));
        header_sim.tick();
        assert_eq!(header_sim.page, crate::Page::Marketplace);
        assert!(header_sim.workflows_visible);
        assert!(header_sim.target.is_none());
        assert_eq!(
            header_sim.events,
            vec![SimEvent::OpenWorkflowsPage, SimEvent::EnsureWorkflows]
        );

        // Missing workflow after list finishes reports unavailable without looping.
        let mut missing_sim = RemoteTargetSim::new();
        missing_sim.target = Some(("workflows".into(), "wf-gone".into()));
        missing_sim.tick();
        missing_sim.events.clear();
        missing_sim.workflows_list_loading = false;
        missing_sim.workflows_loaded = true;
        missing_sim.workflows = vec!["wf-other".into()];
        missing_sim.tick();
        assert!(missing_sim.target.is_none());
        assert_eq!(
            missing_sim.events,
            vec![SimEvent::EnsureWorkflows, SimEvent::Unavailable]
        );

        // Failed list load reports unavailable without looping forever.
        let mut fail_sim = RemoteTargetSim::new();
        fail_sim.target = Some(("workflows".into(), "wf-deploy".into()));
        fail_sim.tick();
        fail_sim.events.clear();
        fail_sim.workflows_list_loading = false;
        fail_sim.workflows_load_failed = true;
        fail_sim.tick();
        assert!(fail_sim.target.is_none());
        assert_eq!(
            fail_sim.events,
            vec![SimEvent::EnsureWorkflows, SimEvent::Unavailable]
        );
    }

    #[test]
    fn remote_plugins_and_workflows_switch_marketplace_subpages_correctly() {
        let mut sim = RemoteTargetSim::new();
        sim.page = crate::Page::Marketplace;
        sim.workflows_visible = true;
        sim.target = Some(("plugins".into(), "kettu-git".into()));
        sim.tick();
        assert_eq!(sim.page, crate::Page::Marketplace);
        assert!(!sim.workflows_visible);
        assert_eq!(
            sim.events,
            vec![
                SimEvent::Navigate(crate::Page::Marketplace),
                SimEvent::OpenPlugin("kettu-git".into()),
            ]
        );

        // Switching back from Marketplace root to a workflow opens the Workflows subpage.
        sim.events.clear();
        sim.workflows_loaded = true;
        sim.workflows = vec!["wf-ci".into()];
        sim.target = Some(("workflows".into(), "wf-ci".into()));
        sim.tick();
        assert!(sim.workflows_visible);
        assert_eq!(
            sim.events,
            vec![
                SimEvent::OpenWorkflowsPage,
                SimEvent::EnsureWorkflows,
                SimEvent::SelectWorkflow("wf-ci".into()),
            ]
        );
    }

    #[test]
    fn remote_project_target_validates_catalog_normalizes_paths_and_rejects_missing() {
        let mut sim = RemoteTargetSim::new();
        sim.page = crate::Page::Bots;
        sim.projects = vec![
            test_project(r"E:\code\Kettu", "Kettu", false),
            test_project("/srv/app", "app", false),
            test_project("/srv/deleted", "deleted", true),
        ];

        // Windows path with different case, slashes, and trailing slash resolves to canonical catalog path.
        sim.target = Some(("projects".into(), "e:/CODE/kettu/".into()));
        sim.tick();
        assert_eq!(sim.page, crate::Page::Chat);
        assert_eq!(
            sim.events,
            vec![SimEvent::NewSessionForProject(r"E:\code\Kettu".into())]
        );

        // Unix path opens canonical draft session.
        sim.events.clear();
        sim.target = Some(("projects".into(), "/srv/app/".into()));
        sim.tick();
        assert_eq!(
            sim.events,
            vec![SimEvent::NewSessionForProject("/srv/app".into())]
        );

        // Missing or unknown projects never create a draft for an unvalidated path.
        sim.events.clear();
        sim.page = crate::Page::Artifacts;
        sim.target = Some(("projects".into(), "/srv/deleted".into()));
        sim.tick();
        assert_eq!(sim.page, crate::Page::Chat);
        assert_eq!(
            sim.events,
            vec![SimEvent::Navigate(crate::Page::Chat), SimEvent::Unavailable]
        );

        sim.events.clear();
        sim.target = Some(("projects".into(), "/untrusted/path".into()));
        sim.tick();
        assert_eq!(sim.events, vec![SimEvent::Unavailable]);

        // Empty project id (host header) switches to Chat cleanly without an error.
        sim.events.clear();
        sim.page = crate::Page::Routines;
        sim.target = Some(("projects".into(), String::new()));
        sim.tick();
        assert_eq!(sim.page, crate::Page::Chat);
        assert_eq!(sim.events, vec![SimEvent::Navigate(crate::Page::Chat)]);
    }

    #[test]
    fn remote_existing_target_kinds_preserve_navigation_and_deferred_loading() {
        let mut sim = RemoteTargetSim::new();

        sim.target = Some(("sessions".into(), "sess-1".into()));
        sim.tick();
        assert_eq!(sim.events, vec![SimEvent::OpenSession("sess-1".into())]);

        sim.events.clear();
        sim.target = Some(("tasks".into(), "task-9".into()));
        sim.tick();
        assert_eq!(sim.events, vec![SimEvent::OpenTasks(Some("task-9".into()))]);

        sim.events.clear();
        sim.target = Some(("artifacts".into(), "art-7".into()));
        sim.tick();
        assert_eq!(
            sim.events,
            vec![
                SimEvent::Navigate(crate::Page::Artifacts),
                SimEvent::OpenArtifact("art-7".into()),
            ]
        );

        // Bots wait while unloaded, then open once populated.
        sim.events.clear();
        sim.target = Some(("bots".into(), "bot-1".into()));
        sim.tick();
        assert_eq!(
            sim.events,
            vec![SimEvent::Navigate(crate::Page::Bots), SimEvent::EnsureBots]
        );
        assert_eq!(sim.target, Some(("bots".into(), "bot-1".into())));
        sim.events.clear();
        sim.bots_loaded = true;
        sim.bots = vec!["bot-1".into()];
        sim.tick();
        assert_eq!(sim.events, vec![SimEvent::SelectBot("bot-1".into())]);

        // Routines wait while unloaded, then report unavailable if absent.
        sim.events.clear();
        sim.target = Some(("routines".into(), "rt-missing".into()));
        sim.tick();
        assert_eq!(
            sim.events,
            vec![
                SimEvent::Navigate(crate::Page::Routines),
                SimEvent::EnsureRoutines,
            ]
        );
        sim.events.clear();
        sim.routines_loaded = true;
        sim.tick();
        assert_eq!(sim.events, vec![SimEvent::Unavailable]);

        // Unknown target emits unknown notice cleanly.
        sim.events.clear();
        sim.target = Some(("mystery".into(), "id-1".into()));
        sim.tick();
        assert_eq!(sim.events, vec![SimEvent::Unknown]);
    }

    #[test]
    fn remote_project_path_resolution_matches_added_folders_and_skips_missing_folders() {
        let project: live::Project = serde_json::from_value(json!({
            "path": "/srv/app",
            "name": "App",
            "missing": false,
            "folders": ["/srv/app", "/srv/app-ui", "/srv/app-gone"],
            "missingFolders": ["/srv/app-gone"],
        }))
        .expect("valid multi-folder project fixture");
        let projects = vec![project];

        assert_eq!(
            resolve_remote_project_path(&projects, "/srv/app-ui/"),
            Some("/srv/app".to_owned())
        );
        assert_eq!(
            resolve_remote_project_path(&projects, "/srv/app-gone"),
            None
        );
    }

    #[test]
    fn remote_deep_link_project_target_resolves_by_path_folder_or_name_read_only() {
        use crate::deep_links::{
            ProjectResolution, RegisteredProjectRef, resolve_registered_project_target,
        };

        let folders_app = vec!["/srv/app-ui".to_owned()];
        let projects = vec![
            RegisteredProjectRef {
                path: "/srv/app",
                name: "Backend",
                folders: &folders_app,
            },
            RegisteredProjectRef {
                path: "/srv/docs",
                name: "Docs",
                folders: &[],
            },
        ];

        assert_eq!(
            resolve_registered_project_target(&projects, Some("/srv/app-ui/"), None),
            ProjectResolution::Matched("/srv/app")
        );
        assert_eq!(
            resolve_registered_project_target(&projects, None, Some("backend")),
            ProjectResolution::Matched("/srv/app")
        );
        assert_eq!(
            resolve_registered_project_target(&projects, None, Some("app")),
            ProjectResolution::Matched("/srv/app")
        );
        assert_eq!(
            resolve_registered_project_target(&projects, Some("/srv/unregistered"), None),
            ProjectResolution::NotFound
        );

        let target = RemoteTarget::DeepLinkProject {
            path: None,
            id: Some("Backend".into()),
        };
        assert_eq!(
            target,
            RemoteTarget::DeepLinkProject {
                path: None,
                id: Some("Backend".into()),
            }
        );
    }

    #[test]
    fn remote_plugin_search_target_plans_home_view_url_and_deferred_slot_invocation() {
        let mut params = std::collections::BTreeMap::new();
        params.insert("issueId".into(), "ISS-42".into());

        let open_home = RemotePluginSearchTarget {
            plugin_id: "p0123456789ab".into(),
            entry_id: "broken".into(),
            row_id: String::new(),
            open_home: true,
            view: None,
            params: Default::default(),
            url: None,
        };
        assert_eq!(
            plan_plugin_search_target(&open_home, false, false, false),
            PluginSearchTargetPlan::OpenHome("p0123456789ab".into())
        );

        let open_view = RemotePluginSearchTarget {
            plugin_id: "p0123456789ab".into(),
            entry_id: "issues".into(),
            row_id: "ISS-42".into(),
            open_home: false,
            view: Some("issue-detail".into()),
            params: params.clone(),
            url: Some("https://example.com/fallback".into()),
        };
        assert_eq!(
            plan_plugin_search_target(&open_view, false, false, false),
            PluginSearchTargetPlan::OpenView {
                plugin_id: "p0123456789ab".into(),
                view_id: "issue-detail".into(),
                params,
            }
        );

        let open_url = RemotePluginSearchTarget {
            plugin_id: "p0123456789ab".into(),
            entry_id: "docs".into(),
            row_id: "DOC-1".into(),
            open_home: false,
            view: None,
            params: Default::default(),
            url: Some("https://example.com/doc".into()),
        };
        assert_eq!(
            plan_plugin_search_target(&open_url, false, false, false),
            PluginSearchTargetPlan::OpenUrl("https://example.com/doc".into())
        );

        let slot_run = RemotePluginSearchTarget {
            plugin_id: "p0123456789ab".into(),
            entry_id: "issues".into(),
            row_id: "ISS-99".into(),
            open_home: false,
            view: None,
            params: Default::default(),
            url: None,
        };
        assert_eq!(
            plan_plugin_search_target(&slot_run, false, false, false),
            PluginSearchTargetPlan::WaitForSlots
        );
        assert_eq!(
            plan_plugin_search_target(&slot_run, true, true, false),
            PluginSearchTargetPlan::InvokeSlot
        );
        assert_eq!(
            plan_plugin_search_target(&slot_run, false, true, false),
            PluginSearchTargetPlan::Unavailable
        );
        assert_eq!(
            plan_plugin_search_target(&slot_run, false, false, true),
            PluginSearchTargetPlan::Unavailable
        );

        assert_eq!(
            RemoteTarget::WorkspaceArchivedSession {
                session_id: "sess-arch-1".into(),
            },
            RemoteTarget::WorkspaceArchivedSession {
                session_id: "sess-arch-1".into(),
            }
        );
    }
}
