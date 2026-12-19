//! Relay failover order, per-node reachability and account visibility.
use gpui::{
    AnyElement, Context, CursorStyle, Div, Empty, FontWeight, Role, SharedString, div, prelude::*,
    px,
};
use gpui_component::tooltip::Tooltip;
use serde_json::json;

use super::{
    PendingKind, RelayPool, Snapshot,
    view::{description, item},
};
use crate::{
    Workbench,
    settings::{
        SectionId,
        controls::{
            PillTone, card, danger_btn, ghost_btn, group_head, primary_btn, secondary_btn,
            setting_row, status_pill, switch_btn,
        },
    },
    ui::{Theme, col, icon, row},
};

fn connection(t: Theme, state: &str) -> &'static str {
    match state {
        "connected" => t.tr("Connected", "已连接"),
        "connecting" => t.tr("Connecting…", "连接中…"),
        "retrying" => t.tr("Reconnecting…", "正在重连…"),
        "standby" => t.tr("Standby", "备用"),
        "refused" => t.tr("Refused", "连接被拒绝"),
        "conflict" => t.tr("Identity in use", "身份已在使用"),
        "upgrade" => t.tr("Plan required", "需升级套餐"),
        "missing_key" => t.tr("Missing access key", "缺少密钥"),
        "awaiting_regions" => t.tr("Waiting for region list", "等待区域列表"),
        "no_regions" => t.tr("No available regions", "暂无可用区域"),
        "off" => t.tr("Off", "已关闭"),
        _ => t.tr("Unavailable", "不可用"),
    }
}

fn issue_label(t: Theme, issue: &str) -> &'static str {
    match issue {
        "signed_out" => t.tr(
            "Sign in to Kettu to use the free sponsored relay pool.",
            "登录 Kettu 账号即可使用免费的赞助中继池。",
        ),
        "cloud_disabled" => t.tr(
            "Turn on Kettu cloud in Account to use Kettu relays.",
            "请在「账号」中打开 Kettu 云服务，再连接官方中继。",
        ),
        "unsupported" => t.tr(
            "This build does not support Kettu relay access.",
            "当前版本不支持连接 Kettu 中继。",
        ),
        "unauthorized" => t.tr(
            "Relay authorization failed. Check your Kettu account.",
            "中继授权失败，请检查 Kettu 账号状态。",
        ),
        "identity" => t.tr(
            "Could not read the relay identity or keys. Check secure storage.",
            "无法读取中继身份或密钥，请检查系统安全存储。",
        ),
        "account_changed" => t.tr(
            "The account changed. Check the signed-in account before reconnecting.",
            "账号已更换，请核对当前登录账号后重新连接。",
        ),
        "regions" => t.tr(
            "Could not verify or load the list of relay regions.",
            "无法加载或验证官方中继区域列表。",
        ),
        "conflict" => t.tr(
            "Another host is using this relay identity. Close the other instance before reconnecting.",
            "另一台主机正在使用此中继身份。请先关闭另一实例，再重新连接。",
        ),
        "refused" => t.tr(
            "A relay refused the connection. Check your account or private relay key and retry.",
            "中继拒绝了连接，请检查账号或自建中继密钥后重试。",
        ),
        "retrying" => t.tr(
            "A relay is reconnecting automatically. You can also retry now.",
            "中继正在自动重连，也可以立即重试。",
        ),
        _ => t.tr(
            "Could not reach Kettu relay services. Check the network and retry.",
            "无法连接 Kettu 官方中继服务，请检查网络后重试。",
        ),
    }
}

struct PoolDrag(String);

fn grip(t: Theme, index: usize, pool: &RelayPool, busy: bool) -> impl IntoElement {
    let tip = t.tr("Drag to reorder", "拖动调整顺序");
    let source = PoolDrag(pool.slot.clone());
    let handle = row();
    #[cfg(feature = "visual-tests")]
    let handle = crate::ui::test_target(handle, &format!("hosting-grip-{}", pool.slot));
    handle
        .id(("hosting-grip", index))
        .w(px(14.))
        .h(px(32.))
        .flex_none()
        .justify_center()
        .rounded(px(4.))
        .when(!busy, |el| {
            el.cursor(CursorStyle::OpenHand)
                .hover(|el| el.bg(t.c("shell-hover")))
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                .on_drag(source, |_, _, _, cx| cx.new(|_| Empty))
        })
        .child(icon("DragDropVerticalIcon", 13., t.c("text-tertiary")))
}

