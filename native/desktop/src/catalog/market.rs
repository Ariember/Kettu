mod cards;
pub(super) mod components;
mod home;
pub(super) mod live;
pub(super) mod rail;

use gpui::prelude::*;
use gpui::{
    AnyElement, Div, FontWeight, MouseButton, SharedString, Stateful, WindowControlArea, div, px,
};

use self::cards::{MarketEntryView, card_columns, card_grid, render_entry_card};
use self::components::{
    KindOverviewStatusTone, infer_mcp_category, infer_skill_scenario, render_discover_section_head,
    render_filter_chip, render_icon_refresh_button, render_import_overview_card,
    render_kind_overview_card, render_market_page_head, render_needs_inbox_button,
    render_needs_inbox_drawer, render_overview_cards_grid, render_sort_trigger,
};
use self::rail::{AddMenuAction, MarketLayout, RailNavTarget, render_add_menu_popover};
use crate::Workbench;
use crate::catalog::data::{MarketItem, MarketKind, TileBrand};
use crate::catalog::widgets::{
    BtnSize, BtnVariant, PillTone, agent_display_name, button_base, card_surface,
    catalog_card_shadow, item_tile, item_tile_sized, kettu_input, status_pill, text_medium,
    toggle_switch, ui_medium,
};
use crate::catalog::{
    InstalledFilter, MarketKindFilter, MarketSort, MarketSpace, MarketSubView, McpCategory,
    SkillScenario, SmartAddKind,
};
use crate::ui::{SCROLLBAR_WIDTH, Theme, col, icon, row, scrollbar};

const FEATURED_COUNT: usize = 3;
const SHELF_PREVIEW_COUNT: usize = 6;
const CARD_INSET: f32 = 14.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiscoverGroup {
    Featured,
    Development,
    Design,
    Documents,
    Bots,
    Kind(MarketKindFilter),
}

impl DiscoverGroup {
    fn id(self) -> &'static str {
        match self {
            Self::Featured => "featured",
            Self::Development => "use-development",
            Self::Design => "use-design",
            Self::Documents => "use-documents",
            Self::Bots => "use-bots",
            Self::Kind(_) => "kind",
        }
    }

    fn title(self, t: Theme) -> &'static str {
        match self {
            Self::Featured => t.tr("Featured", "精选"),
            Self::Development => t.tr("Development", "开发"),
            Self::Design => t.tr("Design", "设计"),
            Self::Documents => t.tr("Documents & data", "文档与数据"),
            Self::Bots => t.tr("Bots & alerts", "Bot 与提醒"),
            Self::Kind(filter) => filter.label(t),
        }
    }

    fn subtitle(self, t: Theme) -> Option<&'static str> {
        match self {
            Self::Featured => {
                Some(t.tr("Picked by the Kettu team this week", "Kettu 团队本周推荐"))
            }
            _ => None,
        }
    }

    fn purpose(item: &MarketItem) -> Self {
        match (item.kind, item.tile) {
            (MarketKind::Plugin, _) => Self::Bots,
            (_, TileBrand::DesignTeal | TileBrand::Figma) => Self::Design,
            (_, TileBrand::Notion) => Self::Documents,
            _ => Self::Development,
        }
    }
}

fn discover_items<'a>(items: &'a [MarketItem], demo: bool, query: &str) -> Vec<&'a MarketItem> {
    let mut visible: Vec<_> = items
        .iter()
        .filter(|it| it.is_discoverable(demo) && it.matches_query(query))
        .collect();
    if !query.trim().is_empty() {
        visible.sort_by_key(|item| {
            (
                !item.verified,
                match item.kind {
                    MarketKind::Mcp => 0,
                    MarketKind::Plugin => 1,
                    MarketKind::Skill => 2,
                    MarketKind::Workflow => 3,
                },
            )
        });
    }
    visible
}

struct DiscoverSection<'a> {
    group: DiscoverGroup,
    entries: Vec<&'a MarketItem>,
}

// discover-model.ts::buildFeatured: balanced 3-up Featured set across MCP, plugins,
// skills and workflows without duplicating entries into the use shelves.
fn discover_sections<'a>(
    items: &[&'a MarketItem],
    filter: MarketKindFilter,
) -> Vec<DiscoverSection<'a>> {
    use DiscoverGroup::*;
    if filter != MarketKindFilter::All {
        let entries: Vec<_> = items
            .iter()
            .copied()
            .filter(|it| filter.matches(it.kind))
            .collect();
        return if entries.is_empty() {
            vec![]
        } else {
            vec![DiscoverSection {
                group: Kind(filter),
                entries,
            }]
        };
    }
    let mut featured = Vec::with_capacity(FEATURED_COUNT);
    let mut sources = [
        MarketKind::Mcp,
        MarketKind::Plugin,
        MarketKind::Skill,
        MarketKind::Workflow,
    ]
    .map(|kind| {
        let mut candidates: Vec<_> = items
            .iter()
            .copied()
            .filter(|item| item.featured && item.kind == kind)
            .collect();
        candidates.sort_by_key(|item| item.tile == TileBrand::RemoteDesktop);
        candidates.into_iter()
    });
    let mut seen = std::collections::HashSet::new();
    while featured.len() < FEATURED_COUNT {
        let before = featured.len();
        for source in &mut sources {
            if let Some(item) = source.find(|item| seen.insert(item.id)) {
                featured.push(item);
                if featured.len() == FEATURED_COUNT {
                    break;
                }
            }
        }
        if before == featured.len() {
            break;
        }
    }

    let mut sections = vec![DiscoverSection {
        group: Featured,
        entries: featured,
    }];
    for group in [Development, Design, Documents, Bots] {
        let entries: Vec<_> = items
            .iter()
            .copied()
            .filter(|it| DiscoverGroup::purpose(it) == group && seen.insert(it.id))
            .collect();
        if !entries.is_empty() {
            sections.push(DiscoverSection { group, entries });
        }
    }
    sections.retain(|s| !s.entries.is_empty());
    sections
}

fn market_button(
    id: impl Into<gpui::ElementId>,
    label: &'static str,
    glyph: Option<&'static str>,
    t: Theme,
) -> Stateful<Div> {
    button_base(id, label, glyph, BtnVariant::Secondary, BtnSize::Sm, t)
        .h(px(24.))
        .px(px(8.))
        .when(glyph.is_some(), |el| el.pl(px(6.)))
        .gap(px(4.))
        .rounded(px(6.))
        .border_0()
        .text_size(px(12.))
        .line_height(px(16.))
        .shadow(catalog_card_shadow(t, false))
}

impl Workbench {
    pub(crate) fn render_marketplace_root(
        &mut self,
        width: f32,
        height: f32,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        if self.live.is_some() {
            return self.render_live_marketplace_root(width, height, window, cx);
        }
        match self.catalog.market_view.clone() {
            MarketSubView::WorkflowEditor(wf_id) => {
                return self.render_workflow_editor(&wf_id, width, height, window, cx);
            }
            MarketSubView::WorkflowRunPreview(wf_id) => {
                return self.render_workflow_run_preview(&wf_id, width, height, window, cx);
            }
            _ => {}
        }
        self.render_market_shell(width, height, window, cx)
    }

