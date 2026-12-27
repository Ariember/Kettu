//! Live Marketplace directory. All host mutations stay on their review and confirmation paths.
mod directory;
mod manual_mcp;
mod navigation;
mod updates;

use std::collections::{BTreeSet, HashSet};

use gpui::prelude::*;
use gpui::{
    AnyElement, Div, FontWeight, MouseButton, SharedString, Stateful, WindowControlArea, div, px,
};

use super::cards::{
    CARD_GAP, MarketEntryView, card_columns, card_grid, card_height, render_entry_card,
};
use super::components::{
    CxAction, DiscoverUseGroup, InboxItemView, KindOverviewStatusTone, WindowAction,
    classify_community_use_group, classify_mcp_use_group, classify_skill_use_group,
    format_publisher_label, infer_mcp_category, infer_skill_scenario, render_discover_section_head,
    render_filter_chip, render_icon_refresh_button, render_import_overview_card,
    render_kind_overview_card, render_market_page_head, render_needs_inbox_button,
    render_needs_inbox_drawer, render_overview_cards_grid,
};
use super::rail::{AddMenuAction, MarketLayout, RailCounts, RailNavTarget};
use super::{CARD_INSET, market_button};
use crate::Workbench;
use crate::catalog::data::TileBrand;
use crate::catalog::widgets::{
    BtnSize, BtnVariant, PillTone, button_base, card_surface, item_tile, item_tile_sized,
    status_pill, text_medium, toggle_switch,
};
use crate::catalog::{
    InstalledFilter, MarketKindFilter, MarketSort, MarketSpace, McpCategory, SkillScenario,
};
use crate::host::live as host_live;
use crate::market_live::{
    ExtensionPanel, LiveAgentOwnPlugin, LiveAgentOwnSkill, LiveBuiltinSkill, LiveCatalogServer,
    LiveCatalogSkill, LiveCommunityItem, LiveDetailTarget, LiveInstalledPlugin,
    LiveMcpServerStatus, MarketOverview, RemoteSource, RemoteSourceState, market_error_label,
    now_unix_ms,
};
use crate::ui::{SCROLLBAR_WIDTH, Theme, col, icon, row, scrollbar};

const DISCOVER_SHELF_PREVIEW: usize = 6;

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
        "recalled" => (t.tr("Recalled", "已召回"), PillTone::Bad),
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
        "mcp-server" => t.tr("MCP server", "MCP 服务器"),
        "workflow" => t.tr("Workflow", "工作流"),
        _ => t.tr("Extension", "扩展"),
    }
}

pub(crate) fn community_matches_filter(kind: &str, filter: MarketKindFilter) -> bool {
    match filter {
        MarketKindFilter::All => matches!(
            kind,
            "agent-plugin" | "plugin" | "mcp-server" | "workflow" | "skill"
        ),
        MarketKindFilter::Plugins => kind == "agent-plugin" || kind == "plugin",
        MarketKindFilter::Skills => kind == "skill",
        MarketKindFilter::Mcp => kind == "mcp-server",
        MarketKindFilter::Workflows => kind == "workflow",
    }
}

fn contains_ci(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(needle)
}

#[derive(Clone)]
struct LiveEntryItem {
    id: String,
    tile: TileBrand,
    image_id: Option<String>,
    image_kind: Option<String>,
    title: String,
    publisher: String,
    kind_label: &'static str,
    description: String,
    handle: Option<String>,
    updated: String,
    verified: bool,
    installed: bool,
    installs: Option<u64>,
    use_group: DiscoverUseGroup,
    skill_scenario: Option<SkillScenario>,
    mcp_category: Option<McpCategory>,
    target: LiveDetailTarget,
}

impl LiveEntryItem {
    fn kind(&self) -> MarketKindFilter {
        if self.mcp_category.is_some() {
            MarketKindFilter::Mcp
        } else if self.skill_scenario.is_some() {
            MarketKindFilter::Skills
        } else if self.image_kind.as_deref() == Some("workflow") {
            MarketKindFilter::Workflows
        } else {
            MarketKindFilter::Plugins
        }
    }
}

type Shelf = (&'static str, &'static str, Vec<LiveEntryItem>);

fn home_shelves(mut entries: Vec<LiveEntryItem>, t: Theme) -> Vec<Shelf> {
    entries.retain(|item| !item.installed);
    if entries.iter().any(|item| {
        item.installs.is_some_and(|n| n > 0)
            || (item.image_id.is_some() && !item.updated.is_empty())
    }) {
        entries.sort_by_key(|item| std::cmp::Reverse(item.installs));
        let split = entries
            .iter()
            .take(DISCOVER_SHELF_PREVIEW)
            .take_while(|item| item.installs.is_some_and(|n| n > 0))
            .count();
        let mut recent = entries.split_off(split);
        recent.retain(|item| item.image_id.is_some() && !item.updated.is_empty());
        recent.sort_by(|a, b| b.updated.cmp(&a.updated));
        return vec![
            ("live-popular", t.tr("Popular", "热门"), entries),
            ("live-recent", t.tr("Recently updated", "最近更新"), recent),
        ];
    }
    // Local catalogs have no installation statistics. Keep their use-based shelves.
    let mut groups: [Vec<LiveEntryItem>; 4] = Default::default();
    for item in entries {
        groups[item.use_group as usize].push(item);
    }
    DiscoverUseGroup::ORDER
        .into_iter()
        .zip(groups)
        .map(|(group, items)| (group.id(), group.title(t), items))
        .collect()
}

struct LiveInstalledCounts {
    plugins: usize,
    mcp: usize,
    skills: usize,
    workflows: usize,
    total: usize,
    needs_count: usize,
    updates_count: usize,
    agent_import_count: usize,
}

impl Workbench {
    pub(super) fn market_nav_counts(&self) -> RailCounts {
        let live = self.live.is_some();
        let show_publishing =
            !live || (self.settings.use_kettu_cloud && !self.is_remote_workspace());
        let publish = &self.live_market.publish;
        let publish_needs = publish
            .overview
            .as_ref()
            .filter(|ov| {
                live && show_publishing
                    && publish.bound_row == Some(self.active)
                    && ov.account.is_some()
            })
            .map_or(0, |ov| {
                ov.drafts.len()
                    + ov.listings
                        .iter()
                        .filter(|item| item.refused_version.is_some())
                        .count()
            });
        let installed_needs = if live && self.live_market.bound_row == Some(self.active) {
            self.compute_live_installed_counts(self.live_market.overview.as_ref())
                .needs_count
        } else {
            0
        };
        RailCounts {
            installed_needs,
            publish_needs,
            show_publishing,
        }
    }

    fn compute_live_installed_counts(
        &self,
        overview: Option<&MarketOverview>,
    ) -> LiveInstalledCounts {
        let Some(ov) = overview else {
            return LiveInstalledCounts {
                plugins: 0,
                mcp: 0,
                skills: 0,
                workflows: 0,
                total: 0,
                needs_count: 0,
                updates_count: 0,
                agent_import_count: 0,
            };
        };
        let remote = self.is_remote_workspace();
        let native_installed = if remote {
            0
        } else {
            self.market_nativeext_installed_count()
        };
        let plugins = ov.plugins.installed.len() + native_installed;
        let mcp = ov.mcp.servers.len();
        let skills = self.installed_skill_count();
        let plugin_workflows: usize = ov.plugins.installed.iter().map(|p| p.workflows_count).sum();
        let workflows = self.installed_workflow_count().unwrap_or(plugin_workflows);
        let total = plugins + mcp + skills + workflows;

        let mut needs_count = 0;
        let mut plugin_updates = 0;
        for p in &ov.plugins.installed {
            if matches!(p.state.as_str(), "needsSetup" | "error" | "recalled") || p.has_held_update
            {
                needs_count += 1;
            }
            if p.has_update || p.has_held_update {
                plugin_updates += 1;
            }
        }
        for s in &ov.mcp.servers {
            if matches!(s.run_state.as_str(), "needs-sign-in" | "error")
                || s.pending_tool_changes > 0
                || s.check_state.as_deref() == Some("error")
            {
                needs_count += 1;
            }
        }
        let ext_updates = if remote {
            0
        } else {
            let summary_ready = self.live_settings.system.extensions.ready_updates_count();
            let native_ready = if self
                .live_settings
                .system
                .extensions
                .has_native_update_item()
            {
                0
            } else {
                self.market_nativeext_pending_update_count()
            };
            summary_ready + native_ready
        };
        let updates_count = plugin_updates.max(ext_updates);
        let agent_import_count = ov.plugins.own.len() + ov.skills.own.len();

        LiveInstalledCounts {
            plugins,
            mcp,
            skills,
            workflows,
            total,
            needs_count,
            updates_count,
            agent_import_count,
        }
    }

