//! Live Marketplace detail views for GPUI `--live` mode.
//! Renders real host details for Built-in Kettu MCP, installed plugins (with live
//! enable/disable toggle), installed MCP servers, built-in skills, catalog items
//! and community listings without exposing secrets, env vars, local paths or raw URLs.
mod related;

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
    LiveDetailTarget, LiveInstalledPlugin, LiveMcpDetail, LiveMcpInstance, LiveMcpOAuthState,
    LiveMcpServerStatus, LiveMcpSessionState, LiveMcpToolDiff, LivePluginInstallPreview,
    LiveToolAgents, RemoteSourceState, market_error_label, mcp_oauth_error_label, now_unix_ms,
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

fn format_utc_hm(ms: u64) -> String {
    let secs = (ms / 1000) % 86_400;
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    format!("{h:02}:{m:02} UTC")
}

fn format_remaining_expiry(expires_at: u64, now_ms: u64, t: Theme) -> String {
    let rem_secs = expires_at.saturating_sub(now_ms) / 1000;
    if rem_secs < 60 {
        return t.tr("Expires in <1m", "不足 1 分钟后过期").to_owned();
    }
    let mins = rem_secs.div_ceil(60);
    if t.zh {
        format!("约 {mins} 分钟后过期")
    } else {
        format!("Expires in ~{mins}m")
    }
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
        let is_remote_desktop = matches!(target, LiveDetailTarget::RemoteDesktop);
        let can_refresh = target.rpc_args().is_some() || is_remote_desktop;
        let target_refresh = target.clone();
        let loading = self.live_market.is_detail_loading();
        let rd_initialized = window.use_keyed_state("live-mkt-remote-desktop-init", cx, |_, _| {
            std::cell::Cell::new(false)
        });
        if is_remote_desktop {
            if !rd_initialized.read(cx).get() {
                rd_initialized.read(cx).set(true);
                self.open_market_nativeext_plugin("sh.kettu.remote-desktop", window, cx);
            }
        } else if rd_initialized.read(cx).get() {
            rd_initialized.read(cx).set(false);
        }
        let rd_init_back = rd_initialized.clone();

        if let LiveDetailTarget::Community(listing_id) = &target {
            if !self.is_remote_workspace() {
                let theme_kind = self
                    .live_market
                    .detail_data
                    .as_ref()
                    .filter(|d| d.kind == "community" && d.id == *listing_id)
                    .and_then(|d| match &d.detail {
                        Some(LiveDetailPayload::Community { state, item, .. }) => Some(
                            state != "taken-down"
                                && state != "gone"
                                && item.as_ref().is_some_and(|it| it.kind == "theme"),
                        ),
                        _ => None,
                    })
                    .or_else(|| {
                        self.live_market
                            .overview
                            .as_ref()
                            .and_then(|ov| {
                                ov.community
                                    .items
                                    .iter()
                                    .chain(ov.community.featured.iter())
                                    .chain(ov.community.yours.iter())
                                    .find(|c| c.id == *listing_id)
                            })
                            .or_else(|| {
                                self.live_market.search_result.as_ref().and_then(|sr| {
                                    sr.community.iter().find(|c| c.id == *listing_id)
                                })
                            })
                            .map(|c| c.kind == "theme")
                    });
                match theme_kind {
                    Some(true) => self.ensure_theme_listing_preview(listing_id, cx),
                    Some(false) if self.has_theme_listing_preview() => {
                        self.clear_theme_listing_preview();
                    }
                    _ => {}
                }
            } else if self.has_theme_listing_preview() {
                self.clear_theme_listing_preview();
            }
        } else if self.has_theme_listing_preview() {
            self.clear_theme_listing_preview();
        }

        let computer_item = match &target {
            LiveDetailTarget::InstalledPlugin(id) => Some(("plugin", id.clone(), None)),
            LiveDetailTarget::CatalogMcp(id) | LiveDetailTarget::InstalledMcp(id) => {
                Some(("mcp", id.clone(), None))
            }
            LiveDetailTarget::CatalogSkill(id) => Some(("skill", id.clone(), None)),
            LiveDetailTarget::RemoteDesktop => {
                Some(("native", "sh.kettu.remote-desktop".to_string(), None))
            }
            LiveDetailTarget::Community(id) => self
                .live_market
                .detail_data
                .as_ref()
                .filter(|d| d.id == *id)
                .and_then(|data| {
                    let Some(LiveDetailPayload::Community {
                        item: Some(item), ..
                    }) = &data.detail
                    else {
                        return None;
                    };
                    let kind = match item.kind.as_str() {
                        "agent-plugin" | "plugin" => "plugin",
                        "skill" => "skill",
                        "mcp-server" => "mcp",
                        "workflow" => "workflow",
                        _ => return None,
                    };
                    Some((kind, id.clone(), Some(item.name.clone())))
                }),
            LiveDetailTarget::BuiltinKettu | LiveDetailTarget::BuiltinSkill(_) => None,
        };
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
                    .on_click(cx.listener(move |this, _, window, cx| {
                        rd_init_back.read(cx).set(false);
                        this.close_market_controls(window, cx);
                        this.clear_theme_listing_preview();
                        this.close_live_market_detail(cx);
                    }))
                    .child(icon("ArrowLeft01Icon", 15., t.c("shell-muted")))
                    .child(back_lbl),
            )
            .when_some(
                computer_item.filter(|_| !self.is_remote_workspace()),
                |bar, (kind, id, title)| {
                    bar.child(
                        button_base(
                            "install-on-computers",
                            t.tr("On your computers", "在其他电脑上安装"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.live_market.extension_panel =
                                    Some(crate::market_live::ExtensionPanel::Computers);
                                this.open_market_computers_install_item(
                                    kind,
                                    id.clone(),
                                    title.clone(),
                                    window,
                                    cx,
                                );
                            },
                        )),
                    )
                },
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
                        if matches!(target_refresh, LiveDetailTarget::RemoteDesktop) {
                            this.refresh_market_nativeext(false, cx);
                        } else {
                            this.request_live_market_detail(target_refresh.clone(), cx);
                        }
                        cx.notify();
                    })),
                )
            });

        if is_remote_desktop {
            // Unify Remote Desktop detail with Tier 3 Native Plugin Home (`nativeext`) so
            // update checks, deferred updates, rollback, recall confirmation, and uninstall
            // match the Installed -> Native extensions flow.
            let nativeext_view = self.render_market_nativeext(window, cx);
            return col()
                .relative()
                .w(px(width))
                .h(px(height))
                .bg(t.c("bg-app"))
                .child(
                    div()
                        .relative()
                        .w_full()
                        .pt(px(36.))
                        .pb(px(8.))
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .h(px(40.))
                                .window_control_area(WindowControlArea::Drag),
                        )
                        .child(div().w(px(col_w)).mx_auto().child(back_bar)),
                )
                .child(div().flex_1().min_h_0().w_full().child(nativeext_view))
                .into_any_element();
        }

        if matches!(target, LiveDetailTarget::InstalledPlugin(_)) {
            self.set_market_controls_scroll(scroll.clone());
        }

        let content = match &target {
            LiveDetailTarget::RemoteDesktop => col(),
            LiveDetailTarget::BuiltinKettu => self
                .render_live_market_builtin_kettu_body(two_cols, cx)
                .child(self.render_external_mcp_section(window, cx))
                .children(self.render_command_line_section(window, cx)),
            LiveDetailTarget::InstalledPlugin(plugin_id) => {
                self.render_live_market_plugin_detail_body(plugin_id, two_cols, window, cx)
            }
            LiveDetailTarget::InstalledMcp(server_id) => {
                self.render_live_market_installed_mcp_body(server_id, two_cols, cx)
            }
            LiveDetailTarget::CatalogMcp(server_id) => {
                self.render_live_market_catalog_mcp_body(server_id, two_cols, cx)
            }
            LiveDetailTarget::BuiltinSkill(name) => {
                self.render_live_market_builtin_skill_body(name, two_cols, cx)
            }
            LiveDetailTarget::CatalogSkill(skill_id) => {
                self.render_live_market_catalog_skill_body(skill_id, two_cols, cx)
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

    pub(crate) fn render_live_market_builtin_kettu_body(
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

        let retrying_builtin = self.live_market.is_builtin_retrying();
        let show_builtin_retry = !builtin.running || builtin.has_error;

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
                    ),
            )
            .when(show_builtin_retry, |el| {
                el.child(
                    button_base(
                        "live-mkt-builtin-retry",
                        if retrying_builtin {
                            t.tr("Retrying…", "重试中…")
                        } else {
                            t.tr("Retry server", "重试服务")
                        },
                        Some("RefreshIcon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .when(retrying_builtin, |b| b.opacity(0.5))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.request_live_builtin_mcp_retry(cx);
                    })),
                )
            });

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
            if builtin
                .tools
                .iter()
                .any(|tool| !tool.locked && tool.group != "plugins")
            {
                main_col = main_col.child(self.builtin_presets(cx));
            }
            let focus = self.live_settings.system.installed.group.as_deref();
            let mut groups = grouped.into_iter().collect::<Vec<_>>();
            groups.sort_by_key(|(group, _)| focus != Some(group.as_str()));
            for (group, tools) in groups {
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
                                        .child(group.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(t.c("shell-faint"))
                                        .child(tools.len().to_string()),
                                )
                                .children(self.builtin_group_switch(&group, &tools, cx)),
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
                                            })
                                            .children(self.builtin_tool_switch(tool, cx)),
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
        &mut self,
        plugin_id: &str,
        two_cols: bool,
        window: &mut gpui::Window,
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
        let controls_mutating = self.live_market.controls.is_mutating();
        let uninstalling = self.live_market.is_uninstall_pending(&plugin.id);
        let reviewing = self.live_settings.system.plugin_updates.blocks(&plugin.id);
        let uninstall_open = self
            .live_market
            .uninstall_confirm
            .as_ref()
            .is_some_and(|(id, ver)| id == &plugin.id && ver == &plugin.version);
        let pid_toggle = plugin.id.clone();
        let pid_uninstall = plugin.id.clone();
        let pver_uninstall = plugin.version.clone();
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
                    .child(self.market_tile(
                        Some(&plugin.id),
                        "plugin",
                        tile_for_brand(None, &plugin.name, "plugin"),
                        true,
                        cx,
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
                    .flex_wrap()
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
                            .when(
                                toggling || uninstalling || reviewing || controls_mutating,
                                |el| el.opacity(0.5),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if !reviewing
                                    && !this.live_market.is_uninstall_pending(&pid_toggle)
                                    && !this.live_market.controls.is_mutating()
                                {
                                    this.request_controls_toggle_plugin_enabled(
                                        pid_toggle.clone(),
                                        !enabled,
                                        window,
                                        cx,
                                    );
                                }
                            })),
                    )
                    .child(
                        button_base(
                            "live-detail-plugin-uninstall-open",
                            if uninstalling {
                                t.tr("Uninstalling…", "卸载中…")
                            } else {
                                t.tr("Uninstall…", "卸载…")
                            },
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .when(toggling || uninstalling || reviewing, |el| el.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !reviewing && !this.live_market.is_plugin_toggling(&pid_uninstall) {
                                this.open_live_plugin_uninstall_confirm(
                                    pid_uninstall.clone(),
                                    pver_uninstall.clone(),
                                    cx,
                                );
                            }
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
        if uninstall_open {
            main_col = main_col.child(self.render_live_market_plugin_uninstall_card(
                &plugin,
                uninstalling,
                cx,
            ));
        }
        if !uninstall_open && !uninstalling {
            let page_owner = plugin.id.clone();
            let report_id = plugin.id.clone();
            let report_name = plugin.title.clone();
            main_col = main_col
                .child(
                    row()
                        .w_full()
                        .flex_wrap()
                        .gap(px(8.))
                        .when(plugin.has_script, |el| {
                            el.child(
                                button_base(
                                    "market-plugin-views",
                                    t.tr("Open plugin", "打开插件"),
                                    Some("ArrowRight01Icon"),
                                    BtnVariant::Primary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.open_market_views(page_owner.clone(), window, cx)
                                    },
                                )),
                            )
                        })
                        .child(
                            button_base(
                                "market-plugin-report",
                                t.tr("Report", "举报"),
                                None,
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.open_market_report_plugin_dialog(
                                        report_id.clone(),
                                        report_name.clone(),
                                        window,
                                        cx,
                                    )
                                },
                            )),
                        ),
                )
                .child(self.render_market_controls(window, cx));
        }
        if !plugin.channels.is_empty() {
            main_col = main_col.child(self.plugin_channel_controls(
                &plugin,
                toggling || uninstalling || uninstall_open || reviewing,
                cx,
            ));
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
            let missing = settings
                .iter()
                .filter(|setting| setting.required && !setting.is_set)
                .collect::<Vec<_>>();
            if !missing.is_empty() && !uninstall_open && !uninstalling {
                main_col = main_col.child(
                    col()
                        .gap(px(6.))
                        .child(section_title(
                            t.tr("Required settings", "待配置的必填项"),
                            t,
                        ))
                        .children(missing.into_iter().map(|setting| {
                            col()
                                .gap(px(3.))
                                .child(
                                    row()
                                        .flex_wrap()
                                        .gap(px(6.))
                                        .child(
                                            div()
                                                .text_size(px(13.))
                                                .text_color(t.c("shell-text"))
                                                .child(setting.title.clone()),
                                        )
                                        .child(status_pill(
                                            t,
                                            setting.setting_type.clone(),
                                            PillTone::Neutral,
                                        )),
                                )
                                .when(!setting.description.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(t.c("shell-muted"))
                                            .child(setting.description.clone()),
                                    )
                                })
                        })),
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
                .when(!plugin.active_memory_layers.is_empty(), |el| {
                    el.child(summary_kv(
                        t.tr("Memory layers", "记忆层"),
                        plugin.active_memory_layers.join(", "),
                        t,
                    ))
                })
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

        let top_recall_confirm = self.render_controls_top_recall_confirm(&plugin.id, cx);

        col()
            .w_full()
            .gap(px(16.))
            .child(hero)
            .when_some(top_recall_confirm, |el, card| el.child(card))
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

        let detail_mcp: Option<&LiveMcpDetail> = self
            .live_market
            .detail_data
            .as_ref()
            .filter(|d| d.kind == "mcp" && d.id == server_id)
            .and_then(|d| match &d.detail {
                Some(LiveDetailPayload::Mcp(mcp)) => Some(mcp.as_ref()),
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

        let Some(status) = detail_mcp.map(|m| m.status.clone()).or(overview_status) else {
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
        let checking = self.live_market.is_mcp_checking(server_id)
            || status.check_state.as_deref() == Some("checking");
        let reconnecting = self.live_market.is_mcp_reconnecting(server_id);
        let can_reconnect_session = detail_mcp
            .and_then(|m| m.session_state.as_ref())
            .is_some_and(|s| s.routed);
        let now_ms = now_unix_ms();
        let oauth_flow = self
            .live_market
            .mcp_oauth_for(server_id)
            .or_else(|| detail_mcp.and_then(|m| m.oauth.as_ref()));
        let can_manage_oauth =
            self.live.is_some() && self.services_ready() && status.connection_state.is_some();
        let oauth_connected = status.connection_state.as_deref() == Some("connected");
        let oauth_connecting = self.live_market.is_mcp_oauth_connecting(server_id);
        let oauth_busy = self.live_market.is_mcp_oauth_busy(server_id);
        let oauth_waiting = oauth_flow.is_some_and(|f| f.is_active_waiting(now_ms));
        let sid_check = server_id.to_owned();
        let sid_reconnect = server_id.to_owned();
        let sid_oauth_connect = server_id.to_owned();
        let sid_oauth_reconnect = server_id.to_owned();
        let sid_oauth_disconnect = server_id.to_owned();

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
                                            "connected" => {
                                                (t.tr("Connected", "已连接"), PillTone::Ok)
                                            }
                                            "needs-reconnect" => {
                                                (t.tr("Reconnect", "需重新连接"), PillTone::Warn)
                                            }
                                            "error" => {
                                                (t.tr("Auth error", "认证异常"), PillTone::Bad)
                                            }
                                            _ => {
                                                (t.tr("Disconnected", "未连接"), PillTone::Neutral)
                                            }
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
                    ),
            )
            .child(
                row()
                    .flex_none()
                    .flex_wrap()
                    .gap(px(8.))
                    .when(
                        can_manage_oauth && !oauth_connected && !oauth_waiting,
                        |el| {
                            let connect_lbl = if oauth_connecting {
                                t.tr("Connecting…", "授权中…")
                            } else if status.connection_state.as_deref() == Some("disconnected") {
                                t.tr("Connect", "授权连接")
                            } else {
                                t.tr("Reconnect", "重新授权")
                            };
                            el.child(
                                button_base(
                                    "live-mkt-mcp-oauth-connect",
                                    connect_lbl,
                                    Some("Shield01Icon"),
                                    BtnVariant::Primary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(oauth_busy, |b| b.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.request_live_mcp_oauth_connect(
                                            sid_oauth_connect.clone(),
                                            cx,
                                        );
                                    },
                                )),
                            )
                        },
                    )
                    .when(
                        can_manage_oauth && oauth_connected && !oauth_waiting,
                        |el| {
                            el.child(
                                button_base(
                                    "live-mkt-mcp-oauth-reconnect",
                                    if oauth_connecting {
                                        t.tr("Connecting…", "授权中…")
                                    } else {
                                        t.tr("Reconnect OAuth", "重新授权")
                                    },
                                    Some("RefreshIcon"),
                                    BtnVariant::Secondary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(oauth_busy, |b| b.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.request_live_mcp_oauth_connect(
                                            sid_oauth_reconnect.clone(),
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .child(
                                button_base(
                                    "live-mkt-mcp-oauth-disconnect",
                                    t.tr("Disconnect", "解除连接"),
                                    None,
                                    BtnVariant::Ghost,
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(oauth_busy, |b| b.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.open_live_mcp_oauth_disconnect_confirm(
                                            sid_oauth_disconnect.clone(),
                                            cx,
                                        );
                                    },
                                )),
                            )
                        },
                    )
                    .child(
                        button_base(
                            "live-mkt-mcp-check",
                            if checking {
                                t.tr("Checking…", "探测中…")
                            } else {
                                t.tr("Check connection", "探测连接")
                            },
                            Some("RefreshIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .when(checking, |el| el.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request_live_mcp_check(sid_check.clone(), cx);
                        })),
                    )
                    .when(can_reconnect_session, |el| {
                        el.child(
                            button_base(
                                "live-mkt-mcp-reconnect",
                                if reconnecting {
                                    t.tr("Reconnecting…", "重连中…")
                                } else {
                                    t.tr("Reconnect session", "重连当前会话")
                                },
                                None,
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .when(reconnecting, |b| b.opacity(0.5))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.request_live_mcp_session_reconnect(
                                        sid_reconnect.clone(),
                                        cx,
                                    );
                                },
                            )),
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
        if let Some(code) = &self.live_market.mcp_action_error
            && !self.live_market.mcp_diff_review_open
        {
            main_col = main_col.child(
                div()
                    .w_full()
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(9.))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .text_size(px(12.5))
                    .text_color(t.c("tone-red"))
                    .child(market_error_label(code, t)),
            );
        }
        if can_manage_oauth
            && let Some(oauth_card) =
                self.render_live_market_mcp_oauth_card(server_id, oauth_flow, now_ms, cx)
        {
            main_col = main_col.child(oauth_card);
        }

        if let Some(mcp) = detail_mcp {
            let has_changes = !mcp.added_tools.is_empty()
                || !mcp.changed_tools.is_empty()
                || !mcp.removed_tools.is_empty()
                || !mcp.tool_diffs.is_empty();
            if has_changes {
                main_col =
                    main_col.child(self.render_live_market_mcp_diff_card(server_id, mcp, cx));
            }

            main_col = main_col.child(section_title(t.tr("Exposed tools", "提供的工具"), t));
            if let Some(list) = &mcp.tools {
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
                        list.iter().enumerate().map(|(idx, tool)| {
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
                                        .when(!tool.summary.is_empty(), |el| {
                                            el.child(
                                                div()
                                                    .text_size(px(12.))
                                                    .text_color(t.c("shell-muted"))
                                                    .child(tool.summary.clone()),
                                            )
                                        }),
                                )
                                .child(
                                    row()
                                        .flex_none()
                                        .flex_wrap()
                                        .gap(px(4.))
                                        .children(tool.tags.iter().map(|tag| {
                                            let tone = if tag == "deletes" {
                                                PillTone::Bad
                                            } else if tag == "changes" {
                                                PillTone::Warn
                                            } else {
                                                PillTone::Neutral
                                            };
                                            status_pill(t, tag.clone(), tone)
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
                                        .when_some(tool.change.as_ref(), |el, ch| {
                                            el.child(status_pill(t, ch.clone(), PillTone::Info))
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
                let sid_probe = server_id.to_owned();
                main_col = main_col.child(
                    card_surface(t).p(px(14.)).child(
                        row()
                            .w_full()
                            .justify_between()
                            .flex_wrap()
                            .gap(px(10.))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(13.))
                                    .text_color(t.c("shell-muted"))
                                    .child(t.tr(
                                        "This server has not reported its tool schema yet.",
                                        "该服务器尚未上报工具列表。",
                                    )),
                            )
                            .child(
                                button_base(
                                    "live-mkt-mcp-tools-probe",
                                    if checking {
                                        t.tr("Checking…", "探测中…")
                                    } else {
                                        t.tr("Check now", "立即探测")
                                    },
                                    Some("RefreshIcon"),
                                    BtnVariant::Secondary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(checking, |el| el.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.request_live_mcp_check(sid_probe.clone(), cx);
                                    },
                                )),
                            ),
                    ),
                );
            }
        }

        let mut side_col = col().gap(px(12.));
        if let Some(mcp) = detail_mcp {
            side_col = side_col
                .child(render_live_mcp_session_card(mcp.session_state.as_ref(), t))
                .child(render_live_mcp_instances_card(
                    &mcp.instances,
                    mcp.instances_error,
                    t,
                ));
        }

        side_col = side_col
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
            .child({
                let id = server_id.to_owned();
                button_base(
                    "market-mcp-manage",
                    t.tr("Manage server", "管理服务器"),
                    Some("Settings01Icon"),
                    BtnVariant::Secondary,
                    BtnSize::Sm,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_market_servers(id.clone(), window, cx)
                }))
            });

        let related_servers = self.render_related_mcp_servers_section(server_id, two_cols, cx);

        col()
            .w_full()
            .gap(px(16.))
            .child(hero)
            .child(facts)
            .child(two_col_layout(two_cols, main_col, side_col))
            .when_some(related_servers, |el, section| el.child(section))
    }

    fn render_live_market_mcp_oauth_card(
        &self,
        server_id: &str,
        oauth: Option<&LiveMcpOAuthState>,
        now_ms: u64,
        cx: &mut gpui::Context<Self>,
    ) -> Option<Div> {
        let t = self.theme;
        let disconnecting = self.live_market.is_mcp_oauth_disconnecting(server_id);
        let connecting = self.live_market.is_mcp_oauth_connecting(server_id);
        let reopening = self.live_market.is_mcp_oauth_reopening(server_id);
        let cancelling = self.live_market.is_mcp_oauth_cancelling(server_id);
        let busy = connecting || reopening || cancelling || disconnecting;

        if self.live_market.mcp_oauth_disconnect_confirm.as_deref() == Some(server_id) {
            let sid_confirm = server_id.to_owned();
            return Some(
                card_surface(t)
                    .p(px(14.))
                    .gap(px(10.))
                    .border_color(t.c("tone-red-edge"))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(icon("Shield01Icon", 15., t.c("tone-red")))
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(text_medium(
                                        t.tr("Confirm disconnect", "确认解除 OAuth 连接"),
                                    ))
                                    .text_color(t.c("shell-ink"))
                                    .child(t.tr("Confirm disconnect", "确认解除 OAuth 连接")),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .line_height(px(18.5))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Disconnecting removes this server's stored OAuth sign-in. Local agents will lose access until you authorize it again.",
                                "解除连接会清除该服务器保存的 OAuth 授权凭据，本机智能体将无法访问它，直到你重新授权。",
                            )),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(
                                button_base(
                                    "live-mkt-mcp-oauth-disconnect-confirm",
                                    if disconnecting {
                                        t.tr("Disconnecting…", "解除中…")
                                    } else {
                                        t.tr("Confirm disconnect", "确认解除")
                                    },
                                    None,
                                    BtnVariant::Danger,
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(busy, |b| b.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.confirm_live_mcp_oauth_disconnect(
                                            sid_confirm.clone(),
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .child(
                                button_base(
                                    "live-mkt-mcp-oauth-disconnect-cancel",
                                    t.tr("Cancel", "取消"),
                                    None,
                                    BtnVariant::Ghost,
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(disconnecting, |b| b.opacity(0.5))
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.cancel_live_mcp_oauth_disconnect(cx);
                                    },
                                )),
                            ),
                    ),
            );
        }

        if connecting && oauth.is_none() {
            return Some(
                card_surface(t).p(px(14.)).gap(px(8.)).child(
                    row()
                        .gap(px(8.))
                        .child(icon("RefreshIcon", 14., t.c("shell-muted")))
                        .child(div().text_size(px(13.)).text_color(t.c("shell-ink")).child(
                            t.tr("Starting local OAuth sign-in…", "正在发起本机 OAuth 授权…"),
                        )),
                ),
            );
        }

        let flow = oauth?;
        let sid_retry = server_id.to_owned();
        let sid_cancel = server_id.to_owned();

        if flow.is_expired_at(now_ms) {
            return Some(
                card_surface(t)
                    .p(px(14.))
                    .gap(px(10.))
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(status_pill(
                                t,
                                t.tr("Authorization expired", "授权已过期"),
                                PillTone::Warn,
                            ))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(text_medium(
                                        t.tr("Sign-in timed out", "授权会话已失效"),
                                    ))
                                    .text_color(t.c("shell-ink"))
                                    .child(t.tr("Sign-in timed out", "授权会话已失效")),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .line_height(px(18.5))
                            .text_color(t.c("shell-muted"))
                            .child(mcp_oauth_error_label("oauth_expired", t)),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(
                                button_base(
                                    "live-mkt-mcp-oauth-retry",
                                    t.tr("Try again", "重新授权"),
                                    Some("RefreshIcon"),
                                    BtnVariant::Primary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(busy, |b| b.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.request_live_mcp_oauth_connect(sid_retry.clone(), cx);
                                    },
                                )),
                            )
                            .child(
                                button_base(
                                    "live-mkt-mcp-oauth-dismiss",
                                    t.tr("Dismiss", "关闭"),
                                    None,
                                    BtnVariant::Ghost,
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(busy, |b| b.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.request_live_mcp_oauth_cancel(sid_cancel.clone(), cx);
                                    },
                                )),
                            ),
                    ),
            );
        }

        if flow.phase == "failed" {
            let reason =
                mcp_oauth_error_label(flow.error_code.as_deref().unwrap_or("oauth_failed"), t);
            return Some(
                card_surface(t)
                    .p(px(14.))
                    .gap(px(10.))
                    .border_color(t.c("tone-red-edge"))
                    .child(row().flex_wrap().gap(px(8.)).child(status_pill(
                        t,
                        t.tr("Authorization failed", "授权失败"),
                        PillTone::Bad,
                    )))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .line_height(px(18.5))
                            .text_color(t.c("tone-red"))
                            .child(reason),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(
                                button_base(
                                    "live-mkt-mcp-oauth-retry",
                                    t.tr("Retry", "重试"),
                                    Some("RefreshIcon"),
                                    BtnVariant::Primary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(busy, |b| b.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.request_live_mcp_oauth_connect(sid_retry.clone(), cx);
                                    },
                                )),
                            )
                            .child(
                                button_base(
                                    "live-mkt-mcp-oauth-dismiss",
                                    t.tr("Dismiss", "关闭"),
                                    None,
                                    BtnVariant::Ghost,
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(busy, |b| b.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.request_live_mcp_oauth_cancel(sid_cancel.clone(), cx);
                                    },
                                )),
                            ),
                    ),
            );
        }

        if flow.phase == "waiting" && flow.kind.as_deref() == Some("browser") {
            let sid_reopen = server_id.to_owned();
            let hint = if flow.opened_on_host {
                t.tr(
                    "Finish sign-in in your system browser. This page updates automatically once connected.",
                    "请在系统默认浏览器中完成登录授权，完成后本页将自动更新连接状态。",
                )
            } else {
                mcp_oauth_error_label("browser_unavailable", t)
            };
            return Some(
                card_surface(t)
                    .p(px(14.))
                    .gap(px(10.))
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(status_pill(
                                t,
                                if flow.opened_on_host {
                                    t.tr("Waiting for browser", "等待浏览器授权")
                                } else {
                                    t.tr("Browser not opened", "浏览器未打开")
                                },
                                if flow.opened_on_host {
                                    PillTone::Info
                                } else {
                                    PillTone::Warn
                                },
                            ))
                            .when_some(flow.expires_at, |el, exp| {
                                el.child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(t.c("shell-faint"))
                                        .child(format_remaining_expiry(exp, now_ms, t)),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .line_height(px(18.5))
                            .text_color(if flow.opened_on_host {
                                t.c("shell-muted")
                            } else {
                                t.c("settings-warn-ink")
                            })
                            .child(hint),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(
                                button_base(
                                    "live-mkt-mcp-oauth-reopen",
                                    if reopening {
                                        t.tr("Opening…", "打开中…")
                                    } else if flow.opened_on_host {
                                        t.tr("Open browser again", "重新打开浏览器")
                                    } else {
                                        t.tr("Try opening browser", "重试打开浏览器")
                                    },
                                    Some("RefreshIcon"),
                                    BtnVariant::Secondary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(busy, |b| b.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.request_live_mcp_oauth_reopen(sid_reopen.clone(), cx);
                                    },
                                )),
                            )
                            .when(!flow.opened_on_host, |el| {
                                el.child(
                                    button_base(
                                        "live-mkt-mcp-oauth-retry",
                                        t.tr("Retry sign-in", "重新发起授权"),
                                        None,
                                        BtnVariant::Secondary,
                                        BtnSize::Sm,
                                        t,
                                    )
                                    .when(busy, |b| b.opacity(0.5))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.request_live_mcp_oauth_connect(
                                                sid_retry.clone(),
                                                cx,
                                            );
                                        },
                                    )),
                                )
                            })
                            .child(
                                button_base(
                                    "live-mkt-mcp-oauth-cancel",
                                    if cancelling {
                                        t.tr("Cancelling…", "取消中…")
                                    } else {
                                        t.tr("Cancel", "取消")
                                    },
                                    None,
                                    BtnVariant::Ghost,
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(busy, |b| b.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.request_live_mcp_oauth_cancel(sid_cancel.clone(), cx);
                                    },
                                )),
                            ),
                    ),
            );
        }

        if let Some(code) = flow.active_user_code(now_ms) {
            let sid_copy = server_id.to_owned();
            let copied = self.live_market.mcp_oauth_code_copied.as_deref() == Some(server_id);
            return Some(
                card_surface(t)
                    .p(px(14.))
                    .gap(px(10.))
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(status_pill(
                                t,
                                t.tr("Device sign-in", "设备码授权"),
                                PillTone::Info,
                            ))
                            .when_some(flow.expires_at, |el, exp| {
                                el.child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(t.c("shell-faint"))
                                        .child(format_remaining_expiry(exp, now_ms, t)),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .line_height(px(18.5))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Enter this one-time code at the verified sign-in page below. The code clears automatically when finished or expired.",
                                "请在下方经校验的验证页面输入此一次性短码；授权完成、取消或过期后短码将自动清除。",
                            )),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .items_center()
                            .gap(px(10.))
                            .child(
                                div()
                                    .px(px(12.))
                                    .py(px(6.))
                                    .rounded(px(7.))
                                    .bg(t.c("bg-subtle"))
                                    .border_1()
                                    .border_color(t.c("border-subtle"))
                                    .font_family("JetBrains Mono")
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("shell-strong"))
                                    .child(code.to_owned()),
                            )
                            .child(
                                button_base(
                                    "live-mkt-mcp-oauth-copy-code",
                                    if copied {
                                        t.tr("Copied", "已复制")
                                    } else {
                                        t.tr("Copy code", "复制验证码")
                                    },
                                    Some(if copied { "Tick02Icon" } else { "Copy01Icon" }),
                                    BtnVariant::Secondary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.copy_live_mcp_oauth_user_code(sid_copy.clone(), cx);
                                    },
                                )),
                            ),
                    )
                    .when_some(flow.verification_location.as_ref(), |el, loc| {
                        el.child(
                            col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.c("shell-faint"))
                                        .child(t.tr("Verified sign-in page", "经校验验证位置")),
                                )
                                .child(
                                    div()
                                        .font_family("JetBrains Mono")
                                        .text_size(px(12.5))
                                        .text_color(t.c("shell-ink"))
                                        .child(loc.clone()),
                                ),
                        )
                    })
                    .child(
                        row().flex_wrap().gap(px(8.)).child(
                            button_base(
                                "live-mkt-mcp-oauth-cancel",
                                if cancelling {
                                    t.tr("Cancelling…", "取消中…")
                                } else {
                                    t.tr("Cancel", "取消")
                                },
                                None,
                                BtnVariant::Ghost,
                                BtnSize::Sm,
                                t,
                            )
                            .when(busy, |b| b.opacity(0.5))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.request_live_mcp_oauth_cancel(sid_cancel.clone(), cx);
                                },
                            )),
                        ),
                    ),
            );
        }

        if flow.phase == "starting" {
            return Some(
                card_surface(t).p(px(14.)).gap(px(8.)).child(
                    row()
                        .gap(px(8.))
                        .child(icon("RefreshIcon", 14., t.c("shell-muted")))
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(t.c("shell-ink"))
                                .child(t.tr("Completing MCP connection…", "正在完成 MCP 连接…")),
                        ),
                ),
            );
        }

        None
    }

    fn render_live_market_mcp_diff_card(
        &self,
        server_id: &str,
        mcp: &LiveMcpDetail,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let review_open = self.live_market.mcp_diff_review_open;
        let accepting = self.live_market.is_mcp_accepting(server_id);
        let guard_badge = match mcp.tool_guard.as_deref() {
            Some("hold") => Some((t.tr("Held back", "已暂缓生效"), PillTone::Warn)),
            Some("note") => Some((t.tr("Noted", "变更提示"), PillTone::Info)),
            Some("by-agent") => Some((t.tr("By agent", "智能体自管"), PillTone::Neutral)),
            _ => None,
        };
        let summary_line = if t.zh {
            format!(
                "新增 {} · 修改 {} · 移除 {}",
                mcp.added_tools.len(),
                mcp.changed_tools.len(),
                mcp.removed_tools.len()
            )
        } else {
            format!(
                "Added {} · Changed {} · Removed {}",
                mcp.added_tools.len(),
                mcp.changed_tools.len(),
                mcp.removed_tools.len()
            )
        };

        let pending_names: Vec<String> = mcp
            .tool_diffs
            .iter()
            .filter(|d| d.kind == "added" || d.kind == "changed")
            .map(|d| d.name.clone())
            .collect();
        let selected_count = pending_names
            .iter()
            .filter(|name| self.live_market.mcp_diff_selected.contains(name.as_str()))
            .count();
        let can_accept = !mcp.tool_diff_truncated
            && mcp.diff_review_handle.is_some()
            && !pending_names.is_empty();

        let mut card = card_surface(t)
            .p(px(14.))
            .gap(px(10.))
            .when(mcp.tool_guard.as_deref() == Some("hold"), |el| {
                el.border_color(t.c("tone-amber-edge"))
            })
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(3.))
                            .child(
                                row()
                                    .flex_wrap()
                                    .gap(px(6.))
                                    .child(section_title(
                                        t.tr("Tool schema changes", "工具定义变更"),
                                        t,
                                    ))
                                    .when_some(guard_badge, |el, (lbl, tone)| {
                                        el.child(status_pill(t, lbl, tone))
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(summary_line),
                            ),
                    )
                    .child(
                        button_base(
                            "live-mkt-mcp-diff-toggle",
                            if review_open {
                                t.tr("Hide diff", "收起差异")
                            } else {
                                t.tr("Review diff", "查看差异")
                            },
                            Some("Shield01Icon"),
                            if review_open {
                                BtnVariant::Ghost
                            } else {
                                BtnVariant::Secondary
                            },
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if !this.live_market.has_mcp_accept_pending() {
                                this.toggle_live_mcp_diff_review(cx);
                            }
                        })),
                    ),
            );

        if !review_open {
            return card;
        }

        if mcp.tool_diff_truncated || mcp.diff_review_handle.is_none() {
            card = card.child(
                div()
                    .w_full()
                    .px(px(12.))
                    .py(px(9.))
                    .rounded(px(8.))
                    .bg(t.c("tone-amber-fill"))
                    .border_1()
                    .border_color(t.c("tone-amber-edge"))
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .text_color(t.c("tone-amber"))
                    .child(if mcp.tool_diff_truncated {
                        t.tr(
                            "Part of this tool diff was truncated or unavailable for complete display. Approval is disabled here until the full diff can be inspected.",
                            "部分工具差异因超长截断或未能完整读取，无法确保完整审阅；此处已禁用确认授予，仅供只读查看。",
                        )
                    } else {
                        t.tr(
                            "No confirmable pending tool changes remain on this snapshot. Refresh to re-inspect if needed.",
                            "当前快照下没有可确认的新增/修改工具；如需重新核对请点击刷新。",
                        )
                    }),
            );
        } else {
            card = card.child(
                div()
                    .text_size(px(12.))
                    .line_height(px(17.5))
                    .text_color(t.c("shell-faint"))
                    .child(t.tr(
                        "New or changed tools stay held until you explicitly select them below and confirm. If the server changes schemas before confirmation, approval is rejected automatically.",
                        "新增或变更的工具在你下方逐项勾选并显式确认前不会授予权限；若确认前宿主机工具定义再次变化，将自动拒绝以防过期授权。",
                    )),
            );
        }

        if mcp.tool_diffs.is_empty() {
            card = card.child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "No detailed tool diff entries returned by host.",
                        "宿主机未返回详细工具差异条目。",
                    )),
            );
        } else {
            card = card.children(mcp.tool_diffs.iter().enumerate().map(|(idx, diff)| {
                self.render_live_market_mcp_diff_row(idx, diff, can_accept, accepting, cx)
            }));
        }

        if let Some(code) = &self.live_market.mcp_action_error {
            let sid_refresh = server_id.to_owned();
            card = card.child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(9.))
                    .rounded(px(8.))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.))
                            .text_color(t.c("tone-red"))
                            .child(market_error_label(code, t)),
                    )
                    .child(
                        button_base(
                            "live-mkt-mcp-diff-refresh",
                            t.tr("Refresh diff", "刷新差异"),
                            Some("RefreshIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request_live_market_detail(
                                LiveDetailTarget::InstalledMcp(sid_refresh.clone()),
                                cx,
                            );
                            cx.notify();
                        })),
                    ),
            );
        }

        if can_accept {
            let all_names = pending_names.clone();
            let sid_accept = server_id.to_owned();
            let accept_lbl = if accepting {
                t.tr("Confirming…", "确认中…").to_owned()
            } else if t.zh {
                format!("确认并启用所选（{selected_count}）")
            } else {
                format!("Confirm & accept ({selected_count})")
            };

            card = card.child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.))
                    .pt(px(8.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        button_base(
                            "live-mkt-mcp-select-all",
                            if selected_count == all_names.len() {
                                t.tr("Clear selection", "取消全选")
                            } else {
                                t.tr("Select all reviewed", "全选已审阅项")
                            },
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Sm,
                            t,
                        )
                        .when(accepting, |el| el.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.live_market.has_mcp_accept_pending() {
                                return;
                            }
                            if this.live_market.mcp_diff_selected.len() == all_names.len() {
                                this.select_all_live_mcp_diff_tools(Vec::new(), cx);
                            } else {
                                this.select_all_live_mcp_diff_tools(all_names.clone(), cx);
                            }
                        })),
                    )
                    .child(
                        row()
                            .gap(px(8.))
                            .child(
                                button_base(
                                    "live-mkt-mcp-diff-cancel",
                                    t.tr("Cancel", "取消"),
                                    None,
                                    BtnVariant::Ghost,
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(accepting, |el| el.opacity(0.5))
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        if !this.live_market.has_mcp_accept_pending() {
                                            this.toggle_live_mcp_diff_review(cx);
                                        }
                                    },
                                )),
                            )
                            .child(
                                button_base(
                                    "live-mkt-mcp-diff-confirm",
                                    accept_lbl,
                                    Some("Tick02Icon"),
                                    BtnVariant::Primary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(accepting || selected_count == 0, |el| el.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.confirm_live_mcp_accept_tools(sid_accept.clone(), cx);
                                    },
                                )),
                            ),
                    ),
            );
        }

        card
    }

    fn render_live_market_mcp_diff_row(
        &self,
        idx: usize,
        diff: &LiveMcpToolDiff,
        can_accept: bool,
        accepting: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let is_removed = diff.kind == "removed";
        let selectable = can_accept && !is_removed;
        let checked = self.live_market.mcp_diff_selected.contains(&diff.name);
        let (kind_lbl, kind_tone) = match diff.kind.as_str() {
            "added" => (t.tr("Added", "新增"), PillTone::Info),
            "changed" => (t.tr("Changed", "修改"), PillTone::Warn),
            _ => (t.tr("Removed", "已移除"), PillTone::Neutral),
        };
        let tool_toggle_name = diff.name.clone();

        let mut box_el = col()
            .w_full()
            .p(px(12.))
            .gap(px(8.))
            .rounded(px(9.))
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(if checked {
                t.c("focus")
            } else {
                t.c("border-subtle")
            })
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        row()
                            .min_w_0()
                            .gap(px(8.))
                            .when(selectable, |el| {
                                el.child(
                                    button_base(
                                        SharedString::from(format!("live-mcp-diff-chk-{idx}")),
                                        if checked {
                                            t.tr("Selected", "已选")
                                        } else {
                                            t.tr("Select", "选择")
                                        },
                                        checked.then_some("Tick02Icon"),
                                        if checked {
                                            BtnVariant::Primary
                                        } else {
                                            BtnVariant::Secondary
                                        },
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .when(accepting, |b| b.opacity(0.5))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            if !this.live_market.has_mcp_accept_pending() {
                                                this.toggle_live_mcp_diff_tool(
                                                    tool_toggle_name.clone(),
                                                    cx,
                                                );
                                            }
                                        },
                                    )),
                                )
                            })
                            .child(
                                div()
                                    .truncate()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-ink"))
                                    .child(diff.name.clone()),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(6.))
                            .child(status_pill(t, kind_lbl, kind_tone))
                            .when(diff.truncated, |el| {
                                el.child(status_pill(
                                    t,
                                    t.tr("Truncated", "已截断"),
                                    PillTone::Warn,
                                ))
                            }),
                    ),
            );

        if is_removed {
            return box_el.child(
                div()
                    .text_size(px(12.))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "Removed from server; shown for awareness and not selectable for approval.",
                        "该工具已从服务器移除，仅作告知，无需授予权限。",
                    )),
            );
        }

        if diff.description_changed || diff.kind == "added" {
            box_el = box_el.child(
                col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(text_medium(t.tr("Description", "工具说明")))
                            .text_color(t.c("shell-faint"))
                            .child(t.tr("Description", "工具说明")),
                    )
                    .when_some(diff.before_description.as_ref(), |el, before| {
                        el.child(diff_text_block(
                            t.tr("Before", "变更前"),
                            before.clone(),
                            false,
                            t,
                        ))
                    })
                    .when_some(diff.after_description.as_ref(), |el, after| {
                        el.child(diff_text_block(
                            t.tr("After", "变更后"),
                            if after.is_empty() {
                                t.tr("(No description)", "（无说明）").to_owned()
                            } else {
                                after.clone()
                            },
                            false,
                            t,
                        ))
                    }),
            );
        }

        if diff.schema_changed || diff.kind == "added" {
            box_el = box_el.child(
                col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(text_medium(t.tr("Parameters schema", "参数定义")))
                            .text_color(t.c("shell-faint"))
                            .child(t.tr("Parameters schema", "参数定义")),
                    )
                    .when_some(diff.before_schema.as_ref(), |el, before| {
                        el.child(diff_text_block(
                            t.tr("Before", "变更前"),
                            before.clone(),
                            true,
                            t,
                        ))
                    })
                    .when_some(diff.after_schema.as_ref(), |el, after| {
                        el.child(diff_text_block(
                            t.tr("After", "变更后"),
                            after.clone(),
                            true,
                            t,
                        ))
                    }),
            );
        }

        box_el
    }

    fn render_live_market_catalog_mcp_body(
        &self,
        server_id: &str,
        two_cols: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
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
        let setup_id = server.id.clone();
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
                    ),
            )
            .child(
                row().flex_none().gap(px(8.)).child(
                    button_base(
                        "market-mcp-setup",
                        t.tr("Set up server", "配置服务器"),
                        Some("ArrowRight01Icon"),
                        BtnVariant::Primary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_market_servers(setup_id.clone(), window, cx)
                    })),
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

        let related_servers = self.render_related_mcp_servers_section(&server.id, two_cols, cx);

        col()
            .w_full()
            .gap(px(16.))
            .child(hero)
            .child(facts)
            .child(main_col)
            .when_some(related_servers, |el, section| el.child(section))
    }

    fn render_market_document(&self, cx: &mut gpui::Context<Self>) -> Div {
        use crate::market_live::skills::markdown::render_cached_markdown;
        let t = self.theme;
        let Some(doc) = &self.live_market.directory.document else {
            return div()
                .text_size(px(12.))
                .text_color(t.c("shell-muted"))
                .child(t.tr("Loading…", "加载中…"));
        };
        let body = render_cached_markdown("market-doc", doc, t);
        if doc.remaining_blocks() == 0 {
            return body;
        }
        body.child(
            row().mt(px(8.)).child(
                button_base(
                    "market-doc-more",
                    t.tr("Show more", "显示更多"),
                    None,
                    BtnVariant::Ghost,
                    BtnSize::Xs,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(doc) = this.live_market.directory.document.as_mut() {
                        doc.show_more();
                        cx.notify();
                    }
                })),
            ),
        )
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
            )
            .when_some(overview_skill.as_ref(), |el, skill| {
                el.children(self.builtin_skill_switch(skill, cx))
            });

        let mut main_col = col().gap(px(12.));
        if let Some(banner) = self.render_live_market_detail_status(target, cx) {
            main_col = main_col.child(banner);
        }

        let mut side_col = col().gap(px(12.));
        if let Some((_, _, md, files, truncated)) = detail_payload {
            main_col = main_col.child(section_title("SKILL.md", t)).child(
                card_surface(t)
                    .p(px(14.))
                    .when(!md.is_empty(), |el| {
                        el.child(self.render_market_document(cx))
                    })
                    .when(truncated, |el| {
                        el.child(
                            div()
                                .mt(px(8.))
                                .text_size(px(11.5))
                                .text_color(t.c("shell-faint"))
                                .child(t.tr(
                                    "The source provided a partial preview.",
                                    "来源仅提供了部分预览。",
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

        let related_skills = self.render_related_builtin_skills_section(
            name,
            overview_skill.as_ref().and_then(|s| s.group.as_deref()),
            two_cols,
            cx,
        );

        col()
            .w_full()
            .gap(px(16.))
            .child(hero)
            .child({
                let name = name.to_owned();
                button_base(
                    "market-builtin-skill-manage",
                    t.tr("Manage skill", "管理技能"),
                    None,
                    BtnVariant::Secondary,
                    BtnSize::Sm,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.show_market_skills(window, cx);
                    this.open_market_skill_builtin(name.clone(), window, cx);
                }))
            })
            .child(two_col_layout(two_cols, main_col, side_col))
            .when_some(related_skills, |el, section| el.child(section))
    }

    fn render_live_market_catalog_skill_body(
        &self,
        skill_id: &str,
        two_cols: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let resolved: Option<(LiveCatalogSkill, bool)> = related::find_catalog_skill_entry(
            skill_id,
            self.live_market.overview.as_ref(),
            self.live_market.search_result.as_ref(),
        );

        let Some((skill, from_community)) = resolved else {
            let skills_loading = self.live_market.is_overview_loading()
                || self.live_market.is_search_loading()
                || self
                    .live_market
                    .overview
                    .as_ref()
                    .is_some_and(|ov| ov.remote.skills == RemoteSourceState::Loading);
            if skills_loading {
                return card_surface(t).p(px(20.)).child(
                    div()
                        .text_size(px(13.))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr("Loading skill details…", "正在加载技能详情…")),
                );
            }
            return card_surface(t)
                .p(px(20.))
                .gap(px(10.))
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr(
                            "This skill isn't in the current catalog snapshot.",
                            "当前目录缓存中未找到该技能。",
                        )),
                )
                .child(
                    row().child(
                        button_base(
                            "market-skill-reload-catalog",
                            t.tr("Reload catalog", "重新加载目录"),
                            Some("RefreshIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.request_live_market_overview(cx);
                            cx.notify();
                        })),
                    ),
                );
        };

        let install_id = skill.id.clone();
        let detail_id = skill.id.clone();
        let hero_actions = row()
            .flex_none()
            .flex_wrap()
            .gap(px(8.))
            .child(
                button_base(
                    "market-skill-install",
                    t.tr("Install skill", "安装技能"),
                    Some("Download04Icon"),
                    BtnVariant::Primary,
                    BtnSize::Sm,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.show_market_skills(window, cx);
                    if from_community {
                        this.start_market_skill_community_install(install_id.clone(), window, cx);
                    } else {
                        this.start_market_skill_catalog_install(install_id.clone(), window, cx);
                    }
                })),
            )
            .child(
                button_base(
                    "market-skill-info",
                    t.tr("Files and agents", "文件和智能体"),
                    None,
                    BtnVariant::Secondary,
                    BtnSize::Sm,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.show_market_skills(window, cx);
                    if from_community {
                        this.open_market_skill_community(detail_id.clone(), window, cx);
                    } else {
                        this.open_market_skill_catalog(detail_id.clone(), window, cx);
                    }
                })),
            );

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
                    ),
            )
            .child(hero_actions);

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

        let related_skills = self.render_related_catalog_skills_section(&skill, two_cols, cx);

        col()
            .w_full()
            .gap(px(16.))
            .child(hero)
            .child(facts)
            .child(main_col)
            .when_some(related_skills, |el, section| el.child(section))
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
                    can_preview_install,
                    screenshot_count,
                    avatar_preview_ids,
                }) => Some((
                    state.clone(),
                    item.clone(),
                    about.clone(),
                    adds.clone(),
                    *has_server,
                    *has_bundle,
                    *can_preview_install,
                    *screenshot_count,
                    avatar_preview_ids.clone(),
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
                    .chain(ov.community.featured.iter())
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

        let handle = item.handle.clone();
        let expected_origin = format!("@{}/{}", item.handle, item.slug);
        let installed_plugin_id: Option<String> =
            self.live_market.overview.as_ref().and_then(|ov| {
                ov.plugins
                    .installed
                    .iter()
                    .find(|p| p.origin.as_deref() == Some(expected_origin.as_str()))
                    .map(|p| p.id.clone())
            });
        let can_preview_install = detail_payload
            .as_ref()
            .is_some_and(|(_, _, _, _, _, _, can, ..)| *can);
        let inspecting = self.live_market.is_inspect_loading(listing_id);
        let installing = self.live_market.is_install_pending(listing_id);
        let active_preview = self
            .live_market
            .install_preview
            .as_ref()
            .filter(|p| p.listing_id == listing_id)
            .cloned();
        let listing_for_inspect = listing_id.to_owned();

        let theme_listing = item.kind == "theme"
            && !self.is_remote_workspace()
            && detail_payload
                .as_ref()
                .is_none_or(|(state, ..)| state == "listed");
        let hero_actions = if theme_listing {
            self.theme_listing_actions(listing_id, item.version.as_deref(), cx)
        } else if let Some(installed_id) = item.installed_id.clone().or(installed_plugin_id) {
            let installed_kind = item.kind.clone();
            row()
                .flex_none()
                .gap(px(8.))
                .child(status_pill(t, t.tr("Installed", "已安装"), PillTone::Ok))
                .child(
                    button_base(
                        "live-mkt-community-manage-installed",
                        t.tr("Manage", "管理"),
                        Some("ArrowRight01Icon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        match installed_kind.as_str() {
                            "skill" => {
                                this.show_market_skills(window, cx);
                                this.open_market_skill_installed(installed_id.clone(), window, cx);
                            }
                            "mcp-server" => {
                                this.open_market_servers(installed_id.clone(), window, cx)
                            }
                            "workflow" => {
                                this.open_live_workflows(window, cx);
                                this.select_live_workflow(installed_id.clone(), cx);
                            }
                            "avatar-pack" => {
                                this.open_market_avatars_page(window, cx);
                                this.open_installed_avatar_pack_detail(installed_id.clone(), cx);
                            }
                            _ => this.open_live_market_detail(
                                LiveDetailTarget::InstalledPlugin(installed_id.clone()),
                                cx,
                            ),
                        }
                    })),
                )
        } else if can_preview_install {
            let lbl = if inspecting {
                t.tr("Inspecting…", "预检中…")
            } else if active_preview.is_some() {
                t.tr("Re-inspect", "重新预检")
            } else {
                t.tr("Review & Install", "预检并安装")
            };
            let variant = if active_preview.is_some() {
                BtnVariant::Secondary
            } else {
                BtnVariant::Primary
            };
            row().flex_none().gap(px(8.)).child(
                button_base(
                    "live-mkt-community-inspect",
                    lbl,
                    Some("Shield01Icon"),
                    variant,
                    BtnSize::Sm,
                    t,
                )
                .when(inspecting || installing, |el| el.opacity(0.5))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.request_live_plugin_inspect(listing_for_inspect.clone(), cx);
                })),
            )
        } else if item.kind == "skill" {
            let listing = item.id.clone();
            let details = item.id.clone();
            row()
                .flex_none()
                .flex_wrap()
                .gap(px(8.))
                .child(
                    button_base(
                        "market-community-install-skill",
                        t.tr("Install skill", "安装技能"),
                        Some("Download04Icon"),
                        BtnVariant::Primary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.show_market_skills(window, cx);
                        this.start_market_skill_community_install(listing.clone(), window, cx);
                    })),
                )
                .child(
                    button_base(
                        "market-community-skill-details",
                        t.tr("Files and agents", "文件和智能体"),
                        None,
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.show_market_skills(window, cx);
                        this.open_market_skill_community(details.clone(), window, cx);
                    })),
                )
        } else if item.kind == "mcp-server" {
            let listing = item.id.clone();
            row().flex_none().gap(px(8.)).child(
                button_base(
                    "market-community-install-mcp",
                    t.tr("Set up server", "配置服务器"),
                    Some("ArrowRight01Icon"),
                    BtnVariant::Primary,
                    BtnSize::Sm,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_market_servers_community(listing.clone(), window, cx)
                })),
            )
        } else if item.kind == "workflow" {
            let listing = item.id.clone();
            row().flex_none().gap(px(8.)).child(
                button_base(
                    "market-community-workflow",
                    t.tr("View workflow", "查看工作流"),
                    Some("ArrowRight01Icon"),
                    BtnVariant::Primary,
                    BtnSize::Sm,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_live_community_workflow(listing.clone(), window, cx)
                })),
            )
        } else if item.kind == "avatar-pack" {
            let listing = item.id.clone();
            row().flex_none().gap(px(8.)).child(
                button_base(
                    "market-community-avatar-pack",
                    t.tr("Preview avatars", "预览头像包"),
                    Some("ArrowRight01Icon"),
                    BtnVariant::Primary,
                    BtnSize::Sm,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.live_market.extension_panel =
                        Some(crate::market_live::ExtensionPanel::Avatars);
                    this.open_market_avatars_page(window, cx);
                    this.request_avatars_community_detail(listing.clone(), cx);
                })),
            )
        } else {
            row()
        };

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
                    .child(self.market_tile(
                        Some(&item.id),
                        &item.kind,
                        tile_for_brand(None, &item.slug, &item.kind),
                        true,
                        cx,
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
                                    .child(
                                        button_base(
                                            "market-publisher-link",
                                            format!("@{handle}"),
                                            None,
                                            BtnVariant::Ghost,
                                            BtnSize::Xs,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, window, cx| {
                                                this.show_market_publisher(
                                                    handle.clone(),
                                                    window,
                                                    cx,
                                                )
                                            }),
                                        ),
                                    )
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
                    ),
            )
            .child(hero_actions);

        let (third_fact_label, third_fact_value) = if item.kind == "theme" {
            let has_light = item.theme_modes.iter().any(|m| m == "light");
            let has_dark = item.theme_modes.iter().any(|m| m == "dark");
            let mode_val = match (has_light, has_dark) {
                (true, false) => t.setting("marketplace:themes.modeOnly.light"),
                (false, true) => t.setting("marketplace:themes.modeOnly.dark"),
                _ => t.setting("marketplace:themes.modesBoth"),
            };
            (t.tr("Modes", "配色模式"), mode_val.to_owned())
        } else {
            (
                t.tr("Runtime", "隔离层"),
                item.runtime_tier.clone().unwrap_or_else(|| "—".to_owned()),
            )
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
            .child(fact_cell(third_fact_label, third_fact_value, false, t))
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
        if inspecting {
            main_col = main_col.child(
                row()
                    .w_full()
                    .gap(px(8.))
                    .px(px(14.))
                    .py(px(12.))
                    .rounded(px(10.))
                    .bg(t.c("bg-subtle"))
                    .child(icon("RefreshIcon", 14., t.c("shell-muted")))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Inspecting plugin package contents and permissions on host…",
                                "正在宿主机预检插件包内容、权限与运行方式…",
                            )),
                    ),
            );
        } else if let Some(code) = &self.live_market.install_preview_error {
            let retry_listing = listing_id.to_owned();
            main_col = main_col.child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(10.))
                    .px(px(14.))
                    .py(px(12.))
                    .rounded(px(10.))
                    .bg(t.c("settings-warn-bg"))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.5))
                            .text_color(t.c("settings-warn-ink"))
                            .child(market_error_label(code, t)),
                    )
                    .child(
                        button_base(
                            "live-mkt-preview-retry",
                            t.tr("Retry inspect", "重试预检"),
                            Some("RefreshIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request_live_plugin_inspect(retry_listing.clone(), cx);
                        })),
                    ),
            );
        } else if let Some(preview) = active_preview.as_ref() {
            main_col = main_col.child(
                self.render_live_market_plugin_install_preview_card(preview, installing, cx),
            );
        }

        if theme_listing {
            main_col = main_col.child(self.render_theme_listing_preview(&item.id, &item.name, cx));
        } else if item.kind == "theme"
            && let Some(preview) = self.render_market_theme_preview(&item.id, !two_cols, cx)
        {
            main_col = main_col.child(preview);
        }

        if let Some((
            _,
            _,
            about,
            adds,
            has_server,
            has_bundle,
            _,
            screenshot_count,
            avatar_preview_ids,
        )) = detail_payload
        {
            if item.kind == "avatar-pack"
                && let Some(strip) =
                    self.render_market_avatar_preview_strip(&item.id, &avatar_preview_ids, 48., cx)
            {
                main_col = main_col
                    .child(section_title(t.tr("Avatar previews", "头像预览"), t))
                    .child(card_surface(t).p(px(14.)).child(strip));
            }
            if let Some(shots) =
                self.render_market_screenshots(&item.id, screenshot_count, !two_cols, cx)
            {
                main_col = main_col.child(shots);
            }
            let text = about
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(&item.description)
                .to_owned();
            let directory = &self.live_market.directory;
            let shown = directory
                .translation
                .as_ref()
                .filter(|_| !directory.original);
            if !text.is_empty() {
                let label = if directory.translating() {
                    t.tr("Translating…", "翻译中…")
                } else if shown.is_some() {
                    t.tr("Show original", "显示原文")
                } else if directory.translation.is_some() {
                    t.tr("Show translation", "显示译文")
                } else {
                    t.tr("Translate", "翻译")
                };
                main_col = main_col.child(
                    row()
                        .gap(px(6.))
                        .flex_wrap()
                        .child(
                            button_base(
                                "market-translate",
                                label,
                                None,
                                BtnVariant::Ghost,
                                BtnSize::Xs,
                                t,
                            )
                            .when(!directory.translating(), |d| {
                                d.on_click(cx.listener(move |this, _, _, cx| {
                                    this.translate_market_description(&text, cx)
                                }))
                            }),
                        )
                        .children(directory.translation_error.as_ref().map(|code| {
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("settings-warn-ink"))
                                .child(market_error_label(code, t))
                        })),
                );
            }
            if shown
                .or(about.as_ref())
                .is_some_and(|text| !text.is_empty())
            {
                main_col = main_col
                    .child(section_title(t.tr("About", "详细介绍"), t))
                    .child(
                        card_surface(t)
                            .p(px(14.))
                            .child(self.render_market_document(cx)),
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
        if theme_listing {
            side_col = side_col.child(self.theme_listing_notice(cx));
        } else if can_preview_install {
            side_col = side_col.child(controlled_plugin_preview_notice(t));
        }
        let report_id = item.id.clone();
        let report_name = item.name.clone();
        side_col = side_col.child(
            button_base(
                "market-community-report",
                t.tr("Report listing", "举报此条目"),
                None,
                BtnVariant::Secondary,
                BtnSize::Sm,
                t,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_market_report_dialog(report_id.clone(), report_name.clone(), window, cx)
            })),
        );

        let related_items = self.render_related_community_section(&item, two_cols, cx);

        col()
            .w_full()
            .gap(px(16.))
            .child(hero)
            .child(facts)
            .child(two_col_layout(two_cols, main_col, side_col))
            .when_some(related_items, |el, section| el.child(section))
    }

    fn render_live_market_plugin_install_preview_card(
        &self,
        preview: &LivePluginInstallPreview,
        installing: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let heading = if preview.replaces {
            if t.zh {
                format!("替换安装：{}", preview.title)
            } else {
                format!("Replace {}", preview.title)
            }
        } else if t.zh {
            format!("安装：{}", preview.title)
        } else {
            format!("Install {}", preview.title)
        };

        let meta_line = crate::market_live::install::preview_meta_line(preview, t);
        let can_confirm = preview.installable && preview.handle.is_some();
        let listing_retry = preview.listing_id.clone();

        let mut card = card_surface(t)
            .p(px(16.))
            .gap(px(12.))
            .when(!preview.installable || preview.recall.is_some(), |el| {
                el.border_color(t.c("tone-red-edge"))
            })
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(3.))
                            .child(
                                row()
                                    .flex_wrap()
                                    .gap(px(6.))
                                    .child(icon("Shield01Icon", 15., t.c("shell-ink")))
                                    .child(
                                        div()
                                            .text_size(px(14.5))
                                            .font_weight(text_medium(&heading))
                                            .text_color(t.c("shell-strong"))
                                            .child(heading),
                                    )
                                    .when(preview.official, |el| el.child(verified_badge(t))),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("shell-muted"))
                                    .child(meta_line),
                            ),
                    )
                    .child(if can_confirm {
                        status_pill(
                            t,
                            if preview.recall.is_some() {
                                t.tr("Recalled", "已召回")
                            } else {
                                t.tr("Ready to install", "待确认安装")
                            },
                            if preview.recall.is_some() {
                                PillTone::Bad
                            } else {
                                PillTone::Info
                            },
                        )
                    } else {
                        status_pill(t, t.tr("Blocked", "已阻止"), PillTone::Bad)
                    }),
            )
            .child(crate::market_live::install::render_plugin_preview_sections(
                preview, t,
            ));

        if let Some(code) = &self.live_market.install_error {
            card = card.child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(8.))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.5))
                            .text_color(t.c("tone-red"))
                            .child(market_error_label(code, t)),
                    )
                    .when(!listing_retry.is_empty(), |r| {
                        r.child(
                            button_base(
                                "live-mkt-install-reinspect",
                                t.tr("Re-inspect", "重新预检"),
                                Some("RefreshIcon"),
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.request_live_plugin_inspect(listing_retry.clone(), cx);
                                },
                            )),
                        )
                    }),
            );
        }

        let confirm_variant = if preview.recall.is_some() {
            BtnVariant::Danger
        } else {
            BtnVariant::Primary
        };
        let confirm_label =
            crate::market_live::install::preview_confirm_button_label(preview, installing, t);

        card = card.child(
            row()
                .w_full()
                .justify_end()
                .flex_wrap()
                .gap(px(8.))
                .pt(px(6.))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .child(
                    button_base(
                        "live-mkt-preview-cancel",
                        if can_confirm {
                            t.tr("Cancel", "取消")
                        } else {
                            t.tr("Dismiss", "关闭预览")
                        },
                        None,
                        BtnVariant::Ghost,
                        BtnSize::Sm,
                        t,
                    )
                    .when(installing, |el| el.opacity(0.5))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if !this.live_market.has_install_pending() {
                            this.discard_live_plugin_preview(cx);
                        }
                    })),
                )
                .when(can_confirm, |el| {
                    el.child(
                        button_base(
                            "live-mkt-preview-confirm",
                            confirm_label.clone(),
                            Some("Tick02Icon"),
                            confirm_variant,
                            BtnSize::Sm,
                            t,
                        )
                        .when(installing, |el| el.opacity(0.5))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_live_plugin_install(cx);
                        })),
                    )
                }),
        );

        card
    }

    fn render_live_market_plugin_uninstall_card(
        &self,
        plugin: &LiveInstalledPlugin,
        uninstalling: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let version_label = plugin.version.as_ref().map_or_else(
            || t.tr("unversioned", "无版本号").to_owned(),
            |v| format!("v{v}"),
        );

        let mut removed_parts: Vec<String> = Vec::new();
        let counts = [
            (plugin.skills_count, t.tr("skill(s)", "项技能")),
            (plugin.servers_count, t.tr("MCP server(s)", "个 MCP 服务")),
            (plugin.workflows_count, t.tr("workflow(s)", "个工作流")),
            (plugin.commands_count, t.tr("command(s)", "条命令")),
            (plugin.roles_count, t.tr("role(s)", "个角色")),
            (plugin.themes_count, t.tr("theme(s)", "套主题")),
            (plugin.templates_count, t.tr("template(s)", "个模板")),
            (plugin.tools_count, t.tr("tool(s)", "个工具")),
            (
                plugin.secrets_set_count,
                t.tr("stored secret(s)", "项已存密钥"),
            ),
        ];
        for (count, label) in counts {
            if count > 0 {
                removed_parts.push(format!("{count} {label}"));
            }
        }
        let impact_line = if removed_parts.is_empty() {
            t.tr(
                "Removes the plugin files and host registration from this machine. You can undo briefly right after uninstalling to restore settings and secrets.",
                "将从此设备移除该插件文件及宿主机注册记录；卸载后可在短暂窗口内一键撤销并恢复设置与密钥。",
            )
            .to_owned()
        } else if t.zh {
            format!(
                "将同时移除此插件附带的：{}，以及插件目录与宿主机注册记录。卸载后可在短暂窗口内一键撤销恢复。",
                removed_parts.join("、")
            )
        } else {
            format!(
                "Will remove bundled items ({}) along with the plugin folder and host record. You can undo briefly right after uninstalling.",
                removed_parts.join(", ")
            )
        };

        let mut card = card_surface(t)
            .p(px(16.))
            .gap(px(10.))
            .border_color(t.c("tone-red-edge"))
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        row()
                            .gap(px(6.))
                            .child(icon("Shield01Icon", 15., t.c("tone-red")))
                            .child(
                                div()
                                    .text_size(px(14.5))
                                    .font_weight(text_medium(
                                        t.tr("Confirm uninstall", "确认卸载插件"),
                                    ))
                                    .text_color(t.c("shell-strong"))
                                    .child(t.tr("Confirm uninstall", "确认卸载插件")),
                            ),
                    )
                    .child(status_pill(
                        t,
                        format!("{} · {version_label}", plugin.title),
                        PillTone::Bad,
                    )),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(18.5))
                    .text_color(t.c("shell-text"))
                    .child(impact_line),
            );

        if !plugin.active_memory_layers.is_empty() {
            let layers = plugin.active_memory_layers.join(", ");
            let mem_warn = if t.zh {
                format!(
                    "注意：此插件当前正为以下记忆层提供存储：{layers}。卸载后这些记忆层将恢复为 Kettu 内置存储。"
                )
            } else {
                format!(
                    "Warning: this plugin currently backs active memory layers ({layers}). Uninstalling reverts those layers to Kettu's built-in memory store."
                )
            };
            card = card.child(
                div()
                    .w_full()
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(8.))
                    .bg(t.c("tone-amber-fill"))
                    .border_1()
                    .border_color(t.c("tone-amber-edge"))
                    .text_size(px(12.5))
                    .line_height(px(18.5))
                    .text_color(t.c("tone-amber"))
                    .child(mem_warn),
            );
        }

        if let Some(code) = &self.live_market.uninstall_error {
            card = card.child(
                div()
                    .w_full()
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(8.))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .text_size(px(12.5))
                    .text_color(t.c("tone-red"))
                    .child(market_error_label(code, t)),
            );
        }

        card.child(
            row()
                .w_full()
                .justify_end()
                .flex_wrap()
                .gap(px(8.))
                .pt(px(6.))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .child(
                    button_base(
                        "live-mkt-uninstall-cancel",
                        t.tr("Cancel", "取消"),
                        None,
                        BtnVariant::Ghost,
                        BtnSize::Sm,
                        t,
                    )
                    .when(uninstalling, |el| el.opacity(0.5))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if !this.live_market.has_uninstall_pending() {
                            this.cancel_live_plugin_uninstall(cx);
                        }
                    })),
                )
                .child(
                    button_base(
                        "live-mkt-uninstall-confirm",
                        if uninstalling {
                            t.tr("Uninstalling…", "卸载中…")
                        } else {
                            t.tr("Uninstall plugin", "确认卸载")
                        },
                        None,
                        BtnVariant::Danger,
                        BtnSize::Sm,
                        t,
                    )
                    .when(uninstalling, |el| el.opacity(0.5))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.confirm_live_plugin_uninstall(cx);
                    })),
                ),
        )
    }
}

