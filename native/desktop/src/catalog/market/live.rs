//! Live Marketplace directory rendered in GPUI `--live` mode.
//! Renders local plugins, built-in skills and MCP server status immediately from the
//! local snapshot while remote catalog/skills/community data streams in asynchronously.
mod manual_mcp;

use std::collections::HashSet;

use gpui::prelude::*;
use gpui::{AnyElement, Div, FontWeight, SharedString, Stateful, WindowControlArea, div, px};

use super::{CARD_INSET, FEATURED_COUNT, market_button, market_layout};
use crate::Workbench;
use crate::catalog::data::TileBrand;
use crate::catalog::widgets::{
    BtnSize, BtnVariant, PillTone, button_base, card_surface, catalog_card_shadow, item_tile,
    kettu_input, status_pill, text_medium, thumb_shadow, toggle_switch, ui_medium, verified_badge,
};
use crate::catalog::{InstalledFilter, MarketKindFilter, MarketSpace};
use crate::host::live as host_live;
use crate::market_live::{
    LiveAgentOwnPlugin, LiveAgentOwnSkill, LiveBuiltinSkill, LiveCatalogServer, LiveCatalogSkill,
    LiveCommunityItem, LiveDetailTarget, LiveInstalledPlugin, LiveMcpServerStatus, MarketOverview,
    RemoteSource, RemoteSourceState, market_error_label,
};
use crate::ui::{SCROLLBAR_WIDTH, Theme, col, icon, row, scrollbar};

pub(crate) fn tile_for_brand(brand: Option<&str>, id: &str, kind: &str) -> TileBrand {
    let key = brand.unwrap_or(id).to_ascii_lowercase();
    if key.contains("github") {
        TileBrand::GitHub
    } else if key.contains("gitlab") {
        TileBrand::GitLab
    } else if key.contains("figma") {
        TileBrand::Figma
    } else if key.contains("notion") {
        TileBrand::Notion
    } else if key.contains("linear") {
        TileBrand::Linear
    } else if key.contains("playwright") {
        TileBrand::Playwright
    } else if key.contains("sentry") {
        TileBrand::Sentry
    } else if key.contains("stripe") {
        TileBrand::Stripe
    } else if key.contains("chrome") {
        TileBrand::Chrome
    } else if key.contains("vercel") {
        TileBrand::Vercel
    } else if key.contains("telegram") {
        TileBrand::Telegram
    } else if key.contains("feishu") || key.contains("lark") {
        TileBrand::Feishu
    } else if key.contains("remote-desktop") {
        TileBrand::RemoteDesktop
    } else {
        match kind {
            "skill" | "builtin-skill" => TileBrand::ReviewViolet,
            "workflow" => TileBrand::WorkflowTeal,
            "theme" => TileBrand::ThemePaper,
            "plugin" | "agent-plugin" => TileBrand::DesignTeal,
            _ => TileBrand::Kettu,
        }
    }
}

pub(crate) fn transport_label(transport: &str, t: Theme) -> &'static str {
    match transport {
        "http" => t.tr("Remote HTTP", "远程 HTTP"),
        "sse" => t.tr("Remote SSE", "远程 SSE"),
        "node-stdio" => t.tr("Local Node.js", "本机 Node.js"),
        _ => t.tr("Local stdio", "本机命令行"),
    }
}

pub(crate) fn plugin_state_pill(state: &str, t: Theme) -> (&'static str, PillTone) {
    match state {
        "ready" => (t.tr("Ready", "就绪"), PillTone::Ok),
        "needsSetup" => (t.tr("Needs setup", "需要配置"), PillTone::Warn),
        "error" => (t.tr("Error", "异常"), PillTone::Bad),
        _ => (t.tr("Off", "已关闭"), PillTone::Neutral),
    }
}

pub(crate) fn mcp_run_state_pill(
    run_state: &str,
    instances: usize,
    t: Theme,
) -> (String, PillTone) {
    match run_state {
        "running" => (
            if instances > 1 {
                if t.zh {
                    format!("运行中 ({instances})")
                } else {
                    format!("Running ({instances})")
                }
            } else {
                t.tr("Running", "运行中").to_owned()
            },
            PillTone::Ok,
        ),
        "starting" => (t.tr("Starting…", "启动中…").to_owned(), PillTone::Info),
        "needs-sign-in" => (t.tr("Needs sign-in", "需要登录").to_owned(), PillTone::Warn),
        "by-agent" => (
            t.tr("By agent", "由智能体运行").to_owned(),
            PillTone::Neutral,
        ),
        "error" => (t.tr("Error", "异常").to_owned(), PillTone::Bad),
        _ => (t.tr("Idle", "空闲").to_owned(), PillTone::Neutral),
    }
}

pub(crate) fn community_kind_label(kind: &str, t: Theme) -> &'static str {
    match kind {
        "agent-plugin" | "plugin" => t.tr("Plugin", "插件"),
        "skill" => t.tr("Skill", "技能"),
        "mcp-server" => "MCP",
        "workflow" => t.tr("Workflow", "工作流"),
        "theme" => t.tr("Theme", "主题"),
        _ => t.tr("Extension", "扩展"),
    }
}

pub(crate) fn community_matches_filter(kind: &str, filter: MarketKindFilter) -> bool {
    match filter {
        MarketKindFilter::All => true,
        MarketKindFilter::Plugins => kind == "agent-plugin" || kind == "plugin",
        MarketKindFilter::Skills => kind == "skill",
        MarketKindFilter::Mcp => kind == "mcp-server",
        MarketKindFilter::Workflows => kind == "workflow",
        MarketKindFilter::Themes => kind == "theme",
    }
}

fn contains_ci(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(needle)
}

#[derive(Clone)]
struct DiscoverCardData {
    id: String,
    tile: TileBrand,
    title: String,
    publisher: String,
    kind_label: &'static str,
    description: String,
    verified: bool,
    installed: bool,
    badge: Option<(String, PillTone)>,
    target: LiveDetailTarget,
}

impl Workbench {
    pub(super) fn render_live_marketplace_root(
        &mut self,
        width: f32,
        height: f32,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        self.ensure_live_market_loaded(cx);
        if self.is_remote_workspace() && self.live_market.manual_mcp.open {
            self.live_market.manual_mcp.close_and_clear();
        }

        if let Some(target) = self.live_market.active_detail.clone() {
            return self.render_live_market_detail(target, width, height, window, cx);
        }

        let t = self.theme;
        let query = self
            .catalog
            .inputs
            .market_search
            .as_ref()
            .map(|s| s.read(cx).value().to_string())
            .unwrap_or_default();

        let (col_w, cols, pad_top) = market_layout(width);
        let space = self.live_market.current_space();
        let scope_id = match space {
            MarketSpace::Discover => self.live_market.current_discover_kind() as usize,
            MarketSpace::Installed => self.live_market.current_installed_filter() as usize,
            MarketSpace::You => 0,
        };
        let key = SharedString::from(format!(
            "live-market-{space:?}-{scope_id}-{}-{}-{}",
            self.live_market.expanded_section.as_deref().unwrap_or(""),
            !query.trim().is_empty(),
            self.live_market.manual_mcp.open
        ));
        let scroll = window.use_keyed_state(key, cx, |_, _| gpui::ScrollHandle::new());
        let scroll = scroll.read(cx).clone();

        let page_head = self.render_live_market_head(cx);
        let bar = self
            .render_live_market_action_bar(col_w, &query, cx)
            .relative()
            .top((-scroll.offset().y - px(pad_top + 32. + 16.)).max(px(0.)))
            .bg(t.c("bg-app"))
            .block_mouse_except_scroll();

        let body = self.render_live_market_body(&query, cols, window, cx);

        let directory = col()
            .w(px(col_w))
            .mx_auto()
            .pt(px(pad_top))
            .pb(px(72.))
            .child(page_head)
            .child(div().flex().flex_col_reverse().child(body).child(bar));

        div()
            .relative()
            .w(px(width))
            .h(px(height))
            .bg(t.c("bg-app"))
            .child(
                div()
                    .id("live-market-scroll")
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
                    .child(div().w_full().pr(px(SCROLLBAR_WIDTH)).child(directory)),
            )
            .child(scrollbar("live-market-scrollbar", &scroll, t))
            .into_any_element()
    }

