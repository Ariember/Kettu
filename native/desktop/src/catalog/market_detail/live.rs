//! Live Marketplace detail views for GPUI `--live` mode.
//! Renders real host details for Built-in Kettu MCP, installed plugins (with live
//! enable/disable toggle), installed MCP servers, built-in skills, catalog items
//! and community listings without exposing secrets, env vars, local paths or raw URLs.
use std::collections::BTreeMap;

use gpui::prelude::*;
use gpui::{AnyElement, Div, FontWeight, SharedString, WindowControlArea, div, px};

use crate::Workbench;
use crate::catalog::data::TileBrand;
use crate::catalog::market::live::{
    community_kind_label, mcp_run_state_pill, plugin_state_pill, short_server_label,
    tile_for_brand, transport_label,
};
use crate::catalog::widgets::{
    BtnSize, BtnVariant, PillTone, button_base, card_surface, item_tile, status_pill, text_medium,
    toggle_switch, verified_badge,
};
use crate::host::live as host_live;
use crate::market_live::{
    LiveBuiltinMcp, LiveCatalogServer, LiveCatalogSkill, LiveCommunityItem, LiveDetailPayload,
    LiveDetailTarget, LiveInstalledPlugin, LiveMcpServerStatus, LiveToolAgents, market_error_label,
};
use crate::ui::{SCROLLBAR_WIDTH, Theme, col, icon, row, scrollbar};

fn fact_cell(label: &'static str, val: String, first: bool, t: Theme) -> Div {
    let weight = text_medium(&val);
    col()
        .gap(px(2.))
        .when(!first, |el| {
            el.pl(px(20.))
                .border_l_1()
                .border_color(t.c("border-subtle"))
        })
        .pr(px(20.))
        .child(
            div()
                .text_size(px(12.))
                .text_color(t.c("shell-faint"))
                .child(label),
        )
        .child(
            div()
                .text_size(px(13.))
                .font_weight(weight)
                .text_color(t.c("shell-ink"))
                .child(val),
        )
}

fn section_title(label: &'static str, t: Theme) -> Div {
    div()
        .text_size(px(14.5))
        .font_weight(text_medium(label))
        .text_color(t.c("shell-ink"))
        .child(label)
}

fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else {
        format!("{:.1} KB", bytes as f64 / 1024.)
    }
}

fn controlled_install_notice(t: Theme) -> Div {
    card_surface(t)
        .p(px(14.))
        .gap(px(6.))
        .child(
            row()
                .gap(px(6.))
                .child(icon("Shield01Icon", 14., t.c("shell-muted")))
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(text_medium(t.tr("Controlled read-only view", "受控只读视图")))
                        .text_color(t.c("shell-ink"))
                        .child(t.tr("Controlled read-only view", "受控只读视图")),
                ),
        )
        .child(
            div()
                .text_size(px(12.5))
                .line_height(px(18.5))
                .text_color(t.c("shell-muted"))
                .child(t.tr(
                    "Direct installation of external packages, arbitrary commands, and secrets is intentionally gated here to avoid executing unreviewed code.",
                    "为避免直接安装或执行未审查的外部代码与凭据，当前界面仅提供受控详情浏览与已安装插件启停管理。",
                )),
        )
}

impl Workbench {
    pub(crate) fn render_live_market_detail(
        &mut self,
        target: LiveDetailTarget,
        width: f32,
        height: f32,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let avail = (width - SCROLLBAR_WIDTH).max(1.);
        let side_margin = if avail >= 680. { 32. } else { 16. };
        let col_w = (avail - side_margin * 2.).clamp(1., 957.);
        let two_cols = avail >= 820.;

        let scroll_key = SharedString::from(format!("live-mkt-detail-{target:?}"));
        let scroll = window.use_keyed_state(scroll_key, cx, |_, _| gpui::ScrollHandle::new());
        let scroll = scroll.read(cx).clone();

        let back_lbl = t.tr("Marketplace", "市场");
        let can_refresh = target.rpc_args().is_some();
        let target_refresh = target.clone();
        let loading = self.live_market.is_detail_loading();

        let back_bar = row()
            .w_full()
            .justify_between()
            .gap(px(8.))
            .child(
                row()
                    .id("live-mkt-detail-back")
                    .role(gpui::Role::Button)
                    .aria_label(back_lbl)
                    .h(px(28.))
                    .px(px(8.))
                    .ml(px(-6.))
                    .gap(px(4.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .text_size(px(13.))
                    .text_color(t.c("shell-muted"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.close_live_market_detail(cx);
                    }))
                    .child(icon("ArrowLeft01Icon", 15., t.c("shell-muted")))
                    .child(back_lbl),
            )
            .when(can_refresh, |el| {
                el.child(
                    button_base(
                        "live-mkt-detail-refresh",
                        if loading {
                            t.tr("Refreshing…", "刷新中…")
                        } else {
                            t.tr("Refresh", "刷新")
                        },
                        Some("RefreshIcon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.request_live_market_detail(target_refresh.clone(), cx);
                        cx.notify();
                    })),
                )
            });

        let content = match &target {
            LiveDetailTarget::BuiltinKettu => {
                self.render_live_market_builtin_kettu_body(two_cols, cx)
            }
            LiveDetailTarget::InstalledPlugin(plugin_id) => {
                self.render_live_market_plugin_detail_body(plugin_id, two_cols, cx)
            }
            LiveDetailTarget::InstalledMcp(server_id) => {
                self.render_live_market_installed_mcp_body(server_id, two_cols, cx)
            }
            LiveDetailTarget::CatalogMcp(server_id) => {
                self.render_live_market_catalog_mcp_body(server_id, two_cols)
            }
            LiveDetailTarget::BuiltinSkill(name) => {
                self.render_live_market_builtin_skill_body(name, two_cols, cx)
            }
            LiveDetailTarget::CatalogSkill(skill_id) => {
                self.render_live_market_catalog_skill_body(skill_id, two_cols)
            }
            LiveDetailTarget::Community(listing_id) => {
                self.render_live_market_community_body(listing_id, two_cols, cx)
            }
        };

        div()
            .relative()
            .w(px(width))
            .h(px(height))
            .bg(t.c("bg-app"))
            .child(
                div()
                    .id("live-mkt-detail-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .h(px(40.))
                            .window_control_area(WindowControlArea::Drag),
                    )
                    .child(
                        div().w_full().pr(px(SCROLLBAR_WIDTH)).child(
                            col()
                                .w(px(col_w))
                                .mx_auto()
                                .pt(px(36.))
                                .pb(px(64.))
                                .gap(px(16.))
                                .child(back_bar)
                                .child(content),
                        ),
                    ),
            )
            .child(scrollbar("live-mkt-detail-scrollbar", &scroll, t))
            .into_any_element()
    }

