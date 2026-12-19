pub(super) mod live;

use gpui::prelude::*;
use gpui::{AnyElement, Div, FontWeight, Stateful, WindowControlArea, div, px};

use crate::Workbench;
use crate::catalog::data::{BUILTIN_TOOL_GROUPS, MarketItem, MarketKind, TileBrand};
use crate::catalog::widgets::{
    BtnSize, BtnVariant, PillTone, agent_display_name, button_base, card_surface,
    catalog_card_shadow, float_shadow, item_tile, kettu_input, status_pill, text_medium,
    thumb_shadow, toggle_switch, ui_medium, verified_badge,
};
use crate::catalog::{
    InstalledFilter, MarketKindFilter, MarketSpace, MarketSubView, SmartAddKind,
    WorkflowEntryOrigin,
};
use crate::ui::{SCROLLBAR_WIDTH, Theme, col, icon, row, scrollbar};

const FEATURED_COUNT: usize = 6;
const CARD_INSET: f32 = 14.;

fn market_layout(width: f32) -> (f32, usize, f32) {
    // The page responds to the shell, the grid to its own scroll container.
    let available = (width - SCROLLBAR_WIDTH).max(1.);
    let (side, top) = if width <= 600. {
        (16., 52.)
    } else if width <= 900. {
        (24., 40.)
    } else {
        (32., 40.)
    };
    let cols = if available > 860. {
        3
    } else if available > 560. {
        2
    } else {
        1
    };
    ((available - side * 2.).clamp(1., 957.), cols, top)
}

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
    fn title(self, t: Theme) -> &'static str {
        match self {
            Self::Featured => t.tr("Featured", "精选"),
            Self::Development => t.tr("Development", "开发"),
            Self::Design => t.tr("Design", "设计"),
            Self::Documents => t.tr("Documents and data", "文档与数据"),
            Self::Bots => t.tr("Bots and alerts", "Bot 与提醒"),
            Self::Kind(
                MarketKindFilter::Plugins | MarketKindFilter::Workflows | MarketKindFilter::Themes,
            ) => t.tr("From Kettu", "来自 Kettu"),
            Self::Kind(filter) => filter.label(t),
        }
    }

    fn subtitle(self, t: Theme) -> Option<&'static str> {
        match self {
            Self::Featured => {
                Some(t.tr("Picked by the Kettu team this week", "Kettu 团队本周推荐"))
            }
            Self::Bots => Some(t.tr(
                "Reach your Bots from the chat apps you already use",
                "从你常用的聊天工具联系你的 Bot",
            )),
            _ => None,
        }
    }

    fn purpose(item: &MarketItem) -> Self {
        match (item.kind, item.tile) {
            (MarketKind::Plugin, _) => Self::Bots,
            (MarketKind::Theme, _) | (_, TileBrand::DesignTeal | TileBrand::Figma) => Self::Design,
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
        // buildSearchBuckets: verified first, then registry, plugins, skills,
        // workflows, and themes. Keep the catalog's own order within each.
        visible.sort_by_key(|item| {
            (
                !item.verified,
                match item.kind {
                    MarketKind::Mcp => 0,
                    MarketKind::Plugin => 1,
                    MarketKind::Skill => 2,
                    MarketKind::Workflow => 3,
                    MarketKind::Theme => 4,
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

// discover-model.ts::buildFeatured. Round-robin the locally available
// sources in their catalog order, then remove the picks from the use groups.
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
        MarketKind::Theme,
    ]
    .map(|kind| {
        let mut candidates: Vec<_> = items
            .iter()
            .copied()
            .filter(|item| item.featured && item.kind == kind)
            .collect();
        // Community plugins precede the native catalog when both exist.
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
    // Affect Button size="sm" uses a 24px box with no layout border.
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
            MarketSubView::Directory => self.render_market_directory(width, height, window, cx),
            MarketSubView::BuiltinKettu => self.render_builtin_kettu_detail(width, height, cx),
            MarketSubView::ItemDetail(item_id) => {
                self.render_market_item_detail(&item_id, width, height, window, cx)
            }
            MarketSubView::WorkflowEditor(wf_id) => {
                self.render_workflow_editor(&wf_id, width, height, window, cx)
            }
            MarketSubView::WorkflowRunPreview(wf_id) => {
                self.render_workflow_run_preview(&wf_id, width, height, window, cx)
            }
        }
    }

    fn render_market_directory(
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

        let (col_w, cols, pad_top) = market_layout(width);
        let space = self.catalog.market_space;
        let scope = match space {
            MarketSpace::Discover => self.catalog.discover_kind as usize,
            MarketSpace::Installed => self.catalog.installed_filter as usize,
            MarketSpace::You => 0,
        };
        let key = gpui::SharedString::from(format!(
            "market-{space:?}-{scope}-{}-{}-{}",
            self.catalog.expanded_dev,
            self.catalog.smart_add_open.is_some(),
            !query.trim().is_empty()
        ));
        let scroll = window.use_keyed_state(key, cx, |_, _| gpui::ScrollHandle::new());
        let scroll = scroll.read(cx).clone();
        #[cfg(feature = "visual-tests")]
        self.track_fixture_themes(&scroll);
        let page_head = self.render_market_page_head(cx);
        let publish_callout = self
            .catalog
            .publish_callout_open
            .then(|| self.render_publish_callout(t, cx));
        let add_panel = self
            .catalog
            .smart_add_open
            .map(|kind| self.render_smart_add_panel(kind, t, cx));
        let body = match space {
            MarketSpace::Discover => self.render_discover_space(&query, cols, cx),
            MarketSpace::Installed => self.render_installed_space(&query, cx),
            MarketSpace::You => self.render_account_space(cx),
        };

        // Keep the controls above cards as the 32px header scrolls away.
        // The optional publish notice occupies a variable height of its own.
        let stick = if publish_callout.is_none() {
            (-scroll.offset().y - px(pad_top + 32. + 16.)).max(px(0.))
        } else {
            px(0.)
        };
        let bar = self
            .render_market_action_bar(col_w, cx)
            .relative()
            .top(stick)
            .bg(t.c("bg-app"))
            .block_mouse_except_scroll();
        let directory = col()
            .w(px(col_w))
            .mx_auto()
            .pt(px(pad_top))
            .pb(px(72.))
            .child(page_head)
            .when_some(publish_callout, |el, p| {
                el.child(div().mt(px(10.)).child(p))
            })
            .child(
                div()
                    .flex()
                    .flex_col_reverse()
                    .child(body)
                    .when_some(add_panel, |el, p| el.child(div().mb(px(10.)).child(p)))
                    .child(bar),
            );

        div()
            .relative()
            .w(px(width))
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
                            .h(px(40.))
                            .window_control_area(WindowControlArea::Drag),
                    )
                    .child(div().w_full().pr(px(SCROLLBAR_WIDTH)).child(directory)),
            )
            .child(scrollbar("catalog-market-scrollbar", &scroll, t))
            .into_any_element()
    }

    fn render_market_page_head(&mut self, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let account_active = self.catalog.market_space == MarketSpace::You;
        let page_title = t.tr("Marketplace", "市场");
        let sign_in_txt = t.tr("Sign in", "登录");

        let publish_btn = market_button(
            "mkt-publish-btn",
            t.tr("Publish", "发布"),
            Some("Upload01Icon"),
            t,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.catalog.smart_add_open = None;
            this.catalog.publish_callout_open = !this.catalog.publish_callout_open;
            cx.notify();
        }));

        let sign_in_chip = row()
            .id("mkt-account-chip")
            .role(gpui::Role::Button)
            .aria_label(sign_in_txt)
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
                this.catalog.publish_callout_open = false;
                this.catalog.smart_add_open = None;
                this.catalog.market_space = MarketSpace::You;
                cx.notify();
            }))
            .child(
                row()
                    .w(px(24.))
                    .h(px(24.))
                    .rounded(px(999.))
                    .bg(t.c("shell-chip"))
                    .justify_center()
                    .child(icon("UserCircleIcon", 14., t.c("shell-muted"))),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .line_height(px(20.))
                    .font_weight(text_medium(sign_in_txt))
                    .text_color(t.c("shell-ink"))
                    .child(sign_in_txt),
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
            .child(row().gap(px(8.)).child(publish_btn).child(sign_in_chip))
    }

    fn render_publish_callout(&mut self, t: Theme, cx: &mut gpui::Context<Self>) -> Div {
        let title = t.tr(
            "Sign in to publish to Kettu Marketplace",
            "登录后即可发布到 Kettu 市场",
        );
        card_surface(t)
            .p(px(14.))
            .gap(px(8.))
            .shadow(float_shadow(t))
            .border_color(t.c("border-default"))
            .child(
                div()
                    .text_size(px(13.5))
                    .font_weight(text_medium(title))
                    .text_color(t.c("shell-ink"))
                    .child(title),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(18.5))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "Publishing plugins, skills, workflows and themes requires a Kettu account. Standalone UI mode runs locally without network sign-in.",
                        "发布插件、技能、工作流与主题需要连接 Kettu 账号。当前本地隔离模式不访问云端登录与发布服务。",
                    )),
            )
            .child(
                row()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        button_base(
                            "mkt-pub-callout-close",
                            t.tr("Not now", "暂不"),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.catalog.publish_callout_open = false;
                            cx.notify();
                        })),
                    )
                    .child(
                        button_base(
                            "mkt-pub-callout-signin",
                            t.tr("Sign in", "登录"),
                            None,
                            BtnVariant::Primary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.catalog.publish_callout_open = false;
                            this.catalog.market_space = MarketSpace::You;
                            cx.notify();
                        })),
                    ),
            )
    }

    fn render_market_action_bar(&mut self, col_w: f32, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let space = self.catalog.market_space;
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
                    .id("mkt-space-discover")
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
                        this.catalog.market_space = MarketSpace::Discover;
                        this.catalog.publish_callout_open = false;
                        cx.notify();
                    }))
                    .child(discover_lbl),
            )
            .child(
                row()
                    .id("mkt-space-installed")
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
                        this.catalog.market_space = MarketSpace::Installed;
                        this.catalog.publish_callout_open = false;
                        cx.notify();
                    }))
                    .child(installed_lbl),
            );

        let search_box = self.catalog.inputs.market_search.as_ref().map(|state| {
            kettu_input(state, Some("Search01Icon"), true, 28., t)
                .rounded(px(6.))
                .border_0()
                .shadow(catalog_card_shadow(t, false))
                .w(px(260.))
                .min_w_0()
                .when(col_w <= 500., |el| el.flex_1())
        });
        let add_btn = market_button("mkt-open-add", t.tr("Add", "添加"), Some("Add01Icon"), t)
            .on_click(cx.listener(|this, _, window, cx| {
                if this.catalog.smart_add_open.is_some() {
                    this.catalog.smart_add_open = None;
                    cx.notify();
                } else {
                    this.open_market_add(SmartAddKind::GithubRepo, window, cx);
                }
            }));

        // Mirrors .mx-bar { min-height: 52px; margin: 16px 0 0; padding: 8px 0 12px }.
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
                        .min_w_0()
                        .max_w(px(col_w))
                        .when(col_w <= 500., |el| el.w_full().justify_between())
                        .when_some(search_box, |r, sb| r.child(sb))
                        .child(add_btn),
                )
            })
    }

    fn open_market_add(
        &mut self,
        kind: SmartAddKind,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        self.catalog.publish_callout_open = false;
        self.catalog.smart_add_open = Some(kind);
        self.sync_smart_add_placeholder(kind, window, cx);
        if let Some(input) = &self.catalog.inputs.smart_add_input {
            input.update(cx, |s, cx| s.focus(window, cx));
        }
        cx.notify();
    }

    fn render_smart_add_panel(
        &mut self,
        active_kind: SmartAddKind,
        t: Theme,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let tabs = [
            (
                SmartAddKind::McpServer,
                t.tr("MCP server…", "MCP 服务器…"),
                "PlugSocketIcon",
            ),
            (
                SmartAddKind::GithubRepo,
                t.tr("From GitHub…", "来自 GitHub…"),
                "CodeIcon",
            ),
            (
                SmartAddKind::WorkflowDraft,
                t.tr("Workflow draft…", "新建工作流草稿…"),
                "Flowchart01Icon",
            ),
        ];

        let desc = match active_kind {
            SmartAddKind::McpServer => t.tr(
                "Enter a command or URL. This preview cannot install servers or run commands.",
                "输入命令或 URL。当前预览不会安装服务器或运行命令。",
            ),
            SmartAddKind::GithubRepo => t.tr(
                "A repository or folder in a repository. Network fetch is disabled in standalone mode.",
                "GitHub 仓库地址。独立前端模式下不访问网络或克隆仓库。",
            ),
            SmartAddKind::WorkflowDraft => t.tr(
                "Open the Visual / Split / YAML Workflow Editor with an editable local draft.",
                "在「画布 | 分屏 | YAML」工作流编排器中打开可编辑草稿视图。",
            ),
        };

        let input_box = self
            .catalog
            .inputs
            .smart_add_input
            .as_ref()
            .map(|state| kettu_input(state, Some("CommandLineIcon"), true, 32., t).flex_1());

        let heading = t.tr("Add your own", "自己添加");

        card_surface(t)
            .p(px(14.))
            .gap(px(10.))
            .shadow(float_shadow(t))
            .border_color(t.c("border-default"))
            .child(
                row()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(text_medium(heading))
                            .text_color(t.c("shell-ink"))
                            .child(heading),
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
                        .aria_label(t.tr("Close", "关闭"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.catalog.smart_add_open = None;
                            cx.notify();
                        })),
                    ),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(tabs.into_iter().map(|(k, label, ic)| {
                        let selected = k == active_kind;
                        row()
                            .id(("smart-add-tab", k as usize))
                            .role(gpui::Role::Tab)
                            .aria_label(label)
                            .h(px(26.))
                            .px(px(10.))
                            .gap(px(5.))
                            .rounded(px(999.))
                            .cursor_pointer()
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                            .bg(if selected {
                                t.c("shell-ink")
                            } else {
                                t.c("bg-subtle")
                            })
                            .text_size(px(12.5))
                            .text_color(if selected {
                                t.c("bg-app")
                            } else {
                                t.c("shell-muted")
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_market_add(k, window, cx);
                            }))
                            .child(icon(
                                ic,
                                13.,
                                if selected {
                                    t.c("bg-app")
                                } else {
                                    t.c("shell-faint")
                                },
                            ))
                            .child(label)
                    })),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(t.c("shell-muted"))
                    .child(desc),
            )
            .child(
                row()
                    .gap(px(8.))
                    .when_some(input_box, |el, ib| el.child(ib))
                    .child(
                        button_base(
                            "smart-add-action",
                            match active_kind {
                                SmartAddKind::WorkflowDraft => {
                                    t.tr("Open Editor", "打开编排器")
                                }
                                _ => t.tr("Add", "添加"),
                            },
                            None,
                            BtnVariant::Primary,
                            BtnSize::Md,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if active_kind == SmartAddKind::WorkflowDraft {
                                let brief = this.catalog.inputs.smart_add_input.as_ref().map(|input|input.read(cx).value().to_string()).unwrap_or_default();
                                if this.new_workflow_draft(&brief, window, cx) && let Some(input) = &this.catalog.inputs.smart_add_input {
                                    input.update(cx, |state, cx| state.set_value("",window,cx));
                                }
                            } else {
                                this.notice(
                                    this.theme.tr(
                                        "This preview cannot fetch external repositories or install servers.",
                                        "当前预览不支持拉取外部仓库或安装服务器。",
                                    ),
                                    cx,
                                );
                            }
                        })),
                    ),
            )
    }

    fn render_discover_space(
        &mut self,
        query: &str,
        cols: usize,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let kind_filter = self.catalog.discover_kind;
        let is_searching = !query.trim().is_empty();

        let matches = discover_items(&self.catalog.market_items, self.demo, query);
        let count_for_filter =
            |f: MarketKindFilter| matches.iter().filter(|it| f.matches(it.kind)).count();

        // Mirrors .mx-chips { margin: 4px 0 8px; gap: 6px } and .mx-chip { height: 26px; padding: 0 10px; font: 400 13px/20px }.
        let chips_row = row()
            .flex_wrap()
            .gap(px(6.))
            .mt(px(4.))
            .mb(px(8.))
            .children(MarketKindFilter::ALL.into_iter().map(|f| {
                let active = kind_filter == f;
                let cnt = count_for_filter(f);
                let disabled = is_searching && f != MarketKindFilter::All && cnt == 0;
                let lbl = f.label(t);

                row()
                    .id(("mkt-discover-chip", f as usize))
                    .role(gpui::Role::Button)
                    .aria_label(lbl)
                    .h(px(26.))
                    .px(px(10.))
                    .gap(px(6.))
                    .rounded(px(999.))
                    .text_size(px(13.))
                    .line_height(px(20.))
                    .font_weight(FontWeight::NORMAL)
                    .map(|el| {
                        if active {
                            el.bg(t.c("shell-ink")).text_color(t.c("bg-app"))
                        } else if disabled {
                            el.opacity(0.4).text_color(t.c("shell-faint"))
                        } else {
                            el.cursor_pointer()
                                .text_color(t.c("shell-muted"))
                                .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("shell-ink")))
                        }
                    })
                    .when(!disabled, |el| {
                        el.focusable()
                            .tab_stop(true)
                            .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.catalog.discover_kind = f;
                                this.catalog.expanded_dev = false;
                                cx.notify();
                            }))
                    })
                    .child(lbl)
                    .when(is_searching, |el| {
                        el.child(
                            div()
                                .text_size(px(11.5))
                                .opacity(0.7)
                                .child(cnt.to_string()),
                        )
                    })
            }));

        let mut container = col().w_full().child(chips_row);

        if kind_filter == MarketKindFilter::Workflows && !is_searching {
            container = container.child(
                row()
                    .w_full()
                    .mt(px(12.))
                    .justify_between()
                    .gap(px(12.))
                    .px(px(14.))
                    .py(px(10.))
                    .rounded(px(10.))
                    .bg(t.c("bg-subtle"))
                    .child(
                        row()
                            .flex_1()
                            .gap(px(10.))
                            .child(icon("InformationCircleIcon", 16., t.c("shell-muted")))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(13.))
                                    .line_height(px(19.))
                                    .text_color(t.c("shell-text"))
                                    .child(t.tr(
                                        "Workflows coordinate multiple agents across planning, implementation, and cross-review.",
                                        "工作流在会话中协调多个智能体完成规划、实现与交叉审查。",
                                    )),
                            ),
                    )
                    .child(
                        button_base(
                            "mkt-wf-open-editor",
                            t.tr("Workflow Editor", "工作流编排器"),
                            Some("FlowIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.new_workflow_draft("",window,cx);
                        })),
                    ),
            );
        }

        if is_searching {
            let filtered: Vec<_> = matches
                .iter()
                .copied()
                .filter(|it| kind_filter.matches(it.kind))
                .collect();
            let results = if filtered.is_empty() {
                self.market_empty(kind_filter, query, cx)
            } else {
                div().mt(px(12.)).child(self.render_card_grid(
                    &filtered,
                    cols,
                    kind_filter != MarketKindFilter::All,
                    kind_filter == MarketKindFilter::Themes,
                    cx,
                ))
            };
            // SearchResultsView keeps the manual entry point available even
            // when the selected filter has no matches.
            let note = row().mt(px(16.)).gap(px(12.)).pl(px(14.)).pr(px(12.)).py(px(10.))
                .rounded(px(10.)).bg(t.c("bg-subtle"))
                .child(icon("Search01Icon", 16., t.c("shell-muted")))
                .child(div().flex_1().min_w_0().text_size(px(13.)).line_height(px(19.)).text_color(t.c("shell-text"))
                    .child(t.tr("Preview an MCP server address or command, or enter a GitHub repository.", "可以预览 MCP 服务器地址或命令，或输入 GitHub 仓库地址。")))
                .child(market_button("mkt-search-add", t.tr("Add manually…", "手动添加…"), None, t)
                    .on_click(cx.listener(|this, _, window, cx| this.open_market_add(SmartAddKind::GithubRepo, window, cx))));
            return container.child(results).child(note);
        }

        let sections = discover_sections(&matches, kind_filter);
        if sections.is_empty() {
            return container.child(self.market_empty(kind_filter, query, cx));
        }

        let expanded = self.catalog.expanded_dev
            && sections
                .iter()
                .any(|s| s.group == DiscoverGroup::Development && s.entries.len() > FEATURED_COUNT);
        if expanded {
            let label = t.tr("Discover", "发现");
            container = container.child(
                row().mt(px(12.)).child(
                    button_base(
                        "mkt-dev-back",
                        label,
                        Some("ArrowLeft01Icon"),
                        BtnVariant::Ghost,
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.catalog.expanded_dev = false;
                        cx.notify();
                    })),
                ),
            );
        }
        for (i, section) in sections.iter().enumerate() {
            if expanded && section.group != DiscoverGroup::Development {
                continue;
            }
            let title = section.group.title(t);
            let total = section.entries.len();
            let show_more =
                section.group == DiscoverGroup::Development && total > FEATURED_COUNT && !expanded;
            let entries = if show_more {
                &section.entries[..FEATURED_COUNT]
            } else {
                &section.entries[..]
            };
            let heading = col()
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
                        .when(section.group != DiscoverGroup::Featured, |el| {
                            el.child(
                                div()
                                    .text_size(px(13.))
                                    .line_height(px(20.))
                                    .text_color(t.c("shell-faint"))
                                    .child(total.to_string()),
                            )
                        }),
                )
                .when_some(section.group.subtitle(t), |el, text| {
                    el.child(
                        div()
                            .text_size(px(13.))
                            .line_height(px(19.))
                            .text_color(t.c("shell-muted"))
                            .child(text),
                    )
                });
            let head = row()
                .w_full()
                .mb(px(12.))
                .justify_between()
                .child(heading)
                .when(show_more, |el| {
                    let label = t.tr("See all", "查看全部");
                    el.child(
                        row()
                            .id("mkt-dev-see-all")
                            .role(gpui::Role::Button)
                            .aria_label(label)
                            .gap(px(2.))
                            .px(px(4.))
                            .py(px(2.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                            .text_size(px(13.))
                            .line_height(px(18.))
                            .text_color(t.c("shell-muted"))
                            .hover(|s| s.text_color(t.c("shell-ink")))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.catalog.expanded_dev = true;
                                cx.notify();
                            }))
                            .child(label)
                            .child(icon("ArrowRight01Icon", 13., t.c("shell-muted"))),
                    )
                });
            container = container.child(
                col()
                    .mt(px(if expanded {
                        10.
                    } else if i == 0 {
                        12.
                    } else {
                        28.
                    }))
                    .child(head)
                    .child(self.render_card_grid(
                        entries,
                        cols,
                        kind_filter != MarketKindFilter::All,
                        kind_filter == MarketKindFilter::Themes,
                        cx,
                    )),
            );
        }
        container
    }

    fn market_empty(
        &self,
        filter: MarketKindFilter,
        query: &str,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let searching = !query.trim().is_empty();
        let (title, text) = if searching {
            (
                t.tr("Nothing found", "没有找到"),
                if t.zh {
                    format!("没有结果匹配“{}”。", query.trim())
                } else {
                    format!("Nothing matches “{}”.", query.trim())
                },
            )
        } else {
            let title = match filter {
                MarketKindFilter::Skills => t.tr("No skills to show", "没有可显示的技能"),
                MarketKindFilter::Themes => t.tr("No themes to show", "暂无可显示的主题"),
                MarketKindFilter::Plugins => t.tr("No plugins to show", "没有可显示的插件"),
                MarketKindFilter::Workflows => filter.label(t),
                _ => t.tr("The catalog is empty", "目录是空的"),
            };
            (
                title,
                t.tr(
                    "Only the local catalog is available in this preview.",
                    "此预览仅显示本地目录中的内容。",
                )
                .to_owned(),
            )
        };
        col()
            .mt(px(16.))
            .items_center()
            .py(px(40.))
            .px(px(24.))
            .gap(px(6.))
            .when(searching, |el| {
                el.child(icon("Search01Icon", 22., t.c("shell-faint")))
            })
            .child(
                div()
                    .mt(px(4.))
                    .text_size(px(14.))
                    .font_weight(text_medium(title))
                    .text_color(t.c("shell-ink"))
                    .child(title),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(t.c("shell-muted"))
                    .child(text),
            )
            .when(!searching && filter == MarketKindFilter::Themes, |el| {
                el.child(
                    market_button(
                        "mkt-empty-themes",
                        t.tr("Manage installed themes", "管理已安装主题"),
                        None,
                        t,
                    )
                    .mt(px(6.))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.catalog.market_space = MarketSpace::Installed;
                        this.catalog.installed_filter = InstalledFilter::Themes;
                        cx.notify();
                    })),
                )
            })
    }

    fn render_card_grid(
        &self,
        items: &[&MarketItem],
        cols: usize,
        hide_kind: bool,
        rich_theme: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let mut grid = col().w_full().gap(px(12.));
        for chunk in items.chunks(cols) {
            let mut line = row().w_full().items_stretch().gap(px(12.));
            for item in chunk {
                line = line.child(self.render_discover_card(item, hide_kind, rich_theme, cx));
            }
            // Taffy distributes the remaining space after padding, so empty
            // slots need the same inset or the last row widens its cards.
            for _ in chunk.len()..cols {
                line = line.child(div().flex_1().min_w_0().px(px(CARD_INSET)));
            }
            grid = grid.child(line);
        }
        grid
    }

    fn render_discover_card(
        &self,
        item: &MarketItem,
        hide_kind: bool,
        rich_theme: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let id_open = item.id;
        let item_title = item.name(t);

        let byline = if hide_kind {
            row()
                .min_w_0()
                .text_size(px(12.))
                .line_height(px(18.))
                .text_color(t.c("shell-muted"))
                .child(div().truncate().child(item.publisher))
        } else {
            row()
                .min_w_0()
                .gap(px(4.))
                .text_size(px(12.))
                .line_height(px(18.))
                .text_color(t.c("shell-muted"))
                .child(div().truncate().child(item.publisher))
                .child(div().text_color(t.c("shell-faint")).child("·"))
                .child(div().flex_none().child(item.kind.label(t)))
        };

        let action_el: AnyElement = if item.installed {
            row()
                .h(px(28.))
                .px(px(4.))
                .gap(px(4.))
                .text_size(px(13.))
                .text_color(t.c("shell-muted"))
                .whitespace_nowrap()
                .child(icon("Tick02Icon", 14., t.c("success")))
                .child(t.tr("Installed", "已安装"))
                .into_any_element()
        } else {
            market_button(
                gpui::SharedString::from(format!("card-inst-{}", item.id)),
                t.tr("Install", "安装"),
                None,
                t,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.report_host_unavailable(item_title, cx);
            }))
            .into_any_element()
        };

        let theme_stage =
            if rich_theme && let Some((swatches, is_light)) = item.theme_swatches {
                Some(
                    row()
                        .w_full()
                        .h(px(52.))
                        .px(px(12.))
                        .justify_between()
                        .rounded(px(9.))
                        .bg(t.c(swatches[0]))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .child(row().gap(px(6.)).children(
                            swatches.into_iter().skip(1).map(|tok| {
                                div().w(px(15.)).h(px(15.)).rounded(px(999.)).bg(t.c(tok))
                            }),
                        ))
                        .child(status_pill(
                            t,
                            if is_light {
                                t.tr("Light + Dark", "亮/暗双色")
                            } else {
                                t.tr("Dark", "暗色")
                            },
                            PillTone::Neutral,
                        )),
                )
            } else {
                None
            };

        // Mirrors .mx-card { padding: 14px 14px 16px; gap: 10px; border-radius: 14px }.
        col()
            .id(gpui::SharedString::from(format!("mkt-card-{}", item.id)))
            .role(gpui::Role::Button)
            .aria_label(item_title)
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
                this.catalog.smart_add_open = None;
                this.catalog.publish_callout_open = false;
                this.catalog.market_view = MarketSubView::ItemDetail(id_open.to_string());
                cx.notify();
            }))
            .when_some(theme_stage, |el, st| el.child(st))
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
                                            .font_weight(text_medium(item_title))
                                            .text_color(t.c("shell-ink"))
                                            .child(item_title),
                                    )
                                    .when(item.verified, |el| el.child(verified_badge(t))),
                            )
                            .child(byline),
                    )
                    .child(div().flex_none().child(action_el)),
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
                    .child(item.desc(t)),
            )
    }

    fn render_installed_space(&mut self, query: &str, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let filter = self.catalog.installed_filter;

        let count_installed = |f: InstalledFilter| -> usize {
            #[cfg(feature = "visual-tests")]
            if f.matches(MarketKind::Theme) && self.show_fixture_themes() {
                return self.installed_theme_count()
                    + usize::from(f == InstalledFilter::All)
                    + self
                        .catalog
                        .market_items
                        .iter()
                        .filter(|it| {
                            it.installed && it.kind != MarketKind::Theme && f.matches(it.kind)
                        })
                        .count();
            }
            self.catalog
                .market_items
                .iter()
                .filter(|it| it.installed && f.matches(it.kind))
                .count()
                + usize::from(f == InstalledFilter::All || f == InstalledFilter::Mcp)
        };

        let chips_row = row()
            .flex_wrap()
            .gap(px(6.))
            .mt(px(4.))
            .mb(px(6.))
            .children(InstalledFilter::ALL.into_iter().map(|f| {
                let active = filter == f;
                let cnt = count_installed(f);
                let lbl = f.label(t);
                row()
                    .id(("mkt-inst-chip", f as usize))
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
                        this.catalog.installed_filter = f;
                        cx.notify();
                    }))
                    .child(lbl)
                    .child(
                        div()
                            .text_size(px(11.5))
                            .opacity(0.75)
                            .child(cnt.to_string()),
                    )
            }));

        let mut body = col().w_full().gap(px(18.)).child(chips_row);
        #[cfg(feature = "visual-tests")]
        if filter == InstalledFilter::Themes && self.show_fixture_themes() {
            return body.child(self.render_installed_themes(
                &query.trim().to_lowercase(),
                false,
                cx,
            ));
        }
        let mut rendered_any = false;

        if (filter == InstalledFilter::All || filter == InstalledFilter::Mcp)
            && (query.trim().is_empty() || "kettu".contains(&query.trim().to_lowercase()))
        {
            rendered_any = true;
            let active_agents = self
                .catalog
                .builtin_kettu_agents
                .iter()
                .filter(|(_, on)| *on)
                .count();
            let total_tools: usize = BUILTIN_TOOL_GROUPS.iter().map(|g| g.count).sum();
            let builtin_lbl = t.tr("Built into Kettu", "内置");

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
                                .id("mkt-builtin-kettu-row")
                                .role(gpui::Role::Button)
                                .aria_label("Kettu")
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
                                    this.catalog.market_view = MarketSubView::BuiltinKettu;
                                    cx.notify();
                                }))
                                .child(item_tile(TileBrand::Kettu, false, t))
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
                                                        .text_size(px(13.5))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(t.c("shell-ink"))
                                                        .child("Kettu"),
                                                )
                                                .child(status_pill(
                                                    t,
                                                    t.tr("Built-in", "内置"),
                                                    PillTone::Ok,
                                                )),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(12.))
                                                .text_color(t.c("shell-muted"))
                                                .child(t.tr(
                                                    "Artifacts, sessions and the browser are offered to every agent through Kettu's own server.",
                                                    "产物、会话和浏览器都通过 Kettu 自带的服务器提供给每个智能体。",
                                                )),
                                        ),
                                )
                                .child(
                                    row()
                                        .gap(px(10.))
                                        .text_size(px(12.))
                                        .text_color(t.c("shell-muted"))
                                        .child(if t.zh {
                                            format!(
                                                "{} 个工具 · {}/3 个智能体",
                                                total_tools, active_agents
                                            )
                                        } else {
                                            format!(
                                                "{} tools · {}/3 agents",
                                                total_tools, active_agents
                                            )
                                        })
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

        let kinds = [
            MarketKind::Plugin,
            MarketKind::Skill,
            MarketKind::Mcp,
            MarketKind::Workflow,
            MarketKind::Theme,
        ];

        for kind in kinds {
            if !filter.matches(kind) {
                continue;
            }
            #[cfg(feature = "visual-tests")]
            if kind == MarketKind::Theme && self.show_fixture_themes() {
                rendered_any = true;
                body = body.child(self.render_installed_themes(
                    &query.trim().to_lowercase(),
                    true,
                    cx,
                ));
                continue;
            }
            let group_items: Vec<MarketItem> = self
                .catalog
                .market_items
                .iter()
                .filter(|it| it.installed && it.kind == kind && it.matches_query(query))
                .cloned()
                .collect();
            if group_items.is_empty() {
                continue;
            }
            rendered_any = true;
            let grp_lbl = kind.plural_label(t);

            body = body.child(
                col()
                    .gap(px(10.))
                    .child(
                        row()
                            .gap(px(7.))
                            .child(
                                div()
                                    .text_size(px(14.5))
                                    .font_weight(text_medium(grp_lbl))
                                    .text_color(t.c("shell-ink"))
                                    .child(grp_lbl),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(t.c("shell-faint"))
                                    .child(group_items.len().to_string()),
                            ),
                    )
                    .child(
                        card_surface(t).overflow_hidden().children(
                            group_items
                                .iter()
                                .enumerate()
                                .map(|(idx, item)| self.render_installed_row(item, idx > 0, cx)),
                        ),
                    ),
            );
        }

        if !rendered_any {
            let empty_title = t.tr(
                "No extensions installed in this category",
                "尚未安装此类扩展",
            );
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
                                "Browse Discover to inspect plugins, skills, MCP servers, workflows and themes.",
                                "前往发现页浏览插件、技能、MCP 服务器、工作流与主题详情。",
                            )),
                    )
                    .child(
                        button_base(
                            "inst-empty-browse",
                            t.tr("Browse Discover", "浏览发现页"),
                            None,
                            BtnVariant::Primary,
                            BtnSize::Md,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.catalog.market_space = MarketSpace::Discover;
                            cx.notify();
                        })),
                    ),
            );
        }

        body
    }

    fn render_installed_row(
        &self,
        item: &MarketItem,
        has_top_border: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let id_open = item.id;
        let id_toggle = item.id;
        let wf_id = item.workflow_id;
        let item_name = item.name(t);

        let restricted = item.kind != MarketKind::Theme && item.agents.len() < 3;
        let restricted_text = if restricted {
            let names: Vec<&str> = item.agents.iter().map(|m| agent_display_name(m)).collect();
            Some(if names.is_empty() {
                t.tr("No agents", "无智能体").to_string()
            } else if t.zh {
                format!("仅 {}", names.join("、"))
            } else {
                format!("Only {}", names.join(", "))
            })
        } else {
            None
        };

        row()
            .id(gpui::SharedString::from(format!("inst-row-{}", item.id)))
            .role(gpui::Role::Button)
            .aria_label(item_name)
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
                this.catalog.market_view = MarketSubView::ItemDetail(id_open.to_string());
                cx.notify();
            }))
            .child(
                div()
                    .when(!item.enabled, |el| el.opacity(0.55))
                    .child(item_tile(item.tile, false, t)),
            )
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .when(!item.enabled, |el| el.opacity(0.6))
                    .child(
                        row()
                            .gap(px(6.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13.5))
                                    .font_weight(text_medium(item_name))
                                    .text_color(t.c("shell-ink"))
                                    .child(item_name),
                            )
                            .when(item.verified, |el| el.child(verified_badge(t)))
                            .child(status_pill(
                                t,
                                if item.enabled {
                                    format!("v{}", item.version)
                                } else {
                                    t.tr("Off", "已关闭").to_string()
                                },
                                PillTone::Neutral,
                            )),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(t.c("shell-muted"))
                            .child(item.desc(t)),
                    ),
            )
            .child(
                row()
                    .flex_none()
                    .gap(px(8.))
                    .when_some(restricted_text, |el, txt| {
                        el.child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-muted"))
                                .child(txt),
                        )
                    })
                    .when_some(wf_id, |el, wid| {
                        el.child(
                            button_base(
                                gpui::SharedString::from(format!("inst-wf-flow-{}", item.id)),
                                t.tr("Flowchart", "流程图"),
                                Some("FlowIcon"),
                                BtnVariant::Ghost,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.open_workflow_run_preview(
                                        wid,
                                        WorkflowEntryOrigin::MarketplaceDirectory,
                                        window,
                                        cx,
                                    );
                                },
                            )),
                        )
                        .child(
                            button_base(
                                gpui::SharedString::from(format!("inst-wf-edit-{}", item.id)),
                                t.tr("Edit", "编辑"),
                                Some("PencilEdit02Icon"),
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.open_workflow_studio(
                                        wid,
                                        WorkflowEntryOrigin::MarketplaceDirectory,
                                        window,
                                        cx,
                                    );
                                },
                            )),
                        )
                    })
                    .when(item.id != "theme-default", |el| {
                        el.child(
                            toggle_switch(
                                gpui::SharedString::from(format!("inst-toggle-{}", item.id)),
                                item.enabled,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    if let Some(target) = this
                                        .catalog
                                        .market_items
                                        .iter_mut()
                                        .find(|x| x.id == id_toggle)
                                    {
                                        target.enabled = !target.enabled;
                                    }
                                    cx.notify();
                                },
                            )),
                        )
                    })
                    .child(icon("ArrowRight01Icon", 15., t.c("shell-faint"))),
            )
    }

    fn render_account_space(&mut self, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        col()
            .w_full()
            .mt(px(8.))
            .gap(px(16.))
            .child(
                card_surface(t)
                    .p(px(28.))
                    .items_center()
                    .gap(px(10.))
                    .child(
                        row()
                            .w(px(48.))
                            .h(px(48.))
                            .rounded(px(999.))
                            .bg(t.c("shell-chip"))
                            .justify_center()
                            .child(icon("UserCircleIcon", 24., t.c("shell-muted"))),
                    )
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(ui_medium(t))
                            .text_color(t.c("shell-ink"))
                            .child(t.tr("Not signed in", "尚未登录 Kettu 账号")),
                    )
                    .child(
                        div()
                            .max_w(px(440.))
                            .text_center()
                            .text_size(px(13.))
                            .line_height(px(19.5))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Sign in to publish extensions and manage your Marketplace releases. Standalone UI mode runs locally and does not initiate browser OAuth.",
                                "登录 Kettu 账号后可发布扩展并管理版本记录。当前本地隔离预览模式不发起网络登录与浏览器授权。",
                            )),
                    )
                    .child(
                        row()
                            .mt(px(4.))
                            .gap(px(8.))
                            .child(
                                button_base(
                                    "you-back-discover",
                                    t.tr("Back to Discover", "返回发现"),
                                    None,
                                    BtnVariant::Secondary,
                                    BtnSize::Md,
                                    t,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.catalog.market_space = MarketSpace::Discover;
                                    cx.notify();
                                })),
                            )
                            .child(
                                button_base(
                                    "you-signin-notice",
                                    t.tr("Sign in", "登录"),
                                    None,
                                    BtnVariant::Primary,
                                    BtnSize::Md,
                                    t,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.notice(
                                        this.theme.tr(
                                            "Cloud account sign-in is unavailable in this preview.",
                                            "当前预览不支持登录云端账号。",
                                        ),
                                        cx,
                                    );
                                })),
                            ),
                    ),
            )
    }

    pub(crate) fn report_host_unavailable(
        &mut self,
        target_name: &str,
        cx: &mut gpui::Context<Self>,
    ) {
        self.notice(
            if self.theme.zh {
                format!("当前预览不支持在主机上安装或修改「{}」。", target_name)
            } else {
                format!(
                    "This preview cannot install or modify '{}' on the host.",
                    target_name
                )
            },
            cx,
        );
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
                assert!(picks.iter().any(|it| it.kind == MarketKind::Workflow));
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
        // With a reduced catalog, use all remaining entries without blank
        // placeholder groups or a fixed Featured slot for an absent plugin.
        let few = discover_items(&items, false, "notion");
        let sections = discover_sections(&few, MarketKindFilter::All);
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].entries.len(), 1);
    }

    #[test]
    fn directory_grid_uses_the_scroll_container_and_stable_gutter() {
        for (width, columns) in [(560., 1), (561., 2), (860., 2), (861., 3)] {
            assert_eq!(market_layout(width + SCROLLBAR_WIDTH).1, columns);
        }
        assert_eq!(market_layout(400.), (400. - SCROLLBAR_WIDTH - 32., 1, 52.));
        assert_eq!(market_layout(800.), (800. - SCROLLBAR_WIDTH - 48., 2, 40.));
        assert_eq!(market_layout(1500.), (957., 3, 40.));
    }

    #[test]
    fn directory_actions_construct_with_the_shared_button_hover_style() {
        // GPUI asserts if a control registers a hover style twice. Exercise
        // the actual publish/add and installation paths in debug builds.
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