    fn render_live_market_head(&self, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let account_active = self.live_market.current_space() == MarketSpace::You;
        let page_title = t.tr("Marketplace", "市场");
        let loading =
            self.live_market.is_overview_loading() || self.live_market.any_remote_loading();
        let refresh_lbl = if loading {
            t.tr("Refreshing…", "刷新中…")
        } else {
            t.tr("Refresh", "刷新")
        };

        let account_lbl = self
            .live_account_label()
            .unwrap_or_else(|| t.tr("Account", "账号").to_owned());
        let signed_in = self.live_account_signed_in()
            || self
                .live_market
                .overview
                .as_ref()
                .is_some_and(|ov| ov.signed_in);

        let refresh_btn = market_button("live-mkt-refresh", refresh_lbl, Some("RefreshIcon"), t)
            .on_click(cx.listener(|this, _, _, cx| {
                this.request_live_market_overview(cx);
                this.refresh_native_themes(cx);
                this.request_live_market_discover(RemoteSource::All, true, cx);
                cx.notify();
            }));

        let account_chip = row()
            .id("live-mkt-account-chip")
            .role(gpui::Role::Button)
            .aria_label(account_lbl.clone())
            .h(px(32.))
            .pl(px(4.))
            .pr(px(10.))
            .gap(px(8.))
            .rounded(px(999.))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
            .when(account_active, |el| {
                el.bg(t.c("bg-hover"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
            })
            .when(!account_active, |el| el.hover(|s| s.bg(t.c("bg-hover"))))
            .on_click(cx.listener(|this, _, _, cx| {
                this.close_live_manual_mcp(cx);
                this.live_market.space = Some(MarketSpace::You);
                cx.notify();
            }))
            .child(
                row()
                    .w(px(24.))
                    .h(px(24.))
                    .rounded(px(999.))
                    .bg(if signed_in {
                        t.c("success-tint")
                    } else {
                        t.c("shell-chip")
                    })
                    .justify_center()
                    .child(icon(
                        "UserCircleIcon",
                        14.,
                        if signed_in {
                            t.c("success")
                        } else {
                            t.c("shell-muted")
                        },
                    )),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .line_height(px(20.))
                    .font_weight(text_medium(&account_lbl))
                    .text_color(t.c("shell-ink"))
                    .child(account_lbl),
            );

        row()
            .w_full()
            .min_h(px(32.))
            .flex_wrap()
            .justify_between()
            .gap(px(16.))
            .child(
                div()
                    .text_size(px(24.))
                    .line_height(px(32.))
                    .font_weight(text_medium(page_title))
                    .text_color(t.c("shell-strong"))
                    .child(page_title),
            )
            .child(row().gap(px(8.)).child(refresh_btn).child(account_chip))
    }

    fn render_live_market_action_bar(
        &self,
        col_w: f32,
        query: &str,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let space = self.live_market.current_space();
        let seg_discover = space == MarketSpace::Discover;
        let seg_installed = space == MarketSpace::Installed;
        let discover_lbl = t.tr("Discover", "发现");
        let installed_lbl = t.tr("Installed", "已安装");

        let switcher = row()
            .p(px(2.))
            .gap(px(2.))
            .rounded(px(8.))
            .bg(t.c("shell-chip"))
            .child(
                row()
                    .id("live-mkt-space-discover")
                    .role(gpui::Role::Tab)
                    .aria_label(discover_lbl)
                    .h(px(28.))
                    .px(px(14.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                    .when(seg_discover, |el| {
                        el.bg(t.c("shell-card"))
                            .border_1()
                            .border_color(t.c("segment-thumb-border"))
                            .shadow(thumb_shadow(t))
                    })
                    .when(!seg_discover, |el| {
                        el.hover(|s| s.text_color(t.c("shell-ink")))
                    })
                    .text_size(px(13.))
                    .line_height(px(20.))
                    .font_weight(text_medium(discover_lbl))
                    .text_color(if seg_discover {
                        t.c("shell-ink")
                    } else {
                        t.c("shell-muted")
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.close_live_manual_mcp(cx);
                        this.live_market.space = Some(MarketSpace::Discover);
                        cx.notify();
                    }))
                    .child(discover_lbl),
            )
            .child(
                row()
                    .id("live-mkt-space-installed")
                    .role(gpui::Role::Tab)
                    .aria_label(installed_lbl)
                    .h(px(28.))
                    .px(px(14.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                    .when(seg_installed, |el| {
                        el.bg(t.c("shell-card"))
                            .border_1()
                            .border_color(t.c("segment-thumb-border"))
                            .shadow(thumb_shadow(t))
                    })
                    .when(!seg_installed, |el| {
                        el.hover(|s| s.text_color(t.c("shell-ink")))
                    })
                    .text_size(px(13.))
                    .line_height(px(20.))
                    .font_weight(text_medium(installed_lbl))
                    .text_color(if seg_installed {
                        t.c("shell-ink")
                    } else {
                        t.c("shell-muted")
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.close_live_manual_mcp(cx);
                        this.live_market.space = Some(MarketSpace::Installed);
                        cx.notify();
                    }))
                    .child(installed_lbl),
            );

        let search_box = self.catalog.inputs.market_search.as_ref().map(|state| {
            kettu_input(state, Some("Search01Icon"), true, 28., t)
                .rounded(px(6.))
                .border_0()
                .shadow(catalog_card_shadow(t, false))
                .w(px(240.))
                .min_w_0()
                .when(col_w <= 520., |el| el.flex_1())
        });

        let trimmed = query.trim().to_owned();
        let kind = self.live_market.current_discover_kind();
        let searching_remote = self.live_market.is_search_loading();
        let search_btn = market_button(
            "live-mkt-search-submit",
            if searching_remote {
                t.tr("Searching…", "搜索中…")
            } else {
                t.tr("Search", "搜索")
            },
            Some("Search01Icon"),
            t,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            let q = this
                .catalog
                .inputs
                .market_search
                .as_ref()
                .map(|s| s.read(cx).value().to_string())
                .unwrap_or_else(|| trimmed.clone());
            this.close_live_manual_mcp(cx);
            this.live_market.space = Some(MarketSpace::Discover);
            this.request_live_market_search(q, kind, cx);
        }));

        let manual_mcp_btn = self.can_use_live_manual_mcp().then(|| {
            let open = self.live_market.manual_mcp.open;
            market_button(
                "live-mkt-manual-mcp-toggle",
                t.tr("Manual MCP", "手动 MCP"),
                Some(if open {
                    "Cancel01Icon"
                } else {
                    "PlugSocketIcon"
                }),
                t,
            )
            .when(open, |el| el.bg(t.c("bg-hover")))
            .on_click(cx.listener(|this, _, _, cx| {
                if this.live_market.manual_mcp.open {
                    this.close_live_manual_mcp(cx);
                } else {
                    this.open_live_manual_mcp(cx);
                }
            }))
        });

        row()
            .w_full()
            .min_h(px(52.))
            .mt(px(16.))
            .pt(px(8.))
            .pb(px(12.))
            .justify_between()
            .flex_wrap()
            .gap(px(12.))
            .child(switcher)
            .when(space != MarketSpace::You, |el| {
                el.child(
                    row()
                        .gap(px(8.))
                        .flex_wrap()
                        .min_w_0()
                        .max_w(px(col_w))
                        .when(col_w <= 520., |el| el.w_full().justify_between())
                        .when_some(search_box, |r, sb| r.child(sb))
                        .child(search_btn)
                        .when_some(manual_mcp_btn, |r, btn| r.child(btn)),
                )
            })
    }

    fn render_live_market_body(
        &mut self,
        query: &str,
        cols: usize,
        _window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let host_error = self.live.as_ref().and_then(|l| l.error.as_deref());
        let disconnected = self.host.as_ref().is_some_and(|h| h.disconnected());
        let ready = self.services_ready();

        if let Some(reason) = host_error
            && self.live_market.overview.is_none()
        {
            return self.render_live_market_notice(
                t.tr("Local services unavailable", "本机服务不可用"),
                host_live::label(reason, t),
                Some(("live-mkt-reconnect", t.tr("Reconnect", "重新连接"), true)),
                cx,
            );
        }

        if disconnected && self.live_market.overview.is_none() {
            return self.render_live_market_notice(
                t.tr("Host disconnected", "主机已断开"),
                t.tr(
                    "Reconnect to read installed plugins, skills and MCP servers.",
                    "请重新连接以读取已安装的插件、技能与 MCP 服务器。",
                ),
                Some(("live-mkt-reconnect-dc", t.tr("Reconnect", "重新连接"), true)),
                cx,
            );
        }

        if (!ready || self.live_market.is_overview_loading()) && self.live_market.overview.is_none()
        {
            return render_live_loading_cards(cols, t);
        }

        if let Some(code) = self.live_market.overview_error.clone()
            && self.live_market.overview.is_none()
        {
            return self.render_live_market_notice(
                t.tr("Could not load Marketplace", "无法载入市场数据"),
                market_error_label(&code, t),
                Some(("live-mkt-retry-init", t.tr("Retry", "重试"), false)),
                cx,
            );
        }

        let Some(overview) = self.live_market.overview.clone() else {
            return render_live_loading_cards(cols, t);
        };

        let mut stack = col().w_full().gap(px(12.));
        if let Some(code) = self.live_market.overview_error.clone() {
            stack = stack.child(self.render_live_market_notice(
                t.tr("Local refresh failed", "本地状态刷新失败"),
                market_error_label(&code, t),
                Some(("live-mkt-retry-top", t.tr("Retry", "重试"), false)),
                cx,
            ));
        }

        if self.can_use_live_manual_mcp() && self.live_market.manual_mcp.open {
            stack = stack.child(self.render_live_manual_mcp_panel(cx));
        }

        let space_view = match self.live_market.current_space() {
            MarketSpace::Discover => self.render_live_market_discover(&overview, query, cols, cx),
            MarketSpace::Installed => {
                self.ensure_extension_status(cx);
                self.render_live_market_installed(&overview, query, cx)
            }
            MarketSpace::You => self.render_live_market_account_space(&overview, cx),
        };
        stack.child(space_view)
    }

    fn render_live_market_notice(
        &self,
        title: &'static str,
        message: &'static str,
        action: Option<(&'static str, &'static str, bool)>,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        card_surface(t)
            .mt(px(12.))
            .p(px(16.))
            .gap(px(10.))
            .border_color(t.c("border-default"))
            .child(
                row()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(12.))
                    .child(
                        col()
                            .flex_1()
                            .min_w(px(200.))
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(text_medium(title))
                                    .text_color(t.c("shell-ink"))
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .line_height(px(18.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(message),
                            ),
                    )
                    .when_some(action, |el, (btn_id, label, reconnect)| {
                        el.child(
                            button_base(
                                btn_id,
                                label,
                                Some("RefreshIcon"),
                                BtnVariant::Primary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    if reconnect {
                                        this.retry_live(this.active, window, cx);
                                    } else {
                                        this.request_live_market_overview(cx);
                                        cx.notify();
                                    }
                                },
                            )),
                        )
                    }),
            )
    }

    fn render_market_remote_banner(
        &self,
        overview: &MarketOverview,
        filter: MarketKindFilter,
        cx: &mut gpui::Context<Self>,
    ) -> Option<Div> {
        let t = self.theme;
        let show_catalog = matches!(filter, MarketKindFilter::All | MarketKindFilter::Mcp);
        let show_skills = matches!(filter, MarketKindFilter::All | MarketKindFilter::Skills);
        let show_community = overview.cloud_enabled;

        let mut rows_out: Vec<Div> = Vec::new();

        if show_catalog {
            match overview.remote.catalog {
                RemoteSourceState::Loading => rows_out.push(remote_loading_row(
                    t.tr(
                        "Loading MCP registry catalog… Local installed management is ready.",
                        "正在异步加载 MCP 目录… 本机已安装管理可立即使用。",
                    ),
                    t,
                )),
                RemoteSourceState::Error => rows_out.push(self.render_market_remote_retry_row(
                    "retry-remote-catalog",
                    t.tr(
                        "Could not reach the MCP registry. Local plugins and MCP status stay available.",
                        "无法连接 MCP 目录服务，本机插件与 MCP 管理不受影响。",
                    ),
                    RemoteSource::Catalog,
                    cx,
                )),
                _ if overview.catalog.has_error => rows_out.push(self.render_market_remote_retry_row(
                    "retry-remote-catalog-stale",
                    t.tr(
                        "Showing cached MCP catalog; the last refresh failed.",
                        "当前显示已缓存的 MCP 目录，上次远端刷新失败。",
                    ),
                    RemoteSource::Catalog,
                    cx,
                )),
                _ => {}
            }
        }

        if show_skills {
            match overview.remote.skills {
                RemoteSourceState::Loading => rows_out.push(remote_loading_row(
                    t.tr(
                        "Loading skill repositories… Built-in skills are already available under Installed.",
                        "正在异步加载技能仓库… 内置技能可在「已安装」中立即查看。",
                    ),
                    t,
                )),
                RemoteSourceState::Error => rows_out.push(self.render_market_remote_retry_row(
                    "retry-remote-skills",
                    t.tr(
                        "Could not refresh skill repositories.",
                        "无法刷新远端技能仓库。",
                    ),
                    RemoteSource::Skills,
                    cx,
                )),
                _ if overview.skills.has_error => rows_out.push(self.render_market_remote_retry_row(
                    "retry-remote-skills-stale",
                    t.tr(
                        "Some skill repositories failed to update; showing cached copies.",
                        "部分技能仓库更新失败，当前显示本地缓存副本。",
                    ),
                    RemoteSource::Skills,
                    cx,
                )),
                _ => {}
            }
        }

        if show_community {
            match overview.remote.community {
                RemoteSourceState::Loading => rows_out.push(remote_loading_row(
                    t.tr(
                        "Loading Kettu Marketplace directory…",
                        "正在加载 Kettu 社区市场目录…",
                    ),
                    t,
                )),
                RemoteSourceState::Error => rows_out.push(self.render_market_remote_retry_row(
                    "retry-remote-community",
                    t.tr(
                        "Could not reach Kettu Marketplace cloud directory.",
                        "无法连接 Kettu 云端市场目录。",
                    ),
                    RemoteSource::Community,
                    cx,
                )),
                _ => {}
            }
        }

        if rows_out.is_empty() {
            None
        } else {
            Some(col().w_full().mt(px(8.)).gap(px(8.)).children(rows_out))
        }
    }

