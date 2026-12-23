//! Live Remote Desktop hub view aligned with upstream `remote-desktop-hub.tsx`.
//! Shows active/paused keep-alive sessions with last-frame thumbnails and 5-minute countdown,
//! paired computers from `RemoteHub`, local host controls (`allowRemoteAgentAutomation` toggle
//! and one-click `Disconnect all` viewers), and recent control activity for this window session.
use std::time::Instant;

use gpui::{AnyElement, FontWeight, Hsla, ObjectFit, SharedString, div, prelude::*, px};
use gpui_component::scroll::ScrollableElement as _;
use serde_json::json;

use super::{
    hub_button,
    live::{
        DecodedFrame, RdActivityEntry, RdActivityStatus, RdHost, RdQuality, SelectedHostResolution,
        format_duration, format_remaining, resolve_selected_host, route_label,
        safe_service_error_label,
    },
};
use crate::{
    Page, Workbench,
    catalog::{MarketKindFilter, MarketSpace},
    host::live as host_live,
    market_live::LiveDetailTarget,
    pages::kit::{kettu_switch, pill_badge, status_dot},
    sharing_live::{self, SharingMode, SharingPhase, Snapshot as SharingSnapshot},
    ui::{SCROLLBAR_WIDTH, Theme, col, elevated_card_shadow, icon, row},
};

fn platform_label(platform: &str, t: Theme) -> &'static str {
    match platform {
        "darwin" => "macOS",
        "win32" => "Windows",
        "linux" => "Linux",
        _ => t.tr("Desktop", "桌面电脑"),
    }
}