    fn handle_demo_rail_select(
        &mut self,
        target: RailNavTarget,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        self.catalog.add_menu_open = false;
        self.catalog.sort_menu_open = false;
        self.catalog.expanded_section = None;
        self.catalog.expanded_dev = false;
        self.catalog.smart_add_open = None;

        self.catalog.publish_callout_open = false;

        if let Some(inp) = &self.catalog.inputs.market_search
            && !inp.read(cx).value().is_empty()
        {
            inp.update(cx, |state, cx| state.set_value("", window, cx));
        }

        match target {
            RailNavTarget::Discover => {
                self.catalog.market_view = MarketSubView::Directory;
                self.catalog.market_space = MarketSpace::Discover;
                self.catalog.discover_kind = MarketKindFilter::All;
            }
            RailNavTarget::Plugins => {
                self.catalog.market_view = MarketSubView::Directory;
                self.catalog.market_space = MarketSpace::Discover;
                self.catalog.discover_kind = MarketKindFilter::Plugins;
            }
            RailNavTarget::Skills => {
                self.catalog.market_view = MarketSubView::Directory;
                self.catalog.market_space = MarketSpace::Discover;
                self.catalog.discover_kind = MarketKindFilter::Skills;
                self.catalog.skill_scenario = None;
            }
            RailNavTarget::Mcp => {
                self.catalog.market_view = MarketSubView::Directory;
                self.catalog.market_space = MarketSpace::Discover;
                self.catalog.discover_kind = MarketKindFilter::Mcp;
                self.catalog.mcp_category = None;
            }
            RailNavTarget::Workflows => {
                self.catalog.market_view = MarketSubView::Directory;
                self.catalog.market_space = MarketSpace::Discover;
                self.catalog.discover_kind = MarketKindFilter::Workflows;
            }
            RailNavTarget::Installed => {
                self.catalog.market_view = MarketSubView::Directory;
                self.catalog.market_space = MarketSpace::Installed;
                self.catalog.installed_filter = InstalledFilter::All;
            }
            RailNavTarget::Updates => {
                self.catalog.market_view = MarketSubView::Directory;
                self.catalog.market_space = MarketSpace::Updates;
            }
            RailNavTarget::Builtin => {
                self.catalog.market_view = MarketSubView::BuiltinKettu;
                self.catalog.market_space = MarketSpace::Installed;
            }
            RailNavTarget::Publish => {
                self.catalog.market_view = MarketSubView::Directory;
                self.catalog.market_space = MarketSpace::You;
            }
        }
        cx.notify();
    }

    fn handle_demo_add_menu_action(
        &mut self,
        action: AddMenuAction,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        self.catalog.add_menu_open = false;
        self.catalog.market_view = MarketSubView::Directory;
        match action {
            AddMenuAction::Github => self.open_market_add(SmartAddKind::GithubRepo, window, cx),
            AddMenuAction::Mcp => self.open_market_add(SmartAddKind::McpServer, window, cx),
            AddMenuAction::Local => self.open_market_add(SmartAddKind::WorkflowDraft, window, cx),
            AddMenuAction::ImportAgents => {
                self.catalog.market_space = MarketSpace::Installed;
                self.catalog.installed_filter = InstalledFilter::All;
                self.notice(
                    self.theme.tr(
                        "Connect a local host to import extensions from Claude Code, Codex, or VS Code.",
                        "连接本机服务后即可从 Claude Code、Codex 或 VS Code 导入已有扩展。",
                    ),
                    cx,
                );
            }
        }
    }