    fn render_live_market_detail_status(
        &self,
        target: LiveDetailTarget,
        cx: &mut gpui::Context<Self>,
    ) -> Option<Div> {
        let t = self.theme;
        if self.live_market.is_detail_loading() {
            return Some(
                row()
                    .w_full()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(9.))
                    .bg(t.c("bg-subtle"))
                    .child(icon("RefreshIcon", 14., t.c("shell-muted")))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr("Loading details from host…", "正在从宿主机加载详情…")),
                    ),
            );
        }
        if let Some(code) = &self.live_market.detail_error {
            let msg = market_error_label(code, t);
            return Some(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(10.))
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(9.))
                    .bg(t.c("settings-warn-bg"))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.5))
                            .text_color(t.c("settings-warn-ink"))
                            .child(msg),
                    )
                    .child(
                        button_base(
                            "live-detail-retry",
                            t.tr("Retry", "重试"),
                            Some("RefreshIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request_live_market_detail(target.clone(), cx);
                            cx.notify();
                        })),
                    ),
            );
        }
        None
    }

    fn render_live_market_builtin_kettu_body(
        &self,
        two_cols: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let builtin: Option<LiveBuiltinMcp> = self
            .live_market
            .detail_data
            .as_ref()
            .and_then(|d| match &d.detail {
                Some(LiveDetailPayload::BuiltinKettu { builtin }) => Some(builtin.clone()),
                _ => None,
            })
            .or_else(|| {
                self.live_market
                    .overview
                    .as_ref()
                    .and_then(|ov| ov.mcp.builtin.clone())
            });

        let Some(builtin) = builtin else {
            return self
                .render_live_market_detail_status(LiveDetailTarget::BuiltinKettu, cx)
                .unwrap_or_else(|| missing_detail_card(t));
        };

        let (state_lbl, state_tone) = if builtin.running {
            (t.tr("Running", "运行中"), PillTone::Ok)
        } else if builtin.has_error {
            (t.tr("Error", "异常"), PillTone::Bad)
        } else {
            (t.tr("Stopped", "未启动"), PillTone::Warn)
        };

        let hero = row()
            .items_start()
            .gap(px(16.))
            .child(item_tile(TileBrand::Kettu, true, t))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(4.))
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(22.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-strong"))
                                    .child(builtin.title.clone()),
                            )
                            .child(status_pill(t, state_lbl, state_tone))
                            .child(status_pill(
                                t,
                                if builtin.external_enabled {
                                    t.tr("External MCP on", "外部 MCP 已开启")
                                } else {
                                    t.tr("Local only", "仅本机")
                                },
                                PillTone::Neutral,
                            )),
                    )
                    .child(
                        div()
                            .text_size(px(13.5))
                            .line_height(px(20.))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Built-in Kettu MCP server providing artifacts, sessions, memory and controlled tools to local agents.",
                                "Kettu 内置 MCP 服务器，为本机智能体提供产物、会话、记忆与受控工具能力。",
                            )),
                    ),
            );

        let facts = row()
            .w_full()
            .flex_wrap()
            .gap_y(px(10.))
            .py(px(12.))
            .border_t_1()
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(fact_cell(
                t.tr("Active tools", "已启用工具"),
                format!("{}/{}", builtin.active_tools_count, builtin.tools_count),
                true,
                t,
            ))
            .child(fact_cell(
                t.tr("Agent configs", "智能体配置"),
                builtin.places.len().to_string(),
                false,
                t,
            ))
            .child(fact_cell(
                t.tr("Server name", "服务器名"),
                builtin.name.clone(),
                false,
                t,
            ));

        // Group tools by capability group.
        let mut grouped: BTreeMap<String, Vec<_>> = BTreeMap::new();
        for tool in &builtin.tools {
            grouped.entry(tool.group.clone()).or_default().push(tool);
        }

        let mut main_col = col().gap(px(14.));
        if let Some(banner) =
            self.render_live_market_detail_status(LiveDetailTarget::BuiltinKettu, cx)
        {
            main_col = main_col.child(banner);
        }
        main_col = main_col.child(section_title(t.tr("Built-in tools", "内置工具列表"), t));
        if grouped.is_empty() {
            main_col = main_col.child(
                card_surface(t).p(px(14.)).child(
                    div()
                        .text_size(px(13.))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr("No built-in tools reported.", "未报告内置工具。")),
                ),
            );
        } else {
            for (group, tools) in grouped {
                main_col = main_col.child(
                    col()
                        .gap(px(6.))
                        .child(
                            row()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .font_weight(text_medium(&group))
                                        .text_color(t.c("shell-muted"))
                                        .child(group),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(t.c("shell-faint"))
                                        .child(tools.len().to_string()),
                                ),
                        )
                        .child(card_surface(t).overflow_hidden().children(
                            tools.into_iter().enumerate().map(|(idx, tool)| {
                                row()
                                    .w_full()
                                    .px(px(14.))
                                    .py(px(10.))
                                    .gap(px(10.))
                                    .justify_between()
                                    .when(idx > 0, |el| {
                                        el.border_t_1().border_color(t.c("border-subtle"))
                                    })
                                    .child(
                                        col()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(2.))
                                            .child(
                                                div()
                                                    .truncate()
                                                    .font_family("JetBrains Mono")
                                                    .text_size(px(12.5))
                                                    .text_color(t.c("shell-ink"))
                                                    .child(tool.name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(12.))
                                                    .text_color(t.c("shell-muted"))
                                                    .child(tool.description.clone()),
                                            ),
                                    )
                                    .child(
                                        row()
                                            .flex_none()
                                            .gap(px(4.))
                                            .when(tool.off, |el| {
                                                el.child(status_pill(
                                                    t,
                                                    t.tr("Off", "已关闭"),
                                                    PillTone::Neutral,
                                                ))
                                            })
                                            .when(tool.locked, |el| {
                                                el.child(status_pill(
                                                    t,
                                                    t.tr("Core", "核心"),
                                                    PillTone::Info,
                                                ))
                                            })
                                            .when(tool.asks, |el| {
                                                el.child(status_pill(
                                                    t,
                                                    t.tr("Asks", "需确认"),
                                                    PillTone::Warn,
                                                ))
                                            })
                                            .when(tool.read_only, |el| {
                                                el.child(status_pill(
                                                    t,
                                                    t.tr("Read-only", "只读"),
                                                    PillTone::Neutral,
                                                ))
                                            }),
                                    )
                            }),
                        )),
                );
            }
        }

        let side_col = col().gap(px(12.)).child(
            col()
                .gap(px(8.))
                .child(section_title(t.tr("Agent configs", "智能体配置状态"), t))
                .child(card_surface(t).overflow_hidden().children(
                    builtin.places.iter().enumerate().map(|(idx, place)| {
                        row()
                            .w_full()
                            .px(px(12.))
                            .py(px(10.))
                            .gap(px(8.))
                            .justify_between()
                            .when(idx > 0, |el| {
                                el.border_t_1().border_color(t.c("border-subtle"))
                            })
                            .child(
                                row()
                                    .min_w_0()
                                    .gap(px(8.))
                                    .child(icon(
                                        host_live::mark(&place.agent_id),
                                        15.,
                                        t.c("shell-ink"),
                                    ))
                                    .child(
                                        col()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(13.))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(t.c("shell-ink"))
                                                    .child(place.agent_id.clone()),
                                            )
                                            .when_some(place.list_command.as_ref(), |el, cmd| {
                                                el.child(
                                                    div()
                                                        .font_family("JetBrains Mono")
                                                        .text_size(px(11.5))
                                                        .text_color(t.c("shell-faint"))
                                                        .child(cmd.clone()),
                                                )
                                            }),
                                    ),
                            )
                            .child(status_pill(
                                t,
                                if place.exists {
                                    t.tr("Found", "已发现")
                                } else {
                                    t.tr("Not found", "未配置")
                                },
                                if place.exists {
                                    PillTone::Ok
                                } else {
                                    PillTone::Neutral
                                },
                            ))
                    }),
                )),
        );

        col()
            .w_full()
            .gap(px(16.))
            .child(hero)
            .child(facts)
            .child(two_col_layout(two_cols, main_col, side_col))
    }

    fn render_live_market_plugin_detail_body(
        &self,
        plugin_id: &str,
        two_cols: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let target = LiveDetailTarget::InstalledPlugin(plugin_id.to_owned());

        let detail_payload = self
            .live_market
            .detail_data
            .as_ref()
            .filter(|d| d.kind == "plugin" && d.id == plugin_id)
            .and_then(|d| match &d.detail {
                Some(LiveDetailPayload::Plugin {
                    plugin,
                    skill_names,
                    server_names,
                    command_names,
                    role_names,
                    workflow_names,
                    theme_names,
                    template_names,
                    tool_names,
                    settings,
                    warnings_count,
                }) => Some((
                    plugin.clone(),
                    skill_names.clone(),
                    server_names.clone(),
                    command_names.clone(),
                    role_names.clone(),
                    workflow_names.clone(),
                    theme_names.clone(),
                    template_names.clone(),
                    tool_names.clone(),
                    settings.clone(),
                    *warnings_count,
                )),
                _ => None,
            });

        let overview_plugin: Option<LiveInstalledPlugin> = self
            .live_market
            .overview
            .as_ref()
            .and_then(|ov| ov.plugins.installed.iter().find(|p| p.id == plugin_id))
            .cloned();

        let Some(plugin) = detail_payload
            .as_ref()
            .map(|(p, ..)| p.clone())
            .or(overview_plugin)
        else {
            return self
                .render_live_market_detail_status(target, cx)
                .unwrap_or_else(|| missing_detail_card(t));
        };

        let enabled = plugin.enabled;
        let toggling = self.live_market.is_plugin_toggling(&plugin.id);
        let pid_toggle = plugin.id.clone();
        let (st_lbl, st_tone) = plugin_state_pill(&plugin.state, t);

        let hero = row()
            .w_full()
            .items_start()
            .justify_between()
            .flex_wrap()
            .gap(px(16.))
            .child(
                row()
                    .flex_1()
                    .min_w(px(240.))
                    .items_start()
                    .gap(px(16.))
                    .child(item_tile(
                        tile_for_brand(None, &plugin.name, "plugin"),
                        true,
                        t,
                    ))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(4.))
                            .child(
                                row()
                                    .flex_wrap()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .text_size(px(22.))
                                            .line_height(px(28.))
                                            .font_weight(text_medium(&plugin.title))
                                            .text_color(t.c("shell-strong"))
                                            .child(plugin.title.clone()),
                                    )
                                    .child(status_pill(t, st_lbl, st_tone))
                                    .when(plugin.development, |el| {
                                        el.child(status_pill(
                                            t,
                                            t.tr("Local dev", "本地开发"),
                                            PillTone::Info,
                                        ))
                                    }),
                            )
                            .child(
                                row()
                                    .flex_wrap()
                                    .gap(px(6.))
                                    .text_size(px(13.))
                                    .text_color(t.c("shell-muted"))
                                    .child(
                                        plugin
                                            .author
                                            .clone()
                                            .or(plugin.origin.clone())
                                            .unwrap_or_else(|| plugin.name.clone()),
                                    )
                                    .child("·")
                                    .child(t.tr("Plugin", "插件")),
                            )
                            .when(!plugin.description.is_empty(), |el| {
                                el.child(
                                    div()
                                        .mt(px(4.))
                                        .text_size(px(13.5))
                                        .line_height(px(21.))
                                        .text_color(t.c("shell-text"))
                                        .child(plugin.description.clone()),
                                )
                            }),
                    ),
            )
            .child(
                row()
                    .gap(px(10.))
                    .when(toggling, |el| {
                        el.child(
                            div()
                                .text_size(px(12.5))
                                .text_color(t.c("shell-muted"))
                                .child(t.tr("Updating…", "更新中…")),
                        )
                    })
                    .child(
                        toggle_switch("live-detail-plugin-sw", enabled, t)
                            .when(toggling, |el| el.opacity(0.5))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_live_plugin_enabled(pid_toggle.clone(), !enabled, cx);
                            })),
                    ),
            );

        let runtime_label = if plugin.native {
            t.tr("Native", "原生扩展")
        } else if plugin.has_script {
            t.tr("Sandbox script", "沙箱脚本")
        } else {
            t.tr("Declarative", "声明式")
        };
        let source_label = match plugin.source_kind.as_str() {
            "kettu" => t.tr("Kettu Marketplace", "Kettu 市场"),
            "github" => "GitHub",
            _ => t.tr("Local folder", "本地目录"),
        };
        let agents_label = match &plugin.tool_agents {
            LiveToolAgents::All(_) => t.tr("All agents", "所有智能体").to_owned(),
            LiveToolAgents::List(list) if list.is_empty() => {
                t.tr("No agents", "无智能体").to_owned()
            }
            LiveToolAgents::List(list) => list.join(", "),
        };

        let facts = row()
            .w_full()
            .flex_wrap()
            .gap_y(px(10.))
            .py(px(12.))
            .border_t_1()
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(fact_cell(
                t.tr("Runtime", "运行模式"),
                runtime_label.to_owned(),
                true,
                t,
            ))
            .child(fact_cell(
                t.tr("Source", "来源"),
                source_label.to_owned(),
                false,
                t,
            ))
            .child(fact_cell(
                t.tr("Version", "版本"),
                plugin
                    .version
                    .as_ref()
                    .map_or_else(|| "—".to_owned(), |v| format!("v{v}")),
                false,
                t,
            ))
            .child(fact_cell(
                t.tr("Tool scope", "工具范围"),
                agents_label,
                false,
                t,
            ));

        let mut main_col = col().gap(px(16.));
        if let Some(banner) = self.render_live_market_detail_status(target, cx) {
            main_col = main_col.child(banner);
        }
        if let Some(st) = &plugin.status {
            main_col = main_col.child(
                card_surface(t)
                    .p(px(14.))
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.c("shell-faint"))
                            .child(t.tr("Runtime status", "运行状态")),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(t.c("shell-ink"))
                            .child(st.clone()),
                    ),
            );
        }

        // Permissions section
        main_col = main_col.child(
            col()
                .gap(px(8.))
                .child(section_title(t.tr("Permissions", "声明权限"), t))
                .child(if plugin.permissions.is_empty() {
                    card_surface(t).p(px(14.)).child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "This plugin declares no extra host or network permissions.",
                                "此插件未声明额外的宿主或网络权限。",
                            )),
                    )
                } else {
                    card_surface(t).overflow_hidden().children(
                        plugin.permissions.iter().enumerate().map(|(idx, perm)| {
                            let (risk_lbl, risk_tone) = match perm.risk.as_str() {
                                "high" => (t.tr("High risk", "高风险"), PillTone::Bad),
                                "caution" => (t.tr("Caution", "需注意"), PillTone::Warn),
                                _ => (t.tr("Normal", "常规"), PillTone::Neutral),
                            };
                            row()
                                .w_full()
                                .px(px(14.))
                                .py(px(10.))
                                .justify_between()
                                .gap(px(8.))
                                .when(idx > 0, |el| {
                                    el.border_t_1().border_color(t.c("border-subtle"))
                                })
                                .child(
                                    row()
                                        .min_w_0()
                                        .gap(px(8.))
                                        .child(
                                            div()
                                                .truncate()
                                                .font_family("JetBrains Mono")
                                                .text_size(px(12.5))
                                                .text_color(t.c("shell-ink"))
                                                .child(perm.permission.clone()),
                                        )
                                        .when(perm.is_network, |el| {
                                            el.child(status_pill(
                                                t,
                                                t.tr("Network", "网络"),
                                                PillTone::Info,
                                            ))
                                        }),
                                )
                                .child(status_pill(t, risk_lbl, risk_tone))
                        }),
                    )
                }),
        );

        // Settings summary (values & secrets are never returned on the wire)
        if let Some((
            _,
            skill_names,
            server_names,
            command_names,
            role_names,
            workflow_names,
            theme_names,
            template_names,
            tool_names,
            settings,
            warnings_count,
        )) = detail_payload
        {
            if !settings.is_empty() {
                main_col = main_col.child(
                    col()
                        .gap(px(8.))
                        .child(section_title(t.tr("Settings status", "配置项状态"), t))
                        .child(card_surface(t).overflow_hidden().children(
                            settings.iter().enumerate().map(|(idx, s)| {
                                row()
                                    .w_full()
                                    .px(px(14.))
                                    .py(px(10.))
                                    .justify_between()
                                    .gap(px(10.))
                                    .when(idx > 0, |el| {
                                        el.border_t_1().border_color(t.c("border-subtle"))
                                    })
                                    .child(
                                        col()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(2.))
                                            .child(
                                                row()
                                                    .gap(px(6.))
                                                    .child(
                                                        div()
                                                            .text_size(px(13.))
                                                            .font_weight(text_medium(&s.title))
                                                            .text_color(t.c("shell-ink"))
                                                            .child(s.title.clone()),
                                                    )
                                                    .child(status_pill(
                                                        t,
                                                        s.setting_type.clone(),
                                                        PillTone::Neutral,
                                                    ))
                                                    .when(s.required, |el| {
                                                        el.child(status_pill(
                                                            t,
                                                            t.tr("Required", "必填"),
                                                            PillTone::Warn,
                                                        ))
                                                    }),
                                            )
                                            .when(!s.description.is_empty(), |el| {
                                                el.child(
                                                    div()
                                                        .text_size(px(12.))
                                                        .text_color(t.c("shell-muted"))
                                                        .child(s.description.clone()),
                                                )
                                            }),
                                    )
                                    .child(status_pill(
                                        t,
                                        if s.is_set {
                                            t.tr("Configured", "已配置")
                                        } else {
                                            t.tr("Not set", "未配置")
                                        },
                                        if s.is_set {
                                            PillTone::Ok
                                        } else {
                                            PillTone::Neutral
                                        },
                                    ))
                            }),
                        )),
                );
            }

            let component_groups: [(&'static str, Vec<String>); 8] = [
                (t.tr("Skills", "技能"), skill_names),
                (t.tr("MCP servers", "MCP 服务器"), server_names),
                (t.tr("Tools", "工具"), tool_names),
                (t.tr("Commands", "命令"), command_names),
                (t.tr("Roles", "角色"), role_names),
                (t.tr("Workflows", "工作流"), workflow_names),
                (t.tr("Themes", "主题"), theme_names),
                (t.tr("Templates", "模板"), template_names),
            ];
            let non_empty: Vec<_> = component_groups
                .into_iter()
                .filter(|(_, items)| !items.is_empty())
                .collect();
            if !non_empty.is_empty() {
                main_col = main_col.child(
                    col()
                        .gap(px(8.))
                        .child(section_title(t.tr("Included items", "包含内容"), t))
                        .child(
                            card_surface(t).overflow_hidden().children(
                                non_empty
                                    .into_iter()
                                    .enumerate()
                                    .map(|(idx, (lbl, items))| {
                                        col()
                                            .w_full()
                                            .px(px(14.))
                                            .py(px(10.))
                                            .gap(px(6.))
                                            .when(idx > 0, |el| {
                                                el.border_t_1().border_color(t.c("border-subtle"))
                                            })
                                            .child(
                                                div()
                                                    .text_size(px(12.5))
                                                    .font_weight(text_medium(lbl))
                                                    .text_color(t.c("shell-muted"))
                                                    .child(lbl),
                                            )
                                            .child(
                                                row().flex_wrap().gap(px(6.)).children(
                                                    items.into_iter().map(|n| {
                                                        status_pill(t, n, PillTone::Neutral)
                                                    }),
                                                ),
                                            )
                                    }),
                            ),
                        ),
                );
            }
            if warnings_count > 0 {
                main_col = main_col.child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("shell-muted"))
                        .child(if t.zh {
                            format!("清单解析时忽略了 {warnings_count} 条不兼容告警。")
                        } else {
                            format!("{warnings_count} manifest warning(s) recorded on host.")
                        }),
                );
            }
        }

        let side_col = col().gap(px(12.)).child(
            card_surface(t)
                .p(px(14.))
                .gap(px(8.))
                .child(section_title(t.tr("Summary", "摘要"), t))
                .child(summary_kv(
                    t.tr("Script", "脚本状态"),
                    plugin
                        .script_state
                        .clone()
                        .unwrap_or_else(|| t.tr("None", "无").to_owned()),
                    t,
                ))
                .child(summary_kv(
                    t.tr("License", "许可证"),
                    plugin.license.clone().unwrap_or_else(|| "—".to_owned()),
                    t,
                ))
                .child(summary_kv(
                    t.tr("Secrets stored", "已存密钥数"),
                    plugin.secrets_set_count.to_string(),
                    t,
                ))
                .child(summary_kv(
                    t.tr("Missing required", "缺少必填项"),
                    plugin.missing_settings_count.to_string(),
                    t,
                ))
                .child(summary_kv(
                    t.tr("Components", "组件总数"),
                    (plugin.skills_count
                        + plugin.servers_count
                        + plugin.workflows_count
                        + plugin.commands_count
                        + plugin.roles_count
                        + plugin.themes_count
                        + plugin.templates_count
                        + plugin.tools_count)
                        .to_string(),
                    t,
                ))
                .when(plugin.has_update_error, |el| {
                    el.child(status_pill(
                        t,
                        t.tr("Update check failed", "检查更新失败"),
                        PillTone::Warn,
                    ))
                })
                .when(plugin.has_previous, |el| {
                    el.child(status_pill(
                        t,
                        t.tr("Rollback available", "支持回滚版本"),
                        PillTone::Info,
                    ))
                }),
        );

        col()
            .w_full()
            .gap(px(16.))
            .child(hero)
            .child(facts)
            .child(two_col_layout(two_cols, main_col, side_col))
    }

    fn render_live_market_installed_mcp_body(
        &self,
        server_id: &str,
        two_cols: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let target = LiveDetailTarget::InstalledMcp(server_id.to_owned());

        let detail_payload = self
            .live_market
            .detail_data
            .as_ref()
            .filter(|d| d.kind == "mcp" && d.id == server_id)
            .and_then(|d| match &d.detail {
                Some(LiveDetailPayload::Mcp {
                    status,
                    tools,
                    added_tools,
                    changed_tools,
                    removed_tools,
                }) => Some((
                    status.clone(),
                    tools.clone(),
                    added_tools.clone(),
                    changed_tools.clone(),
                    removed_tools.clone(),
                )),
                _ => None,
            });

        let overview_status: Option<LiveMcpServerStatus> = self
            .live_market
            .overview
            .as_ref()
            .and_then(|ov| ov.mcp.servers.iter().find(|s| s.server_id == server_id))
            .cloned();

        let catalog_info: Option<LiveCatalogServer> = self
            .live_market
            .overview
            .as_ref()
            .and_then(|ov| {
                ov.catalog
                    .sections
                    .iter()
                    .flat_map(|sec| sec.items.iter())
                    .find(|item| item.id == server_id)
            })
            .cloned();

        let Some(status) = detail_payload
            .as_ref()
            .map(|(s, ..)| s.clone())
            .or(overview_status)
        else {
            return self
                .render_live_market_detail_status(target, cx)
                .unwrap_or_else(|| missing_detail_card(t));
        };

        let title = catalog_info
            .as_ref()
            .map(|c| c.title.clone())
            .unwrap_or_else(|| short_server_label(&status.server_id));
        let tile = tile_for_brand(
            catalog_info.as_ref().and_then(|c| c.brand.as_deref()),
            &status.server_id,
            "mcp",
        );
        let (run_lbl, run_tone) = mcp_run_state_pill(&status.run_state, status.instances, t);

        let hero = row()
            .items_start()
            .gap(px(16.))
            .child(item_tile(tile, true, t))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(4.))
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(22.))
                                    .font_weight(text_medium(&title))
                                    .text_color(t.c("shell-strong"))
                                    .child(title),
                            )
                            .child(status_pill(t, run_lbl, run_tone))
                            .when_some(status.connection_state.as_ref(), |el, conn| {
                                let (cl, ct) = match conn.as_str() {
                                    "connected" => (t.tr("Connected", "已连接"), PillTone::Ok),
                                    "needs-reconnect" => {
                                        (t.tr("Reconnect", "需重新连接"), PillTone::Warn)
                                    }
                                    "error" => (t.tr("Auth error", "认证异常"), PillTone::Bad),
                                    _ => (t.tr("Disconnected", "未连接"), PillTone::Neutral),
                                };
                                el.child(status_pill(t, cl, ct))
                            }),
                    )
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(12.))
                            .text_color(t.c("shell-muted"))
                            .child(status.server_id.clone()),
                    )
                    .when_some(catalog_info.as_ref(), |el, cat| {
                        el.child(
                            div()
                                .mt(px(4.))
                                .text_size(px(13.5))
                                .line_height(px(20.))
                                .text_color(t.c("shell-text"))
                                .child(cat.description.clone()),
                        )
                    }),
            );

        let facts = row()
            .w_full()
            .flex_wrap()
            .gap_y(px(10.))
            .py(px(12.))
            .border_t_1()
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(fact_cell(
                t.tr("Tools", "工具数"),
                match (status.active_tools_count, status.tools_count) {
                    (Some(a), Some(tot)) => format!("{a}/{tot}"),
                    _ => "—".to_owned(),
                },
                true,
                t,
            ))
            .child(fact_cell(
                t.tr("Keys stored", "已存凭据"),
                status.keys_set_count.to_string(),
                false,
                t,
            ))
            .child(fact_cell(
                t.tr("Check status", "探测状态"),
                match status.check_state.as_deref() {
                    Some("connected") => t.tr("Healthy", "正常").to_owned(),
                    Some("checking") => t.tr("Checking…", "检测中…").to_owned(),
                    Some("needs-sign-in") => t.tr("Needs sign-in", "需登录").to_owned(),
                    Some("project-only") => t.tr("Project scoped", "项目级").to_owned(),
                    Some("error") => status
                        .check_reason
                        .clone()
                        .unwrap_or_else(|| t.tr("Failed", "失败").to_owned()),
                    _ => "—".to_owned(),
                },
                false,
                t,
            ))
            .child(fact_cell(
                t.tr("Pending changes", "待审变更"),
                status.pending_tool_changes.to_string(),
                false,
                t,
            ));

        let mut main_col = col().gap(px(14.));
        if let Some(banner) = self.render_live_market_detail_status(target, cx) {
            main_col = main_col.child(banner);
        }

        if let Some((_, tools, added, changed, removed)) = detail_payload {
            if !added.is_empty() || !changed.is_empty() || !removed.is_empty() {
                main_col = main_col.child(
                    card_surface(t)
                        .p(px(14.))
                        .gap(px(6.))
                        .child(section_title(
                            t.tr("Tool schema changes", "工具定义变更"),
                            t,
                        ))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(t.c("shell-muted"))
                                .child(if t.zh {
                                    format!(
                                        "新增 {} · 修改 {} · 移除 {}",
                                        added.len(),
                                        changed.len(),
                                        removed.len()
                                    )
                                } else {
                                    format!(
                                        "Added {} · Changed {} · Removed {}",
                                        added.len(),
                                        changed.len(),
                                        removed.len()
                                    )
                                }),
                        ),
                );
            }

            main_col = main_col.child(section_title(t.tr("Exposed tools", "提供的工具"), t));
            if let Some(list) = tools {
                if list.is_empty() {
                    main_col = main_col.child(
                        card_surface(t).p(px(14.)).child(
                            div()
                                .text_size(px(13.))
                                .text_color(t.c("shell-muted"))
                                .child(t.tr("Server listed no tools.", "服务器未声明工具。")),
                        ),
                    );
                } else {
                    main_col = main_col.child(card_surface(t).overflow_hidden().children(
                        list.into_iter().enumerate().map(|(idx, tool)| {
                            row()
                                .w_full()
                                .px(px(14.))
                                .py(px(10.))
                                .gap(px(10.))
                                .justify_between()
                                .when(idx > 0, |el| {
                                    el.border_t_1().border_color(t.c("border-subtle"))
                                })
                                .child(
                                    col()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(2.))
                                        .child(
                                            div()
                                                .truncate()
                                                .font_family("JetBrains Mono")
                                                .text_size(px(12.5))
                                                .text_color(t.c("shell-ink"))
                                                .child(tool.name),
                                        )
                                        .when(!tool.summary.is_empty(), |el| {
                                            el.child(
                                                div()
                                                    .text_size(px(12.))
                                                    .text_color(t.c("shell-muted"))
                                                    .child(tool.summary),
                                            )
                                        }),
                                )
                                .child(
                                    row()
                                        .flex_none()
                                        .gap(px(4.))
                                        .children(tool.tags.into_iter().map(|tag| {
                                            let tone = if tag == "deletes" {
                                                PillTone::Bad
                                            } else if tag == "changes" {
                                                PillTone::Warn
                                            } else {
                                                PillTone::Neutral
                                            };
                                            status_pill(t, tag, tone)
                                        }))
                                        .when(tool.held, |el| {
                                            el.child(status_pill(
                                                t,
                                                t.tr("Held", "已暂缓"),
                                                PillTone::Warn,
                                            ))
                                        })
                                        .when(tool.off, |el| {
                                            el.child(status_pill(
                                                t,
                                                t.tr("Off", "已关闭"),
                                                PillTone::Neutral,
                                            ))
                                        })
                                        .when_some(tool.change, |el, ch| {
                                            el.child(status_pill(t, ch, PillTone::Info))
                                        })
                                        .child(
                                            div()
                                                .text_size(px(11.5))
                                                .text_color(t.c("shell-faint"))
                                                .child(format_bytes(tool.bytes)),
                                        ),
                                )
                        }),
                    ));
                }
            } else {
                main_col = main_col.child(
                    card_surface(t).p(px(14.)).child(
                        div()
                            .text_size(px(13.))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "This server has not reported its tool schema yet.",
                                "该服务器尚未上报工具列表。",
                            )),
                    ),
                );
            }
        }

        let side_col = col()
            .gap(px(12.))
            .child(
                col()
                    .gap(px(8.))
                    .child(section_title(
                        t.tr("Agent context cost", "智能体上下文开销"),
                        t,
                    ))
                    .child(if status.agents.is_empty() {
                        card_surface(t).p(px(14.)).child(
                            div()
                                .text_size(px(12.5))
                                .text_color(t.c("shell-muted"))
                                .child(t.tr("No active agent bindings.", "暂无智能体绑定。")),
                        )
                    } else {
                        card_surface(t).overflow_hidden().children(
                            status.agents.iter().enumerate().map(|(idx, ag)| {
                                row()
                                    .w_full()
                                    .px(px(12.))
                                    .py(px(9.))
                                    .justify_between()
                                    .gap(px(8.))
                                    .when(idx > 0, |el| {
                                        el.border_t_1().border_color(t.c("border-subtle"))
                                    })
                                    .child(
                                        row()
                                            .gap(px(8.))
                                            .child(icon(
                                                host_live::mark(&ag.agent_id),
                                                15.,
                                                t.c("shell-ink"),
                                            ))
                                            .child(
                                                div()
                                                    .text_size(px(13.))
                                                    .text_color(t.c("shell-ink"))
                                                    .child(ag.agent_id.clone()),
                                            ),
                                    )
                                    .child(
                                        row()
                                            .gap(px(6.))
                                            .child(status_pill(
                                                t,
                                                ag.carry.clone(),
                                                PillTone::Neutral,
                                            ))
                                            .child(
                                                div()
                                                    .text_size(px(12.))
                                                    .text_color(t.c("shell-muted"))
                                                    .child(format!("{} tok", ag.tokens)),
                                            ),
                                    )
                            }),
                        )
                    }),
            )
            .child(controlled_install_notice(t));

        col()
            .w_full()
            .gap(px(16.))
            .child(hero)
            .child(facts)
            .child(two_col_layout(two_cols, main_col, side_col))
    }

    fn render_live_market_catalog_mcp_body(&self, server_id: &str, two_cols: bool) -> Div {
        let t = self.theme;
        let server: Option<LiveCatalogServer> = self
            .live_market
            .overview
            .as_ref()
            .and_then(|ov| {
                ov.catalog
                    .sections
                    .iter()
                    .flat_map(|s| s.items.iter())
                    .find(|item| item.id == server_id)
            })
            .cloned()
            .or_else(|| {
                self.live_market
                    .search_result
                    .as_ref()
                    .and_then(|sr| sr.mcp.iter().find(|item| item.id == server_id))
                    .cloned()
            });

        let Some(server) = server else {
            return missing_detail_card(t);
        };

        let tile = tile_for_brand(server.brand.as_deref(), &server.id, "mcp");
        let hero = row()
            .items_start()
            .gap(px(16.))
            .child(item_tile(tile, true, t))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(4.))
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(22.))
                                    .font_weight(text_medium(&server.title))
                                    .text_color(t.c("shell-strong"))
                                    .child(server.title.clone()),
                            )
                            .when(server.official, |el| el.child(verified_badge(t))),
                    )
                    .child(
                        row()
                            .gap(px(6.))
                            .text_size(px(13.))
                            .text_color(t.c("shell-muted"))
                            .child(server.publisher.clone())
                            .child("·")
                            .child("MCP"),
                    )
                    .child(
                        div()
                            .mt(px(4.))
                            .text_size(px(13.5))
                            .line_height(px(21.))
                            .text_color(t.c("shell-text"))
                            .child(server.description.clone()),
                    ),
            );

        let facts = row()
            .w_full()
            .flex_wrap()
            .gap_y(px(10.))
            .py(px(12.))
            .border_t_1()
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(fact_cell(
                t.tr("Transport", "连接方式"),
                transport_label(&server.transport, t).to_owned(),
                true,
                t,
            ))
            .child(fact_cell(
                t.tr("Auth", "认证"),
                if server.requires_auth {
                    "OAuth".to_owned()
                } else if server.has_secret_inputs {
                    t.tr("API key / secret", "需要密钥").to_owned()
                } else {
                    t.tr("None required", "无需密钥").to_owned()
                },
                false,
                t,
            ))
            .child(fact_cell(
                t.tr("Version", "版本"),
                if server.version.is_empty() {
                    "—".to_owned()
                } else {
                    format!("v{}", server.version)
                },
                false,
                t,
            ))
            .child(fact_cell(
                t.tr("Updated", "更新于"),
                server
                    .updated
                    .as_deref()
                    .and_then(|s| s.get(..10))
                    .unwrap_or("—")
                    .to_owned(),
                false,
                t,
            ));

        let main_col = col()
            .gap(px(12.))
            .child(section_title(t.tr("Requirements", "配置要求"), t))
            .child(
                card_surface(t)
                    .p(px(14.))
                    .gap(px(6.))
                    .child(summary_kv(
                        t.tr("Registry ID", "目录 ID"),
                        server.id.clone(),
                        t,
                    ))
                    .child(summary_kv(
                        t.tr("Required inputs", "必填参数数"),
                        server.required_inputs_count.to_string(),
                        t,
                    ))
                    .child(summary_kv(
                        t.tr("Secret fields", "含敏感密钥"),
                        if server.has_secret_inputs {
                            t.tr("Yes", "是").to_owned()
                        } else {
                            t.tr("No", "否").to_owned()
                        },
                        t,
                    )),
            );

        col()
            .w_full()
            .gap(px(16.))
            .child(hero)
            .child(facts)
            .child(two_col_layout(
                two_cols,
                main_col,
                col().child(controlled_install_notice(t)),
            ))
    }

    fn render_live_market_builtin_skill_body(
        &self,
        name: &str,
        two_cols: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let target = LiveDetailTarget::BuiltinSkill(name.to_owned());

        let overview_skill = self
            .live_market
            .overview
            .as_ref()
            .and_then(|ov| ov.skills.builtin.iter().find(|s| s.name == name))
            .cloned();

        let detail_payload = self
            .live_market
            .detail_data
            .as_ref()
            .filter(|d| d.id == name)
            .and_then(|d| match &d.detail {
                Some(
                    LiveDetailPayload::BuiltinSkill {
                        title,
                        description,
                        markdown_preview,
                        files,
                        truncated,
                        ..
                    }
                    | LiveDetailPayload::Skill {
                        title,
                        description,
                        markdown_preview,
                        files,
                        truncated,
                        ..
                    },
                ) => Some((
                    title.clone(),
                    description.clone(),
                    markdown_preview.clone(),
                    files.clone(),
                    *truncated,
                )),
                _ => None,
            });

        let title = detail_payload
            .as_ref()
            .map(|(ti, ..)| ti.clone())
            .or_else(|| overview_skill.as_ref().map(|s| s.title.clone()))
            .unwrap_or_else(|| name.to_owned());
        let desc = detail_payload
            .as_ref()
            .map(|(_, d, ..)| d.clone())
            .or_else(|| overview_skill.as_ref().map(|s| s.description.clone()))
            .unwrap_or_default();

        let hero = row()
            .items_start()
            .gap(px(16.))
            .child(item_tile(TileBrand::ReviewViolet, true, t))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(4.))
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(22.))
                                    .font_weight(text_medium(&title))
                                    .text_color(t.c("shell-strong"))
                                    .child(title),
                            )
                            .child(status_pill(t, t.tr("Built-in", "内置"), PillTone::Ok))
                            .when_some(
                                overview_skill.as_ref().and_then(|s| s.group.as_ref()),
                                |el, g| el.child(status_pill(t, g.clone(), PillTone::Neutral)),
                            ),
                    )
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(12.))
                            .text_color(t.c("shell-muted"))
                            .child(name.to_owned()),
                    )
                    .when(!desc.is_empty(), |el| {
                        el.child(
                            div()
                                .mt(px(4.))
                                .text_size(px(13.5))
                                .line_height(px(21.))
                                .text_color(t.c("shell-text"))
                                .child(desc),
                        )
                    }),
            );

        let mut main_col = col().gap(px(12.));
        if let Some(banner) = self.render_live_market_detail_status(target, cx) {
            main_col = main_col.child(banner);
        }

        let mut side_col = col().gap(px(12.));
        if let Some((_, _, md, files, truncated)) = detail_payload {
            main_col = main_col.child(section_title("SKILL.md", t)).child(
                card_surface(t)
                    .p(px(14.))
                    .bg(t.c("bg-code-block"))
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(12.))
                            .line_height(px(18.5))
                            .text_color(t.c("shell-text"))
                            .child(md),
                    )
                    .when(truncated, |el| {
                        el.child(
                            div()
                                .mt(px(8.))
                                .text_size(px(11.5))
                                .text_color(t.c("shell-faint"))
                                .child(t.tr(
                                    "Preview truncated at safety limit.",
                                    "预览已在安全长度处截断。",
                                )),
                        )
                    }),
            );

            side_col = side_col.child(
                col()
                    .gap(px(8.))
                    .child(section_title(t.tr("Files", "包含文件"), t))
                    .child(card_surface(t).overflow_hidden().children(
                        files.into_iter().enumerate().map(|(idx, file)| {
                            row()
                                .w_full()
                                .px(px(12.))
                                .py(px(8.))
                                .justify_between()
                                .gap(px(8.))
                                .when(idx > 0, |el| {
                                    el.border_t_1().border_color(t.c("border-subtle"))
                                })
                                .child(
                                    div()
                                        .truncate()
                                        .font_family("JetBrains Mono")
                                        .text_size(px(12.))
                                        .text_color(t.c("shell-ink"))
                                        .child(file.name),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.c("shell-faint"))
                                        .child(format_bytes(file.size)),
                                )
                        }),
                    )),
            );
        }

        col()
            .w_full()
            .gap(px(16.))
            .child(hero)
            .child(two_col_layout(two_cols, main_col, side_col))
    }

    fn render_live_market_catalog_skill_body(&self, skill_id: &str, two_cols: bool) -> Div {
        let t = self.theme;
        let skill: Option<LiveCatalogSkill> = self
            .live_market
            .overview
            .as_ref()
            .and_then(|ov| ov.skills.catalog.iter().find(|s| s.id == skill_id))
            .cloned();

        let Some(skill) = skill else {
            return missing_detail_card(t);
        };

        let hero = row()
            .items_start()
            .gap(px(16.))
            .child(item_tile(TileBrand::ReviewViolet, true, t))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(4.))
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(22.))
                                    .font_weight(text_medium(&skill.title))
                                    .text_color(t.c("shell-strong"))
                                    .child(skill.title.clone()),
                            )
                            .when(skill.official || skill.trust == "verified", |el| {
                                el.child(verified_badge(t))
                            }),
                    )
                    .child(
                        row()
                            .gap(px(6.))
                            .text_size(px(13.))
                            .text_color(t.c("shell-muted"))
                            .child(skill.publisher.clone())
                            .child("·")
                            .child(t.tr("Skill", "技能")),
                    )
                    .child(
                        div()
                            .mt(px(4.))
                            .text_size(px(13.5))
                            .line_height(px(21.))
                            .text_color(t.c("shell-text"))
                            .child(skill.description.clone()),
                    ),
            );

        let facts = row()
            .w_full()
            .flex_wrap()
            .gap_y(px(10.))
            .py(px(12.))
            .border_t_1()
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(fact_cell(
                t.tr("Trust", "可信等级"),
                skill.trust.clone(),
                true,
                t,
            ))
            .child(fact_cell(
                t.tr("Category", "场景分类"),
                skill.category.clone().unwrap_or_else(|| "—".to_owned()),
                false,
                t,
            ))
            .child(fact_cell(
                t.tr("License", "许可证"),
                skill.license.clone().unwrap_or_else(|| "—".to_owned()),
                false,
                t,
            ))
            .child(fact_cell(
                t.tr("Allowed tools", "预授权工具数"),
                skill.allowed_tools_count.to_string(),
                false,
                t,
            ));

        let main_col = card_surface(t)
            .p(px(14.))
            .gap(px(6.))
            .child(summary_kv(t.tr("Skill ID", "技能 ID"), skill.id.clone(), t))
            .child(summary_kv(
                t.tr("Revision", "版本提交"),
                skill
                    .version
                    .as_deref()
                    .map(|v| v.chars().take(10).collect())
                    .unwrap_or_else(|| "—".to_owned()),
                t,
            ));

        col()
            .w_full()
            .gap(px(16.))
            .child(hero)
            .child(facts)
            .child(two_col_layout(
                two_cols,
                main_col,
                col().child(controlled_install_notice(t)),
            ))
    }

    fn render_live_market_community_body(
        &self,
        listing_id: &str,
        two_cols: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let target = LiveDetailTarget::Community(listing_id.to_owned());

        let detail_payload = self
            .live_market
            .detail_data
            .as_ref()
            .filter(|d| d.kind == "community" && d.id == listing_id)
            .and_then(|d| match &d.detail {
                Some(LiveDetailPayload::Community {
                    state,
                    item,
                    about,
                    adds,
                    has_server,
                    has_bundle,
                }) => Some((
                    state.clone(),
                    item.clone(),
                    about.clone(),
                    adds.clone(),
                    *has_server,
                    *has_bundle,
                )),
                _ => None,
            });

        if let Some((ref state, ..)) = detail_payload
            && (state == "taken-down" || state == "gone")
        {
            let title = if state == "taken-down" {
                t.tr("Listing taken down", "该条目已被下架")
            } else {
                t.tr("Listing not found", "该条目不存在")
            };
            return card_surface(t)
                .p(px(20.))
                .gap(px(6.))
                .child(section_title(title, t));
        }

        let overview_item: Option<LiveCommunityItem> = self
            .live_market
            .overview
            .as_ref()
            .and_then(|ov| {
                ov.community
                    .items
                    .iter()
                    .chain(ov.community.yours.iter())
                    .find(|c| c.id == listing_id)
            })
            .cloned()
            .or_else(|| {
                self.live_market
                    .search_result
                    .as_ref()
                    .and_then(|sr| sr.community.iter().find(|c| c.id == listing_id))
                    .cloned()
            });

        let Some(item) = detail_payload
            .as_ref()
            .and_then(|(_, item, ..)| item.clone())
            .or(overview_item)
        else {
            return self
                .render_live_market_detail_status(target, cx)
                .unwrap_or_else(|| missing_detail_card(t));
        };

        let hero = row()
            .items_start()
            .gap(px(16.))
            .child(item_tile(
                tile_for_brand(None, &item.slug, &item.kind),
                true,
                t,
            ))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(4.))
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(22.))
                                    .font_weight(text_medium(&item.name))
                                    .text_color(t.c("shell-strong"))
                                    .child(item.name.clone()),
                            )
                            .when(item.official, |el| el.child(verified_badge(t))),
                    )
                    .child(
                        row()
                            .gap(px(6.))
                            .text_size(px(13.))
                            .text_color(t.c("shell-muted"))
                            .child(format!("@{}", item.handle))
                            .child("·")
                            .child(community_kind_label(&item.kind, t)),
                    )
                    .child(
                        div()
                            .mt(px(4.))
                            .text_size(px(13.5))
                            .line_height(px(21.))
                            .text_color(t.c("shell-text"))
                            .child(item.description.clone()),
                    ),
            );

        let facts = row()
            .w_full()
            .flex_wrap()
            .gap_y(px(10.))
            .py(px(12.))
            .border_t_1()
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(fact_cell(
                t.tr("Version", "版本"),
                item.version
                    .as_ref()
                    .map_or_else(|| "—".to_owned(), |v| format!("v{v}")),
                true,
                t,
            ))
            .child(fact_cell(
                t.tr("Installs", "安装量"),
                item.installs
                    .map_or_else(|| "—".to_owned(), |n| n.to_string()),
                false,
                t,
            ))
            .child(fact_cell(
                t.tr("Runtime", "隔离层"),
                item.runtime_tier.clone().unwrap_or_else(|| "—".to_owned()),
                false,
                t,
            ))
            .child(fact_cell(
                t.tr("Updated", "更新于"),
                item.updated_at.get(..10).unwrap_or("—").to_owned(),
                false,
                t,
            ));

        let mut main_col = col().gap(px(14.));
        if let Some(banner) = self.render_live_market_detail_status(target, cx) {
            main_col = main_col.child(banner);
        }
        if let Some((_, _, about, adds, has_server, has_bundle)) = detail_payload {
            if let Some(about_text) = about {
                main_col = main_col
                    .child(section_title(t.tr("About", "详细介绍"), t))
                    .child(
                        card_surface(t).p(px(14.)).child(
                            div()
                                .text_size(px(13.))
                                .line_height(px(20.))
                                .text_color(t.c("shell-text"))
                                .child(about_text),
                        ),
                    );
            }
            if !adds.is_empty() {
                main_col = main_col
                    .child(section_title(t.tr("Package contents", "包内组件"), t))
                    .child(card_surface(t).overflow_hidden().children(
                        adds.into_iter().enumerate().map(|(idx, g)| {
                            col()
                                .w_full()
                                .px(px(14.))
                                .py(px(10.))
                                .gap(px(6.))
                                .when(idx > 0, |el| {
                                    el.border_t_1().border_color(t.c("border-subtle"))
                                })
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(text_medium(&g.label))
                                        .text_color(t.c("shell-muted"))
                                        .child(g.label),
                                )
                                .child(
                                    row().flex_wrap().gap(px(6.)).children(
                                        g.items
                                            .into_iter()
                                            .map(|entry| status_pill(t, entry, PillTone::Neutral)),
                                    ),
                                )
                        }),
                    ));
            }
            if has_server || has_bundle {
                main_col = main_col.child(
                    row()
                        .gap(px(6.))
                        .when(has_server, |el| {
                            el.child(status_pill(
                                t,
                                t.tr("Includes MCP server", "含 MCP 服务器"),
                                PillTone::Info,
                            ))
                        })
                        .when(has_bundle, |el| {
                            el.child(status_pill(
                                t,
                                t.tr("Includes MCP bundle", "含 MCP 安装包"),
                                PillTone::Warn,
                            ))
                        }),
                );
            }
        }

        let mut side_col = col().gap(px(12.));
        if !item.tags.is_empty() {
            side_col = side_col.child(
                card_surface(t)
                    .p(px(14.))
                    .gap(px(8.))
                    .child(section_title(t.tr("Tags", "标签"), t))
                    .child(
                        row().flex_wrap().gap(px(6.)).children(
                            item.tags
                                .iter()
                                .map(|tag| status_pill(t, tag.clone(), PillTone::Neutral)),
                        ),
                    ),
            );
        }
        side_col = side_col.child(controlled_install_notice(t));

        col()
            .w_full()
            .gap(px(16.))
            .child(hero)
            .child(facts)
            .child(two_col_layout(two_cols, main_col, side_col))
    }
}