    fn render_market_remote_retry_row(
        &self,
        id: &'static str,
        msg: &'static str,
        source: RemoteSource,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        row()
            .w_full()
            .justify_between()
            .flex_wrap()
            .gap(px(10.))
            .px(px(12.))
            .py(px(9.))
            .rounded(px(9.))
            .bg(t.c("settings-warn-bg"))
            .child(
                row()
                    .flex_1()
                    .min_w(px(180.))
                    .gap(px(8.))
                    .child(icon("InformationCircleIcon", 15., t.c("settings-warn-ink")))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.5))
                            .line_height(px(18.))
                            .text_color(t.c("settings-warn-ink"))
                            .child(msg),
                    ),
            )
            .child(
                market_button(id, t.tr("Retry", "重试"), Some("RefreshIcon"), t).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.request_live_market_discover(source, true, cx);
                    }),
                ),
            )
    }

    fn render_live_market_discover(
        &self,
        overview: &MarketOverview,
        query: &str,
        cols: usize,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let kind_filter = self.live_market.current_discover_kind();
        let needle = query.trim().to_lowercase();
        let is_searching = !needle.is_empty();

        let installed_mcp_ids: HashSet<&str> = overview
            .mcp
            .servers
            .iter()
            .map(|s| s.server_id.as_str())
            .collect();
        let installed_plugin_origins: HashSet<&str> = overview
            .plugins
            .installed
            .iter()
            .filter_map(|p| p.origin.as_deref())
            .collect();

        // Collect deduplicated real catalog servers.
        let mut seen_mcp = HashSet::new();
        let mut all_mcp: Vec<&LiveCatalogServer> = Vec::new();
        for section in &overview.catalog.sections {
            for item in &section.items {
                if seen_mcp.insert(item.id.as_str()) {
                    all_mcp.push(item);
                }
            }
        }
        let all_skills: Vec<&LiveCatalogSkill> = overview.skills.catalog.iter().collect();
        let all_community: Vec<&LiveCommunityItem> = overview.community.items.iter().collect();

        let count_for_filter = |f: MarketKindFilter| -> usize {
            let mcp_cnt = if matches!(f, MarketKindFilter::All | MarketKindFilter::Mcp) {
                all_mcp
                    .iter()
                    .filter(|s| {
                        needle.is_empty()
                            || contains_ci(&s.title, &needle)
                            || contains_ci(&s.id, &needle)
                            || contains_ci(&s.publisher, &needle)
                            || contains_ci(&s.description, &needle)
                    })
                    .count()
            } else {
                0
            };
            let skill_cnt = if matches!(f, MarketKindFilter::All | MarketKindFilter::Skills) {
                all_skills
                    .iter()
                    .filter(|s| {
                        needle.is_empty()
                            || contains_ci(&s.title, &needle)
                            || contains_ci(&s.name, &needle)
                            || contains_ci(&s.publisher, &needle)
                            || contains_ci(&s.description, &needle)
                    })
                    .count()
            } else {
                0
            };
            let comm_cnt = all_community
                .iter()
                .filter(|c| {
                    community_matches_filter(&c.kind, f)
                        && (needle.is_empty()
                            || contains_ci(&c.name, &needle)
                            || contains_ci(&c.slug, &needle)
                            || contains_ci(&c.handle, &needle)
                            || contains_ci(&c.description, &needle))
                })
                .count();
            mcp_cnt + skill_cnt + comm_cnt
        };

        let chips_row = row()
            .flex_wrap()
            .gap(px(6.))
            .mt(px(4.))
            .mb(px(6.))
            .children(MarketKindFilter::ALL.into_iter().map(|f| {
                let active = kind_filter == f;
                let cnt = count_for_filter(f);
                let lbl = f.label(t);
                row()
                    .id(("live-mkt-discover-chip", f as usize))
                    .role(gpui::Role::Button)
                    .aria_label(lbl)
                    .h(px(26.))
                    .px(px(10.))
                    .gap(px(6.))
                    .rounded(px(999.))
                    .text_size(px(13.))
                    .line_height(px(20.))
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                    .map(|el| {
                        if active {
                            el.bg(t.c("shell-ink")).text_color(t.c("bg-app"))
                        } else {
                            el.text_color(t.c("shell-muted"))
                                .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("shell-ink")))
                        }
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.live_market.current_discover_kind() != f {
                            this.close_live_manual_mcp(cx);
                        }
                        this.live_market.discover_kind = Some(f);
                        this.live_market.expanded_section = None;
                        cx.notify();
                    }))
                    .child(lbl)
                    .when(cnt > 0 || is_searching, |el| {
                        el.child(
                            div()
                                .text_size(px(11.5))
                                .opacity(0.75)
                                .child(cnt.to_string()),
                        )
                    })
            }));

        let mut container = col().w_full().child(chips_row);

        if let Some(banner) = self.render_market_remote_banner(overview, kind_filter, cx) {
            container = container.child(banner);
        }

        // Dedicated live Workflows library entry (never falls back to demo workflows).
        if kind_filter == MarketKindFilter::Workflows && !is_searching {
            container = container.child(render_workflows_entry_slot(
                "live-mkt-open-workflows-discover",
                overview
                    .plugins
                    .installed
                    .iter()
                    .map(|p| p.workflows_count)
                    .sum(),
                t,
                cx,
            ));
        }

        // Prominent local-only Manual MCP entry on the Discover > MCP page.
        if kind_filter == MarketKindFilter::Mcp
            && !is_searching
            && self.can_use_live_manual_mcp()
            && !self.live_market.manual_mcp.open
        {
            container = container.child(div().mt(px(8.)).child(
                self.render_live_manual_mcp_entry_slot("live-mkt-open-manual-mcp-discover", cx),
            ));
        }

        if is_searching {
            return container.child(self.render_live_market_search_results(
                overview,
                &all_mcp,
                &all_skills,
                &all_community,
                &installed_mcp_ids,
                &installed_plugin_origins,
                query,
                &needle,
                kind_filter,
                cols,
                cx,
            ));
        }

        let mut sections: Vec<(
            String,
            &'static str,
            Option<&'static str>,
            Vec<DiscoverCardData>,
        )> = Vec::new();

        if kind_filter == MarketKindFilter::All {
            if let Some(featured_sec) = overview
                .catalog
                .sections
                .iter()
                .find(|s| s.id == "featured")
            {
                let cards: Vec<DiscoverCardData> = featured_sec
                    .items
                    .iter()
                    .take(FEATURED_COUNT)
                    .map(|s| catalog_server_card(s, installed_mcp_ids.contains(s.id.as_str()), t))
                    .collect();
                if !cards.is_empty() {
                    sections.push((
                        "featured".to_owned(),
                        t.tr("Featured", "精选"),
                        Some(t.tr("From the MCP Registry", "来自 MCP 官方目录")),
                        cards,
                    ));
                }
            }

            let mcp_cards: Vec<DiscoverCardData> = all_mcp
                .iter()
                .map(|s| catalog_server_card(s, installed_mcp_ids.contains(s.id.as_str()), t))
                .collect();
            if !mcp_cards.is_empty() {
                sections.push((
                    "mcp".to_owned(),
                    t.tr("MCP servers", "MCP 服务器"),
                    None,
                    mcp_cards,
                ));
            }

            let skill_cards: Vec<DiscoverCardData> = all_skills
                .iter()
                .map(|s| catalog_skill_card(s, t))
                .collect();
            if !skill_cards.is_empty() {
                sections.push((
                    "skills".to_owned(),
                    t.tr("Skills", "技能"),
                    None,
                    skill_cards,
                ));
            }

            let comm_cards: Vec<DiscoverCardData> = all_community
                .iter()
                .map(|c| {
                    let origin = format!("@{}/{}", c.handle, c.slug);
                    community_card(c, installed_plugin_origins.contains(origin.as_str()), t)
                })
                .collect();
            if !comm_cards.is_empty() {
                sections.push((
                    "community".to_owned(),
                    t.tr("Community", "社区市场"),
                    None,
                    comm_cards,
                ));
            }
        } else {
            let mut filtered_cards: Vec<DiscoverCardData> = Vec::new();
            if kind_filter == MarketKindFilter::Mcp {
                filtered_cards.extend(
                    all_mcp.iter().map(|s| {
                        catalog_server_card(s, installed_mcp_ids.contains(s.id.as_str()), t)
                    }),
                );
            }
            if kind_filter == MarketKindFilter::Skills {
                filtered_cards.extend(all_skills.iter().map(|s| catalog_skill_card(s, t)));
            }
            filtered_cards.extend(
                all_community
                    .iter()
                    .filter(|c| community_matches_filter(&c.kind, kind_filter))
                    .map(|c| {
                        let origin = format!("@{}/{}", c.handle, c.slug);
                        community_card(c, installed_plugin_origins.contains(origin.as_str()), t)
                    }),
            );
            if !filtered_cards.is_empty() {
                sections.push((
                    format!("kind-{kind_filter:?}"),
                    kind_filter.label(t),
                    None,
                    filtered_cards,
                ));
            }
        }

        if sections.is_empty() {
            let loading_this = match kind_filter {
                MarketKindFilter::Mcp => overview.remote.catalog == RemoteSourceState::Loading,
                MarketKindFilter::Skills => overview.remote.skills == RemoteSourceState::Loading,
                MarketKindFilter::All => {
                    overview.remote.catalog == RemoteSourceState::Loading
                        || overview.remote.skills == RemoteSourceState::Loading
                        || overview.remote.community == RemoteSourceState::Loading
                }
                _ => overview.remote.community == RemoteSourceState::Loading,
            };
            if loading_this {
                return container.child(render_live_loading_cards(cols, t));
            }
            return container.child(self.render_live_market_discover_empty(
                overview,
                kind_filter,
                cx,
            ));
        }

        let expanded = self.live_market.expanded_section.as_deref();
        if expanded.is_some() {
            container = container.child(
                row().mt(px(12.)).child(
                    button_base(
                        "live-mkt-sec-back",
                        t.tr("Discover", "发现"),
                        Some("ArrowLeft01Icon"),
                        BtnVariant::Ghost,
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_market.expanded_section = None;
                        cx.notify();
                    })),
                ),
            );
        }

        for (idx, (sec_id, title, subtitle, cards)) in sections.into_iter().enumerate() {
            if let Some(exp) = expanded
                && exp != sec_id
            {
                continue;
            }
            let total = cards.len();
            let is_expanded = expanded == Some(sec_id.as_str());
            let show_more = kind_filter == MarketKindFilter::All
                && !is_expanded
                && sec_id != "featured"
                && total > FEATURED_COUNT;
            let visible = if show_more {
                &cards[..FEATURED_COUNT]
            } else {
                &cards[..]
            };
            let sec_id_click = sec_id.clone();

            let head = row()
                .w_full()
                .mb(px(12.))
                .justify_between()
                .child(
                    col()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            row()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .text_size(px(15.))
                                        .line_height(px(20.))
                                        .font_weight(text_medium(title))
                                        .text_color(t.c("shell-ink"))
                                        .child(title),
                                )
                                .when(sec_id != "featured", |el| {
                                    el.child(
                                        div()
                                            .text_size(px(13.))
                                            .line_height(px(20.))
                                            .text_color(t.c("shell-faint"))
                                            .child(total.to_string()),
                                    )
                                }),
                        )
                        .when_some(subtitle, |el, sub| {
                            el.child(
                                div()
                                    .text_size(px(13.))
                                    .line_height(px(19.))
                                    .text_color(t.c("shell-muted"))
                                    .child(sub),
                            )
                        }),
                )
                .when(show_more, |el| {
                    let lbl = t.tr("See all", "查看全部");
                    el.child(
                        row()
                            .id(SharedString::from(format!("live-sec-more-{sec_id}")))
                            .role(gpui::Role::Button)
                            .aria_label(lbl)
                            .gap(px(2.))
                            .px(px(4.))
                            .py(px(2.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                            .text_size(px(13.))
                            .text_color(t.c("shell-muted"))
                            .hover(|s| s.text_color(t.c("shell-ink")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.live_market.expanded_section = Some(sec_id_click.clone());
                                cx.notify();
                            }))
                            .child(lbl)
                            .child(icon("ArrowRight01Icon", 13., t.c("shell-muted"))),
                    )
                });

            container = container.child(
                col()
                    .mt(px(if is_expanded || idx == 0 { 12. } else { 26. }))
                    .child(head)
                    .child(self.render_market_card_grid(visible, cols, cx)),
            );
        }

        container
    }

    #[allow(clippy::too_many_arguments)]
    fn render_live_market_search_results(
        &self,
        overview: &MarketOverview,
        all_mcp: &[&LiveCatalogServer],
        all_skills: &[&LiveCatalogSkill],
        all_community: &[&LiveCommunityItem],
        installed_mcp_ids: &HashSet<&str>,
        installed_plugin_origins: &HashSet<&str>,
        raw_query: &str,
        needle: &str,
        kind_filter: MarketKindFilter,
        cols: usize,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mut cards: Vec<DiscoverCardData> = Vec::new();
        let mut seen = HashSet::new();

        if matches!(kind_filter, MarketKindFilter::All | MarketKindFilter::Mcp) {
            for s in all_mcp {
                if (contains_ci(&s.title, needle)
                    || contains_ci(&s.id, needle)
                    || contains_ci(&s.publisher, needle)
                    || contains_ci(&s.description, needle))
                    && seen.insert(format!("mcp:{}", s.id))
                {
                    cards.push(catalog_server_card(
                        s,
                        installed_mcp_ids.contains(s.id.as_str()),
                        t,
                    ));
                }
            }
        }
        if matches!(
            kind_filter,
            MarketKindFilter::All | MarketKindFilter::Skills
        ) {
            for s in all_skills {
                if (contains_ci(&s.title, needle)
                    || contains_ci(&s.name, needle)
                    || contains_ci(&s.publisher, needle)
                    || contains_ci(&s.description, needle))
                    && seen.insert(format!("skill:{}", s.id))
                {
                    cards.push(catalog_skill_card(s, t));
                }
            }
        }
        for c in all_community {
            if community_matches_filter(&c.kind, kind_filter)
                && (contains_ci(&c.name, needle)
                    || contains_ci(&c.slug, needle)
                    || contains_ci(&c.handle, needle)
                    || contains_ci(&c.description, needle))
                && seen.insert(format!("comm:{}", c.id))
            {
                let origin = format!("@{}/{}", c.handle, c.slug);
                cards.push(community_card(
                    c,
                    installed_plugin_origins.contains(origin.as_str()),
                    t,
                ));
            }
        }

        // Merge explicit remote search results when matching the current query.
        if let Some(sr) = &self.live_market.search_result
            && sr.query.eq_ignore_ascii_case(raw_query.trim())
        {
            if matches!(kind_filter, MarketKindFilter::All | MarketKindFilter::Mcp) {
                for s in &sr.mcp {
                    if seen.insert(format!("mcp:{}", s.id)) {
                        cards.push(catalog_server_card(
                            s,
                            installed_mcp_ids.contains(s.id.as_str()),
                            t,
                        ));
                    }
                }
            }
            for c in &sr.community {
                if community_matches_filter(&c.kind, kind_filter)
                    && seen.insert(format!("comm:{}", c.id))
                {
                    let origin = format!("@{}/{}", c.handle, c.slug);
                    cards.push(community_card(
                        c,
                        installed_plugin_origins.contains(origin.as_str()),
                        t,
                    ));
                }
            }
        }

        let mut out = col().w_full().mt(px(10.)).gap(px(12.));
        let trimmed = raw_query.trim().to_owned();
        let already_remote = self
            .live_market
            .last_searched_query
            .eq_ignore_ascii_case(&trimmed);

        if self.live_market.is_search_loading() {
            out = out.child(remote_loading_row(
                t.tr(
                    "Searching remote Marketplace registry…",
                    "正在搜索远端市场目录…",
                ),
                t,
            ));
        } else if let Some(code) = self.live_market.search_error.clone() {
            let q_retry = trimmed.clone();
            out = out.child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(10.))
                    .px(px(12.))
                    .py(px(9.))
                    .rounded(px(9.))
                    .bg(t.c("settings-warn-bg"))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.5))
                            .text_color(t.c("settings-warn-ink"))
                            .child(market_error_label(&code, t)),
                    )
                    .child(
                        market_button(
                            "live-search-retry",
                            t.tr("Retry", "重试"),
                            Some("RefreshIcon"),
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request_live_market_search(q_retry.clone(), kind_filter, cx);
                        })),
                    ),
            );
        } else if !already_remote {
            let q_go = trimmed.clone();
            out = out.child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(10.))
                    .px(px(12.))
                    .py(px(9.))
                    .rounded(px(9.))
                    .bg(t.c("bg-subtle"))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-muted"))
                            .child(if overview.cloud_enabled {
                                t.tr(
                                    "Showing local catalog matches. Query the remote MCP registry and Kettu Marketplace for more.",
                                    "当前显示已加载目录匹配项，可点击搜索远端 MCP 与社区目录。",
                                )
                            } else {
                                t.tr(
                                    "Showing local catalog matches. Query the remote MCP registry for more.",
                                    "当前显示已加载目录匹配项，可点击搜索远端 MCP 目录。",
                                )
                            }),
                    )
                    .child(
                        market_button(
                            "live-search-remote",
                            t.tr("Search registry", "搜索远端目录"),
                            Some("Search01Icon"),
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request_live_market_search(q_go.clone(), kind_filter, cx);
                        })),
                    ),
            );
        } else if let Some(sr) = &self.live_market.search_result
            && (sr.mcp_has_error || sr.community_has_error)
        {
            let q_retry = trimmed.clone();
            out = out.child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(10.))
                    .px(px(12.))
                    .py(px(9.))
                    .rounded(px(9.))
                    .bg(t.c("settings-warn-bg"))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.5))
                            .text_color(t.c("settings-warn-ink"))
                            .child(t.tr(
                                "Some remote search sources did not respond.",
                                "部分远端搜索源未响应。",
                            )),
                    )
                    .child(
                        market_button(
                            "live-search-partial-retry",
                            t.tr("Retry", "重试"),
                            Some("RefreshIcon"),
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request_live_market_search(q_retry.clone(), kind_filter, cx);
                        })),
                    ),
            );
        }

        if cards.is_empty() {
            let empty_title = t.tr("Nothing found", "没有找到结果");
            let empty_sub = if t.zh {
                format!("没有条目匹配“{}”。", raw_query.trim())
            } else {
                format!("Nothing matches “{}”.", raw_query.trim())
            };
            out = out.child(
                col()
                    .items_center()
                    .py(px(36.))
                    .px(px(24.))
                    .gap(px(6.))
                    .child(icon("Search01Icon", 22., t.c("shell-faint")))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(text_medium(empty_title))
                            .text_color(t.c("shell-ink"))
                            .child(empty_title),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(t.c("shell-muted"))
                            .child(empty_sub),
                    ),
            );
        } else {
            out = out.child(self.render_market_card_grid(&cards, cols, cx));
        }

        out
    }

    fn render_live_market_discover_empty(
        &self,
        overview: &MarketOverview,
        filter: MarketKindFilter,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let title = match filter {
            MarketKindFilter::Plugins => t.tr("No community plugins loaded", "暂无社区插件"),
            MarketKindFilter::Skills => t.tr("No catalog skills loaded", "暂无目录技能"),
            MarketKindFilter::Mcp => t.tr("No MCP servers loaded", "暂无 MCP 目录条目"),
            MarketKindFilter::Workflows => t.tr("No community workflows loaded", "暂无社区工作流"),
            MarketKindFilter::Themes => t.tr("No community themes loaded", "暂无社区主题"),
            MarketKindFilter::All => t.tr("No catalog items loaded yet", "暂未加载到目录内容"),
        };
        let detail = if !overview.cloud_enabled
            && matches!(
                filter,
                MarketKindFilter::Plugins | MarketKindFilter::Workflows | MarketKindFilter::Themes
            ) {
            t.tr(
                "Kettu cloud is turned off. Installed plugins, built-in skills and MCP servers remain available under Installed.",
                "Kettu 云服务当前已关闭。你可以在「已安装」中管理本机插件、内置技能与 MCP 服务器。",
            )
        } else {
            t.tr(
                "Refresh to fetch the latest directory, or switch to Installed to manage local extensions.",
                "点击刷新拉取最新目录，或切换到「已安装」管理本机扩展。",
            )
        };
        let source = match filter {
            MarketKindFilter::Mcp => RemoteSource::Catalog,
            MarketKindFilter::Skills => RemoteSource::Skills,
            MarketKindFilter::All => RemoteSource::All,
            _ => RemoteSource::Community,
        };

        card_surface(t)
            .mt(px(12.))
            .items_center()
            .py(px(36.))
            .px(px(24.))
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(text_medium(title))
                    .text_color(t.c("shell-ink"))
                    .child(title),
            )
            .child(
                div()
                    .max_w(px(420.))
                    .text_center()
                    .text_size(px(13.))
                    .line_height(px(19.))
                    .text_color(t.c("shell-muted"))
                    .child(detail),
            )
            .child(
                row()
                    .mt(px(4.))
                    .gap(px(8.))
                    .child(
                        market_button(
                            "live-empty-refresh",
                            t.tr("Refresh", "刷新"),
                            Some("RefreshIcon"),
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request_live_market_discover(source, true, cx);
                        })),
                    )
                    .child(
                        button_base(
                            "live-empty-installed",
                            t.tr("View Installed", "查看已安装"),
                            None,
                            BtnVariant::Primary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.space = Some(MarketSpace::Installed);
                            cx.notify();
                        })),
                    ),
            )
    }

    fn render_market_card_grid(
        &self,
        items: &[DiscoverCardData],
        cols: usize,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let mut grid = col().w_full().gap(px(12.));
        for chunk in items.chunks(cols) {
            let mut line = row().w_full().items_stretch().gap(px(12.));
            for item in chunk {
                line = line.child(self.render_live_market_discover_card(item, cx));
            }
            for _ in chunk.len()..cols {
                line = line.child(div().flex_1().min_w_0().px(px(CARD_INSET)));
            }
            grid = grid.child(line);
        }
        grid
    }

    fn render_live_market_discover_card(
        &self,
        item: &DiscoverCardData,
        cx: &mut gpui::Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let target = item.target.clone();
        let badge = item.badge.clone();

        let status_el: AnyElement = if item.installed {
            row()
                .h(px(24.))
                .px(px(4.))
                .gap(px(4.))
                .text_size(px(12.5))
                .text_color(t.c("shell-muted"))
                .whitespace_nowrap()
                .child(icon("Tick02Icon", 13., t.c("success")))
                .child(t.tr("Installed", "已安装"))
                .into_any_element()
        } else if let Some((label, tone)) = badge {
            status_pill(t, label, tone).into_any_element()
        } else {
            row()
                .h(px(24.))
                .px(px(4.))
                .child(icon("ArrowRight01Icon", 14., t.c("shell-faint")))
                .into_any_element()
        };

        col()
            .id(SharedString::from(format!("live-mkt-card-{}", item.id)))
            .role(gpui::Role::Button)
            .aria_label(item.title.clone())
            .flex_1()
            .min_w_0()
            .p(px(CARD_INSET))
            .pb(px(16.))
            .gap(px(10.))
            .rounded(px(14.))
            .bg(t.c("shell-card"))
            .shadow(catalog_card_shadow(t, false))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
            .hover(move |s| s.shadow(catalog_card_shadow(t, true)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_live_market_detail(target.clone(), cx);
            }))
            .child(
                row()
                    .w_full()
                    .gap(px(12.))
                    .min_w_0()
                    .child(item_tile(item.tile, false, t))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                row()
                                    .min_w_0()
                                    .gap(px(4.))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(14.))
                                            .line_height(px(20.))
                                            .font_weight(text_medium(&item.title))
                                            .text_color(t.c("shell-ink"))
                                            .child(item.title.clone()),
                                    )
                                    .when(item.verified, |el| el.child(verified_badge(t))),
                            )
                            .child(
                                row()
                                    .min_w_0()
                                    .gap(px(4.))
                                    .text_size(px(12.))
                                    .line_height(px(18.))
                                    .text_color(t.c("shell-muted"))
                                    .child(div().truncate().child(item.publisher.clone()))
                                    .child(div().text_color(t.c("shell-faint")).child("·"))
                                    .child(div().flex_none().child(item.kind_label)),
                            ),
                    )
                    .child(div().flex_none().child(status_el)),
            )
            .child(
                div()
                    .overflow_hidden()
                    .text_ellipsis()
                    .line_clamp(2)
                    .text_size(px(13.))
                    .line_height(px(19.))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(t.c("shell-text"))
                    .child(if item.description.is_empty() {
                        t.tr("No description provided.", "暂无简介。").to_owned()
                    } else {
                        item.description.clone()
                    }),
            )
    }

    fn render_live_market_installed(
        &self,
        overview: &MarketOverview,
        query: &str,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let filter = self.live_market.current_installed_filter();
        let needle = query.trim().to_lowercase();

        let plugins_count = overview.plugins.installed.len() + overview.plugins.own.len();
        let skills_count = overview.skills.builtin.len()
            + overview.skills.own.len()
            + self.installed_skill_count();
        let mcp_count = overview.mcp.servers.len() + usize::from(overview.mcp.builtin.is_some());
        let plugin_workflows: usize = overview
            .plugins
            .installed
            .iter()
            .map(|p| p.workflows_count)
            .sum();
        let workflows_count = self.installed_workflow_count().unwrap_or(plugin_workflows);
        let themes_count = if self.is_remote_workspace() {
            overview
                .plugins
                .installed
                .iter()
                .map(|p| p.themes_count)
                .sum()
        } else {
            self.installed_theme_count()
        };

        let count_for = |f: InstalledFilter| -> usize {
            match f {
                InstalledFilter::All => {
                    plugins_count + skills_count + mcp_count + workflows_count + themes_count
                }
                InstalledFilter::Plugins => plugins_count,
                InstalledFilter::Skills => skills_count,
                InstalledFilter::Mcp => mcp_count,
                InstalledFilter::Workflows => workflows_count,
                InstalledFilter::Themes => themes_count,
            }
        };

        let chips_row = row()
            .flex_wrap()
            .gap(px(6.))
            .mt(px(4.))
            .mb(px(6.))
            .children(InstalledFilter::ALL.into_iter().map(|f| {
                let active = filter == f;
                let cnt = count_for(f);
                let lbl = f.label(t);
                row()
                    .id(("live-mkt-inst-chip", f as usize))
                    .role(gpui::Role::Button)
                    .aria_label(lbl)
                    .h(px(26.))
                    .px(px(10.))
                    .gap(px(6.))
                    .rounded(px(999.))
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                    .map(|el| {
                        if active {
                            el.bg(t.c("shell-ink")).text_color(t.c("bg-app"))
                        } else {
                            el.text_color(t.c("shell-muted"))
                                .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("shell-ink")))
                        }
                    })
                    .text_size(px(13.))
                    .line_height(px(20.))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.live_market.current_installed_filter() != f {
                            this.close_live_manual_mcp(cx);
                        }
                        this.live_market.installed_filter = Some(f);
                        if f == InstalledFilter::Themes {
                            this.show_theme_library(cx);
                        }
                        cx.notify();
                    }))
                    .child(lbl)
                    .child(
                        div()
                            .text_size(px(11.5))
                            .opacity(0.75)
                            .child(cnt.to_string()),
                    )
                    .when(!self.is_remote_workspace(), |el| {
                        el.children(self.live_settings.system.extensions.indicator(f, t))
                    })
            }));

        let mut body = col().w_full().gap(px(18.)).child(chips_row);
        if !self.is_remote_workspace() && filter == InstalledFilter::All && needle.is_empty() {
            body = body.child(self.render_extension_summary(false, cx));
        }
        let mut rendered_any = false;

        if filter == InstalledFilter::Themes && !self.is_remote_workspace() {
            return body.child(self.render_installed_themes(&needle, false, cx));
        }

        // 1. Installed Kettu Plugins (with real enable/disable toggle)
        if filter == InstalledFilter::All || filter == InstalledFilter::Plugins {
            let matching_plugins: Vec<&LiveInstalledPlugin> = overview
                .plugins
                .installed
                .iter()
                .filter(|p| {
                    needle.is_empty()
                        || contains_ci(&p.title, &needle)
                        || contains_ci(&p.name, &needle)
                        || contains_ci(&p.description, &needle)
                })
                .collect();

            if overview.plugins.has_error {
                rendered_any = true;
                body = body.child(self.render_live_market_notice(
                    t.tr("Could not read installed plugins", "无法读取已安装插件"),
                    t.tr(
                        "Retry to query the host plugin registry.",
                        "请重试读取宿主机插件列表。",
                    ),
                    Some(("live-inst-retry-plugins", t.tr("Retry", "重试"), false)),
                    cx,
                ));
            } else if !matching_plugins.is_empty() {
                rendered_any = true;
                let hdr = t.tr("Plugins", "插件");
                body = body.child(
                    col()
                        .gap(px(10.))
                        .child(section_header_row(hdr, matching_plugins.len(), t))
                        .child(card_surface(t).overflow_hidden().children(
                            matching_plugins.iter().enumerate().map(|(idx, plugin)| {
                                self.render_live_market_plugin_row(plugin, idx > 0, cx)
                            }),
                        )),
                );
            }

            // Agent-owned plugins (async discovery, read-only).
            let matching_own: Vec<&LiveAgentOwnPlugin> = overview
                .plugins
                .own
                .iter()
                .filter(|p| {
                    needle.is_empty()
                        || contains_ci(&p.id, &needle)
                        || contains_ci(&p.agent_id, &needle)
                })
                .collect();
            if !matching_own.is_empty() {
                rendered_any = true;
                let hdr = t.tr("Agent plugins (read-only)", "智能体自带插件（只读）");
                body = body.child(
                    col()
                        .gap(px(10.))
                        .child(section_header_row(hdr, matching_own.len(), t))
                        .child(
                            card_surface(t).overflow_hidden().children(
                                matching_own
                                    .iter()
                                    .enumerate()
                                    .map(|(idx, p)| render_own_plugin_row(p, idx > 0, t)),
                            ),
                        ),
                );
            } else if overview.remote.own_plugins == RemoteSourceState::Loading
                && filter == InstalledFilter::Plugins
            {
                rendered_any = true;
                body = body.child(remote_loading_row(
                    t.tr("Checking agent-owned plugins…", "正在检查智能体自带插件…"),
                    t,
                ));
            } else if (overview.remote.own_plugins == RemoteSourceState::Error
                || overview.plugins.own_has_error)
                && filter == InstalledFilter::Plugins
            {
                rendered_any = true;
                body = body.child(self.render_market_remote_retry_row(
                    "retry-own-plugins",
                    t.tr(
                        "Could not read external CLI plugins.",
                        "无法读取外部智能体 CLI 插件列表。",
                    ),
                    RemoteSource::OwnPlugins,
                    cx,
                ));
            }
        }

        // 2. Skills (built-in Kettu skills from immediate local snapshot + agent-owned skills async)
        if filter == InstalledFilter::All || filter == InstalledFilter::Skills {
            if let Some(managed) = self.managed_skill_rows(&needle, cx) {
                rendered_any = true;
                body = body.child(managed);
            }
            let matching_builtin: Vec<&LiveBuiltinSkill> = overview
                .skills
                .builtin
                .iter()
                .filter(|s| {
                    needle.is_empty()
                        || contains_ci(&s.title, &needle)
                        || contains_ci(&s.name, &needle)
                        || contains_ci(&s.description, &needle)
                })
                .collect();
            if !matching_builtin.is_empty() {
                rendered_any = true;
                let hdr = t.tr("Built-in skills", "内置技能");
                body = body.child(
                    col()
                        .gap(px(10.))
                        .child(section_header_row(hdr, matching_builtin.len(), t))
                        .child(card_surface(t).overflow_hidden().children(
                            matching_builtin.iter().enumerate().map(|(idx, skill)| {
                                self.render_live_market_builtin_skill_row(skill, idx > 0, cx)
                            }),
                        )),
                );
            }

            let matching_own_skills: Vec<&LiveAgentOwnSkill> = overview
                .skills
                .own
                .iter()
                .filter(|s| {
                    needle.is_empty()
                        || contains_ci(&s.title, &needle)
                        || contains_ci(&s.name, &needle)
                        || contains_ci(&s.agent_id, &needle)
                        || contains_ci(&s.description, &needle)
                })
                .collect();
            if !matching_own_skills.is_empty() {
                rendered_any = true;
                let hdr = t.tr("Agent skills (read-only)", "智能体自带技能（只读）");
                body = body.child(
                    col()
                        .gap(px(10.))
                        .child(section_header_row(hdr, matching_own_skills.len(), t))
                        .child(
                            card_surface(t).overflow_hidden().children(
                                matching_own_skills
                                    .iter()
                                    .enumerate()
                                    .map(|(idx, skill)| render_own_skill_row(skill, idx > 0, t)),
                            ),
                        ),
                );
            }
        }

        // 3. Installed MCP Servers (from immediate local snapshot)
        if filter == InstalledFilter::All || filter == InstalledFilter::Mcp {
            if self.can_use_live_manual_mcp()
                && (filter == InstalledFilter::Mcp || needle.is_empty())
            {
                rendered_any = true;
                if !self.live_market.manual_mcp.open {
                    body = body.child(self.render_live_manual_mcp_entry_slot(
                        "live-mkt-open-manual-mcp-installed",
                        cx,
                    ));
                }
            }
            let matching_servers: Vec<&LiveMcpServerStatus> = overview
                .mcp
                .servers
                .iter()
                .filter(|s| needle.is_empty() || contains_ci(&s.server_id, &needle))
                .collect();

            if overview.mcp.insight_has_error {
                rendered_any = true;
                body = body.child(self.render_live_market_notice(
                    t.tr(
                        "Could not read MCP server status",
                        "无法读取 MCP 服务器状态",
                    ),
                    t.tr(
                        "Retry to query the MCP router on this host.",
                        "请重试读取本机 MCP 路由器状态。",
                    ),
                    Some(("live-inst-retry-mcp", t.tr("Retry", "重试"), false)),
                    cx,
                ));
            } else if !matching_servers.is_empty() {
                rendered_any = true;
                let hdr = t.tr("MCP servers", "MCP 服务器");
                body = body.child(
                    col()
                        .gap(px(10.))
                        .child(section_header_row(hdr, matching_servers.len(), t))
                        .child(card_surface(t).overflow_hidden().children(
                            matching_servers.iter().enumerate().map(|(idx, server)| {
                                self.render_live_market_mcp_row(overview, server, idx > 0, cx)
                            }),
                        )),
                );
            }
        }

        // 4. Dedicated live Workflows library entry (never loads demo workflows)
        if filter == InstalledFilter::Workflows
            || (filter == InstalledFilter::All && workflows_count > 0)
        {
            rendered_any = true;
            body = body.child(render_workflows_entry_slot(
                "live-mkt-open-workflows-installed",
                plugin_workflows,
                t,
                cx,
            ));
            body = body.children(self.managed_workflow_rows(&needle, cx));
        }

        // 5. Built into Kettu MCP server (upstream places Built into Kettu at the bottom of Installed)
        if (filter == InstalledFilter::All || filter == InstalledFilter::Mcp)
            && overview.mcp.has_error
            && overview.mcp.builtin.is_none()
        {
            rendered_any = true;
            body = body.child(self.render_live_market_notice(
                t.tr(
                    "Could not read Kettu MCP status",
                    "无法读取 Kettu 内置 MCP 状态",
                ),
                t.tr(
                    "Retry to query the built-in MCP server on this host.",
                    "请重试读取本机内置 MCP 服务器状态。",
                ),
                Some(("live-inst-retry-builtin", t.tr("Retry", "重试"), false)),
                cx,
            ));
        }
        if (filter == InstalledFilter::All || filter == InstalledFilter::Mcp)
            && let Some(builtin) = &overview.mcp.builtin
            && (needle.is_empty()
                || contains_ci(&builtin.title, &needle)
                || contains_ci(&builtin.name, &needle))
        {
            rendered_any = true;
            let builtin_lbl = t.tr("Built into Kettu", "内置");
            let (state_lbl, state_tone) = if builtin.running {
                (t.tr("Running", "运行中"), PillTone::Ok)
            } else if builtin.has_error {
                (t.tr("Error", "异常"), PillTone::Bad)
            } else {
                (t.tr("Stopped", "未启动"), PillTone::Warn)
            };
            let places_ok = builtin.places.iter().filter(|p| p.exists).count();
            let places_total = builtin.places.len();
            let stats = if t.zh {
                format!(
                    "{}/{} 个工具启用 · {}/{} 个智能体配置",
                    builtin.active_tools_count, builtin.tools_count, places_ok, places_total
                )
            } else {
                format!(
                    "{}/{} tools active · {}/{} agent configs",
                    builtin.active_tools_count, builtin.tools_count, places_ok, places_total
                )
            };

            body = body.child(
                col()
                    .gap(px(10.))
                    .child(
                        div()
                            .text_size(px(14.5))
                            .font_weight(text_medium(builtin_lbl))
                            .text_color(t.c("shell-ink"))
                            .child(builtin_lbl),
                    )
                    .child(
                        card_surface(t).overflow_hidden().child(
                            row()
                                .id("live-mkt-builtin-kettu-row")
                                .role(gpui::Role::Button)
                                .aria_label(builtin.title.clone())
                                .w_full()
                                .min_h(px(60.))
                                .px(px(14.))
                                .py(px(10.))
                                .gap(px(12.))
                                .cursor_pointer()
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(move |s| s.bg(t.c("bg-hover")))
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open_live_market_detail(
                                        LiveDetailTarget::BuiltinKettu,
                                        cx,
                                    );
                                }))
                                .child(item_tile(TileBrand::Kettu, false, t))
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
                                                        .text_size(px(13.5))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(t.c("shell-ink"))
                                                        .child(builtin.title.clone()),
                                                )
                                                .child(status_pill(t, state_lbl, state_tone))
                                                .when(builtin.external_enabled, |el| {
                                                    el.child(status_pill(
                                                        t,
                                                        t.tr("External on", "外部已开放"),
                                                        PillTone::Info,
                                                    ))
                                                }),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(12.))
                                                .text_color(t.c("shell-muted"))
                                                .child(stats),
                                        ),
                                )
                                .child(icon("ArrowRight01Icon", 15., t.c("shell-faint"))),
                        ),
                    ),
            );
        }

        if filter == InstalledFilter::All && !self.is_remote_workspace() && themes_count > 0 {
            rendered_any = true;
            body = body.child(self.render_installed_themes(&needle, true, cx));
        }

        if !rendered_any {
            let empty_title = if filter == InstalledFilter::Themes {
                t.tr("No plugin themes installed", "尚未通过插件安装主题")
            } else {
                t.tr("Nothing installed in this category", "此分类下尚未安装扩展")
            };
            body = body.child(
                card_surface(t)
                    .items_center()
                    .py(px(36.))
                    .px(px(24.))
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(text_medium(empty_title))
                            .text_color(t.c("shell-ink"))
                            .child(empty_title),
                    )
                    .child(
                        div()
                            .max_w(px(380.))
                            .text_center()
                            .text_size(px(13.))
                            .line_height(px(19.))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Browse Discover to inspect real MCP servers, skills and community extensions.",
                                "前往「发现」浏览真实的 MCP 服务器、技能与社区扩展目录。",
                            )),
                    )
                    .child(
                        button_base(
                            "live-inst-empty-discover",
                            t.tr("Browse Discover", "浏览发现页"),
                            None,
                            BtnVariant::Primary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_live_manual_mcp(cx);
                            this.live_market.space = Some(MarketSpace::Discover);
                            cx.notify();
                        })),
                    ),
            );
        }

        body
    }

    fn render_live_market_plugin_row(
        &self,
        plugin: &LiveInstalledPlugin,
        has_top_border: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let plugin_id_open = plugin.id.clone();
        let plugin_id_toggle = plugin.id.clone();
        let toggling = self.live_market.is_plugin_toggling(&plugin.id);
        let reviewing = self.live_settings.system.plugin_updates.blocks(&plugin.id);
        let enabled = plugin.enabled;
        let (st_lbl, st_tone) = plugin_state_pill(&plugin.state, t);

        let mut meta_parts: Vec<String> = Vec::new();
        if plugin.skills_count > 0 {
            meta_parts.push(if t.zh {
                format!("{} 技能", plugin.skills_count)
            } else {
                format!("{} skills", plugin.skills_count)
            });
        }
        if plugin.servers_count > 0 {
            meta_parts.push(format!("{} MCP", plugin.servers_count));
        }
        if plugin.tools_count > 0 {
            meta_parts.push(if t.zh {
                format!("{} 工具", plugin.tools_count)
            } else {
                format!("{} tools", plugin.tools_count)
            });
        }
        let subtitle = if let Some(st) = &plugin.status {
            st.clone()
        } else if !plugin.description.is_empty() {
            plugin.description.clone()
        } else if !meta_parts.is_empty() {
            meta_parts.join(" · ")
        } else {
            plugin.name.clone()
        };

        row()
            .id(SharedString::from(format!("live-plug-row-{}", plugin.id)))
            .role(gpui::Role::Button)
            .aria_label(plugin.title.clone())
            .w_full()
            .min_h(px(60.))
            .px(px(14.))
            .py(px(10.))
            .gap(px(12.))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .focus_visible(move |s| s.bg(t.c("bg-hover")))
            .when(has_top_border, |el| {
                el.border_t_1().border_color(t.c("border-subtle"))
            })
            .hover(|s| s.bg(t.c("bg-hover")))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_live_market_detail(
                    LiveDetailTarget::InstalledPlugin(plugin_id_open.clone()),
                    cx,
                );
            }))
            .child(div().when(!enabled, |el| el.opacity(0.55)).child(item_tile(
                tile_for_brand(None, &plugin.name, "plugin"),
                false,
                t,
            )))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .when(!enabled, |el| el.opacity(0.65))
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(6.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13.5))
                                    .font_weight(text_medium(&plugin.title))
                                    .text_color(t.c("shell-ink"))
                                    .child(plugin.title.clone()),
                            )
                            .child(status_pill(t, st_lbl, st_tone))
                            .when_some(plugin.version.as_ref(), |el, ver| {
                                el.child(status_pill(t, format!("v{ver}"), PillTone::Neutral))
                            })
                            .when(plugin.has_held_update, |el| {
                                el.child(status_pill(
                                    t,
                                    t.tr("Review update", "待确认更新"),
                                    PillTone::Warn,
                                ))
                            })
                            .when(!plugin.has_held_update && plugin.has_update, |el| {
                                el.child(status_pill(
                                    t,
                                    t.tr("Update available", "有可用更新"),
                                    PillTone::Info,
                                ))
                            }),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(t.c("shell-muted"))
                            .child(subtitle),
                    ),
            )
            .child(
                row()
                    .flex_none()
                    .gap(px(10.))
                    .when(toggling, |el| {
                        el.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("shell-muted"))
                                .child(t.tr("Updating…", "更新中…")),
                        )
                    })
                    .children(self.plugin_update_actions(plugin, false, cx))
                    .child(
                        toggle_switch(
                            SharedString::from(format!("live-plug-sw-{}", plugin.id)),
                            enabled,
                            t,
                        )
                        .when(toggling || reviewing, |el| el.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if !reviewing {
                                this.toggle_live_plugin_enabled(
                                    plugin_id_toggle.clone(),
                                    !enabled,
                                    cx,
                                );
                            }
                        })),
                    )
                    .child(icon("ArrowRight01Icon", 15., t.c("shell-faint"))),
            )
    }

    fn render_live_market_builtin_skill_row(
        &self,
        skill: &LiveBuiltinSkill,
        has_top_border: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let name_open = skill.name.clone();
        let (st_lbl, st_tone) = if skill.enabled {
            (t.tr("Enabled", "已启用"), PillTone::Ok)
        } else if skill.disabled_by_group {
            (t.tr("Group off", "分组已关"), PillTone::Neutral)
        } else {
            (t.tr("Off", "已关闭"), PillTone::Neutral)
        };

        row()
            .id(SharedString::from(format!("live-bskill-{}", skill.name)))
            .role(gpui::Role::Button)
            .aria_label(skill.title.clone())
            .w_full()
            .min_h(px(56.))
            .px(px(14.))
            .py(px(10.))
            .gap(px(12.))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .focus_visible(move |s| s.bg(t.c("bg-hover")))
            .when(has_top_border, |el| {
                el.border_t_1().border_color(t.c("border-subtle"))
            })
            .hover(|s| s.bg(t.c("bg-hover")))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_live_market_detail(LiveDetailTarget::BuiltinSkill(name_open.clone()), cx);
            }))
            .child(item_tile(TileBrand::ReviewViolet, false, t))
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
                                    .truncate()
                                    .text_size(px(13.5))
                                    .font_weight(text_medium(&skill.title))
                                    .text_color(t.c("shell-ink"))
                                    .child(skill.title.clone()),
                            )
                            .child(status_pill(t, st_lbl, st_tone))
                            .when_some(skill.group.as_ref(), |el, g| {
                                el.child(status_pill(t, g.clone(), PillTone::Neutral))
                            }),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(t.c("shell-muted"))
                            .child(skill.description.clone()),
                    ),
            )
            .children(self.builtin_skill_switch(skill, cx))
            .child(icon("ArrowRight01Icon", 15., t.c("shell-faint")))
    }

    fn render_live_market_mcp_row(
        &self,
        overview: &MarketOverview,
        server: &LiveMcpServerStatus,
        has_top_border: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let server_id_open = server.server_id.clone();
        let catalog_match = overview
            .catalog
            .sections
            .iter()
            .flat_map(|sec| sec.items.iter())
            .find(|item| item.id == server.server_id);
        let display_name = catalog_match
            .map(|c| c.title.clone())
            .unwrap_or_else(|| short_server_label(&server.server_id));
        let tile = tile_for_brand(
            catalog_match.and_then(|c| c.brand.as_deref()),
            &server.server_id,
            "mcp",
        );
        let (run_lbl, run_tone) = mcp_run_state_pill(&server.run_state, server.instances, t);

        let mut details: Vec<String> = Vec::new();
        if let (Some(active), Some(total)) = (server.active_tools_count, server.tools_count) {
            details.push(if t.zh {
                format!("{active}/{total} 个工具")
            } else {
                format!("{active}/{total} tools")
            });
        }
        if server.keys_set_count > 0 {
            details.push(if t.zh {
                format!("已配 {} 项凭据", server.keys_set_count)
            } else {
                format!("{} keys configured", server.keys_set_count)
            });
        }
        if let Some(conn) = &server.connection_state {
            details.push(match conn.as_str() {
                "connected" => t.tr("Connected", "已连接").to_owned(),
                "needs-reconnect" => t.tr("Reconnect required", "需重新连接").to_owned(),
                "error" => t.tr("Auth error", "认证异常").to_owned(),
                _ => t.tr("Disconnected", "未连接").to_owned(),
            });
        }

        row()
            .id(SharedString::from(format!(
                "live-mcp-row-{}",
                server.server_id
            )))
            .role(gpui::Role::Button)
            .aria_label(display_name.clone())
            .w_full()
            .min_h(px(60.))
            .px(px(14.))
            .py(px(10.))
            .gap(px(12.))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .focus_visible(move |s| s.bg(t.c("bg-hover")))
            .when(has_top_border, |el| {
                el.border_t_1().border_color(t.c("border-subtle"))
            })
            .hover(|s| s.bg(t.c("bg-hover")))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_live_market_detail(
                    LiveDetailTarget::InstalledMcp(server_id_open.clone()),
                    cx,
                );
            }))
            .child(item_tile(tile, false, t))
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
                                    .truncate()
                                    .text_size(px(13.5))
                                    .font_weight(text_medium(&display_name))
                                    .text_color(t.c("shell-ink"))
                                    .child(display_name),
                            )
                            .child(status_pill(t, run_lbl, run_tone))
                            .when(server.check_state.as_deref() == Some("checking"), |el| {
                                el.child(status_pill(
                                    t,
                                    t.tr("Checking…", "探测中…"),
                                    PillTone::Info,
                                ))
                            })
                            .when(server.check_state.as_deref() == Some("error"), |el| {
                                el.child(status_pill(
                                    t,
                                    t.tr("Check failed", "探测失败"),
                                    PillTone::Bad,
                                ))
                            })
                            .when(server.pending_tool_changes > 0, |el| {
                                el.child(status_pill(
                                    t,
                                    if t.zh {
                                        format!("{} 项工具变更", server.pending_tool_changes)
                                    } else {
                                        format!("{} tool changes", server.pending_tool_changes)
                                    },
                                    PillTone::Warn,
                                ))
                            }),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(t.c("shell-muted"))
                            .child(if details.is_empty() {
                                server.server_id.clone()
                            } else {
                                details.join(" · ")
                            }),
                    ),
            )
            .child(icon("ArrowRight01Icon", 15., t.c("shell-faint")))
    }

    fn render_live_market_account_space(
        &self,
        overview: &MarketOverview,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let label = self.live_account_label();
        let signed_in = self.live_account_signed_in() || overview.signed_in;

        let title = if !overview.cloud_enabled {
            t.tr("Kettu cloud is off", "Kettu 云服务已关闭")
        } else if signed_in {
            t.tr("Marketplace account", "市场账号")
        } else {
            t.tr("Not signed in", "尚未登录 Kettu 账号")
        };
        let desc = if !overview.cloud_enabled {
            t.tr(
                "Turn on Kettu cloud in Settings > Account to browse Kettu Marketplace listings. Local plugins, built-in skills and MCP servers work offline.",
                "在「设置 › 账号」中开启 Kettu 云服务即可浏览社区市场。关闭时本机插件、内置技能与 MCP 管理仍可正常使用。",
            )
        } else if signed_in {
            t.tr(
                "Signed in on this host. Publishing packages from local folders stays disabled in this desktop batch.",
                "当前宿主机已登录 Kettu 账号。本阶段暂不直接执行本地目录打包发布。",
            )
        } else {
            t.tr(
                "Sign in from Settings > Account to view your private listings.",
                "请前往「设置 › 账号」登录，以查看你的私有市场条目。",
            )
        };

        let mut stack = col().w_full().mt(px(8.)).gap(px(16.)).child(
            card_surface(t)
                .p(px(24.))
                .items_center()
                .gap(px(10.))
                .child(
                    row()
                        .w(px(44.))
                        .h(px(44.))
                        .rounded(px(999.))
                        .bg(if signed_in {
                            t.c("success-tint")
                        } else {
                            t.c("shell-chip")
                        })
                        .justify_center()
                        .child(icon(
                            "UserCircleIcon",
                            22.,
                            if signed_in {
                                t.c("success")
                            } else {
                                t.c("shell-muted")
                            },
                        )),
                )
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(ui_medium(t))
                        .text_color(t.c("shell-ink"))
                        .child(label.unwrap_or_else(|| title.to_owned())),
                )
                .child(
                    div()
                        .max_w(px(460.))
                        .text_center()
                        .text_size(px(13.))
                        .line_height(px(19.5))
                        .text_color(t.c("shell-muted"))
                        .child(desc),
                )
                .child(
                    row()
                        .mt(px(4.))
                        .gap(px(8.))
                        .child(
                            button_base(
                                "live-you-discover",
                                t.tr("Back to Discover", "返回发现"),
                                None,
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_market.space = Some(MarketSpace::Discover);
                                cx.notify();
                            })),
                        )
                        .child(
                            button_base(
                                "live-you-installed",
                                t.tr("Installed", "已安装"),
                                None,
                                BtnVariant::Primary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_market.space = Some(MarketSpace::Installed);
                                cx.notify();
                            })),
                        ),
                ),
        );

        if !overview.community.yours.is_empty() {
            let cards: Vec<DiscoverCardData> = overview
                .community
                .yours
                .iter()
                .map(|item| community_card(item, false, t))
                .collect();
            stack = stack.child(
                col()
                    .gap(px(10.))
                    .child(section_header_row(
                        t.tr("Only me", "仅自己可见"),
                        cards.len(),
                        t,
                    ))
                    .child(self.render_market_card_grid(&cards, 2, cx)),
            );
        }

        stack
    }
}