    fn market_add_button(&self, compact: bool, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let open = self.catalog.add_menu_open && self.live.is_none();
        let enabled = self.live.is_none() || self.services_ready();
        let label = t.tr("Add to Marketplace", "添加到市场");
        let button = row()
            .id("market-add")
            .role(gpui::Role::Button)
            .aria_label(label)
            .flex_none()
            .h(px(28. * t.ui_scale()))
            .px(px(if compact { 7. } else { 9. }))
            .gap(px(5.))
            .justify_center()
            .rounded(px(8.))
            .whitespace_nowrap()
            .text_size(px(t.ui))
            .text_color(t.c("shell-ink"))
            .when(open, |el| el.bg(t.c("shell-select")))
            .when(!enabled, |el| el.opacity(0.5))
            .when(enabled, |el| {
                el.cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                    .hover(|s| s.bg(t.c("shell-hover")))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_market_rail(window, cx);
                        this.catalog.sort_menu_open = false;
                        this.live_market.sort_menu_open = false;
                        if this.live.is_some() {
                            this.handle_live_add_menu_action(AddMenuAction::Github, window, cx);
                        } else {
                            this.catalog.add_menu_open = !this.catalog.add_menu_open;
                        }
                        cx.notify();
                    }))
            })
            .tooltip(move |window, cx| {
                gpui_component::tooltip::Tooltip::new(label).build(window, cx)
            })
            .child(icon("PlusSignIcon", 14., t.c("shell-ink")))
            .when(!compact, |el| el.child(t.tr("Add", "添加")));

        crate::ui::test_target(div(), "market-add")
            .relative()
            .flex_none()
            .child(button)
            .when(open, |el| {
                let menu = render_add_menu_popover(
                    "market",
                    if self.demo { 3 } else { 0 },
                    t,
                    |this, action, window, cx| this.handle_demo_add_menu_action(action, window, cx),
                    cx,
                );
                el.child(
                    div().absolute().top_full().right_0().child(
                        gpui::deferred(
                            gpui::anchored()
                                .anchor(gpui::Anchor::TopRight)
                                .offset(gpui::point(px(0.), px(6.)))
                                .snap_to_window_with_margin(px(8.))
                                .child(menu),
                        )
                        .with_priority(30),
                    ),
                )
            })
    }

    fn select_market_section(
        &mut self,
        target: RailNavTarget,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        self.close_market_rail(window, cx);
        self.catalog.inbox_drawer_open = false;
        self.live_market.inbox_drawer_open = false;
        if self.live.is_some() {
            self.handle_live_rail_select(target, window, cx);
        } else {
            self.handle_demo_rail_select(target, window, cx);
        }
    }

    fn market_library_links(&self, updates: usize, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        row().flex_wrap().gap(px(8.)).children(
            [RailNavTarget::Updates, RailNavTarget::Builtin]
                .into_iter()
                .map(|target| {
                    let label = target.label(t);
                    let label = if target == RailNavTarget::Updates && updates > 0 {
                        SharedString::from(format!("{label} ({updates})"))
                    } else {
                        SharedString::from(label)
                    };
                    button_base(
                        target.element_id("installed"),
                        label,
                        Some(target.icon_name()),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_market_section(target, window, cx)
                    }))
                }),
        )
    }

    pub(super) fn market_breadcrumb(
        &self,
        id: &'static str,
        layout: MarketLayout,
        title: impl Into<SharedString>,
        back: impl Fn(&mut Self, &mut gpui::Window, &mut gpui::Context<Self>) + 'static,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let (space, kind) = self.market_section();
        let searching = self
            .catalog
            .inputs
            .market_search
            .as_ref()
            .is_some_and(|input| !input.read(cx).value().trim().is_empty());
        let parent = if searching {
            t.tr("Search results", "搜索结果")
        } else {
            match space {
                MarketSpace::Discover => kind.page_title(t),
                MarketSpace::You => RailNavTarget::Publish.label(t),
                MarketSpace::Installed | MarketSpace::Updates | MarketSpace::Builtin => {
                    RailNavTarget::Installed.label(t)
                }
            }
        };
        row()
            .min_w_0()
            .gap(px(6.))
            .child(
                row()
                    .id(id)
                    .role(gpui::Role::Button)
                    .aria_label(parent)
                    .max_w(px(layout.width(false) * 0.7))
                    .h(px(26.))
                    .px(px(5.))
                    .ml(px(-5.))
                    .gap(px(3.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .text_size(px(t.ui))
                    .text_color(t.c("shell-muted"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.focus.focus(window, cx);
                        back(this, window, cx);
                    }))
                    .child(icon("ArrowLeft01Icon", 13., t.c("shell-muted")))
                    .child(div().min_w_0().truncate().child(parent)),
            )
            .child(div().text_color(t.c("shell-faint")).child("/"))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(t.ui))
                    .text_color(t.c("shell-muted"))
                    .child(title.into()),
            )
    }

    fn library_breadcrumb(
        &self,
        space: MarketSpace,
        layout: MarketLayout,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let section = if space == MarketSpace::Updates {
            RailNavTarget::Updates
        } else {
            RailNavTarget::Builtin
        };
        self.market_breadcrumb(
            "market-library-back",
            layout,
            section.label(self.theme),
            |this, window, cx| this.select_market_section(RailNavTarget::Installed, window, cx),
            cx,
        )
        .mb(px(8.))
    }

    fn market_section(&self) -> (MarketSpace, MarketKindFilter) {
        if self.live.is_some() {
            (
                self.live_market.current_space(),
                self.live_market.current_discover_kind(),
            )
        } else {
            (self.catalog.market_space, self.catalog.discover_kind)
        }
    }

    fn render_market_frame(&self, pane: AnyElement, cx: &mut gpui::Context<Self>) -> Stateful<Div> {
        row()
            .id("market-shell")
            .relative()
            .size_full()
            .bg(self.theme.c("bg-app"))
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.catalog.add_menu_open
                        || this.catalog.sort_menu_open
                        || this.live_market.sort_menu_open
                    {
                        this.catalog.add_menu_open = false;
                        this.catalog.sort_menu_open = false;
                        this.live_market.sort_menu_open = false;
                        cx.notify();
                    }
                }),
            )
            .child(pane)
    }

    fn render_market_shell(
        &mut self,
        width: f32,
        height: f32,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let query = self
            .catalog
            .inputs
            .market_search
            .as_ref()
            .map(|s| s.read(cx).value().to_string())
            .unwrap_or_default();
        let layout = MarketLayout::new(width, t.ui);

        let right_pane: AnyElement = match self.catalog.market_view.clone() {
            MarketSubView::BuiltinKettu => self.render_builtin_kettu_detail(layout, height, cx),
            MarketSubView::ItemDetail(item_id) => {
                self.render_market_item_detail(&item_id, layout, height, cx)
            }
            _ => self.render_market_directory_pane(&query, layout, height, window, cx),
        };

        let mut shell = self.render_market_frame(right_pane, cx);

        if self.catalog.inbox_drawer_open {
            shell = shell.child(render_needs_inbox_drawer(
                "demo-mkt",
                Vec::new(),
                t,
                |this, cx| {
                    this.catalog.inbox_drawer_open = false;
                    cx.notify();
                },
                cx,
            ));
        }

        shell.into_any_element()
    }

    fn render_market_directory_pane(
        &mut self,
        query: &str,
        layout: MarketLayout,
        height: f32,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let space = self.catalog.market_space;
        let pane_w = layout.pane;
        let list =
            query.trim().is_empty() && matches!(space, MarketSpace::Installed | MarketSpace::You);
        let col_w = layout.width(list);
        let scope = match space {
            MarketSpace::Discover => self.catalog.discover_kind as usize,
            MarketSpace::Installed => self.catalog.installed_filter as usize,
            _ => 0,
        };
        let key = SharedString::from(format!(
            "market-mk4-{space:?}-{scope}-{}-{}-{}",
            self.catalog.expanded_section.as_deref().unwrap_or(""),
            self.catalog.smart_add_open.is_some(),
            !query.trim().is_empty()
        ));
        let scroll = window.use_keyed_state(key, cx, |_, _| gpui::ScrollHandle::new());
        let scroll = scroll.read(cx).clone();

        let publish_callout = self
            .catalog
            .publish_callout_open
            .then(|| self.render_publish_callout(t, cx));
        let add_panel = self
            .catalog
            .smart_add_open
            .map(|kind| self.render_smart_add_panel(kind, t, cx));

        let body = if !query.trim().is_empty() {
            let scope = window.use_keyed_state("demo-market-search-scope", cx, |_, _| {
                if space == MarketSpace::Discover {
                    self.catalog.discover_kind
                } else {
                    MarketKindFilter::All
                }
            });
            self.render_demo_search_space(query.trim(), col_w, scope, cx)
        } else {
            match space {
                MarketSpace::Discover => self.render_discover_space(col_w, window, cx),
                MarketSpace::Installed => self.render_installed_space(col_w, cx),
                MarketSpace::Updates => self.render_demo_updates_space(cx),
                MarketSpace::Builtin => self.render_discover_space(col_w, window, cx),
                MarketSpace::You => self.render_account_space(cx),
            }
        };

        let page = layout
            .column(list)
            .when(
                query.trim().is_empty() && space == MarketSpace::Updates,
                |el| el.child(self.library_breadcrumb(space, layout, cx)),
            )
            .children(publish_callout)
            .children(add_panel)
            .child(body);

        div()
            .relative()
            .w(px(pane_w))
            .h(px(height))
            .bg(t.c("bg-app"))
            .child(
                div()
                    .id("catalog-market-scroll")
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
            .child(scrollbar("catalog-market-scrollbar", &scroll, t))
            .into_any_element()
    }

    fn render_publish_callout(&mut self, t: Theme, cx: &mut gpui::Context<Self>) -> Div {
        let title = t.tr(
            "Publishing is disabled in isolated preview",
            "隔离预览模式已停用发布",
        );
        card_surface(t)
            .mb(px(18.))
            .p(px(14.))
            .gap(px(8.))
            .border_color(t.c("border-default"))
            .child(
                row()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(icon("Upload04Icon", 15., t.c("shell-ink")))
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(text_medium(title))
                                    .text_color(t.c("shell-ink"))
                                    .child(title),
                            ),
                    )
                    .child(
                        button_base(
                            "mkt-publish-callout-close",
                            t.tr("Dismiss", "收起"),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.catalog.publish_callout_open = false;
                            cx.notify();
                        })),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(18.5))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "Publishing packages or accessing private listings requires a signed-in Kettu host session.",
                        "向市场发布扩展包或访问私有条目需要已登录的 Kettu 本机宿主会话。",
                    )),
            )
    }

    fn open_market_add(
        &mut self,
        kind: SmartAddKind,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        self.catalog.smart_add_open = Some(kind);
        self.sync_smart_add_placeholder(kind, window, cx);
        if let Some(inp) = &self.catalog.inputs.smart_add_input {
            inp.update(cx, |s, cx| s.set_value("", window, cx));
        }
        cx.notify();
    }

    fn render_smart_add_panel(
        &mut self,
        kind: SmartAddKind,
        t: Theme,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let title = match kind {
            SmartAddKind::McpServer => t.tr("Add MCP server", "添加 MCP 服务器"),
            SmartAddKind::GithubRepo => t.tr("Add from GitHub", "从 GitHub 添加"),
            SmartAddKind::WorkflowDraft => t.tr("New workflow draft", "新建工作流草稿"),
        };
        let hint = match kind {
            SmartAddKind::McpServer => t.tr(
                "Enter a command or remote URL. In isolated mode, submission stays local.",
                "输入启动命令或远程 URL。隔离模式下仅展示预览说明，不会启动本机进程。",
            ),
            SmartAddKind::GithubRepo => t.tr(
                "Enter a github.com repository URL containing a skill, plugin, or workflow.",
                "输入包含技能、插件或工作流的 github.com 仓库地址。",
            ),
            SmartAddKind::WorkflowDraft => t.tr(
                "Give the new workflow a title and open it directly in the local visual editor.",
                "为新工作流输入标题，将直接打开可视化工作流编辑器进行编排。",
            ),
        };

        let input_el = self
            .catalog
            .inputs
            .smart_add_input
            .as_ref()
            .map(|st| kettu_input(st, None, true, 34., t));

        card_surface(t)
            .mb(px(18.))
            .p(px(16.))
            .gap(px(10.))
            .border_color(t.c("border-default"))
            .child(
                row()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(text_medium(title))
                            .text_color(t.c("shell-ink"))
                            .child(title),
                    )
                    .child(
                        button_base(
                            "smart-add-close",
                            "",
                            Some("Cancel01Icon"),
                            BtnVariant::Ghost,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.catalog.smart_add_open = None;
                            cx.notify();
                        })),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(18.5))
                    .text_color(t.c("shell-muted"))
                    .child(hint),
            )
            .children(input_el)
            .child(
                row()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        button_base(
                            "smart-add-cancel",
                            t.tr("Cancel", "取消"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.catalog.smart_add_open = None;
                            cx.notify();
                        })),
                    )
                    .child(
                        button_base(
                            "smart-add-submit",
                            if kind == SmartAddKind::WorkflowDraft {
                                t.tr("Create & Edit", "创建并编辑")
                            } else {
                                t.tr("Add", "添加")
                            },
                            None,
                            BtnVariant::Primary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                let val = this
                                    .catalog
                                    .inputs
                                    .smart_add_input
                                    .as_ref()
                                    .map(|s| s.read(cx).value().trim().to_string())
                                    .unwrap_or_default();
                                match kind {
                                    SmartAddKind::WorkflowDraft => {
                                        let name = if val.is_empty() {
                                            this.theme
                                                .tr("Untitled workflow", "未命名工作流")
                                                .to_string()
                                        } else {
                                            val
                                        };
                                        this.new_workflow_draft(&name, window, cx);
                                    }
                                    SmartAddKind::McpServer | SmartAddKind::GithubRepo => {
                                        this.catalog.smart_add_open = None;
                                        this.report_host_unavailable(title, cx);
                                    }
                                }
                            },
                        )),
                    ),
            )
    }

    fn market_kind_filters(
        &self,
        kind: MarketKindFilter,
        categories: impl Iterator<Item = (Option<SkillScenario>, Option<McpCategory>)> + Clone,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let live = self.live.is_some();
        let (sort, open, scenario, category) = if live {
            (
                self.live_market.sort,
                self.live_market.sort_menu_open,
                self.live_market.skill_scenario,
                self.live_market.mcp_category,
            )
        } else {
            (
                self.catalog.market_sort,
                self.catalog.sort_menu_open,
                self.catalog.skill_scenario,
                self.catalog.mcp_category,
            )
        };
        let mut chips = row().flex_1().min_w_0().flex_wrap().gap(px(6.));
        if kind == MarketKindFilter::Skills {
            for sc in SkillScenario::ALL {
                let count = categories.clone().filter(|(s, _)| *s == Some(sc)).count();
                let selected = scenario == Some(sc);
                if count == 0 && !selected {
                    continue;
                }
                chips = chips.child(render_filter_chip(
                    format!("market-skill-{sc:?}"),
                    sc.label(t),
                    Some(count),
                    Some(t.c(sc.swatch_token())),
                    selected,
                    t,
                    move |this, cx| {
                        let next = (!selected).then_some(sc);
                        if live {
                            this.live_market.skill_scenario = next;
                        } else {
                            this.catalog.skill_scenario = next;
                        }
                        cx.notify();
                    },
                    cx,
                ));
            }
        } else if kind == MarketKindFilter::Mcp {
            for cat in McpCategory::ALL {
                let count = categories.clone().filter(|(_, c)| *c == Some(cat)).count();
                let selected = category == Some(cat);
                if count == 0 && !selected {
                    continue;
                }
                chips = chips.child(render_filter_chip(
                    format!("market-mcp-{cat:?}"),
                    cat.label(t),
                    Some(count),
                    None,
                    selected,
                    t,
                    move |this, cx| {
                        let next = (!selected).then_some(cat);
                        if live {
                            this.live_market.mcp_category = next;
                        } else {
                            this.catalog.mcp_category = next;
                        }
                        cx.notify();
                    },
                    cx,
                ));
            }
        }
        row()
            .w_full()
            .min_w_0()
            .min_h(px(52. * t.ui_scale()))
            .mt(px(8.))
            .mb(px(6.))
            .gap(px(12.))
            .flex_wrap()
            .child(chips)
            .child(render_sort_trigger(live, sort, open, t, cx))
    }

    fn render_demo_entry(
        &self,
        item: &MarketItem,
        prefix: &str,
        mixed: bool,
        query: &str,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let id = item.id;
        let name = item.name(t);
        let installed = item.installed;
        let view = MarketEntryView {
            id: format!("{prefix}-{id}").into(),
            tile: item.tile,
            image: None,
            title: name.into(),
            publisher: item.publisher.into(),
            handle: None,
            verified: item.verified,
            kind_label: mixed.then_some(item.kind.label(t)),
            description: item.desc(t).into(),
            installs: None,
            link: item.kind == MarketKind::Mcp,
            installed,
            busy: false,
        };
        render_entry_card(
            view,
            query,
            t,
            move |this, _, cx| {
                this.catalog.market_view = MarketSubView::ItemDetail(id.to_owned());
                cx.notify();
            },
            move |this, _, cx| {
                if installed {
                    this.catalog.market_view = MarketSubView::ItemDetail(id.to_owned());
                    cx.notify();
                } else {
                    this.report_host_unavailable(name, cx);
                }
            },
            cx,
        )
    }

    fn render_discover_space(
        &mut self,
        col_w: f32,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let filter = self.catalog.discover_kind;
        let columns = card_columns(col_w, t);
        let all_visible = discover_items(&self.catalog.market_items, self.demo, "");
        let sections = discover_sections(&all_visible, filter);

        let mut body = col().w_full();
        if filter == MarketKindFilter::All && self.catalog.expanded_section.is_none() {
            body = body.child(home::kind_cards(
                col_w,
                t,
                |kind, limit, size, _| {
                    all_visible
                        .iter()
                        .filter(|item| kind.matches(item.kind))
                        .take(limit)
                        .map(|item| home::Preview {
                            title: item.name(t).to_owned(),
                            description: item.desc(t).to_owned(),
                            icon: item_tile_sized(item.tile, size, t).into_any_element(),
                            target: home::PreviewTarget::Demo(item.id),
                        })
                        .collect()
                },
                window,
                cx,
            ));
        } else {
            body = body.child(render_market_page_head(
                filter.page_title(t),
                Some(home::kind_line(filter, t).into()),
                None,
                t,
            ));
        }

        if sections.is_empty() {
            return body.child(self.market_empty(""));
        }

        // Discover Home (`发现`)
        if filter == MarketKindFilter::All {
            let expanded = self.catalog.expanded_section.clone();
            if expanded.is_some() {
                body = body.child(
                    row().mt(px(14.)).child(
                        button_base(
                            "demo-sec-back",
                            t.tr("Discover", "发现"),
                            Some("ArrowLeft01Icon"),
                            BtnVariant::Ghost,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.catalog.expanded_section = None;
                            cx.notify();
                        })),
                    ),
                );
            }

            for section in sections {
                let sec_id = section.group.id();
                if section.group == DiscoverGroup::Featured {
                    if expanded.is_some() {
                        continue;
                    }
                    let cards: Vec<AnyElement> = section
                        .entries
                        .iter()
                        .map(|it| self.render_demo_entry(it, "demo-feat", true, "", cx))
                        .collect();
                    body = body.child(
                        col()
                            .w_full()
                            .mt(px(22.))
                            .child(render_discover_section_head(
                                section.group.title(t),
                                None,
                                section.group.subtitle(t),
                                None,
                                t,
                                cx,
                            ))
                            .child(card_grid(cards, columns)),
                    );
                    continue;
                }

                if let Some(ref exp) = expanded
                    && exp != sec_id
                {
                    continue;
                }
                let is_expanded = expanded.as_deref() == Some(sec_id);
                let total = section.entries.len();
                let show_more = !is_expanded && total > SHELF_PREVIEW_COUNT;
                let visible = if show_more {
                    &section.entries[..SHELF_PREVIEW_COUNT]
                } else {
                    &section.entries[..]
                };
                let sec_id_click = sec_id.to_owned();
                let see_all = show_more.then(|| {
                    (
                        SharedString::from(format!("demo-sec-more-{sec_id}")),
                        Box::new(
                            move |this: &mut Workbench,
                                  _: &mut gpui::Window,
                                  cx: &mut gpui::Context<Workbench>| {
                                this.catalog.expanded_section = Some(sec_id_click.clone());
                                cx.notify();
                            },
                        )
                            as Box<
                                dyn Fn(
                                    &mut Workbench,
                                    &mut gpui::Window,
                                    &mut gpui::Context<Workbench>,
                                ),
                            >,
                    )
                });
                let row_els = visible
                    .iter()
                    .map(|it| self.render_demo_entry(it, sec_id, true, "", cx))
                    .collect();

                body = body.child(
                    col()
                        .w_full()
                        .mt(px(if is_expanded { 16. } else { 32. }))
                        .child(render_discover_section_head(
                            section.group.title(t),
                            Some(total),
                            section.group.subtitle(t),
                            see_all,
                            t,
                            cx,
                        ))
                        .child(card_grid(row_els, columns)),
                );
            }
            return body;
        }

        // Kind pages use a dedicated filter above their entries.
        let mut items: Vec<&MarketItem> = sections
            .into_iter()
            .flat_map(|s| s.entries.into_iter())
            .collect();

        body = body.child(self.market_kind_filters(
            filter,
            items.iter().map(|it| match filter {
                MarketKindFilter::Skills => {
                    (Some(infer_skill_scenario(None, it.id, it.desc_en)), None)
                }
                MarketKindFilter::Mcp => (
                    None,
                    Some(infer_mcp_category(None, it.id, it.name_en, it.desc_en)),
                ),
                _ => (None, None),
            }),
            cx,
        ));
        if filter == MarketKindFilter::Skills
            && let Some(sc) = self.catalog.skill_scenario
        {
            items.retain(|it| infer_skill_scenario(None, it.id, it.desc_en) == sc);
        }
        if filter == MarketKindFilter::Mcp
            && let Some(cat) = self.catalog.mcp_category
        {
            items.retain(|it| infer_mcp_category(None, it.id, it.name_en, it.desc_en) == cat);
        }

        if self.catalog.market_sort == MarketSort::Az {
            items.sort_by_key(|a| a.name(t).to_lowercase());
        }

        let cards = items
            .iter()
            .map(|it| self.render_demo_entry(it, "demo-kind", false, "", cx))
            .collect();
        body.child(card_grid(cards, columns))
    }

    fn render_demo_search_space(
        &mut self,
        query: &str,
        col_w: f32,
        scope: gpui::Entity<MarketKindFilter>,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let columns = card_columns(col_w, t);
        let filter = *scope.read(cx);
        let visible: Vec<&MarketItem> =
            discover_items(&self.catalog.market_items, self.demo, query)
                .into_iter()
                .filter(|it| filter.matches(it.kind))
                .collect();

        let title = if t.zh {
            format!("“{query}”的搜索结果")
        } else {
            format!("Results for “{query}”")
        };
        let subtitle = if t.zh {
            format!("市场中共 {} 项", visible.len())
        } else {
            format!("{} in Marketplace", visible.len())
        };

        let mut out = col().w_full().child(render_market_page_head(
            title,
            Some(SharedString::from(subtitle)),
            None,
            t,
        ));

        let mut filter_bar = row().flex_wrap().gap(px(6.)).mt(px(16.));
        for f in rail::KIND_FILTERS {
            let scope = scope.clone();
            filter_bar = filter_bar.child(render_filter_chip(
                SharedString::from(format!("demo-search-f-{f:?}")),
                f.label(t),
                None,
                None,
                filter == f,
                t,
                move |_, cx| {
                    scope.update(cx, |value, _| {
                        *value = if filter == f {
                            MarketKindFilter::All
                        } else {
                            f
                        }
                    });
                    cx.notify();
                },
                cx,
            ));
        }
        out = out.child(filter_bar);

        if visible.is_empty() {
            return out.child(self.market_empty(query));
        }

        let row_els = visible
            .iter()
            .map(|it| {
                self.render_demo_entry(it, "demo-srch", filter == MarketKindFilter::All, query, cx)
            })
            .collect();

        out.child(
            col()
                .w_full()
                .mt(px(24.))
                .child(render_discover_section_head(
                    t.tr("Best matches", "最佳匹配"),
                    Some(visible.len()),
                    None,
                    None,
                    t,
                    cx,
                ))
                .child(card_grid(row_els, columns)),
        )
    }

    fn market_empty(&self, query: &str) -> Div {
        let t = self.theme;
        let searching = !query.trim().is_empty();
        let (title, body) = if searching {
            (
                t.tr("Nothing found", "没有找到结果"),
                if t.zh {
                    format!("没有条目匹配“{}”。", query.trim())
                } else {
                    format!("Nothing matches “{}”.", query.trim())
                },
            )
        } else {
            (
                t.tr("Nothing here yet", "此分类暂时为空"),
                t.tr(
                    "Connect a Kettu host to browse the live catalog.",
                    "连接本机服务后即可浏览实时扩展目录。",
                )
                .to_owned(),
            )
        };

        card_surface(t)
            .mt(px(20.))
            .items_center()
            .py(px(40.))
            .px(px(24.))
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(text_medium(title))
                    .text_color(t.c("fill-ink"))
                    .child(title),
            )
            .child(
                div()
                    .max_w(px(420.))
                    .text_center()
                    .text_size(px(13.))
                    .line_height(px(19.))
                    .text_color(t.c("text-secondary"))
                    .child(body),
            )
    }

    fn render_installed_space(&mut self, col_w: f32, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let filter = self.catalog.installed_filter;

        let installed_items: Vec<&MarketItem> = if self.demo {
            self.catalog
                .market_items
                .iter()
                .filter(|it| it.installed)
                .collect()
        } else {
            Vec::new()
        };

        let plugins_cnt = installed_items
            .iter()
            .filter(|it| it.kind == MarketKind::Plugin)
            .count();
        let mcp_cnt = installed_items
            .iter()
            .filter(|it| it.kind == MarketKind::Mcp)
            .count();
        let skills_cnt = installed_items
            .iter()
            .filter(|it| it.kind == MarketKind::Skill)
            .count();
        let wf_cnt = installed_items
            .iter()
            .filter(|it| it.kind == MarketKind::Workflow)
            .count();
        let total_cnt = plugins_cnt + mcp_cnt + skills_cnt + wf_cnt;

        let subtitle = if t.zh {
            format!("这台电脑上共 {total_cnt} 项 · 刚刚检查过")
        } else {
            format!("{total_cnt} installed on this computer · Checked just now")
        };

        let head_end = row()
            .gap(px(6.))
            .child(render_needs_inbox_button(
                "demo-inst-inbox-btn",
                0,
                self.catalog.inbox_drawer_open,
                t,
                |this, cx| {
                    this.catalog.inbox_drawer_open = !this.catalog.inbox_drawer_open;
                    cx.notify();
                },
                cx,
            ))
            .child(render_icon_refresh_button(
                "demo-inst-refresh-btn",
                false,
                t,
                |this, cx| {
                    this.notice(
                        this.theme
                            .tr("Checked installed extensions.", "已检查已安装扩展状态。"),
                        cx,
                    );
                },
                cx,
            ))
            .into_any_element();

        let count_for = |f: InstalledFilter| -> Option<usize> {
            match f {
                InstalledFilter::All => None,
                InstalledFilter::Plugins => Some(plugins_cnt),
                InstalledFilter::Mcp => Some(mcp_cnt),
                InstalledFilter::Skills => Some(skills_cnt),
                InstalledFilter::Workflows => Some(wf_cnt),
            }
        };

        let tabs_row = row().flex_wrap().gap(px(2.)).mt(px(18.)).children(
            InstalledFilter::ALL.into_iter().map(|f| {
                let active = filter == f;
                let lbl = f.label(t);
                row()
                    .id(("demo-inst-tab", f as usize))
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
                        this.catalog.installed_filter = f;
                        cx.notify();
                    }))
                    .child(lbl)
                    .when_some(count_for(f), |el, n| {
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
                el.child(self.market_library_links(0, cx).mt(px(12.)))
            });

        // Overview tab (`概览`): 3-column By kind cards + dashed import card
        if filter == InstalledFilter::All {
            let make_stack = |kind: MarketKind| -> (Vec<AnyElement>, usize, usize) {
                let list: Vec<&MarketItem> = installed_items
                    .iter()
                    .copied()
                    .filter(|it| it.kind == kind)
                    .collect();
                let on = list.iter().filter(|it| it.enabled).count();
                let tiles = list
                    .iter()
                    .take(5)
                    .map(|it| item_tile_sized(it.tile, 30., t).into_any_element())
                    .collect();
                (tiles, list.len().saturating_sub(5), on)
            };

            let status_for = |total: usize, on: usize| -> (SharedString, KindOverviewStatusTone) {
                if total == 0 {
                    (
                        SharedString::from(t.tr("None installed", "尚未安装")),
                        KindOverviewStatusTone::Muted,
                    )
                } else if on == 0 {
                    (
                        SharedString::from(t.tr("All off", "全部关闭")),
                        KindOverviewStatusTone::Muted,
                    )
                } else if on == total {
                    (
                        SharedString::from(t.tr("All on", "均已开启")),
                        KindOverviewStatusTone::Ok,
                    )
                } else {
                    (
                        SharedString::from(if t.zh {
                            format!("{on} 项已开启")
                        } else {
                            format!("{on} on")
                        }),
                        KindOverviewStatusTone::Ok,
                    )
                }
            };

            let (p_tiles, p_more, p_on) = make_stack(MarketKind::Plugin);
            let (p_st, p_tone) = status_for(plugins_cnt, p_on);
            let plugins_card = render_kind_overview_card(
                "demo-ov-plugins",
                "PuzzleIcon",
                t.tr("Plugins", "插件"),
                plugins_cnt,
                p_tiles,
                p_more,
                p_st,
                p_tone,
                t,
                |this, cx| {
                    this.catalog.installed_filter = InstalledFilter::Plugins;
                    cx.notify();
                },
                cx,
            )
            .into_any_element();

            let (m_tiles, m_more, m_on) = make_stack(MarketKind::Mcp);
            let (m_st, m_tone) = status_for(mcp_cnt, m_on);
            let mcp_card = render_kind_overview_card(
                "demo-ov-mcp",
                "PlugSocketIcon",
                t.tr("MCP servers", "MCP 服务器"),
                mcp_cnt,
                m_tiles,
                m_more,
                m_st,
                m_tone,
                t,
                |this, cx| {
                    this.catalog.installed_filter = InstalledFilter::Mcp;
                    cx.notify();
                },
                cx,
            )
            .into_any_element();

            let (s_tiles, s_more, s_on) = make_stack(MarketKind::Skill);
            let (s_st, s_tone) = status_for(skills_cnt, s_on);
            let skills_card = render_kind_overview_card(
                "demo-ov-skills",
                "SparklesIcon",
                t.tr("Skills", "技能"),
                skills_cnt,
                s_tiles,
                s_more,
                s_st,
                s_tone,
                t,
                |this, cx| {
                    this.catalog.installed_filter = InstalledFilter::Skills;
                    cx.notify();
                },
                cx,
            )
            .into_any_element();

            let (w_tiles, w_more, w_on) = make_stack(MarketKind::Workflow);
            let (w_st, w_tone) = status_for(wf_cnt, w_on);
            let wf_card = render_kind_overview_card(
                "demo-ov-wf",
                "WorkflowSquare03Icon",
                t.tr("Workflows", "工作流"),
                wf_cnt,
                w_tiles,
                w_more,
                w_st,
                w_tone,
                t,
                |this, cx| {
                    this.catalog.installed_filter = InstalledFilter::Workflows;
                    cx.notify();
                },
                cx,
            )
            .into_any_element();

            let import_card = render_import_overview_card(
                "demo-ov-import",
                if self.demo { 3 } else { 0 },
                &["ClaudeMark", "CodexMark"],
                SharedString::from(t.tr(
                    "Found in Claude Code and Codex.",
                    "发现于 Claude Code 和 Codex。",
                )),
                t,
                |this, cx| {
                    this.notice(
                        this.theme.tr(
                            "Connect a local host to import agent configurations.",
                            "连接本机服务后即可导入智能体已有配置。",
                        ),
                        cx,
                    );
                },
                cx,
            )
            .into_any_element();

            return body.child(
                col()
                    .w_full()
                    .mt(px(22.))
                    .gap(px(12.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("fill-ink"))
                            .child(t.tr("By kind", "按类型")),
                    )
                    .child(render_overview_cards_grid(
                        vec![plugins_card, mcp_card, skills_card, wf_card, import_card],
                        col_w,
                    )),
            );
        }

        // Individual installed kind subtab
        let matching: Vec<&MarketItem> = installed_items
            .into_iter()
            .filter(|it| filter.matches(it.kind))
            .collect();

        if matching.is_empty() {
            return body.child(
                card_surface(t)
                    .mt(px(18.))
                    .items_center()
                    .py(px(36.))
                    .px(px(24.))
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("fill-ink"))
                            .child(t.tr("Nothing installed here yet", "此分类下尚未安装")),
                    )
                    .child(
                        button_base(
                            "demo-inst-browse",
                            t.tr("Browse Discover", "浏览发现页"),
                            None,
                            BtnVariant::Primary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.catalog.market_space = MarketSpace::Discover;
                            this.catalog.discover_kind = MarketKindFilter::All;
                            cx.notify();
                        })),
                    ),
            );
        }

        body.child(
            div().w_full().mt(px(18.)).child(
                card_surface(t).overflow_hidden().children(
                    matching
                        .iter()
                        .enumerate()
                        .map(|(idx, it)| self.render_installed_row(it, idx > 0, cx)),
                ),
            ),
        )
    }

    fn render_installed_row(
        &self,
        item: &MarketItem,
        has_top_border: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let item_id = item.id;
        let open_id = item.id.to_owned();
        let enabled = item.enabled;
        let agents_text = if item.agents.is_empty() {
            t.tr("All agents", "所有智能体").to_owned()
        } else {
            item.agents
                .iter()
                .map(|m| agent_display_name(m))
                .collect::<Vec<_>>()
                .join(", ")
        };

        row()
            .id(SharedString::from(format!("demo-inst-row-{}", item.id)))
            .role(gpui::Role::Button)
            .aria_label(item.name(t))
            .w_full()
            .min_h(px(60.))
            .px(px(14.))
            .py(px(10.))
            .gap(px(12.))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .when(has_top_border, |el| {
                el.border_t_1().border_color(t.c("border-subtle"))
            })
            .hover(|s| s.bg(t.c("bg-hover")))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.catalog.market_view = MarketSubView::ItemDetail(open_id.clone());
                cx.notify();
            }))
            .child(
                div()
                    .when(!enabled, |el| el.opacity(0.55))
                    .child(item_tile(item.tile, false, t)),
            )
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .when(!enabled, |el| el.opacity(0.65))
                    .child(
                        row()
                            .gap(px(6.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13.5))
                                    .font_weight(text_medium(item.name(t)))
                                    .text_color(t.c("fill-ink"))
                                    .child(item.name(t)),
                            )
                            .when(!item.version.is_empty(), |el| {
                                el.child(status_pill(
                                    t,
                                    format!("v{}", item.version),
                                    PillTone::Neutral,
                                ))
                            }),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(t.c("shell-muted"))
                            .child(format!("{} · {}", item.publisher, agents_text)),
                    ),
            )
            .child(
                toggle_switch(
                    SharedString::from(format!("demo-inst-sw-{}", item.id)),
                    enabled,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if let Some(it) = this
                        .catalog
                        .market_items
                        .iter_mut()
                        .find(|x| x.id == item_id)
                    {
                        it.enabled = !it.enabled;
                    }
                    cx.notify();
                })),
            )
            .child(icon("ArrowRight01Icon", 15., t.c("shell-faint")))
    }

    fn render_demo_updates_space(&self, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        col()
            .w_full()
            .gap(px(18.))
            .child(render_market_page_head(
                t.tr("Updates", "更新"),
                Some(SharedString::from(t.tr(
                    "Everything on this computer is up to date.",
                    "这台电脑上的所有扩展均已是最新版本。",
                ))),
                Some(
                    render_icon_refresh_button(
                        "demo-upd-refresh",
                        false,
                        t,
                        |this, cx| {
                            this.notice(
                                this.theme
                                    .tr("All extensions are up to date.", "所有扩展均为最新。"),
                                cx,
                            );
                        },
                        cx,
                    )
                    .into_any_element(),
                ),
                t,
            ))
            .child(
                card_surface(t)
                    .items_center()
                    .py(px(36.))
                    .px(px(24.))
                    .gap(px(6.))
                    .child(
                        row()
                            .w(px(36.))
                            .h(px(36.))
                            .mb(px(4.))
                            .justify_center()
                            .rounded(px(10.))
                            .bg(t.c("bg-subtle"))
                            .child(icon("Tick02Icon", 18., t.c("success"))),
                    )
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("fill-ink"))
                            .child(t.tr("All caught up", "已是最新")),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr(
                                "Plugins, skills, MCP servers, and workflows are up to date.",
                                "插件、技能、MCP 服务器和工作流均已是最新版本。",
                            )),
                    ),
            )
    }

    fn render_account_space(&mut self, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        col()
            .w_full()
            .gap(px(18.))
            .child(render_market_page_head(
                t.tr("Your listings", "你发布的内容"),
                Some(SharedString::from(t.tr(
                    "Extensions you published to Kettu Marketplace.",
                    "你发布到 Kettu 市场的扩展。",
                ))),
                Some(
                    button_base(
                        "demo-you-publish",
                        t.tr("Publish", "发布"),
                        Some("Upload04Icon"),
                        BtnVariant::Primary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.catalog.publish_callout_open = true;
                        cx.notify();
                    }))
                    .into_any_element(),
                ),
                t,
            ))
            .child(
                card_surface(t)
                    .p(px(28.))
                    .items_center()
                    .gap(px(10.))
                    .child(
                        row()
                            .w(px(44.))
                            .h(px(44.))
                            .rounded(px(999.))
                            .bg(t.c("shell-chip"))
                            .justify_center()
                            .child(icon("Store01Icon", 20., t.c("shell-muted"))),
                    )
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(ui_medium(t))
                            .text_color(t.c("fill-ink"))
                            .child(t.tr("Sign in to publish", "登录后即可发布")),
                    )
                    .child(
                        div()
                            .max_w(px(420.))
                            .text_center()
                            .text_size(px(13.))
                            .line_height(px(19.5))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr(
                                "Sign in with your Kettu account in Settings > Account to publish plugins, skills, or workflows.",
                                "在「设置 › 账号」登录 Kettu 账号后，即可发布和管理插件、技能和工作流。",
                            )),
                    ),
            )
    }

    pub(crate) fn report_host_unavailable(&mut self, action: &str, cx: &mut gpui::Context<Self>) {
        let msg = if self.theme.zh {
            format!("“{action}”需要连接本机 Kettu 服务。")
        } else {
            format!("“{action}” requires a connected local Kettu host.")
        };
        self.notice(msg, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::data::initial_market_items;
    use std::collections::HashSet;

    #[test]
    fn offline_listing_order_and_manifest_track_the_host_sources() {
        let catalog = include_str!("../../../../src/agent-host/marketplace/catalog.ts");
        let sections = catalog.split_once("export const SECTIONS:").unwrap().1;
        let (featured, _) = sections.split_once("id: 'development'").unwrap();
        let items = initial_market_items();
        let mut previous = None;
        for item in items.iter().filter(|item| item.kind == MarketKind::Mcp) {
            let id = format!("'{}'", item.id);
            let pos = sections
                .find(&id)
                .expect("server missing from host catalog");
            assert!(previous.is_none_or(|last| pos > last), "{}", item.id);
            previous = Some(pos);
            assert_eq!(featured.contains(&id), item.featured, "{}", item.id);
            assert!(item.version.is_empty() && !item.installed);
        }
        let manifest = include_str!("../../../../src/host-services/native-plugins/host.ts");
        let plugin = items
            .iter()
            .find(|it| it.tile == TileBrand::RemoteDesktop)
            .unwrap();
        for value in [
            plugin.name_en,
            plugin.name_zh,
            plugin.desc_en,
            plugin.desc_zh,
        ] {
            assert!(manifest.contains(value), "remote desktop manifest changed");
        }
        assert!(manifest.contains(&format!(
            "DEFAULT_REMOTE_DESKTOP_VERSION = '{}'",
            plugin.version
        )));
    }

    #[test]
    fn discovery_and_search_share_one_workspace_boundary() {
        let items = initial_market_items();
        let empty = discover_items(&items, false, "");
        assert!(discover_items(&items, false, "Telegram").is_empty());
        assert_eq!(
            discover_items(&items, true, "TELEGRAM")[0].tile,
            TileBrand::Telegram
        );
        assert_eq!(
            discover_items(&items, false, "com.figma.mcp/mcp")[0].tile,
            TileBrand::Figma
        );
        assert!(discover_sections(&empty, MarketKindFilter::Workflows).is_empty());
        assert!(empty.iter().all(|it| !it.installed));
        let mcp = discover_sections(&empty, MarketKindFilter::Mcp);
        assert_eq!(mcp.len(), 1);
        assert!(mcp[0].entries.iter().all(|it| it.kind == MarketKind::Mcp));
        assert_eq!(mcp[0].entries[0].tile, TileBrand::GitHub);
        if cfg!(any(windows, target_os = "macos")) {
            assert_eq!(
                discover_items(&items, false, "远程桌面")[0].tile,
                TileBrand::RemoteDesktop
            );
        }
    }

    #[test]
    fn featured_interleaves_sources_without_repeating_their_cards() {
        let items = initial_market_items();
        for demo in [false, true] {
            let mut entries = discover_items(&items, demo, "");
            // A server can appear in both Featured and Development upstream.
            entries.insert(1, entries[0]);
            let sections = discover_sections(&entries, MarketKindFilter::All);
            assert_eq!(sections[0].group, DiscoverGroup::Featured);
            let picks = &sections[0].entries;
            assert_eq!(picks.len(), FEATURED_COUNT);
            assert_eq!(picks[0].tile, TileBrand::GitHub);
            if demo {
                assert_eq!(picks[1].tile, TileBrand::Telegram);
                assert!(sections.iter().any(|s| s.group == DiscoverGroup::Design));
            } else if cfg!(any(windows, target_os = "macos")) {
                assert_eq!(picks[1].tile, TileBrand::RemoteDesktop);
                assert_eq!(picks[2].tile, TileBrand::Notion);
            }
            let mut seen = HashSet::new();
            for section in &sections {
                for it in &section.entries {
                    assert!(seen.insert(it.id), "duplicate listing {}", it.id);
                }
            }
            assert_eq!(seen.len(), entries.len() - 1);
        }
        let few = discover_items(&items, false, "notion");
        let sections = discover_sections(&few, MarketKindFilter::All);
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].entries.len(), 1);
    }

    #[test]
    fn market_navigation_only_offers_supported_extensions() {
        use RailNavTarget::*;
        assert_eq!(
            rail::BROWSE_TARGETS,
            [Discover, Mcp, Skills, Workflows, Plugins]
        );
        assert_eq!(
            rail::library_targets(true).collect::<Vec<_>>(),
            [Installed, Publish]
        );
        assert_eq!(
            rail::library_targets(false).collect::<Vec<_>>(),
            [Installed]
        );
        for space in [
            MarketSpace::Installed,
            MarketSpace::Updates,
            MarketSpace::Builtin,
        ] {
            assert!(Installed.is_selected(space, MarketKindFilter::All, false));
            assert!(!Installed.is_selected(space, MarketKindFilter::All, true));
        }
        assert!(Publish.is_selected(MarketSpace::You, MarketKindFilter::All, false));
        for kind in ["theme", "avatar-pack", "bot-avatar-pack"] {
            assert!(!live::community_matches_filter(kind, MarketKindFilter::All));
        }
        assert!(live::community_matches_filter(
            "agent-plugin",
            MarketKindFilter::All
        ));
        let kinds = [
            MarketKind::Plugin,
            MarketKind::Mcp,
            MarketKind::Skill,
            MarketKind::Workflow,
        ];
        for kind in kinds {
            assert_eq!(
                MarketKindFilter::ALL
                    .iter()
                    .filter(|f| f.matches(kind))
                    .count(),
                2
            );
            assert_eq!(
                InstalledFilter::ALL
                    .iter()
                    .filter(|f| f.matches(kind))
                    .count(),
                2
            );
        }
        assert!(
            initial_market_items()
                .iter()
                .all(|item| kinds.contains(&item.kind))
        );
    }

    #[test]
    fn market_navigation_and_column_use_the_available_sheet_width() {
        use rail::RailMode;
        assert_eq!(RailMode::for_width(861.), RailMode::Wide);
        assert_eq!(RailMode::for_width(860.), RailMode::Compact);
        let wide = MarketLayout::new(1400., 13.);
        assert_eq!(wide.pane, 1400.);
        assert_eq!(wide.width(false), 880.);
        assert_eq!(wide.width(true), wide.width(false));
        assert_eq!((wide.top, wide.bottom), (24., 72.));
        let scaled = MarketLayout::new(1700., 14.);
        assert_eq!(scaled.width(false).round(), 948.);
        for (pane, sides) in [(861., 64.), (860., 48.), (500., 48.)] {
            let layout = MarketLayout::new(pane, 13.);
            assert_eq!(layout.pane, pane);
            assert_eq!(layout.width(false), pane - SCROLLBAR_WIDTH - sides);
        }
    }

    #[test]
    fn use_group_classification_matches_upstream_shelves() {
        use components::{
            DiscoverUseGroup, classify_community_use_group, classify_mcp_use_group,
            classify_skill_use_group, format_publisher_label,
        };
        assert_eq!(
            classify_mcp_use_group("design", "com.figma.mcp/mcp", "Figma", "Design tool"),
            DiscoverUseGroup::Design
        );
        assert_eq!(
            classify_mcp_use_group("development", "com.github/mcp", "GitHub", "Repos and PRs"),
            DiscoverUseGroup::Development
        );
        assert_eq!(
            classify_skill_use_group(None, "algorithmic-art", "Creating algorithmic art"),
            DiscoverUseGroup::Design
        );
        assert_eq!(
            classify_community_use_group(None, "telegram-bot", "Telegram Bot", "Chat channel", &[]),
            DiscoverUseGroup::Bots
        );
        assert_eq!(format_publisher_label("kettu-labs", true), "Kettu");
        assert_eq!(
            format_publisher_label("kongshan-zhuyu", false),
            "@kongshan-zhuyu"
        );
    }

    #[test]
    fn directory_actions_construct_with_the_shared_button_hover_style() {
        for dark in [false, true] {
            let t = Theme {
                dark,
                zh: dark,
                ui: 13.,
                prose: 14.,
                reduce_motion: false,
                reduce_transparency: false,
            };
            let _add = market_button("add", t.tr("Add", "添加"), Some("Add01Icon"), t);
            let _install = market_button("install", t.tr("Install", "安装"), None, t);
        }
    }
}
