//! GPUI view for live remote computer management embedded in Settings › Remote.
//! Renders pairing link input (masked, never echoed), SSH add with explicit deploy
//! confirmation, pairing progress/cancel, online status, reconnect, two-step remove
//! confirmation, and entry actions to remote sessions and remote desktop.
use gpui::{
    AnyElement, BoxShadow, Context, Div, ElementId, Entity, FontWeight, Hsla, MouseButton, Role,
    SharedString, Stateful, Window, div, prelude::*, px,
};
use gpui_component::input::{Input, InputState};

use super::{
    ActionNotice, AddMode, HostConnState, HostItem, IdentityStatus, PairingMode, PairingPhase,
    PairingState, PendingRelayConfirm, PendingRemove, RelayCandidate, RelayDiscovery, RelayProblem,
    RelayState, Snapshot, SshStep, StopReason, ValidatedSsh, format_confirm_code,
    pairing_failure_message, platform_icon, platform_label, relay_reason_message,
    safe_error_message, via_label,
};
use crate::{
    Workbench,
    ui::{Theme, col, icon, row},
};

#[derive(Clone, Copy)]
pub(super) enum PillTone {
    Neutral,
    Accent,
    Success,
    Warning,
}

pub(super) struct BannerTone {
    pub(super) bg: Hsla,
    pub(super) border: Hsla,
    pub(super) fg: Hsla,
    pub(super) glyph: &'static str,
}

#[derive(Clone, Copy)]
struct RowCtx {
    t: Theme,
    narrow: bool,
    busy: bool,
}

fn button(t: Theme, id: impl Into<ElementId>, label: &str) -> Stateful<Div> {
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
}