fn order_button(
    app: &Workbench,
    s: &Snapshot,
    idx: usize,
    up: bool,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = app.theme;
    let id = if up {
        "hosting-move-up"
    } else {
        "hosting-move-down"
    };
    let label = if up {
        t.tr("Move up", "上移")
    } else {
        t.tr("Move down", "下移")
    };
    let slot = s.relay.pools[idx].slot.clone();
    let disabled = app.live_hosts.incoming.is_busy()
        || if up {
            idx == 0
        } else {
            idx + 1 == s.relay.pools.len()
        };
    row()
        .id((id, idx))
        .role(Role::Button)
        .aria_label(label)
        .size(px(24.))
        .justify_center()
        .rounded(px(6.))
        .text_color(t.c("shell-muted"))
        .when(disabled, |el| el.opacity(0.28))
        .when(!disabled, |el| {
            el.focusable()
                .tab_stop(true)
                .cursor_pointer()
                .hover(|el| el.bg(t.c("shell-hover")))
                .focus_visible(|el| el.bg(t.c("shell-hover")))
                .on_click(cx.listener(move |app, _, _, cx| {
                    app.configure_hosting("move", json!(if up { -1 } else { 1 }), Some(&slot), cx)
                }))
        })
        .child(icon(
            if up {
                "ArrowUp01Icon"
            } else {
                "ArrowDown01Icon"
            },
            14.,
            t.c("shell-muted"),
        ))
        .into_any_element()
}

fn pool_status(t: Theme, pool: &RelayPool, active: bool) -> Div {
    let ok = pool.connected > 0;
    let state = if pool.enabled && !active {
        t.tr("Idle", "待开启")
    } else {
        connection(t, &pool.state)
    };
    let state = if ok && !pool.slot.starts_with("own:") {
        let count = pool.connected;
        if t.zh {
            format!("{state} · {count} 个区域")
        } else if count == 1 {
            format!("{state} · 1 region")
        } else {
            format!("{state} · {count} regions")
        }
    } else {
        state.to_owned()
    };
    row()
        .gap(px(5.))
        .flex_wrap()
        .when(ok, |el| {
            el.child(div().size(px(6.)).rounded_full().bg(t.c("success")))
        })
        .child(description(t, state))
        .when_some(pool.rtt, |el, rtt| {
            el.child(
                description(t, format!("· {rtt} ms"))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if rtt <= 180 {
                        t.c("success")
                    } else {
                        t.c("settings-warn-ink")
                    }),
            )
        })
}

fn pool_nodes(t: Theme, pool: &RelayPool) -> Div {
    let mut block = col()
        .w_full()
        .mt(px(4.))
        .gap(px(3.))
        .rounded(px(9.))
        .bg(t.c("bg-subtle"))
        .px(px(12.))
        .py(px(8.));
    for node in &pool.nodes {
        let latency = node
            .rtt
            .map_or_else(|| "—".to_owned(), |n| format!("{n} ms"));
        block = block.child(
            row()
                .min_w_0()
                .min_h(px(26.))
                .gap(px(12.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(t.ui - 0.5))
                        .child(SharedString::new(&node.name)),
                )
                .child(
                    description(t, connection(t, &node.state))
                        .when(node.state == "connected", |el| {
                            el.text_color(t.c("success"))
                        }),
                )
                .child(
                    description(t, latency)
                        .w(px(75.))
                        .text_right()
                        .font_family("JetBrains Mono"),
                ),
        );
    }
    block
}

