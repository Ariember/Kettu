//! Remote access for this computer. Account discovery, direct access and
//! desktop sharing are independent controls.
use gpui::{
    ClipboardItem, Context, Div, FontWeight, Role, SharedString, Window, div, prelude::*, px,
};
use serde_json::json;

use super::super::view::{
    BannerTone, PillTone, danger_btn, empty_card, ghost_btn, render_banner, status_pill,
    styled_input,
};
use super::{
    ActionNotice, FailReason, HostState, PairedDevice, PendingRevoke, Snapshot,
    device_platform_icon, device_platform_label, fail_reason_message, now_unix_ms, power,
    safe_error_message,
};
use crate::{
    Workbench,
    routines_live::{format_timestamp_short, local_datetime},
    settings::controls::{
        card, group_head, nav_row, primary_btn, row_label, secondary_btn, segmented, setting_row,
        switch_btn,
    },
    sharing_live::SharingPhase,
    ui::{Theme, col, icon, row},
    usage_live::format_relative_ago,
};

const DEVICES_PER_PAGE: usize = 12;

pub(super) fn description(t: Theme, text: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .text_color(t.c("shell-muted"))
        .text_size(px(t.ui - 0.5))
        .line_height(px(18.))
        .child(text.into())
}

pub(super) fn item(t: Theme, first: bool) -> Div {
    col()
        .w_full()
        .min_w_0()
        .py(px(12.))
        .px(px(16.))
        .gap(px(8.))
        .when(!first, |el| {
            el.border_t(px(0.5)).border_color(t.c("border-subtle"))
        })
}