fn platform_mark(platform: &str) -> &'static str {
    match platform {
        "darwin" => "AppleMark",
        "win32" => "WindowsMark",
        "linux" => "LinuxMark",
        _ => "ComputerIcon",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LocalSharingTone {
    Neutral,
    Warning,
    Success,
    Danger,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LocalSharingSummary {
    badge: SharedString,
    tone: LocalSharingTone,
    desc: SharedString,
}

fn local_sharing_reason(t: Theme, code: &str) -> &'static str {
    match code {
        "permissions_required"
        | "permission_denied"
        | "screen_recording_denied"
        | "accessibility_denied" => t.tr(
            "Allow screen recording and accessibility in system settings.",
            "缺少系统录屏或辅助功能权限，请在系统设置中授权后再试。",
        ),
        _ => sharing_live::safe_reason_message(t, code),
    }
}

fn summarize_local_sharing(
    snapshot: Option<&SharingSnapshot>,
    services_ready: bool,
    busy: bool,
    failed: bool,
    last_error: Option<&str>,
    t: Theme,
) -> LocalSharingSummary {
    let Some(snap) = snapshot else {
        if failed || last_error.is_some() {
            let desc = last_error
                .map(|code| local_sharing_reason(t, code))
                .unwrap_or_else(|| {
                    t.tr(
                        "Could not read local desktop sharing status.",
                        "无法读取本机桌面共享状态。",
                    )
                });
            return LocalSharingSummary {
                badge: t.tr("Failed", "状态异常").into(),
                tone: LocalSharingTone::Danger,
                desc: desc.into(),
            };
        }
        if !services_ready {
            return LocalSharingSummary {
                badge: t.tr("Unknown", "状态未知").into(),
                tone: LocalSharingTone::Neutral,
                desc: t
                    .tr(
                        "Local services are not ready yet.",
                        "本机服务尚未就绪，暂无法读取共享状态。",
                    )
                    .into(),
            };
        }
        return LocalSharingSummary {
            badge: if busy {
                t.tr("Checking…", "检查中…")
            } else {
                t.tr("Unknown", "状态未知")
            }
            .into(),
            tone: LocalSharingTone::Neutral,
            desc: t
                .tr(
                    "Checking local desktop sharing status…",
                    "正在读取本机桌面共享状态…",
                )
                .into(),
        };
    };

    match snap.state {
        SharingPhase::Off => {
            if !snap.supported {
                return LocalSharingSummary {
                    badge: t.tr("Unsupported", "不支持").into(),
                    tone: LocalSharingTone::Neutral,
                    desc: sharing_live::safe_reason_message(t, "unsupported").into(),
                };
            }
            let desc: SharedString = if let Some(reason) = snap.reason.as_deref() {
                local_sharing_reason(t, reason).into()
            } else if !snap.installed {
                t.tr(
                    "Component not installed. Manage local desktop sharing in Host settings.",
                    "组件尚未安装，请在主机设置中管理本机桌面共享。",
                )
                .into()
            } else if !snap.listening {
                t.tr(
                    "Off. In Remote control, enable direct access or connect a premium or private relay.",
                    "已关闭，请在「远程控制」中开启直连，或连接优质中继或自建中继。",
                )
                .into()
            } else {
                t.tr(
                    "Off for this session. Manage local desktop sharing in Host settings.",
                    "本次会话已关闭，可在主机设置中管理本机桌面共享。",
                )
                .into()
            };
            LocalSharingSummary {
                badge: t.tr("Off", "已关闭").into(),
                tone: LocalSharingTone::Neutral,
                desc,
            }
        }
        SharingPhase::Installing => {
            let badge: SharedString = match sharing_live::progress_percent(snap.progress) {
                Some(pct) => {
                    if t.zh {
                        format!("安装中 {pct}%").into()
                    } else {
                        format!("Installing {pct}%").into()
                    }
                }
                None => t.tr("Installing", "安装中").into(),
            };
            LocalSharingSummary {
                badge,
                tone: LocalSharingTone::Warning,
                desc: t
                    .tr(
                        "Installing the official Remote Desktop component…",
                        "正在安装官方签名的远程桌面组件…",
                    )
                    .into(),
            }
        }
        SharingPhase::Starting => LocalSharingSummary {
            badge: t.tr("Starting", "启动中").into(),
            tone: LocalSharingTone::Warning,
            desc: t
                .tr(
                    "Starting local desktop sharing for this session…",
                    "正在为本次会话启动本机桌面共享…",
                )
                .into(),
        },
        SharingPhase::Ready => LocalSharingSummary {
            badge: t.tr("Ready", "就绪").into(),
            tone: LocalSharingTone::Success,
            desc: if !snap.permissions_ready {
                local_sharing_reason(t, "permissions_required").into()
            } else {
                t.tr(
                    "Ready for paired computers to connect. Turns off automatically on exit.",
                    "已就绪，等待已配对电脑连接；退出后自动关闭。",
                )
                .into()
            },
        },
        SharingPhase::Sharing => {
            let badge: SharedString = if snap.viewer_count > 0 {
                if t.zh {
                    format!("共享中 · {}", snap.viewer_count).into()
                } else {
                    format!("Sharing · {}", snap.viewer_count).into()
                }
            } else {
                t.tr("Sharing", "共享中").into()
            };
            let desc: SharedString = if let Some(ctrl) = snap.controller.as_deref() {
                match snap.mode {
                    Some(SharingMode::Control) => {
                        if t.zh {
                            format!("{ctrl} 正在控制此电脑。").into()
                        } else {
                            format!("{ctrl} is controlling this computer.").into()
                        }
                    }
                    _ => {
                        if t.zh {
                            format!("{ctrl} 正在查看此电脑。").into()
                        } else {
                            format!("{ctrl} is viewing this computer.").into()
                        }
                    }
                }
            } else if snap.viewer_count > 0 {
                if t.zh {
                    format!("当前有 {} 台已配对电脑正在连接。", snap.viewer_count).into()
                } else if snap.viewer_count == 1 {
                    "1 paired computer connected.".into()
                } else {
                    format!("{} paired computers connected.", snap.viewer_count).into()
                }
            } else {
                t.tr(
                    "Local desktop sharing is active.",
                    "本机桌面共享正在进行中。",
                )
                .into()
            };
            LocalSharingSummary {
                badge,
                tone: LocalSharingTone::Success,
                desc,
            }
        }
        SharingPhase::Failed => {
            let desc = snap
                .reason
                .as_deref()
                .or(last_error)
                .map(|code| local_sharing_reason(t, code))
                .unwrap_or_else(|| {
                    t.tr(
                        "Local desktop sharing failed. Check Host settings and retry.",
                        "本机桌面共享启动失败，请前往主机设置检查并重试。",
                    )
                });
            LocalSharingSummary {
                badge: t.tr("Failed", "失败").into(),
                tone: LocalSharingTone::Danger,
                desc: desc.into(),
            }
        }
    }
}

fn sharing_tone_colors(tone: LocalSharingTone, t: Theme) -> (Hsla, Hsla) {
    match tone {
        LocalSharingTone::Neutral => (t.c("bg-subtle"), t.c("text-secondary")),
        LocalSharingTone::Warning => (t.c("warning-tint"), t.c("warning")),
        LocalSharingTone::Success => (t.c("success-tint"), t.c("success")),
        LocalSharingTone::Danger => (t.c("danger-tint"), t.c("danger")),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HostRowTone {
    Neutral,
    Warning,
    Success,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HostRowPresentation {
    can_connect: bool,
    is_primary_action: bool,
    badge_label: &'static str,
    badge_tone: HostRowTone,
    desc: SharedString,
    action_label: &'static str,
}

fn present_host_row(host: &RdHost, is_paused: bool, t: Theme) -> HostRowPresentation {
    let can_connect =
        is_paused || (host.online && (host.supports_data_lane || host.on_blocked_rd_relay));
    let (badge_label, badge_tone) = if is_paused {
        (t.tr("Paused", "已挂起"), HostRowTone::Success)
    } else if !host.online {
        (t.tr("Offline", "离线"), HostRowTone::Neutral)
    } else if host.on_blocked_rd_relay {
        if host.supports_p2p {
            (t.tr("Direct P2P", "需 P2P 直连"), HostRowTone::Warning)
        } else {
            (t.tr("Direct required", "需要直连"), HostRowTone::Warning)
        }
    } else if !host.supports_data_lane {
        (t.tr("Unavailable", "暂不可用"), HostRowTone::Neutral)
    } else {
        (t.tr("Ready", "就绪"), HostRowTone::Success)
    };

    let mut meta = vec![platform_label(&host.platform, t).to_owned()];
    if host.online {
        if let Some(via) = host.via.as_deref()
            && !via.is_empty()
        {
            meta.push(route_label(via, t).to_owned());
        }
        if host.on_blocked_rd_relay {
            meta.push(
                if host.supports_p2p {
                    t.tr("Video needs direct/P2P", "视频需直连或 P2P")
                } else {
                    t.tr(
                        "Relay blocks video · Use LAN or SSH",
                        "中继限视频 · 请用局域网或 SSH",
                    )
                }
                .to_owned(),
            );
        } else if !host.supports_data_lane {
            meta.push(t.tr("No video channel", "不支持视频通道").to_owned());
        } else if !host.version.is_empty() {
            meta.push(format!("v{}", host.version));
        }
    } else {
        let state_hint = match host.state.as_str() {
            "connecting" | "reconnecting" => t.tr("Connecting…", "正在连接…"),
            _ => t.tr("Offline", "离线"),
        };
        meta.push(state_hint.to_owned());
    }

    let action_label = if is_paused {
        t.tr("Resume", "恢复查看")
    } else if !host.online {
        t.tr("Offline", "离线")
    } else if !can_connect {
        t.tr("Unavailable", "不可用")
    } else if host.on_blocked_rd_relay {
        if host.supports_p2p {
            t.tr("Connect via P2P", "尝试 P2P 连接")
        } else {
            t.tr("Try direct", "尝试直连")
        }
    } else {
        t.tr("Connect", "连接")
    };

    HostRowPresentation {
        can_connect,
        is_primary_action: is_paused,
        badge_label,
        badge_tone,
        desc: meta.join(" · ").into(),
        action_label,
    }
}

struct PausedSessionCardData {
    host_id: String,
    host_name: String,
    route_kind: Option<String>,
    rtt_ms: Option<u32>,
    display_count: usize,
    active_display_index: usize,
    pause_expires_at: Option<Instant>,
    frame: Option<DecodedFrame>,
}

fn local_viewers_headline(snapshot: &SharingSnapshot, t: Theme) -> SharedString {
    if let Some(ctrl) = snapshot.controller.as_deref()
        && !ctrl.is_empty()
    {
        if t.zh {
            format!("{ctrl} 正在控制这台电脑").into()
        } else {
            format!("{ctrl} is controlling this computer").into()
        }
    } else if t.zh {
        format!("{} 台设备已连入", snapshot.viewer_count).into()
    } else if snapshot.viewer_count == 1 {
        "1 viewer connected".into()
    } else {
        format!("{} viewers connected", snapshot.viewer_count).into()
    }
}

fn paused_ring_dot(t: Theme) -> AnyElement {
    div()
        .flex_none()
        .w(px(7.0))
        .h(px(7.0))
        .rounded(px(999.0))
        .border_1()
        .border_color(t.c("success"))
        .into_any_element()
}

fn danger_action_button(
    id: impl Into<gpui::ElementId>,
    label: &'static str,
    disabled: bool,
    t: Theme,
) -> gpui::Stateful<gpui::Div> {
    row()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label)
        .flex_none()
        .h(px(28.0))
        .px(px(10.0))
        .gap(px(5.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(t.c("danger-border"))
        .bg(t.c("danger-tint"))
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("danger"))
        .when(disabled, |el| el.opacity(0.45))
        .when(!disabled, |el| {
            el.cursor_pointer().hover(|s| s.opacity(0.88))
        })
        .child(icon("StopCircleIcon", 13.0, t.c("danger")))
        .child(label)
}

fn host_row_tone_colors(tone: HostRowTone, t: Theme) -> (Hsla, Hsla) {
    match tone {
        HostRowTone::Neutral => (t.c("bg-subtle"), t.c("text-secondary")),
        HostRowTone::Warning => (t.c("warning-tint"), t.c("warning")),
        HostRowTone::Success => (t.c("success-tint"), t.c("success")),
    }
}

impl Workbench {
    pub(super) fn render_live_rd_hub(
        &mut self,
        width: f32,
        height: f32,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        self.ensure_rd_loaded(cx);
        self.load_live_sharing(cx);
        let is_remote_workspace = self.is_remote_workspace();
        if !is_remote_workspace {
            self.ensure_desktop_permissions(cx);
        }

        let t = self.theme;
        let now = Instant::now();
        let narrow = window.viewport_size().width <= px(780.0);
        let pad_x = if narrow { 16.0 } else { 36.0 };
        let pad_top = if narrow { 20.0 } else { 28.0 };
        let pad_bot = if narrow { 32.0 } else { 44.0 };

        let host_error = self.live.as_ref().and_then(|l| l.error.as_deref());
        let services_ready = self.services_ready();
        let loading = self.pages.remote_desktop.live.loading;
        let loaded = self.pages.remote_desktop.live.loaded;
        let list_error = self.pages.remote_desktop.live.list_error.clone();
        let selected_host_id = self.pages.remote_desktop.live.selected_host_id.clone();

        let paused_cards: Vec<PausedSessionCardData> = self
            .pages
            .remote_desktop
            .live
            .paused_sessions
            .iter()
            .map(|s| PausedSessionCardData {
                host_id: s.host_id.clone(),
                host_name: s.host_name.clone(),
                route_kind: s.route_kind.clone(),
                rtt_ms: s.stats.rtt_ms,
                display_count: s.displays.len(),
                active_display_index: s.active_display_index,
                pause_expires_at: s.pause_expires_at,
                frame: s.frame.clone(),
            })
            .collect();
        let recent_activity: Vec<RdActivityEntry> =
            self.pages.remote_desktop.live.recent_activity.clone();

        let mut hosts = self.pages.remote_desktop.live.hosts.clone();
        hosts.sort_by(|a, b| {
            b.online
                .cmp(&a.online)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });

        let selected_banner: Option<AnyElement> = match resolve_selected_host(
            selected_host_id.as_deref(),
            loaded,
            &hosts,
        ) {
            Some(SelectedHostResolution::KnownOffline(host)) => {
                let text: SharedString = if t.zh {
                    format!("已选中的电脑「{}」当前已离线，上线后可手动点击连接。", host.name)
                } else {
                    format!(
                        "Selected computer \"{}\" is currently offline. Connect manually once it comes online.",
                        host.name
                    )
                }
                .into();
                Some(
                    row()
                        .w_full()
                        .px(px(12.0))
                        .py(px(9.0))
                        .gap(px(8.0))
                        .rounded(px(10.0))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .bg(t.c("warning-tint"))
                        .child(icon("Alert02Icon", 15.0, t.c("warning")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.0))
                                .text_color(t.c("warning"))
                                .child(text),
                        )
                        .into_any_element(),
                )
            }
            Some(SelectedHostResolution::Unknown) => Some(
                row()
                    .w_full()
                    .px(px(12.0))
                    .py(px(9.0))
                    .gap(px(8.0))
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-subtle"))
                    .child(icon("InformationCircleIcon", 15.0, t.c("text-secondary")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.0))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr(
                                "The requested computer is not currently in the paired list or is offline.",
                                "请求的电脑当前不在已配对列表中或已离线。",
                            )),
                    )
                    .into_any_element(),
            ),
            _ => None,
        };

        let hero = row()
            .items_start()
            .justify_between()
            .gap(px(16.0))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(20.0))
                            .line_height(px(28.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Remote Desktop", "远程桌面")),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui))
                            .line_height(px(t.ui * 1.4))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr(
                                "Manage paired remote desktops, suspended keep-alive sessions, and host access.",
                                "统一管理已配对电脑的远程画面、后台挂起保活会话与本机被控状态。",
                            )),
                    ),
            )
            .child(
                row()
                    .flex_none()
                    .gap(px(8.0))
                    .child(
                        hub_button(
                            "rd-live-refresh-btn",
                            "ArrowReloadHorizontalIcon",
                            t.tr("Refresh", "刷新状态"),
                            false,
                            t,
                        )
                        .when(!services_ready || loading, |d| d.opacity(0.55))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.services_ready() && !this.pages.remote_desktop.live.loading {
                                this.rd_request_list(true, cx);
                            }
                            if !this.is_remote_workspace() {
                                this.refresh_live_sharing(cx);
                            }
                        })),
                    )
                    .child(
                        hub_button(
                            "rd-live-add-top-btn",
                            "Add01Icon",
                            t.tr("Add computer", "添加电脑"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_host_settings(window, cx);
                        })),
                    ),
            );

        let computers_body: AnyElement = if let Some(reason) = host_error {
            col()
                .items_center()
                .justify_center()
                .w_full()
                .px(px(24.0))
                .py(px(28.0))
                .gap(px(10.0))
                .rounded(px(12.0))
                .border_1()
                .border_color(t.c("border-default"))
                .bg(t.c("bg-surface"))
                .child(
                    row()
                        .justify_center()
                        .w(px(36.0))
                        .h(px(36.0))
                        .rounded(px(10.0))
                        .bg(t.c("danger-tint"))
                        .child(icon("Alert02Icon", 18.0, t.c("danger"))),
                )
                .child(
                    div()
                        .text_size(px(t.ui))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-primary"))
                        .child(t.tr("Local services unavailable", "本机服务不可用")),
                )
                .child(
                    div()
                        .max_w(px(420.0))
                        .text_size(px(12.0))
                        .text_color(t.c("text-secondary"))
                        .text_center()
                        .child(host_live::label(reason, t)),
                )
                .into_any_element()
        } else if let Some(err_code) = list_error.as_deref()
            && hosts.is_empty()
        {
            col()
                .items_center()
                .justify_center()
                .w_full()
                .px(px(24.0))
                .py(px(28.0))
                .gap(px(10.0))
                .rounded(px(12.0))
                .border_1()
                .border_color(t.c("border-default"))
                .bg(t.c("bg-surface"))
                .child(
                    row()
                        .justify_center()
                        .w(px(36.0))
                        .h(px(36.0))
                        .rounded(px(10.0))
                        .bg(t.c("warning-tint"))
                        .child(icon("Alert02Icon", 18.0, t.c("warning"))),
                )
                .child(
                    div()
                        .text_size(px(t.ui))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-primary"))
                        .child(t.tr("Could not load paired computers", "无法加载已配对电脑")),
                )
                .child(
                    div()
                        .max_w(px(420.0))
                        .text_size(px(12.0))
                        .text_color(t.c("text-secondary"))
                        .text_center()
                        .child(safe_service_error_label(err_code, t)),
                )
                .child(
                    hub_button(
                        "rd-live-retry-list",
                        "ArrowReloadHorizontalIcon",
                        t.tr("Retry", "重试"),
                        true,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.rd_request_list(true, cx);
                    })),
                )
                .into_any_element()
        } else if (!services_ready || loading) && !loaded {
            let mut card = col()
                .rounded(px(12.0))
                .border_1()
                .border_color(t.c("border-default"))
                .bg(t.c("bg-surface"))
                .overflow_hidden();
            for i in 0..2 {
                card = card.child(
                    row()
                        .px(px(14.0))
                        .py(px(12.0))
                        .gap(px(12.0))
                        .when(i > 0, |r| r.border_t_1().border_color(t.c("border-subtle")))
                        .child(
                            div()
                                .w(px(32.0))
                                .h(px(32.0))
                                .rounded(px(8.0))
                                .bg(t.c("bg-subtle")),
                        )
                        .child(
                            col()
                                .flex_1()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .w(px(140.0))
                                        .h(px(12.0))
                                        .rounded(px(4.0))
                                        .bg(t.c("bg-subtle")),
                                )
                                .child(
                                    div()
                                        .w(px(220.0))
                                        .h(px(10.0))
                                        .rounded(px(4.0))
                                        .bg(t.c("bg-subtle")),
                                ),
                        ),
                );
            }
            card.into_any_element()
        } else if hosts.is_empty() {
            col()
                .items_center()
                .justify_center()
                .w_full()
                .px(px(24.0))
                .py(px(32.0))
                .gap(px(10.0))
                .rounded(px(12.0))
                .border_1()
                .border_color(t.c("border-default"))
                .bg(t.c("bg-surface"))
                .child(
                    row()
                        .justify_center()
                        .w(px(38.0))
                        .h(px(38.0))
                        .rounded(px(12.0))
                        .bg(t.c("bg-subtle"))
                        .child(icon("ComputerIcon", 18.0, t.c("text-secondary"))),
                )
                .child(
                    div()
                        .text_size(px(t.ui))
                        .line_height(px(t.ui * 1.4))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-primary"))
                        .text_center()
                        .child(t.tr("No paired desktop computers yet", "还没有已配对的桌面电脑")),
                )
                .child(
                    div()
                        .max_w(px(420.0))
                        .text_size(px(12.0))
                        .line_height(px(12.0 * 1.4))
                        .text_color(t.c("text-secondary"))
                        .text_center()
                        .child(t.tr(
                            "Pair another Mac or Windows computer with the Remote Desktop plugin installed to view and control it from here.",
                            "添加另一台安装了远程桌面插件的 Mac 或 Windows 电脑后，即可在这里统一连接与管理。",
                        )),
                )
                .child(
                    hub_button(
                        "rd-live-empty-add-computer",
                        "Add01Icon",
                        t.tr("Add computer", "添加电脑"),
                        true,
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_host_settings(window, cx);
                    })),
                )
                .into_any_element()
        } else {
            let mut card = col()
                .rounded(px(12.0))
                .border_1()
                .border_color(t.c("border-default"))
                .bg(t.c("bg-surface"))
                .overflow_hidden();
            for (idx, host) in hosts.iter().enumerate() {
                let is_selected = selected_host_id.as_deref() == Some(host.id.as_str());
                let is_paused = paused_cards.iter().any(|p| p.host_id == host.id);
                card =
                    card.child(self.render_live_host_row(idx, host, is_selected, is_paused, t, cx));
            }
            card.into_any_element()
        };

        let list_error_banner: Option<AnyElement> = list_error
            .as_deref()
            .filter(|_| !hosts.is_empty())
            .map(|err_code| {
                row()
                    .w_full()
                    .px(px(12.0))
                    .py(px(9.0))
                    .gap(px(8.0))
                    .justify_between()
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("warning-tint"))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(8.0))
                            .child(icon("Alert02Icon", 15.0, t.c("warning")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(12.0))
                                    .text_color(t.c("warning"))
                                    .child(safe_service_error_label(err_code, t)),
                            ),
                    )
                    .child(
                        hub_button(
                            "rd-live-banner-retry-list",
                            "ArrowReloadHorizontalIcon",
                            t.tr("Retry", "重试"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.rd_request_list(true, cx);
                        })),
                    )
                    .into_any_element()
            });

        let computers_section = col()
            .gap(px(10.0))
            .child(
                row()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .line_height(px(12.0 * 1.4))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-secondary"))
                            .child(t.tr("Paired computers", "已配对电脑")),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .line_height(px(12.0 * 1.4))
                            .text_color(t.c("text-tertiary"))
                            .child(hosts.len().to_string()),
                    ),
            )
            .when_some(list_error_banner, |el, banner| el.child(banner))
            .child(computers_body)
            .when_some(selected_banner, |el, banner| el.child(banner));

        // Section 1: Active and suspended keep-alive sessions (shown only when non-empty).
        let active_sessions_section: Option<AnyElement> = (!paused_cards.is_empty()).then(|| {
            let mut grid = col().w_full().gap(px(12.0));
            if narrow {
                for (idx, session) in paused_cards.iter().enumerate() {
                    grid = grid.child(self.render_paused_session_card(idx, session, now, t, cx));
                }
            } else {
                for (chunk_idx, pair) in paused_cards.chunks(2).enumerate() {
                    let mut pair_row = row().w_full().items_stretch().gap(px(12.0));
                    for (offset, session) in pair.iter().enumerate() {
                        pair_row = pair_row.child(div().flex_1().min_w_0().child(
                            self.render_paused_session_card(chunk_idx * 2 + offset, session, now, t, cx),
                        ));
                    }
                    if pair.len() == 1 {
                        pair_row = pair_row.child(div().flex_1().min_w_0());
                    }
                    grid = grid.child(pair_row);
                }
            }

            col()
                .gap(px(10.0))
                .child(
                    row()
                        .justify_between()
                        .flex_wrap()
                        .gap(px(8.0))
                        .child(
                            row()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .line_height(px(12.0 * 1.4))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.c("text-secondary"))
                                        .child(t.tr("Active and suspended", "正在进行与挂起保活")),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .line_height(px(12.0 * 1.4))
                                        .text_color(t.c("text-tertiary"))
                                        .child(paused_cards.len().to_string()),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .line_height(px(11.0 * 1.4))
                                .text_color(t.c("text-tertiary"))
                                .child(t.tr(
                                    "Leaving the viewer pauses video (0 KB/s) and keeps the connection alive for 5 minutes",
                                    "离开查看器自动暂停推流（0 KB/s），5 分钟空闲后自动断开",
                                )),
                        ),
                )
                .child(grid)
                .into_any_element()
        });

        // Section 3: This computer (local host controls: plugin status, remote agent automation
        // toggle, and one-click disconnect all incoming viewers).
        let this_computer_section: Option<AnyElement> = (!is_remote_workspace).then(|| {
            let sharing_snapshot = self.live_sharing.snapshot.clone();
            let sharing_busy = self.live_sharing.is_busy();
            let sharing_disconnecting = self.live_sharing.is_disconnecting();
            let sharing_stopping = self.live_sharing.is_stopping();
            let sharing_error = self.live_sharing.last_error.clone();
            let local_sharing = summarize_local_sharing(
                sharing_snapshot.as_ref(),
                services_ready,
                sharing_busy,
                self.live_sharing.failed,
                sharing_error.as_deref(),
                t,
            );
            let (sharing_bg, sharing_fg) = sharing_tone_colors(local_sharing.tone, t);
            let local_installed = sharing_snapshot.as_ref().is_some_and(|s| s.installed);

            let auto_on = self.settings.computer_use_remote_agent;
            let prefs_loaded = self.live_settings.preferences.permissions.is_some();
            let prefs_busy = self.live_settings.preferences.permission_request.is_some();
            let prefs_failed = self.live_settings.preferences.permission_failed;
            let can_toggle_auto = services_ready && prefs_loaded && !prefs_busy;
            let automation_label = t.tr(
                "Allow paired computers’ Agents to automate this computer",
                "允许已配对电脑的 Agent 自动化操作这台电脑",
            );

            let mut local_card = col()
                .rounded(px(12.0))
                .border_1()
                .border_color(t.c("border-default"))
                .bg(t.c("bg-surface"))
                .overflow_hidden()
                .child(
                    row()
                        .id("rd-live-plugin-row")
                        .justify_between()
                        .px(px(14.0))
                        .py(px(11.0))
                        .gap(px(12.0))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.is_remote_workspace() {
                                return;
                            }
                            this.navigate(Page::Marketplace, window, cx);
                            this.ensure_live_market_loaded(cx);
                            this.live_market.space = Some(MarketSpace::Discover);
                            this.live_market.discover_kind = Some(MarketKindFilter::Plugins);
                            this.open_live_market_detail(LiveDetailTarget::RemoteDesktop, cx);
                            cx.notify();
                        }))
                        .child(
                            row()
                                .flex_1()
                                .min_w_0()
                                .gap(px(12.0))
                                .child(
                                    row()
                                        .flex_none()
                                        .justify_center()
                                        .w(px(32.0))
                                        .h(px(32.0))
                                        .rounded(px(8.0))
                                        .border_1()
                                        .border_color(t.c("border-subtle"))
                                        .bg(t.c("bg-subtle"))
                                        .child(icon("ComputerIcon", 15.0, t.c("text-primary"))),
                                )
                                .child(
                                    col()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(2.0))
                                        .child(
                                            row()
                                                .min_w_0()
                                                .gap(px(7.0))
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_size(px(t.ui))
                                                        .line_height(px(t.ui * 1.4))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(t.c("text-primary"))
                                                        .child(t.tr(
                                                            "Remote Desktop plugin and host access",
                                                            "远程桌面插件与被控状态",
                                                        )),
                                                )
                                                .child(
                                                    pill_badge(
                                                        local_sharing.badge,
                                                        sharing_bg,
                                                        sharing_fg,
                                                    )
                                                    .text_size(px(11.5)),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(11.0))
                                                .line_height(px(11.0 * 1.4))
                                                .text_color(t.c("text-secondary"))
                                                .child(local_sharing.desc),
                                        ),
                                ),
                        )
                        .child(
                            row()
                                .flex_none()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.c("text-secondary"))
                                        .child(if local_installed {
                                            t.tr("Manage ›", "管理插件 ›")
                                        } else {
                                            t.tr("Install ›", "安装插件 ›")
                                        }),
                                )
                                .child(
                                    row()
                                        .id("rd-live-manage-sharing")
                                        .flex_none()
                                        .h(px(26.0))
                                        .px(px(10.0))
                                        .rounded(px(6.0))
                                        .cursor_pointer()
                                        .bg(t.c("shell-card"))
                                        .shadow(elevated_card_shadow(t, t.c("border-subtle")))
                                        .hover(|s| {
                                            s.shadow(elevated_card_shadow(
                                                t,
                                                t.c("border-default"),
                                            ))
                                        })
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-primary"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.open_host_settings(window, cx);
                                        }))
                                        .child(t.tr("Manage sharing", "管理共享")),
                                ),
                        ),
                )
                .child(
                    row()
                        .justify_between()
                        .px(px(14.0))
                        .py(px(11.0))
                        .gap(px(12.0))
                        .border_t_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            row()
                                .flex_1()
                                .min_w_0()
                                .gap(px(12.0))
                                .child(
                                    row()
                                        .flex_none()
                                        .justify_center()
                                        .w(px(32.0))
                                        .h(px(32.0))
                                        .rounded(px(8.0))
                                        .border_1()
                                        .border_color(t.c("border-subtle"))
                                        .bg(t.c("bg-subtle"))
                                        .child(icon("Cursor02Icon", 15.0, t.c("text-primary"))),
                                )
                                .child(
                                    col()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(2.0))
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(t.ui))
                                                .line_height(px(t.ui * 1.4))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("text-primary"))
                                                .child(automation_label),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(11.0))
                                                .line_height(px(11.0 * 1.4))
                                                .text_color(t.c("text-secondary"))
                                                .child(t.tr(
                                                    "Off by default and changeable only on this computer. Lets local Agents on paired computers call Computer use here with blocked apps and top-bar notice enforced.",
                                                    "开启后，已配对电脑上的本地 Agent 可跨机调用这台电脑的 Computer use；操控期间屏幕顶部提醒条始终常驻。该开关仅可在这台电脑本地修改。",
                                                )),
                                        ),
                                ),
                        )
                        .child(
                            row()
                                .flex_none()
                                .gap(px(8.0))
                                .when(prefs_failed && !prefs_busy, |el| {
                                    el.child(
                                        hub_button(
                                            "rd-live-retry-remote-cua",
                                            "ArrowReloadHorizontalIcon",
                                            t.tr("Retry", "重试"),
                                            false,
                                            t,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.live_settings.preferences.permission_failed =
                                                false;
                                            this.ensure_desktop_permissions(cx);
                                        })),
                                    )
                                })
                                .child(
                                    kettu_switch(
                                        "rd-live-allow-remote-cua",
                                        auto_on,
                                        window.scale_factor(),
                                        t,
                                    )
                                    .aria_label(automation_label)
                                    .when(!can_toggle_auto, |el| el.opacity(0.45))
                                    .when(can_toggle_auto, |el| {
                                        el.on_click(cx.listener(move |this, _, _, cx| {
                                            let next = !this.settings.computer_use_remote_agent;
                                            this.request_permission_change(
                                                json!({
                                                    "action": "setDesktopPermission",
                                                    "field": "allowRemoteAgentAutomation",
                                                    "value": next,
                                                    "confirmed": next,
                                                }),
                                                cx,
                                            );
                                        }))
                                    }),
                                ),
                        ),
                );

            if let Some(snap) = sharing_snapshot.as_ref()
                && snap.viewer_count > 0
            {
                let headline = local_viewers_headline(snap, t);
                let busy_disconnect = sharing_disconnecting || sharing_stopping;
                local_card = local_card.child(
                    row()
                        .justify_between()
                        .px(px(14.0))
                        .py(px(11.0))
                        .gap(px(12.0))
                        .border_t_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            row()
                                .flex_1()
                                .min_w_0()
                                .gap(px(10.0))
                                .child(status_dot(t.c("success"), 6.5))
                                .child(
                                    col()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(2.0))
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(t.ui))
                                                .line_height(px(t.ui * 1.4))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("text-primary"))
                                                .child(headline),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(11.0))
                                                .line_height(px(11.0 * 1.4))
                                                .text_color(t.c("text-secondary"))
                                                .child(t.tr(
                                                    "The top-of-screen indicator bar stays visible while any device is connected.",
                                                    "只要有设备处于连接状态，屏幕顶部始终显示防静默窥屏提醒条。",
                                                )),
                                        ),
                                ),
                        )
                        .child(
                            danger_action_button(
                                "rd-live-disconnect-all",
                                t.tr("Disconnect all", "断开全部"),
                                busy_disconnect,
                                t,
                            )
                            .when(!busy_disconnect, |btn| {
                                btn.on_click(cx.listener(|this, _, _, cx| {
                                    this.disconnect_all_live_sharing_viewers(cx);
                                }))
                            }),
                        ),
                );
            }

            let sharing_err_banner: Option<AnyElement> =
                sharing_error.as_deref().filter(|_| sharing_snapshot.is_some()).map(|code| {
                    row()
                        .w_full()
                        .px(px(12.0))
                        .py(px(9.0))
                        .gap(px(8.0))
                        .justify_between()
                        .rounded(px(10.0))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .bg(t.c("warning-tint"))
                        .child(
                            row()
                                .flex_1()
                                .min_w_0()
                                .gap(px(8.0))
                                .child(icon("Alert02Icon", 15.0, t.c("warning")))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(12.0))
                                        .text_color(t.c("warning"))
                                        .child(local_sharing_reason(t, code)),
                                ),
                        )
                        .child(
                            hub_button(
                                "rd-live-dismiss-sharing-err",
                                "Cancel01Icon",
                                t.tr("Dismiss", "关闭"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dismiss_sharing_error(cx);
                            })),
                        )
                        .into_any_element()
                });

            col()
                .gap(px(10.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .line_height(px(12.0 * 1.4))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-secondary"))
                        .child(t.tr("This computer", "这台电脑")),
                )
                .when_some(sharing_err_banner, |el, b| el.child(b))
                .child(local_card)
                .into_any_element()
        });

        // Section 4: Recent control activity (shown only when non-empty).
        let recent_activity_section: Option<AnyElement> =
            (!recent_activity.is_empty()).then(|| {
                let mut list = col()
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .bg(t.c("bg-surface"))
                    .overflow_hidden();
                for (idx, item) in recent_activity.iter().enumerate() {
                    let dot: AnyElement = match item.status {
                        RdActivityStatus::Live => {
                            status_dot(t.c("success"), 6.5).into_any_element()
                        }
                        RdActivityStatus::Paused => paused_ring_dot(t),
                        RdActivityStatus::Closed => {
                            status_dot(t.c("text-tertiary"), 6.5).into_any_element()
                        }
                    };
                    let mut suffix = String::new();
                    if let Some(route) = item.route_kind.as_deref()
                        && !route.is_empty()
                    {
                        suffix.push_str(" · ");
                        suffix.push_str(route_label(route, t));
                    }
                    suffix.push_str(" · ");
                    suffix.push_str(match item.status {
                        RdActivityStatus::Live => t.tr("Live", "连接中"),
                        RdActivityStatus::Paused => t.tr("Paused", "已挂起"),
                        RdActivityStatus::Closed => {
                            if item.close_reason.as_deref() == Some("idle_timeout") {
                                t.tr("Timed out", "空闲超时断开")
                            } else {
                                t.tr("Disconnected", "已断开")
                            }
                        }
                    });
                    let dur = format_duration(item.started_at, item.ended_at, now);
                    list = list.child(
                        row()
                            .id(("rd-activity-row", idx))
                            .justify_between()
                            .px(px(14.0))
                            .py(px(10.0))
                            .gap(px(12.0))
                            .when(idx > 0, |r| {
                                r.border_t_1().border_color(t.c("border-subtle"))
                            })
                            .child(
                                row().flex_1().min_w_0().gap(px(10.0)).child(dot).child(
                                    row()
                                        .flex_1()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .flex_none()
                                                .text_size(px(12.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("text-primary"))
                                                .child(item.host_name.clone()),
                                        )
                                        .child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .text_size(px(12.0))
                                                .text_color(t.c("text-secondary"))
                                                .child(suffix),
                                        ),
                                ),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.0))
                                    .text_color(t.c("text-tertiary"))
                                    .child(dur),
                            ),
                    );
                }

                col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .line_height(px(12.0 * 1.4))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-secondary"))
                            .child(t.tr("Recent activity", "近期连接记录")),
                    )
                    .child(list)
                    .into_any_element()
            });

        div()
            .id("rd-live-hub-scroll")
            .w(px(width.max(0.0)))
            .h(px(height.max(0.0)))
            .bg(t.c("bg-app"))
            .overflow_y_scrollbar()
            .pl(px(pad_x))
            .pr(px(pad_x + SCROLLBAR_WIDTH))
            .pt(px(pad_top))
            .pb(px(pad_bot))
            .child(
                col()
                    .w_full()
                    .max_w(px(960.0))
                    .mx_auto()
                    .gap(px(24.0))
                    .child(hero)
                    .when_some(active_sessions_section, |el, sec| el.child(sec))
                    .child(computers_section)
                    .when_some(this_computer_section, |el, sec| el.child(sec))
                    .when_some(recent_activity_section, |el, sec| el.child(sec)),
            )
            .into_any_element()
    }

    fn render_paused_session_card(
        &self,
        idx: usize,
        session: &PausedSessionCardData,
        now: Instant,
        t: Theme,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let remaining = format_remaining(session.pause_expires_at, now);
        let countdown_label: SharedString = if t.zh {
            format!("已挂起保活 · 剩 {remaining}").into()
        } else {
            format!("Paused · {remaining} left").into()
        };
        let route_pill = session
            .route_kind
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|r| route_label(r, t));
        let mut details = Vec::new();
        if let Some(rtt) = session.rtt_ms {
            details.push(format!("{rtt} ms"));
        }
        if session.display_count > 0 {
            let disp_num = session.active_display_index + 1;
            if t.zh {
                details.push(format!("显示器 {disp_num}"));
            } else {
                details.push(format!("Display {disp_num}"));
            }
        }
        details.push(
            t.tr(
                "Video paused, connection kept alive",
                "视频已暂停，通道保持",
            )
            .to_owned(),
        );

        let resume_host_id = session.host_id.clone();
        let resume_host_name = session.host_name.clone();
        let disc_host_id = session.host_id.clone();

        let thumb = div()
            .relative()
            .w_full()
            .h(px(132.0))
            .bg(t.c("bg-subtle"))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .when_some(session.frame.as_ref(), |el, frame| {
                el.child(
                    gpui::img(frame.image.clone())
                        .size_full()
                        .object_fit(ObjectFit::Cover),
                )
            })
            .when(session.frame.is_none(), |el| {
                el.child(
                    col()
                        .items_center()
                        .gap(px(6.0))
                        .child(icon("ComputerIcon", 22.0, t.c("text-tertiary")))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(t.c("text-tertiary"))
                                .child(session.host_name.clone()),
                        ),
                )
            })
            .child(
                row()
                    .absolute()
                    .left(px(10.0))
                    .bottom(px(9.0))
                    .h(px(22.0))
                    .px(px(8.0))
                    .gap(px(6.0))
                    .rounded(px(999.0))
                    .bg(t.c("hud-bg"))
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("hud-ink"))
                    .child(paused_ring_dot(t))
                    .child(countdown_label),
            );

        col()
            .id(("rd-paused-card", idx))
            .w_full()
            .rounded(px(12.0))
            .border_1()
            .border_color(t.c("border-default"))
            .bg(t.c("bg-surface"))
            .overflow_hidden()
            .child(thumb)
            .child(
                col()
                    .px(px(14.0))
                    .py(px(12.0))
                    .gap(px(10.0))
                    .child(
                        col()
                            .gap(px(3.0))
                            .min_w_0()
                            .child(
                                row()
                                    .min_w_0()
                                    .gap(px(7.0))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(t.ui))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.c("text-primary"))
                                            .child(session.host_name.clone()),
                                    )
                                    .when_some(route_pill, |el, label| {
                                        el.child(
                                            pill_badge(label, t.c("success-tint"), t.c("success"))
                                                .text_size(px(11.0)),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(11.0))
                                    .text_color(t.c("text-secondary"))
                                    .child(details.join(" · ")),
                            ),
                    )
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                row()
                                    .id(("rd-paused-resume", idx))
                                    .role(gpui::Role::Button)
                                    .flex_none()
                                    .h(px(28.0))
                                    .px(px(12.0))
                                    .rounded(px(6.0))
                                    .cursor_pointer()
                                    .bg(t.c("primary-from"))
                                    .hover(|s| s.bg(t.c("primary-hover-from")))
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("primary-foreground"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.rd_resume_or_open_host(
                                            resume_host_id.clone(),
                                            resume_host_name.clone(),
                                            RdQuality::Auto,
                                            false,
                                            cx,
                                        );
                                    }))
                                    .child(t.tr("Resume", "恢复查看")),
                            )
                            .child(
                                danger_action_button(
                                    ("rd-paused-disconnect", idx),
                                    t.tr("Disconnect", "断开"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.rd_disconnect_paused_host(
                                            &disc_host_id,
                                            "host_disconnected",
                                            cx,
                                        );
                                    },
                                )),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_live_host_row(
        &self,
        idx: usize,
        host: &RdHost,
        selected: bool,
        is_paused: bool,
        t: Theme,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let pres = present_host_row(host, is_paused, t);
        let can_connect = pres.can_connect;
        let is_primary = pres.is_primary_action;
        let (badge_bg, badge_fg) = host_row_tone_colors(pres.badge_tone, t);
        let badge = Some((pres.badge_label, badge_bg, badge_fg));
        let desc = pres.desc;
        let action_label = pres.action_label;

        let host_id = host.id.clone();
        let host_name = host.name.clone();
        let host_id_btn = host.id.clone();
        let host_name_btn = host.name.clone();

        row()
            .id(("rd-host-row", idx))
            .justify_between()
            .px(px(14.0))
            .py(px(11.0))
            .gap(px(12.0))
            .when(idx > 0, |r| {
                r.border_t_1().border_color(t.c("border-subtle"))
            })
            .when(selected, |r| r.bg(t.c("bg-selected")))
            .when(!host.online && !selected && !is_paused, |r| r.opacity(0.6))
            .when(can_connect, |r| {
                r.cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.rd_resume_or_open_host(
                            host_id.clone(),
                            host_name.clone(),
                            RdQuality::Auto,
                            false,
                            cx,
                        );
                    }))
            })
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .gap(px(12.0))
                    .child(
                        row()
                            .flex_none()
                            .justify_center()
                            .w(px(32.0))
                            .h(px(32.0))
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(t.c("border-subtle"))
                            .bg(t.c("bg-subtle"))
                            .child(icon(
                                platform_mark(&host.platform),
                                15.0,
                                t.c("text-primary"),
                            )),
                    )
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.0))
                            .child(
                                row()
                                    .min_w_0()
                                    .gap(px(7.0))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(t.ui))
                                            .line_height(px(t.ui * 1.4))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-primary"))
                                            .child(host.name.clone()),
                                    )
                                    .when_some(badge, |el, (label, bg, fg)| {
                                        el.child(pill_badge(label, bg, fg).text_size(px(11.5)))
                                    }),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(11.0))
                                    .line_height(px(11.0 * 1.4))
                                    .text_color(t.c("text-secondary"))
                                    .child(desc),
                            ),
                    ),
            )
            .child(
                row()
                    .id(("rd-host-connect", idx))
                    .flex_none()
                    .h(px(26.0))
                    .px(px(10.0))
                    .rounded(px(6.0))
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if is_primary {
                        t.c("primary-foreground")
                    } else if can_connect {
                        t.c("text-primary")
                    } else {
                        t.c("text-tertiary")
                    })
                    .bg(if is_primary {
                        t.c("primary-from")
                    } else if can_connect {
                        t.c("shell-card")
                    } else {
                        t.c("bg-subtle")
                    })
                    .when(can_connect, |btn| {
                        btn.cursor_pointer()
                            .when(is_primary, |b| b.hover(|s| s.bg(t.c("primary-hover-from"))))
                            .when(!is_primary, |b| {
                                b.shadow(elevated_card_shadow(t, t.c("border-subtle")))
                                    .hover(|s| {
                                        s.shadow(elevated_card_shadow(t, t.c("border-default")))
                                    })
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.rd_resume_or_open_host(
                                    host_id_btn.clone(),
                                    host_name_btn.clone(),
                                    RdQuality::Auto,
                                    false,
                                    cx,
                                );
                            }))
                    })
                    .child(action_label),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_theme(zh: bool) -> Theme {
        Theme {
            dark: false,
            zh,
            ui: 13.0,
            prose: 14.0,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }

    fn base_snapshot(state: SharingPhase) -> SharingSnapshot {
        SharingSnapshot {
            revision: 1,
            supported: true,
            listening: true,
            installed: true,
            enabled: matches!(state, SharingPhase::Ready | SharingPhase::Sharing),
            permissions_ready: true,
            viewer_count: 0,
            controller: None,
            mode: None,
            state,
            progress: None,
            reason: None,
        }
    }

    #[test]
    fn summarizes_all_local_sharing_states_read_only() {
        let en = test_theme(false);

        // Unknown / checking / failed before snapshot arrives.
        assert_eq!(
            summarize_local_sharing(None, false, false, false, None, en).tone,
            LocalSharingTone::Neutral
        );
        assert_eq!(
            summarize_local_sharing(None, true, true, false, None, en).badge,
            SharedString::from("Checking…")
        );
        assert_eq!(
            summarize_local_sharing(None, true, false, true, Some("start_failed"), en).tone,
            LocalSharingTone::Danger
        );

        // Off, installing (with progress), starting, ready, sharing, failed.
        assert_eq!(
            summarize_local_sharing(
                Some(&base_snapshot(SharingPhase::Off)),
                true,
                false,
                false,
                None,
                en
            )
            .badge,
            SharedString::from("Off")
        );
        let mut installing = base_snapshot(SharingPhase::Installing);
        installing.progress = Some(0.42);
        assert_eq!(
            summarize_local_sharing(Some(&installing), true, false, false, None, en).badge,
            SharedString::from("Installing 42%")
        );
        assert_eq!(
            summarize_local_sharing(
                Some(&base_snapshot(SharingPhase::Starting)),
                true,
                false,
                false,
                None,
                en
            )
            .badge,
            SharedString::from("Starting")
        );
        assert_eq!(
            summarize_local_sharing(
                Some(&base_snapshot(SharingPhase::Ready)),
                true,
                false,
                false,
                None,
                en
            )
            .tone,
            LocalSharingTone::Success
        );
        let mut sharing = base_snapshot(SharingPhase::Sharing);
        sharing.viewer_count = 1;
        sharing.controller = Some("Studio Mac".to_owned());
        sharing.mode = Some(SharingMode::Control);
        let summary = summarize_local_sharing(Some(&sharing), true, false, false, None, en);
        assert_eq!(summary.badge, SharedString::from("Sharing · 1"));
        assert!(summary.desc.contains("Studio Mac"));
        assert_eq!(
            summarize_local_sharing(
                Some(&base_snapshot(SharingPhase::Failed)),
                true,
                false,
                false,
                None,
                en
            )
            .tone,
            LocalSharingTone::Danger
        );
    }

    #[test]
    fn restricted_relay_without_p2p_guides_direct_lan_or_ssh_without_promising_p2p() {
        let en = test_theme(false);
        let zh = test_theme(true);

        let blocked_no_p2p = RdHost {
            id: "h_relay_no_p2p".to_owned(),
            name: "Office PC".to_owned(),
            platform: "win32".to_owned(),
            online: true,
            state: "online".to_owned(),
            version: "1.8.0".to_owned(),
            via: Some("relay".to_owned()),
            supports_data_lane: true,
            supports_p2p: false,
            on_blocked_rd_relay: true,
        };
        let en_pres = present_host_row(&blocked_no_p2p, false, en);
        assert_eq!(en_pres.badge_label, "Direct required");
        assert_eq!(en_pres.action_label, "Try direct");
        assert!(en_pres.desc.contains("LAN or SSH"));
        assert!(!en_pres.action_label.contains("P2P"));
        assert!(en_pres.can_connect);
        assert!(!en_pres.is_primary_action);

        let zh_pres = present_host_row(&blocked_no_p2p, false, zh);
        assert_eq!(zh_pres.badge_label, "需要直连");
        assert_eq!(zh_pres.action_label, "尝试直连");
        assert!(zh_pres.desc.contains("局域网或 SSH"));

        let blocked_with_p2p = RdHost {
            supports_p2p: true,
            ..blocked_no_p2p
        };
        let p2p_pres = present_host_row(&blocked_with_p2p, false, en);
        assert_eq!(p2p_pres.badge_label, "Direct P2P");
        assert_eq!(p2p_pres.action_label, "Connect via P2P");

        // Paused keep-alive session elevates the row to Paused + primary Resume CTA.
        let paused_en = present_host_row(&blocked_with_p2p, true, en);
        assert_eq!(paused_en.badge_label, "Paused");
        assert_eq!(paused_en.badge_tone, HostRowTone::Success);
        assert_eq!(paused_en.action_label, "Resume");
        assert!(paused_en.is_primary_action);
        assert!(paused_en.can_connect);
    }

    #[test]
    fn formats_local_viewer_headline_for_controller_and_count() {
        let en = test_theme(false);
        let zh = test_theme(true);

        let mut controlled = base_snapshot(SharingPhase::Sharing);
        controlled.viewer_count = 2;
        controlled.controller = Some("Alice MacBook".to_owned());
        assert_eq!(
            local_viewers_headline(&controlled, en),
            SharedString::from("Alice MacBook is controlling this computer")
        );
        assert_eq!(
            local_viewers_headline(&controlled, zh),
            SharedString::from("Alice MacBook 正在控制这台电脑")
        );

        let mut viewers_only = base_snapshot(SharingPhase::Sharing);
        viewers_only.viewer_count = 1;
        assert_eq!(
            local_viewers_headline(&viewers_only, en),
            SharedString::from("1 viewer connected")
        );
        viewers_only.viewer_count = 3;
        assert_eq!(
            local_viewers_headline(&viewers_only, en),
            SharedString::from("3 viewers connected")
        );
        assert_eq!(
            local_viewers_headline(&viewers_only, zh),
            SharedString::from("3 台设备已连入")
        );
    }
}