fn render_pool(app: &Workbench, s: &Snapshot, i: usize, cx: &mut Context<Workbench>) -> Div {
    let t = app.theme;
    let state = &app.live_hosts.incoming;
    let pool = &s.relay.pools[i];
    let enabled = pool.enabled;
    let narrow = app.settings.narrow_page;
    let expanded = state.expanded_pool.as_ref() == Some(&pool.slot);
    let (label, tag, hint) = match pool.slot.as_str() {
        "community" => (
            t.tr("Sponsored relay pool", "赞助中继池"),
            t.tr("Free", "免费"),
            t.tr(
                "Free with sign-in. Best effort, without desktop video relaying.",
                "登录账号免费使用，不保证连接品质，不承载远程桌面视频流。",
            ),
        ),
        "official" => (
            t.tr("Premium relay pool", "优质中继池"),
            t.tr("Premium", "品质保障"),
            t.tr(
                "Supports desktop video when a direct connection is unavailable.",
                "有品质保障，支持远程桌面视频转发。",
            ),
        ),
        _ => (
            pool.name
                .as_deref()
                .unwrap_or_else(|| t.tr("Private relay", "自建中继")),
            t.tr("Self-hosted", "自建"),
            t.tr(
                "Private relay with its own access key and desktop video support.",
                "独立密钥的私有中继，支持远程桌面视频转发。",
            ),
        ),
    };
    let order = s.relay.pools.iter().take(i).filter(|p| p.enabled).count() + 1;
    let badge = if order == 1 {
        t.tr("#1 Primary", "#1 主选").to_owned()
    } else {
        format!("#{order}")
    };
    let header = row()
        .min_w_0()
        .gap(px(7.))
        .flex_wrap()
        .when(enabled, |el| {
            el.child(status_pill(t, PillTone::Accent, &badge))
        })
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(if enabled {
                    t.c("shell-strong")
                } else {
                    t.c("shell-muted")
                })
                .font_weight(FontWeight::MEDIUM)
                .child(SharedString::new(label)),
        )
        .child(status_pill(t, PillTone::Neutral, tag))
        .child(pool_status(t, pool, s.enabled));
    let text = col()
        .min_w_0()
        .gap(px(2.))
        .child(header)
        .child(description(t, hint));
    let mut tools = row()
        .flex_shrink_0()
        .gap(px(2.))
        .child(order_button(app, s, i, true, cx))
        .child(order_button(app, s, i, false, cx));
    let n = pool.nodes.len();
    if n > 0 {
        let slot = pool.slot.clone();
        let title = if t.zh {
            format!("{n} 个节点")
        } else if n == 1 {
            "1 node".to_owned()
        } else {
            format!("{n} nodes")
        };
        tools = tools.child(
            ghost_btn(t, ("hosting-nodes", i), &title, cx, move |app, _, cx| {
                app.live_hosts.incoming.expanded_pool = (!expanded).then(|| slot.clone());
                cx.notify();
            })
            .gap(px(3.))
            .child(icon(
                if expanded {
                    "ArrowUp01Icon"
                } else {
                    "ArrowDown01Icon"
                },
                13.,
                t.c("shell-muted"),
            )),
        );
    }
    let slot = pool.slot.clone();
    tools = tools.child(
        div().ml(px(7.)).child(
            switch_btn(
                t,
                ("hosting-pool", i),
                enabled,
                state.is_busy(),
                cx,
                move |app, _, cx| {
                    app.configure_hosting("pool", json!(!enabled), Some(&slot), cx);
                },
            )
            .aria_label(SharedString::new(label)),
        ),
    );
    let text = row()
        .min_w_0()
        .gap(px(9.))
        .child(grip(t, i, pool, state.is_busy()))
        .child(text.flex_1());
    let content = if narrow {
        col()
            .gap(px(8.))
            .child(text)
            .child(row().justify_end().child(tools))
    } else {
        row()
            .w_full()
            .gap(px(10.))
            .child(text.flex_1())
            .child(tools)
    };
    let target = pool.slot.clone();
    let over = target.clone();
    let mut block = item(t, i == 0)
        .when(!state.is_busy(), |el| {
            el.drag_over::<PoolDrag>(move |el, source, _, _| {
                if source.0 == over {
                    el
                } else {
                    el.bg(t.c("control-on-tint"))
                }
            })
            .on_drop(cx.listener(move |app, source: &PoolDrag, _, cx| {
                if source.0 != target {
                    app.configure_hosting("move", json!(target), Some(&source.0), cx);
                }
            }))
        })
        .child(content);
    if expanded && n > 0 {
        block = block.child(pool_nodes(t, pool))
    }
    if let Some(id) = pool.slot.strip_prefix("own:") {
        let id = id.to_owned();
        if state.remove_pool.as_ref() == Some(&id) {
            block = block.child(
                row()
                    .flex_wrap()
                    .gap(px(8.))
                    .justify_end()
                    .child(description(
                        t,
                        t.tr(
                            "Disconnect and remove the stored key?",
                            "断开连接并删除已保存的密钥？",
                        ),
                    ))
                    .child(ghost_btn(
                        t,
                        ("hosting-remove-cancel", i),
                        t.tr("Cancel", "取消"),
                        cx,
                        |app, _, cx| {
                            app.live_hosts.incoming.remove_pool = None;
                            cx.notify();
                        },
                    ))
                    .child(danger_btn(
                        t,
                        ("hosting-remove-yes", i),
                        t.tr("Remove", "确认移除"),
                        true,
                        cx,
                        move |app, _, cx| {
                            app.live_hosts.incoming.remove_pool = None;
                            app.configure_hosting("removeRelay", json!(id), None, cx);
                        },
                    )),
            );
        } else {
            block = block.child(row().justify_end().child(ghost_btn(
                t,
                ("hosting-remove", i),
                t.tr("Remove relay", "移除中继"),
                cx,
                move |app, _, cx| {
                    app.live_hosts.incoming.remove_pool = Some(id.clone());
                    cx.notify();
                },
            )));
        }
    }
    block
}