pub(super) fn status_pill(t: Theme, tone: PillTone, label: &str) -> Div {
    let (bg, fg) = match tone {
        PillTone::Neutral => (t.c("info-tint"), t.c("shell-muted")),
        PillTone::Accent => (t.c("shell-accent-soft"), t.c("control-on")),
        PillTone::Success => (t.c("success-tint"), t.c("success")),
        PillTone::Warning => (t.c("settings-warn-bg"), t.c("settings-warn-ink")),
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

pub(super) fn primary_btn(
    t: Theme,
    id: impl Into<ElementId>,
    label: &str,
    leading_icon: Option<&'static str>,
    cx: &mut Context<Workbench>,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    button(t, id, label)
        .h(px(30.))
        .px(px(12.))
        .gap(px(6.))
        .rounded(px(7.))
        .bg(t.c("primary-from"))
        .text_size(px(t.ui - 0.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("primary-foreground"))
        .hover(|s| s.bg(t.c("primary-hover-from")))
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        .when_some(leading_icon, |el, ic| {
            el.child(icon(ic, 14., t.c("primary-foreground")))
        })
        .child(SharedString::from(label.to_owned()))
}

pub(super) fn secondary_btn(
    t: Theme,
    id: impl Into<ElementId>,
    label: &str,
    leading_icon: Option<&'static str>,
    cx: &mut Context<Workbench>,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    button(t, id, label)
        .h(px(30.))
        .px(px(11.))
        .gap(px(6.))
        .rounded(px(7.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-default"))
        .text_size(px(t.ui - 0.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("shell-ink"))
        .hover(|s| s.bg(t.c("shell-hover")).border_color(t.c("border-strong")))
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        .when_some(leading_icon, |el, ic| {
            el.child(icon(ic, 14., t.c("shell-muted")))
        })
        .child(SharedString::from(label.to_owned()))
}

pub(super) fn ghost_btn(
    t: Theme,
    id: impl Into<ElementId>,
    label: &str,
    cx: &mut Context<Workbench>,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    button(t, id, label)
        .h(px(26.))
        .px(px(8.))
        .rounded(px(6.))
        .text_size(px(t.ui - 1.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("shell-muted"))
        .hover(|s| s.bg(t.c("shell-hover")).text_color(t.c("shell-ink")))
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        .child(SharedString::from(label.to_owned()))
}

pub(super) fn danger_btn(
    t: Theme,
    id: impl Into<ElementId>,
    label: &str,
    filled: bool,
    cx: &mut Context<Workbench>,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    let (bg, fg, border) = if filled {
        (t.c("danger"), t.c("on-fill"), t.c("danger"))
    } else {
        (t.c("danger-tint"), t.c("danger"), t.c("danger-border"))
    };
    button(t, id, label)
        .h(px(30.))
        .px(px(11.))
        .gap(px(6.))
        .rounded(px(7.))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_size(px(t.ui - 0.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .hover(|s| s.opacity(0.88))
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        .child(SharedString::from(label.to_owned()))
}

pub(super) fn card(t: Theme) -> Div {
    col()
        .mt(px(12.))
        .rounded(px(12.))
        .bg(t.c("shell-card"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .overflow_hidden()
}

pub(super) fn section_head(
    t: Theme,
    label: &str,
    count: Option<usize>,
    right: Option<AnyElement>,
    desc: Option<&str>,
) -> Div {
    col()
        .mt(px(28.))
        .gap(px(2.))
        .child(
            row()
                .justify_between()
                .gap(px(12.))
                .child(
                    row()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(t.ui + 1.))
                                .line_height(px(20.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("shell-strong"))
                                .child(SharedString::from(label.to_owned())),
                        )
                        .when_some(count, |el, n| {
                            el.child(
                                div()
                                    .text_size(px(t.ui))
                                    .text_color(t.c("shell-faint"))
                                    .child(format!("· {n}")),
                            )
                        }),
                )
                .when_some(right, |el, action| el.child(action)),
        )
        .when_some(desc, |el, text| {
            el.child(
                div()
                    .text_size(px(t.ui))
                    .line_height(px(20.))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(text.to_owned())),
            )
        })
}

pub(super) fn empty_card(
    t: Theme,
    glyph: &'static str,
    title: &str,
    detail: &str,
    action: Option<AnyElement>,
) -> Div {
    col()
        .mt(px(10.))
        .py(px(24.))
        .px(px(20.))
        .items_center()
        .gap(px(8.))
        .rounded(px(12.))
        .bg(t.c("shell-card"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(
            row()
                .w(px(34.))
                .h(px(34.))
                .justify_center()
                .rounded(px(9.))
                .bg(t.c("bg-subtle"))
                .child(icon(glyph, 17., t.c("shell-muted"))),
        )
        .child(
            div()
                .text_size(px(t.ui))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-ink"))
                .child(SharedString::from(title.to_owned())),
        )
        .child(
            div()
                .max_w(px(420.))
                .text_center()
                .text_size(px(t.ui - 1.))
                .line_height(px(17.))
                .text_color(t.c("shell-muted"))
                .child(SharedString::from(detail.to_owned())),
        )
        .when_some(action, |el, act| el.child(div().mt(px(4.)).child(act)))
}

pub(super) fn render_banner(
    t: Theme,
    narrow: bool,
    tone: BannerTone,
    title: &str,
    detail: Option<&str>,
    extra: Option<AnyElement>,
    actions: Div,
) -> Div {
    let body = row()
        .flex_1()
        .min_w_0()
        .items_start()
        .gap(px(8.))
        .child(div().pt(px(2.)).child(icon(tone.glyph, 16., tone.fg)))
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(t.ui - 0.5))
                        .line_height(px(18.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(tone.fg)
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
                })
                .when_some(extra, |el, node| el.child(node)),
        );
    let container = if narrow {
        col().gap(px(10.)).child(body).child(actions)
    } else {
        row()
            .gap(px(12.))
            .justify_between()
            .child(body)
            .child(actions.flex_shrink_0())
    };
    container
        .mt(px(12.))
        .px(px(14.))
        .py(px(10.))
        .rounded(px(10.))
        .bg(tone.bg)
        .border_1()
        .border_color(tone.border)
}

pub(super) fn styled_input(t: Theme, state: &Entity<InputState>, mono: bool, invalid: bool) -> Div {
    row()
        .h(px(34.))
        .px(px(10.))
        .rounded(px(8.))
        .bg(t.c("bg-app"))
        .border_1()
        .border_color(if invalid {
            t.c("danger")
        } else {
            t.c("border-default")
        })
        .when(mono, |el| el.font_family("JetBrains Mono"))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            Input::new(state)
                .appearance(false)
                .bordered(false)
                .focus_bordered(false)
                .px_0()
                .py_0()
                .w_full()
                .text_size(px(t.ui))
                .text_color(t.c("shell-ink")),
        )
}

pub(super) fn field_block(t: Theme, label: &str, control: impl IntoElement) -> Div {
    col()
        .gap(px(5.))
        .child(
            div()
                .text_size(px(t.ui - 1.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-muted"))
                .child(SharedString::from(label.to_owned())),
        )
        .child(control)
}

fn host_state_badge(t: Theme, host: &HostItem) -> (&'static str, PillTone) {
    match host.state {
        HostConnState::Online => (t.tr("Online", "在线"), PillTone::Success),
        HostConnState::Connecting => (t.tr("Connecting…", "正在连接…"), PillTone::Accent),
        HostConnState::Offline => (t.tr("Offline", "离线"), PillTone::Neutral),
        HostConnState::Stopped => match host.stop_reason {
            Some(StopReason::Removed) => (t.tr("Removed", "已被移除"), PillTone::Warning),
            Some(StopReason::UpdateClient) => {
                (t.tr("Update Kettu here", "需更新本机"), PillTone::Warning)
            }
            Some(StopReason::UpdateHost) => {
                (t.tr("Update Kettu there", "需更新对方"), PillTone::Warning)
            }
            Some(StopReason::OtherAccount) => {
                (t.tr("Another account", "另一个账号"), PillTone::Warning)
            }
            None => (t.tr("Stopped", "已停止"), PillTone::Warning),
        },
    }
}

fn relay_problem_text(t: Theme, problem: RelayProblem) -> &'static str {
    match problem {
        RelayProblem::HostOffline => t.tr("Offline on relay", "中继显示离线"),
        RelayProblem::Unreachable => t.tr("Cannot reach relay", "无法连接中继"),
        RelayProblem::WrongAccount => t.tr("Different account", "账号不一致"),
        RelayProblem::SignedOut => t.tr("Sign in to reach via relay", "需登录以经中继连接"),
    }
}

fn ssh_step_text(t: Theme, pairing: &PairingState) -> String {
    match pairing.ssh_step {
        Some(SshStep::Installing) => {
            let ver = pairing.ssh_version.as_deref().unwrap_or("");
            if t.zh {
                format!("正在远端安装 Kettu {ver}…")
            } else {
                format!("Installing Kettu {ver}…")
            }
        }
        Some(SshStep::Updating) => {
            let from = pairing.ssh_from_version.as_deref().unwrap_or("");
            let to = pairing.ssh_version.as_deref().unwrap_or("");
            if t.zh {
                format!("正在将远端 Kettu 从 {from} 更新到 {to}…")
            } else {
                format!("Updating Kettu from {from} to {to}…")
            }
        }
        Some(SshStep::Adding) => t
            .tr("Adding this computer…", "正在添加这台电脑…")
            .to_owned(),
        Some(SshStep::Opening) => t
            .tr("Opening encrypted channel…", "正在建立加密通道…")
            .to_owned(),
        Some(SshStep::Connecting) | None => {
            t.tr("Logging in over SSH…", "正在经 SSH 登录…").to_owned()
        }
    }
}

fn render_mode_tabs(t: Theme, current: AddMode, cx: &mut Context<Workbench>) -> Div {
    let options = [
        (AddMode::Link, t.tr("Pairing link", "配对链接")),
        (AddMode::Ssh, "SSH"),
    ];
    let mut track = row()
        .h(px(30.))
        .p(px(2.))
        .gap(px(2.))
        .rounded(px(8.))
        .bg(t.c("segment-track"));
    for (idx, (mode, label)) in options.into_iter().enumerate() {
        let active = mode == current;
        let seg = button(t, ("live-hosts-mode", idx), label)
            .aria_selected(active)
            .h(px(26.))
            .px(px(10.))
            .rounded(px(6.))
            .justify_center()
            .text_size(px(t.ui - 0.5))
            .font_weight(if active {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            })
            .text_color(if active {
                t.c("segment-text-active")
            } else {
                t.c("segment-text")
            })
            .when(active, |s| {
                s.bg(t.c("segment-thumb"))
                    .border_1()
                    .border_color(t.c("segment-thumb-border"))
            })
            .when(!active, |s| s.hover(|h| h.text_color(t.c("shell-ink"))))
            .on_click(cx.listener(move |this, _, window, cx| {
                if !active {
                    this.set_live_hosts_add_mode(mode, window, cx);
                }
            }))
            .child(SharedString::from(label.to_owned()));
        track = track.child(seg);
    }
    track
}

fn render_identity_banner(
    t: Theme,
    narrow: bool,
    busy: bool,
    identity: IdentityStatus,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    if !identity.is_degraded() {
        return None;
    }
    if identity.key_failed {
        let actions = if busy {
            row()
        } else {
            row().child(secondary_btn(
                t,
                "live-hosts-retry-identity",
                t.tr("Retry", "重试"),
                Some("RefreshIcon"),
                cx,
                |this, _, cx| this.refresh_live_hosts(cx),
            ))
        };
        return Some(render_banner(
            t,
            narrow,
            BannerTone {
                bg: t.c("danger-tint"),
                border: t.c("danger-border"),
                fg: t.c("danger"),
                glyph: "AlertCircleIcon",
            },
            t.tr(
                "Could not decrypt this computer’s remote identity key",
                "无法解开本机远程身份密钥",
            ),
            Some(t.tr(
                "The system keychain could not decrypt the key used to connect to other computers, so remote connections and adding computers are disabled. Check your keychain and retry.",
                "系统钥匙串未能解开这台电脑用于连接其他主机的身份密钥，当前无法建立远程连接或添加新电脑。请检查系统钥匙串后重试。",
            )),
            None,
            actions,
        ));
    }
    let (title, detail, glyph) = if identity.plain_text_key {
        (
            t.tr(
                "Remote identity key stored without system encryption",
                "本机远程身份密钥未启用系统加密",
            ),
            t.tr(
                "No system keyring is available here. The device identity key used to connect to other hosts is kept in a plaintext file readable only by your user account.",
                "当前系统不可用钥匙串，本机连接其他主机所用的身份密钥已降级保存在仅当前用户可读的明文文件中。",
            ),
            "Shield01Icon",
        )
    } else {
        (
            t.tr(
                "Remote identity key storage is degraded",
                "远程身份密钥存储处于降级状态",
            ),
            t.tr(
                "System-encrypted storage for this computer’s remote identity key is unavailable or degraded.",
                "本机远程身份密钥的系统加密保护当前不可用或已降级。",
            ),
            "Alert02Icon",
        )
    };
    Some(render_banner(
        t,
        narrow,
        BannerTone {
            bg: t.c("settings-warn-bg"),
            border: t.c("border-subtle"),
            fg: t.c("settings-warn-ink"),
            glyph,
        },
        title,
        Some(detail),
        None,
        row(),
    ))
}

fn render_error_banner(
    t: Theme,
    narrow: bool,
    code: &str,
    busy: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let mut actions = row().gap(px(6.));
    if !busy {
        actions = actions
            .child(ghost_btn(
                t,
                "live-hosts-dismiss-err",
                t.tr("Dismiss", "关闭"),
                cx,
                |this, _, cx| this.dismiss_hosts_error(cx),
            ))
            .child(secondary_btn(
                t,
                "live-hosts-retry-err",
                t.tr("Refresh", "刷新"),
                Some("RefreshIcon"),
                cx,
                |this, _, cx| this.refresh_live_hosts(cx),
            ));
    }
    render_banner(
        t,
        narrow,
        BannerTone {
            bg: t.c("settings-warn-bg"),
            border: t.c("border-subtle"),
            fg: t.c("settings-warn-ink"),
            glyph: "AlertCircleIcon",
        },
        safe_error_message(t, code),
        None,
        None,
        actions,
    )
}

fn render_notice_banner(
    t: Theme,
    narrow: bool,
    notice: &ActionNotice,
    cx: &mut Context<Workbench>,
) -> Div {
    let title = match notice {
        ActionNotice::ReconnectRequested(name) => {
            if t.zh {
                format!("已向 {name} 发起重连")
            } else {
                format!("Reconnect requested for {name}")
            }
        }
        ActionNotice::HostRemoved(name) => {
            if t.zh {
                format!("已从这台电脑移除 {name}")
            } else {
                format!("Removed {name} from this computer")
            }
        }
    };
    let actions = row().child(ghost_btn(
        t,
        "live-hosts-dismiss-notice",
        t.tr("Dismiss", "关闭"),
        cx,
        |this, _, cx| this.dismiss_hosts_notice(cx),
    ));
    render_banner(
        t,
        narrow,
        BannerTone {
            bg: t.c("success-tint"),
            border: t.c("border-subtle"),
            fg: t.c("success"),
            glyph: "CheckmarkCircle02Icon",
        },
        &title,
        None,
        None,
        actions,
    )
}

fn render_pairing_banner(
    t: Theme,
    narrow: bool,
    busy: bool,
    pairing: &PairingState,
    cx: &mut Context<Workbench>,
) -> Div {
    match pairing.phase {
        PairingPhase::Connecting => {
            let actions = if busy {
                row().child(status_pill(
                    t,
                    PillTone::Neutral,
                    t.tr("Working…", "处理中…"),
                ))
            } else {
                row().child(ghost_btn(
                    t,
                    "live-hosts-cancel-pairing",
                    t.tr("Cancel", "取消"),
                    cx,
                    |this, _, cx| this.cancel_host_pairing(cx),
                ))
            };
            render_banner(
                t,
                narrow,
                BannerTone {
                    bg: t.c("info-tint"),
                    border: t.c("border-subtle"),
                    fg: t.c("shell-strong"),
                    glyph: "ComputerPhoneSyncIcon",
                },
                t.tr("Connecting to remote computer…", "正在连接远程电脑…"),
                Some(t.tr(
                    "Establishing an encrypted handshake with the remote host.",
                    "正在与远程主机建立加密握手连接。",
                )),
                None,
                actions,
            )
        }
        PairingPhase::Confirm => {
            let code_badge = pairing.confirm_code.as_deref().map(|code| {
                row()
                    .mt(px(4.))
                    .px(px(10.))
                    .py(px(5.))
                    .rounded(px(7.))
                    .bg(t.c("bg-app"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .font_family("JetBrains Mono")
                    .text_size(px(t.ui + 3.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("shell-strong"))
                    .child(SharedString::from(format_confirm_code(code)))
                    .into_any_element()
            });
            let actions = if busy {
                row().child(status_pill(
                    t,
                    PillTone::Neutral,
                    t.tr("Working…", "处理中…"),
                ))
            } else {
                row().child(ghost_btn(
                    t,
                    "live-hosts-cancel-confirm",
                    t.tr("Cancel", "取消"),
                    cx,
                    |this, _, cx| this.cancel_host_pairing(cx),
                ))
            };
            render_banner(
                t,
                narrow,
                BannerTone {
                    bg: t.c("shell-accent-soft"),
                    border: t.c("border-subtle"),
                    fg: t.c("control-on"),
                    glyph: "Shield01Icon",
                },
                t.tr("Confirm on the remote computer", "请在对方电脑上确认"),
                Some(if pairing.confirm_code.is_some() {
                    t.tr(
                        "Verify the 6-digit code matches on the remote computer before approving there. Nothing is added until then.",
                        "请先核对对方电脑显示相同的 6 位验证码，再点击确认添加；在那之前不会完成添加。",
                    )
                } else {
                    t.tr(
                        "Connected and waiting for approval on the remote computer. Nothing is added until then.",
                        "已连上，正在等待对方电脑点击确认添加；在那之前不会完成添加。",
                    )
                }),
                code_badge,
                actions,
            )
        }
        PairingPhase::Ssh => {
            let title = ssh_step_text(t, pairing);
            let detail = pairing.ssh_target.as_deref().map(|target| {
                if t.zh {
                    format!("目标主机：{target}")
                } else {
                    format!("Target: {target}")
                }
            });
            let actions = if busy {
                row().child(status_pill(
                    t,
                    PillTone::Neutral,
                    t.tr("Working…", "处理中…"),
                ))
            } else {
                row().child(ghost_btn(
                    t,
                    "live-hosts-cancel-ssh",
                    t.tr("Cancel", "取消"),
                    cx,
                    |this, _, cx| this.cancel_host_pairing(cx),
                ))
            };
            render_banner(
                t,
                narrow,
                BannerTone {
                    bg: t.c("info-tint"),
                    border: t.c("border-subtle"),
                    fg: t.c("shell-strong"),
                    glyph: "ComputerTerminal01Icon",
                },
                &title,
                detail.as_deref(),
                None,
                actions,
            )
        }
        PairingPhase::Added => {
            let name = pairing
                .added_host_name
                .as_deref()
                .or(pairing.added_host_id.as_deref())
                .unwrap_or_else(|| t.tr("remote computer", "远程电脑"));
            let title = if pairing.updated {
                if t.zh {
                    format!("已更新 {name} 的连接信息")
                } else {
                    format!("Updated {name}")
                }
            } else if t.zh {
                format!("已连接 {name}")
            } else {
                format!("Connected to {name}")
            };
            let detail = if pairing.updated {
                t.tr(
                    "Relay and direct addresses have been updated for this computer.",
                    "已更新该电脑的中继与直连地址并重新连接。",
                )
            } else {
                t.tr(
                    "One-way outbound connection established. The remote computer receives no permission to access this computer.",
                    "已建立单向出站连接；对方电脑不会获得访问本机的任何权限。",
                )
            };
            let actions = if busy {
                row()
            } else {
                row().child(ghost_btn(
                    t,
                    "live-hosts-dismiss-added",
                    t.tr("Done", "完成"),
                    cx,
                    |this, _, cx| this.dismiss_host_pairing(cx),
                ))
            };
            render_banner(
                t,
                narrow,
                BannerTone {
                    bg: t.c("success-tint"),
                    border: t.c("border-subtle"),
                    fg: t.c("success"),
                    glyph: "CheckmarkCircle02Icon",
                },
                &title,
                Some(detail),
                None,
                actions,
            )
        }
        PairingPhase::Failed => {
            let title = match pairing.mode {
                PairingMode::Link => t.tr("Pairing failed", "配对失败"),
                PairingMode::Ssh => t.tr("Adding over SSH failed", "经 SSH 添加失败"),
                PairingMode::Relay => t.tr("Account relay pairing failed", "账号中继配对失败"),
            };
            let detail = pairing.reason.as_deref().map_or_else(
                || pairing_failure_message(t, "failed"),
                |r| pairing_failure_message(t, r),
            );
            let actions = if busy {
                row()
            } else {
                row().child(ghost_btn(
                    t,
                    "live-hosts-dismiss-failed",
                    t.tr("Dismiss", "关闭"),
                    cx,
                    |this, _, cx| this.dismiss_host_pairing(cx),
                ))
            };
            render_banner(
                t,
                narrow,
                BannerTone {
                    bg: t.c("danger-tint"),
                    border: t.c("danger-border"),
                    fg: t.c("danger"),
                    glyph: "AlertCircleIcon",
                },
                title,
                Some(detail),
                None,
                actions,
            )
        }
        PairingPhase::Cancelled => {
            let actions = if busy {
                row()
            } else {
                row().child(ghost_btn(
                    t,
                    "live-hosts-dismiss-cancelled",
                    t.tr("Dismiss", "关闭"),
                    cx,
                    |this, _, cx| this.dismiss_host_pairing(cx),
                ))
            };
            render_banner(
                t,
                narrow,
                BannerTone {
                    bg: t.c("info-tint"),
                    border: t.c("border-subtle"),
                    fg: t.c("shell-muted"),
                    glyph: "InformationCircleIcon",
                },
                t.tr("Pairing cancelled", "已取消添加"),
                None,
                None,
                actions,
            )
        }
    }
}

fn render_ssh_confirm_banner(
    t: Theme,
    narrow: bool,
    busy: bool,
    validated: &ValidatedSsh,
    cx: &mut Context<Workbench>,
) -> Div {
    let title = if t.zh {
        format!("确认经 SSH 部署并添加：{}", validated.target)
    } else {
        format!("Confirm SSH deployment for {}", validated.target)
    };
    let port_note = validated.ssh_port.map(|p| {
        if t.zh {
            format!("（端口 {p}）")
        } else {
            format!(" (port {p})")
        }
    });
    let key_note = if validated.identity_file.is_some() {
        t.tr(
            " Uses the selected SSH key file.",
            " 将使用你指定的 SSH 密钥文件。",
        )
    } else {
        ""
    };
    let detail = if t.zh {
        format!(
            "Kettu 将通过 SSH 登录 {}{}，并在未安装或版本过旧时自动安装或更新 Kettu 守护进程，然后建立加密连接。{}",
            validated.target,
            port_note.as_deref().unwrap_or(""),
            key_note,
        )
    } else {
        format!(
            "Kettu will log in to {}{} over SSH and may install or update the Kettu daemon there before opening an encrypted channel.{key_note}",
            validated.target,
            port_note.as_deref().unwrap_or(""),
        )
    };
    let actions = if busy {
        row().child(status_pill(
            t,
            PillTone::Neutral,
            t.tr("Working…", "处理中…"),
        ))
    } else {
        row()
            .gap(px(6.))
            .child(ghost_btn(
                t,
                "live-hosts-cancel-ssh-deploy",
                t.tr("Cancel", "取消"),
                cx,
                |this, _, cx| this.cancel_ssh_host_confirm(cx),
            ))
            .child(primary_btn(
                t,
                "live-hosts-confirm-ssh-deploy",
                t.tr("Confirm & deploy", "确认部署并添加"),
                Some("ComputerTerminal01Icon"),
                cx,
                |this, window, cx| this.confirm_ssh_host_add(window, cx),
            ))
    };
    render_banner(
        t,
        narrow,
        BannerTone {
            bg: t.c("settings-warn-bg"),
            border: t.c("border-subtle"),
            fg: t.c("settings-warn-ink"),
            glyph: "Alert02Icon",
        },
        &title,
        Some(&detail),
        None,
        actions,
    )
}

fn render_remove_confirm_banner(
    t: Theme,
    narrow: bool,
    busy: bool,
    confirm: &PendingRemove,
    cx: &mut Context<Workbench>,
) -> Div {
    let title = if t.zh {
        format!("从这台电脑移除“{}”？", confirm.host_name)
    } else {
        format!("Remove “{}” from this computer?", confirm.host_name)
    };
    let detail = if t.zh {
        format!(
            "这台电脑将立即断开与 {} 的连接。{} 上的会话、项目和文件不受影响，如需再次使用需重新添加。",
            confirm.host_name, confirm.host_name
        )
    } else {
        format!(
            "This computer disconnects from {} immediately. Sessions, projects, and files on {} stay untouched. Add it again to reconnect later.",
            confirm.host_name, confirm.host_name
        )
    };
    let actions = if busy {
        row().child(status_pill(
            t,
            PillTone::Neutral,
            t.tr("Working…", "处理中…"),
        ))
    } else {
        row()
            .gap(px(6.))
            .child(ghost_btn(
                t,
                "live-hosts-cancel-remove",
                t.tr("Cancel", "取消"),
                cx,
                |this, _, cx| this.cancel_remove_live_host(cx),
            ))
            .child(danger_btn(
                t,
                "live-hosts-submit-remove",
                t.tr("Remove", "确认移除"),
                true,
                cx,
                |this, _, cx| this.confirm_remove_live_host(cx),
            ))
    };
    render_banner(
        t,
        narrow,
        BannerTone {
            bg: t.c("danger-tint"),
            border: t.c("danger-border"),
            fg: t.c("danger"),
            glyph: "Alert02Icon",
        },
        &title,
        Some(&detail),
        None,
        actions,
    )
}

fn render_add_card(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let narrow = this.settings.narrow_page;
    let busy = this.live_hosts.is_busy();
    let mode = this.live_hosts.add_mode;
    let form_error = this.live_hosts.form_error;

    let mut body = col().p(px(16.)).gap(px(12.)).child(
        row()
            .justify_between()
            .flex_wrap()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(t.ui))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-strong"))
                    .child(SharedString::from(
                        t.tr("Add a remote computer", "添加远程电脑").to_owned(),
                    )),
            )
            .child(render_mode_tabs(t, mode, cx)),
    );

    match mode {
        AddMode::Link => {
            body = body.child(
                div()
                    .text_size(px(t.ui - 1.))
                    .line_height(px(17.))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(
                        t.tr(
                            "Paste a full Kettu pairing link from Settings › Remote access › Add device on the target computer (or `kettu pair` on Linux). The link is masked and cleared immediately on submit.",
                            "从对方电脑的「设置 › 远程访问 › 添加设备」（或 Linux 上运行 `kettu pair`）复制完整配对链接并粘贴到下方。链接以密文输入，提交后立即清空且不回显。",
                        )
                        .to_owned(),
                    )),
            );
            if let Some(link_input) = &this.live_hosts.link_input {
                let invalid = form_error == Some(super::FormError::InvalidLink);
                let field = styled_input(t, link_input, true, invalid);
                let submit = if busy {
                    status_pill(t, PillTone::Neutral, t.tr("Working…", "处理中…"))
                        .into_any_element()
                } else {
                    primary_btn(
                        t,
                        "live-hosts-submit-link",
                        t.tr("Connect", "开始配对"),
                        Some("Link01Icon"),
                        cx,
                        |this, window, cx| this.submit_host_pairing_link(window, cx),
                    )
                    .into_any_element()
                };
                let bar = if narrow {
                    col().gap(px(8.)).child(field).child(row().child(submit))
                } else {
                    row()
                        .gap(px(8.))
                        .child(field.flex_1().min_w_0())
                        .child(div().flex_shrink_0().child(submit))
                };
                body = body.child(field_block(t, t.tr("Pairing link", "配对链接"), bar));
            }
        }
        AddMode::Ssh => {
            body = body.child(
                div()
                    .text_size(px(t.ui - 1.))
                    .line_height(px(17.))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(
                        t.tr(
                            "Connect to a Linux or Apple silicon Mac over your local SSH setup. Kettu never stores passwords or key contents, and asks before deploying its daemon.",
                            "使用本机 SSH 配置连接 Linux 或 Apple 芯片 Mac。Kettu 不会保存密码或密钥内容，并在部署守护进程前要求你的明确确认。",
                        )
                        .to_owned(),
                    )),
            );
            if let (Some(target_in), Some(port_in), Some(key_in)) = (
                &this.live_hosts.ssh_target_input,
                &this.live_hosts.ssh_port_input,
                &this.live_hosts.ssh_key_input,
            ) {
                let target_bad = matches!(
                    form_error,
                    Some(super::FormError::MissingSshTarget | super::FormError::InvalidSshTarget)
                );
                let port_bad = form_error == Some(super::FormError::InvalidSshPort);
                let key_bad = form_error == Some(super::FormError::InvalidKeyFile);
                let target_field = field_block(
                    t,
                    t.tr("SSH address", "SSH 地址"),
                    styled_input(t, target_in, true, target_bad),
                );
                let port_field = field_block(
                    t,
                    t.tr("Port (optional)", "端口（选填）"),
                    styled_input(t, port_in, true, port_bad),
                );
                let top_row = if narrow {
                    col().gap(px(10.)).child(target_field).child(port_field)
                } else {
                    row()
                        .gap(px(10.))
                        .child(target_field.flex_1().min_w_0())
                        .child(port_field.w(px(140.)).flex_shrink_0())
                };
                let key_field = field_block(
                    t,
                    t.tr("Key file path (optional)", "密钥文件路径（选填）"),
                    styled_input(t, key_in, true, key_bad),
                );
                let actions = row().justify_end().gap(px(8.)).child(if busy {
                    status_pill(t, PillTone::Neutral, t.tr("Working…", "处理中…"))
                        .into_any_element()
                } else {
                    primary_btn(
                        t,
                        "live-hosts-stage-ssh",
                        t.tr("Review & deploy…", "核对并部署…"),
                        Some("ComputerTerminal01Icon"),
                        cx,
                        |this, window, cx| this.stage_ssh_host_add(window, cx),
                    )
                    .into_any_element()
                });
                body = body.child(top_row).child(key_field).child(actions);
            }
        }
    }

    if let Some(err) = form_error {
        body = body.child(
            div()
                .text_size(px(t.ui - 1.))
                .line_height(px(17.))
                .text_color(t.c("danger"))
                .child(SharedString::from(err.message(t).to_owned())),
        );
    }

    card(t).child(body)
}

fn render_host_row(
    ctx: RowCtx,
    idx: usize,
    host: &HostItem,
    confirm_remove: Option<&PendingRemove>,
    cx: &mut Context<Workbench>,
) -> Div {
    let RowCtx { t, narrow, busy } = ctx;
    let staged = confirm_remove.is_some_and(|c| c.host_id == host.id);
    let (state_label, state_tone) = host_state_badge(t, host);

    let mut meta_parts: Vec<String> = vec![platform_label(&host.platform).to_owned()];
    if !host.version.is_empty() {
        meta_parts.push(format!("Kettu {}", host.version));
    }
    if host.is_ssh
        && let Some(target) = host.ssh_target.as_deref()
    {
        meta_parts.push(format!("SSH · {target}"));
    }
    if let Some(sys) = host.system_name.as_deref() {
        if t.zh {
            meta_parts.push(format!("主机名：{sys}"));
        } else {
            meta_parts.push(format!("Hostname: {sys}"));
        }
    }
    if let Some(problem) = host.relay_problem {
        meta_parts.push(relay_problem_text(t, problem).to_owned());
    }
    let meta = meta_parts.join(" · ");

    let mut header = row()
        .flex_wrap()
        .gap(px(6.))
        .child(
            div()
                .text_size(px(t.ui))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-strong"))
                .child(SharedString::from(host.name.clone())),
        )
        .child(status_pill(t, state_tone, state_label));
    if let Some(via) = host.via.as_deref() {
        let via_text = via_label(t, via);
        header = header.child(status_pill(t, PillTone::Neutral, &via_text));
    }

    let info = row()
        .items_start()
        .gap(px(10.))
        .child(
            row()
                .w(px(32.))
                .h(px(32.))
                .flex_shrink_0()
                .justify_center()
                .rounded(px(8.))
                .bg(t.c("bg-subtle"))
                .child(icon(platform_icon(&host.platform), 16., t.c("shell-muted"))),
        )
        .child(
            col().flex_1().min_w_0().gap(px(4.)).child(header).child(
                div()
                    .text_size(px(t.ui - 1.))
                    .line_height(px(17.))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(meta)),
            ),
        );

    let action = if staged {
        status_pill(t, PillTone::Warning, t.tr("Pending confirm", "待确认")).into_any_element()
    } else if busy {
        status_pill(t, PillTone::Neutral, t.tr("Working…", "处理中…")).into_any_element()
    } else {
        let mut buttons = row().flex_wrap().gap(px(6.));
        if host.online {
            let sessions_id = host.id.clone();
            let desktop_id = host.id.clone();
            buttons = buttons
                .child(secondary_btn(
                    t,
                    ("live-hosts-open-sessions", idx),
                    t.tr("Sessions", "远程会话"),
                    Some("BubbleChatIcon"),
                    cx,
                    move |this, window, cx| {
                        this.open_live_host_sessions(sessions_id.clone(), window, cx);
                    },
                ))
                .child(secondary_btn(
                    t,
                    ("live-hosts-open-rd", idx),
                    t.tr("Remote desktop", "远程桌面"),
                    Some("ComputerIcon"),
                    cx,
                    move |this, window, cx| {
                        this.open_live_host_remote_desktop(desktop_id.clone(), window, cx);
                    },
                ));
        } else if !host.is_removed() {
            let reconnect_id = host.id.clone();
            buttons = buttons.child(secondary_btn(
                t,
                ("live-hosts-reconnect", idx),
                t.tr("Reconnect", "重连"),
                Some("RefreshIcon"),
                cx,
                move |this, _, cx| {
                    this.reconnect_live_host(reconnect_id.clone(), cx);
                },
            ));
        }
        let remove_id = host.id.clone();
        buttons
            .child(danger_btn(
                t,
                ("live-hosts-remove", idx),
                t.tr("Remove", "移除"),
                false,
                cx,
                move |this, _, cx| {
                    this.stage_remove_live_host(remove_id.clone(), cx);
                },
            ))
            .into_any_element()
    };

    let base = if narrow {
        col()
            .px(px(14.))
            .py(px(12.))
            .gap(px(10.))
            .child(info.w_full())
            .child(row().flex_wrap().gap(px(6.)).child(action))
    } else {
        row()
            .px(px(16.))
            .py(px(12.))
            .gap(px(16.))
            .justify_between()
            .child(info.flex_1().min_w_0())
            .child(div().flex_shrink_0().child(action))
    };
    base.when(idx > 0, |el| {
        el.border_t_1().border_color(t.c("border-subtle"))
    })
}

fn render_hosts_list(
    t: Theme,
    narrow: bool,
    busy: bool,
    snapshot: &Snapshot,
    confirm_remove: Option<&PendingRemove>,
    cx: &mut Context<Workbench>,
) -> Div {
    if snapshot.hosts.is_empty() {
        let action = (!snapshot.identity.key_failed).then(|| {
            primary_btn(
                t,
                "live-hosts-empty-add",
                t.tr("Add computer", "添加电脑"),
                Some("Add01Icon"),
                cx,
                |this, _, cx| {
                    this.live_hosts.add_open = true;
                    cx.notify();
                },
            )
            .into_any_element()
        });
        return empty_card(
            t,
            "ComputerPhoneSyncIcon",
            t.tr("No remote computers added", "尚未添加远程电脑"),
            t.tr(
                "Add a computer with a pairing link or SSH for remote sessions and desktop.",
                "用配对链接或 SSH 添加电脑，以打开远程会话或远程桌面。",
            ),
            action,
        );
    }

    let row_ctx = RowCtx { t, narrow, busy };
    let mut list = card(t);
    for (idx, host) in snapshot.hosts.iter().enumerate() {
        list = list.child(render_host_row(row_ctx, idx, host, confirm_remove, cx));
    }
    list
}

fn relay_phase_badge(t: Theme, relay: &RelayDiscovery) -> (&'static str, PillTone) {
    match relay.state {
        RelayState::Off => (t.tr("Off", "已关闭"), PillTone::Neutral),
        RelayState::Loading => (t.tr("Searching…", "查找中…"), PillTone::Accent),
        RelayState::Ready => (t.tr("Ready", "已就绪"), PillTone::Success),
        RelayState::Failed => (t.tr("Unavailable", "不可用"), PillTone::Warning),
    }
}

fn render_relay_candidate_row(
    t: Theme,
    narrow: bool,
    busy: bool,
    disabled: bool,
    idx: usize,
    candidate: &RelayCandidate,
    cx: &mut Context<Workbench>,
) -> Div {
    let icon_bg = t.c("info-tint");
    let info = row()
        .gap(px(10.))
        .min_w_0()
        .child(
            div()
                .w(px(28.))
                .h(px(28.))
                .rounded(px(7.))
                .bg(icon_bg)
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(icon(
                    platform_icon(&candidate.platform),
                    14.,
                    t.c("shell-ink"),
                )),
        )
        .child(
            col()
                .min_w_0()
                .gap(px(1.))
                .child(
                    div()
                        .text_size(px(t.ui - 0.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-strong"))
                        .truncate()
                        .child(SharedString::from(candidate.name.clone())),
                )
                .child(
                    div()
                        .text_size(px(t.ui - 1.5))
                        .text_color(t.c("shell-muted"))
                        .child(SharedString::from(
                            platform_label(&candidate.platform).to_owned(),
                        )),
                ),
        );

    let pair_id = candidate.id.clone();
    let action: AnyElement = if busy || disabled {
        status_pill(
            t,
            PillTone::Neutral,
            if busy {
                t.tr("Working…", "处理中…")
            } else {
                t.tr("Pairing active", "配对中")
            },
        )
        .into_any_element()
    } else {
        primary_btn(
            t,
            ("live-hosts-relay-pair", idx),
            t.tr("Pair…", "配对…"),
            Some("Link01Icon"),
            cx,
            move |this, _, cx| this.stage_pair_relay_candidate(pair_id.clone(), cx),
        )
        .into_any_element()
    };

    let row_el = if narrow {
        col()
            .px(px(14.))
            .py(px(9.))
            .gap(px(8.))
            .child(info.w_full())
            .child(row().child(action))
    } else {
        row()
            .px(px(14.))
            .py(px(9.))
            .gap(px(12.))
            .justify_between()
            .child(info.flex_1().min_w_0())
            .child(div().flex_shrink_0().child(action))
    };
    row_el.border_t_1().border_color(t.c("border-subtle"))
}

fn render_relay_confirm_banner(
    t: Theme,
    narrow: bool,
    busy: bool,
    confirm: &PendingRelayConfirm,
    cx: &mut Context<Workbench>,
) -> Div {
    let (title, detail, submit_label) = match confirm {
        PendingRelayConfirm::Enable { .. } => (
            t.tr(
                "Find computers on your Kettu account?",
                "查找当前 Kettu 账号下的电脑？",
            )
            .to_owned(),
            t.tr(
                "Uses a short-lived Kettu relay token for this session while cloud services are enabled. Does not auto-pair, enable inbound access, or persist across restarts.",
                "本次会话将在云服务启用且已登录时使用短期官方中继凭据查找同账号电脑。不会自动配对、不会开启本机入站，且重启不保留。",
            )
            .to_owned(),
            t.tr("Confirm & search", "确认查找"),
        ),
        PendingRelayConfirm::Pair {
            candidate_name,
            platform,
            ..
        } => {
            let plat = platform_label(platform);
            let title = if t.zh {
                format!("通过中继与「{candidate_name}」配对？")
            } else {
                format!("Pair with {candidate_name} over Kettu relay?")
            };
            let detail = if t.zh {
                format!(
                    "将向 {candidate_name}（{plat}）发起单向出站配对，仍需在对方电脑核对 6 位验证码后才会完成添加。"
                )
            } else {
                format!(
                    "Starts a one-way outbound pairing request to {candidate_name} ({plat}). You will still verify a 6-digit code on that computer before it is added."
                )
            };
            (title, detail, t.tr("Confirm & pair", "确认配对"))
        }
    };

    let actions = if busy {
        row().child(status_pill(
            t,
            PillTone::Neutral,
            t.tr("Working…", "处理中…"),
        ))
    } else {
        row()
            .gap(px(6.))
            .child(ghost_btn(
                t,
                "live-hosts-relay-cancel-confirm",
                t.tr("Cancel", "取消"),
                cx,
                |this, _, cx| this.cancel_relay_confirm(cx),
            ))
            .child(primary_btn(
                t,
                "live-hosts-relay-submit-confirm",
                submit_label,
                Some("Shield01Icon"),
                cx,
                |this, _, cx| this.confirm_relay_action(cx),
            ))
    };

    render_banner(
        t,
        narrow,
        BannerTone {
            bg: t.c("settings-warn-bg"),
            border: t.c("border-subtle"),
            fg: t.c("settings-warn-ink"),
            glyph: "Alert02Icon",
        },
        &title,
        Some(&detail),
        None,
        actions,
    )
}

fn render_relay_discovery_block(
    this: &Workbench,
    snapshot: &Snapshot,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    let relay = snapshot.relay.as_ref()?;
    let t = this.theme;
    let narrow = this.settings.narrow_page;
    let busy = this.live_hosts.is_busy();
    let pairing_in_flight = this.live_hosts.pairing_in_flight();
    let key_failed = snapshot.identity.key_failed;
    let confirm = this
        .live_hosts
        .confirm_relay
        .as_ref()
        .filter(|c| c.still_valid_for(snapshot));

    let collapsed = !relay.enabled
        && relay.state == RelayState::Off
        && relay.reason.is_none()
        && confirm.is_none();

    if collapsed {
        let action: AnyElement = if key_failed {
            status_pill(t, PillTone::Neutral, t.tr("Unavailable", "不可用")).into_any_element()
        } else if busy {
            status_pill(t, PillTone::Neutral, t.tr("Working…", "处理中…")).into_any_element()
        } else {
            secondary_btn(
                t,
                "live-hosts-relay-find",
                t.tr("Search…", "查找…"),
                Some("Search01Icon"),
                cx,
                |this, _, cx| this.stage_enable_relay_discovery(cx),
            )
            .into_any_element()
        };
        let label = row()
            .gap(px(8.))
            .min_w_0()
            .child(icon("Search01Icon", 14., t.c("shell-muted")))
            .child(
                div()
                    .text_size(px(t.ui - 0.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-ink"))
                    .truncate()
                    .child(SharedString::from(
                        t.tr("Find computers on your account", "查找账号下的电脑")
                            .to_owned(),
                    )),
            );
        let bar = if narrow {
            row()
                .flex_wrap()
                .justify_between()
                .gap(px(8.))
                .px(px(14.))
                .py(px(10.))
                .child(label)
                .child(action)
        } else {
            row()
                .justify_between()
                .gap(px(12.))
                .px(px(14.))
                .py(px(10.))
                .child(label.flex_1().min_w_0())
                .child(div().flex_shrink_0().child(action))
        };
        return Some(card(t).child(bar));
    }

    let (badge_label, badge_tone) = relay_phase_badge(t, relay);
    let title = row()
        .flex_wrap()
        .gap(px(6.))
        .min_w_0()
        .child(icon("Search01Icon", 14., t.c("shell-muted")))
        .child(
            div()
                .text_size(px(t.ui - 0.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-strong"))
                .child(SharedString::from(
                    t.tr("Account computers", "同账号电脑").to_owned(),
                )),
        )
        .child(status_pill(t, badge_tone, badge_label));

    let mut actions = row().flex_wrap().gap(px(6.));
    if relay.can_stop() {
        if relay.enabled && !busy && relay.state != RelayState::Loading {
            actions = actions.child(secondary_btn(
                t,
                "live-hosts-relay-refresh",
                t.tr("Refresh", "刷新"),
                Some("RefreshIcon"),
                cx,
                |this, _, cx| this.refresh_relay_discovery(cx),
            ));
        }
        actions = actions.child(secondary_btn(
            t,
            "live-hosts-relay-stop",
            t.tr("Stop", "停止"),
            Some("StopCircleIcon"),
            cx,
            |this, _, cx| this.disable_relay_discovery(cx),
        ));
    } else if confirm.is_none()
        && !busy
        && !key_failed
        && relay.reason.as_deref() != Some("unsupported")
    {
        actions = actions.child(secondary_btn(
            t,
            "live-hosts-relay-retry",
            t.tr("Search…", "重新查找…"),
            Some("Search01Icon"),
            cx,
            |this, _, cx| this.stage_enable_relay_discovery(cx),
        ));
    }

    let header = if narrow {
        col()
            .px(px(14.))
            .py(px(10.))
            .gap(px(8.))
            .child(title)
            .child(actions)
    } else {
        row()
            .px(px(14.))
            .py(px(10.))
            .gap(px(12.))
            .justify_between()
            .child(title.flex_1().min_w_0())
            .child(actions.flex_shrink_0())
    };

    let mut box_card = card(t).child(header);

    if let Some(reason) = relay.reason.as_deref().filter(|s| !s.is_empty()) {
        let tone = if relay.state == RelayState::Failed {
            t.c("settings-warn-ink")
        } else {
            t.c("shell-muted")
        };
        box_card = box_card.child(
            div()
                .px(px(14.))
                .py(px(9.))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .text_size(px(t.ui - 1.))
                .line_height(px(17.))
                .text_color(tone)
                .child(SharedString::from(
                    relay_reason_message(t, reason).to_owned(),
                )),
        );
    } else if relay.state == RelayState::Failed {
        box_card = box_card.child(
            div()
                .px(px(14.))
                .py(px(9.))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .text_size(px(t.ui - 1.))
                .line_height(px(17.))
                .text_color(t.c("settings-warn-ink"))
                .child(SharedString::from(
                    relay_reason_message(t, "failed").to_owned(),
                )),
        );
    } else if relay.enabled && relay.state == RelayState::Loading {
        box_card = box_card.child(
            div()
                .px(px(14.))
                .py(px(9.))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .text_size(px(t.ui - 1.))
                .line_height(px(17.))
                .text_color(t.c("shell-muted"))
                .child(SharedString::from(
                    t.tr(
                        "Searching online computers on your account…",
                        "正在通过官方中继查找同账号在线电脑…",
                    )
                    .to_owned(),
                )),
        );
    } else if relay.enabled && relay.state == RelayState::Ready {
        if relay.candidates.is_empty() {
            box_card = box_card.child(
                div()
                    .px(px(14.))
                    .py(px(9.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .text_size(px(t.ui - 1.))
                    .line_height(px(17.))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(
                        t.tr(
                            "No other online computers found on your account. Click Refresh to check again.",
                            "未发现同账号下的其他在线电脑，可点击刷新重试。",
                        )
                        .to_owned(),
                    )),
            );
        } else {
            for (idx, candidate) in relay.candidates.iter().enumerate() {
                box_card = box_card.child(render_relay_candidate_row(
                    t,
                    narrow,
                    busy,
                    pairing_in_flight || key_failed,
                    idx,
                    candidate,
                    cx,
                ));
            }
        }
    }

    let mut wrapper = col().child(box_card);
    if let Some(pending_confirm) = confirm {
        wrapper = wrapper.child(render_relay_confirm_banner(
            t,
            narrow,
            busy,
            pending_confirm,
            cx,
        ));
    }
    Some(wrapper)
}

impl Workbench {
    pub(crate) fn render_live_hosts_section(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        if self.services_ready() {
            self.load_live_hosts(cx);
            self.ensure_live_hosts_inputs(window, cx);
        }

        let t = self.theme;
        let narrow = self.settings.narrow_page;
        let busy = self.live_hosts.is_busy();
        let mutating = self.live_hosts.is_mutating();
        let snapshot = self.live_hosts.snapshot.clone();
        let failed = self.live_hosts.failed;
        let last_error = self.live_hosts.last_error.clone();
        let last_notice = self.live_hosts.last_notice.clone();
        let confirm_ssh = self.live_hosts.confirm_ssh.clone();
        let confirm_remove = self.live_hosts.confirm_remove.clone();
        let add_open = self.live_hosts.add_open;
        let pairing_in_flight = self.live_hosts.pairing_in_flight();

        let key_failed = snapshot.as_ref().is_some_and(|s| s.identity.key_failed);
        let count = snapshot.as_ref().map(|s| s.hosts.len());
        let mut header_actions = row().flex_wrap().gap(px(6.));
        if snapshot.is_some() && !pairing_in_flight && !key_failed {
            header_actions = header_actions.child(if add_open {
                secondary_btn(
                    t,
                    "live-hosts-toggle-add",
                    t.tr("Hide form", "收起表单"),
                    None,
                    cx,
                    |this, window, cx| this.toggle_live_hosts_add(window, cx),
                )
            } else {
                primary_btn(
                    t,
                    "live-hosts-toggle-add",
                    t.tr("Add computer", "添加电脑"),
                    Some("Add01Icon"),
                    cx,
                    |this, window, cx| this.toggle_live_hosts_add(window, cx),
                )
            });
        }
        header_actions = header_actions.child(if busy {
            status_pill(
                t,
                PillTone::Neutral,
                if mutating {
                    t.tr("Updating…", "更新中…")
                } else {
                    t.tr("Refreshing…", "刷新中…")
                },
            )
            .into_any_element()
        } else {
            secondary_btn(
                t,
                "live-hosts-refresh",
                t.tr("Refresh", "刷新"),
                Some("RefreshIcon"),
                cx,
                |this, _, cx| this.refresh_live_hosts(cx),
            )
            .into_any_element()
        });

        let mut section = col().child(section_head(
            t,
            t.tr("Remote computers", "远程电脑"),
            count,
            Some(header_actions.into_any_element()),
            Some(t.tr(
                "Connect via a pairing link or SSH.",
                "通过配对链接或 SSH 连接。",
            )),
        ));

        let Some(snapshot) = snapshot else {
            if failed {
                let reason = last_error.as_deref().map_or_else(
                    || {
                        t.tr(
                            "Could not load remote computers from this computer.",
                            "无法读取本机已连接的远程电脑。",
                        )
                    },
                    |code| safe_error_message(t, code),
                );
                return section.child(empty_card(
                    t,
                    "AlertCircleIcon",
                    t.tr("Failed to load remote computers", "读取远程电脑失败"),
                    reason,
                    Some(
                        secondary_btn(
                            t,
                            "live-hosts-retry-initial",
                            t.tr("Retry", "重试"),
                            Some("RefreshIcon"),
                            cx,
                            |this, _, cx| this.refresh_live_hosts(cx),
                        )
                        .into_any_element(),
                    ),
                ));
            }
            return section.child(empty_card(
                t,
                "ComputerPhoneSyncIcon",
                t.tr("Loading remote computers…", "正在读取远程电脑…"),
                t.tr(
                    "Starting remote host service and reading paired computers.",
                    "正在启动远程主机服务并读取已配对电脑。",
                ),
                None,
            ));
        };

        if let Some(banner) = render_identity_banner(t, narrow, busy, snapshot.identity, cx) {
            section = section.child(banner);
        }

        if let Some(code) = last_error.as_deref() {
            section = section.child(render_error_banner(t, narrow, code, busy, cx));
        } else if let Some(notice) = last_notice.as_ref() {
            section = section.child(render_notice_banner(t, narrow, notice, cx));
        }

        if let Some(pairing) = snapshot.pairing.as_ref() {
            section = section.child(render_pairing_banner(t, narrow, busy, pairing, cx));
        }

        if add_open && !pairing_in_flight && !snapshot.identity.key_failed {
            section = section.child(render_add_card(self, cx));
            if let Some(validated) = confirm_ssh.as_ref() {
                section = section.child(render_ssh_confirm_banner(t, narrow, busy, validated, cx));
            }
        }

        if let Some(confirm) = confirm_remove.as_ref()
            && confirm.still_valid_for(&snapshot)
        {
            section = section.child(render_remove_confirm_banner(t, narrow, busy, confirm, cx));
        }

        section = section.child(render_hosts_list(
            t,
            narrow,
            busy,
            &snapshot,
            confirm_remove.as_ref(),
            cx,
        ));
        if let Some(relay_block) = render_relay_discovery_block(self, &snapshot, cx) {
            section = section.child(relay_block);
        }
        section
    }
}
