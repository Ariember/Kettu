//! Main GPUI views for MCP catalog listings, community MCP listings, and installed MCP servers.
//! Matches upstream `McpInstalledPage` and `McpListing` layout with Kettu theme tokens,
//! bilingual copy, and narrow/wide responsive sizing.

use gpui::prelude::*;
use gpui::{
    AnyElement, ClipboardItem, Context, Div, FontWeight, SharedString, Window, WindowControlArea,
    div, px,
};
use serde_json::json;

use crate::Workbench;
use crate::catalog::data::TileBrand;
use crate::catalog::widgets::{
    BtnSize, BtnVariant, PillTone, button_base, card_surface, item_tile, kettu_input, status_pill,
    text_medium, toggle_switch, verified_badge,
};
use crate::host::live as host_live;
use crate::market_live::{market_error_label, mcp_oauth_error_label, now_unix_ms};
use crate::ui::{SCROLLBAR_WIDTH, Theme, col, icon, row, scrollbar};

use super::model::{
    ActivePanel, ActiveTarget, CommunityServerDetail, InstalledServerInfo, PendingKind,
    ServerDetail, ServerOAuthState, ServerSpecSummary, ServerToolRow, ToolFilter,
};

const INITIAL_TOOLS_SHOWN: usize = 5;

fn tile_for_brand(brand: Option<&str>, id: &str, kind: &str) -> TileBrand {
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

fn transport_label(transport: &str, t: Theme) -> &'static str {
    match transport {
        "http" => t.tr("Remote HTTP", "远程 HTTP"),
        "sse" => t.tr("Remote SSE", "远程 SSE"),
        "node-stdio" => t.tr("Local Node.js", "本机 Node.js"),
        _ => t.tr("Local stdio", "本机命令行"),
    }
}

fn mcp_run_state_pill(run_state: &str, instances: usize, t: Theme) -> (String, PillTone) {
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

pub(super) fn section_heading(label: impl Into<SharedString>, t: Theme) -> Div {
    let text: SharedString = label.into();
    let weight = text_medium(&text);
    div()
        .text_size(px(14.5))
        .font_weight(weight)
        .text_color(t.c("shell-strong"))
        .child(text)
}

pub(super) fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else {
        format!("{:.1} KB", bytes as f64 / 1024.)
    }
}

pub(super) fn format_utc_hm(ms: u64) -> String {
    let secs = (ms / 1000) % 86_400;
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    format!("{h:02}:{m:02} UTC")
}

