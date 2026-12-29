//! Remote access for this computer. Account discovery, direct access and
//! desktop sharing are independent controls.
use gpui::{Context, Div, FontWeight, Role, SharedString, Window, div, prelude::*, px};
use serde_json::json;

use super::super::view::{
    BannerTone, PillTone, empty_card, ghost_btn, render_banner, status_pill, styled_input,
};
use super::{
    ActionNotice, DeviceSession, HostState, PairedDevice, Snapshot, device_platform_icon,
    device_platform_label, now_unix_ms, power, safe_error_message, session_via_short,
};
use crate::{
    Workbench,
    routines_live::local_datetime,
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

fn render_notice_banner(
    t: Theme,
    narrow: bool,
    notice: &ActionNotice,
    cx: &mut Context<Workbench>,
) -> Div {
    let title = match notice {
        ActionNotice::DeviceRevoked(name) => {
            if t.zh {
                format!("已撤销设备“{name}”的访问权限")
            } else {
                format!("Removed access for {name}")
            }
        }
        ActionNotice::DeviceDisconnected(name) => {
            if t.zh {
                format!("已断开与“{name}”的连接")
            } else {
                format!("Disconnected {name}")
            }
        }
        ActionNotice::InviteCopied => t.tr("Invite link copied", "已复制邀请链接").to_owned(),
    };
    let detail = matches!(notice, ActionNotice::DeviceDisconnected(_))
        .then(|| t.setting("remote.topology.disconnect.deviceDone"));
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

pub(super) fn render_error_banner(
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

fn hosting_status(t: Theme, s: &Snapshot) -> String {
    if !s.enabled {
        return t.setting("remote.status.offLine").into();
    }
    let mut labels = vec![t.setting("remote.status.on").to_owned()];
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
        (0, _) if s.devices.is_empty() => t.setting("remote.status.noDevices").to_owned(),
        (0, _) => t.setting("remote.status.noneOnline").to_owned(),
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
        if app.live.is_none() {
            return app.preview_hosting_change(
                "enabled",
                &json!(!app.settings.remote_access),
                None,
                cx,
            );
        }
        if app
            .live_hosts
            .incoming
            .snapshot
            .as_ref()
            .is_some_and(|s| s.enabled)
        {
            app.stop_live_hosting(cx)
        } else {
            app.live_hosts.incoming.invite_after_start = false;
            app.start_live_hosting(cx)
        }
    })
    .aria_label(t.setting("remote.switch"));
    let title = t.setting("remote.switch");
    let status = row()
        .gap(px(12.))
        .child(
            div()
                .flex_shrink_0()
                .size(px(7.))
                .rounded_full()
                .bg(if !s.enabled {
                    t.c("border-strong")
                } else if s.can_invite() {
                    t.c("success")
                } else {
                    t.c("settings-warn-ink")
                }),
        )
        .child(
            description(t, hosting_status(t, s))
                .text_size(px(t.ui - 1.))
                .line_height(px(16.)),
        );
    let access = row()
        .id("remote-access")
        .min_h(px(60.))
        .when(rows.narrow, |d| {
            d.flex_col()
                .items_start()
                .py(px(12.))
                .px(px(14.))
                .gap(px(10.))
        })
        .when(!rows.narrow, |d| {
            d.py(px(10.)).pl(px(16.)).pr(px(12.)).gap(px(16.))
        })
        .child(
            row_label(t, title, None)
                .when(rows.narrow, |d| d.w_full())
                .child(status)
                .when(s.direct_enabled && !s.enabled, |el| {
                    el.child(
                        description(t, t.setting("remote.status.firewall"))
                            .text_size(px(t.ui - 1.))
                            .line_height(px(16.)),
                    )
                }),
        )
        .child(div().flex_shrink_0().child(toggle));
    let mut fields = card(t, true).child(rows.apply(access, "remote-access", t, true, title));
    if s.enabled {
        if let Some(input) = &state.name_input
            && !state.renaming_self
        {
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
                t.setting("remote.hostName.description")
            };
            fields = fields.child(setting_row(
                t,
                "remote-host-name",
                rows,
                false,
                t.setting("remote.hostName.name"),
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
            _ => t.setting("remote.preventSleep.description"),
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
                ("ac", t.setting("remote.preventSleep.ac")),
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
            t.setting("remote.preventSleep.name"),
            Some(sleep),
            options,
        ));
    }
    let installed = app
        .live_sharing
        .snapshot
        .as_ref()
        .is_some_and(|s| s.installed);
    let summary = match app.live_sharing.snapshot.as_ref() {
        None if app.live.is_none() => t.setting("remote.remoteDesktop.status.notInstalled"),
        None if app.live_sharing.failed => t.tr(
            "Could not read desktop sharing status",
            "无法读取远程桌面状态",
        ),
        None => t.tr("Checking status…", "正在读取状态…"),
        Some(s) if !s.supported => t.tr("Unavailable on this system", "当前系统不可用"),
        Some(s) => match s.state {
            SharingPhase::Installing | SharingPhase::Starting => t.tr("Preparing…", "正在准备…"),
            SharingPhase::Failed => t.tr("Action required", "需要检查远程桌面设置"),
            _ if !s.installed => t.setting("remote.remoteDesktop.status.notInstalled"),
            _ if !s.permissions_ready => {
                t.setting("remote.remoteDesktop.status.permissionsRequired")
            }
            SharingPhase::Off => t.setting("remote.remoteDesktop.status.off"),
            SharingPhase::Ready => t.setting("remote.remoteDesktop.status.ready"),
            SharingPhase::Sharing => t.tr("Desktop sharing is active", "正在共享此桌面"),
        },
    };
    let desktop = t.setting("remote.remoteDesktop.name");
    let manage = nav_row(
        t,
        ("remote-desktop-row", true, rows.narrow),
        Some(
            row()
                .size(px(24.))
                .rounded(px(7.))
                .justify_center()
                .bg(t.c("shell-ink"))
                .child(icon("ComputerIcon", 15., t.c("shell-card")))
                .into_any_element(),
        ),
        (desktop, Some(summary)),
        Some(if installed {
            t.setting("remote.remoteDesktop.manage")
        } else {
            t.setting("remote.remoteDesktop.install")
        }),
        cx,
        |app, window, cx| {
            use crate::{
                Page,
                catalog::{
                    MarketKindFilter, MarketSpace, MarketSubView, data::REMOTE_DESKTOP_PLUGIN_ID,
                },
                market_live::LiveDetailTarget,
            };
            if app.is_remote_workspace() {
                return;
            }
            app.navigate(Page::Marketplace, window, cx);
            if app.live.is_some() {
                app.ensure_live_market_loaded(cx);
                app.live_market.space = Some(MarketSpace::Discover);
                app.live_market.discover_kind = Some(MarketKindFilter::Plugins);
                app.open_live_market_detail(LiveDetailTarget::RemoteDesktop, cx);
            } else {
                app.catalog.market_space = MarketSpace::Discover;
                app.catalog.discover_kind = MarketKindFilter::Plugins;
                app.catalog.market_view =
                    MarketSubView::ItemDetail(REMOTE_DESKTOP_PLUGIN_ID.to_owned());
            }
            cx.notify();
        },
    );
    let fields = fields.child(
        rows.apply(manage, "remote-desktop-row", t, false, desktop)
            .role(Role::Button),
    );
    if !app.remote_desktop_preferences_available() {
        return fields;
    }
    desktop_preferences(app, fields, cx)
}

fn desktop_preferences(app: &Workbench, fields: Div, cx: &mut Context<Workbench>) -> Div {
    let t = app.theme;
    let rows = app.settings.row_state();
    let prefs = &app.settings.remote_desktop;
    let quality = match prefs.default_quality.as_str() {
        "smooth" => "smooth",
        "crisp" => "crisp",
        "native" => "native",
        _ => "auto",
    };
    let options = segmented(
        t,
        "hosting-desktop-quality",
        quality,
        &[
            ("smooth", t.setting("remote.remoteDesktop.quality.smooth")),
            ("auto", t.setting("remote.remoteDesktop.quality.auto")),
            ("crisp", t.setting("remote.remoteDesktop.quality.crisp")),
            ("native", t.setting("remote.remoteDesktop.quality.native")),
        ],
        cx,
        |app, value, _, cx| {
            if app.remote_desktop_preferences_available() {
                app.settings.remote_desktop.default_quality = value.to_owned();
                app.sync_live_settings(cx);
                cx.notify();
            }
        },
    );
    let mut toggle =
        |id: &'static str,
         label: &'static str,
         description: &'static str,
         checked: bool,
         set: fn(&mut crate::settings::RemoteDesktopPrefs, bool)| {
            let control = switch_btn(
                t,
                SharedString::from(format!("toggle-{id}")),
                checked,
                false,
                cx,
                move |app, _, cx| {
                    if app.remote_desktop_preferences_available() {
                        set(&mut app.settings.remote_desktop, !checked);
                        app.sync_live_settings(cx);
                        cx.notify();
                    }
                },
            )
            .aria_label(label);
            setting_row(t, id, rows, false, label, Some(description), control)
        };
    fields
        .child(setting_row(
            t,
            "remote-desktop-quality",
            rows,
            false,
            t.setting("remote.remoteDesktop.quality.name"),
            Some(t.setting("remote.remoteDesktop.quality.description")),
            options,
        ))
        .child(toggle(
            "remote-desktop-lock",
            t.setting("remote.remoteDesktop.lock.name"),
            t.setting("remote.remoteDesktop.lock.description"),
            prefs.auto_lock_on_disconnect,
            |prefs, checked| prefs.auto_lock_on_disconnect = checked,
        ))
        .child(toggle(
            "remote-desktop-clipboard",
            t.setting("remote.remoteDesktop.clipboard.name"),
            t.setting("remote.remoteDesktop.clipboard.description"),
            prefs.share_clipboard,
            |prefs, checked| prefs.share_clipboard = checked,
        ))
        .child(toggle(
            "remote-desktop-modifiers",
            t.setting("remote.remoteDesktop.modifiers.name"),
            t.setting("remote.remoteDesktop.modifiers.description"),
            prefs.smart_modifier_map,
            |prefs, checked| prefs.smart_modifier_map = checked,
        ))
}

pub(super) fn device_type(t: Theme, d: &PairedDevice) -> (&'static str, String) {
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

impl PairedDevice {
    pub(crate) fn search_label(&self, t: Theme) -> String {
        let (_, kind) = device_type(t, self);
        let platform = device_platform_label(&self.platform);
        let mut parts = vec![kind.as_str()];
        if let Some(model) = self.model.as_deref().filter(|m| !m.is_empty()) {
            parts.push(model);
        }
        if !platform.is_empty() && platform != kind {
            parts.push(platform);
        }
        parts.join(" · ")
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
    session: Option<&DeviceSession>,
    i: usize,
    now: i64,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = app.theme;
    let narrow = app.settings.narrow_page;
    let id = d.id.clone();
    let glyph = device_type(t, d).0;
    let (tone, status_text) = if d.online {
        let text = if let Some(sess) = session {
            let path = session_via_short(t, &sess.via);
            match sess.rtt {
                Some(rtt) => format!(
                    "{path} · {}",
                    t.setting("remote.topology.ms")
                        .replace("{{ms}}", &rtt.to_string())
                ),
                None => path.to_owned(),
            }
        } else {
            last_connection(t, d, now)
        };
        (PillTone::Success, text)
    } else if d.other_account {
        (
            PillTone::Warning,
            t.setting("remote.devices.otherAccount").to_owned(),
        )
    } else if let Some(left) = super::days_to_removal(d, now) {
        let key = if left == 1 && !t.zh {
            "remote.devices.removedIn_one"
        } else {
            "remote.devices.removedIn_other"
        };
        (
            PillTone::Warning,
            t.setting(key).replace("{{count}}", &left.to_string()),
        )
    } else {
        (PillTone::Neutral, last_connection(t, d, now))
    };
    let chip = status_pill(t, tone, &status_text);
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
        .child(description(t, d.search_label(t)).truncate());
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
        .child(icon("ArrowRight01Icon", 14., t.c("shell-faint")))
        .on_click(cx.listener(move |app, _, _, cx| {
            app.open_device_detail(id.clone(), cx);
        }));
    let wrap = crate::ui::test_target(col(), &format!("paired-device-{i}"));
    wrap.w_full()
        .min_w_0()
        .when(i > 0, |el| {
            el.border_t(px(0.5)).border_color(t.c("border-subtle"))
        })
        .child(header)
}

fn render_devices(app: &Workbench, s: &Snapshot, cx: &mut Context<Workbench>) -> Div {
    let t = app.theme;
    let state = &app.live_hosts.incoming;
    let count = s.devices.len();
    let add_button = |cx: &mut Context<Workbench>| {
        primary_btn(
            t,
            "live-hosting-create-invite",
            t.setting("remote.devices.add"),
            Some("Add01Icon"),
            cx,
            |app, _, cx| app.connect_phone(cx),
        )
    };
    let show_add = s.enabled && !state.is_busy();
    let heading = group_head(
        t,
        t.setting("remote.devices.group"),
        (count > 0).then_some(count),
        (show_add && count > 0).then(|| add_button(cx).into_any_element()),
        None,
    );
    let rows = app.settings.row_state();
    let target = if count > 0 && rows.flashed == Some("remote-add-device") {
        "remote-add-device"
    } else {
        "remote-devices"
    };
    let mut block = col().child(rows.apply(
        heading.id(target),
        target,
        t,
        true,
        t.setting("remote.devices.group"),
    ));
    if let Some(hint) = s.account_pairing_hint(t) {
        block = block.child(description(t, hint).mb(px(10.)));
    } else if s.enabled && !s.can_invite() {
        let hint = t.tr(
            "Connect a relay or enable direct access with a working LAN or VPN address to add a device.",
            "配对需要可用的连接。请连接中继，或开启直连并检查局域网或 VPN 地址。",
        );
        block = block.child(description(t, hint).mt(px(8.)));
    }
    if count == 0 {
        return block.child(card(t, false).child(setting_row(
            t,
            "remote-add-device",
            app.settings.row_state(),
            true,
            t.setting("remote.devices.emptyTitle"),
            Some(t.setting("remote.devices.emptyHint")),
            row().when(show_add, |el| el.child(add_button(cx))),
        )));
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
        list = list.child(render_device_row(app, d, s.session(&d.id), i, now, cx));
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
    let stale: Vec<(&PairedDevice, i64)> = s
        .devices
        .iter()
        .filter(|d| !d.online)
        .filter_map(|d| super::days_to_removal(d, now).map(|left| (d, left)))
        .collect();
    let stale_note = match stale.as_slice() {
        [] => t.setting("remote.devices.removalNote").to_owned(),
        [(device, left)] => {
            let key = if *left == 1 && !t.zh {
                "remote.devices.staleOne_one"
            } else {
                "remote.devices.staleOne_other"
            };
            let days = super::days_unseen(device, now).unwrap_or(0);
            t.setting(key)
                .replace("{{name}}", &device.name)
                .replace("{{days}}", &days.to_string())
                .replace("{{count}}", &left.to_string())
        }
        many => t
            .setting("remote.devices.staleMany")
            .replace("{{count}}", &many.len().to_string()),
    };
    block = block.child(description(t, stale_note).mt(px(8.)));
    block.when(!s.enabled, |el| {
        el.child(description(t, t.setting("remote.devices.addOff")).mt(px(10.)))
    })
}

impl Workbench {
    pub(crate) fn local_computer_row(&self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let state = &self.live_hosts.incoming;
        let Some(s) = state.snapshot.as_ref() else {
            return item(t, true).child(description(t, t.tr("Loading…", "正在读取…")));
        };
        let os = if cfg!(target_os = "windows") {
            "win32"
        } else if cfg!(target_os = "macos") {
            "darwin"
        } else {
            "linux"
        };
        let version = t
            .setting("hosts.version")
            .replace("{{version}}", env!("KETTU_APP_VERSION"));
        let mut meta = vec![
            t.setting("hosts.self.label"),
            super::super::platform_label(os),
            &version,
        ];
        if s.named && !self.sidebar.host_name.is_empty() && self.sidebar.host_name != s.name {
            meta.push(&self.sidebar.host_name);
        }
        let label = t.setting("hosts.rename.self");
        let body = if state.renaming_self
            && let Some(input) = &state.name_input
        {
            let input = input.clone();
            col()
                .flex_1()
                .min_w_0()
                .gap(px(4.))
                .child(styled_input(t, &input, false, state.name_error))
                .when(state.name_error, |el| {
                    el.child(
                        description(
                            t,
                            t.tr(
                                "Use up to 64 characters without line breaks.",
                                "请输入不超过 64 个字符的单行名称。",
                            ),
                        )
                        .text_color(t.c("danger")),
                    )
                })
                .when(!state.is_busy(), |el| {
                    el.child(
                        row()
                            .gap(px(6.))
                            .child(secondary_btn(
                                t,
                                "host-self-cancel",
                                t.tr("Cancel", "取消"),
                                None,
                                cx,
                                move |app, window, cx| {
                                    let state = &mut app.live_hosts.incoming;
                                    state.renaming_self = false;
                                    state.name_error = false;
                                    if let Some(s) = &state.snapshot {
                                        let current = s.name.clone();
                                        input.update(cx, |input, cx| {
                                            input.set_value(current, window, cx)
                                        });
                                    }
                                    cx.notify();
                                },
                            ))
                            .child(primary_btn(
                                t,
                                "host-self-save",
                                t.tr("Save", "保存"),
                                None,
                                cx,
                                |app, _, cx| app.save_hosting_name(cx),
                            )),
                    )
                })
        } else {
            col()
                .flex_1()
                .min_w_0()
                .child(
                    row()
                        .gap(px(6.))
                        .child(
                            row()
                                .id("host-self-edit")
                                .role(Role::Button)
                                .aria_label(label)
                                .min_w_0()
                                .cursor_pointer()
                                .gap(px(4.))
                                .child(
                                    div()
                                        .truncate()
                                        .line_height(px(20.))
                                        .text_size(px(t.ui))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("shell-strong"))
                                        .child(s.name.clone()),
                                )
                                .child(icon("PencilEdit02Icon", 13., t.c("shell-muted")))
                                .on_click(cx.listener(|app, _, window, cx| {
                                    let state = &mut app.live_hosts.incoming;
                                    if let Some(input) = &state.name_input
                                        && !state.is_busy()
                                    {
                                        state.renaming_self = true;
                                        input.update(cx, |input, cx| input.focus(window, cx));
                                        cx.notify();
                                    }
                                })),
                        )
                        .child(status_pill(
                            t,
                            PillTone::Neutral,
                            t.setting("hosts.self.badge"),
                        )),
                )
                .child(
                    description(t, meta.join(" · "))
                        .text_size(px(t.ui - 1.))
                        .line_height(px(16.))
                        .truncate(),
                )
        };
        let line = row()
            .id("remote-this-computer")
            .gap(px(12.))
            .min_h(px(60.))
            .px(px(16.))
            .py(px(10.))
            .child(
                row()
                    .size(px(24.))
                    .justify_center()
                    .rounded(px(7.))
                    .bg(t.c("shell-hover"))
                    .child(icon(super::super::platform_icon(os), 16., t.c("shell-ink"))),
            )
            .child(body);
        div().child(
            self.settings
                .row_state()
                .apply(line, "remote-this-computer", t, true, label),
        )
    }

    pub(crate) fn render_live_hosting_section(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        if self.live.is_some() {
            self.load_live_hosts(cx);
            self.load_live_hosting(cx);
            self.load_live_sharing(cx);
            self.ensure_hosting_ports(cx);
            self.ensure_listen_choices(cx);
        }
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
        let outbound_hosts = self
            .live_hosts
            .snapshot
            .as_ref()
            .map_or(0, |hosts| hosts.hosts.len());
        let mut section = col().w_full().min_w_0();
        if should_show_topology_card(s.enabled, s.devices.len(), outbound_hosts) {
            section = section.child(self.render_topology_card(window, cx));
        }
        section = section.child(render_identity(self, s, cx));
        if let Some(code) = &state.last_error {
            section = section.child(render_error_banner(
                t,
                self.settings.narrow_page,
                code,
                state.is_busy(),
                cx,
            ));
        } else if let Some(
            notice @ (ActionNotice::DeviceRevoked(_) | ActionNotice::DeviceDisconnected(_)),
        ) = &state.last_notice
            && !state.pair.open
        {
            section = section.child(render_notice_banner(
                t,
                self.settings.narrow_page,
                notice,
                cx,
            ));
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
        if s.enabled || !s.devices.is_empty() {
            section = section.child(render_devices(self, s, cx));
        }
        if s.enabled {
            section = section.child(self.render_hosting_pools(s, cx));
        }
        if let Some(hosts_snapshot) = self.live_hosts.snapshot.clone()
            && let Some(summary) = self.client_relay_summary(&hosts_snapshot, cx)
        {
            section = section.child(summary);
        }
        if s.enabled {
            section = section
                .child(self.render_direct(s, cx))
                .child(self.render_hosted_data(s, cx))
                .child(self.render_remote_permissions(s, cx));
        }
        section
    }
}

fn should_show_topology_card(
    inbound_enabled: bool,
    inbound_devices: usize,
    outbound_hosts: usize,
) -> bool {
    inbound_enabled || inbound_devices > 0 || outbound_hosts > 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topology_card_is_shown_for_outbound_hosts_even_when_inbound_is_off() {
        assert!(!should_show_topology_card(false, 0, 0));
        assert!(should_show_topology_card(false, 0, 1));
        assert!(should_show_topology_card(false, 1, 0));
        assert!(should_show_topology_card(true, 0, 0));
    }
}
