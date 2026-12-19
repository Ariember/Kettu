//! Compact GPUI views for local desktop sharing:
//! 1. Settings › Remote section (`render_live_sharing_section`) with explicit install/start risk
//!    confirmations, separated from direct hosting listening and session invitations.
//! 2. Root-level global active sharing indicator + immediate Stop button (`render_live_sharing_indicator`).
use gpui::{
    AnyElement, BoxShadow, Context, Div, ElementId, FontWeight, Hsla, MouseButton, Role,
    SharedString, Stateful, Window, div, prelude::*, px,
};

use super::{
    PendingConfirm, SharingMode, SharingPhase, Snapshot, progress_percent, safe_reason_message,
};
use crate::{
    Workbench,
    layout::{BAND, HEADER},
    ui::{Theme, col, icon, row},
};

#[derive(Clone, Copy)]
enum Tone {
    Neutral,
    Accent,
    Success,
    Warning,
    Danger,
}

fn action_btn(
    t: Theme,
    id: impl Into<ElementId>,
    label: &str,
    tone: Tone,
    leading_icon: Option<&'static str>,
    cx: &mut Context<Workbench>,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    let (bg, fg, border) = match tone {
        Tone::Accent => (
            t.c("primary-from"),
            t.c("primary-foreground"),
            t.c("primary-from"),
        ),
        Tone::Danger => (t.c("danger"), t.c("on-fill"), t.c("danger")),
        _ => (t.c("bg-surface"), t.c("shell-ink"), t.c("border-default")),
    };
    row()
        .id(id)
        .role(Role::Button)
        .aria_label(SharedString::new(label))
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| {
            s.shadow(vec![
                BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color"))
                    .spread_radius(px(1.5))
                    .inset(),
            ])
        })
        .cursor_pointer()
        .h(px(28.))
        .px(px(10.))
        .gap(px(5.))
        .rounded(px(7.))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_size(px(t.ui - 0.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .hover(|s| s.opacity(0.88))
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        .when_some(leading_icon, |el, ic| el.child(icon(ic, 13., fg)))
        .child(SharedString::from(label.to_owned()))
}

fn pill(t: Theme, tone: Tone, label: &str) -> Div {
    let (bg, fg) = match tone {
        Tone::Neutral => (t.c("info-tint"), t.c("shell-muted")),
        Tone::Accent => (t.c("shell-accent-soft"), t.c("control-on")),
        Tone::Success => (t.c("success-tint"), t.c("success")),
        Tone::Warning => (t.c("settings-warn-bg"), t.c("settings-warn-ink")),
        Tone::Danger => (t.c("danger-tint"), t.c("danger")),
    };
    row()
        .h(px(22.))
        .px(px(8.))
        .rounded(px(999.))
        .bg(bg)
        .text_size(px(t.ui - 1.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .child(SharedString::from(label.to_owned()))
}

fn banner(
    t: Theme,
    narrow: bool,
    colors: (Hsla, Hsla, Hsla, &'static str),
    title: &str,
    detail: Option<&str>,
    actions: Div,
) -> Div {
    let (bg, border, fg, glyph) = colors;
    let body = row()
        .flex_1()
        .min_w_0()
        .items_start()
        .gap(px(8.))
        .child(div().pt(px(2.)).child(icon(glyph, 16., fg)))
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(3.))
                .child(
                    div()
                        .text_size(px(t.ui - 0.5))
                        .line_height(px(18.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(fg)
                        .child(SharedString::from(title.to_owned())),
                )
                .when_some(detail, |el, text| {
                    el.child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .line_height(px(17.))
                            .text_color(t.c("shell-ink"))
                            .child(SharedString::from(text.to_owned())),
                    )
                }),
        );
    let box_el = if narrow {
        col().gap(px(10.)).child(body).child(actions)
    } else {
        row()
            .gap(px(12.))
            .justify_between()
            .child(body)
            .child(actions.flex_shrink_0())
    };
    box_el
        .mt(px(12.))
        .px(px(14.))
        .py(px(10.))
        .rounded(px(10.))
        .bg(bg)
        .border_1()
        .border_color(border)
}

fn phase_badge(t: Theme, snapshot: &Snapshot) -> (String, Tone) {
    if !snapshot.supported {
        return (t.tr("Unsupported", "不支持").to_owned(), Tone::Neutral);
    }
    match snapshot.state {
        SharingPhase::Off => (t.tr("Off", "已关闭").to_owned(), Tone::Neutral),
        SharingPhase::Installing => {
            let label = match progress_percent(snapshot.progress) {
                Some(pct) if t.zh => format!("安装中 {pct}%…"),
                Some(pct) => format!("Installing {pct}%…"),
                None => t.tr("Installing…", "安装中…").to_owned(),
            };
            (label, Tone::Accent)
        }
        SharingPhase::Starting => (t.tr("Starting…", "启动中…").to_owned(), Tone::Accent),
        SharingPhase::Ready => (t.tr("Ready", "已就绪").to_owned(), Tone::Success),
        SharingPhase::Sharing => (t.tr("Sharing", "共享中").to_owned(), Tone::Danger),
        SharingPhase::Failed => (t.tr("Failed", "异常").to_owned(), Tone::Warning),
    }
}

fn status_detail(t: Theme, snapshot: &Snapshot) -> String {
    if !snapshot.supported {
        return safe_reason_message(t, "unsupported").to_owned();
    }
    match snapshot.state {
        SharingPhase::Installing => t
            .tr(
                "Downloading and verifying the official signed Remote Desktop component. You can stop at any time.",
                "正在下载并校验官方签名的远程桌面组件，可随时停止。",
            )
            .to_owned(),
        SharingPhase::Starting => t
            .tr(
                "Starting local desktop sharing and checking system permissions.",
                "正在启动本机桌面共享并检查系统权限。",
            )
            .to_owned(),
        SharingPhase::Ready => t
            .tr(
                "Paired devices connected over direct hosting can now view and control this desktop. No viewers connected yet.",
                "当前直连会话中的已配对设备现在可以查看和控制本机桌面，暂未有查看者连入。",
            )
            .to_owned(),
        SharingPhase::Sharing => {
            let mode_text = match snapshot.mode {
                Some(SharingMode::Control) => t.tr("control", "控制"),
                Some(SharingMode::View) | None => t.tr("view", "查看"),
            };
            if let Some(ctrl) = snapshot.controller.as_deref() {
                if t.zh {
                    format!(
                        "活跃共享（{mode_text}）：当前控制方 {ctrl} · 共 {} 位连接者。",
                        snapshot.viewer_count
                    )
                } else {
                    format!(
                        "Active sharing ({mode_text}): controlled by {ctrl} · {} connected.",
                        snapshot.viewer_count
                    )
                }
            } else if t.zh {
                format!(
                    "活跃共享（{mode_text}）：当前 {} 位已配对设备正在连接。",
                    snapshot.viewer_count
                )
            } else {
                format!(
                    "Active sharing ({mode_text}): {} paired device(s) connected.",
                    snapshot.viewer_count
                )
            }
        }
        SharingPhase::Failed => snapshot
            .reason
            .as_deref()
            .map_or_else(
                || safe_reason_message(t, "request_failed"),
                |code| safe_reason_message(t, code),
            )
            .to_owned(),
        SharingPhase::Off => {
            if let Some(code) = snapshot.reason.as_deref().filter(|s| !s.is_empty()) {
                safe_reason_message(t, code).to_owned()
            } else if !snapshot.installed {
                t.tr(
                    "Official signed Remote Desktop component is not installed. Install explicitly before sharing.",
                    "尚未安装官方签名的远程桌面组件，需手动确认安装后才可共享。",
                )
                .to_owned()
            } else if !snapshot.listening {
                t.tr(
                    "Local direct hosting is off. Enable direct hosting above before starting desktop sharing.",
                    "本机直连监听未开启，请先在上方开启直连监听，再单独开启桌面共享。",
                )
                .to_owned()
            } else if !snapshot.permissions_ready {
                t.tr(
                    "Installed and direct hosting is listening, but system screen recording or accessibility permissions still need approval.",
                    "组件已安装且直连监听已开启，但仍需授予系统录屏或辅助功能权限。",
                )
                .to_owned()
            } else {
                t.tr(
                    "Off by default. Enabling allows paired direct-host devices to view and control this desktop for this session only.",
                    "默认关闭。开启后本次允许已配对的直连设备查看和控制本机桌面，重启不保留。",
                )
                .to_owned()
            }
        }
    }
}

fn render_confirm_card(
    t: Theme,
    narrow: bool,
    busy: bool,
    confirm: PendingConfirm,
    cx: &mut Context<Workbench>,
) -> Div {
    let (title, detail, submit_label, submit_tone) = match confirm {
        PendingConfirm::Install { .. } => (
            t.tr(
                "Install official Remote Desktop component?",
                "确认安装官方远程桌面组件？",
            ),
            t.tr(
                "Downloads and verifies only the official signed Kettu Remote Desktop component. Installing does not enable desktop sharing automatically.",
                "仅下载并校验官方签名的 Kettu 远程桌面组件，不加载任意或未签名插件；安装后不会自动开启共享。",
            ),
            t.tr("Confirm & install", "确认安装"),
            Tone::Accent,
        ),
        PendingConfirm::Start { .. } => (
            t.tr(
                "Allow paired devices to view and control this desktop?",
                "本次允许已配对的设备查看和控制本机桌面？",
            ),
            t.tr(
                "This session only: paired devices connected over direct hosting can view your screen and control mouse/keyboard input. No background recording, not persisted across restarts, and you can stop immediately at any time.",
                "仅限本次会话：当前直连中的已配对设备将可以查看屏幕并控制键鼠输入。不进行后台录制、重启自动关闭，且可随时在全局指示条一键立即停止。",
            ),
            t.tr("Allow & share", "本次允许并共享"),
            Tone::Danger,
        ),
    };
    let actions = if busy {
        row().child(pill(t, Tone::Neutral, t.tr("Working…", "处理中…")))
    } else {
        row()
            .gap(px(6.))
            .child(action_btn(
                t,
                "live-sharing-cancel-confirm",
                t.tr("Cancel", "取消"),
                Tone::Neutral,
                None,
                cx,
                |this, _, cx| this.cancel_sharing_confirm(cx),
            ))
            .child(action_btn(
                t,
                "live-sharing-submit-confirm",
                submit_label,
                submit_tone,
                Some("Shield01Icon"),
                cx,
                |this, _, cx| this.confirm_sharing_action(cx),
            ))
    };
    banner(
        t,
        narrow,
        (
            t.c("settings-warn-bg"),
            t.c("border-subtle"),
            t.c("settings-warn-ink"),
            "Alert02Icon",
        ),
        title,
        Some(detail),
        actions,
    )
}

impl Workbench {
    pub(crate) fn render_live_sharing_section(&mut self, cx: &mut Context<Self>) -> Div {
        if self.services_ready() {
            self.load_live_sharing(cx);
        }

        let t = self.theme;
        let narrow = self.settings.narrow_page;
        let busy = self.live_sharing.is_busy();
        let stopping = self.live_sharing.is_stopping();
        let snapshot = self.live_sharing.snapshot.clone();
        let failed = self.live_sharing.failed;
        let last_error = self.live_sharing.last_error.clone();
        let confirm = self.live_sharing.confirm;

        let refresh_el: AnyElement = if busy {
            pill(
                t,
                Tone::Neutral,
                if stopping {
                    t.tr("Stopping…", "正在停止…")
                } else {
                    t.tr("Working…", "处理中…")
                },
            )
            .into_any_element()
        } else {
            action_btn(
                t,
                "live-sharing-refresh",
                t.tr("Refresh", "刷新"),
                Tone::Neutral,
                Some("RefreshIcon"),
                cx,
                |this, _, cx| this.refresh_live_sharing(cx),
            )
            .into_any_element()
        };

        let mut section = col().mt(px(28.)).gap(px(2.)).child(
            col()
                .gap(px(2.))
                .child(
                    row()
                        .justify_between()
                        .gap(px(12.))
                        .child(
                            div()
                                .text_size(px(t.ui + 1.))
                                .line_height(px(20.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("shell-strong"))
                                .child(SharedString::from(
                                    t.tr("Local desktop sharing", "本机桌面共享").to_owned(),
                                )),
                        )
                        .child(refresh_el),
                )
                .child(
                    div()
                        .text_size(px(t.ui))
                        .line_height(px(20.))
                        .text_color(t.c("shell-muted"))
                        .child(SharedString::from(
                            t.tr(
                                "Separate from session invitations: explicitly allow paired direct-host devices to view and control this desktop for the current session only.",
                                "独立于会话邀请：在直连监听开启后，按次显式允许已配对设备查看和控制本机桌面，重启自动关闭。",
                            )
                            .to_owned(),
                        )),
                ),
        );

        let Some(snapshot) = snapshot else {
            let (glyph, title, detail, retry) = if failed {
                (
                    "AlertCircleIcon",
                    t.tr("Local desktop sharing unavailable", "本机桌面共享不可用"),
                    last_error.as_deref().map_or_else(
                        || safe_reason_message(t, "request_failed"),
                        |code| safe_reason_message(t, code),
                    ),
                    Some(
                        action_btn(
                            t,
                            "live-sharing-retry-initial",
                            t.tr("Retry", "重试"),
                            Tone::Neutral,
                            Some("RefreshIcon"),
                            cx,
                            |this, _, cx| this.refresh_live_sharing(cx),
                        )
                        .into_any_element(),
                    ),
                )
            } else {
                (
                    "ComputerIcon",
                    t.tr("Checking desktop sharing status…", "正在读取桌面共享状态…"),
                    t.tr(
                        "Reading component status without opening any network or capture session.",
                        "仅读取组件状态，不会自动联网、下载或开启共享。",
                    ),
                    None,
                )
            };
            return section.child(
                col()
                    .mt(px(10.))
                    .py(px(18.))
                    .px(px(16.))
                    .items_center()
                    .gap(px(6.))
                    .rounded(px(12.))
                    .bg(t.c("shell-card"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(icon(glyph, 17., t.c("shell-muted")))
                    .child(
                        div()
                            .text_size(px(t.ui))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-ink"))
                            .child(SharedString::from(title.to_owned())),
                    )
                    .child(
                        div()
                            .text_center()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-muted"))
                            .child(SharedString::from(detail.to_owned())),
                    )
                    .when_some(retry, |el, act| el.child(div().mt(px(4.)).child(act))),
            );
        };

        if let Some(code) = last_error.as_deref() {
            let mut actions = row().gap(px(6.));
            if !busy {
                actions = actions.child(action_btn(
                    t,
                    "live-sharing-dismiss-err",
                    t.tr("Dismiss", "关闭"),
                    Tone::Neutral,
                    None,
                    cx,
                    |this, _, cx| this.dismiss_sharing_error(cx),
                ));
            }
            section = section.child(banner(
                t,
                narrow,
                (
                    t.c("settings-warn-bg"),
                    t.c("border-subtle"),
                    t.c("settings-warn-ink"),
                    "AlertCircleIcon",
                ),
                safe_reason_message(t, code),
                None,
                actions,
            ));
        }

        let (badge_label, badge_tone) = phase_badge(t, &snapshot);
        let mut title_row = row()
            .flex_wrap()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(t.ui))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-strong"))
                    .child(SharedString::from(
                        t.tr("Share this desktop", "共享此桌面").to_owned(),
                    )),
            )
            .child(pill(t, badge_tone, &badge_label));
        if snapshot.viewer_count > 0 {
            let count_label = if t.zh {
                format!("{} 位连接", snapshot.viewer_count)
            } else {
                format!("{} viewer(s)", snapshot.viewer_count)
            };
            title_row = title_row.child(pill(t, Tone::Accent, &count_label));
        }

        let info = col().flex_1().min_w_0().gap(px(4.)).child(title_row).child(
            div()
                .text_size(px(t.ui - 1.))
                .line_height(px(17.))
                .text_color(t.c("shell-muted"))
                .child(SharedString::from(status_detail(t, &snapshot))),
        );

        let action: AnyElement = if snapshot.can_stop() {
            action_btn(
                t,
                "live-sharing-stop",
                t.tr("Stop sharing", "停止共享"),
                Tone::Danger,
                None,
                cx,
                |this, _, cx| this.stop_live_sharing(cx),
            )
            .into_any_element()
        } else if !snapshot.supported {
            pill(t, Tone::Neutral, t.tr("Unsupported", "不支持")).into_any_element()
        } else if busy {
            pill(t, Tone::Neutral, t.tr("Working…", "处理中…")).into_any_element()
        } else if !snapshot.installed || snapshot.reason.as_deref() == Some("version_mismatch") {
            let label = if snapshot.installed {
                t.tr("Reinstall component…", "重新安装组件…")
            } else {
                t.tr("Install component…", "安装组件…")
            };
            action_btn(
                t,
                "live-sharing-stage-install",
                label,
                Tone::Neutral,
                Some("ComputerIcon"),
                cx,
                |this, _, cx| this.stage_sharing_install(cx),
            )
            .into_any_element()
        } else if !snapshot.listening {
            pill(
                t,
                Tone::Neutral,
                t.tr("Requires direct hosting", "需先开启直连监听"),
            )
            .into_any_element()
        } else {
            action_btn(
                t,
                "live-sharing-stage-start",
                t.tr("Share desktop…", "开启桌面共享…"),
                Tone::Accent,
                Some("ComputerIcon"),
                cx,
                |this, _, cx| this.stage_sharing_start(cx),
            )
            .into_any_element()
        };

        let card_row = if narrow {
            col()
                .px(px(14.))
                .py(px(12.))
                .gap(px(10.))
                .child(info.w_full())
                .child(row().child(action))
        } else {
            row()
                .px(px(16.))
                .py(px(12.))
                .gap(px(16.))
                .justify_between()
                .child(info)
                .child(div().flex_shrink_0().child(action))
        };

        section = section.child(
            col()
                .mt(px(12.))
                .rounded(px(12.))
                .bg(t.c("shell-card"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .overflow_hidden()
                .child(card_row),
        );

        if let Some(pending_confirm) = confirm
            && pending_confirm.still_valid_for(&snapshot)
        {
            section = section.child(render_confirm_card(t, narrow, busy, pending_confirm, cx));
        }

        section
    }

    /// Root-level global indicator shown whenever desktop sharing is active, starting, installing,
    /// or enabled, ensuring one-click immediate Stop remains reachable even after closing Settings.
    pub(crate) fn render_live_sharing_indicator(
        &self,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let snapshot = self.live_sharing.snapshot.as_ref()?;
        if !snapshot.show_global_indicator() {
            return None;
        }
        let t = self.theme;
        let label = match snapshot.state {
            SharingPhase::Sharing => {
                if let Some(ctrl) = snapshot.controller.as_deref() {
                    if t.zh {
                        format!("桌面共享中 · {ctrl} 控制中")
                    } else {
                        format!("Desktop sharing · controlled by {ctrl}")
                    }
                } else if t.zh {
                    format!("桌面共享中 · {} 位查看者", snapshot.viewer_count)
                } else {
                    format!("Desktop sharing · {} viewer(s)", snapshot.viewer_count)
                }
            }
            SharingPhase::Ready => t
                .tr(
                    "Desktop sharing active (paired devices can view & control)",
                    "桌面共享已开启（已配对设备可查看与控制）",
                )
                .to_owned(),
            SharingPhase::Starting => t
                .tr("Starting desktop sharing…", "正在开启桌面共享…")
                .to_owned(),
            SharingPhase::Installing => match progress_percent(snapshot.progress) {
                Some(pct) if t.zh => format!("正在安装远程桌面组件 ({pct}%)…"),
                Some(pct) => format!("Installing Remote Desktop ({pct}%)…"),
                None => t
                    .tr("Installing Remote Desktop…", "正在安装远程桌面组件…")
                    .to_owned(),
            },
            SharingPhase::Failed | SharingPhase::Off => t
                .tr("Desktop sharing active", "桌面共享处于活动状态")
                .to_owned(),
        };

        let top = BAND.max(HEADER) + 8.;
        let max_w = (width - 32.).clamp(200., 520.);
        Some(
            row()
                .id("live-sharing-global-indicator")
                .absolute()
                .top(px(top))
                .right(px(16.))
                .max_w(px(max_w))
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .px(px(10.))
                .py(px(6.))
                .gap(px(8.))
                .rounded(px(10.))
                .bg(t.c("danger-tint"))
                .border_1()
                .border_color(t.c("danger-border"))
                .shadow_md()
                .child(icon("ComputerIcon", 14., t.c("danger")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(t.ui - 0.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("danger"))
                        .child(SharedString::from(label)),
                )
                .child(action_btn(
                    t,
                    "live-sharing-global-stop",
                    if self.live_sharing.is_stopping() {
                        t.tr("Stopping…", "正在停止…")
                    } else {
                        t.tr("Stop", "停止共享")
                    },
                    Tone::Danger,
                    None,
                    cx,
                    |this, _, cx| this.stop_live_sharing(cx),
                )),
        )
    }
}