fn diff_text_block(label: &'static str, body: String, mono: bool, t: Theme) -> Div {
    col()
        .w_full()
        .gap(px(3.))
        .px(px(10.))
        .py(px(7.))
        .rounded(px(7.))
        .bg(t.c("shell-card"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(
            div()
                .text_size(px(11.))
                .text_color(t.c("shell-faint"))
                .child(label),
        )
        .child(
            div()
                .when(mono, |el| el.font_family("JetBrains Mono"))
                .text_size(px(11.5))
                .line_height(px(17.))
                .text_color(t.c("shell-text"))
                .child(body),
        )
}

fn render_live_mcp_session_card(session: Option<&LiveMcpSessionState>, t: Theme) -> Div {
    let section = col()
        .gap(px(8.))
        .child(section_title(t.tr("Current session", "当前会话状态"), t));

    let Some(s) = session else {
        return section.child(
            card_surface(t).p(px(14.)).child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "Not handed to the current active session.",
                        "当前活动会话未挂载此服务器。",
                    )),
            ),
        );
    };

    let (run_lbl, run_tone) = mcp_run_state_pill(&s.run_state, s.instances, t);
    section.child(
        card_surface(t)
            .p(px(14.))
            .gap(px(8.))
            .child(
                row()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(status_pill(t, run_lbl, run_tone))
                    .child(status_pill(
                        t,
                        if s.routed {
                            t.tr("Router managed", "路由托管")
                        } else {
                            t.tr("By agent", "由智能体管理")
                        },
                        if s.routed {
                            PillTone::Info
                        } else {
                            PillTone::Neutral
                        },
                    ))
                    .when(s.off, |el| {
                        el.child(status_pill(
                            t,
                            t.tr("Off in session", "本会话已关闭"),
                            PillTone::Warn,
                        ))
                    })
                    .when(s.project, |el| {
                        el.child(status_pill(
                            t,
                            t.tr("Project scoped", "项目级"),
                            PillTone::Neutral,
                        ))
                    }),
            )
            .child(summary_kv(
                t.tr("Active tools", "可用工具数"),
                s.tools.map_or_else(|| "—".to_owned(), |n| n.to_string()),
                t,
            ))
            .child(summary_kv(
                t.tr("Turn context", "会话上下文"),
                s.tokens
                    .map_or_else(|| "—".to_owned(), |tok| format!("{tok} tok")),
                t,
            )),
    )
}

