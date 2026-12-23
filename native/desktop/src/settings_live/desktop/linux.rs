//! Native Linux StatusNotifierItem (`org.kde.StatusNotifierItem`), DBusMenu
//! (`com.canonical.dbusmenu`), XDG portal theme detection, Unity launcher badge,
//! and X11/Wayland background-window lifecycle.
//!
//! Runs D-Bus I/O strictly on a dedicated background worker thread via the
//! locked `zbus 5.19.0` crate so GPUI's UI thread never blocks and zero GTK /
//! libappindicator C system libraries are required.

mod x11_window;

use super::{
    tray_platform::{
        DbusMenuEntry, build_linux_menu_entries, encode_sni_argb32, linux_menu_action_for_id,
        linux_tray_is_white,
    },
    tray_state::{TrayAction, TraySummary},
};
use crate::{
    Workbench,
    settings::{AppIcon, TrayStyle},
};
use async_channel::{Receiver, Sender};
use gpui::{Context, Task, Window};
use image::RgbaImage;
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use zbus::{
    blocking::connection,
    interface,
    object_server::SignalEmitter,
    zvariant::{ObjectPath, OwnedValue, Value},
};

const SNI_PATH: &str = "/StatusNotifierItem";
const MENU_PATH: &str = "/MenuBar";
const WATCHER_DEST: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const WATCHER_IFACE: &str = "org.kde.StatusNotifierWatcher";
const PORTAL_DEST: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const PORTAL_IFACE: &str = "org.freedesktop.portal.Settings";
const UNITY_ENTRY_URI: &str = "application://kettu.desktop";

pub(crate) fn is_wayland_window(window: &Window) -> bool {
    x11_window::is_wayland_window(window)
}

pub(crate) fn hide_native_window(window: &Window) -> bool {
    x11_window::hide_native_window(window)
}

pub(crate) fn show_native_window(window: &Window) {
    x11_window::show_native_window(window);
}

#[derive(Clone)]
struct IconSpec {
    style: Option<TrayStyle>,
    color: String,
    app: AppIcon,
    panel_dark: bool,
    artwork: Option<Arc<RgbaImage>>,
}

impl IconSpec {
    fn matches(&self, app: &Workbench, panel_dark: bool) -> bool {
        self.panel_dark == panel_dark
            && self.app == app.settings.app_icon_style
            && self.style == app.settings.tray_icon_style
            && self.color == app.settings.tray_icon_color
            && match (&self.artwork, app.settings.theme_tray(panel_dark)) {
                (None, None) => true,
                (Some(applied), Some(current)) => Arc::ptr_eq(applied, &current),
                _ => false,
            }
    }
}

enum WorkerCommand {
    UpdateIcon((i32, i32, Vec<u8>)),
    UpdateSummary(TraySummary),
    UpdateBadge(u32),
    Shutdown,
}

#[derive(Clone)]
struct SharedSniState {
    pixmap: Arc<Mutex<(i32, i32, Vec<u8>)>>,
    summary: Arc<Mutex<TraySummary>>,
    menu_revision: Arc<AtomicU32>,
    actions: Sender<TrayAction>,
}

struct StatusNotifierItem {
    shared: SharedSniState,
}

#[interface(name = "org.kde.StatusNotifierItem")]
impl StatusNotifierItem {
    #[zbus(property)]
    fn category(&self) -> &str {
        "ApplicationStatus"
    }

    #[zbus(property)]
    fn id(&self) -> &str {
        "kettu"
    }

    #[zbus(property)]
    fn title(&self) -> &str {
        "Kettu"
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        "Active"
    }

    #[zbus(property)]
    fn window_id(&self) -> u32 {
        0
    }

    #[zbus(property)]
    fn icon_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn icon_pixmap(&self) -> Vec<(i32, i32, Vec<u8>)> {
        let guard = self
            .shared
            .pixmap
            .lock()
            .expect("status notifier pixmap lock");
        if guard.2.is_empty() {
            Vec::new()
        } else {
            vec![guard.clone()]
        }
    }

    #[zbus(property)]
    fn attention_icon_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn overlay_icon_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn tool_tip(&self) -> (String, Vec<(i32, i32, Vec<u8>)>, String, String) {
        let tip = self
            .shared
            .summary
            .lock()
            .map(|s| s.tooltip())
            .unwrap_or_else(|_| "Kettu".to_owned());
        (String::new(), Vec::new(), "Kettu".to_owned(), tip)
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn menu(&self) -> ObjectPath<'static> {
        ObjectPath::from_static_str_unchecked(MENU_PATH)
    }