pub(crate) fn short_server_label(server_id: &str) -> String {
    let tail = server_id.rsplit('/').next().unwrap_or(server_id);
    tail.rsplit(':').next().unwrap_or(tail).to_owned()
}

fn catalog_server_card(server: &LiveCatalogServer, installed: bool, t: Theme) -> DiscoverCardData {
    let badge = if server.requires_auth {
        Some((t.tr("OAuth", "OAuth").to_owned(), PillTone::Info))
    } else {
        Some((
            transport_label(&server.transport, t).to_owned(),
            PillTone::Neutral,
        ))
    };
    DiscoverCardData {
        id: format!("mcp-{}", server.id),
        tile: tile_for_brand(server.brand.as_deref(), &server.id, "mcp"),
        title: server.title.clone(),
        publisher: server.publisher.clone(),
        kind_label: "MCP",
        description: server.description.clone(),
        verified: server.official,
        installed,
        badge,
        target: if installed {
            LiveDetailTarget::InstalledMcp(server.id.clone())
        } else {
            LiveDetailTarget::CatalogMcp(server.id.clone())
        },
    }
}

fn catalog_skill_card(skill: &LiveCatalogSkill, t: Theme) -> DiscoverCardData {
    let badge = skill
        .category
        .as_ref()
        .map(|cat| (cat.clone(), PillTone::Neutral));
    DiscoverCardData {
        id: format!("skill-{}", skill.id),
        tile: TileBrand::ReviewViolet,
        title: skill.title.clone(),
        publisher: skill.publisher.clone(),
        kind_label: t.tr("Skill", "技能"),
        description: skill.description.clone(),
        verified: skill.official || skill.trust == "verified",
        installed: false,
        badge,
        target: LiveDetailTarget::CatalogSkill(skill.id.clone()),
    }
}