    fn collect_live_inbox_items(
        &self,
        overview: Option<&MarketOverview>,
        cx: &mut gpui::Context<Self>,
    ) -> Vec<(InboxItemView, CxAction)> {
        let t = self.theme;
        let mut items: Vec<(InboxItemView, CxAction)> = Vec::new();
        let Some(ov) = overview else {
            return items;
        };

        for p in &ov.plugins.installed {
            let pid = p.id.clone();
            let tile = tile_for_brand(None, &p.name, "plugin");
            let image = self.resolve_market_tile_image(&p.id, "plugin", cx);
            if p.state == "recalled" {
                let open_id = pid.clone();
                items.push((
                    InboxItemView {
                        id: SharedString::from(format!("live-ib-plug-recall-{}", p.id)),
                        tile,
                        image: image.clone(),
                        title: SharedString::from(p.title.clone()),
                        marker: SharedString::from(t.tr("Recalled", "已召回")),
                        note: SharedString::from(t.tr(
                            "Stopped by a security recall. Review advisory or uninstall.",
                            "因安全召回已自动停用，请查看通告或卸载。",
                        )),
                        action_label: SharedString::from(t.tr("Review", "查看")),
                    },
                    Box::new(move |this, cx| {
                        this.live_market.inbox_drawer_open = false;
                        this.open_live_market_detail(
                            LiveDetailTarget::InstalledPlugin(open_id.clone()),
                            cx,
                        );
                    }),
                ));
            } else if p.state == "needsSetup" {
                let open_id = pid.clone();
                items.push((
                    InboxItemView {
                        id: SharedString::from(format!("live-ib-plug-setup-{}", p.id)),
                        tile,
                        image: image.clone(),
                        title: SharedString::from(p.title.clone()),
                        marker: SharedString::from(t.tr("Needs setup", "需要配置")),
                        note: SharedString::from(if t.zh {
                            format!("还有 {} 项必填设置未完成", p.missing_settings_count.max(1))
                        } else {
                            format!(
                                "{} required setting(s) missing",
                                p.missing_settings_count.max(1)
                            )
                        }),
                        action_label: SharedString::from(t.tr("Set up", "去配置")),
                    },
                    Box::new(move |this, cx| {
                        this.live_market.inbox_drawer_open = false;
                        this.open_live_market_detail(
                            LiveDetailTarget::InstalledPlugin(open_id.clone()),
                            cx,
                        );
                    }),
                ));
            } else if p.state == "error" {
                let open_id = pid.clone();
                items.push((
                    InboxItemView {
                        id: SharedString::from(format!("live-ib-plug-err-{}", p.id)),
                        tile,
                        image: image.clone(),
                        title: SharedString::from(p.title.clone()),
                        marker: SharedString::from(t.tr("Stopped", "异常停止")),
                        note: SharedString::from(p.status.clone().unwrap_or_else(|| {
                            t.tr("Plugin exited unexpectedly.", "插件运行异常。")
                                .to_owned()
                        })),
                        action_label: SharedString::from(t.tr("Review", "查看")),
                    },
                    Box::new(move |this, cx| {
                        this.live_market.inbox_drawer_open = false;
                        this.open_live_market_detail(
                            LiveDetailTarget::InstalledPlugin(open_id.clone()),
                            cx,
                        );
                    }),
                ));
            }
            if p.has_held_update {
                let open_id = pid;
                items.push((
                    InboxItemView {
                        id: SharedString::from(format!("live-ib-plug-held-{}", p.id)),
                        tile,
                        image,
                        title: SharedString::from(p.title.clone()),
                        marker: SharedString::from(t.tr("Update needs review", "更新需审核")),
                        note: SharedString::from(t.tr(
                            "New version requests additional permissions.",
                            "新版本请求了额外权限，需要确认后更新。",
                        )),
                        action_label: SharedString::from(t.tr("Review", "审核")),
                    },
                    Box::new(move |this, cx| {
                        this.live_market.inbox_drawer_open = false;
                        this.open_live_market_detail(
                            LiveDetailTarget::InstalledPlugin(open_id.clone()),
                            cx,
                        );
                    }),
                ));
            }
        }

        for s in &ov.mcp.servers {
            let sid = s.server_id.clone();
            let title = ov
                .catalog
                .sections
                .iter()
                .flat_map(|sec| sec.items.iter())
                .find(|item| item.id == s.server_id)
                .map(|c| c.title.clone())
                .unwrap_or_else(|| short_server_label(&s.server_id));
            let tile = tile_for_brand(None, &s.server_id, "mcp");

            if s.run_state == "needs-sign-in" {
                let open_id = sid.clone();
                items.push((
                    InboxItemView {
                        id: SharedString::from(format!("live-ib-mcp-auth-{}", s.server_id)),
                        tile,
                        image: None,
                        title: SharedString::from(title.clone()),
                        marker: SharedString::from(t.tr("Needs sign-in", "需要登录")),
                        note: SharedString::from(t.tr(
                            "Sign in once so every agent can connect.",
                            "登录后，这台电脑上的所有智能体均可使用。",
                        )),
                        action_label: SharedString::from(t.tr("Sign in", "登录")),
                    },
                    Box::new(move |this, cx| {
                        this.live_market.inbox_drawer_open = false;
                        this.open_live_market_detail(
                            LiveDetailTarget::InstalledMcp(open_id.clone()),
                            cx,
                        );
                    }),
                ));
            } else if s.run_state == "error" || s.check_state.as_deref() == Some("error") {
                let open_id = sid.clone();
                items.push((
                    InboxItemView {
                        id: SharedString::from(format!("live-ib-mcp-err-{}", s.server_id)),
                        tile,
                        image: None,
                        title: SharedString::from(title.clone()),
                        marker: SharedString::from(t.tr("Connection error", "连接异常")),
                        note: SharedString::from(t.tr(
                            "Could not connect to this MCP server.",
                            "无法连接到该 MCP 服务器，请检查配置或重试。",
                        )),
                        action_label: SharedString::from(t.tr("Inspect", "检查")),
                    },
                    Box::new(move |this, cx| {
                        this.live_market.inbox_drawer_open = false;
                        this.open_live_market_detail(
                            LiveDetailTarget::InstalledMcp(open_id.clone()),
                            cx,
                        );
                    }),
                ));
            }

            if s.pending_tool_changes > 0 {
                let open_id = sid;
                items.push((
                    InboxItemView {
                        id: SharedString::from(format!("live-ib-mcp-diff-{}", s.server_id)),
                        tile,
                        image: None,
                        title: SharedString::from(title),
                        marker: SharedString::from(if t.zh {
                            format!("{} 项工具变更", s.pending_tool_changes)
                        } else {
                            format!("{} tool change(s)", s.pending_tool_changes)
                        }),
                        note: SharedString::from(t.tr(
                            "Review added or changed tools before enabling them.",
                            "新增或变更的工具需要审核后生效。",
                        )),
                        action_label: SharedString::from(t.tr("Review", "审核")),
                    },
                    Box::new(move |this, cx| {
                        this.live_market.inbox_drawer_open = false;
                        this.open_live_market_detail(
                            LiveDetailTarget::InstalledMcp(open_id.clone()),
                            cx,
                        );
                    }),
                ));
            }
        }

        items
    }