    fn activate(&self, _x: i32, _y: i32) {
        let _ = self.shared.actions.try_send(TrayAction::Show);
    }

    fn secondary_activate(&self, _x: i32, _y: i32) {
        let _ = self.shared.actions.try_send(TrayAction::TogglePanel);
    }

    fn context_menu(&self, _x: i32, _y: i32) {}

    fn scroll(&self, _delta: i32, _orientation: &str) {}

    #[zbus(signal)]
    async fn new_icon(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_tool_tip(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_status(emitter: &SignalEmitter<'_>, status: &str) -> zbus::Result<()>;
}

struct CanonicalDbusMenu {
    shared: SharedSniState,
}

type MenuLayoutNode = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);

fn entry_props(entry: &DbusMenuEntry) -> HashMap<String, OwnedValue> {
    let mut props = HashMap::new();
    match entry {
        DbusMenuEntry::Separator { .. } => {
            if let Ok(val) = OwnedValue::try_from(Value::from("separator")) {
                props.insert("type".to_owned(), val);
            }
        }
        DbusMenuEntry::Action {
            label,
            enabled,
            checked,
            ..
        } => {
            if let Ok(val) = OwnedValue::try_from(Value::from(label.as_str())) {
                props.insert("label".to_owned(), val);
            }
            if let Ok(val) = OwnedValue::try_from(Value::from(*enabled)) {
                props.insert("enabled".to_owned(), val);
            }
            if let Some(is_checked) = checked {
                if let Ok(val) = OwnedValue::try_from(Value::from("checkmark")) {
                    props.insert("toggle-type".to_owned(), val);
                }
                if let Ok(val) =
                    OwnedValue::try_from(Value::from(if *is_checked { 1i32 } else { 0i32 }))
                {
                    props.insert("toggle-state".to_owned(), val);
                }
            }
        }
    }
    props
}

#[interface(name = "com.canonical.dbusmenu")]
impl CanonicalDbusMenu {
    #[zbus(property)]
    fn version(&self) -> u32 {
        3
    }

    #[zbus(property)]
    fn text_direction(&self) -> &str {
        "ltr"
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        "normal"
    }

    #[zbus(property)]
    fn icon_theme_path(&self) -> Vec<String> {
        Vec::new()
    }

    fn get_layout(
        &self,
        parent_id: i32,
        recursion_depth: i32,
        _property_names: Vec<String>,
    ) -> (u32, MenuLayoutNode) {
        let rev = self.shared.menu_revision.load(Ordering::Relaxed);
        let summary = self
            .shared
            .summary
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let entries = build_linux_menu_entries(&summary);
        if parent_id != 0 {
            let props = entries
                .iter()
                .find(|entry| entry.id() == parent_id)
                .map(entry_props)
                .unwrap_or_default();
            return (rev, (parent_id, props, Vec::new()));
        }
        let mut root_props = HashMap::new();
        if let Ok(val) = OwnedValue::try_from(Value::from("submenu")) {
            root_props.insert("children-display".to_owned(), val);
        }
        let children = if recursion_depth == 0 {
            Vec::new()
        } else {
            entries
                .iter()
                .filter_map(|entry| {
                    let node: MenuLayoutNode = (entry.id(), entry_props(entry), Vec::new());
                    OwnedValue::try_from(Value::from(node)).ok()
                })
                .collect()
        };
        (rev, (0, root_props, children))
    }

    fn get_group_properties(
        &self,
        ids: Vec<i32>,
        _property_names: Vec<String>,
    ) -> Vec<(i32, HashMap<String, OwnedValue>)> {
        let summary = self
            .shared
            .summary
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let entries = build_linux_menu_entries(&summary);
        entries
            .iter()
            .filter(|entry| ids.is_empty() || ids.contains(&entry.id()))
            .map(|entry| (entry.id(), entry_props(entry)))
            .collect()
    }

    fn get_property(&self, id: i32, name: &str) -> OwnedValue {
        let summary = self
            .shared
            .summary
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let entries = build_linux_menu_entries(&summary);
        entries
            .iter()
            .find(|entry| entry.id() == id)
            .and_then(|entry| entry_props(entry).remove(name))
            .unwrap_or_else(|| OwnedValue::try_from(Value::from("")).expect("empty OwnedValue"))
    }

    fn event(&self, id: i32, event_id: &str, _data: Value<'_>, _timestamp: u32) {
        if event_id == "clicked"
            && let Some(action) = linux_menu_action_for_id(id)
        {
            let _ = self.shared.actions.try_send(action);
        }
    }

    fn event_group(&self, events: Vec<(i32, String, OwnedValue, u32)>) -> Vec<i32> {
        for (id, event_id, _, _) in events {
            if event_id == "clicked"
                && let Some(action) = linux_menu_action_for_id(id)
            {
                let _ = self.shared.actions.try_send(action);
            }
        }
        Vec::new()
    }

    fn about_to_show(&self, _id: i32) -> bool {
        false
    }

    fn about_to_show_group(&self, _ids: Vec<i32>) -> (Vec<i32>, Vec<i32>) {
        (Vec::new(), Vec::new())
    }

    #[zbus(signal)]
    async fn layout_updated(
        emitter: &SignalEmitter<'_>,
        revision: u32,
        parent: i32,
    ) -> zbus::Result<()>;
}

fn read_portal_color_scheme(conn: &zbus::blocking::Connection) -> Option<u32> {
    let parse_reply = |reply: zbus::Message| -> Option<u32> {
        let body = reply.body();
        if let Ok(val) = body.deserialize::<OwnedValue>() {
            if let Ok(n) = u32::try_from(&val) {
                return Some(n);
            }
            if let Ok(inner) = Value::try_from(val)
                && let Value::Value(boxed) = inner
                && let Ok(n) = u32::try_from(boxed.as_ref())
            {
                return Some(n);
            }
        }
        None
    };

    if let Ok(reply) = conn.call_method(
        Some(PORTAL_DEST),
        PORTAL_PATH,
        Some(PORTAL_IFACE),
        "ReadOne",
        &("org.freedesktop.appearance", "color-scheme"),
    ) && let Some(scheme) = parse_reply(reply)
    {
        return Some(scheme);
    }
    if let Ok(reply) = conn.call_method(
        Some(PORTAL_DEST),
        PORTAL_PATH,
        Some(PORTAL_IFACE),
        "Read",
        &("org.freedesktop.appearance", "color-scheme"),
    ) {
        return parse_reply(reply);
    }
    None
}

fn emit_unity_badge(conn: &zbus::blocking::Connection, count: u32) {
    let mut props: HashMap<&str, Value<'_>> = HashMap::new();
    props.insert("count", Value::I64(i64::from(count)));
    props.insert("count-visible", Value::Bool(count > 0));
    let _ = conn.emit_signal(
        Option::<&str>::None,
        "/sh/kettu/LauncherEntry",
        "com.canonical.Unity.LauncherEntry",
        "Update",
        &(UNITY_ENTRY_URI, props),
    );
}

fn register_with_watcher(conn: &zbus::blocking::Connection, bus_name: &str) -> bool {
    conn.call_method(
        Some(WATCHER_DEST),
        WATCHER_PATH,
        Some(WATCHER_IFACE),
        "RegisterStatusNotifierItem",
        &(bus_name,),
    )
    .is_ok()
}

struct SniHandle {
    commands: Sender<WorkerCommand>,
    registered: Arc<AtomicBool>,
    panel_white: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl SniHandle {
    fn start(
        initial_summary: TraySummary,
        initial_pixmap: (i32, i32, Vec<u8>),
        initial_badge: u32,
    ) -> Result<(Self, Receiver<TrayAction>), String> {
        let (cmd_tx, cmd_rx) = async_channel::unbounded::<WorkerCommand>();
        let (act_tx, act_rx) = async_channel::unbounded::<TrayAction>();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<bool, String>>();

        let registered = Arc::new(AtomicBool::new(false));
        let panel_white = Arc::new(AtomicBool::new(linux_tray_is_white(
            std::env::var("XDG_CURRENT_DESKTOP").ok().as_deref(),
            None,
        )));

        let reg_clone = Arc::clone(&registered);
        let white_clone = Arc::clone(&panel_white);
        let worker = thread::Builder::new()
            .name("kettu-linux-tray".into())
            .spawn(move || {
                let bus_name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
                let shared = SharedSniState {
                    pixmap: Arc::new(Mutex::new(initial_pixmap)),
                    summary: Arc::new(Mutex::new(initial_summary)),
                    menu_revision: Arc::new(AtomicU32::new(1)),
                    actions: act_tx,
                };
                let conn = match connection::Builder::session()
                    .and_then(|b| b.name(bus_name.as_str()))
                    .and_then(|b| {
                        b.serve_at(
                            SNI_PATH,
                            StatusNotifierItem {
                                shared: shared.clone(),
                            },
                        )
                    })
                    .and_then(|b| {
                        b.serve_at(
                            MENU_PATH,
                            CanonicalDbusMenu {
                                shared: shared.clone(),
                            },
                        )
                    })
                    .and_then(connection::Builder::build)
                {
                    Ok(conn) => conn,
                    Err(err) => {
                        let _ = ready_tx.send(Err(err.to_string()));
                        return;
                    }
                };

                let scheme = read_portal_color_scheme(&conn);
                let white = linux_tray_is_white(
                    std::env::var("XDG_CURRENT_DESKTOP").ok().as_deref(),
                    scheme,
                );
                white_clone.store(white, Ordering::Relaxed);

                let ok = register_with_watcher(&conn, &bus_name);
                reg_clone.store(ok, Ordering::Relaxed);
                if initial_badge > 0 {
                    emit_unity_badge(&conn, initial_badge);
                }
                let _ = ready_tx.send(Ok(ok));

                let mut last_badge = initial_badge;
                while let Ok(cmd) = cmd_rx.recv_blocking() {
                    match cmd {
                        WorkerCommand::UpdateIcon(pixmap) => {
                            if let Ok(mut guard) = shared.pixmap.lock() {
                                *guard = pixmap;
                            }
                            let _ = conn.emit_signal(
                                Option::<&str>::None,
                                SNI_PATH,
                                "org.kde.StatusNotifierItem",
                                "NewIcon",
                                &(),
                            );
                            if !reg_clone.load(Ordering::Relaxed)
                                && register_with_watcher(&conn, &bus_name)
                            {
                                reg_clone.store(true, Ordering::Relaxed);
                            }
                        }
                        WorkerCommand::UpdateSummary(summary) => {
                            if let Ok(mut guard) = shared.summary.lock() {
                                *guard = summary;
                            }
                            let rev = shared.menu_revision.fetch_add(1, Ordering::Relaxed) + 1;
                            let _ = conn.emit_signal(
                                Option::<&str>::None,
                                SNI_PATH,
                                "org.kde.StatusNotifierItem",
                                "NewToolTip",
                                &(),
                            );
                            let _ = conn.emit_signal(
                                Option::<&str>::None,
                                MENU_PATH,
                                "com.canonical.dbusmenu",
                                "LayoutUpdated",
                                &(rev, 0i32),
                            );
                        }
                        WorkerCommand::UpdateBadge(count) => {
                            if count != last_badge {
                                last_badge = count;
                                emit_unity_badge(&conn, count);
                            }
                        }
                        WorkerCommand::Shutdown => {
                            if last_badge > 0 {
                                emit_unity_badge(&conn, 0);
                            }
                            break;
                        }
                    }
                }
            })
            .map_err(|err| err.to_string())?;

        match ready_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok(_)) => Ok((
                Self {
                    commands: cmd_tx,
                    registered,
                    panel_white,
                    worker: Some(worker),
                },
                act_rx,
            )),
            Ok(Err(err)) => {
                let _ = worker.join();
                Err(err)
            }
            Err(_) => {
                let _ = cmd_tx.try_send(WorkerCommand::Shutdown);
                let _ = worker.join();
                Err("dbus_timeout".into())
            }
        }
    }

    fn send(&self, cmd: WorkerCommand) {
        let _ = self.commands.try_send(cmd);
    }

    fn is_registered(&self) -> bool {
        self.registered.load(Ordering::Relaxed)
    }

    fn panel_is_dark(&self) -> bool {
        self.panel_white.load(Ordering::Relaxed)
    }
}

impl Drop for SniHandle {
    fn drop(&mut self) {
        let _ = self.commands.try_send(WorkerCommand::Shutdown);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[derive(Default)]
pub(in crate::settings_live) struct Tray {
    handle: Option<SniHandle>,
    attach_failed: bool,
    events: Option<Task<()>>,
    requested: Option<IconSpec>,
    drawing: Option<Task<()>>,
    last_summary: Option<TraySummary>,
    last_badge: Option<u32>,
    login_hidden: bool,
}

impl Tray {
    pub(super) fn new(login_hidden: bool) -> Self {
        Self {
            login_hidden,
            ..Self::default()
        }
    }

    pub(super) fn visible(&self) -> bool {
        self.handle.as_ref().is_some_and(SniHandle::is_registered)
    }

    fn detach(&mut self) {
        self.drawing = None;
        self.requested = None;
        self.last_summary = None;
        self.last_badge = None;
        self.events = None;
        self.handle = None;
    }
}

impl Workbench {
    fn finish_linux_tray_icon(
        &mut self,
        pixmap: Result<(i32, i32, Vec<u8>), String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hide_after_login =
            self.background_on_close() && !window.is_window_active() && !is_wayland_window(window);
        let summary = TraySummary::from_workbench(self);
        let badge = self.host_notification_badge();
        let tray = &mut self.live_settings.desktop.tray;
        tray.drawing = None;
        if !self.settings.tray_icon_visible {
            return;
        }
        let Ok(pixmap) = pixmap else {
            return;
        };
        if let Some(handle) = &tray.handle {
            handle.send(WorkerCommand::UpdateIcon(pixmap));
            return;
        }
        if tray.attach_failed {
            return;
        }
        let at_login = std::mem::take(&mut tray.login_hidden);
        match SniHandle::start(summary.clone(), pixmap, badge) {
            Ok((handle, receive)) => {
                let visible = handle.is_registered();
                tray.handle = Some(handle);
                tray.last_summary = Some(summary);
                tray.last_badge = Some(badge);
                tray.events = Some(cx.spawn_in(window, async move |this, cx| {
                    while let Ok(action) = receive.recv().await {
                        if !matches!(
                            cx.update(|window, cx| this.update(cx, |this, cx| {
                                this.dispatch_tray_action(action, window, cx)
                            })),
                            Ok(Ok(()))
                        ) {
                            break;
                        }
                    }
                }));
                if at_login && hide_after_login && visible {
                    hide_native_window(window);
                }
            }
            Err(_) => {
                tray.attach_failed = true;
            }
        }
    }

    pub(super) fn sync_linux_indicators(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.live_settings.loaded() || !self.system_notifications_available() {
            return;
        }
        if !self.settings.tray_icon_visible {
            let tray = &mut self.live_settings.desktop.tray;
            tray.login_hidden = false;
            if tray.handle.is_some() || tray.requested.is_some() {
                show_native_window(window);
                tray.detach();
            }
            return;
        }
        let summary = TraySummary::from_workbench(self);
        let badge = self.host_notification_badge();
        let panel_dark = self.live_settings.desktop.tray.handle.as_ref().map_or_else(
            || linux_tray_is_white(std::env::var("XDG_CURRENT_DESKTOP").ok().as_deref(), None),
            SniHandle::panel_is_dark,
        );
        let matches_icon = self
            .live_settings
            .desktop
            .tray
            .requested
            .as_ref()
            .is_some_and(|spec| spec.matches(self, panel_dark));

        let tray = &mut self.live_settings.desktop.tray;
        if let Some(handle) = &tray.handle {
            if tray.last_summary.as_ref() != Some(&summary) {
                tray.last_summary = Some(summary.clone());
                handle.send(WorkerCommand::UpdateSummary(summary));
            }
            if tray.last_badge != Some(badge) {
                tray.last_badge = Some(badge);
                handle.send(WorkerCommand::UpdateBadge(badge));
            }
        }
        if matches_icon || tray.drawing.is_some() || tray.attach_failed {
            return;
        }
        let spec = IconSpec {
            style: self.settings.tray_icon_style,
            color: self.settings.tray_icon_color.clone(),
            app: self.settings.app_icon_style,
            panel_dark,
            artwork: self.settings.theme_tray(panel_dark),
        };
        tray.requested = Some(spec.clone());
        let work = cx.background_executor().spawn(async move {
            let rgba = if let Some(image) = spec.artwork {
                (*image).clone()
            } else {
                TrayStyle::rgba(spec.style, &spec.color, spec.app, spec.panel_dark)?
            };
            encode_sni_argb32(&rgba)
        });
        tray.drawing = Some(cx.spawn_in(window, async move |this, cx| {
            let pixmap = work.await;
            let _ = cx.update(|window, cx| {
                this.update(cx, |this, cx| {
                    this.finish_linux_tray_icon(pixmap, window, cx)
                })
            });
        }));
    }
}