fn community_card(item: &LiveCommunityItem, installed: bool, t: Theme) -> DiscoverCardData {
    let publisher = if item.official && (item.handle == "kettu" || item.handle == "kettu-labs") {
        "Kettu".to_owned()
    } else {
        format!("@{}", item.handle)
    };
    let badge = item.installs.filter(|&n| n > 0).map(|n| {
        (
            if t.zh {
                format!("{n} 次安装")
            } else {
                format!("{n} installs")
            },
            PillTone::Neutral,
        )
    });
    DiscoverCardData {
        id: format!("comm-{}", item.id),
        tile: tile_for_brand(None, &item.slug, &item.kind),
        title: item.name.clone(),
        publisher,
        kind_label: community_kind_label(&item.kind, t),
        description: item.description.clone(),
        verified: item.official,
        installed,
        badge,
        target: LiveDetailTarget::Community(item.id.clone()),
    }
}

fn section_header_row(label: &'static str, count: usize, t: Theme) -> Div {
    row()
        .gap(px(7.))
        .child(
            div()
                .text_size(px(14.5))
                .font_weight(text_medium(label))
                .text_color(t.c("shell-ink"))
                .child(label),
        )
        .child(
            div()
                .text_size(px(13.))
                .text_color(t.c("shell-faint"))
                .child(count.to_string()),
        )
}