    pub(super) fn handle_live_rail_select(
        &mut self,
        target: RailNavTarget,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        self.catalog.add_menu_open = false;
        self.live_market.sort_menu_open = false;
        self.leave_market_extension(window, cx);
        self.schedule_market_search(String::new(), cx);
        self.live_market.directory.leave_filters();
        self.live_market.expanded_section = None;
        self.close_live_manual_mcp(cx);

        if let Some(inp) = &self.catalog.inputs.market_search
            && !inp.read(cx).value().is_empty()
        {
            inp.update(cx, |state, cx| state.set_value("", window, cx));
        }

        match target {
            RailNavTarget::Discover => {
                self.live_market.sort = MarketSort::Popular;
                self.live_market.space = Some(MarketSpace::Discover);
                self.live_market.discover_kind = Some(MarketKindFilter::All);
            }
            RailNavTarget::Plugins => {
                self.live_market.space = Some(MarketSpace::Discover);
                self.live_market.discover_kind = Some(MarketKindFilter::Plugins);
            }
            RailNavTarget::Skills => {
                self.live_market.space = Some(MarketSpace::Discover);
                self.live_market.discover_kind = Some(MarketKindFilter::Skills);
                self.live_market.skill_scenario = None;
            }
            RailNavTarget::Mcp => {
                self.live_market.space = Some(MarketSpace::Discover);
                self.live_market.discover_kind = Some(MarketKindFilter::Mcp);
                self.live_market.mcp_category = None;
            }
            RailNavTarget::Workflows => {
                self.live_market.space = Some(MarketSpace::Discover);
                self.live_market.discover_kind = Some(MarketKindFilter::Workflows);
            }
            RailNavTarget::Installed => {
                self.live_market.space = Some(MarketSpace::Installed);
                self.live_market.installed_filter = Some(InstalledFilter::All);
                self.ensure_extension_status(cx);
            }
            RailNavTarget::Updates => {
                self.live_market.space = Some(MarketSpace::Updates);
                self.ensure_extension_status(cx);
            }
            RailNavTarget::Builtin => {
                self.live_market.space = Some(MarketSpace::Builtin);
                self.request_live_market_detail(LiveDetailTarget::BuiltinKettu, cx);
            }
            RailNavTarget::Publish => {
                self.live_market.space = Some(MarketSpace::You);
                self.open_market_publish(window, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn handle_live_add_menu_action(
        &mut self,
        action: AddMenuAction,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        self.catalog.add_menu_open = false;
        self.leave_market_extension(window, cx);
        match action {
            AddMenuAction::Mcp => self.open_market_add_mcp(None, window, cx),
            AddMenuAction::ImportAgents => self.open_market_import_agents(cx),
            AddMenuAction::Github => self.open_market_add_github(None, window, cx),
            AddMenuAction::Local => self.open_market_add_local(None, window, cx),
        }
        cx.notify();
    }

    pub(super) fn render_live_marketplace_root(
        &mut self,
        width: f32,
        height: f32,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        self.ensure_live_market_loaded(cx);
        if self.live_market.manual_mcp.open {
            self.ensure_live_manual_mcp_paste_input(window, cx);
        }

        let t = self.theme;
        let query = self
            .catalog
            .inputs
            .market_search
            .as_ref()
            .map(|s| s.read(cx).value().to_string())
            .unwrap_or_default();
        let searching = !query.trim().is_empty();

        let layout = MarketLayout::new(width, t.ui);
        let pane_w = layout.pane;
        let space = self.live_market.current_space();
        let discover_kind = self.live_market.current_discover_kind();

        let show_publishing = self.settings.use_kettu_cloud && !self.is_remote_workspace();
        let space = if space == MarketSpace::You && !show_publishing {
            self.live_market.space = Some(MarketSpace::Discover);
            MarketSpace::Discover
        } else {
            space
        };

        let publishing = space == MarketSpace::You
            && !searching
            && self.live_market.active_detail.is_none()
            && self.live_market.extension_panel.is_none()
            && !self.is_market_views_open()
            && !self.is_market_servers_open();
        let right_pane: AnyElement = if let Some(page) =
            self.render_extension_page(searching, layout, window, cx)
        {
            div()
                .w(px(pane_w))
                .h(px(height))
                .min_w_0()
                .overflow_hidden()
                .child(page)
                .into_any_element()
        } else if let Some(target) = self.live_market.active_detail.clone() {
            self.render_live_market_detail(target, layout, height, window, cx)
        } else {
            let scope_id = match space {
                MarketSpace::Discover => discover_kind as usize,
                MarketSpace::Installed => self.live_market.current_installed_filter() as usize,
                _ => 0,
            };
            let key = SharedString::from(format!(
                "live-mk4-{space:?}-{scope_id}-{}-{}-{}",
                self.live_market.expanded_section.as_deref().unwrap_or(""),
                searching,
                self.live_market.manual_mcp.open
            ));
            let scroll = window.use_keyed_state(key, cx, |_, _| gpui::ScrollHandle::new());
            let scroll = scroll.read(cx).clone();

            let multiple = self
                .live_market
                .computers
                .overview
                .as_ref()
                .is_some_and(|overview| overview.computers.len() > 1);
            let list = !searching && space == MarketSpace::Installed && !multiple;
            let nested = !searching && matches!(space, MarketSpace::Updates | MarketSpace::Builtin);
            let col_w = layout.width(list);
            let body = self.render_live_market_body(&query, col_w, window, cx);

            let page = layout
                .column(list)
                .when(nested, |el| {
                    el.child(self.library_breadcrumb(space, layout, cx))
                })
                .child(body);

            div()
                .relative()
                .flex_1()
                .min_w_0()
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
                                .h(px(layout.top))
                                .window_control_area(WindowControlArea::Drag),
                        )
                        .child(div().w_full().pr(px(SCROLLBAR_WIDTH)).child(page)),
                )
                .child(scrollbar("live-market-scrollbar", &scroll, t))
                .into_any_element()
        };

        let mut shell = self.render_market_frame(right_pane, cx);

        // Right-side `待处理` ("Needs you") sliding inbox drawer
        if self.live_market.inbox_drawer_open {
            let inbox_items = self.collect_live_inbox_items(self.live_market.overview.as_ref(), cx);
            shell = shell.child(render_needs_inbox_drawer(
                "live-mkt",
                inbox_items,
                t,
                |this, cx| {
                    this.live_market.inbox_drawer_open = false;
                    cx.notify();
                },
                cx,
            ));
        }

        if let Some(banner) = self.render_live_plugin_undo_banner(cx) {
            shell = shell.child(
                div()
                    .absolute()
                    .bottom(px(20.))
                    .left(px(24.))
                    .right(px(24.))
                    .max_w(px(680.))
                    .mx_auto()
                    .child(banner),
            );
        }
        if !publishing && self.market_publish_has_overlay() {
            shell = shell.children(self.render_market_publish_overlay(window, cx));
        }
        shell
            .children(self.render_live_plugin_install_modal(window, cx))
            .into_any_element()
    }

    fn render_live_market_body(
        &mut self,
        query: &str,
        col_w: f32,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let host_error = self.live.as_ref().and_then(|l| l.error.as_deref());
        let disconnected = self.host.as_ref().is_some_and(|h| h.disconnected());
        let ready = self.services_ready();
        let cols = card_columns(col_w, t);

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

        if self.live_market.overview.is_none() {
            return render_live_loading_cards(cols, t);
        }

        let mut stack = col().w_full().gap(px(12.));
        if let Some(code) = self.live_market.overview_error.clone() {
            stack = stack.child(self.render_live_market_notice(
                t.tr("Local refresh failed", "本地状态刷新失败"),
                market_error_label(&code, t),
                Some(("live-mkt-retry-top", t.tr("Retry", "重试"), false)),
                cx,
            ));
        }

        let trimmed = query.trim();
        let directory_visible =
            !trimmed.is_empty() || self.live_market.current_space() == MarketSpace::Discover;
        if directory_visible {
            self.sync_market_directory(trimmed, cx);
        } else if matches!(
            self.live_market.current_space(),
            MarketSpace::Installed | MarketSpace::Updates
        ) {
            self.ensure_extension_status(cx);
            if self.live_market.current_space() == MarketSpace::Installed {
                stack = stack.children(self.render_mcp_discovery_notice_banner(cx));
            }
        }
        let overview = self.live_market.overview.as_ref().unwrap();
        let show_footer = directory_visible && overview.cloud_enabled;
        let space_view = if !trimmed.is_empty() {
            self.render_live_market_unified_search(overview, trimmed, col_w, cx)
        } else {
            match self.live_market.current_space() {
                MarketSpace::Discover => {
                    self.render_live_market_discover(overview, col_w, window, cx)
                }
                MarketSpace::Installed => self.render_live_market_installed(overview, col_w, cx),
                MarketSpace::Updates => self.render_live_market_updates(overview, cx),
                MarketSpace::Builtin => self
                    .render_live_market_builtin_standalone(col_w, cx)
                    .child(self.render_external_mcp_section(window, cx))
                    .children(self.render_command_line_section(window, cx)),
                MarketSpace::You => unreachable!("publishing has its own scroll container"),
            }
        };

        stack.child(space_view).when(show_footer, |d| {
            d.children(self.render_directory_footer(cx))
        })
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
            match self.directory_status(overview) {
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
            Some(col().w_full().mt(px(10.)).gap(px(8.)).children(rows_out))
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

    fn handle_live_entry_action(
        &mut self,
        target: LiveDetailTarget,
        installed: bool,
        community_kind: Option<String>,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        if installed {
            self.open_live_market_detail(target, cx);
            return;
        }
        match target {
            LiveDetailTarget::CatalogMcp(id) => {
                self.open_market_servers(id, window, cx);
            }
            LiveDetailTarget::CatalogSkill(id) => {
                self.show_market_skills(window, cx);
                self.start_market_skill_catalog_install(id, window, cx);
            }
            LiveDetailTarget::Community(id) => match community_kind.as_deref() {
                Some("plugin" | "agent-plugin") => {
                    self.open_live_market_detail(LiveDetailTarget::Community(id.clone()), cx);
                    self.request_live_plugin_inspect(id, cx);
                }
                Some("skill") => {
                    self.show_market_skills(window, cx);
                    self.start_market_skill_community_install(id, window, cx);
                }
                Some("mcp-server") => {
                    self.open_market_servers_community(id, window, cx);
                }
                Some("workflow") => {
                    self.open_live_community_workflow(id, window, cx);
                }
                _ => {
                    self.open_live_market_detail(LiveDetailTarget::Community(id), cx);
                }
            },
            other => {
                self.open_live_market_detail(other, cx);
            }
        }
    }

    // The scroll range includes the gaps, except after the final line. Use the same
    // stride for clipping, layout and prepaint so the hitboxes stay with the cards.
    fn live_entry_grid(
        &self,
        items: Vec<LiveEntryItem>,
        prefix: &'static str,
        col_w: f32,
        query: &str,
        mixed: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let view = cx.entity();
        let columns = card_columns(col_w, self.theme);
        let lines = items.len().div_ceil(columns);
        let stride = card_height(self.theme) + CARD_GAP;
        let query = query.to_owned();
        div()
            .flex_none()
            .w_full()
            .h(px((lines as f32 * stride - CARD_GAP).max(0.)))
            .child(
                gpui::canvas(
                    move |bounds, window, cx| {
                        let clip = window.content_mask().bounds;
                        if !bounds.intersects(&clip) {
                            return None;
                        }
                        let top = (clip.top() - bounds.top()).as_f32().max(0.);
                        let bottom = (clip.bottom() - bounds.top()).as_f32();
                        let start = (top / stride).floor() as usize;
                        let end = ((bottom / stride).ceil() as usize).min(lines);
                        if start >= end {
                            return None;
                        }
                        let cards = view.update(cx, |this, cx| {
                            let range = start * columns..(end * columns).min(items.len());
                            range
                                .map(|idx| {
                                    this.render_live_entry(&items[idx], prefix, mixed, &query, cx)
                                })
                                .collect()
                        });
                        let mut grid = card_grid(cards, columns).into_any_element();
                        let height = px((end - start) as f32 * stride - CARD_GAP);
                        grid.layout_as_root(
                            gpui::size(bounds.size.width.into(), height.into()),
                            window,
                            cx,
                        );
                        let origin =
                            gpui::point(bounds.left(), bounds.top() + px(start as f32 * stride));
                        grid.prepaint_at(origin, window, cx);
                        Some(grid)
                    },
                    |_, grid, window, cx| {
                        if let Some(mut grid) = grid {
                            grid.paint(window, cx);
                        }
                    },
                )
                .size_full(),
            )
    }

    fn render_live_entry(
        &self,
        item: &LiveEntryItem,
        prefix: &str,
        mixed: bool,
        query: &str,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let image = item
            .image_id
            .as_deref()
            .zip(item.image_kind.as_deref())
            .and_then(|(id, kind)| self.resolve_market_tile_image(id, kind, cx));
        let view = MarketEntryView {
            id: format!("{prefix}-{}", item.id).into(),
            tile: item.tile,
            image,
            title: item.title.clone().into(),
            publisher: item.publisher.clone().into(),
            handle: item.handle.clone().filter(|handle| {
                !handle.is_empty() && self.live_market.directory.publisher.as_ref() != Some(handle)
            }),
            verified: item.verified,
            kind_label: mixed.then_some(item.kind_label),
            description: item.description.clone().into(),
            installs: item.installs,
            link: item.mcp_category.is_some(),
            installed: item.installed,
            busy: item
                .image_id
                .as_deref()
                .is_some_and(|id| self.live_market.is_install_pending(id)),
        };
        let open_target = item.target.clone();
        let act_target = item.target.clone();
        let act_installed = item.installed;
        let act_kind = item.image_kind.clone();
        render_entry_card(
            view,
            query,
            self.theme,
            move |this, _, cx| this.open_live_market_detail(open_target.clone(), cx),
            move |this, window, cx| {
                this.handle_live_entry_action(
                    act_target.clone(),
                    act_installed,
                    act_kind.clone(),
                    window,
                    cx,
                )
            },
            cx,
        )
    }

    fn build_community_entry(
        &self,
        item: &LiveCommunityItem,
        installed_plugin_origins: &HashSet<&str>,
    ) -> LiveEntryItem {
        let t = self.theme;
        let origin = format!("@{}/{}", item.handle, item.slug);
        community_item_entry(
            item,
            item.installed_id
                .as_deref()
                .is_some_and(|id| !id.is_empty())
                || (community_matches_filter(&item.kind, MarketKindFilter::Plugins)
                    && installed_plugin_origins.contains(origin.as_str())),
            t,
        )
    }

    fn catalog_entries(
        &self,
        overview: &MarketOverview,
        kind: MarketKindFilter,
    ) -> (Vec<LiveEntryItem>, Vec<LiveEntryItem>) {
        let mut mcp = Vec::new();
        if matches!(kind, MarketKindFilter::All | MarketKindFilter::Mcp) {
            let installed: HashSet<_> = overview
                .mcp
                .servers
                .iter()
                .map(|s| s.server_id.as_str())
                .collect();
            let mut seen = HashSet::new();
            for section in &overview.catalog.sections {
                for server in &section.items {
                    if seen.insert(server.id.as_str()) {
                        mcp.push(catalog_server_entry(
                            server,
                            &section.id,
                            installed.contains(server.id.as_str()),
                            self.theme,
                        ));
                    }
                }
            }
        }

        let skills = if matches!(kind, MarketKindFilter::All | MarketKindFilter::Skills) {
            overview
                .skills
                .catalog
                .iter()
                .map(|skill| catalog_skill_entry(skill, self.theme))
                .collect()
        } else {
            Vec::new()
        };
        (mcp, skills)
    }

    fn community_entries(
        &self,
        overview: &MarketOverview,
        kind: MarketKindFilter,
    ) -> Vec<LiveEntryItem> {
        let installed = overview
            .plugins
            .installed
            .iter()
            .filter_map(|p| p.origin.as_deref())
            .collect();
        self.directory_items(overview)
            .iter()
            .filter(|c| community_matches_filter(&c.kind, kind))
            .map(|item| self.build_community_entry(item, &installed))
            .collect()
    }

    fn render_live_market_discover(
        &self,
        overview: &MarketOverview,
        col_w: f32,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let kind_filter = self.live_market.current_discover_kind();
        let two_cols = card_columns(col_w, t) > 1;
        if let Some(handle) = &self.live_market.directory.publisher {
            return self.render_market_publisher(overview, handle, col_w, cx);
        }
        let (all_mcp, all_skills) = self.catalog_entries(overview, kind_filter);
        let all_community = self.community_entries(overview, kind_filter);
        let mut container = col().w_full();
        if kind_filter != MarketKindFilter::All {
            container = container.child(render_market_page_head(
                kind_filter.page_title(t),
                Some(super::home::kind_line(kind_filter, t).into()),
                None,
                t,
            ));
        }
        if let Some(banner) = self.render_market_remote_banner(overview, kind_filter, cx) {
            container = container.child(banner);
        }

        if kind_filter == MarketKindFilter::All {
            let installed = overview
                .plugins
                .installed
                .iter()
                .filter_map(|p| p.origin.as_deref())
                .collect();
            let mut seen = HashSet::new();
            let entries: Vec<_> = all_mcp
                .into_iter()
                .chain(all_skills)
                .chain(all_community)
                .chain(
                    overview
                        .community
                        .featured
                        .iter()
                        .filter(|item| community_matches_filter(&item.kind, MarketKindFilter::All))
                        .map(|item| self.build_community_entry(item, &installed)),
                )
                .filter(|item| seen.insert(item.id.clone()))
                .collect();
            if overview.community.featured_error && overview.community.featured.is_empty() {
                container = container.child(self.render_directory_featured_retry(cx));
            }

            let expanded = self.live_market.expanded_section.as_deref();
            let native = if expanded.is_none() {
                container = container.child(super::home::kind_cards(
                    col_w,
                    t,
                    |kind, limit, size, cx| {
                        if kind == MarketKindFilter::Workflows {
                            let listed = self
                                .directory_items(overview)
                                .iter()
                                .chain(&overview.community.featured);
                            return super::home::workflow_preview(listed, t)
                                .into_iter()
                                .collect();
                        }
                        entries
                            .iter()
                            .filter(|item| item.kind() == kind)
                            .take(limit)
                            .map(|item| {
                                let image = item
                                    .image_id
                                    .as_deref()
                                    .zip(item.image_kind.as_deref())
                                    .and_then(|(id, kind)| {
                                        self.resolve_market_tile_image(id, kind, cx)
                                    });
                                super::home::Preview {
                                    title: item.title.clone(),
                                    description: item.description.clone(),
                                    icon: crate::market_live::images::render_market_tile_sized(
                                        image.as_ref(),
                                        item.tile,
                                        size,
                                        t,
                                    )
                                    .into_any_element(),
                                    target: super::home::PreviewTarget::Live(item.target.clone()),
                                }
                            })
                            .collect()
                    },
                    window,
                    cx,
                ));
                self.native_market_matches("", false, !two_cols, cx)
            } else {
                container = container.child(
                    row().mt(px(14.)).child(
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
                None
            };
            let empty = native.is_none() && entries.is_empty();
            let shelves = home_shelves(entries, t);
            let has_expanded = shelves.iter().any(|(key, _, _)| Some(*key) == expanded);
            for (key, title, mut items) in shelves {
                if items.is_empty() || (has_expanded && expanded != Some(key)) {
                    continue;
                }
                let count = items.len();
                let see_all = if !has_expanded && count > DISCOVER_SHELF_PREVIEW {
                    items.truncate(DISCOVER_SHELF_PREVIEW);
                    let open: WindowAction = Box::new(move |this, _, cx| {
                        this.live_market.expanded_section = Some(key.to_owned());
                        cx.notify();
                    });
                    Some((SharedString::from(format!("live-sec-more-{key}")), open))
                } else {
                    None
                };
                container = container.child(
                    col()
                        .w_full()
                        .mt(px(34.))
                        .child(render_discover_section_head(
                            title, None, None, see_all, t, cx,
                        ))
                        .child(self.live_entry_grid(items, key, col_w, "", true, cx)),
                );
            }

            if let Some((count, rows)) = native {
                container = container
                    .child(section_header_row(
                        t.tr("Native desktop plugins", "客户端原生插件"),
                        count,
                        t,
                    ))
                    .child(rows);
            }
            if empty {
                let loading = overview.remote.catalog == RemoteSourceState::Loading
                    || overview.remote.skills == RemoteSourceState::Loading
                    || self.directory_status(overview) == RemoteSourceState::Loading;
                if loading {
                    return container.child(render_live_loading_cards(card_columns(col_w, t), t));
                }
                return container.child(self.render_live_market_discover_empty(
                    overview,
                    kind_filter,
                    cx,
                ));
            }
            return container;
        }

        // Kind pages
        if kind_filter == MarketKindFilter::Workflows {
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

        if kind_filter == MarketKindFilter::Mcp
            && self.can_use_live_manual_mcp()
            && !self.live_market.manual_mcp.open
        {
            container = container.child(div().mt(px(12.)).child(
                self.render_live_manual_mcp_entry_slot("live-mkt-open-manual-mcp-discover", cx),
            ));
        }
        if kind_filter == MarketKindFilter::Mcp
            && self.can_use_live_manual_mcp()
            && self.live_market.manual_mcp.open
        {
            container = container.child(self.render_live_manual_mcp_panel(cx));
        }

        let mut entries = if kind_filter == MarketKindFilter::Mcp {
            all_mcp
        } else {
            all_skills
        };
        entries.extend(all_community);

        let mut has_native = false;
        if kind_filter == MarketKindFilter::Plugins
            && self.live_market.directory.tier.is_none_or(|tier| tier == 3)
            && self.live_market.directory.category.is_none()
            && let Some((count, native)) = self.native_market_matches("", false, !two_cols, cx)
        {
            has_native = true;
            container = container
                .child(section_header_row(
                    t.tr("Native desktop plugins", "客户端原生插件"),
                    count,
                    t,
                ))
                .child(native);
        }
        if !overview.cloud_enabled && !self.is_remote_workspace() {
            container = container.child(
                market_button(
                    "market-enable-catalog",
                    t.tr("Marketplace catalog settings", "市场目录设置"),
                    None,
                    t,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.settings
                        .open_section(crate::settings::SectionId::Account);
                    this.navigate(crate::Page::Settings, window, cx);
                    this.flash_setting("live-marketplace-catalog", cx);
                })),
            );
        }
        if kind_filter == MarketKindFilter::Plugins && overview.cloud_enabled {
            container = container.child(self.render_directory_filters(cx));
        }
        container = container.child(
            self.market_kind_filters(
                kind_filter,
                entries
                    .iter()
                    .map(|item| (item.skill_scenario, item.mcp_category)),
                cx,
            ),
        );
        if kind_filter == MarketKindFilter::Skills
            && let Some(sc) = self.live_market.skill_scenario
        {
            entries.retain(|entry| entry.skill_scenario == Some(sc));
        }
        if kind_filter == MarketKindFilter::Mcp
            && let Some(cat) = self.live_market.mcp_category
        {
            entries.retain(|entry| entry.mcp_category == Some(cat));
        }

        match self.live_market.sort {
            MarketSort::Popular => {
                entries.sort_by_key(|a| std::cmp::Reverse(a.installs));
            }
            MarketSort::Recent => entries.sort_by(|a, b| b.updated.cmp(&a.updated)),
            MarketSort::Official => entries.sort_by_key(|item| !item.verified),
            MarketSort::Az => {
                entries.sort_by_cached_key(|a| a.title.to_lowercase());
            }
        }

        if entries.is_empty() {
            if has_native && !overview.cloud_enabled {
                return container;
            }
            let loading_this = match kind_filter {
                MarketKindFilter::Mcp => overview.remote.catalog == RemoteSourceState::Loading,
                MarketKindFilter::Skills => overview.remote.skills == RemoteSourceState::Loading,
                _ => false,
            } || (overview.cloud_enabled
                && self.directory_status(overview) == RemoteSourceState::Loading);
            return if loading_this {
                container.child(render_live_loading_cards(card_columns(col_w, t), t))
            } else if has_native || self.live_market.directory.error.is_some() {
                container
            } else {
                container.child(self.render_live_market_discover_empty(overview, kind_filter, cx))
            };
        }

        container.child(self.live_entry_grid(entries, "live-kind", col_w, "", false, cx))
    }

    fn render_live_market_unified_search(
        &self,
        overview: &MarketOverview,
        raw_query: &str,
        col_w: f32,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let needle = raw_query.to_lowercase();
        let two_cols = card_columns(col_w, t) > 1;
        let kind_filter = self.live_market.current_discover_kind();
        let (all_mcp, all_skills) = self.catalog_entries(overview, kind_filter);

        let mut matches: Vec<LiveEntryItem> = Vec::new();
        let mut seen = HashSet::new();

        if matches!(kind_filter, MarketKindFilter::All | MarketKindFilter::Mcp) {
            for item in &all_mcp {
                if (contains_ci(&item.title, &needle)
                    || contains_ci(&item.id, &needle)
                    || contains_ci(&item.publisher, &needle)
                    || contains_ci(&item.description, &needle))
                    && seen.insert(item.id.clone())
                {
                    matches.push(item.clone());
                }
            }
        }
        if matches!(
            kind_filter,
            MarketKindFilter::All | MarketKindFilter::Skills
        ) {
            for item in &all_skills {
                if (contains_ci(&item.title, &needle)
                    || contains_ci(&item.id, &needle)
                    || contains_ci(&item.publisher, &needle)
                    || contains_ci(&item.description, &needle))
                    && seen.insert(item.id.clone())
                {
                    matches.push(item.clone());
                }
            }
        }
        let installed_plugin_origins: HashSet<&str> = overview
            .plugins
            .installed
            .iter()
            .filter_map(|p| p.origin.as_deref())
            .collect();
        for c in &overview.community.items {
            if community_matches_filter(&c.kind, kind_filter)
                && (contains_ci(&c.name, &needle)
                    || contains_ci(&c.slug, &needle)
                    || contains_ci(&c.handle, &needle)
                    || contains_ci(&c.description, &needle))
            {
                let entry = self.build_community_entry(c, &installed_plugin_origins);
                if seen.insert(entry.id.clone()) {
                    matches.push(entry);
                }
            }
        }

        // Merge explicit remote search results when matching the current query.
        if let Some(sr) = &self.live_market.search_result
            && sr.query == raw_query
            && sr.kind == crate::market_live::kind_filter_wire(kind_filter)
        {
            if matches!(kind_filter, MarketKindFilter::All | MarketKindFilter::Mcp) {
                for s in &sr.mcp {
                    let installed = overview.mcp.servers.iter().any(|m| m.server_id == s.id);
                    let entry = catalog_server_entry(s, "development", installed, t);
                    if seen.insert(entry.id.clone()) {
                        matches.push(entry);
                    }
                }
            }
            for c in self.directory_items(overview) {
                if community_matches_filter(&c.kind, kind_filter) {
                    let entry = self.build_community_entry(c, &installed_plugin_origins);
                    if seen.insert(entry.id.clone()) {
                        matches.push(entry);
                    }
                }
            }
        }

        let show = |filter| kind_filter == MarketKindFilter::All || kind_filter == filter;
        let native = if show(MarketKindFilter::Plugins) {
            self.native_market_matches(&needle, true, !two_cols, cx)
        } else {
            None
        };
        let new_native = if show(MarketKindFilter::Plugins) {
            self.native_market_matches(&needle, false, !two_cols, cx)
        } else {
            None
        };
        let (skill_hits, workflow_hits) = self.market_library_matches(&needle);
        let skill_hits = if show(MarketKindFilter::Skills) {
            skill_hits
        } else {
            0
        };
        let workflow_hits = if show(MarketKindFilter::Workflows) {
            workflow_hits
        } else {
            0
        };
        let installed_plugin_hits: Vec<&LiveInstalledPlugin> = overview
            .plugins
            .installed
            .iter()
            .filter(|_| show(MarketKindFilter::Plugins))
            .filter(|p| {
                contains_ci(&p.title, &needle)
                    || contains_ci(&p.name, &needle)
                    || contains_ci(&p.description, &needle)
            })
            .collect();
        let installed_mcp_hits: Vec<&LiveMcpServerStatus> = overview
            .mcp
            .servers
            .iter()
            .filter(|s| show(MarketKindFilter::Mcp) && contains_ci(&s.server_id, &needle))
            .collect();
        let installed_hits_total = installed_plugin_hits.len()
            + installed_mcp_hits.len()
            + skill_hits
            + workflow_hits
            + native.as_ref().map_or(0, |hit| hit.0);
        let directory_total = matches.len() + new_native.as_ref().map_or(0, |hit| hit.0);

        let title = if t.zh {
            format!("“{raw_query}”的搜索结果")
        } else {
            format!("Results for “{raw_query}”")
        };
        let subtitle = if t.zh {
            if installed_hits_total > 0 {
                format!(
                    "市场中共 {} 项 · 已安装 {} 项",
                    directory_total, installed_hits_total
                )
            } else {
                format!("市场中共 {} 项", directory_total)
            }
        } else if installed_hits_total > 0 {
            format!(
                "{} in Marketplace · {} installed",
                directory_total, installed_hits_total
            )
        } else {
            format!("{} in Marketplace", directory_total)
        };

        let mut out = col().w_full().child(render_market_page_head(
            title,
            Some(SharedString::from(subtitle)),
            None,
            t,
        ));

        // Search kind filter pills
        let mut filter_bar = row().flex_wrap().gap(px(6.)).mt(px(16.));
        for f in super::rail::KIND_FILTERS {
            let query = raw_query.to_owned();
            let selected = kind_filter == f;
            filter_bar = filter_bar.child(render_filter_chip(
                SharedString::from(format!("live-search-f-{f:?}")),
                f.label(t),
                None,
                None,
                selected,
                t,
                move |this, cx| {
                    this.live_market.discover_kind =
                        Some(if selected { MarketKindFilter::All } else { f });
                    this.schedule_market_search(query.clone(), cx);
                    cx.notify();
                },
                cx,
            ));
        }
        out = out.child(filter_bar);

        // Remote search status / action strip
        let already_remote = self
            .live_market
            .last_searched_query
            .eq_ignore_ascii_case(raw_query);
        let q_remote = raw_query.to_owned();
        if self.live_market.is_search_loading() {
            out = out.child(div().mt(px(12.)).child(remote_loading_row(
                t.tr(
                    "Searching remote Marketplace registry…",
                    "正在搜索远端市场目录…",
                ),
                t,
            )));
        } else if let Some(code) = self.live_market.search_error.clone() {
            out = out.child(
                row()
                    .w_full()
                    .mt(px(12.))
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
                            this.request_live_market_search(q_remote.clone(), kind_filter, cx);
                        })),
                    ),
            );
        } else if !already_remote {
            out = out.child(
                row()
                    .w_full()
                    .mt(px(12.))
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
                                    "Showing loaded catalog matches. Search the remote MCP registry and Kettu Marketplace for more.",
                                    "当前显示已加载目录匹配项，可点击搜索远端 MCP 与社区市场。",
                                )
                            } else {
                                t.tr(
                                    "Showing loaded catalog matches. Search the remote MCP registry for more.",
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
                            this.request_live_market_search(q_remote.clone(), kind_filter, cx);
                        })),
                    ),
            );
        } else if let Some(sr) = &self.live_market.search_result
            && (sr.mcp_has_error || sr.community_has_error)
        {
            out = out.child(
                row()
                    .w_full()
                    .mt(px(12.))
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
                            this.request_live_market_search(q_remote.clone(), kind_filter, cx);
                        })),
                    ),
            );
        }

        // Installed matches section
        if installed_hits_total > 0 {
            let mut inst_card = card_surface(t).overflow_hidden();
            let mut row_idx = 0;
            for p in &installed_plugin_hits {
                inst_card = inst_card.child(self.render_live_market_plugin_row(p, row_idx > 0, cx));
                row_idx += 1;
            }
            for s in &installed_mcp_hits {
                inst_card =
                    inst_card.child(self.render_live_market_mcp_row(overview, s, row_idx > 0, cx));
                row_idx += 1;
            }
            out = out.child(
                col()
                    .w_full()
                    .mt(px(22.))
                    .gap(px(8.))
                    .child(section_header_row(
                        t.tr("Installed", "已安装"),
                        installed_hits_total,
                        t,
                    ))
                    .when(row_idx > 0, |el| el.child(inst_card))
                    .when_some(native, |el, (_, group)| el.child(group))
                    .when(skill_hits > 0, |el| {
                        el.children(self.managed_skill_rows(&needle, cx))
                    })
                    .when(workflow_hits > 0, |el| {
                        el.children(self.managed_workflow_rows(&needle, cx))
                    }),
            );
        }

        if let Some((count, group)) = new_native {
            out = out
                .child(section_header_row(
                    t.tr("Native desktop plugins", "客户端原生插件"),
                    count,
                    t,
                ))
                .child(group);
        }
        if directory_total == 0 && installed_hits_total == 0 {
            if self.live_market.is_search_loading() || self.live_market.directory.loading() {
                return out.child(render_live_loading_cards(card_columns(col_w, t), t));
            }
            if self.live_market.search_error.is_some() || self.live_market.directory.error.is_some()
            {
                return out;
            }
            let empty_title = t.tr("Nothing found", "没有找到");
            let empty_sub = if t.zh {
                format!("没有结果匹配“{raw_query}”。")
            } else {
                format!("No results match “{raw_query}”.")
            };
            out = out.child(
                col()
                    .w_full()
                    .items_center()
                    .py(px(48.))
                    .px(px(24.))
                    .gap(px(6.))
                    .child(icon("Search01Icon", 22., t.c("shell-faint")))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(text_medium(empty_title))
                            .text_color(t.c("fill-ink"))
                            .child(empty_title),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(t.c("text-secondary"))
                            .child(empty_sub),
                    ),
            );
        } else if !matches.is_empty() {
            out = out.child(
                col()
                    .w_full()
                    .mt(px(24.))
                    .child(render_discover_section_head(
                        t.tr("Best matches", "最佳匹配"),
                        Some(matches.len()),
                        None,
                        None,
                        t,
                        cx,
                    ))
                    .child(self.live_entry_grid(
                        matches,
                        "live-srch",
                        col_w,
                        raw_query,
                        kind_filter == MarketKindFilter::All,
                        cx,
                    )),
            );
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
            MarketKindFilter::All => t.tr("No catalog items loaded yet", "暂未加载到目录内容"),
        };
        let detail = if !overview.cloud_enabled
            && matches!(
                filter,
                MarketKindFilter::Plugins | MarketKindFilter::Workflows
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
            .mt(px(16.))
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
                            this.live_market.installed_filter = Some(InstalledFilter::All);
                            cx.notify();
                        })),
                    ),
            )
    }

    fn render_live_market_installed(
        &self,
        overview: &MarketOverview,
        col_w: f32,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let filter = self.live_market.current_installed_filter();
        let counts = self.compute_live_installed_counts(Some(overview));
        let busy = self.live_market.is_overview_loading()
            || self.live_market.any_remote_loading()
            || self.live_settings.system.extensions.checking();

        let checked_label = if busy {
            t.tr("Checking…", "正在检查…")
        } else if self.live_market.last_checked_ms.is_some() {
            t.tr("Checked just now", "刚刚检查过")
        } else {
            t.tr("Up to date", "已同步")
        };
        let subtitle = if self.is_remote_workspace() {
            if t.zh {
                format!("远端宿主机上共 {} 项 · {}", counts.total, checked_label)
            } else {
                format!(
                    "{} installed on remote host · {}",
                    counts.total, checked_label
                )
            }
        } else if t.zh {
            format!("这台电脑上共 {} 项 · {}", counts.total, checked_label)
        } else {
            format!(
                "{} installed on this computer · {}",
                counts.total, checked_label
            )
        };

        let head_end = row()
            .gap(px(6.))
            .child(render_needs_inbox_button(
                "live-inst-inbox-btn",
                counts.needs_count,
                self.live_market.inbox_drawer_open,
                t,
                |this, cx| {
                    this.live_market.inbox_drawer_open = !this.live_market.inbox_drawer_open;
                    cx.notify();
                },
                cx,
            ))
            .child(render_icon_refresh_button(
                "live-inst-refresh-btn",
                busy,
                t,
                |this, cx| {
                    this.live_market.last_checked_ms = Some(now_unix_ms());
                    this.refresh_market_updates(cx);
                },
                cx,
            ))
            .into_any_element();

        let count_for = |f: InstalledFilter| -> Option<usize> {
            match f {
                InstalledFilter::All => None,
                InstalledFilter::Plugins => Some(counts.plugins),
                InstalledFilter::Mcp => Some(counts.mcp),
                InstalledFilter::Skills => Some(counts.skills),
                InstalledFilter::Workflows => Some(counts.workflows),
            }
        };

        // Installed filters
        let tabs_row = row().flex_wrap().gap(px(2.)).mt(px(18.)).children(
            InstalledFilter::ALL.into_iter().map(|f| {
                let active = filter == f;
                let cnt = count_for(f);
                let lbl = f.label(t);
                row()
                    .id(("live-mkt-inst-tab", f as usize))
                    .role(gpui::Role::Tab)
                    .aria_label(lbl)
                    .h(px(30.))
                    .px(px(11.))
                    .gap(px(6.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                    .when(active, |el| {
                        el.bg(t.c("shell-select"))
                            .text_color(t.c("fill-ink"))
                            .font_weight(text_medium(lbl))
                    })
                    .when(!active, |el| {
                        el.text_color(t.c("text-secondary"))
                            .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("fill-ink")))
                    })
                    .text_size(px(t.ui))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.live_market.current_installed_filter() != f {
                            this.close_live_manual_mcp(cx);
                        }
                        this.live_market.installed_filter = Some(f);
                        cx.notify();
                    }))
                    .child(lbl)
                    .when_some(cnt, |el, n| {
                        el.child(
                            div()
                                .text_size(px(12.))
                                .text_color(if active {
                                    t.c("shell-muted")
                                } else {
                                    t.c("shell-faint")
                                })
                                .child(n.to_string()),
                        )
                    })
                    .when(!self.is_remote_workspace(), |el| {
                        el.children(self.live_settings.system.extensions.indicator(f, t))
                    })
            }),
        );

        let body = col()
            .w_full()
            .child(render_market_page_head(
                t.tr("Installed", "已安装"),
                Some(SharedString::from(subtitle)),
                Some(head_end),
                t,
            ))
            .child(tabs_row)
            .when(filter == InstalledFilter::All, |el| {
                el.child(
                    self.market_library_links(counts.updates_count, cx)
                        .mt(px(12.)),
                )
            })
            .when(
                matches!(
                    filter,
                    InstalledFilter::All
                        | InstalledFilter::Plugins
                        | InstalledFilter::Skills
                        | InstalledFilter::Mcp
                ),
                |el| el.child(self.render_extension_shortcuts(filter, cx)),
            );

        // Overview tab (`概览`): matches Screenshot 3 (3-col By kind cards + dashed agent import card)
        if filter == InstalledFilter::All {
            return body.child(self.render_live_installed_overview(overview, &counts, col_w, cx));
        }

        // Individual kind subtabs
        let mut content = col().w_full().mt(px(18.)).gap(px(18.));
        let mut rendered_any = false;

        if filter == InstalledFilter::Plugins {
            if !self.is_remote_workspace() {
                rendered_any = true;
                let native_installed = self.market_nativeext_installed_count();
                let native_updates = self.market_nativeext_pending_update_count();
                let native_title = t.tr("Native desktop plugins", "客户端原生插件");
                let native_desc = if native_installed > 0 {
                    if t.zh {
                        format!(
                            "已安装 {native_installed} 项（Remote Desktop、协议转换器等本机签名扩展）"
                        )
                    } else {
                        format!(
                            "{native_installed} installed (Remote Desktop, protocol converter, and signed local helpers)"
                        )
                    }
                } else {
                    t.tr(
                        "Manage signed Tier 3 native helpers (Remote Desktop, Protocol converter, Dynamic Island) on this computer.",
                        "管理本机签名的 Tier 3 客户端原生插件（远程桌面、协议转换器、灵动岛等）。",
                    )
                    .to_owned()
                };
                content = content.child(
                    col()
                        .gap(px(10.))
                        .child(section_header_row(native_title, native_installed, t))
                        .child(
                            card_surface(t).overflow_hidden().child(
                                row()
                                    .id("live-inst-native-plugins-entry")
                                    .role(gpui::Role::Button)
                                    .aria_label(native_title)
                                    .w_full()
                                    .min_h(px(60.))
                                    .px(px(14.))
                                    .py(px(10.))
                                    .gap(px(12.))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(t.c("bg-hover")))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.live_market.extension_panel =
                                            Some(ExtensionPanel::Native);
                                        this.open_market_nativeext(window, cx);
                                    }))
                                    .child(item_tile_sized(TileBrand::RemoteDesktop, 40., t))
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
                                                            .font_weight(text_medium(native_title))
                                                            .text_color(t.c("shell-ink"))
                                                            .child(native_title),
                                                    )
                                                    .child(status_pill(
                                                        t,
                                                        t.tr("Tier 3 · Local", "Tier 3 · 本机"),
                                                        PillTone::Info,
                                                    ))
                                                    .when(native_updates > 0, |el| {
                                                        let upd_lbl = if t.zh {
                                                            format!("{native_updates} 个可更新")
                                                        } else {
                                                            format!("{native_updates} update(s)")
                                                        };
                                                        el.child(status_pill(
                                                            t,
                                                            upd_lbl,
                                                            PillTone::Accent,
                                                        ))
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(12.))
                                                    .text_color(t.c("shell-muted"))
                                                    .child(native_desc),
                                            ),
                                    )
                                    .child(
                                        row()
                                            .flex_none()
                                            .gap(px(6.))
                                            .child(
                                                div()
                                                    .text_size(px(12.))
                                                    .text_color(t.c("shell-muted"))
                                                    .child(t.tr("Manage", "管理")),
                                            )
                                            .child(icon(
                                                "ArrowRight01Icon",
                                                15.,
                                                t.c("shell-faint"),
                                            )),
                                    ),
                            ),
                        ),
                );
            }
            if overview.plugins.has_error {
                rendered_any = true;
                content = content.child(self.render_live_market_notice(
                    t.tr("Could not read installed plugins", "无法读取已安装插件"),
                    t.tr(
                        "Retry to query the host plugin registry.",
                        "请重试读取宿主机插件列表。",
                    ),
                    Some(("live-inst-retry-plugins", t.tr("Retry", "重试"), false)),
                    cx,
                ));
            } else if !overview.plugins.installed.is_empty() {
                rendered_any = true;
                content =
                    content.child(
                        col()
                            .gap(px(10.))
                            .child(section_header_row(
                                t.tr("Plugins", "插件"),
                                overview.plugins.installed.len(),
                                t,
                            ))
                            .child(card_surface(t).overflow_hidden().children(
                                overview.plugins.installed.iter().enumerate().map(
                                    |(idx, plugin)| {
                                        self.render_live_market_plugin_row(plugin, idx > 0, cx)
                                    },
                                ),
                            )),
                    );
            }

            if !overview.plugins.own.is_empty() {
                rendered_any = true;
                content = content.child(
                    col()
                        .gap(px(10.))
                        .child(section_header_row(
                            t.tr("Agent plugins", "智能体自带插件"),
                            overview.plugins.own.len(),
                            t,
                        ))
                        .child(
                            card_surface(t).overflow_hidden().children(
                                overview
                                    .plugins
                                    .own
                                    .iter()
                                    .enumerate()
                                    .map(|(idx, p)| render_own_plugin_row(p, idx > 0, t)),
                            ),
                        ),
                );
            } else if overview.remote.own_plugins == RemoteSourceState::Loading {
                rendered_any = true;
                content = content.child(remote_loading_row(
                    t.tr("Checking agent-owned plugins…", "正在检查智能体自带插件…"),
                    t,
                ));
            } else if overview.remote.own_plugins == RemoteSourceState::Error
                || overview.plugins.own_has_error
            {
                rendered_any = true;
                content = content.child(self.render_market_remote_retry_row(
                    "retry-own-plugins",
                    t.tr(
                        "Could not read external CLI plugins.",
                        "无法读取外部智能体 CLI 插件列表。",
                    ),
                    RemoteSource::OwnPlugins,
                    cx,
                ));
            }
        } else if filter == InstalledFilter::Skills {
            if let Some(managed) = self.managed_skill_rows("", cx) {
                rendered_any = true;
                content = content.child(managed);
            }
            if !overview.skills.builtin.is_empty() {
                rendered_any = true;
                content =
                    content.child(
                        col()
                            .gap(px(10.))
                            .child(section_header_row(
                                t.tr("Built-in skills", "内置技能"),
                                overview.skills.builtin.len(),
                                t,
                            ))
                            .child(
                                card_surface(t).overflow_hidden().children(
                                    overview.skills.builtin.iter().enumerate().map(
                                        |(idx, skill)| {
                                            self.render_live_market_builtin_skill_row(
                                                skill,
                                                idx > 0,
                                                cx,
                                            )
                                        },
                                    ),
                                ),
                            ),
                    );
            }
            if !overview.skills.own.is_empty() {
                rendered_any = true;
                content =
                    content.child(
                        col()
                            .gap(px(10.))
                            .child(section_header_row(
                                t.tr("Agent skills", "智能体自带技能"),
                                overview.skills.own.len(),
                                t,
                            ))
                            .child(
                                card_surface(t).overflow_hidden().children(
                                    overview.skills.own.iter().enumerate().map(|(idx, skill)| {
                                        render_own_skill_row(skill, idx > 0, t)
                                    }),
                                ),
                            ),
                    );
            }
        } else if filter == InstalledFilter::Mcp {
            if self.can_use_live_manual_mcp() {
                rendered_any = true;
                if self.live_market.manual_mcp.open {
                    content = content.child(self.render_live_manual_mcp_panel(cx));
                } else {
                    content = content.child(self.render_live_manual_mcp_entry_slot(
                        "live-mkt-open-manual-mcp-installed",
                        cx,
                    ));
                }
            }
            if overview.mcp.insight_has_error {
                rendered_any = true;
                content = content.child(self.render_live_market_notice(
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
            } else if !overview.mcp.servers.is_empty() {
                rendered_any = true;
                content = content.child(
                    col()
                        .gap(px(10.))
                        .child(section_header_row(
                            t.tr("MCP servers", "MCP 服务器"),
                            overview.mcp.servers.len(),
                            t,
                        ))
                        .child(
                            card_surface(t).overflow_hidden().children(
                                overview
                                    .mcp
                                    .servers
                                    .iter()
                                    .enumerate()
                                    .map(|(idx, server)| {
                                        self.render_live_market_mcp_row(
                                            overview,
                                            server,
                                            idx > 0,
                                            cx,
                                        )
                                    }),
                            ),
                        ),
                );
            }
        } else if filter == InstalledFilter::Workflows {
            rendered_any = true;
            let plugin_workflows: usize = overview
                .plugins
                .installed
                .iter()
                .map(|p| p.workflows_count)
                .sum();
            content = content.child(render_workflows_entry_slot(
                "live-mkt-open-workflows-installed",
                plugin_workflows,
                t,
                cx,
            ));
            content = content.children(self.managed_workflow_rows("", cx));
        }

        if !rendered_any {
            content = content.child(self.render_live_installed_empty_card(cx));
        }

        body.child(content)
    }

    fn render_live_installed_overview(
        &self,
        overview: &MarketOverview,
        counts: &LiveInstalledCounts,
        col_w: f32,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mut section = col().w_full().mt(px(22.)).gap(px(12.));

        // Section heading: `按类型` / `By kind`
        let heading = t.tr("By kind", "按类型");
        section = section.child(
            div()
                .text_size(px(13.))
                .line_height(px(18.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("fill-ink"))
                .child(heading),
        );

        // 1. Plugins overview card
        let plugin_tiles: Vec<AnyElement> = overview
            .plugins
            .installed
            .iter()
            .take(5)
            .map(|p| {
                self.market_tile_sized(
                    Some(&p.id),
                    "plugin",
                    tile_for_brand(None, &p.name, "plugin"),
                    30.,
                    cx,
                )
                .into_any_element()
            })
            .collect();
        let plugin_on = overview
            .plugins
            .installed
            .iter()
            .filter(|p| p.enabled)
            .count();
        let plugin_warn = overview
            .plugins
            .installed
            .iter()
            .filter(|p| {
                matches!(p.state.as_str(), "needsSetup" | "error" | "recalled") || p.has_held_update
            })
            .count();
        let (plugin_status, plugin_tone) = kind_overview_status(
            counts.plugins,
            plugin_on,
            plugin_warn,
            overview
                .plugins
                .installed
                .iter()
                .filter(|p| p.has_update)
                .count(),
            t,
        );
        let plugins_card = render_kind_overview_card(
            "live-ov-plugins",
            "PuzzleIcon",
            t.tr("Plugins", "插件"),
            counts.plugins,
            plugin_tiles,
            counts.plugins.saturating_sub(5),
            plugin_status,
            plugin_tone,
            t,
            |this, cx| {
                this.live_market.installed_filter = Some(InstalledFilter::Plugins);
                cx.notify();
            },
            cx,
        )
        .into_any_element();

        // 2. MCP servers overview card
        let mcp_tiles: Vec<AnyElement> = overview
            .mcp
            .servers
            .iter()
            .take(5)
            .map(|s| {
                item_tile_sized(tile_for_brand(None, &s.server_id, "mcp"), 30., t)
                    .into_any_element()
            })
            .collect();
        let mcp_on = overview
            .mcp
            .servers
            .iter()
            .filter(|s| matches!(s.run_state.as_str(), "running" | "starting" | "by-agent"))
            .count();
        let mcp_warn = overview
            .mcp
            .servers
            .iter()
            .filter(|s| {
                matches!(s.run_state.as_str(), "needs-sign-in" | "error")
                    || s.pending_tool_changes > 0
            })
            .count();
        let (mcp_status, mcp_tone) = kind_overview_status(counts.mcp, mcp_on, mcp_warn, 0, t);
        let mcp_card = render_kind_overview_card(
            "live-ov-mcp",
            "PlugSocketIcon",
            t.tr("MCP servers", "MCP 服务器"),
            counts.mcp,
            mcp_tiles,
            counts.mcp.saturating_sub(5),
            mcp_status,
            mcp_tone,
            t,
            |this, cx| {
                this.live_market.installed_filter = Some(InstalledFilter::Mcp);
                cx.notify();
            },
            cx,
        )
        .into_any_element();

        // 3. Skills overview card
        let skill_tiles: Vec<AnyElement> = (0..counts.skills.min(5))
            .map(|_| item_tile_sized(TileBrand::ReviewViolet, 30., t).into_any_element())
            .collect();
        let (skill_status, skill_tone) =
            kind_overview_status(counts.skills, counts.skills, 0, 0, t);
        let skills_card = render_kind_overview_card(
            "live-ov-skills",
            "SparklesIcon",
            t.tr("Skills", "技能"),
            counts.skills,
            skill_tiles,
            counts.skills.saturating_sub(5),
            skill_status,
            skill_tone,
            t,
            |this, cx| {
                this.live_market.installed_filter = Some(InstalledFilter::Skills);
                cx.notify();
            },
            cx,
        )
        .into_any_element();

        // 4. Workflows overview card
        let wf_tiles: Vec<AnyElement> = (0..counts.workflows.min(5))
            .map(|_| item_tile_sized(TileBrand::WorkflowTeal, 30., t).into_any_element())
            .collect();
        let (wf_status, wf_tone) =
            kind_overview_status(counts.workflows, counts.workflows, 0, 0, t);
        let workflows_card = render_kind_overview_card(
            "live-ov-workflows",
            "WorkflowSquare03Icon",
            t.tr("Workflows", "工作流"),
            counts.workflows,
            wf_tiles,
            counts.workflows.saturating_sub(5),
            wf_status,
            wf_tone,
            t,
            |this, cx| {
                this.live_market.installed_filter = Some(InstalledFilter::Workflows);
                cx.notify();
            },
            cx,
        )
        .into_any_element();

        // 5. Import from agents
        let mut agent_names: BTreeSet<&'static str> = BTreeSet::new();
        let mut agent_marks: Vec<&'static str> = Vec::new();
        for p in &overview.plugins.own {
            let mark = host_live::mark(&p.agent_id);
            if !agent_marks.contains(&mark) {
                agent_marks.push(mark);
            }
            agent_names.insert(agent_label_for_id(&p.agent_id));
        }
        for s in &overview.skills.own {
            let mark = host_live::mark(&s.agent_id);
            if !agent_marks.contains(&mark) {
                agent_marks.push(mark);
            }
            agent_names.insert(agent_label_for_id(&s.agent_id));
        }
        let sources_str = if agent_names.is_empty() {
            t.tr(
                "Scan local Claude Code, Codex, and Cursor configs.",
                "扫描本机 Claude Code、Codex 与 Cursor 中的已有配置。",
            )
            .to_owned()
        } else {
            let list: Vec<&str> = agent_names.into_iter().collect();
            if t.zh {
                format!("发现于 {}。", list.join("、"))
            } else {
                format!("Found in {}.", list.join(", "))
            }
        };
        let import_card = render_import_overview_card(
            "live-ov-import-btn",
            counts.agent_import_count,
            if agent_marks.is_empty() {
                &["ClaudeMark", "CodexMark"]
            } else {
                &agent_marks
            },
            SharedString::from(sources_str),
            t,
            |this, cx| this.open_market_import_agents(cx),
            cx,
        )
        .into_any_element();

        let cards = vec![
            plugins_card,
            mcp_card,
            skills_card,
            workflows_card,
            import_card,
        ];

        section.child(render_overview_cards_grid(cards, col_w))
    }

    fn render_live_installed_empty_card(&self, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let empty_title = t.tr("Nothing installed in this category", "此分类下尚未安装扩展");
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
                    this.live_market.discover_kind = Some(MarketKindFilter::All);
                    cx.notify();
                })),
            )
    }

    fn render_live_market_builtin_standalone(
        &self,
        col_w: f32,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let two_cols = col_w >= 760.;
        let builtin_error = self
            .live_market
            .overview
            .as_ref()
            .is_some_and(|ov| ov.mcp.has_error && ov.mcp.builtin.is_none());
        let t = self.theme;
        col()
            .w_full()
            .gap(px(10.))
            .when(builtin_error, |el| {
                el.child(self.render_live_market_notice(
                    t.tr(
                        "Could not read Kettu MCP status",
                        "无法读取 Kettu 内置 MCP 状态",
                    ),
                    t.tr(
                        "Retry to query the built-in MCP server on this host.",
                        "请重试读取本机内置 MCP 服务器状态。",
                    ),
                    Some(("live-builtin-retry", t.tr("Retry", "重试"), false)),
                    cx,
                ))
            })
            .child(self.render_live_market_builtin_kettu_body(two_cols, cx))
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
            .child(
                div()
                    .when(!enabled, |el| el.opacity(0.55))
                    .child(self.market_tile_sized(
                        Some(&plugin.id),
                        "plugin",
                        tile_for_brand(None, &plugin.name, "plugin"),
                        40.,
                        cx,
                    )),
            )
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
                    .child(if plugin.state == "recalled" && !enabled {
                        let recall_id = plugin_id_toggle.clone();
                        button_base(
                            SharedString::from(format!("live-plug-recall-{}", plugin.id)),
                            t.tr("Review recall", "查看召回"),
                            Some("Alert02Icon"),
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.open_live_market_detail(
                                LiveDetailTarget::InstalledPlugin(recall_id.clone()),
                                cx,
                            );
                        }))
                        .into_any_element()
                    } else {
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
                        }))
                        .into_any_element()
                    })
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
}

