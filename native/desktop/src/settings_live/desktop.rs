//! Desktop integration is local only. Saving a profile, importing preferences or
//! receiving a remote patch never grants permission to register an OS login item.
mod login;
mod quit;
mod tray_platform;
mod tray_state;
pub(crate) mod tray_widgets;
#[cfg(windows)]
pub(crate) mod windows;

use crate::{Workbench, actions::Overlay, settings::SectionId};
use gpui::{Context, Window};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum LoginStatus {
    #[default]
    Unknown,
    Checking,
    Registered(bool),
    ReadFailed,
}

#[derive(Clone, Copy)]
struct LoginChange {
    enabled: bool,
    previous: bool,
}

#[derive(Default)]
pub(super) struct State {
    login_request: Option<LoginChange>,
    login_status: LoginStatus,
    general_active: bool,
    applying_login: bool,
    quit: quit::Shortcut,
    pub(crate) widgets: tray_widgets::State,
    #[cfg(windows)]
    pub(super) tray: windows::Tray,
}

impl State {
    fn clear_quit_hint(&mut self) {
        self.quit = quit::Shortcut::default();
    }

    pub(super) fn login_write_pending(&self) -> bool {
        self.login_request.is_some() || self.applying_login
    }

    pub(super) fn disconnected(&mut self) {
        // No later status read can acknowledge a write made by an older host.
        // Already-authorized OS writes still finish on the background executor.
        self.clear_quit_hint();
        self.widgets.close();
        self.login_request = None;
        self.general_active = false;
        self.login_status = LoginStatus::Unknown;
    }

    fn login_checked(&self, saved: bool) -> bool {
        if self.login_write_pending() {
            return saved;
        }
        match self.login_status {
            LoginStatus::Registered(enabled) => enabled,
            _ => saved,
        }
    }

    pub(super) fn new(_opened_at_login: bool) -> Self {
        Self {
            #[cfg(windows)]
            tray: windows::Tray::new(_opened_at_login),
            ..Self::default()
        }
    }
}

impl Workbench {
    pub(crate) fn clear_quit_hint(&mut self) {
        self.live_settings.desktop.clear_quit_hint();
    }

    pub(crate) fn login_item_available(&self) -> bool {
        cfg!(all(feature = "bundled-host", windows))
            && self.system_notifications_available()
            && !self.is_remote_workspace()
            && std::env::var_os("KETTU_GPUI_DATA_DIR").is_none()
    }

    pub(crate) fn login_item_busy(&self) -> bool {
        let state = &self.live_settings.desktop;
        state.login_write_pending()
            || !matches!(state.login_status, LoginStatus::Registered(_))
            || !self.live_settings.loaded()
            || !self.services_ready()
    }

    pub(crate) fn login_item_checked(&self) -> bool {
        self.live_settings
            .desktop
            .login_checked(self.settings.launch_at_login)
    }

    pub(crate) fn login_item_read_failed(&self) -> bool {
        self.live_settings.desktop.login_status == LoginStatus::ReadFailed
    }