fn render_notice_banner(t: Theme, narrow: bool, name: &str, cx: &mut Context<Workbench>) -> Div {
    let title = if t.zh {
        format!("已撤销设备“{name}”的访问权限")
    } else {
        format!("Removed access for {name}")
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
        None,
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

fn render_start_confirm(app: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = app.theme;
    let state = &app.live_hosts.incoming;
    let mut actions = row().gap(px(6.)).flex_wrap();
    if state.is_busy() {
        actions = actions.child(status_pill(
            t,
            PillTone::Neutral,
            t.tr("Starting…", "正在开启…"),
        ));
    } else {
        actions = actions
            .child(ghost_btn(
                t,
                "live-hosting-cancel-start",
                t.tr("Cancel", "取消"),
                cx,
                |app, _, cx| app.cancel_start_live_hosting(cx),
            ))
            .child(primary_btn(
                t,
                "live-hosting-confirm-start",
                if state.invite_after_start {
                    t.tr("Enable and pair", "开启并配对")
                } else {
                    t.tr("Enable", "确认开启")
                },
                None,
                cx,
                |app, _, cx| app.confirm_start_live_hosting(cx),
            ));
    }
    let detail = t.tr(
        "Paired devices can use sessions on this computer through the connections enabled below. New devices need your approval. Desktop sharing is separate.",
        "已配对设备可以通过下方启用的直连或中继访问本机会话。新设备需要你确认，远程桌面需另行授权。",
    );
    render_banner(
        t,
        app.settings.narrow_page,
        BannerTone {
            bg: t.c("settings-warn-bg"),
            border: t.c("border-subtle"),
            fg: t.c("shell-ink"),
            glyph: "Shield01Icon",
        },
        t.tr(
            "Enable remote access until you quit Kettu?",
            "开启远程访问，直到退出 Kettu？",
        ),
        Some(detail),
        None,
        actions,
    )
}

fn hosting_status(t: Theme, s: &Snapshot) -> String {
    if !s.enabled {
        return t
            .tr(
                "Off · Enable to connect a phone or another computer.",
                "已关闭 · 开启后可用手机或其他电脑连接。",
            )
            .into();
    }
    let mut labels = vec![t.tr("On", "已打开").to_owned()];
    if s.relayed() {
        labels.push(t.tr("Reachable remotely", "在哪都连得上").to_owned());
    } else if s.relay.pools.iter().any(|p| p.state == "connecting") {
        labels.push(t.tr("Connecting to relay…", "正在连接中继…").to_owned());
    } else if s.state == HostState::Listening {
        labels.push(t.tr("Direct only", "仅限直连").to_owned());
    } else {
        labels.push(t.tr("No connection available", "暂无可用连接").to_owned());
    }
    if s.state == HostState::Listening
        && let Some(port) = s.port
    {
        labels.push(if t.zh {
            format!("在端口 {port} 监听")
        } else {
            format!("Listening on port {port}")
        });
    }
    if s.state == HostState::Failed {
        labels.push(t.tr("Direct connection failed", "直连监听失败").to_owned())
    }
    let count = s.devices.iter().filter(|d| d.online).count();
    labels.push(match (count, t.zh) {
        (0, _) => t.tr("No devices online", "没有设备在线").to_owned(),
        (_, true) => format!("{count} 台设备在线"),
        (1, false) => "1 device online".to_owned(),
        _ => format!("{count} devices online"),
    });
    labels.join(" · ")
}

fn render_identity(app: &Workbench, s: &Snapshot, cx: &mut Context<Workbench>) -> Div {
    let t = app.theme;
    let state = &app.live_hosts.incoming;
    let rows = app.settings.row_state();
    let busy = state.is_busy();
    let toggle = switch_btn(t, "hosting-toggle", s.enabled, busy, cx, |app, _, cx| {
        let state = &app.live_hosts.incoming;
        if state.snapshot.as_ref().is_some_and(|s| s.enabled) {
            app.stop_live_hosting(cx)
        } else if state.confirm_start {
            app.cancel_start_live_hosting(cx)
        } else {
            app.open_start_live_hosting_confirm(cx)
        }
    })
    .aria_label(t.tr("Remote access", "远程访问"));
    let title = t.tr("Remote access", "远程访问");
    let status = row()
        .gap(px(7.))
        .when(s.enabled, |el| {
            el.child(
                div()
                    .flex_shrink_0()
                    .size(px(7.))
                    .rounded_full()
                    .bg(if s.can_invite() {
                        t.c("success")
                    } else {
                        t.c("settings-warn-ink")
                    }),
            )
        })
        .child(description(t, hosting_status(t, s)).text_size(px(t.ui - 1.)));
    let access = row()
        .id("remote-access")
        .min_h(px(60.))
        .py(px(10.))
        .pl(px(16.))
        .pr(px(12.))
        .gap(px(16.))
        .child(row_label(t, title, None).child(status))
        .child(div().flex_shrink_0().child(toggle));
    let mut fields = card(t, true).child(rows.apply(access, "remote-access", t, true, title));
    if state.confirm_start && !state.invite_after_start {
        fields = fields.child(render_start_confirm(app, cx));
    }
    if let Some(input) = &state.name_input {
        let unsaved = input.read(cx).value().as_str() != s.name;
        let name_field = row()
            .gap(px(6.))
            .child(
                styled_input(t, input, false, state.name_error).w(px(if rows.narrow {
                    175.
                } else if unsaved {
                    185.
                } else {
                    245.
                })),
            )
            .when(unsaved && !busy, |el| {
                el.child(secondary_btn(
                    t,
                    "hosting-save-name",
                    if input.read(cx).value().trim().is_empty() {
                        t.tr("Reset", "重置")
                    } else {
                        t.tr("Save", "保存")
                    },
                    None,
                    cx,
                    |app, _, cx| app.save_hosting_name(cx),
                ))
            });
        let text = if state.name_error {
            t.tr(
                "Use up to 64 characters without line breaks.",
                "请输入不超过 64 个字符的单行名称。",
            )
        } else {
            t.tr(
                "The name shown on your devices.",
                "你的设备上显示的这台电脑的名字。",
            )
        };
        fields = fields.child(setting_row(
            t,
            "remote-this-computer",
            rows,
            false,
            t.tr("Computer name", "这台电脑的名字"),
            Some(text),
            name_field,
        ));
    }
    let sleep = match state.power.state {
        power::State::Failed => t.tr(
            "The system could not prevent idle sleep. Check your power settings.",
            "系统未能阻止空闲休眠，请检查电源设置。",
        ),
        power::State::WaitingForAc => t.tr(
            "On battery. Idle sleep will be prevented when plugged in.",
            "当前使用电池，接通电源后将阻止空闲休眠。",
        ),
        _ => t.tr(
            "Keep this computer reachable while locked or idle. Normal sleep resumes when you turn off remote access or quit Kettu.",
            "开启远程访问时防止这台电脑在锁屏或空闲后休眠断网。关闭远程访问或退出应用后自动恢复。",
        ),
    };
    let current = match s.prevent_sleep.as_str() {
        "ac" => "ac",
        "always" => "always",
        _ => "off",
    };
    let options = segmented(
        t,
        "hosting-sleep",
        current,
        &[
            ("off", t.tr("Off", "关闭")),
            ("ac", t.tr("Plugged in", "仅接通电源时")),
            ("always", t.tr("Always", "始终")),
        ],
        cx,
        |app, value, _, cx| app.configure_hosting("preventSleep", json!(value), None, cx),
    );
    fields = fields.child(setting_row(
        t,
        "remote-prevent-sleep",
        rows,
        false,
        t.tr("Prevent idle sleep", "防止系统空闲休眠"),
        Some(sleep),
        options,
    ));
    let summary = match app.live_sharing.snapshot.as_ref() {
        None if app.live_sharing.failed => t.tr(
            "Could not read desktop sharing status",
            "无法读取远程桌面状态",
        ),
        None => t.tr("Checking status…", "正在读取状态…"),
        Some(s) if !s.supported => t.tr("Unavailable on this system", "当前系统不可用"),
        Some(s) => match s.state {
            SharingPhase::Ready => t.tr(
                "Ready for paired devices",
                "已就绪 · 已配对设备可连接此桌面",
            ),
            SharingPhase::Sharing => t.tr("Desktop sharing is active", "正在共享此桌面"),
            SharingPhase::Installing | SharingPhase::Starting => t.tr("Preparing…", "正在准备…"),
            SharingPhase::Failed => t.tr("Action required", "需要检查远程桌面设置"),
            SharingPhase::Off => t.tr(
                "Off · Manage viewing and control permissions",
                "已关闭 · 管理查看和控制权限",
            ),
        },
    };
    fields.child(nav_row(
        t,
        ("hosting-sharing", false),
        Some(
            row()
                .size(px(24.))
                .rounded(px(7.))
                .justify_center()
                .bg(t.c("shell-ink"))
                .child(icon("ComputerIcon", 15., t.c("shell-card")))
                .into_any_element(),
        ),
        (t.tr("Remote desktop", "远程桌面"), Some(summary)),
        Some(if state.show_sharing {
            t.tr("Hide", "收起")
        } else {
            t.tr("Manage", "管理")
        }),
        cx,
        |app, _, cx| {
            let state = &mut app.live_hosts.incoming;
            state.show_sharing = !state.show_sharing;
            cx.notify();
        },
    ))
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

fn device_type(t: Theme, d: &PairedDevice) -> (&'static str, String) {
    let kind = if d.kind.is_empty() {
        &d.platform
    } else {
        &d.kind
    };
    match kind.to_ascii_lowercase().as_str() {
        "ios" => ("AppleMark", t.tr("iOS app", "iOS 应用").into()),
        "android" => ("AndroidIcon", t.tr("Android app", "Android 应用").into()),
        "harmonyos" => ("SmartPhone01Icon", "HarmonyOS".to_owned()),
        "web" => ("Globe02Icon", t.tr("Web client", "网页端").into()),
        _ => (
            device_platform_icon(&d.platform),
            device_platform_label(&d.platform).to_owned(),
        ),
    }
}

fn last_connection(t: Theme, d: &PairedDevice, now: i64) -> String {
    if d.online {
        return t.tr("Online", "在线").into();
    }
    let Some(at) = d.last_connected_at else {
        return t.tr("Paired", "已配对").into();
    };
    let day = local_datetime(at).date();
    let today = local_datetime(now).date();
    let time = if day == today || Some(day) == today.previous_day() {
        let date = local_datetime(at);
        let label = if day == today {
            t.tr("Today", "今天")
        } else {
            t.tr("Yesterday", "昨天")
        };
        format!("{label} {:02}:{:02}", date.hour(), date.minute())
    } else {
        format_relative_ago(at, now, t)
    };
    if t.zh {
        format!("{time} 连接过")
    } else {
        format!("Last seen {time}")
    }
}

fn render_device_row(
    app: &Workbench,
    d: &PairedDevice,
    i: usize,
    now: i64,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = app.theme;
    let state = &app.live_hosts.incoming;
    let narrow = app.settings.narrow_page;
    let expanded = state.expanded_device.as_ref() == Some(&d.id);
    let id = d.id.clone();
    let (glyph, kind) = device_type(t, d);
    let chip = status_pill(
        t,
        if d.online {
            PillTone::Success
        } else {
            PillTone::Neutral
        },
        &last_connection(t, d, now),
    );
    let title = col()
        .min_w_0()
        .flex_1()
        .gap(px(3.))
        .child(
            div()
                .truncate()
                .text_size(px(t.ui))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("shell-strong"))
                .child(SharedString::new(&d.name)),
        )
        .child(description(t, kind).truncate());
    let content = if narrow {
        title.child(row().child(chip))
    } else {
        row()
            .flex_1()
            .min_w_0()
            .gap(px(8.))
            .child(title)
            .child(chip)
    };
    let header = row()
        .id(("hosting-device", i))
        .role(Role::Button)
        .aria_label(SharedString::new(&d.name))
        .focusable()
        .tab_stop(true)
        .cursor_pointer()
        .px(px(16.))
        .min_h(px(60.))
        .py(px(11.))
        .gap(px(12.))
        .hover(|el| el.bg(t.c("shell-hover")))
        .focus_visible(|el| el.bg(t.c("shell-hover")))
        .child(
            row()
                .w(px(24.))
                .flex_shrink_0()
                .justify_center()
                .child(icon(glyph, 18., t.c("shell-muted"))),
        )
        .child(content)
        .child(icon(
            if expanded {
                "ArrowDown01Icon"
            } else {
                "ArrowRight01Icon"
            },
            14.,
            t.c("shell-faint"),
        ))
        .on_click(cx.listener(move |app, _, _, cx| {
            let state = &mut app.live_hosts.incoming;
            state.confirm_revoke = None;
            state.expanded_device = (!expanded).then(|| id.clone());
            cx.notify();
        }));
    let mut block = col()
        .w_full()
        .min_w_0()
        .when(i > 0, |el| {
            el.border_t(px(0.5)).border_color(t.c("border-subtle"))
        })
        .child(header);
    if expanded {
        let id = d.id.clone();
        let mut info = vec![device_platform_label(&d.platform).to_owned()];
        if let Some(model) = &d.model
            && !model.is_empty()
        {
            info.push(model.clone());
        }
        if let Some(since) = d.added_at {
            let date = format_timestamp_short(since, t);
            info.push(if t.zh {
                format!("{date} 添加")
            } else {
                format!("Added {date}")
            });
        }
        let mut detail = row()
            .px(px(16.))
            .pb(px(12.))
            .justify_between()
            .gap(px(10.))
            .flex_wrap()
            .child(description(t, info.join(" · ")));
        if let Some(confirm) = state.confirm_revoke.as_ref().filter(|c| c.device_id == id) {
            block = block.child(render_revoke_confirm(
                t,
                narrow,
                state.is_busy(),
                confirm,
                cx,
            ));
        } else {
            detail = detail.child(danger_btn(
                t,
                ("hosting-revoke", i),
                t.tr("Remove device", "移除设备"),
                false,
                cx,
                move |app, _, cx| app.stage_revoke_hosting_device(id.clone(), cx),
            ));
        }
        block = block.child(detail);
    }
    block
}

fn render_devices(app: &Workbench, s: &Snapshot, cx: &mut Context<Workbench>) -> Div {
    let t = app.theme;
    let state = &app.live_hosts.incoming;
    let count = s.devices.len();
    let add = if state.is_busy() {
        status_pill(
            t,
            PillTone::Neutral,
            if state.is_mutating() {
                t.tr("Updating…", "更新中…")
            } else {
                t.tr("Connecting…", "正在连接…")
            },
        )
        .into_any_element()
    } else {
        primary_btn(
            t,
            "live-hosting-create-invite",
            t.tr("Add device…", "添加设备…"),
            Some("Add01Icon"),
            cx,
            |app, _, cx| {
                if app
                    .live_hosts
                    .incoming
                    .snapshot
                    .as_ref()
                    .is_some_and(|s| s.enabled)
                {
                    app.create_live_hosting_invite(cx);
                } else {
                    app.open_start_live_hosting_confirm(cx);
                    app.live_hosts.incoming.invite_after_start = true;
                }
            },
        )
        .into_any_element()
    };
    let mut block = col().child(group_head(
        t,
        t.tr("Devices", "设备"),
        Some(count),
        Some(add),
        None,
    ));
    if state.invite_after_start && state.confirm_start {
        block = block.child(render_start_confirm(app, cx));
    }
    if s.enabled && !s.can_invite() {
        let hint = t.tr(
            "Connect a relay or enable direct access with a working LAN or VPN address to add a device.",
            "配对需要可用的连接。请连接中继，或开启直连并检查局域网或 VPN 地址。",
        );
        block = block.child(description(t, hint).mt(px(8.)));
    }
    if count == 0 {
        let empty = t.tr(
            "No devices paired yet. Add a phone or computer with a QR code or an invitation link.",
            "还没有配对设备。点击「添加设备」，用手机扫码或在其他电脑上打开邀请链接。",
        );
        return block.child(
            card(t, false).child(
                row()
                    .gap(px(12.))
                    .p(px(16.))
                    .child(icon("SmartPhone01Icon", 22., t.c("shell-muted")))
                    .child(description(t, empty)),
            ),
        );
    }
    let pages = count.div_ceil(DEVICES_PER_PAGE);
    let page = state.device_page.min(pages - 1);
    let now = now_unix_ms();
    let mut list = card(t, false);
    for (i, d) in s
        .devices
        .iter()
        .skip(page * DEVICES_PER_PAGE)
        .take(DEVICES_PER_PAGE)
        .enumerate()
    {
        list = list.child(render_device_row(app, d, i, now, cx));
    }
    block = block.child(list);
    if pages > 1 {
        let mut buttons = row().justify_end().mt(px(6.)).gap(px(10.));
        if page > 0 {
            buttons = buttons.child(ghost_btn(
                t,
                "devices-previous",
                t.tr("Previous", "上一页"),
                cx,
                move |app, _, cx| {
                    app.live_hosts.incoming.device_page = page - 1;
                    cx.notify()
                },
            ))
        }
        buttons = buttons.child(description(t, format!("{} / {pages}", page + 1)));
        if page + 1 < pages {
            buttons = buttons.child(ghost_btn(
                t,
                "devices-next",
                t.tr("Next", "下一页"),
                cx,
                move |app, _, cx| {
                    app.live_hosts.incoming.device_page = page + 1;
                    cx.notify()
                },
            ))
        }
        block = block.child(buttons);
    }
    block.child(
        description(
            t,
            t.tr(
                "Devices are removed after 90 days without a connection.",
                "90 天没有连接的设备会被移除。",
            ),
        )
        .mt(px(10.)),
    )
}

fn render_direct(app: &Workbench, s: &Snapshot, cx: &mut Context<Workbench>) -> Div {
    let t = app.theme;
    let state = &app.live_hosts.incoming;
    let rows = app.settings.row_state();
    let on = s.direct_enabled;
    let toggle = switch_btn(
        t,
        "hosting-direct",
        on,
        state.is_busy(),
        cx,
        move |app, _, cx| app.configure_hosting("direct", json!(!on), None, cx),
    )
    .aria_label(t.tr("Direct connection", "直连"));
    let head = group_head(t, t.tr("Direct connection", "直连"), None, None, None);
    let mut list = card(t, false).child(setting_row(
        t,
        "remote-direct",
        crate::settings::controls::RowState { narrow: false, ..rows },
        true,
        t.tr("Direct connection", "直连"),
        Some(t.tr(
            "Connect over TCP on the same network, a VPN, or a forwarded port. HTTPS-only tunnels cannot carry this connection.",
            "在同一网络、VPN 或你转发的端口上连接。使用 TCP，只转发 HTTPS 的隧道无法连接。",
        )),
        toggle,
    ));
    if on && let Some(input) = &state.port_input {
        let changed = input.read(cx).value().as_str()
            != s.configured_port.map(|n| n.to_string()).unwrap_or_default();
        let mut controls = row()
            .gap(px(8.))
            .child(styled_input(t, input, true, state.port_error).w(px(95.)));
        if !state.is_busy() {
            if changed {
                controls = controls.child(secondary_btn(
                    t,
                    "hosting-port-save",
                    t.tr("Apply", "应用"),
                    None,
                    cx,
                    |app, _, cx| app.save_hosting_port(cx),
                ));
            } else if s.state == HostState::Failed {
                controls = controls.child(secondary_btn(
                    t,
                    "hosting-port-retry",
                    t.tr("Retry", "重试"),
                    None,
                    cx,
                    |app, _, cx| app.configure_hosting("direct", json!(true), None, cx),
                ));
            }
        }
        let error = if state.port_error {
            Some(
                t.tr(
                    "Enter a port from 1024 to 65535.",
                    "请输入 1024 至 65535 之间的端口。",
                )
                .to_owned(),
            )
        } else if s.state == HostState::Failed {
            Some(fail_reason_message(
                t,
                s.reason.unwrap_or(FailReason::Other),
                s.port,
            ))
        } else {
            None
        };
        let note = if changed && s.enabled {
            t.tr(
                "Changing the port disconnects devices and stops sharing.",
                "更换端口会断开已连接的设备并停止共享。",
            )
        } else {
            t.tr(
                "Chosen automatically the first time and kept for later connections.",
                "第一次随机选定，之后保持不变。",
            )
        };
        list = list.child(setting_row(
            t,
            "remote-port",
            rows,
            false,
            t.tr("Port", "端口"),
            Some(note),
            controls,
        ));
        if let Some(error) = error {
            list = list.child(
                description(t, error)
                    .px(px(16.))
                    .pb(px(10.))
                    .text_color(t.c("danger")),
            );
        }
    }
    if s.state == HostState::Listening {
        let mut urls = col()
            .w_full()
            .gap(px(6.))
            .mt(px(2.))
            .rounded(px(9.))
            .p(px(10.))
            .bg(t.c("bg-subtle"));
        if s.addresses.is_empty() {
            urls = urls.child(description(
                t,
                t.tr(
                    "No LAN or VPN address found.",
                    "未找到可用的局域网或 VPN 地址。",
                ),
            ));
        }
        for (i, address) in s.addresses.iter().enumerate() {
            let value = address.clone();
            urls = urls.child(
                row()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family("JetBrains Mono")
                            .text_size(px(t.ui))
                            .child(SharedString::new(address)),
                    )
                    .child(ghost_btn(
                        t,
                        ("hosting-copy-address", i),
                        if state.copied_address.as_ref() == Some(address) {
                            t.tr("Copied", "已复制")
                        } else {
                            t.tr("Copy", "复制")
                        },
                        cx,
                        move |app, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(value.clone()));
                            app.live_hosts.incoming.copied_address = Some(value.clone());
                            cx.notify();
                        },
                    )),
            );
        }
        list = list.child(
            item(t, false)
                .child(t.tr("Addresses devices will try", "设备会尝试的地址"))
                .child(description(
                    t,
                    t.tr(
                        "LAN and VPN addresses found on this computer.",
                        "在这台电脑上找到的内网和 VPN 地址。",
                    ),
                ))
                .child(urls),
        );
    }
    col().child(head).child(list)
}