pub(crate) fn short_server_label(server_id: &str) -> String {
    let tail = server_id.rsplit('/').next().unwrap_or(server_id);
    tail.rsplit(':').next().unwrap_or(tail).to_owned()
}

fn agent_label_for_id(agent_id: &str) -> &'static str {
    let lower = agent_id.to_ascii_lowercase();
    if lower.contains("claude") {
        "Claude Code"
    } else if lower.contains("codex") {
        "Codex"
    } else if lower.contains("cursor") {
        "Cursor"
    } else if lower.contains("opencode") {
        "OpenCode"
    } else if lower.contains("copilot") {
        "GitHub Copilot"
    } else {
        "Agent"
    }
}

fn kind_overview_status(
    total: usize,
    on: usize,
    warn: usize,
    updates: usize,
    t: Theme,
) -> (SharedString, KindOverviewStatusTone) {
    if total == 0 {
        return (
            SharedString::from(t.tr("None installed", "尚未安装")),
            KindOverviewStatusTone::Muted,
        );
    }
    if warn > 0 {
        let lbl = if t.zh {
            format!("{warn} 项待处理")
        } else {
            format!("{warn} need attention")
        };
        return (SharedString::from(lbl), KindOverviewStatusTone::Warn);
    }
    if updates > 0 {
        let lbl = if t.zh {
            format!("{updates} 项可更新")
        } else {
            format!("{updates} update(s)")
        };
        return (SharedString::from(lbl), KindOverviewStatusTone::Update);
    }
    if on == 0 {
        return (
            SharedString::from(t.tr("All off", "全部关闭")),
            KindOverviewStatusTone::Muted,
        );
    }
    let lbl = if on == total {
        t.tr("All on", "均已开启").to_owned()
    } else if t.zh {
        format!("{on} 项已开启")
    } else {
        format!("{on} on")
    };
    (SharedString::from(lbl), KindOverviewStatusTone::Ok)
}

