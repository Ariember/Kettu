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
            PillTone, card, ghost_btn, group_head, inline_select_menu, secondary_btn,
            segmented_enabled, select_trigger, setting_block_row, setting_row, status_pill,
            switch_btn,
        },
    },
    ui::{Theme, col, icon, row},
};

const WEBHOOK_RELAY_MENU: &str = "hosting-webhook-relay";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum RoutingMode {
    #[default]
    Priority,
    Auto,
}

fn ordered_pools(relay: &super::Relay) -> Vec<&RelayPool> {
    let mut pools = relay.pools.iter().filter(|p| p.enabled).collect::<Vec<_>>();
    if relay.mode == RoutingMode::Auto {
        pools.sort_by_key(|pool| (pool.rtt.is_none(), pool.rtt));
    }
    pools
}

fn route_line(t: Theme, pools: &[&RelayPool], desktop: bool) -> Div {
    let (title, first) = if desktop {
        (
            t.setting("remote.relay.combo.previewRd"),
            t.setting("remote.relay.combo.directP2pFirst"),
        )
    } else {
        (
            t.setting("remote.relay.combo.previewNormal"),
            t.setting("remote.relay.combo.lanDirect"),
        )
    };
    let mut parts = vec![first];
    let mut skipped = false;
    for pool in pools {
        parts.push(match pool.slot.as_str() {
            "community" if desktop => {
                skipped = true;
                continue;
            }
            "community" => t.setting("remote.relay.combo.communityShort"),
            "official" => t.setting("remote.relay.combo.officialShort"),
            _ => pool
                .name
                .as_deref()
                .unwrap_or_else(|| t.setting("remote.relay.combo.selfHostedBadge")),
        });
    }
    row()
        .min_w_0()
        .gap(px(8.))
        .items_start()
        .child(
            description(t, title)
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-strong")),
        )
        .child(
            description(
                t,
                parts.join(" → ")
                    + if skipped {
                        t.setting("remote.relay.combo.rdSkipsCommunity")
                    } else {
                        ""
                    },
            )
            .flex_1()
            .min_w_0(),
        )
}

struct PoolReview {
    title: String,
    body: String,
    confirm: &'static str,
}

