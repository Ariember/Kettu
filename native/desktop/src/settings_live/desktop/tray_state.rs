//! Shared cross-platform tray menu summary and action dispatch.
//!
//! Keeps status text, tooltip phrasing, and action routing identical between
//! Windows (`Shell_NotifyIconW`) and macOS (Dock/menu bar) without leaking
//! session titles, device IDs, paths, or credentials.
use crate::{
    Page, Workbench,
    hosts_live::incoming::{HostState, Snapshot as HostingSnapshot},
    settings::SectionId,
};
use gpui::{Context, Window};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TrayAction {
    Show,
    TogglePanel,
    NewSession,
    Sound,
    Usage,
    Routines,
    Artifacts,
    Marketplace,
    CheckUpdates,
    Settings,
    Quit,
    Recreate,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct TraySummary {
    pub(super) zh: bool,
    pub(super) sound: bool,
    pub(super) panel_open: bool,
    pub(super) running: usize,
    pub(super) waiting: usize,
    pub(super) remote_line: Option<String>,
    pub(super) relay_line: Option<String>,
}

impl TraySummary {
    pub(super) fn from_workbench(app: &Workbench) -> Self {
        let zh = app.theme.zh;
        let mut running = 0usize;
        let mut waiting = 0usize;
        for session in &app.sessions {
            if !session.session_available() {
                continue;
            }
            if session.waiting || session.live.permissions > 0 {
                waiting += 1;
            } else if session.running {
                running += 1;
            }
        }
        let hosting = app.live_hosts.incoming.snapshot.as_ref();
        let busy = app.live_hosts.incoming.is_busy();
        let remote_line = hosting.and_then(|snap| format_remote_line(snap, busy, zh));
        let relay_line = hosting.and_then(|snap| format_relay_line(snap, zh));

        Self {
            zh,
            sound: app.settings.notify_sound,
            panel_open: app.is_tray_panel_open(),
            running,
            waiting,
            remote_line,
            relay_line,
        }
    }

    /// Mirrors upstream `stateLine(counts)` in `src/main/tray.ts`.
    pub(super) fn state_line(&self) -> String {
        format_state_line(self.running, self.waiting, self.zh)
    }

    /// Short sanitized tooltip (always fits Windows `NOTIFYICONDATAW::szTip`).
    pub(super) fn tooltip(&self) -> String {
        if self.running == 0 && self.waiting == 0 {
            "Kettu".to_owned()
        } else {
            format!("Kettu · {}", self.state_line())
        }
    }
}

pub(super) fn format_state_line(running: usize, waiting: usize, zh: bool) -> String {
    let mut parts = Vec::with_capacity(2);
    if running > 0 {
        parts.push(if zh {
            format!("{running} 个运行中")
        } else {
            format!("{running} running")
        });
    }
    if waiting > 0 {
        parts.push(if zh {
            format!("{waiting} 个等待审批")
        } else {
            format!("{waiting} waiting")
        });
    }
    if parts.is_empty() {
        if zh {
            "暂无运行中的会话".to_owned()
        } else {
            "No sessions running".to_owned()
        }
    } else {
        parts.join(" · ")
    }
}

pub(super) fn format_remote_line(
    snapshot: &HostingSnapshot,
    busy: bool,
    zh: bool,
) -> Option<String> {
    if !snapshot.enabled {
        return None;
    }
    if busy {
        return Some(if zh {
            "远程访问 · 正在打开…".to_owned()
        } else {
            "Remote access · Starting…".to_owned()
        });
    }
    match snapshot.state {
        HostState::Failed => Some(if zh {
            "远程访问 · 失败".to_owned()
        } else {
            "Remote access · Failed".to_owned()
        }),
        HostState::Off => None,
        HostState::Listening => {
            let online = snapshot.sessions.len();
            Some(if zh {
                format!("远程访问 · {online} 台在线")
            } else {
                format!("Remote access · {online} online")
            })
        }
    }
}

pub(super) fn format_relay_line(snapshot: &HostingSnapshot, zh: bool) -> Option<String> {
    if !snapshot.enabled || snapshot.state != HostState::Listening {
        return None;
    }
    if let Some(issue) = snapshot.relay.issue.as_deref() {
        return Some(match issue {
            "conflict" => if zh {
                "中继身份被占用"
            } else {
                "Relay identity in use"
            }
            .to_owned(),
            "signed_out" | "signedOut" => if zh {
                "中继未登录"
            } else {
                "Relay signed out"
            }
            .to_owned(),
            _ => if zh {
                "连不上中继"
            } else {
                "Relay unreachable"
            }
            .to_owned(),
        });
    }
    let enabled_pools: Vec<_> = snapshot
        .relay
        .pools
        .iter()
        .filter(|pool| pool.enabled)
        .collect();
    if enabled_pools.is_empty() {
        return None;
    }
    if enabled_pools.iter().any(|pool| pool.connected > 0) {
        return Some(if zh {
            "中继已连接".to_owned()
        } else {
            "Relay connected".to_owned()
        });
    }
    if enabled_pools
        .iter()
        .any(|pool| matches!(pool.state.as_str(), "connecting" | "reconnecting"))
    {
        return Some(if zh {
            "正在连接中继…".to_owned()
        } else {
            "Connecting to relay…".to_owned()
        });
    }
    Some(if zh {
        "连不上中继".to_owned()
    } else {
        "Relay unreachable".to_owned()
    })
}

impl Workbench {
    pub(super) fn dispatch_tray_action(
        &mut self,
        action: TrayAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            TrayAction::Recreate => {
                #[cfg(windows)]
                self.live_settings.desktop.tray.mark_recreate();
            }
            TrayAction::Sound => {
                self.settings.notify_sound = !self.settings.notify_sound;
                self.sync_live_settings(cx);
            }
            _ => {
                #[cfg(windows)]
                super::windows::show_native_window(window);
                #[cfg(target_os = "linux")]
                super::linux::show_native_window(window);
                cx.activate(true);
                window.activate_window();
                match action {
                    TrayAction::Show => {}
                    TrayAction::TogglePanel => self.toggle_tray_panel(cx),
                    TrayAction::Quit => {
                        if self.can_quit_window(window, cx) {
                            window.remove_window();
                        }
                    }
                    TrayAction::NewSession => {
                        self.close_tray_panel(cx);
                        self.new_session(self.new_session_shortcut_project(), window, cx);
                    }
                    TrayAction::Settings => {
                        self.close_tray_panel(cx);
                        self.navigate(Page::Settings, window, cx);
                    }
                    TrayAction::CheckUpdates => {
                        self.close_tray_panel(cx);
                        self.settings.open_section(SectionId::Updates);
                        self.navigate(Page::Settings, window, cx);
                        self.check_desktop_update(cx);
                    }
                    TrayAction::Usage => {
                        self.close_tray_panel(cx);
                        self.navigate(Page::Usage, window, cx);
                    }
                    TrayAction::Routines => {
                        self.close_tray_panel(cx);
                        self.navigate(Page::Routines, window, cx);
                    }
                    TrayAction::Artifacts => {
                        self.close_tray_panel(cx);
                        self.navigate(Page::Artifacts, window, cx);
                    }
                    TrayAction::Marketplace => {
                        self.close_tray_panel(cx);
                        self.navigate(Page::Marketplace, window, cx);
                    }
                    TrayAction::Recreate | TrayAction::Sound => {}
                }
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_line_and_tooltip_cover_idle_running_and_waiting() {
        assert_eq!(format_state_line(0, 0, false), "No sessions running");
        assert_eq!(format_state_line(0, 0, true), "暂无运行中的会话");
        assert_eq!(format_state_line(2, 0, false), "2 running");
        assert_eq!(format_state_line(0, 1, true), "1 个等待审批");
        assert_eq!(format_state_line(2, 1, false), "2 running · 1 waiting");

        let idle = TraySummary::default();
        assert_eq!(idle.tooltip(), "Kettu");
        let active = TraySummary {
            running: 1,
            waiting: 2,
            ..TraySummary::default()
        };
        assert_eq!(active.tooltip(), "Kettu · 1 running · 2 waiting");
        assert!(active.tooltip().encode_utf16().count() < 128);
    }
}