fn catalog_server_entry(
    server: &LiveCatalogServer,
    section_id: &str,
    installed: bool,
    t: Theme,
) -> LiveEntryItem {
    LiveEntryItem {
        id: format!("mcp-{}", server.id),
        tile: tile_for_brand(server.brand.as_deref(), &server.id, "mcp"),
        image_id: None,
        image_kind: None,
        title: server.title.clone(),
        publisher: format_publisher_label(&server.publisher, server.official),
        kind_label: t.tr("MCP server", "MCP 服务器"),
        description: server.description.clone(),
        handle: None,
        updated: server.updated.clone().unwrap_or_default(),
        verified: server.official,
        installed,
        installs: None,
        use_group: classify_mcp_use_group(
            section_id,
            &server.id,
            &server.title,
            &server.description,
        ),
        skill_scenario: None,
        mcp_category: Some(infer_mcp_category(
            Some(section_id),
            &server.id,
            &server.title,
            &server.description,
        )),
        target: if installed {
            LiveDetailTarget::InstalledMcp(server.id.clone())
        } else {
            LiveDetailTarget::CatalogMcp(server.id.clone())
        },
    }
}

fn catalog_skill_entry(skill: &LiveCatalogSkill, t: Theme) -> LiveEntryItem {
    let verified = skill.official || skill.trust == "verified" || skill.trust == "official";
    LiveEntryItem {
        id: format!("skill-{}", skill.id),
        tile: tile_for_brand(None, &skill.name, "skill"),
        image_id: None,
        image_kind: None,
        title: skill.title.clone(),
        publisher: format_publisher_label(&skill.publisher, verified),
        kind_label: t.tr("Skill", "技能"),
        description: skill.description.clone(),
        handle: None,
        updated: String::new(),
        verified,
        installed: false,
        installs: None,
        use_group: classify_skill_use_group(
            skill.category.as_deref(),
            &skill.name,
            &skill.description,
        ),
        skill_scenario: Some(infer_skill_scenario(
            skill.category.as_deref(),
            &skill.name,
            &skill.description,
        )),
        mcp_category: None,
        target: LiveDetailTarget::CatalogSkill(skill.id.clone()),
    }
}