fn pool_review(t: Theme, s: &Snapshot, pool: &RelayPool, remove: bool) -> Option<PoolReview> {
    let last = !s
        .relay
        .pools
        .iter()
        .any(|p| p.enabled && p.slot != pool.slot);
    let affected = s
        .devices
        .iter()
        .filter(|d| last || !d.online)
        .collect::<Vec<_>>();
    let count = affected.len();
    let warning = if !pool.enabled || affected.is_empty() {
        None
    } else if last {
        Some(PoolReview {
            title: t.setting("remote.relay.confirm.offTitle").into(),
            body: t
                .setting(if count == 1 {
                    "remote.relay.confirm.offBody_one"
                } else {
                    "remote.relay.confirm.offBody_other"
                })
                .replace("{{count}}", &count.to_string()),
            confirm: t.setting("remote.relay.confirm.offConfirm"),
        })
    } else {
        let names = affected
            .iter()
            .take(2)
            .map(|d| d.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let message = t
            .setting(if count == 1 {
                "remote.relay.confirm.offlineNamed_one"
            } else {
                "remote.relay.confirm.offlineNamed_other"
            })
            .replace("{{count}}", &count.to_string())
            .replace("{{names}}", &names);
        Some(PoolReview {
            title: t.setting("remote.relay.combo.disableOneTitle").into(),
            body: format!(
                "{message} {}",
                t.setting("remote.relay.combo.disableOneWarning")
            ),
            confirm: t.setting("remote.relay.combo.disableOneConfirm"),
        })
    };
    if !remove {
        return warning;
    }
    let name = pool
        .name
        .as_deref()
        .unwrap_or_else(|| t.setting("remote.relay.combo.selfHostedBadge"));
    let body = if !pool.enabled || affected.is_empty() {
        t.setting("remote.relay.combo.removeBody").to_owned()
    } else if last {
        t.setting(if count == 1 {
            "remote.relay.combo.removeLastBody_one"
        } else {
            "remote.relay.combo.removeLastBody_other"
        })
        .replace("{{count}}", &count.to_string())
    } else {
        let names = affected
            .iter()
            .take(2)
            .map(|d| d.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        t.setting("remote.relay.combo.removeOfflineBody")
            .replace("{{names}}", &names)
    };
    Some(PoolReview {
        title: t
            .setting("remote.relay.combo.removeTitle")
            .replace("{{name}}", name),
        body,
        confirm: t.setting("remote.relay.combo.removeConfirm"),
    })
}

impl Workbench {
    fn review_pool_change(
        &mut self,
        slot: &str,
        remove: bool,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let state = &self.live_hosts.incoming;
        if state.is_busy() {
            return;
        }
        let Some(s) = &state.snapshot else {
            return;
        };
        let Some(pool) = s.relay.pools.iter().find(|p| p.slot == slot) else {
            return;
        };
        if remove && !slot.starts_with("own:") {
            return;
        }
        let Some(review) = pool_review(self.theme, s, pool, remove) else {
            self.configure_hosting("pool", json!(false), Some(slot), cx);
            return;
        };
        let revision = s.revision;
        let slot = slot.to_owned();
        self.settings.request_confirmation(
            review.title,
            review.body,
            review.confirm,
            window,
            cx,
            move |app, _, cx| {
                let state = &mut app.live_hosts.incoming;
                if state.is_busy()
                    || state
                        .snapshot
                        .as_ref()
                        .is_none_or(|s| s.revision != revision)
                {
                    state.record_error("conflict".into());
                    cx.notify();
                    return;
                }
                if remove {
                    app.configure_hosting("removeRelay", json!(&slot[4..]), None, cx);
                } else {
                    app.configure_hosting("pool", json!(false), Some(&slot), cx);
                }
            },
        );
    }
}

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
            t.setting("remote.relay.combo.communityName"),
            t.setting("remote.relay.combo.freeUnlimitedBadge"),
            t.setting("remote.relay.combo.communityDesc"),
        ),
        "official" => (
            t.setting("remote.relay.combo.officialName"),
            t.setting("remote.relay.combo.proBadge"),
            t.setting("remote.relay.combo.officialDesc"),
        ),
        _ => (
            pool.name
                .as_deref()
                .unwrap_or_else(|| t.tr("Private relay", "自建中继")),
            t.setting(if pool.pinned {
                "remote.relay.combo.selfHostedPinnedBadge"
            } else {
                "remote.relay.combo.selfHostedBadge"
            }),
            pool.url
                .as_deref()
                .unwrap_or_else(|| t.setting("remote.relay.combo.supportsRd")),
        ),
    };
    let order = s.relay.pools.iter().take(i).filter(|p| p.enabled).count() + 1;
    let badge = match order {
        1 => t.setting("remote.relay.combo.rankPrimary").to_owned(),
        2 => t.setting("remote.relay.combo.rankBackup").to_owned(),
        _ => format!("#{order}"),
    };
    let header = row()
        .min_w_0()
        .gap(px(7.))
        .flex_wrap()
        .when(enabled && s.relay.mode == RoutingMode::Priority, |el| {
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
        .when(pool.slot.starts_with("own:") && pool.web, |el| {
            el.child(status_pill(t, PillTone::Neutral, t.tr("Web", "网页端")))
        })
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
                move |app, window, cx| {
                    if enabled {
                        app.review_pool_change(&slot, false, window, cx);
                    } else {
                        app.configure_hosting("pool", json!(true), Some(&slot), cx);
                    }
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
    let mut block = item(
        t,
        i == 0 && s.relay.pools.iter().filter(|p| p.enabled).count() < 2,
    )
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
    if pool.slot.starts_with("own:") {
        if state
            .relay_edit
            .as_ref()
            .is_some_and(|e| e.slot.as_deref() == Some(pool.slot.as_str()))
        {
            block = block.child(app.relay_editor(cx));
        } else {
            let edit = pool.slot.clone();
            let replace = edit.clone();
            let remove = edit.clone();
            block = block.child(
                row()
                    .flex_wrap()
                    .gap(px(5.))
                    .justify_end()
                    .child(ghost_btn(
                        t,
                        ("hosting-edit", i),
                        t.setting("remote.relay.combo.editOwn"),
                        cx,
                        move |app, window, cx| app.edit_relay(Some(&edit), false, window, cx),
                    ))
                    .child(ghost_btn(
                        t,
                        ("hosting-replace", i),
                        t.setting("remote.relay.combo.replaceKey"),
                        cx,
                        move |app, window, cx| app.edit_relay(Some(&replace), true, window, cx),
                    ))
                    .child(ghost_btn(
                        t,
                        ("hosting-remove", i),
                        t.setting("remote.relay.combo.removeOwn"),
                        cx,
                        move |app, window, cx| app.review_pool_change(&remove, true, window, cx),
                    )),
            );
        }
    }
    block
}

impl Workbench {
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
                    t.setting("remote.relay.measureAll"),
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
        let help = t.setting("remote.relay.comboDescription");
        let head = group_head(
            t,
            t.setting("remote.relay.comboGroup"),
            None,
            measure,
            Some(help),
        );
        let rows = self.settings.row_state();
        let head = rows.apply(
            head.id("remote-relay"),
            "remote-relay",
            t,
            true,
            t.tr("Relays", "中继"),
        );
        let mut list = card(t, false);
        let ordered = ordered_pools(relay);
        if ordered.len() >= 2 {
            let mode = relay.mode;
            let control = segmented_enabled(
                t,
                "hosting-relay-mode",
                mode,
                &[
                    (
                        RoutingMode::Priority,
                        t.setting("remote.relay.combo.modePriority"),
                    ),
                    (RoutingMode::Auto, t.setting("remote.relay.combo.modeAuto")),
                ],
                !state.is_busy(),
                cx,
                |app, next, _, cx| app.configure_hosting("relayMode", json!(next), None, cx),
            );
            let preview = col()
                .gap(px(5.))
                .rounded(px(9.))
                .bg(t.c("bg-subtle"))
                .px(px(12.))
                .py(px(8.))
                .child(route_line(t, &ordered, false))
                .child(route_line(t, &ordered, true));
            list = list.child(setting_block_row(
                t,
                ("remote-relay-strategy", rows, true),
                (
                    t.setting("remote.relay.combo.strategyName"),
                    Some(t.setting(if mode == RoutingMode::Auto {
                        "remote.relay.combo.strategyDescAuto"
                    } else {
                        "remote.relay.combo.strategyDescPriority"
                    })),
                ),
                Some(control.into_any_element()),
                preview,
            ));
        }
        for (i, pool) in relay.pools.iter().enumerate() {
            let block = render_pool(self, s, i, cx);
            if pool.slot == "official" && s.has_setting_row("remote-relay-regions") {
                list = list.child(rows.apply(
                    block.id("remote-relay-regions"),
                    "remote-relay-regions",
                    t,
                    true,
                    t.setting("remote.relay.regions"),
                ));
            } else {
                list = list.child(block);
            }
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
        let own = relay
            .pools
            .iter()
            .filter(|p| p.slot.starts_with("own:"))
            .collect::<Vec<_>>();
        let saved = own.len();
        let quota = if own.is_empty() {
            t.setting("remote.relay.combo.ownEmptyHint").to_owned()
        } else {
            t.setting("remote.relay.combo.ownQuota")
                .replace("{{saved}}", &saved.to_string())
                .replace("{{maxSaved}}", "8")
                .replace("{{maxEnabled}}", "5")
                .replace(
                    "{{enabled}}",
                    &own.iter().filter(|p| p.enabled).count().to_string(),
                )
        };
        let add = if saved >= 8 {
            item(t, false)
                .child(description(
                    t,
                    t.setting("remote.relay.combo.limitReachedHint")
                        .replace("{{max}}", "8"),
                ))
                .child(description(t, quota))
        } else if state.relay_edit.as_ref().is_some_and(|e| e.slot.is_none()) {
            item(t, false).child(self.relay_editor(cx))
        } else {
            item(t, false).child(
                row()
                    .justify_between()
                    .gap(px(8.))
                    .flex_wrap()
                    .child(
                        crate::ui::test_target(row(), "add-private-relay").child(secondary_btn(
                            t,
                            "hosting-add-relay",
                            t.setting("remote.relay.combo.addOwn"),
                            Some("Add01Icon"),
                            cx,
                            |app, window, cx| app.edit_relay(None, false, window, cx),
                        )),
                    )
                    .child(description(t, quota)),
            )
        };
        list = list.child(rows.apply(
            add.id("remote-own-relay"),
            "remote-own-relay",
            t,
            true,
            t.tr("Private relay", "自建中继"),
        ));
        list = list.child(self.relay_overrides_row(cx));
        if should_show_webhook_relay_selector(own.len(), relay.webhook_relay_id.as_deref()) {
            list = list.child(self.render_webhook_relay_row(s, &own, cx));
        }
        let note = t.tr(
            "Devices on the same LAN prefer direct connections when available. Online devices receive relay changes automatically.",
            "同一局域网内的设备优先直连。在线设备会自动同步最新的中继组合。",
        );
        col()
            .child(head)
            .child(list)
            .child(description(t, note).mt(px(10.)))
    }

    fn render_webhook_relay_row(
        &self,
        s: &Snapshot,
        own: &[&RelayPool],
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let rows = self.settings.row_state();
        let busy = self.live_hosts.incoming.is_busy();
        let entries = build_webhook_relay_options(t, own);
        let selected_idx =
            selected_webhook_relay_index(s.relay.webhook_relay_id.as_deref(), &entries);
        let current_label = entries
            .get(selected_idx)
            .map_or_else(|| t.tr("Auto", "自动选择"), |opt| opt.label.as_str());
        let trigger = select_trigger(
            t,
            WEBHOOK_RELAY_MENU,
            self.settings.open_menu,
            None,
            current_label,
            cx,
        );
        let title = t.tr("Webhook ingress relay", "Webhook 接入中继");
        let hint = t.tr(
            "Choose which self-hosted relay receives Bot webhooks, or leave on Auto to pick the highest-priority compatible relay.",
            "指定用于接收机器人 Webhook 的自建中继，或保留自动选择以使用优先级最高的兼容中继。",
        );
        let mut block = col().child(setting_row(
            t,
            "remote-webhook-relay",
            rows,
            false,
            title,
            Some(hint),
            trigger.when(busy, |el| el.opacity(0.5)),
        ));
        if self.settings.open_menu == Some(WEBHOOK_RELAY_MENU) && !busy {
            let option_refs: Vec<(usize, &str, Option<&str>)> = entries
                .iter()
                .enumerate()
                .map(|(idx, opt)| (idx, opt.label.as_str(), opt.hint.as_deref()))
                .collect();
            let ids: Vec<Option<String>> = entries.iter().map(|opt| opt.id.clone()).collect();
            block = block.child(div().px(px(16.)).pb(px(10.)).child(inline_select_menu(
                t,
                WEBHOOK_RELAY_MENU,
                selected_idx,
                &option_refs,
                cx,
                move |app, idx, _, cx| {
                    if let Some(target) = ids.get(idx) {
                        app.configure_hosting("webhookRelayId", json!(target), None, cx);
                    }
                },
            )));
        }
        block
    }
}

struct WebhookRelayOption {
    id: Option<String>,
    label: String,
    hint: Option<String>,
}

fn should_show_webhook_relay_selector(own_count: usize, webhook_relay_id: Option<&str>) -> bool {
    own_count >= 2 || webhook_relay_id.is_some()
}

fn webhook_relay_host_label(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|parsed| parsed.host_str().map(str::to_owned))
        .unwrap_or_else(|| url.to_owned())
}

fn build_webhook_relay_options(t: Theme, own: &[&RelayPool]) -> Vec<WebhookRelayOption> {
    let mut out = vec![WebhookRelayOption {
        id: None,
        label: t.tr("Auto", "自动选择").to_owned(),
        hint: Some(
            t.tr(
                "Pick an enabled HTTPS relay supporting webhooks",
                "自动选择支持 Webhook 的已启用 HTTPS 中继",
            )
            .to_owned(),
        ),
    }];
    for pool in own {
        let Some(id) = pool.slot.strip_prefix("own:") else {
            continue;
        };
        let host = pool
            .url
            .as_deref()
            .map(webhook_relay_host_label)
            .unwrap_or_else(|| id.to_owned());
        let display = match pool
            .alias
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(alias) => format!("{alias} ({host})"),
            None => host.clone(),
        };
        let hint = if !pool.enabled {
            t.tr("Disabled", "已禁用").to_owned()
        } else if pool.webhooks == Some(true) {
            t.tr("Supports webhooks", "支持 Webhook").to_owned()
        } else if pool.webhooks == Some(false) {
            t.tr("Relay 0.2.0+ required", "需要中继 0.2.0+").to_owned()
        } else {
            host
        };
        out.push(WebhookRelayOption {
            id: Some(id.to_owned()),
            label: display,
            hint: Some(hint),
        });
    }
    out
}