    fn check_login_on_focus(&mut self, window: &Window, cx: &mut Context<Self>) {
        let active = self.overlay == Some(Overlay::Settings)
            && self.settings.section == SectionId::General
            && window.is_window_active()
            && self.login_item_available()
            && self.live_settings.loaded();
        let state = &mut self.live_settings.desktop;
        if !active {
            state.general_active = false;
            return;
        }
        if state.general_active
            || state.login_write_pending()
            || state.login_status == LoginStatus::Checking
        {
            return;
        }
        state.general_active = true;
        state.login_status = LoginStatus::Checking;
        let read = cx
            .background_executor()
            .spawn(async { login::registered() });
        cx.spawn(async move |this, cx| {
            let status = match read.await {
                Ok(registered) => LoginStatus::Registered(registered),
                Err(_) => LoginStatus::ReadFailed,
            };
            let _ = this.update(cx, |this, cx| {
                this.live_settings.desktop.login_status = status;
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn toggle_login_item(&mut self, cx: &mut Context<Self>) {
        if self.login_item_busy() || !self.login_item_available() {
            return;
        }
        let request = LoginChange {
            enabled: !self.login_item_checked(),
            previous: self.settings.launch_at_login,
        };
        self.settings.launch_at_login = request.enabled;
        self.live_settings.desktop.login_request = Some(request);
        self.sync_live_settings(cx);
        cx.notify();
    }

    fn apply_requested_login(&mut self, cx: &mut Context<Self>) {
        let Some(LoginChange { enabled, previous }) = self.live_settings.desktop.login_request
        else {
            return;
        };
        if self.live_settings.failed || !self.login_item_available() {
            self.live_settings.desktop.login_request = None;
            self.settings.launch_at_login = previous;
            return;
        }
        if self.live_settings.pending.is_some() {
            return;
        }
        self.live_settings.desktop.login_request = None;
        let acknowledged = self
            .live_settings
            .server_baseline
            .as_ref()
            .and_then(|saved| saved["general"]["openAtLogin"].as_bool());
        if acknowledged != Some(enabled) {
            self.notice(
                self.theme.tr(
                    "Could not save the login preference.",
                    "无法保存开机启动设置。",
                ),
                cx,
            );
            return;
        }
        self.live_settings.desktop.applying_login = true;
        let work = cx
            .background_executor()
            .spawn(async move { login::apply_and_verify(enabled) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.live_settings.desktop.applying_login = false;
                if result.is_ok() {
                    this.live_settings.desktop.login_status = LoginStatus::Registered(enabled);
                } else {
                    this.live_settings.desktop.general_active = false;
                    this.settings.launch_at_login = previous;
                    this.sync_live_settings(cx);
                    this.notice(
                        this.theme.tr(
                            "Could not update the operating system login item.",
                            "无法更新系统登录项。",
                        ),
                        cx,
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn background_required(&self) -> bool {
        if self.live.is_none() {
            self.settings.remote_access
        } else {
            self.live_hosts
                .incoming
                .snapshot
                .as_ref()
                .is_some_and(|s| s.enabled)
        }
    }

    pub(crate) fn tray_supported(&self) -> bool {
        self.live.is_none()
            || (cfg!(windows)
                && !self.is_remote_workspace()
                && self.system_notifications_available())
    }

    pub(super) fn background_on_close(&self) -> bool {
        self.live.is_some()
            && !self.is_remote_workspace()
            && self.system_notifications_available()
            && (self.settings.keep_in_tray || self.background_required())
    }

    pub(super) fn move_to_background(&self, window: &Window) {
        #[cfg(windows)]
        let tray_visible = self.live_settings.desktop.tray.visible();
        #[cfg(not(windows))]
        let tray_visible = false;

        match background_close_action(
            self.settings.minimize_on_close,
            tray_visible,
            self.settings.tray_icon_visible,
        ) {
            tray_platform::BackgroundHideAction::HideNativeWindow => {
                #[cfg(windows)]
                super::hide_native_window(window);
                #[cfg(not(windows))]
                window.minimize_window();
            }
            // With minimizeOnClose or no tray icon, the taskbar must still offer a way back.
            tray_platform::BackgroundHideAction::MinimizeWindow => window.minimize_window(),
        }
    }

    pub(crate) fn sync_desktop_indicators(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(result) = &self.settings.test_notification
            && (self.overlay != Some(Overlay::Settings)
                || self.settings.section != SectionId::Notifications
                || !self.settings.search_query().trim().is_empty()
                || result.sent() != self.system_notifications_available())
        {
            self.settings.test_notification = None;
        }
        if let Some(active) = &self.settings.sound_preview
            && (self.overlay != Some(Overlay::Settings)
                || !active.current(&self.settings)
                || !self.system_notifications_available())
        {
            self.stop_sound_preview(cx);
        }
        if self.live.is_none() || self.is_remote_workspace() {
            return;
        }
        self.check_login_on_focus(window, cx);
        if self.live_settings.desktop.login_request.is_some() {
            self.apply_requested_login(cx);
        }
        #[cfg(windows)]
        self.sync_windows_indicators(window, cx);
    }
}

fn background_close_action(
    minimize_on_close: bool,
    tray_visible: bool,
    tray_icon_enabled: bool,
) -> tray_platform::BackgroundHideAction {
    if minimize_on_close {
        tray_platform::BackgroundHideAction::MinimizeWindow
    } else {
        tray_platform::plan_background_hide(tray_visible, tray_icon_enabled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimize_on_close_prefers_taskbar_even_when_tray_is_active() {
        assert_eq!(
            background_close_action(true, true, true),
            tray_platform::BackgroundHideAction::MinimizeWindow
        );
        assert_eq!(
            background_close_action(false, true, true),
            tray_platform::BackgroundHideAction::HideNativeWindow
        );
        assert_eq!(
            background_close_action(false, true, false),
            tray_platform::BackgroundHideAction::MinimizeWindow
        );
    }

    #[test]
    fn observed_registration_is_authoritative_outside_an_explicit_save() {
        let mut state = State {
            login_status: LoginStatus::Registered(false),
            ..State::default()
        };
        assert!(!state.login_checked(true));
        state.login_request = Some(LoginChange {
            enabled: true,
            previous: true,
        });
        assert!(state.login_checked(true));
        state.login_request = None;
        state.applying_login = true;
        assert!(state.login_checked(true));
        state.applying_login = false;
        assert!(!state.login_checked(true));
        state.login_status = LoginStatus::Registered(true);
        assert!(state.login_checked(false));
    }

    #[test]
    fn only_login_writes_block_quit_and_old_requests_do_not_survive_reconnect() {
        for login_status in [
            LoginStatus::Unknown,
            LoginStatus::Checking,
            LoginStatus::ReadFailed,
            LoginStatus::Registered(true),
        ] {
            let mut state = State {
                login_status,
                ..State::default()
            };
            assert!(!state.login_write_pending());
            state.login_request = Some(LoginChange {
                enabled: true,
                previous: false,
            });
            assert!(state.login_write_pending());
            state.disconnected();
            assert!(!state.login_write_pending());
            assert_eq!(state.login_status, LoginStatus::Unknown);
            state.applying_login = true;
            state.disconnected();
            assert!(state.login_write_pending());
        }
    }

    #[test]
    fn saved_profile_does_not_arm_os_login_changes() {
        for launched in [false, true] {
            let state = State::new(launched);
            assert!(state.login_request.is_none());
            assert!(!state.applying_login);
        }
    }
}
