//! Only the local desktop window owns OS shortcuts. The library invokes its
//! process-wide handler on platform threads. Forward presses to the view that
//! registered the key and drop queued presses when a binding is replaced.
pub(crate) mod area_capture;

use std::{
    collections::BTreeMap,
    rc::Rc,
    sync::{Mutex, Once, OnceLock},
};

use async_channel::Sender;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState, hotkey::HotKey};
use gpui::{Context, Task, Window};

use crate::{Workbench, actions::Overlay, settings::SectionId, ui::Theme};

static DISPATCH: Once = Once::new();
static ROUTES: Mutex<BTreeMap<u32, Sender<()>>> = Mutex::new(BTreeMap::new());

fn dispatch(event: GlobalHotKeyEvent) {
    if event.state == HotKeyState::Pressed
        && let Ok(routes) = ROUTES.lock()
        && let Some(sender) = routes.get(&event.id)
    {
        // Coalesce key repeat while the previous event awaits a frame.
        let _ = sender.try_send(());
    }
}

pub(crate) fn key(combo: &str) -> Option<HotKey> {
    let expanded = combo.strip_prefix("Mod+").map(|v| format!("CmdOrCtrl+{v}"));
    expanded.as_deref().unwrap_or(combo).parse().ok()
}

pub(crate) fn wayland() -> bool {
    static WAYLAND: OnceLock<bool> = OnceLock::new();
    *WAYLAND.get_or_init(|| {
        cfg!(target_os = "linux")
            && match std::env::var("XDG_SESSION_TYPE")
                .unwrap_or_default()
                .to_lowercase()
                .as_str()
            {
                "wayland" => true,
                "x11" => false,
                _ => std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()),
            }
    })
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Status {
    #[default]
    Off,
    Registered,
    Conflict,
    Error,
}

