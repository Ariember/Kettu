//! Live Remote Desktop hub view aligned with upstream `remote-desktop-hub.tsx`.
//! Lists real paired computers from `RemoteHub`, shows read-only local sharing state from
//! `self.live_sharing`, and navigates add/manage actions to `this.open_host_settings(window, cx)`.
use gpui::{AnyElement, FontWeight, Hsla, SharedString, div, prelude::*, px};
use gpui_component::scroll::ScrollableElement as _;

use super::{
    hub_button,
    live::{
        RdHost, RdQuality, SelectedHostResolution, resolve_selected_host, route_label,
        safe_service_error_label,
    },
};
use crate::{
    Workbench,
    host::live as host_live,
    pages::kit::pill_badge,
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
    badge_label: &'static str,
    badge_tone: HostRowTone,
    desc: SharedString,
    action_label: &'static str,
}

fn present_host_row(host: &RdHost, t: Theme) -> HostRowPresentation {
    let can_connect = host.online && (host.supports_data_lane || host.on_blocked_rd_relay);
    let (badge_label, badge_tone) = if !host.online {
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

    let action_label = if !host.online {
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
        badge_label,
        badge_tone,
        desc: meta.join(" · ").into(),
        action_label,
    }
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

        let t = self.theme;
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
                                "Select a paired computer to view its screen and control it when permitted.",
                                "选择已配对电脑查看画面，并按权限发起控制。",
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
                card = card.child(self.render_live_host_row(idx, host, is_selected, t, cx));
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

        // Section 2: This computer (read-only view of `self.live_sharing`, managed in Host settings).
        let local_sharing = summarize_local_sharing(
            self.live_sharing.snapshot.as_ref(),
            services_ready,
            self.live_sharing.is_busy(),
            self.live_sharing.failed,
            self.live_sharing.last_error.as_deref(),
            t,
        );
        let (sharing_bg, sharing_fg) = sharing_tone_colors(local_sharing.tone, t);

        let this_computer_section = col()
            .gap(px(10.0))
            .child(
                div()
                    .text_size(px(12.0))
                    .line_height(px(12.0 * 1.4))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-secondary"))
                    .child(t.tr("This computer", "这台电脑")),
            )
            .child(
                col()
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .bg(t.c("bg-surface"))
                    .overflow_hidden()
                    .child(
                        row()
                            .justify_between()
                            .px(px(14.0))
                            .py(px(11.0))
                            .gap(px(12.0))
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
                                                                "Local desktop sharing",
                                                                "本机桌面共享",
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
                                    .id("rd-live-manage-sharing")
                                    .flex_none()
                                    .h(px(26.0))
                                    .px(px(10.0))
                                    .rounded(px(6.0))
                                    .cursor_pointer()
                                    .bg(t.c("shell-card"))
                                    .shadow(elevated_card_shadow(t, t.c("border-subtle")))
                                    .hover(|s| {
                                        s.shadow(elevated_card_shadow(t, t.c("border-default")))
                                    })
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_host_settings(window, cx);
                                    }))
                                    .child(t.tr("Manage sharing", "管理共享")),
                            ),
                    ),
            );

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
                    .child(computers_section)
                    .child(this_computer_section),
            )
            .into_any_element()
    }

    fn render_live_host_row(
        &self,
        idx: usize,
        host: &RdHost,
        selected: bool,
        t: Theme,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let pres = present_host_row(host, t);
        let can_connect = pres.can_connect;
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
            .when(!host.online && !selected, |r| r.opacity(0.6))
            .when(can_connect, |r| {
                r.cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.rd_open_host(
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
                    .text_color(if can_connect {
                        t.c("text-primary")
                    } else {
                        t.c("text-tertiary")
                    })
                    .bg(if can_connect {
                        t.c("shell-card")
                    } else {
                        t.c("bg-subtle")
                    })
                    .when(can_connect, |btn| {
                        btn.cursor_pointer()
                            .shadow(elevated_card_shadow(t, t.c("border-subtle")))
                            .hover(|s| s.shadow(elevated_card_shadow(t, t.c("border-default"))))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.rd_open_host(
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
        let en_pres = present_host_row(&blocked_no_p2p, en);
        assert_eq!(en_pres.badge_label, "Direct required");
        assert_eq!(en_pres.action_label, "Try direct");
        assert!(en_pres.desc.contains("LAN or SSH"));
        assert!(!en_pres.action_label.contains("P2P"));
        assert!(en_pres.can_connect);

        let zh_pres = present_host_row(&blocked_no_p2p, zh);
        assert_eq!(zh_pres.badge_label, "需要直连");
        assert_eq!(zh_pres.action_label, "尝试直连");
        assert!(zh_pres.desc.contains("局域网或 SSH"));

        let blocked_with_p2p = RdHost {
            supports_p2p: true,
            ..blocked_no_p2p
        };
        let p2p_pres = present_host_row(&blocked_with_p2p, en);
        assert_eq!(p2p_pres.badge_label, "Direct P2P");
        assert_eq!(p2p_pres.action_label, "Connect via P2P");
    }
}