fn two_col_layout(two_cols: bool, main_col: Div, side_col: Div) -> Div {
    if two_cols {
        row()
            .w_full()
            .items_start()
            .gap(px(32.))
            .mt(px(4.))
            .child(main_col.flex_1().min_w_0())
            .child(side_col.w(px(276.)).flex_none())
    } else {
        col()
            .w_full()
            .gap(px(20.))
            .mt(px(4.))
            .child(main_col)
            .child(side_col)
    }
}

fn summary_kv(label: &'static str, value: String, t: Theme) -> Div {
    row()
        .w_full()
        .justify_between()
        .gap(px(8.))
        .child(
            div()
                .text_size(px(12.5))
                .text_color(t.c("shell-muted"))
                .child(label),
        )
        .child(
            div()
                .truncate()
                .text_size(px(12.5))
                .font_weight(text_medium(&value))
                .text_color(t.c("shell-ink"))
                .child(value),
        )
}

fn missing_detail_card(t: Theme) -> Div {
    card_surface(t)
        .p(px(24.))
        .items_center()
        .gap(px(6.))
        .child(section_title(t.tr("Item unavailable", "条目不可用"), t))
        .child(
            div()
                .text_size(px(13.))
                .text_color(t.c("shell-muted"))
                .child(t.tr(
                    "This Marketplace item could not be found on the host.",
                    "宿主机上未找到该市场条目。",
                )),
        )
}
