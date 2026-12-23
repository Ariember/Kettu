//! Interactive sheets and confirmation dialogs for cross-computer Marketplace flows:
//! - Set up `<to>` like `<from>` sheet
//! - Install on other computers / On your computers rail sheet
//! - Per-computer MCP keys/inputs form
//! - Per-computer MCP OAuth (device code & browser) sign-in flow
//! - Plugin permission consent sheet (multi-host + recall acknowledgement)
//! - Remove confirmation dialog (with plugin active memory layer warning & OAuth sign-out notice)

use std::collections::BTreeMap;

use gpui::prelude::*;
use gpui::{AnyElement, ClipboardItem, Context, Div, SharedString, Window, div, px};

use crate::Workbench;
use crate::catalog::widgets::{
    BtnSize, BtnVariant, PillTone, button_base, card_surface, item_tile, kettu_input, status_pill,
    text_medium, toggle_switch,
};
use crate::market_live::now_unix_ms;
use crate::ui::{Theme, col, icon, row};

use super::model::{
    ComputersModal, RemoveConfirmTarget, WireComputerWhy, WireMcpOAuthState,
    WirePluginInspectResponse, WireQueuedAsk, WireRailRowState,
};
use super::view::{computer_sub_line, platform_label, tile_for_thing};
use super::{host_id_from_key, host_key};

fn why_text(why: &WireComputerWhy, t: Theme) -> String {
    match why.kind.as_str() {
        "not-yours" => t.tr("Belongs to someone else", "属于其他人").to_owned(),
        "connecting" => t.tr("Connecting", "连接中").to_owned(),
        "offline" => t.tr("Offline", "离线").to_owned(),
        "needs-desktop" => t.tr("Needs the desktop app", "需要桌面版").to_owned(),
        "platform" => {
            let list = why
                .platforms
                .iter()
                .map(|p| platform_label(p))
                .collect::<Vec<_>>()
                .join(", ");
            if t.zh {
                format!("仅限 {list}")
            } else {
                format!("{list} only")
            }
        }
        "from-there" => t
            .tr("Install it on that computer", "请在那台电脑上安装")
            .to_owned(),
        "installed" => t.tr("Already installed", "已安装").to_owned(),
        "conflict" => why
            .text
            .clone()
            .unwrap_or_else(|| t.tr("Name conflict", "名称冲突").to_owned()),
        _ => t.tr("Unavailable", "不可用").to_owned(),
    }
}

fn setup_thing_subtitle(kind: &str, ask: Option<&str>, own_token: bool, t: Theme) -> &'static str {
    match kind {
        "plugins" => {
            if own_token {
                t.tr("Plugin · its own bot token", "插件 · 需要自己的机器人令牌")
            } else {
                t.tr("Plugin · you confirm it", "插件 · 由你确认")
            }
        }
        "mcp" => match ask {
            Some("sign-in") => t.tr("MCP server · you sign in", "MCP 服务器 · 需要你登录"),
            Some("key") => t.tr("MCP server · asks for a key", "MCP 服务器 · 需要密钥"),
            _ => t.tr("MCP server", "MCP 服务器"),
        },
        "skills" => t.tr("Skill", "技能"),
        "workflows" => t.tr("Workflow", "工作流"),
        _ => t.tr("Item", "项目"),
    }
}

impl Workbench {
    pub(super) fn render_computers_modal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let modal = self.live_market.computers.modal.clone();
        let inner = match modal {
            Some(ComputersModal::SetupLike) => self.render_setup_like_sheet(cx),
            Some(ComputersModal::ItemRail) => self.render_item_rail_sheet(cx),
            Some(ComputersModal::McpKeys(ask)) => self.render_mcp_keys_sheet(&ask, cx),
            Some(ComputersModal::McpOAuth { ask, oauth, error }) => {
                self.render_mcp_oauth_sheet(&ask, oauth.as_ref(), error.as_deref(), cx)
            }
            Some(ComputersModal::PluginConsent(inspected)) => {
                self.render_plugin_consent_sheet(&inspected, cx)
            }
            Some(ComputersModal::RemoveConfirm(target)) => {
                self.render_remove_confirm_dialog(&target, cx)
            }
            None => div(),
        };