fn remote_loading_row(msg: &'static str, t: Theme) -> Div {
    row()
        .w_full()
        .gap(px(8.))
        .px(px(12.))
        .py(px(9.))
        .rounded(px(9.))
        .bg(t.c("bg-subtle"))
        .child(icon("RefreshIcon", 14., t.c("shell-muted")))
        .child(
            div()
                .flex_1()
                .text_size(px(12.5))
                .text_color(t.c("shell-muted"))
                .child(msg),
        )
}

fn render_live_loading_cards(cols: usize, t: Theme) -> Div {
    let mut grid = col().w_full().mt(px(14.)).gap(px(12.));
    for _ in 0..2 {
        let mut line = row().w_full().gap(px(12.));
        for _ in 0..cols.max(1) {
            line = line.child(
                col()
                    .flex_1()
                    .min_w_0()
                    .p(px(CARD_INSET))
                    .gap(px(10.))
                    .rounded(px(14.))
                    .bg(t.c("shell-card"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .gap(px(12.))
                            .child(div().size(px(40.)).rounded(px(11.)).bg(t.c("bg-subtle")))
                            .child(
                                col()
                                    .flex_1()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .w(px(110.))
                                            .h(px(12.))
                                            .rounded(px(4.))
                                            .bg(t.c("bg-subtle")),
                                    )
                                    .child(
                                        div()
                                            .w(px(72.))
                                            .h(px(10.))
                                            .rounded(px(4.))
                                            .bg(t.c("bg-subtle")),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(11.))
                            .rounded(px(4.))
                            .bg(t.c("bg-subtle")),
                    ),
            );
        }
        grid = grid.child(line);
    }
    grid
}

fn render_workflows_entry_slot(
    button_id: &'static str,
    plugin_workflows: usize,
    t: Theme,
    cx: &mut gpui::Context<Workbench>,
) -> Div {
    let title = t.tr("Workflow library", "工作流库");
    let desc = if plugin_workflows > 0 {
        if t.zh {
            format!(
                "已安装插件提供 {plugin_workflows} 个工作流，打开工作流库查看本机与插件工作流、编辑 YAML 或启动多步骤任务。"
            )
        } else {
            format!(
                "Installed plugins provide {plugin_workflows} workflow(s). Open the workflow library to inspect workflows, edit YAML, or start tasks."
            )
        }
    } else {
        t.tr(
            "Browse and edit workflows from your host library, validate YAML, or start a multi-step task.",
            "浏览并编辑本机工作流库中的定义、校验 YAML，或直接发起多步骤任务。",
        )
        .to_owned()
    };

    card_surface(t).mt(px(10.)).p(px(14.)).gap(px(8.)).child(
        row()
            .justify_between()
            .items_center()
            .flex_wrap()
            .gap(px(10.))
            .child(
                row()
                    .flex_1()
                    .min_w(px(220.))
                    .gap(px(10.))
                    .child(item_tile(TileBrand::WorkflowTeal, false, t))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(text_medium(title))
                                    .text_color(t.c("shell-ink"))
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .line_height(px(18.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(desc),
                            ),
                    ),
            )
            .child(
                button_base(
                    button_id,
                    t.tr("Open workflows", "打开工作流库"),
                    Some("FlowIcon"),
                    BtnVariant::Primary,
                    BtnSize::Sm,
                    t,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_live_workflows(window, cx);
                })),
            ),
    )
}