impl Status {
    pub(crate) fn error(self, t: Theme) -> Option<&'static str> {
        match self {
            Self::Conflict | Self::Error if wayland() => {
                Some(t.setting("shortcuts.global.conflictWayland"))
            }
            Self::Conflict => Some(t.setting("shortcuts.global.conflict")),
            Self::Error => Some(t.setting("shortcuts.global.error")),
            _ => None,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Action {
    Stop,
    StopSharing,
    Window,
    CaptureArea,
}

impl Action {
    const ALL: [Self; 4] = [
        Self::Stop,
        Self::StopSharing,
        Self::Window,
        Self::CaptureArea,
    ];
}

struct Registration {
    manager: Rc<GlobalHotKeyManager>,
    key: HotKey,
    _events: Task<()>,
}

#[derive(Clone, Copy)]
enum Target {
    Desktop(Action),
    Plugin(u64),
}

impl Drop for Registration {
    fn drop(&mut self) {
        if let Ok(mut routes) = ROUTES.lock() {
            routes.remove(&self.key.id());
        }
        if self.manager.unregister(self.key).is_err() {
            eprintln!("Could not unregister a desktop shortcut");
        }
    }
}

#[derive(Default)]
struct Binding {
    desired: Option<String>,
    registration: Option<Registration>,
    status: Status,
    retry: bool,
}

impl Binding {
    fn changed(&self, wanted: Option<&str>, retry: bool) -> bool {
        self.desired.as_deref() != wanted
            || ((retry || self.retry) && matches!(self.status, Status::Conflict | Status::Error))
    }
}

#[derive(Default)]
pub(crate) struct State {
    plugins: BTreeMap<u64, Registration>,
    bindings: [Binding; 4],
    manager: Option<Rc<GlobalHotKeyManager>>,
    was_active: bool,
    pub(crate) capture: area_capture::AreaCaptureRunner,
}

impl State {
    pub(crate) fn window_status(&self) -> Status {
        self.bindings[Action::Window as usize].status
    }

    pub(crate) fn capture_area_status(&self) -> Status {
        self.bindings[Action::CaptureArea as usize].status
    }

    fn register(
        &mut self,
        shortcut: HotKey,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> Result<Registration, Status> {
        DISPATCH.call_once(|| GlobalHotKeyEvent::set_event_handler(Some(dispatch)));
        if self.manager.is_none() {
            self.manager = Some(Rc::new(
                GlobalHotKeyManager::new().map_err(|_| Status::Error)?,
            ));
        }
        let manager = self.manager.as_ref().unwrap().clone();
        let (send, receive) = async_channel::bounded(1);
        let mut routes = ROUTES.lock().map_err(|_| Status::Error)?;
        if routes.contains_key(&shortcut.id()) {
            return Err(Status::Conflict);
        }
        manager.register(shortcut).map_err(|error| match error {
            global_hotkey::Error::AlreadyRegistered(_) => Status::Conflict,
            _ => Status::Error,
        })?;
        routes.insert(shortcut.id(), send);
        drop(routes);
        let events = cx.spawn_in(window, async move |this, cx| {
            while receive.recv().await.is_ok() {
                if !matches!(
                    cx.update(|window, cx| this.update(cx, |this, cx| {
                        match target {
                            Target::Desktop(Action::Window) => this.toggle_main_window(window, cx),
                            Target::Desktop(Action::Stop | Action::StopSharing) => {
                                this.stop_computer_use(cx)
                            }
                            Target::Desktop(Action::CaptureArea) => {
                                this.start_area_capture(true, window, cx)
                            }
                            Target::Plugin(id) => this.plugin_desktop_event(id, "pressed", cx),
                        }
                    })),
                    Ok(Ok(()))
                ) {
                    break;
                }
            }
        });
        Ok(Registration {
            manager,
            key: shortcut,
            _events: events,
        })
    }

    pub(crate) fn bind_plugin(
        &mut self,
        id: u64,
        combo: &str,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> bool {
        if wayland() || self.plugins.contains_key(&id) || self.plugins.len() >= 256 {
            return false;
        }
        let Some(shortcut) = key(combo).filter(|k| !k.mods.is_empty()) else {
            return false;
        };
        let Ok(reg) = self.register(shortcut, Target::Plugin(id), window, cx) else {
            return false;
        };
        self.plugins.insert(id, reg);
        true
    }

    pub(crate) fn release_plugin(&mut self, id: u64) {
        self.plugins.remove(&id);
    }

    pub(crate) fn clear_plugins(&mut self) {
        self.plugins.clear();
    }
}

fn desired<'a>(
    stop: Option<&'a str>,
    viewers: bool,
    toggle: Option<&'a str>,
    capture_area: Option<&'a str>,
    capture_area_global: bool,
    is_mac: bool,
) -> [Option<&'a str>; 4] {
    // Keep the well-known remote desktop stop key available to the person
    // sharing the screen even if they chose a different local stop key.
    let fallback = "CmdOrCtrl+Alt+Shift+.";
    let secondary = (viewers && stop.and_then(key) != key(fallback)).then_some(fallback);
    // Upstream registers captureArea globally only on macOS when the background toggle is on.
    let capture = (is_mac && capture_area_global)
        .then_some(capture_area)
        .flatten();
    [stop, secondary, toggle, capture]
}

impl Workbench {
    pub(crate) fn sync_global_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.live.is_none() || self.demo || self.is_remote_workspace() || cfg!(test) {
            return;
        }
        let active = window.is_window_active();
        let focused = active && !self.live_settings.hotkeys.was_active;
        self.live_settings.hotkeys.was_active = active;
        let retry = focused
            && self.overlay == Some(Overlay::Settings)
            && matches!(
                self.settings.section,
                SectionId::Shortcuts | SectionId::Permissions
            );
        let recording = self.settings.recording_shortcut();
        let toggle = self
            .settings
            .shortcuts
            .global_toggle()
            .filter(|_| !recording);
        let capture_area = self
            .settings
            .shortcuts
            .capture_area()
            .filter(|_| !recording);
        let capture_area_global = self.settings.shortcuts.capture_area_global();
        let wanted = desired(
            self.computer_stop_shortcut(),
            self.has_desktop_viewers(),
            toggle,
            capture_area,
            capture_area_global,
            cfg!(target_os = "macos"),
        );
        let previous = &self.live_settings.hotkeys.bindings;
        let stop_changed =
            previous[0].changed(wanted[0], retry) || previous[1].changed(wanted[1], retry);
        if !stop_changed
            && !previous[2].changed(wanted[2], retry)
            && !previous[3].changed(wanted[3], retry)
        {
            return;
        }
        let wanted = wanted.map(|s| s.map(str::to_owned));
        let state = &mut self.live_settings.hotkeys;
        // Release previous bindings before registering replacements. A stop
        // request always takes precedence over the show/hide and capture preferences.
        for (i, binding) in state.bindings.iter_mut().enumerate() {
            if binding.changed(wanted[i].as_deref(), retry)
                || (stop_changed
                    && (i == Action::Window as usize || i == Action::CaptureArea as usize))
            {
                *binding = Binding {
                    desired: wanted[i].clone(),
                    ..Binding::default()
                };
            }
        }
        for (i, action) in Action::ALL.into_iter().enumerate() {
            let Some(combo) = wanted[i].as_deref() else {
                continue;
            };
            if state.bindings[i].status != Status::Off {
                continue;
            }
            let registration = key(combo)
                .ok_or(Status::Error)
                .and_then(|k| state.register(k, Target::Desktop(action), window, cx));
            let binding = &mut state.bindings[i];
            match registration {
                Ok(handle) => {
                    binding.registration = Some(handle);
                    binding.status = Status::Registered;
                }
                Err(status) => binding.status = status,
            }
        }
        if state.plugins.is_empty()
            && state
                .bindings
                .iter()
                .all(|binding| binding.registration.is_none())
        {
            state.manager = None;
        }
    }

    pub(crate) fn retry_window_shortcut(&mut self, cx: &mut Context<Self>) {
        self.live_settings.hotkeys.bindings[Action::Window as usize].retry = true;
        cx.notify();
    }

    pub(crate) fn retry_capture_area_shortcut(&mut self, cx: &mut Context<Self>) {
        self.live_settings.hotkeys.bindings[Action::CaptureArea as usize].retry = true;
        cx.notify();
    }

    pub(crate) fn computer_stop_error(&self) -> Option<&'static str> {
        self.live_settings.hotkeys.bindings[..2]
            .iter()
            .find_map(|slot| slot.status.error(self.theme))
    }

    pub(crate) fn retry_computer_stop(&mut self, cx: &mut Context<Self>) {
        for slot in &mut self.live_settings.hotkeys.bindings[..2] {
            slot.retry = true;
        }
        cx.notify();
    }

    fn toggle_main_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.recording_shortcut() {
            return;
        }
        if window.is_window_active() {
            #[cfg(windows)]
            super::hide_native_window(window);
            #[cfg(target_os = "macos")]
            cx.hide();
            #[cfg(not(any(windows, target_os = "macos")))]
            window.minimize_window();
        } else {
            #[cfg(windows)]
            super::show_native_window(window);
            cx.activate(true);
            window.activate_window();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn global_key_binds_native_modifiers_and_special_keys() {
        for name in [
            "Space", "Up", "Delete", "F12", "Enter", "Tab", ";", ".", "=", "[", "\\", "1", "A",
        ] {
            let combo = key(&format!("Mod+Alt+{name}"));
            assert!(combo.is_some(), "{name}");
            let physical = if cfg!(target_os = "macos") {
                "Command"
            } else {
                "Control"
            };
            assert_eq!(combo, key(&format!("{physical}+Alt+{name}")));
        }
        assert!(key("Mod+MissingKey").is_none());
    }

    #[test]
    fn conflict_only_retries_on_explicit_request_or_refocus() {
        let mut b = Binding {
            desired: Some("Mod+K".into()),
            status: Status::Conflict,
            ..Binding::default()
        };
        assert!(!b.changed(Some("Mod+K"), false));
        assert!(b.changed(Some("Mod+K"), true));
        b.retry = true;
        assert!(b.changed(Some("Mod+K"), false));
        b.status = Status::Registered;
        assert!(!b.changed(Some("Mod+K"), true));
        assert!(b.changed(None, false));
    }

    #[test]
    fn remote_sharing_keeps_an_independent_default_emergency_key() {
        const ALT: &str = "Control+Shift+F9";
        let shortcut = desired(Some(ALT), true, None, None, false, false);
        assert_eq!(shortcut[0], Some(ALT));
        assert_eq!(shortcut[1].and_then(key), key("CmdOrCtrl+Alt+Shift+."));
        assert_eq!(
            desired(
                Some("CmdOrCtrl+Alt+Shift+."),
                true,
                None,
                None,
                false,
                false
            )[1],
            None
        );
        assert_eq!(desired(Some(ALT), false, None, None, false, false)[1], None);
        assert_eq!(
            desired(None, false, Some("Mod+K"), None, false, false),
            [None, None, Some("Mod+K"), None]
        );
    }

    #[test]
    fn capture_area_global_hotkey_is_macos_only_and_gated_by_background_switch() {
        assert_eq!(
            desired(None, false, None, Some("Mod+Alt+4"), true, true),
            [None, None, None, Some("Mod+Alt+4")]
        );
        assert_eq!(
            desired(None, false, None, Some("Mod+Alt+4"), false, true),
            [None, None, None, None]
        );
        assert_eq!(
            desired(None, false, None, Some("Mod+Alt+4"), true, false),
            [None, None, None, None]
        );
        assert_eq!(
            desired(None, false, Some("Mod+K"), None, true, true),
            [None, None, Some("Mod+K"), None]
        );
    }
}