        let _ = window;
        div()
            .id("cmp-modal-backdrop")
            .absolute()
            .inset_0()
            .bg(gpui::black().opacity(if t.dark { 0.56 } else { 0.34 }))
            .flex()
            .items_center()
            .justify_center()
            .p(px(20.))
            .child(
                card_surface(t)
                    .w(px(580.))
                    .max_w_full()
                    .max_h(px(640.))
                    .overflow_hidden()
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(inner),
            )
            .into_any_element()
    }

    fn sheet_header(
        &self,
        title: impl Into<SharedString>,
        subtitle: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let title_s: SharedString = title.into();
        let sub_s: SharedString = subtitle.into();
        row()
            .w_full()
            .px(px(18.))
            .py(px(14.))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .items_start()
            .justify_between()
            .gap(px(10.))
            .child(
                col()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(15.5))
                            .font_weight(text_medium(&title_s))
                            .text_color(t.c("shell-strong"))
                            .child(title_s),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-muted"))
                            .child(sub_s),
                    ),
            )
            .child(
                button_base(
                    "cmp-modal-close",
                    t.tr("Close", "关闭"),
                    Some("Cancel01Icon"),
                    BtnVariant::Ghost,
                    BtnSize::Xs,
                    t,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.dismiss_computers_modal(window, cx);
                })),
            )
    }

    fn render_setup_like_sheet(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let plan_opt = self.live_market.computers.setup_plan.clone();
        let busy = self.live_market.computers.is_busy();

        let Some(plan) = plan_opt else {
            return col()
                .w_full()
                .child(self.sheet_header(
                    t.tr("Set up computer", "同步电脑配置"),
                    t.tr("Loading missing items…", "正在计算缺少的项目…"),
                    cx,
                ))
                .child(
                    div()
                        .p(px(20.))
                        .text_size(px(13.))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr("Loading…", "加载中…")),
                );
        };

        let (Some(from), Some(to)) = (&plan.from, &plan.to) else {
            return col()
                .w_full()
                .child(self.sheet_header(
                    t.tr("Set up like another computer", "照另一台电脑设置"),
                    t.tr(
                        "Connect at least two computers to copy items between them.",
                        "至少连接两台电脑后才能互相复制项目。",
                    ),
                    cx,
                ))
                .child(
                    row().p(px(18.)).justify_end().child(
                        button_base(
                            "cmp-setup-empty-close",
                            t.tr("Close", "关闭"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.dismiss_computers_modal(window, cx);
                        })),
                    ),
                );
        };

        let title = if t.zh {
            format!("让 {} 和 {} 一样", to.name, from.name)
        } else {
            format!("Set up {} like {}", to.name, from.name)
        };
        let subtitle = if t.zh {
            format!("把 {} 缺少的内容一次装上。", to.name)
        } else {
            format!("Put what {} is missing on it, in one go.", to.name)
        };

        let mut content = col()
            .id("cmp-setup-body")
            .w_full()
            .max_h(px(440.))
            .overflow_y_scroll()
            .p(px(18.))
            .gap(px(12.));

        // Source -> Target selector strip.
        let src_count_label = if t.zh {
            format!("有 {} 项", plan.from_count)
        } else {
            format!("Has {}", plan.from_count)
        };
        let shared_label = if t.zh {
            format!("已有其中 {} 项", plan.shared_count)
        } else {
            format!("Has {} of them", plan.shared_count)
        };

        content = content.child(
            row()
                .w_full()
                .flex_wrap()
                .items_center()
                .gap(px(10.))
                .child(
                    button_base(
                        "cmp-setup-source-btn",
                        format!("{} ({src_count_label})", from.name),
                        Some("ArrowDown01Icon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _window, cx| {
                        this.live_market.computers.setup_source_menu_open =
                            !this.live_market.computers.setup_source_menu_open;
                        cx.notify();
                    })),
                )
                .child(icon("ArrowRight01Icon", 14., t.c("shell-muted")))
                .child(
                    row()
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .gap(px(6.))
                        .items_center()
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(text_medium(&to.name))
                                .text_color(t.c("shell-strong"))
                                .child(to.name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-muted"))
                                .child(shared_label),
                        ),
                ),
        );

        if self.live_market.computers.setup_source_menu_open {
            let mut choices = row().w_full().flex_wrap().gap(px(6.));
            for (idx, src) in plan.available_sources.iter().enumerate() {
                let s_id = src.id.clone();
                let t_id = to.id.clone();
                let enabled = src.this_computer || src.online;
                choices = choices.child(
                    button_base(
                        ("cmp-setup-src-opt", idx),
                        if enabled {
                            src.name.clone()
                        } else {
                            format!("{} ({})", src.name, t.tr("Offline", "离线"))
                        },
                        None,
                        if src.id == from.id {
                            BtnVariant::Primary
                        } else {
                            BtnVariant::Secondary
                        },
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        if !enabled {
                            return;
                        }
                        this.live_market.computers.setup_source_menu_open = false;
                        this.request_computers_setup_plan(s_id.clone(), t_id.clone(), false, cx);
                        cx.notify();
                    })),
                );
            }
            content = content.child(choices);
        }

        // Missing items checkboxes.
        let picked_count = plan
            .missing
            .iter()
            .filter(|m| self.live_market.computers.setup_picks.contains(&m.key))
            .count();

        if plan.missing.is_empty() {
            let none_msg = if t.zh {
                format!(
                    "{} 上能装到 {} 的内容，{} 都已经有了。",
                    from.name, to.name, to.name
                )
            } else {
                format!(
                    "{} already has everything {} can give it.",
                    to.name, from.name
                )
            };
            content = content.child(
                div()
                    .py(px(12.))
                    .text_size(px(13.))
                    .text_color(t.c("shell-muted"))
                    .child(none_msg),
            );
        } else {
            let mut list = col().w_full().gap(px(6.));
            for (idx, thing) in plan.missing.iter().enumerate() {
                let checked = self.live_market.computers.setup_picks.contains(&thing.key);
                let key = thing.key.clone();
                let sub =
                    setup_thing_subtitle(&thing.kind, thing.ask.as_deref(), thing.own_token, t);
                list = list.child(
                    row()
                        .id(("cmp-setup-item", idx))
                        .w_full()
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(if checked {
                            t.c("focus")
                        } else {
                            t.c("border-subtle")
                        })
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _window, cx| {
                            if !this.live_market.computers.setup_picks.remove(&key) {
                                this.live_market.computers.setup_picks.insert(key.clone());
                            }
                            cx.notify();
                        }))
                        .child(
                            row()
                                .gap(px(8.))
                                .items_center()
                                .min_w_0()
                                .child(item_tile(
                                    tile_for_thing(thing.brand.as_deref(), &thing.key, &thing.kind),
                                    false,
                                    t,
                                ))
                                .child(
                                    col()
                                        .min_w_0()
                                        .gap(px(1.))
                                        .child(
                                            div()
                                                .text_size(px(13.))
                                                .font_weight(text_medium(&thing.name))
                                                .text_color(t.c("shell-ink"))
                                                .child(thing.name.clone()),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.5))
                                                .text_color(t.c("shell-muted"))
                                                .child(sub),
                                        ),
                                ),
                        )
                        .child(toggle_switch(("cmp-setup-sw", idx), checked, t)),
                );
            }
            content = content.child(list);
        }

        // Security note: keys and sign-ins never copy across.
        let note = if t.zh {
            format!(
                "密钥和登录信息不会复制过去。Kettu 会在 {} 上逐个询问。",
                to.name
            )
        } else {
            format!(
                "Keys and sign-ins never copy across. Kettu asks for each one on {}.",
                to.name
            )
        };
        content = content.child(
            row()
                .gap(px(6.))
                .items_center()
                .child(icon("InformationCircleIcon", 14., t.c("shell-muted")))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("shell-muted"))
                        .child(note),
                ),
        );

        let install_label = if t.zh {
            format!("在 {} 上安装 {} 项", to.name, picked_count)
        } else {
            format!("Install {} on {}", picked_count, to.name)
        };
        let from_id = from.id.clone();
        let to_id = to.id.clone();
        let to_gen = to.generation;
        let can_install = picked_count > 0 && to.online && !busy;

        col()
            .w_full()
            .child(self.sheet_header(title, subtitle, cx))
            .child(content)
            .child(
                row()
                    .w_full()
                    .px(px(18.))
                    .py(px(12.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr("Same agents", "智能体保持一致")),
                    )
                    .child(
                        row()
                            .gap(px(8.))
                            .child(
                                button_base(
                                    "cmp-setup-cancel",
                                    t.tr("Cancel", "取消"),
                                    None,
                                    BtnVariant::Secondary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.dismiss_computers_modal(window, cx);
                                    },
                                )),
                            )
                            .child(
                                button_base(
                                    "cmp-setup-run",
                                    install_label,
                                    None,
                                    BtnVariant::Primary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _window, cx| {
                                        if !can_install {
                                            return;
                                        }
                                        let keys: Vec<String> = this
                                            .live_market
                                            .computers
                                            .setup_picks
                                            .iter()
                                            .cloned()
                                            .collect();
                                        this.request_computers_setup_run(
                                            from_id.clone(),
                                            to_id.clone(),
                                            to_gen,
                                            keys,
                                            cx,
                                        );
                                        cx.notify();
                                    },
                                )),
                            ),
                    ),
            )
    }

    fn render_item_rail_sheet(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let rail_opt = self.live_market.computers.item_rail.clone();
        let busy = self.live_market.computers.is_busy();

        let Some(rail) = rail_opt else {
            return col()
                .w_full()
                .child(self.sheet_header(
                    t.tr("On your computers", "在你的电脑上"),
                    t.tr("Checking each computer…", "正在检查各台电脑…"),
                    cx,
                ))
                .child(
                    div()
                        .p(px(20.))
                        .text_size(px(13.))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr("Loading…", "加载中…")),
                );
        };

        let subtitle = if t.zh {
            format!(
                "已装在 {}/{} 台电脑",
                rail.presence.installed, rail.presence.total
            )
        } else {
            format!(
                "On {} of {} computers",
                rail.presence.installed, rail.presence.total
            )
        };

        let mut list = col()
            .id("cmp-rail-body")
            .w_full()
            .max_h(px(440.))
            .overflow_y_scroll()
            .p(px(18.))
            .gap(px(8.));

        let mut pickable_keys: Vec<String> = Vec::new();
        for (idx, r) in rail.rows.iter().enumerate() {
            let h_key = host_key(r.computer.id.as_deref());
            let pickable = matches!(r.row, WireRailRowState::Missing) && r.why.is_empty();
            if pickable {
                pickable_keys.push(h_key.clone());
            }
            let checked = self.live_market.computers.rail_picks.contains(&h_key);

            let status_text = match &r.row {
                WireRailRowState::Connecting => t.tr("Connecting…", "连接中…").to_owned(),
                WireRailRowState::Busy => t.tr("Installing…", "安装中…").to_owned(),
                WireRailRowState::Ready { version, account } => {
                    if let Some(acc) = account {
                        if t.zh {
                            format!("已登录为 {acc}")
                        } else {
                            format!("Signed in as {acc}")
                        }
                    } else if let Some(ver) = version {
                        format!("{} · {ver}", t.tr("Installed", "已安装"))
                    } else {
                        t.tr("Installed", "已安装").to_owned()
                    }
                }
                WireRailRowState::Update { latest, .. } => {
                    if t.zh {
                        format!("{latest} 已发布")
                    } else {
                        format!("{latest} is out")
                    }
                }
                WireRailRowState::Attention { state, .. } => match state.as_str() {
                    "sign-in" => t.tr("Needs sign-in", "需要登录").to_owned(),
                    "setup" => t.tr("Needs setup", "需要设置").to_owned(),
                    "review" => t.tr("Needs review", "待查看").to_owned(),
                    "recalled" => t.tr("Recalled", "已撤回").to_owned(),
                    _ => t.tr("Connection error", "连接异常").to_owned(),
                },
                WireRailRowState::Failed { reason } => reason
                    .clone()
                    .unwrap_or_else(|| t.tr("Couldn't install", "安装失败").to_owned()),
                WireRailRowState::Offline { installed, .. } => {
                    if *installed {
                        t.tr("Offline · installed", "离线 · 已安装").to_owned()
                    } else {
                        t.tr("Offline · not installed", "离线 · 未安装").to_owned()
                    }
                }
                WireRailRowState::Cannot { why } => why_text(why, t),
                WireRailRowState::Missing => t.tr("Not installed", "未安装").to_owned(),
            };

            let mut row_el = row()
                .w_full()
                .px(px(12.))
                .py(px(9.))
                .rounded(px(9.))
                .border_1()
                .border_color(if pickable && checked {
                    t.c("focus")
                } else {
                    t.c("border-subtle")
                })
                .items_center()
                .justify_between()
                .gap(px(10.))
                .child(
                    col()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(text_medium(&r.computer.name))
                                .text_color(if r.computer.online {
                                    t.c("shell-strong")
                                } else {
                                    t.c("shell-muted")
                                })
                                .child(r.computer.name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-muted"))
                                .child(format!(
                                    "{} · {status_text}",
                                    computer_sub_line(&r.computer, t)
                                )),
                        ),
                );

            let mut end_actions = row().gap(px(6.)).items_center();
            if pickable {
                let k_toggle = h_key.clone();
                end_actions =
                    end_actions.child(toggle_switch(("cmp-rail-pick", idx), checked, t).on_click(
                        cx.listener(move |this, _, _window, cx| {
                            if !this.live_market.computers.rail_picks.remove(&k_toggle) {
                                this.live_market
                                    .computers
                                    .rail_picks
                                    .insert(k_toggle.clone());
                            }
                            cx.notify();
                        }),
                    ));
            } else if matches!(r.row, WireRailRowState::Update { .. }) {
                let h_id = r.computer.id.clone();
                let t_key = rail.item_key.clone();
                end_actions = end_actions.child(
                    button_base(
                        ("cmp-rail-upd", idx),
                        t.tr("Update", "更新"),
                        None,
                        BtnVariant::Primary,
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        this.request_computers_update_item(h_id.clone(), t_key.clone(), cx);
                        cx.notify();
                    })),
                );
            } else if matches!(r.row, WireRailRowState::Failed { .. }) {
                let h_id = r.computer.id.clone();
                let t_key = rail.item_key.clone();
                end_actions = end_actions.child(
                    button_base(
                        ("cmp-rail-retry", idx),
                        t.tr("Retry", "重试"),
                        Some("RefreshIcon"),
                        BtnVariant::Secondary,
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        this.request_computers_retry_attention(h_id.clone(), t_key.clone(), cx);
                        cx.notify();
                    })),
                );
            }

            if r.installed && r.removable && r.computer.online {
                let target = RemoveConfirmTarget {
                    host_id: r.computer.id.clone(),
                    host_name: r.computer.name.clone(),
                    host_generation: r.computer.generation,
                    thing_key: rail.item_key.clone(),
                    item_name: rail.title.clone(),
                    kind: rail.kind.clone(),
                    requires_oauth: r.requires_oauth,
                    active_memory_layers: r.active_memory_layers.clone(),
                };
                end_actions = end_actions.child(
                    button_base(
                        ("cmp-rail-rm", idx),
                        t.tr("Remove", "移除"),
                        None,
                        BtnVariant::Ghost,
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        this.live_market.computers.modal =
                            Some(ComputersModal::RemoveConfirm(target.clone()));
                        cx.notify();
                    })),
                );
            }

            row_el = row_el.child(end_actions);
            list = list.child(row_el);
        }

        let selected_count = pickable_keys
            .iter()
            .filter(|k| self.live_market.computers.rail_picks.contains(*k))
            .count();
        let all_pickable = pickable_keys.clone();
        let install_kind = match rail.kind.as_str() {
            "skills" => "skill",
            "workflows" => "workflow",
            "plugins" => "plugin",
            other => other,
        }
        .to_owned();
        let install_id = rail.id.clone();
        let install_title = rail.title.clone();
        let install_label = if t.zh {
            format!("安装到 {selected_count} 台")
        } else {
            format!("Install on {selected_count}")
        };

        col()
            .w_full()
            .child(self.sheet_header(rail.title.clone(), subtitle, cx))
            .child(list)
            .child(
                row()
                    .w_full()
                    .px(px(18.))
                    .py(px(12.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .justify_between()
                    .items_center()
                    .child(
                        button_base(
                            "cmp-rail-pick-all",
                            t.tr("Pick all online", "全选在线电脑"),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, _window, cx| {
                                for k in &all_pickable {
                                    this.live_market.computers.rail_picks.insert(k.clone());
                                }
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        row()
                            .gap(px(8.))
                            .child(
                                button_base(
                                    "cmp-rail-close",
                                    t.tr("Done", "完成"),
                                    None,
                                    BtnVariant::Secondary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.dismiss_computers_modal(window, cx);
                                    },
                                )),
                            )
                            .when(selected_count > 0 && !busy, |r| {
                                r.child(
                                    button_base(
                                        "cmp-rail-install",
                                        install_label,
                                        None,
                                        BtnVariant::Primary,
                                        BtnSize::Sm,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _window, cx| {
                                            let host_ids: Vec<Option<String>> = this
                                                .live_market
                                                .computers
                                                .rail_picks
                                                .iter()
                                                .map(|k| host_id_from_key(k))
                                                .collect();
                                            this.request_computers_install_item_descriptor(
                                                install_kind.clone(),
                                                install_id.clone(),
                                                install_title.clone(),
                                                host_ids,
                                                cx,
                                            );
                                            cx.notify();
                                        },
                                    )),
                                )
                            }),
                    ),
            )
    }

    fn render_mcp_keys_sheet(&self, ask: &WireQueuedAsk, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let title = if t.zh {
            format!("在 {} 上配置 {}", ask.host_name, ask.name)
        } else {
            format!("Configure {} on {}", ask.name, ask.host_name)
        };
        let subtitle = t.tr(
            "Each computer keeps the key in its own keychain.",
            "每台电脑把密钥存在自己的钥匙串里。",
        );

        let mut body = col()
            .id("cmp-keys-body")
            .w_full()
            .max_h(px(420.))
            .overflow_y_scroll()
            .p(px(18.))
            .gap(px(12.));

        for input in &ask.inputs {
            if let Some(ent) = self.live_market.computers.key_inputs.get(&input.name) {
                let lbl = if input.required {
                    format!("{} *", input.label)
                } else {
                    input.label.clone()
                };
                body = body.child(
                    col()
                        .gap(px(4.))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(text_medium(&lbl))
                                .text_color(t.c("shell-ink"))
                                .child(lbl),
                        )
                        .child(kettu_input(ent, None, false, 34., t))
                        .when(!input.description.is_empty(), |c| {
                            c.child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(input.description.clone()),
                            )
                        }),
                );
            }
        }

        if let Some(err) = &self.live_market.computers.key_validation_error {
            body = body.child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("tone-red"))
                    .child(err.clone()),
            );
        }

        let ask_clone = ask.clone();
        col()
            .w_full()
            .child(self.sheet_header(title, subtitle, cx))
            .child(body)
            .child(
                row()
                    .w_full()
                    .px(px(18.))
                    .py(px(12.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        button_base(
                            "cmp-keys-skip",
                            t.tr("Skip", "跳过"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.dismiss_computers_modal(window, cx);
                        })),
                    )
                    .child(
                        button_base(
                            "cmp-keys-submit",
                            t.tr("Install", "安装"),
                            None,
                            BtnVariant::Primary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, _window, cx| {
                                let mut vals = BTreeMap::new();
                                for input in &ask_clone.inputs {
                                    let raw = this
                                        .live_market
                                        .computers
                                        .key_inputs
                                        .get(&input.name)
                                        .map(|e| e.read(cx).value().to_string())
                                        .unwrap_or_default();
                                    let trimmed = raw.trim().to_owned();
                                    if input.required && trimmed.is_empty() {
                                        this.live_market.computers.key_validation_error =
                                            Some(if this.theme.zh {
                                                format!("请填写「{}」。", input.label)
                                            } else {
                                                format!("{} is required.", input.label)
                                            });
                                        cx.notify();
                                        return;
                                    }
                                    if !trimmed.is_empty() {
                                        vals.insert(input.name.clone(), trimmed);
                                    }
                                }
                                this.live_market.computers.key_validation_error = None;
                                this.request_computers_install_on(
                                    ask_clone.thing_key.clone(),
                                    vec![ask_clone.host_id.clone()],
                                    Some(vals),
                                    cx,
                                );
                                cx.notify();
                            },
                        )),
                    ),
            )
    }

    fn render_mcp_oauth_sheet(
        &self,
        ask: &WireQueuedAsk,
        oauth: Option<&WireMcpOAuthState>,
        error: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let title = if t.zh {
            format!("在 {} 上登录 {}", ask.host_name, ask.name)
        } else {
            format!("Sign in to {} on {}", ask.name, ask.host_name)
        };
        let subtitle = t.tr(
            "Each computer keeps its own sign-in, so you can sign one out alone.",
            "各台电脑分别保存自己的登录状态，可以单独退出其中一台。",
        );

        let mut body = col().w_full().p(px(18.)).gap(px(12.));

        if let Some(err) = error {
            body = body.child(
                row()
                    .w_full()
                    .p(px(12.))
                    .rounded(px(9.))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .gap(px(8.))
                    .child(icon("AlertCircleIcon", 16., t.c("tone-red")))
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(t.c("tone-red"))
                            .child(err.to_owned()),
                    ),
            );
        } else if let Some(state) = oauth {
            let expired = state.expires_at.is_some_and(|exp| now_unix_ms() >= exp)
                || state.phase == "expired";
            if state.kind.as_deref() == Some("device")
                && !expired
                && let Some(code) = state.user_code.clone()
            {
                let verify_loc = state.verification_location.clone();
                let copy_code = code.clone();
                let h_id_open = ask.host_id.clone();
                let s_id_open = ask.item_id.clone();
                let instruction = if let Some(loc) = verify_loc.as_deref() {
                    if t.zh {
                        format!("请在浏览器打开 {loc} 并输入设备码：")
                    } else {
                        format!("Open {loc} in your browser and enter this code:")
                    }
                } else {
                    t.tr(
                        "Enter this one-time code to finish signing in:",
                        "输入此一次性代码完成登录：",
                    )
                    .to_owned()
                };
                body = body
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-muted"))
                            .child(instruction),
                    )
                    .child(
                        div()
                            .px(px(14.))
                            .py(px(10.))
                            .rounded(px(8.))
                            .border_1()
                            .border_color(t.c("border-subtle"))
                            .text_size(px(20.))
                            .font_weight(text_medium(&code))
                            .text_color(t.c("shell-strong"))
                            .child(code.clone()),
                    )
                    .child(
                        row()
                            .gap(px(8.))
                            .child({
                                let code_for_open = copy_code.clone();
                                button_base(
                                    "cmp-oauth-open-device",
                                    t.tr("Copy code & open", "复制并打开"),
                                    Some("ArrowUpRight01Icon"),
                                    BtnVariant::Primary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _window, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            code_for_open.clone(),
                                        ));
                                        this.live_market.computers.oauth_code_copied = true;
                                        this.request_computers_oauth_reopen(
                                            h_id_open.clone(),
                                            s_id_open.clone(),
                                            cx,
                                        );
                                        cx.notify();
                                    },
                                ))
                            })
                            .child(
                                button_base(
                                    "cmp-oauth-copy-code",
                                    if self.live_market.computers.oauth_code_copied {
                                        t.tr("Copied", "已复制")
                                    } else {
                                        t.tr("Copy code", "复制代码")
                                    },
                                    Some("Copy01Icon"),
                                    BtnVariant::Secondary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _window, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copy_code.clone(),
                                        ));
                                        this.live_market.computers.oauth_code_copied = true;
                                        cx.notify();
                                    },
                                )),
                            ),
                    );
            } else {
                let h_id = ask.host_id.clone();
                let s_id = ask.item_id.clone();
                body = body
                    .child(div().text_size(px(13.)).text_color(t.c("shell-ink")).child(
                        if state.opened_on_host {
                            if t.zh {
                                format!("正在等待在 {} 上完成浏览器登录…", ask.host_name)
                            } else {
                                format!("Waiting for browser sign-in on {}…", ask.host_name)
                            }
                        } else {
                            t.tr(
                                "Waiting for sign-in to complete in your browser…",
                                "正在等待浏览器完成登录…",
                            )
                            .to_owned()
                        },
                    ))
                    .child(
                        button_base(
                            "cmp-oauth-reopen",
                            t.tr("Open again", "重新打开"),
                            Some("ArrowUpRight01Icon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, _window, cx| {
                                this.request_computers_oauth_reopen(h_id.clone(), s_id.clone(), cx);
                                cx.notify();
                            },
                        )),
                    );
            }
        } else {
            body = body.child(
                div()
                    .text_size(px(13.))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("Connecting…", "正在连接…")),
            );
        }

        let retry_ask = ask.clone();
        col()
            .w_full()
            .child(self.sheet_header(title, subtitle, cx))
            .child(body)
            .child(
                row()
                    .w_full()
                    .px(px(18.))
                    .py(px(12.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .justify_end()
                    .gap(px(8.))
                    .when(error.is_some(), |r| {
                        r.child(
                            button_base(
                                "cmp-oauth-retry",
                                t.tr("Retry", "重试"),
                                Some("RefreshIcon"),
                                BtnVariant::Primary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _window, cx| {
                                    this.request_computers_oauth_connect(
                                        retry_ask.host_id.clone(),
                                        retry_ask.item_id.clone(),
                                        Some(retry_ask.thing_key.clone()),
                                        retry_ask.listing_id.clone(),
                                        retry_ask.host_generation,
                                        cx,
                                    );
                                    cx.notify();
                                },
                            )),
                        )
                    })
                    .child(
                        button_base(
                            "cmp-oauth-cancel",
                            t.tr("Cancel", "取消"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.dismiss_computers_modal(window, cx);
                        })),
                    ),
            )
    }

    fn render_plugin_consent_sheet(
        &self,
        inspected: &WirePluginInspectResponse,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let preview = &inspected.preview;
        let title = if t.zh {
            format!("安装插件「{}」", preview.title)
        } else {
            format!("Install plugin “{}”", preview.title)
        };
        let subtitle = format!(
            "{} · {} · {}",
            preview.publisher, preview.version, inspected.host_name
        );

        let mut body = col()
            .id("cmp-plugin-body")
            .w_full()
            .max_h(px(440.))
            .overflow_y_scroll()
            .p(px(18.))
            .gap(px(12.));

        if !preview.installable {
            body = body.child(
                row()
                    .w_full()
                    .p(px(12.))
                    .rounded(px(9.))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .gap(px(8.))
                    .child(icon("AlertCircleIcon", 16., t.c("tone-red")))
                    .child(div().text_size(px(13.)).text_color(t.c("tone-red")).child(
                        preview.blocked_reason.clone().unwrap_or_else(|| {
                            preview.refusal_reason.clone().unwrap_or_else(|| {
                                t.tr("This plugin cannot be installed.", "无法安装此插件。")
                                    .to_owned()
                            })
                        }),
                    )),
            );
        }

        // Recall notice requires explicit acknowledgement.
        if let Some(recall) = &preview.recall {
            let ack = self.live_market.computers.plugin_accept_recall;
            body = body.child(
                col()
                    .w_full()
                    .p(px(12.))
                    .rounded(px(9.))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(text_medium(&recall.reason))
                            .text_color(t.c("tone-red"))
                            .child(format!(
                                "{}: {}",
                                t.tr("Recalled package", "已撤回的插件"),
                                recall.reason
                            )),
                    )
                    .when_some(recall.advice.clone(), |c, adv| {
                        c.child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-text"))
                                .child(adv),
                        )
                    })
                    .child(
                        row()
                            .items_center()
                            .gap(px(8.))
                            .child(toggle_switch("cmp-plugin-recall-ack", ack, t).on_click(
                                cx.listener(|this, _, _window, cx| {
                                    this.live_market.computers.plugin_accept_recall =
                                        !this.live_market.computers.plugin_accept_recall;
                                    cx.notify();
                                }),
                            ))
                            .child(div().text_size(px(12.)).text_color(t.c("shell-ink")).child(
                                t.tr(
                                    "I understand the recall warning and still want to install",
                                    "我已了解撤回警告，仍要继续安装",
                                ),
                            )),
                    ),
            );
        }

        // Permissions list.
        if !preview.permissions.is_empty() {
            let mut perms = col().w_full().gap(px(6.)).child(
                div()
                    .text_size(px(12.5))
                    .font_weight(text_medium(t.tr("Permissions", "权限")))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("Permissions", "权限")),
            );
            for perm in &preview.permissions {
                let tone = match perm.risk.as_str() {
                    "high" => PillTone::Bad,
                    "caution" => PillTone::Warn,
                    _ => PillTone::Neutral,
                };
                let label = perm
                    .domain
                    .as_ref()
                    .map(|d| format!("{} ({d})", perm.permission))
                    .unwrap_or_else(|| perm.permission.clone());
                perms = perms.child(
                    row()
                        .w_full()
                        .justify_between()
                        .items_center()
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(7.))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(t.c("shell-ink"))
                                .child(label),
                        )
                        .child(status_pill(t, perm.risk.clone(), tone)),
                );
            }
            body = body.child(perms);
        }

        // Bundled MCP servers & program summary.
        if !preview.servers.is_empty() {
            let names = preview
                .servers
                .iter()
                .map(|s| format!("{} ({})", s.name, s.server_type))
                .collect::<Vec<_>>()
                .join(", ");
            body = body.child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("shell-text"))
                    .child(format!(
                        "{}: {names}",
                        t.tr("Bundled MCP servers", "自带 MCP 服务器")
                    )),
            );
        }
        if let Some(prog) = &preview.program {
            let label = prog.name.as_deref().unwrap_or("program");
            body = body.child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("shell-text"))
                    .child(format!("{}: {label}", t.tr("Bundled program", "自带程序"))),
            );
        }

        // Multi-host selector (primary + eligible other online hosts).
        if !inspected.eligible_other_host_ids.is_empty()
            && let Some(ov) = &self.live_market.computers.overview
        {
            let mut host_list = col().w_full().gap(px(6.)).child(
                div()
                    .text_size(px(12.5))
                    .font_weight(text_medium(t.tr("Install on", "安装到")))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("Install on", "安装到")),
            );
            let mut candidates: Vec<Option<String>> = vec![inspected.host_id.clone()];
            candidates.extend(inspected.eligible_other_host_ids.iter().cloned());
            for (idx, h_id) in candidates.into_iter().enumerate() {
                let h_name = ov
                    .computers
                    .iter()
                    .find(|c| c.id == h_id)
                    .map(|c| c.name.clone())
                    .unwrap_or_else(|| {
                        h_id.clone()
                            .unwrap_or_else(|| t.tr("This computer", "这台电脑").to_owned())
                    });
                let hk = host_key(h_id.as_deref());
                let checked = self
                    .live_market
                    .computers
                    .plugin_selected_hosts
                    .contains(&hk);
                host_list = host_list.child(
                    row()
                        .w_full()
                        .justify_between()
                        .items_center()
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(7.))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(t.c("shell-ink"))
                                .child(h_name),
                        )
                        .child(
                            toggle_switch(("cmp-plugin-host", idx), checked, t).on_click(
                                cx.listener(move |this, _, _window, cx| {
                                    if !this.live_market.computers.plugin_selected_hosts.remove(&hk)
                                    {
                                        this.live_market
                                            .computers
                                            .plugin_selected_hosts
                                            .insert(hk.clone());
                                    }
                                    cx.notify();
                                }),
                            ),
                        ),
                );
            }
            body = body.child(host_list);
        }

        let recall_ok = preview.recall.is_none() || self.live_market.computers.plugin_accept_recall;
        let selected_count = self.live_market.computers.plugin_selected_hosts.len();
        let can_install = preview.installable
            && inspected.handle.is_some()
            && recall_ok
            && selected_count > 0
            && !self.live_market.computers.is_busy();
        let handle_opt = inspected.handle.clone();
        let recall_id = preview.recall.as_ref().map(|r| r.id.clone());

        col()
            .w_full()
            .child(self.sheet_header(title, subtitle, cx))
            .child(body)
            .child(
                row()
                    .w_full()
                    .px(px(18.))
                    .py(px(12.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        button_base(
                            "cmp-plugin-discard",
                            t.tr("Cancel", "取消"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.dismiss_computers_modal(window, cx);
                        })),
                    )
                    .when(can_install, |r| {
                        let install_btn_label = if selected_count > 1 {
                            if t.zh {
                                format!("安装到 {selected_count} 台电脑")
                            } else {
                                format!("Install on {selected_count} computers")
                            }
                        } else {
                            t.tr("Install plugin", "安装插件").to_owned()
                        };
                        r.child(
                            button_base(
                                "cmp-plugin-confirm-install",
                                install_btn_label,
                                None,
                                BtnVariant::Primary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _window, cx| {
                                    let Some(handle) = handle_opt.clone() else {
                                        return;
                                    };
                                    let host_ids: Vec<Option<String>> = this
                                        .live_market
                                        .computers
                                        .plugin_selected_hosts
                                        .iter()
                                        .map(|k| host_id_from_key(k))
                                        .collect();
                                    this.request_computers_plugin_install(
                                        handle,
                                        host_ids,
                                        recall_id.clone(),
                                        cx,
                                    );
                                    cx.notify();
                                },
                            )),
                        )
                    }),
            )
    }

    fn render_remove_confirm_dialog(
        &self,
        target: &RemoveConfirmTarget,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let title = if t.zh {
            format!("从 {} 移除「{}」？", target.host_name, target.item_name)
        } else {
            format!("Remove “{}” from {}?", target.item_name, target.host_name)
        };
        let body_text = match target.kind.as_str() {
            "mcp" if target.requires_oauth => {
                if t.zh {
                    format!(
                        "{} 上的新会话将不再带上它，Kettu 也会在 {} 上退出它的登录并清除令牌。",
                        target.host_name, target.host_name
                    )
                } else {
                    format!(
                        "New sessions on {} won't include it, and Kettu will sign out and clear its tokens on {}.",
                        target.host_name, target.host_name
                    )
                }
            }
            "mcp" => {
                if t.zh {
                    format!(
                        "{} 上的新会话将不再带上它，保存在 {} 上的密钥也会一起删除。",
                        target.host_name, target.host_name
                    )
                } else {
                    format!(
                        "New sessions on {} won't include it, and its stored keys on {} will be deleted.",
                        target.host_name, target.host_name
                    )
                }
            }
            "plugins" => {
                if t.zh {
                    format!(
                        "在 {} 上，它带来的技能、MCP 服务器、命令、角色和工作流会一起移除。",
                        target.host_name
                    )
                } else {
                    format!(
                        "Everything it added on {} (skills, MCP servers, commands, roles, workflows) will be removed.",
                        target.host_name
                    )
                }
            }
            "workflows" => {
                if t.zh {
                    format!(
                        "将从 {} 的工作流库中删除它；正在运行的任务不受影响。",
                        target.host_name
                    )
                } else {
                    format!(
                        "Removes it from {}'s workflow library; running tasks are unaffected.",
                        target.host_name
                    )
                }
            }
            _ => {
                if t.zh {
                    format!(
                        "移除后，{} 上的智能体将不再使用该技能。随时可以重新安装。",
                        target.host_name
                    )
                } else {
                    format!(
                        "Agents on {} will stop using this skill. You can install it again anytime.",
                        target.host_name
                    )
                }
            }
        };

        let mut body = col().w_full().p(px(18.)).gap(px(10.)).child(
            div()
                .text_size(px(13.))
                .text_color(t.c("shell-text"))
                .child(body_text),
        );

        if !target.active_memory_layers.is_empty() {
            let layers = target.active_memory_layers.join(", ");
            let guard = if t.zh {
                format!("此插件当前仍承担记忆层：{layers}。")
            } else {
                format!("This plugin is currently active for memory layers: {layers}.")
            };
            body = body.child(
                div()
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(t.c("info-tint"))
                    .text_size(px(12.5))
                    .text_color(t.c("shell-ink"))
                    .child(guard),
            );
        }

        let target_clone = target.clone();
        col()
            .w_full()
            .child(self.sheet_header(title, target.host_name.clone(), cx))
            .child(body)
            .child(
                row()
                    .w_full()
                    .px(px(18.))
                    .py(px(12.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        button_base(
                            "cmp-rm-cancel",
                            t.tr("Cancel", "取消"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.dismiss_computers_modal(window, cx);
                        })),
                    )
                    .child(
                        button_base(
                            "cmp-rm-confirm",
                            t.tr("Remove", "移除"),
                            None,
                            BtnVariant::Danger,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, _window, cx| {
                                this.request_computers_remove_item(&target_clone, cx);
                                cx.notify();
                            },
                        )),
                    ),
            )
    }
}
