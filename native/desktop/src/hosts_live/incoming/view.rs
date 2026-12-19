//! Compact GPUI view for opt-in local direct hosting & inbound invitations
//! embedded in Settings › Remote. Reuses shared controls from `hosts_live::view`.
use gpui::{Context, Div, FontWeight, SharedString, Window, div, prelude::*, px};

use super::super::{
    format_confirm_code,
    view::{
        BannerTone, PillTone, card, danger_btn, empty_card, field_block, ghost_btn, primary_btn,
        render_banner, secondary_btn, section_head, status_pill, styled_input,
    },
};
use super::{
    ActionNotice, FailReason, HostState, IncomingPairing, InviteState, PairedDevice, PendingRevoke,
    Snapshot, device_platform_icon, device_platform_label, fail_reason_message,
    format_invite_expiry, now_unix_ms, safe_error_message, void_reason_message,
};
use crate::{
    Workbench,
    ui::{Theme, col, icon, row},
};

fn render_notice_banner(
    t: Theme,
    narrow: bool,
    notice: &ActionNotice,
    cx: &mut Context<Workbench>,
) -> Div {
    let (title, detail) = match notice {
        ActionNotice::ListeningStarted => (
            t.tr("Local direct hosting enabled", "已开启本机直连监听")
                .to_owned(),
            Some(t.tr(
                "Create an invite to pair another device. Listening stops automatically when Kettu closes.",
                "现在可生成邀请配对其他设备；关闭 Kettu 后会自动停止监听。",
            )),
        ),
        ActionNotice::ListeningStopped => (
            t.tr("Local direct hosting stopped", "已停止本机直连监听")
                .to_owned(),
            None,
        ),
        ActionNotice::InviteCopied => (
            t.tr("Invite link copied to clipboard", "邀请链接已复制到剪贴板")
                .to_owned(),
            Some(t.tr(
                "Paste it on the other computer, then verify the 6-digit code here before approving.",
                "请粘贴到另一台电脑上，待对方连入后在此核对 6 位验证码并确认允许。",
            )),
        ),
        ActionNotice::DeviceApproved(name) => (
            if t.zh {
                format!("已允许设备接入：{name}")
            } else {
                format!("Approved device: {name}")
            },
            None,
        ),
        ActionNotice::DeviceRejected(name) => (
            if t.zh {
                format!("已拒绝配对请求：{name}")
            } else {
                format!("Rejected pairing request: {name}")
            },
            None,
        ),
        ActionNotice::DeviceRevoked(name) => (
            if t.zh {
                format!("已撤销设备访问权限：{name}")
            } else {
                format!("Revoked device access: {name}")
            },
            None,
        ),
    };
    let actions = row().child(ghost_btn(
        t,
        "live-hosting-dismiss-notice",
        t.tr("Dismiss", "关闭"),
        cx,
        |this, _, cx| this.dismiss_hosting_notice(cx),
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
        detail,
        None,
        actions,
    )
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
                "live-hosting-dismiss-err",
                t.tr("Dismiss", "关闭"),
                cx,
                |this, _, cx| this.dismiss_hosting_error(cx),
            ))
            .child(secondary_btn(
                t,
                "live-hosting-retry-err",
                t.tr("Refresh", "刷新"),
                Some("RefreshIcon"),
                cx,
                |this, _, cx| this.refresh_live_hosting(cx),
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

fn render_start_confirm(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let narrow = this.settings.narrow_page;
    let busy = this.live_hosts.incoming.is_busy();
    let port_error = this.live_hosts.incoming.port_error;

    let port_control = this.live_hosts.incoming.port_input.as_ref().map(|input| {
        let mut block = field_block(
            t,
            t.tr(
                "TCP port (optional, default if empty)",
                "监听端口（留空使用默认端口）",
            ),
            styled_input(t, input, true, port_error).max_w(px(220.)),
        );
        if port_error {
            block = block.child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("danger"))
                    .child(SharedString::from(
                        t.tr(
                            "Port must be a whole number from 1 to 65535.",
                            "端口必须是 1 到 65535 之间的整数。",
                        )
                        .to_owned(),
                    )),
            );
        }
        block.mt(px(6.)).into_any_element()
    });

    let actions = if busy {
        row().child(status_pill(
            t,
            PillTone::Neutral,
            t.tr("Starting…", "开启中…"),
        ))
    } else {
        row()
            .gap(px(6.))
            .child(ghost_btn(
                t,
                "live-hosting-cancel-start",
                t.tr("Cancel", "取消"),
                cx,
                |this, _, cx| this.cancel_start_live_hosting(cx),
            ))
            .child(primary_btn(
                t,
                "live-hosting-confirm-start",
                t.tr("Confirm & listen", "确认并开启监听"),
                Some("Shield01Icon"),
                cx,
                |this, _, cx| this.confirm_start_live_hosting(cx),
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
        t.tr(
            "Confirm opening a direct local listener",
            "确认开启本机直连监听",
        ),
        Some(t.tr(
            "This opens a local TCP port on your LAN/VPN so approved devices can connect to sessions on this computer. No relay, auto-approval, terminal, or host-admin RPC is enabled; desktop sharing remains off unless explicitly authorized separately below, and listening stops when Kettu exits.",
            "将在局域网/VPN 打开本机 TCP 监听端口，供你手动批准的设备直连访问会话。不会开启中继、自动放行、终端或本机管理接口；本机桌面共享默认关闭，需在下方单独确认开启，且退出 Kettu 后自动关闭。",
        )),
        port_control,
        actions,
    )
}

fn render_listener_card(
    t: Theme,
    narrow: bool,
    busy: bool,
    snapshot: &Snapshot,
    cx: &mut Context<Workbench>,
) -> Div {
    let (pill_label, pill_tone) = match snapshot.state {
        HostState::Off => (t.tr("Off", "已关闭"), PillTone::Neutral),
        HostState::Listening => (t.tr("Listening", "监听中"), PillTone::Success),
        HostState::Failed => (t.tr("Unavailable", "不可用"), PillTone::Warning),
    };

    let detail = match snapshot.state {
        HostState::Off => t
            .tr(
                "Not listening. Enable when inviting another device.",
                "未开启监听，邀请其他设备时再手动开启。",
            )
            .to_owned(),
        HostState::Listening => {
            if snapshot.addresses.is_empty() {
                t.tr(
                    "Listening, but no direct LAN or VPN address is available yet; other devices cannot connect until a network interface is up.",
                    "正在监听，但暂未检测到可用局域网或 VPN 直连地址；网络就绪前其他设备无法连接。",
                )
                .to_owned()
            } else {
                let list = snapshot.addresses.join(", ");
                if t.zh {
                    format!("直连地址：{list}（退出 Kettu 后自动停止）")
                } else {
                    format!("Direct addresses: {list} (stops when Kettu exits)")
                }
            }
        }
        HostState::Failed => fail_reason_message(
            t,
            snapshot.reason.unwrap_or(FailReason::Other),
            snapshot.port,
        ),
    };

    let mut title_row = row()
        .flex_wrap()
        .gap(px(6.))
        .child(
            div()
                .text_size(px(t.ui))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-strong"))
                .child(SharedString::from(
                    t.tr("Direct session hosting", "本机直连会话托管")
                        .to_owned(),
                )),
        )
        .child(status_pill(t, pill_tone, pill_label));
    if let Some(port) = snapshot.port
        && snapshot.state == HostState::Listening
    {
        let label = if t.zh {
            format!("端口 {port}")
        } else {
            format!("Port {port}")
        };
        title_row = title_row.child(status_pill(t, PillTone::Neutral, &label));
    }

    let info = col().flex_1().min_w_0().gap(px(4.)).child(title_row).child(
        div()
            .text_size(px(t.ui - 1.))
            .line_height(px(17.))
            .text_color(t.c("shell-muted"))
            .child(SharedString::from(detail)),
    );

    let active_invite = snapshot
        .pairing
        .as_ref()
        .is_some_and(|p| matches!(p.state, InviteState::Waiting | InviteState::Confirm));

    let action = if busy {
        status_pill(t, PillTone::Neutral, t.tr("Working…", "处理中…")).into_any_element()
    } else {
        match snapshot.state {
            HostState::Off => primary_btn(
                t,
                "live-hosting-open-start",
                t.tr("Enable…", "开启监听…"),
                Some("Shield01Icon"),
                cx,
                |this, _, cx| this.open_start_live_hosting_confirm(cx),
            )
            .into_any_element(),
            HostState::Failed => secondary_btn(
                t,
                "live-hosting-retry-start",
                t.tr("Retry…", "重试…"),
                Some("RefreshIcon"),
                cx,
                |this, _, cx| this.open_start_live_hosting_confirm(cx),
            )
            .into_any_element(),
            HostState::Listening => {
                let mut btns = row().flex_wrap().gap(px(6.));
                if !active_invite {
                    btns = btns.child(primary_btn(
                        t,
                        "live-hosting-invite",
                        t.tr("Create invite", "生成邀请"),
                        Some("Link01Icon"),
                        cx,
                        |this, _, cx| this.create_live_hosting_invite(cx),
                    ));
                }
                btns.child(secondary_btn(
                    t,
                    "live-hosting-stop",
                    t.tr("Stop", "停止监听"),
                    None,
                    cx,
                    |this, _, cx| this.stop_live_hosting(cx),
                ))
                .into_any_element()
            }
        }
    };

    let row_el = if narrow {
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
            .child(info)
            .child(div().flex_shrink_0().child(action))
    };

    card(t).child(row_el)
}

fn render_pairing_card(
    t: Theme,
    narrow: bool,
    busy: bool,
    listening: bool,
    pairing: &IncomingPairing,
    now_ms: i64,
    cx: &mut Context<Workbench>,
) -> Div {
    let code_id = pairing.code_id;
    match pairing.state {
        InviteState::Waiting => {
            let expiry = format_invite_expiry(t, pairing.expires_at, now_ms);
            let title = if t.zh {
                format!("直连邀请等待接入 · {expiry}")
            } else {
                format!("Direct invite waiting · {expiry}")
            };
            let actions = if busy {
                row().child(status_pill(
                    t,
                    PillTone::Neutral,
                    t.tr("Working…", "处理中…"),
                ))
            } else {
                row()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(primary_btn(
                        t,
                        "live-hosting-copy-invite",
                        t.tr("Copy invite link", "复制邀请链接"),
                        Some("Copy01Icon"),
                        cx,
                        move |this, _, cx| this.copy_live_hosting_invite(code_id, cx),
                    ))
                    .child(ghost_btn(
                        t,
                        "live-hosting-cancel-invite",
                        t.tr("Cancel", "取消"),
                        cx,
                        move |this, _, cx| this.cancel_live_hosting_invite(code_id, cx),
                    ))
            };
            render_banner(
                t,
                narrow,
                BannerTone {
                    bg: t.c("info-tint"),
                    border: t.c("border-subtle"),
                    fg: t.c("shell-strong"),
                    glyph: "Link01Icon",
                },
                &title,
                Some(t.tr(
                    "For privacy, the invite link is never shown on screen. Click Copy invite link to place it in your clipboard once, then approve the device here after checking the 6-digit code.",
                    "为保护隐私，邀请链接不会在界面明文展示。请点击「复制邀请链接」单次写入剪贴板，对方连入后在此核对 6 位验证码再批准。",
                )),
                None,
                actions,
            )
        }
        InviteState::Confirm => {
            let name = pairing
                .name
                .as_deref()
                .unwrap_or_else(|| t.tr("Unknown device", "未知设备"));
            let platform = pairing
                .platform
                .as_deref()
                .map(device_platform_label)
                .unwrap_or("Unknown");
            let title = if t.zh {
                format!("确认配对设备：{name}（{platform}）")
            } else {
                format!("Approve pairing for {name} ({platform})?")
            };
            let code_badge = pairing.code.as_deref().map(|code| {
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
                row()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(danger_btn(
                        t,
                        "live-hosting-reject",
                        t.tr("Reject", "拒绝"),
                        false,
                        cx,
                        move |this, _, cx| this.answer_live_hosting_invite(code_id, false, cx),
                    ))
                    .child(primary_btn(
                        t,
                        "live-hosting-approve",
                        t.tr("Approve", "确认允许"),
                        Some("Shield01Icon"),
                        cx,
                        move |this, _, cx| this.answer_live_hosting_invite(code_id, true, cx),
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
                &title,
                Some(t.tr(
                    "Check that the device name and 6-digit verification code match on the other device before approving. Nothing is granted until you click Approve.",
                    "请核对对方设备名称与 6 位验证码完全一致后再允许接入；点击「确认允许」前不会授予任何权限。",
                )),
                code_badge,
                actions,
            )
        }
        InviteState::Added => {
            let name = pairing
                .name
                .as_deref()
                .unwrap_or_else(|| t.tr("device", "新设备"));
            let title = if t.zh {
                format!("已添加直连设备：{name}")
            } else {
                format!("Paired device added: {name}")
            };
            let actions = if !busy && listening {
                row().child(secondary_btn(
                    t,
                    "live-hosting-invite-again",
                    t.tr("New invite", "生成新邀请"),
                    Some("Link01Icon"),
                    cx,
                    |this, _, cx| this.create_live_hosting_invite(cx),
                ))
            } else {
                row()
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
                None,
                None,
                actions,
            )
        }
        InviteState::Void => {
            let actions = if !busy && listening {
                row().child(secondary_btn(
                    t,
                    "live-hosting-invite-retry",
                    t.tr("New invite", "重新生成邀请"),
                    Some("Link01Icon"),
                    cx,
                    |this, _, cx| this.create_live_hosting_invite(cx),
                ))
            } else {
                row()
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
                t.tr("Invite ended", "邀请已失效"),
                Some(void_reason_message(t, pairing.reason.as_deref())),
                None,
                actions,
            )
        }
    }
}

fn render_revoke_confirm(
    t: Theme,
    narrow: bool,
    busy: bool,
    confirm: &PendingRevoke,
    cx: &mut Context<Workbench>,
) -> Div {
    let title = if t.zh {
        format!("撤销设备“{}”的访问权限？", confirm.device_name)
    } else {
        format!("Revoke access for “{}”?", confirm.device_name)
    };
    let detail = if t.zh {
        format!(
            "将立即断开 {} 与本机的连接并移出允许列表，日后需重新邀请配对。",
            confirm.device_name
        )
    } else {
        format!(
            "{} disconnects immediately and can no longer reach sessions on this computer unless invited again.",
            confirm.device_name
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
                "live-hosting-cancel-revoke",
                t.tr("Cancel", "取消"),
                cx,
                |this, _, cx| this.cancel_revoke_hosting_device(cx),
            ))
            .child(danger_btn(
                t,
                "live-hosting-submit-revoke",
                t.tr("Revoke", "确认撤销"),
                true,
                cx,
                |this, _, cx| this.confirm_revoke_hosting_device(cx),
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

fn render_device_row(
    t: Theme,
    narrow: bool,
    busy: bool,
    idx: usize,
    device: &PairedDevice,
    confirm_revoke: Option<&PendingRevoke>,
    cx: &mut Context<Workbench>,
) -> Div {
    let staged = confirm_revoke.is_some_and(|c| c.device_id == device.id);
    let (status_label, status_tone) = if device.online {
        (t.tr("Connected", "在线"), PillTone::Success)
    } else {
        (t.tr("Offline", "离线"), PillTone::Neutral)
    };

    let info = row()
        .items_center()
        .gap(px(10.))
        .child(
            row()
                .w(px(30.))
                .h(px(30.))
                .flex_shrink_0()
                .justify_center()
                .rounded(px(8.))
                .bg(t.c("bg-subtle"))
                .child(icon(
                    device_platform_icon(&device.platform),
                    15.,
                    t.c("shell-muted"),
                )),
        )
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(t.ui))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("shell-strong"))
                                .child(SharedString::from(device.name.clone())),
                        )
                        .child(status_pill(t, status_tone, status_label)),
                )
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-muted"))
                        .child(SharedString::from(
                            device_platform_label(&device.platform).to_owned(),
                        )),
                ),
        );

    let action = if staged {
        status_pill(t, PillTone::Warning, t.tr("Pending confirm", "待确认")).into_any_element()
    } else if busy {
        status_pill(t, PillTone::Neutral, t.tr("Working…", "处理中…")).into_any_element()
    } else {
        let device_id = device.id.clone();
        danger_btn(
            t,
            ("live-hosting-revoke-device", idx),
            t.tr("Revoke", "撤销"),
            false,
            cx,
            move |this, _, cx| this.stage_revoke_hosting_device(device_id.clone(), cx),
        )
        .into_any_element()
    };

    let base = if narrow {
        col()
            .px(px(14.))
            .py(px(10.))
            .gap(px(8.))
            .child(info.w_full())
            .child(row().child(action))
    } else {
        row()
            .px(px(16.))
            .py(px(10.))
            .gap(px(12.))
            .justify_between()
            .child(info.flex_1().min_w_0())
            .child(div().flex_shrink_0().child(action))
    };
    base.when(idx > 0, |el| {
        el.border_t_1().border_color(t.c("border-subtle"))
    })
}

impl Workbench {
    pub(crate) fn render_live_hosting_section(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        if self.services_ready() {
            self.load_live_hosting(cx);
            self.ensure_live_hosting_inputs(window, cx);
        }

        let t = self.theme;
        let narrow = self.settings.narrow_page;
        let busy = self.live_hosts.incoming.is_busy();
        let mutating = self.live_hosts.incoming.is_mutating();
        let snapshot = self.live_hosts.incoming.snapshot.clone();
        let failed = self.live_hosts.incoming.failed;
        let last_error = self.live_hosts.incoming.last_error.clone();
        let last_notice = self.live_hosts.incoming.last_notice.clone();
        let confirm_start = self.live_hosts.incoming.confirm_start;
        let confirm_revoke = self.live_hosts.incoming.confirm_revoke.clone();

        let count = snapshot.as_ref().map(|s| s.devices.len());
        let right = if busy {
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
                "live-hosting-refresh",
                t.tr("Refresh", "刷新"),
                Some("RefreshIcon"),
                cx,
                |this, _, cx| this.refresh_live_hosting(cx),
            )
            .into_any_element()
        };

        let mut section = col().child(section_head(
            t,
            t.tr("Direct connections", "本机直连"),
            count,
            Some(right),
            Some(t.tr(
                "LAN or VPN only. Off on every launch.",
                "仅限局域网或 VPN，每次启动默认关闭。",
            )),
        ));

        let Some(snapshot) = snapshot else {
            if failed {
                let reason = last_error.as_deref().map_or_else(
                    || {
                        t.tr(
                            "Could not load local direct hosting status.",
                            "无法读取本机直连托管状态。",
                        )
                    },
                    |code| safe_error_message(t, code),
                );
                return section.child(empty_card(
                    t,
                    "AlertCircleIcon",
                    t.tr("Local direct hosting unavailable", "本机直连托管不可用"),
                    reason,
                    Some(
                        secondary_btn(
                            t,
                            "live-hosting-retry-initial",
                            t.tr("Retry", "重试"),
                            Some("RefreshIcon"),
                            cx,
                            |this, _, cx| this.refresh_live_hosting(cx),
                        )
                        .into_any_element(),
                    ),
                ));
            }
            return section.child(empty_card(
                t,
                "ComputerPhoneSyncIcon",
                t.tr("Checking local hosting status…", "正在读取本机直连状态…"),
                t.tr(
                    "Reading paired devices without opening any network port.",
                    "仅读取已配对设备，不会自动打开网络端口。",
                ),
                None,
            ));
        };

        if snapshot.plain_text_key {
            section = section.child(render_banner(
                t,
                narrow,
                BannerTone {
                    bg: t.c("settings-warn-bg"),
                    border: t.c("border-subtle"),
                    fg: t.c("settings-warn-ink"),
                    glyph: "Shield01Icon",
                },
                t.tr(
                    "Local host identity key stored without system encryption",
                    "本机托管身份密钥未启用系统加密",
                ),
                Some(t.tr(
                    "No system keyring is available here; the local host identity key is stored in a plaintext file readable only by your user account.",
                    "当前系统不可用钥匙串，本机托管所用的身份密钥已降级保存在仅当前用户可读的明文文件中。",
                )),
                None,
                row(),
            ));
        }

        if let Some(code) = last_error.as_deref() {
            section = section.child(render_error_banner(t, narrow, code, busy, cx));
        } else if let Some(notice) = last_notice.as_ref() {
            section = section.child(render_notice_banner(t, narrow, notice, cx));
        }

        section = section.child(render_listener_card(t, narrow, busy, &snapshot, cx));

        if confirm_start && snapshot.state != HostState::Listening {
            section = section.child(render_start_confirm(self, cx));
        }

        if let Some(pairing) = snapshot.pairing.as_ref() {
            let now_ms = now_unix_ms();
            section = section.child(render_pairing_card(
                t,
                narrow,
                busy,
                snapshot.state == HostState::Listening,
                pairing,
                now_ms,
                cx,
            ));
        }

        if let Some(confirm) = confirm_revoke.as_ref()
            && confirm.still_valid_for(&snapshot)
        {
            section = section.child(render_revoke_confirm(t, narrow, busy, confirm, cx));
        }

        if !snapshot.devices.is_empty() {
            let mut list = card(t);
            for (idx, device) in snapshot.devices.iter().enumerate() {
                list = list.child(render_device_row(
                    t,
                    narrow,
                    busy,
                    idx,
                    device,
                    confirm_revoke.as_ref(),
                    cx,
                ));
            }
            section = section.child(list);
        } else if snapshot.state == HostState::Listening {
            section = section.child(
                div()
                    .mt(px(8.))
                    .px(px(4.))
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(
                        t.tr(
                            "No devices are paired with this computer yet.",
                            "暂无与本机配对的设备。",
                        )
                        .to_owned(),
                    )),
            );
        }

        section
    }
}