fn selected_webhook_relay_index(
    webhook_relay_id: Option<&str>,
    options: &[WebhookRelayOption],
) -> usize {
    let Some(target) = webhook_relay_id else {
        return 0;
    };
    options
        .iter()
        .position(|opt| opt.id.as_deref() == Some(target))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Snapshot {
        serde_json::from_value(json!({
            "state":"off","revision":2,
            "relay":{"mode":"priority","discoverable":false,"listed":false,"measuring":false,"pools":[
                {"slot":"official","enabled":true,"connected":0,"state":"off","nodes":[]},
                {"slot":"community","enabled":true,"rtt":43,"connected":0,"state":"off","nodes":[]},
                {"slot":"own:one","name":"Home","enabled":true,"rtt":43,"connected":0,"state":"off","nodes":[]},
                {"slot":"own:two","name":"Office","enabled":false,"rtt":1,"connected":0,"state":"off","nodes":[]}
            ]},
            "devices":[{"name":"Tablet","platform":"linux","id":"1","online":true},{"name":"Phone","platform":"ios","id":"2"}]
        })).unwrap()
    }
    #[test]
    fn automatic_routing_preserves_ties_and_keeps_unknown_latency_last() {
        let mut s = fixture();
        assert_eq!(ordered_pools(&s.relay)[0].slot, "official");
        s.relay.mode = RoutingMode::Auto;
        let slots = ordered_pools(&s.relay)
            .iter()
            .map(|p| p.slot.as_str())
            .collect::<Vec<_>>();
        assert_eq!(slots, ["community", "own:one", "official"]);
        assert_eq!(json!(s.relay.mode), "auto");
        s.relay.pools[2].rtt = Some(26);
        assert_eq!(ordered_pools(&s.relay)[0].slot, "own:one");
    }
    #[test]
    fn disabling_the_last_relay_affects_online_devices_too_and_removal_always_confirms() {
        let t = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let mut s = fixture();
        let first = &s.relay.pools[0];
        let review = pool_review(t, &s, first, false).unwrap();
        assert_eq!(
            review.title,
            t.setting("remote.relay.combo.disableOneTitle")
        );
        assert!(review.body.contains("Phone") && !review.body.contains("Tablet"));
        let remove = pool_review(t, &s, &s.relay.pools[3], true).unwrap();
        assert!(remove.title.contains("Office") && !remove.title.contains("{{"));
        assert!(!remove.body.contains("Phone"));
        let active_remove = pool_review(t, &s, first, true).unwrap();
        assert!(active_remove.body.contains("Phone") && !active_remove.body.contains("Tablet"));
        s.devices[1].online = true;
        assert!(pool_review(t, &s, first, false).is_none());
        s.relay.pools[1].enabled = false;
        s.relay.pools[2].enabled = false;
        let review = pool_review(t, &s, &s.relay.pools[0], false).unwrap();
        assert_eq!(review.title, t.setting("remote.relay.confirm.offTitle"));
        assert!(review.body.contains('2') && !review.body.contains("{{"));
        for zh in [false, true] {
            let remove = pool_review(Theme { zh, ..t }, &s, &s.relay.pools[0], true).unwrap();
            assert!(remove.body.contains('2') && !remove.body.contains("{{"));
            assert!(!remove.title.contains("{{"));
        }
    }

    #[test]
    fn webhook_relay_selector_shows_for_multi_own_or_explicit_id_and_handles_stale_ids() {
        let t = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        assert!(!should_show_webhook_relay_selector(0, None));
        assert!(!should_show_webhook_relay_selector(1, None));
        assert!(should_show_webhook_relay_selector(1, Some("one")));
        assert!(should_show_webhook_relay_selector(2, None));

        let mut s = fixture();
        s.relay.pools[2].url = Some("https://home.relay.example".into());
        s.relay.pools[2].alias = Some("Home".into());
        s.relay.pools[2].webhooks = Some(true);
        s.relay.pools[3].url = Some("https://office.relay.example".into());
        s.relay.pools[3].alias = Some("Office".into());
        s.relay.pools[3].webhooks = Some(false);
        let own: Vec<&RelayPool> = s
            .relay
            .pools
            .iter()
            .filter(|p| p.slot.starts_with("own:"))
            .collect();
        let opts = build_webhook_relay_options(t, &own);
        assert_eq!(opts.len(), 3);
        assert_eq!(opts[0].id, None);
        assert_eq!(opts[1].id.as_deref(), Some("one"));
        assert_eq!(opts[1].label, "Home (home.relay.example)");
        assert_eq!(opts[1].hint.as_deref(), Some("Supports webhooks"));
        assert_eq!(opts[2].id.as_deref(), Some("two"));
        assert_eq!(opts[2].hint.as_deref(), Some("Disabled"));
        assert_eq!(selected_webhook_relay_index(None, &opts), 0);
        assert_eq!(selected_webhook_relay_index(Some("one"), &opts), 1);
        assert_eq!(selected_webhook_relay_index(Some("removed"), &opts), 0);
    }
}