impl Workbench {
    pub(crate) fn render_live_hosting_section(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        self.load_live_hosting(cx);
        self.load_live_sharing(cx);
        self.sync_hosting_inputs(window, cx, None, None);
        let t = self.theme;
        let state = &self.live_hosts.incoming;
        let Some(s) = state.snapshot.as_ref() else {
            return if state.failed {
                empty_card(
                    t,
                    "AlertCircleIcon",
                    t.tr("Remote access unavailable", "无法读取远程访问状态"),
                    safe_error_message(t, state.last_error.as_deref().unwrap_or_default()),
                    Some(
                        secondary_btn(
                            t,
                            "live-hosting-retry-initial",
                            t.tr("Retry", "重试"),
                            Some("RefreshIcon"),
                            cx,
                            |app, _, cx| app.refresh_live_hosting(cx),
                        )
                        .into_any_element(),
                    ),
                )
            } else {
                card(t, true).child(item(t, true).child(description(
                    t,
                    t.tr("Loading remote access…", "正在读取远程访问设置…"),
                )))
            };
        };
        let mut section = col().w_full().min_w_0().child(render_identity(self, s, cx));
        if let Some(code) = &state.last_error {
            section = section.child(render_error_banner(
                t,
                self.settings.narrow_page,
                code,
                state.is_busy(),
                cx,
            ));
        } else if let Some(ActionNotice::DeviceRevoked(name)) = &state.last_notice
            && !state.pair.open
        {
            section = section.child(render_notice_banner(t, self.settings.narrow_page, name, cx));
        }
        if s.plain_text_key {
            let warning = t.tr(
                "Secure storage is unavailable. The host identity is stored unencrypted on this computer.",
                "系统安全存储不可用，本机身份密钥以明文存储在这台电脑上。",
            );
            section = section.child(
                description(t, warning)
                    .mt(px(10.))
                    .text_color(t.c("settings-warn-ink")),
            );
        }
        let devices = render_devices(self, s, cx);
        let pools = self.render_hosting_pools(s, cx);
        let direct = render_direct(self, s, cx);
        if state.show_sharing {
            section = section.child(self.render_live_sharing_section(cx));
        }
        section.child(devices).child(pools).child(direct)
    }
}