fn render_own_plugin_row(plugin: &LiveAgentOwnPlugin, has_top_border: bool, t: Theme) -> Div {
    let mark = host_live::mark(&plugin.agent_id);
    row()
        .w_full()
        .min_h(px(52.))
        .px(px(14.))
        .py(px(9.))
        .gap(px(12.))
        .when(has_top_border, |el| {
            el.border_t_1().border_color(t.c("border-subtle"))
        })
        .child(icon(mark, 16., t.c("shell-ink")))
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
                                .truncate()
                                .text_size(px(13.))
                                .font_weight(text_medium(&plugin.id))
                                .text_color(t.c("shell-ink"))
                                .child(plugin.id.clone()),
                        )
                        .child(status_pill(
                            t,
                            if plugin.enabled {
                                t.tr("On", "开启")
                            } else {
                                t.tr("Off", "关闭")
                            },
                            if plugin.enabled {
                                PillTone::Ok
                            } else {
                                PillTone::Neutral
                            },
                        ))
                        .when_some(plugin.version.as_ref(), |el, v| {
                            el.child(status_pill(t, format!("v{v}"), PillTone::Neutral))
                        }),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("shell-muted"))
                        .child(format!("{} · {}", plugin.harness, plugin.scope)),
                ),
        )
}

fn render_own_skill_row(skill: &LiveAgentOwnSkill, has_top_border: bool, t: Theme) -> Div {
    let mark = host_live::mark(&skill.agent_id);
    row()
        .w_full()
        .min_h(px(52.))
        .px(px(14.))
        .py(px(9.))
        .gap(px(12.))
        .when(has_top_border, |el| {
            el.border_t_1().border_color(t.c("border-subtle"))
        })
        .child(icon(mark, 16., t.c("shell-ink")))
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
                                .truncate()
                                .text_size(px(13.))
                                .font_weight(text_medium(&skill.title))
                                .text_color(t.c("shell-ink"))
                                .child(skill.title.clone()),
                        )
                        .child(status_pill(
                            t,
                            if skill.enabled {
                                t.tr("On", "开启")
                            } else {
                                t.tr("Off", "关闭")
                            },
                            if skill.enabled {
                                PillTone::Ok
                            } else {
                                PillTone::Neutral
                            },
                        ))
                        .when(skill.from_plugin, |el| {
                            el.child(status_pill(
                                t,
                                t.tr("From plugin", "来自插件"),
                                PillTone::Neutral,
                            ))
                        }),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(t.c("shell-muted"))
                        .child(if skill.description.is_empty() {
                            skill.agent_id.clone()
                        } else {
                            skill.description.clone()
                        }),
                ),
        )
}