impl Workbench {
    fn import_hosting_relay(&mut self, cx: &mut Context<Self>) {
        if !self.live_hosts.incoming.add_pool || self.live_hosts.incoming.is_busy() {
            return;
        }
        let Some(raw) = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .filter(|raw| raw.len() <= 2048 && raw.contains("#key="))
        else {
            self.live_hosts
                .incoming
                .record_error("invalid_request".into());
            cx.notify();
            return;
        };
        self.configure_hosting("addRelay", json!(raw.trim()), None, cx);
    }

    pub(super) fn render_hosting_pools(&self, s: &Snapshot, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let state = &self.live_hosts.incoming;
        let relay = &s.relay;
        let usable = relay.pools.iter().any(|p| {
            p.enabled
                && (!p.nodes.is_empty()
                    || matches!(p.state.as_str(), "awaiting_regions" | "no_regions"))
        });
        let measure = if relay.measuring {
            Some(status_pill(t, PillTone::Neutral, t.tr("Testing…", "测速中…")).into_any_element())
        } else if s.enabled && usable && !state.is_busy() {
            Some(
                secondary_btn(
                    t,
                    "hosting-speed",
                    t.tr("Test all", "全部测速"),
                    Some("RefreshIcon"),
                    cx,
                    |app, _, cx| {
                        app.request_hosting(
                            json!({"action":"measure"}),
                            PendingKind::Mutation(None),
                            cx,
                        );
                    },
                )
                .into_any_element(),
            )
        } else {
            None
        };
        let help = t.tr(
            "Combine Kettu pools and private relays. Drag rows or use the arrows to set the failover order.",
            "自由组合优质中继池、赞助中继池与多个自建中继，拖动或上下移动即可设定故障切换顺序。",
        );
        let head = group_head(
            t,
            t.tr("Relay failover", "中继组合与故障切换"),
            None,
            measure,
            Some(help),
        );
        let mut list = card(t, false);
        for i in 0..relay.pools.len() {
            list = list.child(render_pool(self, s, i, cx));
        }
        let issue = relay
            .issue
            .as_deref()
            .or_else(|| {
                (!s.cloud
                    && relay
                        .pools
                        .iter()
                        .any(|p| p.enabled && !p.slot.starts_with("own:")))
                .then_some("cloud_disabled")
            })
            .or_else(|| {
                relay
                    .pools
                    .iter()
                    .find(|p| {
                        p.enabled && matches!(p.state.as_str(), "conflict" | "refused" | "retrying")
                    })
                    .map(|p| p.state.as_str())
            });
        if let Some(issue) = issue {
            let mut warning = item(t, false)
                .child(description(t, issue_label(t, issue)).text_color(t.c("settings-warn-ink")));
            let mut actions = crate::ui::test_target(row(), "hosting-relay-actions")
                .flex_wrap()
                .gap(px(6.));
            if matches!(
                issue,
                "cloud_disabled" | "signed_out" | "unauthorized" | "account_changed"
            ) {
                actions = actions.child(secondary_btn(
                    t,
                    "hosting-account",
                    t.tr("Account settings", "账号设置"),
                    None,
                    cx,
                    |app, _, cx| {
                        app.settings.open_section(SectionId::Account);
                        cx.notify();
                    },
                ));
            }
            if s.enabled && !state.is_busy() && !matches!(issue, "cloud_disabled" | "unsupported") {
                actions = actions.child(secondary_btn(
                    t,
                    "hosting-retry-relay",
                    t.tr("Reconnect", "重新连接"),
                    Some("RefreshIcon"),
                    cx,
                    |app, _, cx| {
                        app.request_hosting(
                            json!({"action":"retryRelay"}),
                            PendingKind::Mutation(None),
                            cx,
                        );
                    },
                ));
            }
            warning = warning.child(actions);
            list = list.child(warning);
        }
        let add = if state.add_pool {
            let hint = t.tr(
                "Copy the link printed by your trusted kettu-relay. Kettu will read the clipboard once, check that relay, and store the key in secure storage.",
                "请复制可信的 kettu-relay 输出的中继链接。点击后会读取一次剪贴板、验证该中继，并把访问密钥存入系统安全存储。",
            );
            let mut add = item(t, false).child(description(t, hint));
            if let Some(code) = &state.last_error {
                add = add.child(
                    description(t, super::safe_error_message(t, code)).text_color(t.c("danger")),
                );
            }
            if state.is_busy() {
                add.child(description(t, t.tr("Checking relay…", "正在验证中继…")))
            } else {
                add.child(
                    row()
                        .gap(px(8.))
                        .flex_wrap()
                        .child(primary_btn(
                            t,
                            "hosting-import",
                            t.tr("Paste and add", "粘贴并添加"),
                            None,
                            cx,
                            |app, _, cx| app.import_hosting_relay(cx),
                        ))
                        .child(ghost_btn(
                            t,
                            "hosting-import-cancel",
                            t.tr("Cancel", "取消"),
                            cx,
                            |app, _, cx| {
                                app.live_hosts.incoming.add_pool = false;
                                cx.notify();
                            },
                        )),
                )
            }
        } else {
            item(t, false).child(
                row()
                    .justify_between()
                    .gap(px(8.))
                    .flex_wrap()
                    .child(secondary_btn(
                        t,
                        "hosting-add-relay",
                        t.tr("Add private relay", "添加自建中继"),
                        Some("Add01Icon"),
                        cx,
                        |app, _, cx| {
                            app.live_hosts.incoming.add_pool = true;
                            app.live_hosts.incoming.last_error = None;
                            cx.notify();
                        },
                    ))
                    .child(description(
                        t,
                        t.tr(
                            "Deploy kettu-relay to add a private backup.",
                            "部署 kettu-relay，添加私有备用中继。",
                        ),
                    )),
            )
        };
        list = list.child(add);
        let discoverable = relay.discoverable;
        let detail = if relay.listed {
            t.tr(
                "Visible to devices signed in to your Kettu account. Both devices must confirm the pairing.",
                "已向登录同一 Kettu 账号的设备显示本机。配对仍需两端确认。",
            )
        } else {
            t.tr(
                "Allow devices on your Kettu account to find this computer when connected to a Kettu relay.",
                "连接官方中继时，允许同一 Kettu 账号的设备发现这台电脑。",
            )
        };
        list = list.child(setting_row(
            t,
            "remote-discoverable",
            crate::settings::controls::RowState {
                narrow: false,
                ..self.settings.row_state()
            },
            false,
            t.tr("Account discovery", "同账号设备发现"),
            Some(detail),
            switch_btn(
                t,
                "hosting-discovery",
                discoverable,
                state.is_busy(),
                cx,
                move |app, _, cx| {
                    app.configure_hosting("discoverable", json!(!discoverable), None, cx)
                },
            )
            .aria_label(t.tr("Account discovery", "同账号设备发现")),
        ));
        let note = t.tr(
            "Devices on the same LAN prefer direct connections when available. Online devices receive relay changes automatically.",
            "同一局域网内的设备优先直连。在线设备会自动同步最新的中继组合。",
        );
        col()
            .child(head)
            .child(list)
            .child(description(t, note).mt(px(10.)))
    }
}