fn community_item_entry(item: &LiveCommunityItem, installed: bool, t: Theme) -> LiveEntryItem {
    LiveEntryItem {
        id: format!("comm-{}", item.id),
        tile: tile_for_brand(None, &item.slug, &item.kind),
        image_id: Some(item.id.clone()),
        image_kind: Some(item.kind.clone()),
        title: item.name.clone(),
        publisher: format_publisher_label(&item.handle, item.official),
        kind_label: community_kind_label(&item.kind, t),
        description: item.description.clone(),
        handle: Some(item.handle.clone()),
        updated: item.updated_at.clone(),
        verified: item.official,
        installed,
        installs: item.installs,
        use_group: classify_community_use_group(
            item.category.as_deref(),
            &item.slug,
            &item.name,
            &item.description,
            &item.tags,
        ),
        skill_scenario: (item.kind == "skill")
            .then(|| infer_skill_scenario(item.category.as_deref(), &item.slug, &item.description)),
        mcp_category: (item.kind == "mcp-server").then(|| {
            infer_mcp_category(
                item.category.as_deref(),
                &item.slug,
                &item.name,
                &item.description,
            )
        }),
        target: LiveDetailTarget::Community(item.id.clone()),
    }
}

fn section_header_row(label: &'static str, count: usize, t: Theme) -> Div {
    row()
        .gap(px(7.))
        .child(
            div()
                .text_size(px(14.))
                .font_weight(text_medium(label))
                .text_color(t.c("fill-ink"))
                .child(label),
        )
        .child(
            div()
                .text_size(px(12.5))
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
    let mut grid = col().w_full().mt(px(18.)).gap(px(12.));
    for _ in 0..2 {
        let mut line = row().w_full().gap(px(CARD_GAP));
        for _ in 0..cols.max(1) {
            line = line.child(
                col()
                    .flex_1()
                    .min_w_0()
                    .h(px(card_height(t)))
                    .p(px(CARD_INSET))
                    .gap(px(10.))
                    .rounded(px(14.))
                    .bg(t.c("shell-card"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .gap(px(12.))
                            .child(
                                div()
                                    .size(px(40. * t.ui_scale()))
                                    .rounded(px(10.))
                                    .bg(t.c("bg-subtle")),
                            )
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

    card_surface(t).mt(px(14.)).p(px(14.)).gap(px(8.)).child(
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
                            format!("{} · {}", skill.agent_id, skill.name)
                        } else {
                            skill.description.clone()
                        }),
                ),
        )
}