fn fact_cell(label: &'static str, val: String, first: bool, t: Theme) -> Div {
    let weight = text_medium(&val);
    col()
        .gap(px(2.))
        .when(!first, |el| {
            el.pl(px(18.))
                .border_l_1()
                .border_color(t.c("border-subtle"))
        })
        .pr(px(18.))
        .child(
            div()
                .text_size(px(11.5))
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

fn source_label(source: &str, t: Theme) -> &'static str {
    match source {
        "registry" => t.tr("From official MCP registry", "来自官方 MCP 目录"),
        "kettu" => t.tr("From Kettu Marketplace", "来自 Kettu 社区市场"),
        "plugin" => t.tr("Managed by plugin", "由插件托管"),
        _ => t.tr("Added manually", "手动添加"),
    }
}

impl Workbench {
    pub(super) fn render_market_servers_root(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.ensure_server_search_inputs(window, cx);
        let t = self.theme;
        let viewport = window.viewport_size();
        let avail = (viewport.width.as_f32() - SCROLLBAR_WIDTH).max(320.);
        let side_margin = if avail >= 720. { 32. } else { 16. };
        let col_w = (avail - side_margin * 2.).clamp(280., 860.);
        let narrow = avail < 680.;

        let target = self.live_market.servers.target.clone();
        let scroll_key = SharedString::from(format!(
            "market-servers-scroll-{target:?}-{:?}",
            self.live_market.servers.active_panel
        ));
        let scroll = window.use_keyed_state(scroll_key, cx, |_, _| gpui::ScrollHandle::new());
        let scroll = scroll.read(cx).clone();

        let loading = self.live_market.servers.is_loading();
        let back_lbl = t.tr("Marketplace", "市场");

        let back_bar = row()
            .w_full()
            .justify_between()
            .flex_wrap()
            .gap(px(8.))
            .child(
                row()
                    .id("market-servers-back")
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
                        if this.live_market.servers.active_panel == Some(ActivePanel::BundleInstall)
                        {
                            this.cancel_staged_bundle(cx);
                        }
                        if this.live_market.servers.active_panel.is_some()
                            && !matches!(
                                this.live_market.servers.target,
                                Some(ActiveTarget::Terminal | ActiveTarget::LocalBundle)
                            )
                        {
                            this.live_market.servers.active_panel = None;
                            this.live_market.servers.terminal_modal = None;
                            cx.notify();
                        } else {
                            this.close_market_servers(cx);
                        }
                    }))
                    .child(icon("ArrowLeft01Icon", 15., t.c("shell-muted")))
                    .child(
                        if self.live_market.servers.active_panel.is_some()
                            && !matches!(
                                self.live_market.servers.target,
                                Some(ActiveTarget::Terminal | ActiveTarget::LocalBundle)
                            )
                        {
                            t.tr("Back to server", "返回服务器详情")
                        } else {
                            back_lbl
                        },
                    ),
            )
            .child(
                button_base(
                    "market-servers-refresh",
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
                .when(loading, |el| el.opacity(0.5))
                .on_click(cx.listener(|this, _, _, cx| {
                    match this.live_market.servers.target.clone() {
                        Some(ActiveTarget::Server(sid)) => {
                            this.request_server_detail(sid, true, cx);
                        }
                        Some(ActiveTarget::Community(lid)) => {
                            this.request_server_community(lid, true, cx);
                        }
                        Some(ActiveTarget::Terminal) => {
                            this.request_server_terminal_list(cx);
                        }
                        Some(ActiveTarget::LocalBundle) | None => {}
                    }
                    cx.notify();
                })),
            );

        let body: Div = if matches!(target, Some(ActiveTarget::Terminal))
            || self.live_market.servers.active_panel == Some(ActivePanel::Terminal)
        {
            self.render_servers_terminal_panel(narrow, cx)
        } else if let Some(panel) = self.live_market.servers.active_panel {
            self.render_servers_active_panel(panel, narrow, cx)
        } else if let Some(detail) = self.live_market.servers.active_server_detail().cloned() {
            if detail.kind == "installed" {
                self.render_installed_server_page(&detail, narrow, window, cx)
            } else if detail.kind == "catalog" {
                let comm = self.live_market.servers.community.clone();
                self.render_catalog_server_page(&detail, comm.as_ref(), narrow, window, cx)
            } else {
                self.render_missing_server_card(cx)
            }
        } else if let Some(comm) = self.live_market.servers.community.clone() {
            self.render_community_non_server_card(&comm, cx)
        } else if loading {
            card_surface(t).p(px(18.)).child(
                row()
                    .gap(px(8.))
                    .child(icon("RefreshIcon", 15., t.c("shell-muted")))
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr("Loading MCP server details…", "正在加载 MCP 服务器详情…")),
                    ),
            )
        } else {
            self.render_missing_server_card(cx)
        };

        let mut page = col()
            .w(px(col_w))
            .mx_auto()
            .pt(px(28.))
            .pb(px(64.))
            .gap(px(16.))
            .child(back_bar);

        if let Some(code) = self
            .live_market
            .servers
            .error
            .clone()
            .or_else(|| self.live_market.servers.action_error.clone())
        {
            page = page.child(
                row()
                    .w_full()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(9.))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .child(icon("AlertCircleIcon", 15., t.c("tone-red")))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.5))
                            .text_color(t.c("tone-red"))
                            .child(market_error_label(&code, t)),
                    ),
            );
        }

        if let Some(note) = self.live_market.servers.update_notice.clone() {
            page = page.child(
                row()
                    .w_full()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(9.))
                    .rounded(px(9.))
                    .bg(t.c("info-tint"))
                    .child(icon("InformationCircleIcon", 15., t.c("info")))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.5))
                            .text_color(t.c("info"))
                            .child(note),
                    ),
            );
        }

        page = page.child(body);

        div()
            .relative()
            .size_full()
            .bg(t.c("bg-app"))
            .child(
                div()
                    .id("market-servers-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .h(px(36.))
                            .window_control_area(WindowControlArea::Drag),
                    )
                    .child(div().w_full().pr(px(SCROLLBAR_WIDTH)).child(page)),
            )
            .child(scrollbar("market-servers-scrollbar", &scroll, t))
            .into_any_element()
    }

    fn render_missing_server_card(&self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        card_surface(t)
            .p(px(20.))
            .gap(px(10.))
            .child(section_heading(
                t.tr("MCP server unavailable", "找不到该 MCP 服务器"),
                t,
            ))
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "This MCP server could not be found in your installed library or catalog.",
                        "在已安装列表或目录中均未找到此 MCP 服务器。",
                    )),
            )
            .child(
                row().child(
                    button_base(
                        "market-servers-missing-back",
                        t.tr("Back to Marketplace", "返回市场"),
                        Some("ArrowLeft01Icon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.close_market_servers(cx))),
                ),
            )
    }

    fn render_community_non_server_card(
        &self,
        comm: &CommunityServerDetail,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        if comm.state == "listed" && comm.has_bundle {
            return self.render_community_bundle_page(comm, cx);
        }
        let msg = match comm.state.as_str() {
            "taken-down" => t.tr(
                "This community listing was taken down.",
                "该社区条目已被下架。",
            ),
            "gone" => t.tr(
                "This community listing is no longer available.",
                "该社区条目已不存在。",
            ),
            _ => t.tr(
                "This community listing does not include an installable MCP server spec.",
                "该社区条目不包含可直接安装的 MCP 服务器配置。",
            ),
        };
        card_surface(t)
            .p(px(20.))
            .gap(px(10.))
            .child(section_heading(comm.name.clone(), t))
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(t.c("shell-muted"))
                    .child(msg),
            )
            .child(
                row().child(
                    button_base(
                        "market-servers-comm-close",
                        t.tr("Back", "返回"),
                        Some("ArrowLeft01Icon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.close_market_servers(cx))),
                ),
            )
    }

    fn render_community_bundle_page(
        &self,
        comm: &CommunityServerDetail,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_market.servers.is_loading() || self.live_market.servers.is_mutating();
        let tile = tile_for_brand(None, &comm.listing_id, "mcp");
        let publisher = comm
            .handle
            .as_deref()
            .map(|h| format!("@{h}"))
            .unwrap_or_else(|| t.tr("Community", "社区").to_owned());
        let lid = comm.listing_id.clone();

        let bundle_line = match comm.bundle.as_ref() {
            Some(b) if b.from == "upload" => {
                let sz = b.size.map(format_bytes).unwrap_or_default();
                if t.zh {
                    format!("MCP 扩展包 (.mcpb) · {sz}")
                } else {
                    format!("MCP bundle (.mcpb) · {sz}")
                }
            }
            Some(b) => {
                let host = b.host.as_deref().unwrap_or("https");
                if t.zh {
                    format!("MCP 扩展包 (.mcpb) · 来自 {host}")
                } else {
                    format!("MCP bundle (.mcpb) · from {host}")
                }
            }
            None => t.tr("MCP bundle (.mcpb)", "MCP 扩展包 (.mcpb)").to_owned(),
        };

        let mut wrap = col().w_full().gap(px(16.)).child(
            row()
                .w_full()
                .items_start()
                .justify_between()
                .flex_wrap()
                .gap(px(16.))
                .child(
                    row()
                        .flex_1()
                        .min_w(px(220.))
                        .items_start()
                        .gap(px(14.))
                        .child(item_tile(tile, true, t))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(4.))
                                .child(
                                    row()
                                        .flex_wrap()
                                        .gap(px(6.))
                                        .child(
                                            div()
                                                .text_size(px(21.))
                                                .font_weight(text_medium(&comm.name))
                                                .text_color(t.c("shell-strong"))
                                                .child(comm.name.clone()),
                                        )
                                        .when(comm.official, |el| el.child(verified_badge(t))),
                                )
                                .child(
                                    row()
                                        .flex_wrap()
                                        .gap(px(6.))
                                        .text_size(px(12.5))
                                        .text_color(t.c("shell-muted"))
                                        .child(publisher)
                                        .child("·")
                                        .child(t.tr("MCP bundle", "MCP 扩展包")),
                                )
                                .when(!comm.description.is_empty(), |el| {
                                    el.child(
                                        div()
                                            .mt(px(4.))
                                            .text_size(px(13.5))
                                            .line_height(px(20.))
                                            .text_color(t.c("shell-text"))
                                            .child(comm.description.clone()),
                                    )
                                }),
                        ),
                )
                .child(row().gap(px(8.)).when(comm.can_mutate, |el| {
                    el.child(
                        button_base(
                            "srv-comm-bundle-install",
                            if busy {
                                t.tr("Preparing…", "正在准备…")
                            } else {
                                t.tr("Install", "安装")
                            },
                            Some("PackageIcon"),
                            BtnVariant::Primary,
                            BtnSize::Md,
                            t,
                        )
                        .when(busy, |b| b.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.send_servers_action(
                                json!({
                                    "action": "servers.bundlePrepare",
                                    "source": "community",
                                    "listingId": lid,
                                    "update": false,
                                }),
                                PendingKind::BundlePrepare,
                                cx,
                            );
                            cx.notify();
                        })),
                    )
                })),
        );

        let mut facts = row().flex_wrap().gap(px(14.));
        let mut first = true;
        if let Some(ver) = comm.version.clone() {
            facts = facts.child(fact_cell(t.tr("Version", "版本"), ver, first, t));
            first = false;
        }
        if let Some(insts) = comm.installs {
            facts = facts.child(fact_cell(
                t.tr("Installs", "安装量"),
                insts.to_string(),
                first,
                t,
            ));
            first = false;
        }
        if let Some(upd) = comm.updated_at.clone() {
            facts = facts.child(fact_cell(t.tr("Updated", "更新于"), upd, first, t));
        }
        wrap = wrap.child(card_surface(t).p(px(14.)).child(facts));

        wrap = wrap.child(
            card_surface(t)
                .p(px(16.))
                .gap(px(8.))
                .child(section_heading(t.tr("What it runs", "运行方式"), t))
                .child(
                    row()
                        .gap(px(10.))
                        .items_start()
                        .child(icon("PackageIcon", 16., t.c("shell-muted")))
                        .child(
                            col()
                                .flex_1()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("shell-ink"))
                                        .child(bundle_line),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(t.c("shell-muted"))
                                        .child(t.tr(
                                            "Downloaded, verified, and previewed before anything runs.",
                                            "点击安装后会先下载、校验并展示将运行的命令，确认前不会运行任何程序。",
                                        )),
                                ),
                        ),
                ),
        );

        if let Some(about) = comm.about.clone()
            && !about.trim().is_empty()
        {
            wrap = wrap.child(
                card_surface(t)
                    .p(px(16.))
                    .gap(px(8.))
                    .child(section_heading(t.tr("About", "详细介绍"), t))
                    .child(
                        div()
                            .text_size(px(13.))
                            .line_height(px(20.))
                            .text_color(t.c("shell-text"))
                            .child(about),
                    ),
            );
        }

        wrap
    }

    fn render_catalog_server_page(
        &self,
        detail: &ServerDetail,
        community: Option<&CommunityServerDetail>,
        narrow: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_market.servers.is_mutating();
        let spec = detail.spec.as_ref();
        let has_oauth = spec.is_some_and(|s| s.has_oauth);
        let needs_inputs = spec.is_some_and(|s| !s.inputs.is_empty());
        let tile = tile_for_brand(detail.brand.as_deref(), &detail.server_id, "mcp");

        let install_lbl = if busy {
            t.tr("Installing…", "安装中…")
        } else if has_oauth {
            t.tr("Connect & install", "登录并安装")
        } else if needs_inputs {
            t.tr("Configure & install", "配置并安装")
        } else {
            t.tr("Install", "安装")
        };

        let detail_for_install = detail.clone();
        let hero = row()
            .w_full()
            .items_start()
            .justify_between()
            .flex_wrap()
            .gap(px(16.))
            .child(
                row()
                    .flex_1()
                    .min_w(px(if narrow { 200. } else { 260. }))
                    .items_start()
                    .gap(px(14.))
                    .child(item_tile(tile, true, t))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(4.))
                            .child(
                                row()
                                    .flex_wrap()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .text_size(px(21.))
                                            .font_weight(text_medium(&detail.title))
                                            .text_color(t.c("shell-strong"))
                                            .child(detail.title.clone()),
                                    )
                                    .when(detail.official, |el| el.child(verified_badge(t))),
                            )
                            .child(
                                row()
                                    .flex_wrap()
                                    .gap(px(6.))
                                    .text_size(px(12.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(detail.publisher.clone())
                                    .child("·")
                                    .child(t.tr("MCP server", "MCP 服务器")),
                            )
                            .when(!detail.description.is_empty(), |el| {
                                el.child(
                                    div()
                                        .mt(px(4.))
                                        .text_size(px(13.5))
                                        .line_height(px(20.))
                                        .text_color(t.c("shell-text"))
                                        .child(detail.description.clone()),
                                )
                            }),
                    ),
            )
            .child(
                row()
                    .gap(px(8.))
                    .when(detail.can_mutate, |el| {
                        el.child(
                            button_base(
                                "srv-catalog-install",
                                install_lbl,
                                Some(if has_oauth {
                                    "Key01Icon"
                                } else {
                                    "PlugSocketIcon"
                                }),
                                BtnVariant::Primary,
                                BtnSize::Md,
                                t,
                            )
                            .when(busy, |b| b.opacity(0.5))
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    if needs_inputs || has_oauth {
                                        this.open_install_panel(&detail_for_install, window, cx);
                                    } else if let Some(lid) = detail_for_install.listing_id.clone()
                                    {
                                        let is_http = detail_for_install
                                            .spec
                                            .as_ref()
                                            .is_some_and(|s| s.spec_type == "http");
                                        this.send_servers_action(
                                            json!({
                                                "action": "servers.installCommunity",
                                                "listingId": lid,
                                                "agents": "all",
                                                "values": {},
                                                "connectOAuth": false,
                                                "detectSignIn": is_http,
                                                "update": false,
                                            }),
                                            PendingKind::InstallCommunity,
                                            cx,
                                        );
                                    } else {
                                        let sid = detail_for_install.server_id.clone();
                                        let is_http = detail_for_install
                                            .spec
                                            .as_ref()
                                            .is_some_and(|s| s.spec_type == "http");
                                        this.send_servers_action(
                                            json!({
                                                "action": "servers.install",
                                                "serverId": sid,
                                                "agents": "all",
                                                "values": {},
                                                "connectOAuth": false,
                                                "detectSignIn": is_http,
                                            }),
                                            PendingKind::Install,
                                            cx,
                                        );
                                    }
                                    cx.notify();
                                },
                            )),
                        )
                    })
                    .when_some(spec.map(|s| s.runs_preview.clone()), |el, runs| {
                        el.child(
                            button_base(
                                "srv-copy-endpoint",
                                t.tr("Copy target", "复制目标"),
                                Some("Copy01Icon"),
                                BtnVariant::Secondary,
                                BtnSize::Md,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(runs.clone()));
                                    this.notice(this.theme.tr("Copied.", "已复制。"), cx);
                                },
                            )),
                        )
                    }),
            );

        let mut facts = row()
            .w_full()
            .flex_wrap()
            .gap_y(px(10.))
            .py(px(12.))
            .border_t_1()
            .border_b_1()
            .border_color(t.c("border-subtle"));
        let mut first = true;
        if let Some(ver) = detail.version.as_ref().filter(|v| !v.is_empty()) {
            facts = facts.child(fact_cell(t.tr("Version", "版本"), ver.clone(), first, t));
            first = false;
        }
        if let Some(sp) = spec {
            facts = facts.child(fact_cell(
                t.tr("Transport", "运行方式"),
                transport_label(&sp.transport, t).to_owned(),
                first,
                t,
            ));
            first = false;
        }
        if let Some(host) = detail.website_host.as_ref() {
            facts = facts.child(fact_cell(t.tr("Website", "主页"), host.clone(), first, t));
            first = false;
        }
        if let Some(repo) = detail.repository_host.as_ref() {
            facts = facts.child(fact_cell(
                t.tr("Repository", "仓库"),
                repo.clone(),
                first,
                t,
            ));
        }

        let mut out = col().w_full().gap(px(16.)).child(hero).child(facts);

        if let Some(sp) = spec {
            out = out.child(self.render_spec_runs_card(sp, t));
        }

        if let Some(about) = community
            .and_then(|c| c.about.as_ref())
            .filter(|a| !a.is_empty())
        {
            out = out.child(
                col()
                    .gap(px(8.))
                    .child(section_heading(t.tr("About", "详细介绍"), t))
                    .child(
                        card_surface(t).p(px(16.)).child(
                            div()
                                .text_size(px(13.))
                                .line_height(px(20.))
                                .text_color(t.c("shell-text"))
                                .child(about.clone()),
                        ),
                    ),
            );
        }

        out
    }

    fn render_spec_runs_card(&self, spec: &ServerSpecSummary, t: Theme) -> Div {
        let mut list = card_surface(t).overflow_hidden().child(
            row()
                .w_full()
                .px(px(14.))
                .py(px(12.))
                .gap(px(10.))
                .child(icon(
                    if spec.spec_type == "http" {
                        "LinkSquare02Icon"
                    } else {
                        "CommandLineIcon"
                    },
                    15.,
                    t.c("shell-muted"),
                ))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(text_medium(if spec.spec_type == "http" {
                                    t.tr("Connects to remote endpoint", "连接远程地址")
                                } else {
                                    t.tr("Runs local command", "运行本机命令")
                                }))
                                .text_color(t.c("shell-ink"))
                                .child(if spec.spec_type == "http" {
                                    t.tr("Connects to remote endpoint", "连接远程地址")
                                } else {
                                    t.tr("Runs local command", "运行本机命令")
                                }),
                        )
                        .child(
                            div()
                                .font_family("JetBrains Mono")
                                .text_size(px(12.))
                                .text_color(t.c("shell-muted"))
                                .child(spec.runs_preview.clone()),
                        ),
                ),
        );

        if spec.has_oauth {
            list = list.child(
                row()
                    .w_full()
                    .px(px(14.))
                    .py(px(12.))
                    .gap(px(10.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(icon("Shield01Icon", 15., t.c("shell-muted")))
                    .child(
                        col()
                            .flex_1()
                            .gap(px(2.))
                            .child(div().text_size(px(13.)).text_color(t.c("shell-ink")).child(
                                if spec.oauth_flow.as_deref() == Some("device") {
                                    t.tr("Signs in with device code", "使用设备码登录授权")
                                } else {
                                    t.tr("Signs in with browser OAuth", "使用浏览器 OAuth 授权")
                                },
                            ))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("shell-muted"))
                                    .child(t.tr(
                                        "Tokens stay encrypted in the local host keychain.",
                                        "授权令牌加密保存在本机宿主钥匙串中。",
                                    )),
                            ),
                    ),
            );
        }

        for input in &spec.inputs {
            let badge = if input.required {
                t.tr("Required", "必填")
            } else {
                t.tr("Optional", "可选")
            };
            list = list.child(
                row()
                    .w_full()
                    .px(px(14.))
                    .py(px(10.))
                    .gap(px(10.))
                    .justify_between()
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(8.))
                            .child(icon(
                                if input.secret {
                                    "Key01Icon"
                                } else {
                                    "Settings02Icon"
                                },
                                14.,
                                t.c("shell-muted"),
                            ))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .text_color(t.c("shell-ink"))
                                            .child(input.label.clone()),
                                    )
                                    .when(!input.description.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .text_size(px(11.5))
                                                .text_color(t.c("shell-muted"))
                                                .child(input.description.clone()),
                                        )
                                    }),
                            ),
                    )
                    .child(status_pill(
                        t,
                        badge,
                        if input.required {
                            PillTone::Warn
                        } else {
                            PillTone::Neutral
                        },
                    )),
            );
        }

        col()
            .gap(px(8.))
            .child(section_heading(
                t.tr("What it runs & needs", "运行方式与所需配置"),
                t,
            ))
            .child(list)
    }

    fn render_installed_server_page(
        &self,
        detail: &ServerDetail,
        narrow: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let Some(inst) = detail.installed.as_ref() else {
            return self.render_missing_server_card(cx);
        };
        let status = detail.status.as_ref();
        let spec = detail.spec.as_ref();
        let busy = self.live_market.servers.is_mutating();
        let sid = detail.server_id.clone();
        let tile = tile_for_brand(detail.brand.as_deref(), &detail.server_id, "mcp");

        let (pill_label, pill_tone) = if !inst.on {
            (t.tr("Off", "已停用").to_owned(), PillTone::Neutral)
        } else if let Some(st) = status {
            if st.pending_tool_changes > 0 {
                (
                    if t.zh {
                        format!("{} 项工具变更", st.pending_tool_changes)
                    } else {
                        format!("{} tool change(s)", st.pending_tool_changes)
                    },
                    PillTone::Warn,
                )
            } else if st.connection_state.as_deref() == Some("connected")
                && let Some(acct) = st.connection_account.as_deref()
            {
                (
                    if t.zh {
                        format!("已登录：{acct}")
                    } else {
                        format!("Signed in: {acct}")
                    },
                    PillTone::Ok,
                )
            } else {
                mcp_run_state_pill(&st.run_state, st.instances, t)
            }
        } else {
            (t.tr("Ready", "就绪").to_owned(), PillTone::Ok)
        };

        let sid_toggle = sid.clone();
        let current_on = inst.on;
        let sid_check = sid.clone();
        let sid_reconnect = sid.clone();
        let sid_calls = sid.clone();
        let sid_logs = sid.clone();
        let detail_settings = detail.clone();
        let detail_keys = detail.clone();
        let runs_copy = spec.map(|s| s.runs_preview.clone());

        let has_oauth = spec.is_some_and(|s| s.has_oauth);
        let conn_state = status.and_then(|s| s.connection_state.as_deref());
        let show_prominent_oauth =
            has_oauth && (detail.oauth.is_some() || conn_state != Some("connected"));
        let has_inputs = spec.is_some_and(|s| !s.inputs.is_empty());

        let mut hero_actions = row().flex_wrap().gap(px(6.));
        if let Some(upd) = inst.update_version.clone()
            && let Some(lid) = detail.listing_id.clone()
        {
            let use_bundle = detail.has_bundle;
            hero_actions = hero_actions.child(
                button_base(
                    "srv-update-community",
                    if t.zh {
                        format!("更新至 {upd}")
                    } else {
                        format!("Update to {upd}")
                    },
                    Some("RefreshIcon"),
                    BtnVariant::Primary,
                    BtnSize::Sm,
                    t,
                )
                .when(busy, |el| el.opacity(0.5))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if use_bundle {
                        this.send_servers_action(
                            json!({
                                "action": "servers.bundlePrepare",
                                "source": "community",
                                "listingId": lid,
                                "update": true,
                                "autoCommitIfReady": true,
                            }),
                            PendingKind::BundlePrepare,
                            cx,
                        );
                    } else {
                        this.send_servers_action(
                            json!({
                                "action": "servers.installCommunity",
                                "listingId": lid,
                                "update": true,
                            }),
                            PendingKind::InstallCommunity,
                            cx,
                        );
                    }
                    cx.notify();
                })),
            );
        }
        let is_http = spec.is_some_and(|s| s.spec_type == "http");
        let needs_sign_in = status.is_some_and(|s| {
            s.run_state == "needs-sign-in" || s.check_state.as_deref() == Some("needs-sign-in")
        });
        if needs_sign_in && !has_oauth && is_http && detail.can_mutate {
            let sid_detect = sid.clone();
            hero_actions = hero_actions.child(
                button_base(
                    "srv-detect-sign-in-hero",
                    if busy {
                        t.tr("Checking…", "探测中…")
                    } else {
                        t.tr("Sign in", "登录")
                    },
                    Some("Key01Icon"),
                    BtnVariant::Primary,
                    BtnSize::Sm,
                    t,
                )
                .when(busy, |el| el.opacity(0.5))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.send_servers_action(
                        json!({
                            "action": "servers.detectSignIn",
                            "serverId": sid_detect,
                            "autoConnect": true,
                        }),
                        PendingKind::DetectSignIn,
                        cx,
                    );
                    cx.notify();
                })),
            );
        }
        if detail.tool_changes.is_some() {
            hero_actions = hero_actions.child(
                button_base(
                    "srv-review-tools-hero",
                    t.tr("Review tools", "审核工具变更"),
                    Some("Shield01Icon"),
                    BtnVariant::Primary,
                    BtnSize::Sm,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.live_market.servers.active_panel = Some(ActivePanel::ToolDiffs);
                    cx.notify();
                })),
            );
        }
        hero_actions = hero_actions
            .child(status_pill(t, pill_label, pill_tone))
            .when(detail.can_mutate, |el| {
                el.child(
                    toggle_switch("srv-on-switch", current_on, t).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.send_servers_action(
                                json!({
                                    "action": "servers.setOn",
                                    "serverId": sid_toggle,
                                    "on": !current_on,
                                }),
                                PendingKind::Mutate,
                                cx,
                            );
                            cx.notify();
                        },
                    )),
                )
            });

        let hero = row()
            .w_full()
            .items_start()
            .justify_between()
            .flex_wrap()
            .gap(px(14.))
            .child(
                row()
                    .flex_1()
                    .min_w(px(if narrow { 200. } else { 260. }))
                    .items_start()
                    .gap(px(14.))
                    .child(item_tile(tile, true, t))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(4.))
                            .child(
                                row()
                                    .flex_wrap()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .text_size(px(21.))
                                            .font_weight(text_medium(&detail.title))
                                            .text_color(t.c("shell-strong"))
                                            .child(detail.title.clone()),
                                    )
                                    .when(detail.official, |el| el.child(verified_badge(t))),
                            )
                            .child(
                                row()
                                    .flex_wrap()
                                    .gap(px(6.))
                                    .text_size(px(12.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(detail.publisher.clone())
                                    .child("·")
                                    .child(t.tr("MCP server", "MCP 服务器"))
                                    .when(inst.from_plugin, |el| {
                                        el.child(status_pill(
                                            t,
                                            t.tr("Plugin", "插件自带"),
                                            PillTone::Info,
                                        ))
                                    }),
                            )
                            .when(!detail.description.is_empty(), |el| {
                                el.child(
                                    div()
                                        .mt(px(4.))
                                        .text_size(px(13.))
                                        .line_height(px(19.5))
                                        .text_color(t.c("shell-text"))
                                        .child(detail.description.clone()),
                                )
                            }),
                    ),
            )
            .child(hero_actions);

        // Action toolbar (Check, Reconnect, Calls, Logs, Settings, Keys, Terminal, Copy)
        let toolbar = row()
            .w_full()
            .flex_wrap()
            .gap(px(6.))
            .child(
                button_base(
                    "srv-act-check",
                    t.tr("Check", "检测连接"),
                    Some("RefreshIcon"),
                    BtnVariant::Secondary,
                    BtnSize::Sm,
                    t,
                )
                .when(busy, |el| el.opacity(0.5))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.send_servers_action(
                        json!({ "action": "servers.check", "serverId": sid_check }),
                        PendingKind::Check,
                        cx,
                    );
                    cx.notify();
                })),
            )
            .child(
                button_base(
                    "srv-act-reconnect",
                    t.tr("Reconnect", "重连"),
                    Some("PlugSocketIcon"),
                    BtnVariant::Secondary,
                    BtnSize::Sm,
                    t,
                )
                .when(busy, |el| el.opacity(0.5))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.send_servers_action(
                        json!({ "action": "servers.reconnect", "serverId": sid_reconnect }),
                        PendingKind::Reconnect,
                        cx,
                    );
                    cx.notify();
                })),
            )
            .child(
                button_base(
                    "srv-act-calls",
                    t.tr("Calls", "调用记录"),
                    Some("TimeScheduleIcon"),
                    BtnVariant::Secondary,
                    BtnSize::Sm,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.live_market.servers.active_panel = Some(ActivePanel::Calls);
                    this.request_server_calls(sid_calls.clone(), cx);
                    cx.notify();
                })),
            )
            .when(spec.is_some_and(|s| s.spec_type == "stdio"), |el| {
                el.child(
                    button_base(
                        "srv-act-logs",
                        t.tr("Logs", "进程日志"),
                        Some("CommandLineIcon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_market.servers.active_panel = Some(ActivePanel::Logs);
                        this.request_server_logs(sid_logs.clone(), cx);
                        cx.notify();
                    })),
                )
            })
            .when(detail.can_mutate, |el| {
                el.child(
                    button_base(
                        "srv-act-settings",
                        t.tr("Settings", "高级设置"),
                        Some("Settings02Icon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.prepare_endpoint_inputs(&detail_settings, window, cx);
                        this.live_market.servers.active_panel = Some(ActivePanel::Settings);
                        cx.notify();
                    })),
                )
            })
            .when(has_inputs && detail.can_mutate, |el| {
                el.child(
                    button_base(
                        "srv-act-keys",
                        t.tr("Keys", "密钥配置"),
                        Some("Key01Icon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(sp) = detail_keys.spec.as_ref() {
                            this.prepare_key_inputs(&sp.inputs, window, cx);
                        }
                        this.live_market.servers.active_panel = Some(ActivePanel::Keys);
                        cx.notify();
                    })),
                )
            })
            .when_some(runs_copy, |el, target_str| {
                el.child(
                    button_base(
                        "srv-act-copy",
                        t.tr("Copy target", "复制目标"),
                        Some("Copy01Icon"),
                        BtnVariant::Ghost,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(target_str.clone()));
                        this.notice(this.theme.tr("Copied.", "已复制。"), cx);
                    })),
                )
            });

        let mut page = col().w_full().gap(px(16.)).child(hero).child(toolbar);

        if show_prominent_oauth {
            page = page.child(self.render_oauth_card(detail, false, cx));
        }

        // Who can use it + Also in the terminal
        page = page.child(self.render_who_can_use_card(detail, inst, cx));

        // Tools section
        page = page.child(self.render_tools_section(detail, cx));

        // Account & Keys section
        if (has_oauth && !show_prominent_oauth) || has_inputs {
            page = page.child(self.render_account_and_keys_section(
                detail,
                inst,
                !show_prominent_oauth && has_oauth,
                cx,
            ));
        }

        // Running instances section
        if !detail.instances.is_empty() {
            page = page.child(self.render_instances_section(detail, cx));
        }

        // Version, Check Updates & Uninstall section
        page = page.child(self.render_version_and_uninstall_section(detail, inst, cx));

        page
    }

    pub(super) fn render_oauth_card(
        &self,
        detail: &ServerDetail,
        compact_connected: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let sid = detail.server_id.clone();
        let busy = self.live_market.servers.is_mutating();
        let now = now_unix_ms();
        let conn = detail
            .status
            .as_ref()
            .and_then(|s| s.connection_state.as_deref());
        let acct = detail
            .status
            .as_ref()
            .and_then(|s| s.connection_account.as_deref());
        let flow = detail.oauth.as_ref();

        let mut card = card_surface(t).p(px(14.)).gap(px(10.));

        if compact_connected && conn == Some("connected") {
            let label = match acct {
                Some(a) if t.zh => format!("已登录账号：{a}"),
                Some(a) => format!("Signed in as {a}"),
                None => t.tr("Connected via OAuth", "已通过 OAuth 登录").to_owned(),
            };
            return card.child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(icon("Shield01Icon", 15., t.c("success")))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(t.c("shell-ink"))
                                    .child(label),
                            ),
                    )
                    .child(
                        button_base(
                            "srv-oauth-disconnect-open",
                            t.tr("Disconnect", "断开授权"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.servers.active_panel =
                                Some(ActivePanel::OAuthDisconnectConfirm);
                            cx.notify();
                        })),
                    ),
            );
        }

        if let Some(oauth) = flow
            && oauth.is_active_waiting(now)
        {
            card = card.child(self.render_oauth_waiting_inner(&sid, oauth, now, busy, cx));
        } else {
            let err_text = flow
                .and_then(|f| f.error_code.as_deref())
                .map(|c| mcp_oauth_error_label(c, t));
            let sid_conn = sid.clone();
            card = card.child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(10.))
                    .child(
                        col()
                            .flex_1()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(text_medium(t.tr("Sign in required", "需要登录授权")))
                                    .text_color(t.c("shell-strong"))
                                    .child(t.tr("Sign in required", "需要登录授权")),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(if err_text.is_some() {
                                        t.c("tone-red")
                                    } else {
                                        t.c("shell-muted")
                                    })
                                    .child(err_text.unwrap_or_else(|| {
                                        t.tr(
                                            "Sign in once so every selected agent can use this server.",
                                            "登录一次后，所有已选智能体均可直接使用此服务器。",
                                        )
                                    })),
                            ),
                    )
                    .child(
                        button_base(
                            "srv-oauth-connect",
                            if busy {
                                t.tr("Starting…", "发起中…")
                            } else {
                                t.tr("Sign in", "登录授权")
                            },
                            Some("Shield01Icon"),
                            BtnVariant::Primary,
                            BtnSize::Sm,
                            t,
                        )
                        .when(busy, |el| el.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.send_servers_action(
                                json!({ "action": "servers.oauthConnect", "serverId": sid_conn }),
                                PendingKind::OAuthConnect,
                                cx,
                            );
                            cx.notify();
                        })),
                    ),
            );
        }

        col()
            .gap(px(8.))
            .child(section_heading(t.tr("Account", "账号授权"), t))
            .child(card)
    }

    fn render_oauth_waiting_inner(
        &self,
        sid: &str,
        oauth: &ServerOAuthState,
        now: u64,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let sid_reopen = sid.to_owned();
        let sid_cancel = sid.to_owned();
        let mut block = col().w_full().gap(px(8.));

        if let Some(code) = oauth.active_user_code(now) {
            let code_owned = code.to_owned();
            let sid_copy = sid.to_owned();
            let copied = self.live_market.servers.oauth_code_copied.as_deref() == Some(sid);
            block = block
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.c("shell-muted"))
                        .child(if let Some(loc) = oauth.verification_location.as_deref() {
                            if t.zh {
                                format!("请在浏览器打开 {loc} 并输入设备码：")
                            } else {
                                format!("Open {loc} in your browser and enter this code:")
                            }
                        } else {
                            t.tr(
                                "Enter this device code in your browser:",
                                "请在浏览器输入设备码：",
                            )
                            .to_owned()
                        }),
                )
                .child(
                    row()
                        .gap(px(8.))
                        .child(
                            div()
                                .px(px(12.))
                                .py(px(6.))
                                .rounded(px(7.))
                                .bg(t.c("bg-code-block"))
                                .font_family("JetBrains Mono")
                                .text_size(px(15.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("shell-strong"))
                                .child(code_owned.clone()),
                        )
                        .child(
                            button_base(
                                "srv-oauth-copy-code",
                                if copied {
                                    t.tr("Copied", "已复制")
                                } else {
                                    t.tr("Copy code", "复制设备码")
                                },
                                Some("Copy01Icon"),
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        code_owned.clone(),
                                    ));
                                    this.live_market.servers.oauth_code_copied =
                                        Some(sid_copy.clone());
                                    cx.notify();
                                },
                            )),
                        ),
                );
        } else {
            block = block.child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("shell-muted"))
                    .child(if oauth.opened_on_host {
                        t.tr(
                            "Finish sign-in in the browser window that opened on this computer.",
                            "请在系统默认浏览器中完成登录授权。",
                        )
                    } else {
                        t.tr(
                            "Waiting for OAuth sign-in to complete…",
                            "正在等待 OAuth 登录授权完成…",
                        )
                    }),
            );
        }

        block.child(
            row()
                .gap(px(8.))
                .when(oauth.kind.as_deref() == Some("browser"), |el| {
                    el.child(
                        button_base(
                            "srv-oauth-reopen",
                            t.tr("Open browser again", "重新打开浏览器"),
                            Some("Globe02Icon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .when(busy, |b| b.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.send_servers_action(
                                json!({ "action": "servers.oauthReopen", "serverId": sid_reopen }),
                                PendingKind::OAuthReopen,
                                cx,
                            );
                            cx.notify();
                        })),
                    )
                })
                .child(
                    button_base(
                        "srv-oauth-cancel",
                        t.tr("Cancel", "取消"),
                        Some("Cancel01Icon"),
                        BtnVariant::Ghost,
                        BtnSize::Sm,
                        t,
                    )
                    .when(busy, |b| b.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.send_servers_action(
                            json!({ "action": "servers.oauthCancel", "serverId": sid_cancel }),
                            PendingKind::OAuthCancel,
                            cx,
                        );
                        cx.notify();
                    })),
                ),
        )
    }

    fn render_who_can_use_card(
        &self,
        detail: &ServerDetail,
        inst: &InstalledServerInfo,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let sid = detail.server_id.clone();
        let all_agents = inst.agents.is_all();
        let all_ids: Vec<String> = detail
            .available_agents
            .iter()
            .map(|a| a.id.clone())
            .collect();
        let sid_all = sid.clone();
        let all_ids_for_toggle = all_ids.clone();

        let has_terminal_takeover = detail.terminal_summary.active_count > 0;
        let terminal_checked = has_terminal_takeover && inst.terminal;
        let sid_term = sid.clone();
        let terminal_sub = if has_terminal_takeover {
            let names: Vec<&str> = detail
                .terminal_summary
                .active_targets
                .iter()
                .map(|x| x.label.as_str())
                .collect();
            let joined = names.join(", ");
            if t.zh {
                format!("已同步至终端/应用：{joined}")
            } else {
                format!("Active in: {joined}")
            }
        } else {
            t.tr(
                "Turn on terminal takeover to share this server with CLI agents and desktop apps.",
                "开启终端接入后，可在命令行智能体与其他桌面应用中复用此服务器。",
            )
            .to_owned()
        };

        let mut list = card_surface(t).overflow_hidden().child(
            row()
                .w_full()
                .px(px(14.))
                .py(px(12.))
                .justify_between()
                .gap(px(10.))
                .child(
                    col()
                        .flex_1()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(text_medium(t.tr("All agents", "全部智能体")))
                                .text_color(t.c("shell-ink"))
                                .child(t.tr("All agents", "全部智能体")),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-muted"))
                                .child(t.tr(
                                "Every current and future agent on this computer gets this server.",
                                "本机现有及后续新增的智能体都将自动获得此服务器。",
                            )),
                        ),
                )
                .when(detail.can_mutate, |el| {
                    el.child(
                        toggle_switch("srv-all-agents-switch", all_agents, t).on_click(
                            cx.listener(move |this, _, _, cx| {
                                let next_agents = if all_agents {
                                    json!(all_ids_for_toggle)
                                } else {
                                    json!("all")
                                };
                                this.send_servers_action(
                                    json!({
                                        "action": "servers.setAgents",
                                        "serverId": sid_all,
                                        "agents": next_agents,
                                    }),
                                    PendingKind::Mutate,
                                    cx,
                                );
                                cx.notify();
                            }),
                        ),
                    )
                }),
        );

        if !all_agents && !detail.available_agents.is_empty() {
            let mut pills = row()
                .w_full()
                .px(px(14.))
                .py(px(10.))
                .flex_wrap()
                .gap(px(6.))
                .border_t_1()
                .border_color(t.c("border-subtle"));
            for (idx, agent) in detail.available_agents.iter().enumerate() {
                let selected = inst.agents.includes(&agent.id);
                let agent_id = agent.id.clone();
                let current_list = inst.agents.to_list(&all_ids);
                let sid_ag = sid.clone();
                let chip_label = match agent.tokens {
                    Some(tok) if tok > 0 => format!("{} ({tok} tok)", agent.name),
                    _ => agent.name.clone(),
                };
                pills = pills.child(
                    row()
                        .id(("srv-agent-pill", idx))
                        .h(px(28.))
                        .px(px(10.))
                        .gap(px(6.))
                        .rounded(px(7.))
                        .cursor_pointer()
                        .bg(if selected {
                            t.c("control-on-tint")
                        } else {
                            t.c("bg-subtle")
                        })
                        .border_1()
                        .border_color(if selected {
                            t.c("control-on")
                        } else {
                            t.c("border-subtle")
                        })
                        .text_size(px(12.))
                        .text_color(if selected {
                            t.c("control-on")
                        } else {
                            t.c("shell-muted")
                        })
                        .child(icon(
                            host_live::mark(&agent.id),
                            13.,
                            if selected {
                                t.c("control-on")
                            } else {
                                t.c("shell-muted")
                            },
                        ))
                        .child(chip_label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let mut next = current_list.clone();
                            if selected {
                                next.retain(|id| id != &agent_id);
                            } else if !next.iter().any(|id| id == &agent_id) {
                                next.push(agent_id.clone());
                            }
                            this.send_servers_action(
                                json!({
                                    "action": "servers.setAgents",
                                    "serverId": sid_ag,
                                    "agents": next,
                                }),
                                PendingKind::Mutate,
                                cx,
                            );
                            cx.notify();
                        })),
                );
            }
            list = list.child(pills);
        }

        // Also in the terminal row
        list = list.child(
            row()
                .w_full()
                .px(px(14.))
                .py(px(12.))
                .justify_between()
                .flex_wrap()
                .gap(px(10.))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .child(
                    col()
                        .flex_1()
                        .min_w(px(200.))
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(text_medium(
                                    t.tr("Also in the terminal", "同步到终端与外部应用"),
                                ))
                                .text_color(t.c("shell-ink"))
                                .child(t.tr("Also in the terminal", "同步到终端与外部应用")),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-muted"))
                                .child(terminal_sub),
                        ),
                )
                .child(
                    row()
                        .gap(px(8.))
                        .child(
                            button_base(
                                "srv-manage-terminals",
                                t.tr("Manage terminals…", "管理终端接入…"),
                                Some("ComputerIcon"),
                                BtnVariant::Secondary,
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_market.servers.active_panel = Some(ActivePanel::Terminal);
                                this.request_server_terminal_list(cx);
                                cx.notify();
                            })),
                        )
                        .when(detail.can_mutate, |el| {
                            el.child(
                                toggle_switch("srv-terminal-switch", terminal_checked, t).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        if !has_terminal_takeover {
                                            this.live_market.servers.active_panel =
                                                Some(ActivePanel::Terminal);
                                            this.request_server_terminal_list(cx);
                                        } else {
                                            this.send_servers_action(
                                                json!({
                                                    "action": "servers.setTerminal",
                                                    "serverId": sid_term,
                                                    "terminal": !terminal_checked,
                                                }),
                                                PendingKind::Mutate,
                                                cx,
                                            );
                                        }
                                        cx.notify();
                                    }),
                                ),
                            )
                        }),
                ),
        );

        col()
            .gap(px(8.))
            .child(section_heading(
                t.tr("Who can use it", "适用范围与终端接入"),
                t,
            ))
            .child(list)
    }

    fn render_tools_section(&self, detail: &ServerDetail, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let sid = detail.server_id.clone();
        let tools = detail.tools.as_deref();
        let title_str = if let Some(list) = tools {
            let on_count = list.iter().filter(|x| !x.off && !x.held).count();
            if t.zh {
                format!("工具 ({on_count}/{})", list.len())
            } else {
                format!("Tools ({on_count}/{})", list.len())
            }
        } else {
            t.tr("Tools", "工具").to_owned()
        };

        let mut card = card_surface(t).overflow_hidden();

        if let Some(changes) = detail.tool_changes.as_ref() {
            let count = changes.added.len() + changes.changed.len();
            card = card.child(
                row()
                    .w_full()
                    .px(px(14.))
                    .py(px(10.))
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.))
                    .bg(t.c("tone-amber-fill"))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(icon("Shield01Icon", 15., t.c("tone-amber")))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(t.c("tone-amber"))
                                    .child(if t.zh {
                                        format!("有 {count} 项新增或变更的工具需要审核后才能启用。")
                                    } else {
                                        format!("{count} added or changed tool(s) require review before enabling.")
                                    }),
                            ),
                    )
                    .child(
                        button_base(
                            "srv-tools-review-btn",
                            t.tr("Review changes", "审核变更"),
                            Some("Shield01Icon"),
                            BtnVariant::Primary,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.servers.active_panel = Some(ActivePanel::ToolDiffs);
                            cx.notify();
                        })),
                    ),
            );
        }

        let Some(all_tools) = tools else {
            let sid_chk = sid.clone();
            card = card.child(
                row()
                    .w_full()
                    .px(px(14.))
                    .py(px(14.))
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Tools have not been listed yet. Check the server connection to load tools.",
                                "尚未获取到工具列表，请点击检测连接以拉取工具。",
                            )),
                    )
                    .child(
                        button_base(
                            "srv-tools-check",
                            t.tr("Check now", "立即检测"),
                            Some("RefreshIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.send_servers_action(
                                json!({ "action": "servers.check", "serverId": sid_chk }),
                                PendingKind::Check,
                                cx,
                            );
                            cx.notify();
                        })),
                    ),
            );
            return col()
                .gap(px(8.))
                .child(section_heading(title_str, t))
                .child(card);
        };

        if all_tools.is_empty() {
            card = card.child(
                div()
                    .px(px(14.))
                    .py(px(14.))
                    .text_size(px(12.5))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("This server reported no tools.", "该服务器未声明任何工具。")),
            );
            return col()
                .gap(px(8.))
                .child(section_heading(title_str, t))
                .child(card);
        }

        let needle = self
            .live_market
            .servers
            .tool_search
            .as_ref()
            .map(|inp| inp.read(cx).value().trim().to_lowercase())
            .unwrap_or_default();
        let filter = self.live_market.servers.tool_filter;
        let show_all = self.live_market.servers.show_all_tools || !needle.is_empty();

        if (show_all || all_tools.len() > INITIAL_TOOLS_SHOWN)
            && let Some(search_inp) = self.live_market.servers.tool_search.as_ref()
        {
            let filter_pills = row().flex_wrap().gap(px(4.)).children(
                [
                    (ToolFilter::All, t.tr("All", "全部")),
                    (ToolFilter::On, t.tr("On", "已启")),
                    (ToolFilter::Off, t.tr("Off", "已停")),
                    (ToolFilter::Held, t.tr("Held", "待审")),
                ]
                .into_iter()
                .enumerate()
                .map(|(i, (f, lbl))| {
                    let active = filter == f;
                    button_base(
                        ("srv-tool-filter", i),
                        lbl,
                        None,
                        if active {
                            BtnVariant::SolidInk
                        } else {
                            BtnVariant::Ghost
                        },
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_market.servers.tool_filter = f;
                        cx.notify();
                    }))
                }),
            );
            card = card.child(
                row()
                    .w_full()
                    .px(px(14.))
                    .py(px(10.))
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(div().flex_1().min_w(px(160.)).child(kettu_input(
                        search_inp,
                        Some("Search01Icon"),
                        true,
                        30.,
                        t,
                    )))
                    .child(filter_pills),
            );
        }

        let filtered: Vec<&ServerToolRow> = all_tools
            .iter()
            .filter(|tool| {
                let filter_ok = match filter {
                    ToolFilter::All => true,
                    ToolFilter::On => !tool.off && !tool.held,
                    ToolFilter::Off => tool.off && !tool.held,
                    ToolFilter::Held => tool.held,
                };
                filter_ok
                    && (needle.is_empty()
                        || tool.name.to_lowercase().contains(&needle)
                        || tool.summary.to_lowercase().contains(&needle))
            })
            .collect();

        let visible_len = if show_all {
            filtered.len()
        } else {
            filtered.len().min(INITIAL_TOOLS_SHOWN)
        };
        let hidden = filtered.len().saturating_sub(visible_len);

        for (idx, tool) in filtered.iter().take(visible_len).enumerate() {
            let sid_tool = sid.clone();
            let tool_name = tool.name.clone();
            let is_on = !tool.off;
            card = card.child(
                row()
                    .w_full()
                    .px(px(14.))
                    .py(px(10.))
                    .justify_between()
                    .gap(px(10.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .when(tool.off, |el| el.opacity(0.65))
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
                                            .font_family("JetBrains Mono")
                                            .text_size(px(12.5))
                                            .text_color(t.c("shell-ink"))
                                            .child(tool.name.clone()),
                                    )
                                    .children(tool.tags.iter().map(|tag| {
                                        let tone = match tag.as_str() {
                                            "deletes" => PillTone::Bad,
                                            "changes" => PillTone::Warn,
                                            _ => PillTone::Neutral,
                                        };
                                        status_pill(t, tag.clone(), tone)
                                    }))
                                    .when_some(tool.change.as_ref(), |el, ch| {
                                        el.child(status_pill(t, ch.clone(), PillTone::Warn))
                                    }),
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
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(t.c("shell-faint"))
                                    .child(format_bytes(tool.bytes)),
                            )
                            .child(if tool.held {
                                row()
                                    .px(px(6.))
                                    .child(icon("SquareLock02Icon", 15., t.c("tone-amber")))
                                    .into_any_element()
                            } else if detail.can_mutate {
                                toggle_switch(("srv-tool-sw", idx), is_on, t)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.send_servers_action(
                                            json!({
                                                "action": "servers.setToolOff",
                                                "serverId": sid_tool,
                                                "toolName": tool_name,
                                                "off": is_on,
                                            }),
                                            PendingKind::Mutate,
                                            cx,
                                        );
                                        cx.notify();
                                    }))
                                    .into_any_element()
                            } else {
                                status_pill(
                                    t,
                                    if is_on {
                                        t.tr("On", "已启")
                                    } else {
                                        t.tr("Off", "已停")
                                    },
                                    if is_on {
                                        PillTone::Ok
                                    } else {
                                        PillTone::Neutral
                                    },
                                )
                                .into_any_element()
                            }),
                    ),
            );
        }

        if hidden > 0
            || (self.live_market.servers.show_all_tools && all_tools.len() > INITIAL_TOOLS_SHOWN)
        {
            let toggle_label = if self.live_market.servers.show_all_tools {
                t.tr("Show fewer tools", "收起部分工具").to_owned()
            } else if t.zh {
                format!("展开其余 {hidden} 项工具")
            } else {
                format!("Show {hidden} more tool(s)")
            };
            card = card.child(
                row()
                    .w_full()
                    .px(px(14.))
                    .py(px(8.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        button_base(
                            "srv-tools-toggle-more",
                            toggle_label,
                            Some("ArrowDown01Icon"),
                            BtnVariant::Ghost,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.servers.show_all_tools =
                                !this.live_market.servers.show_all_tools;
                            cx.notify();
                        })),
                    ),
            );
        }

        col()
            .gap(px(8.))
            .child(section_heading(title_str, t))
            .child(card)
    }

    fn render_account_and_keys_section(
        &self,
        detail: &ServerDetail,
        inst: &InstalledServerInfo,
        show_compact_oauth: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let inputs = detail
            .spec
            .as_ref()
            .map(|s| s.inputs.as_slice())
            .unwrap_or(&[]);
        let mut group = col()
            .gap(px(8.))
            .child(section_heading(t.tr("Account & keys", "账号与密钥"), t));

        if show_compact_oauth {
            group = group.child(self.render_oauth_card(detail, true, cx));
        }

        if !inputs.is_empty() {
            let set_count = inputs
                .iter()
                .filter(|inp| inst.keys_set.iter().any(|k| k == &inp.name))
                .count();
            let detail_keys = detail.clone();
            group = group.child(
                card_surface(t).p(px(14.)).child(
                    row()
                        .w_full()
                        .justify_between()
                        .flex_wrap()
                        .gap(px(10.))
                        .child(
                            col()
                                .flex_1()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .font_weight(text_medium(t.tr("API keys & settings", "密钥与输入参数")))
                                        .text_color(t.c("shell-ink"))
                                        .child(t.tr("API keys & settings", "密钥与输入参数")),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(t.c("shell-muted"))
                                        .child(if t.zh {
                                            format!("已配置 {set_count} / {} 项（加密存储于本机宿主钥匙串）", inputs.len())
                                        } else {
                                            format!("{set_count} of {} configured (stored encrypted in host keychain)", inputs.len())
                                        }),
                                ),
                        )
                        .when(detail.can_mutate, |el| {
                            el.child(
                                button_base(
                                    "srv-open-keys-btn",
                                    t.tr("Change keys", "修改密钥"),
                                    Some("Key01Icon"),
                                    BtnVariant::Secondary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if let Some(sp) = detail_keys.spec.as_ref() {
                                        this.prepare_key_inputs(&sp.inputs, window, cx);
                                    }
                                    this.live_market.servers.active_panel =
                                        Some(ActivePanel::Keys);
                                    cx.notify();
                                })),
                            )
                        }),
                ),
            );
        }

        group
    }

    pub(super) fn render_instances_section(
        &self,
        detail: &ServerDetail,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let sid = detail.server_id.clone();
        let busy = self.live_market.servers.is_mutating();

        let mut list = card_surface(t).overflow_hidden();
        for (idx, inst) in detail.instances.iter().enumerate() {
            let sid_stop = sid.clone();
            let handle = inst.handle.clone();
            let title = match inst.sharing.as_str() {
                "all" => t
                    .tr("Shared across all sessions", "全局共享实例")
                    .to_owned(),
                "folder" => {
                    if t.zh {
                        format!("目录共享：{}", inst.folder_label)
                    } else {
                        format!("Folder shared: {}", inst.folder_label)
                    }
                }
                _ if inst.for_current_session => t.tr("Current session", "当前会话实例").to_owned(),
                _ => {
                    if inst.folder_label.is_empty() {
                        t.tr("Session instance", "会话实例").to_owned()
                    } else {
                        inst.folder_label.clone()
                    }
                }
            };
            let mut facts: Vec<String> = Vec::new();
            if let Some(ts) = inst.started_at {
                facts.push(format!("{} {}", t.tr("Started", "启动"), format_utc_hm(ts)));
            }
            if let Some(ts) = inst.last_call_at {
                facts.push(format!(
                    "{} {}",
                    t.tr("Last call", "最近调用"),
                    format_utc_hm(ts)
                ));
            }
            if let Some(ts) = inst.stops_at {
                facts.push(format!(
                    "{} {}",
                    t.tr("Stops", "自动停止"),
                    format_utc_hm(ts)
                ));
            }

            list = list.child(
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
                                            .text_color(t.c("shell-ink"))
                                            .child(title),
                                    )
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
                                    )),
                            )
                            .when(!facts.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.c("shell-muted"))
                                        .child(facts.join(" · ")),
                                )
                            }),
                    )
                    .when(inst.running, |el| {
                        el.child(
                            button_base(
                                ("srv-stop-inst", idx),
                                t.tr("Stop", "停止"),
                                Some("Cancel01Icon"),
                                BtnVariant::Secondary,
                                BtnSize::Xs,
                                t,
                            )
                            .when(busy, |b| b.opacity(0.5))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.send_servers_action(
                                        json!({
                                            "action": "servers.stop",
                                            "serverId": sid_stop,
                                            "instanceHandle": handle,
                                        }),
                                        PendingKind::StopInstance,
                                        cx,
                                    );
                                    cx.notify();
                                },
                            )),
                        )
                    }),
            );
        }

        col()
            .gap(px(8.))
            .child(section_heading(t.tr("Running instances", "运行中实例"), t))
            .child(list)
    }

    fn render_version_and_uninstall_section(
        &self,
        detail: &ServerDetail,
        inst: &InstalledServerInfo,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let sid_upd = detail.server_id.clone();
        let ver_title = match inst.version.as_deref() {
            Some(v) if !v.is_empty() => format!("v{v}"),
            _ => detail.title.clone(),
        };

        let mut card = card_surface(t).overflow_hidden().child(
            row()
                .w_full()
                .px(px(14.))
                .py(px(12.))
                .justify_between()
                .flex_wrap()
                .gap(px(10.))
                .child(
                    col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(text_medium(&ver_title))
                                .text_color(t.c("shell-ink"))
                                .child(ver_title),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-muted"))
                                .child(source_label(&inst.source, t)),
                        ),
                )
                .when(!inst.from_plugin && inst.source != "manual", |el| {
                    el.child(
                        button_base(
                            "srv-check-update",
                            t.tr("Check for updates", "检查更新"),
                            Some("RefreshIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.send_servers_action(
                                json!({ "action": "servers.checkUpdate", "serverId": sid_upd }),
                                PendingKind::CheckUpdate,
                                cx,
                            );
                            cx.notify();
                        })),
                    )
                }),
        );

        card = card.child(
            row()
                .w_full()
                .px(px(14.))
                .py(px(12.))
                .justify_between()
                .flex_wrap()
                .gap(px(10.))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .child(
                    col()
                        .flex_1()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(if inst.can_uninstall {
                                    t.c("tone-red")
                                } else {
                                    t.c("shell-ink")
                                })
                                .child(if inst.from_plugin {
                                    t.tr("Managed by plugin", "由插件统一管理")
                                } else {
                                    t.tr("Uninstall MCP server", "卸载此 MCP 服务器")
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-muted"))
                                .child(if inst.from_plugin {
                                    t.tr(
                                        "Uninstall the parent plugin to remove this server.",
                                        "此服务器随插件安装，请在所属插件页面统一卸载。",
                                    )
                                } else {
                                    t.tr(
                                        "Removes this server and prunes its stored keys on this computer.",
                                        "从本机移除此服务器并清理已保存的密钥与授权。",
                                    )
                                }),
                        ),
                )
                .when(inst.can_uninstall && detail.can_mutate, |el| {
                    el.child(
                        button_base(
                            "srv-uninstall-open",
                            t.tr("Uninstall…", "卸载…"),
                            Some("Delete02Icon"),
                            BtnVariant::Danger,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.servers.active_panel =
                                Some(ActivePanel::UninstallConfirm);
                            cx.notify();
                        })),
                    )
                }),
        );

        card
    }

    pub(super) fn open_install_panel(
        &mut self,
        detail: &ServerDetail,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.live_market.servers.install_agents_all = true;
        self.live_market.servers.install_agents_selected = detail
            .available_agents
            .iter()
            .map(|a| a.id.clone())
            .collect();
        if let Some(spec) = detail.spec.as_ref() {
            self.prepare_key_inputs(&spec.inputs, window, cx);
        }
        self.live_market.servers.active_panel = Some(ActivePanel::Install);
    }
}