fn render_live_mcp_instances_card(
    instances: &[LiveMcpInstance],
    instances_error: bool,
    t: Theme,
) -> Div {
    let section = col()
        .gap(px(8.))
        .child(section_title(t.tr("Instances", "运行实例"), t));

    if instances_error {
        return section.child(
            card_surface(t).p(px(14.)).child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("settings-warn-ink"))
                    .child(t.tr(
                        "Could not read running instances from host.",
                        "无法从宿主机读取运行实例状态。",
                    )),
            ),
        );
    }

    if instances.is_empty() {
        return section.child(
            card_surface(t).p(px(14.)).child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("No active instances reported.", "当前无运行中实例。")),
            ),
        );
    }

    section.child(
        card_surface(t)
            .overflow_hidden()
            .children(instances.iter().enumerate().map(|(idx, inst)| {
                let scope_lbl = match inst.sharing.as_str() {
                    "all" => t.tr("Shared across sessions", "全局共享实例"),
                    "folder" => t.tr("Shared by workspace", "按工作区共享"),
                    "link" => t.tr("Linked session", "关联会话实例"),
                    _ => t.tr("Session instance", "单会话实例"),
                };
                let mut facts: Vec<String> = Vec::new();
                if let Some(started) = inst.started_at {
                    let hm = format_utc_hm(started);
                    facts.push(if t.zh {
                        format!("启动 {hm}")
                    } else {
                        format!("Started {hm}")
                    });
                }
                if let Some(last_call) = inst.last_call_at {
                    let hm = format_utc_hm(last_call);
                    facts.push(if t.zh {
                        format!("最近调用 {hm}")
                    } else {
                        format!("Last call {hm}")
                    });
                } else {
                    facts.push(t.tr("No calls yet", "尚无调用").to_owned());
                }
                if let Some(stops) = inst.stops_at {
                    let hm = format_utc_hm(stops);
                    facts.push(if t.zh {
                        format!("空闲停止 {hm}")
                    } else {
                        format!("Auto-stop {hm}")
                    });
                }

                col()
                    .w_full()
                    .px(px(12.))
                    .py(px(10.))
                    .gap(px(4.))
                    .when(idx > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .flex_wrap()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(text_medium(scope_lbl))
                                    .text_color(t.c("shell-ink"))
                                    .child(scope_lbl),
                            )
                            .child(
                                row()
                                    .gap(px(4.))
                                    .child(status_pill(
                                        t,
                                        if inst.running {
                                            t.tr("Running", "运行中")
                                        } else {
                                            t.tr("Stopped", "已停止")
                                        },
                                        if inst.running {
                                            PillTone::Ok
                                        } else {
                                            PillTone::Neutral
                                        },
                                    ))
                                    .when(inst.for_current_session, |el| {
                                        el.child(status_pill(
                                            t,
                                            t.tr("Current session", "当前会话"),
                                            PillTone::Info,
                                        ))
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("shell-muted"))
                            .child(facts.join(" · ")),
                    )
            })),
    )
}

fn controlled_plugin_preview_notice(t: Theme) -> Div {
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
                        .font_weight(text_medium(
                            t.tr("Inspect before install", "安装前完整预检"),
                        ))
                        .text_color(t.c("shell-ink"))
                        .child(t.tr("Inspect before install", "安装前完整预检")),
                ),
        )
        .child(
            div()
                .text_size(px(12.5))
                .line_height(px(18.5))
                .text_color(t.c("shell-muted"))
                .child(t.tr(
                    "Nothing is installed or executed until you confirm. Inspection reveals every bundled item, MCP server, script permission, native program, required dependency, and any security recall notice.",
                    "在你确认前不会安装或运行任何代码。预检会完整列出所有附带组件、MCP 服务、脚本权限、原生程序、所需依赖以及安全召回告警，只需确认一次即可完成安装。",
                )),
        )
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
