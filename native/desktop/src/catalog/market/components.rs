//! Shared Marketplace headings, filters, installed summaries and inbox.

use gpui::prelude::*;
use gpui::{
    AnyElement, Div, ElementId, FontWeight, Hsla, MouseButton, SharedString, Stateful, div, px,
};

use crate::catalog::data::TileBrand;
use crate::catalog::widgets::{float_shadow, text_medium};
use crate::catalog::{MarketSort, McpCategory, SkillScenario};
use crate::market_live::images::{ResolvedTileImage, render_market_tile_sized};
use crate::ui::{Theme, col, icon, row};

pub(crate) type WindowAction =
    Box<dyn Fn(&mut crate::Workbench, &mut gpui::Window, &mut gpui::Context<crate::Workbench>)>;
pub(crate) type CxAction = Box<dyn Fn(&mut crate::Workbench, &mut gpui::Context<crate::Workbench>)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DiscoverUseGroup {
    Development,
    Design,
    Documents,
    Bots,
}

impl DiscoverUseGroup {
    pub(crate) const ORDER: [Self; 4] =
        [Self::Development, Self::Design, Self::Documents, Self::Bots];

    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::Development => "use-development",
            Self::Design => "use-design",
            Self::Documents => "use-documents",
            Self::Bots => "use-bots",
        }
    }

    pub(crate) fn title(self, t: Theme) -> &'static str {
        match self {
            Self::Development => t.tr("Development", "开发"),
            Self::Design => t.tr("Design", "设计"),
            Self::Documents => t.tr("Documents & data", "文档与数据"),
            Self::Bots => t.tr("Bots & alerts", "Bot 与提醒"),
        }
    }
}

pub(crate) fn classify_mcp_use_group(
    section_id: &str,
    id: &str,
    title: &str,
    description: &str,
) -> DiscoverUseGroup {
    let text = format!("{id} {title} {description}").to_ascii_lowercase();
    if [
        "slack",
        "discord",
        "telegram",
        "feishu",
        "lark",
        "ntfy",
        "pagerduty",
        "bot",
        "alert",
        "webhook",
        "notify",
    ]
    .iter()
    .any(|kw| text.contains(kw))
    {
        return DiscoverUseGroup::Bots;
    }
    if section_id == "design"
        || ["figma", "canva", "framer", "sketch", "shadcn", "storybook"]
            .iter()
            .any(|kw| text.contains(kw))
    {
        return DiscoverUseGroup::Design;
    }
    if section_id == "data"
        || section_id == "productivity"
        || [
            "notion",
            "pdf",
            "docx",
            "xlsx",
            "pptx",
            "sheet",
            "airtable",
            "postgres",
            "sqlite",
            "mysql",
            "snowflake",
            "bigquery",
            "drive",
            "confluence",
            "docs",
        ]
        .iter()
        .any(|kw| text.contains(kw))
    {
        return DiscoverUseGroup::Documents;
    }
    DiscoverUseGroup::Development
}

pub(crate) fn classify_skill_use_group(
    category: Option<&str>,
    name: &str,
    description: &str,
) -> DiscoverUseGroup {
    match category {
        Some("design" | "frontend") => return DiscoverUseGroup::Design,
        Some("documents" | "research") => return DiscoverUseGroup::Documents,
        Some("automation") => return DiscoverUseGroup::Bots,
        _ => {}
    }
    let text = format!("{name} {description}").to_ascii_lowercase();
    if [
        "figma", "design", "shadcn", "css", "tailwind", "frontend", "brand", "art", "canvas",
    ]
    .iter()
    .any(|kw| text.contains(kw))
    {
        return DiscoverUseGroup::Design;
    }
    if [
        "pdf",
        "docx",
        "xlsx",
        "pptx",
        "spreadsheet",
        "document",
        "word",
        "excel",
        "slides",
        "notion",
        "csv",
    ]
    .iter()
    .any(|kw| text.contains(kw))
    {
        return DiscoverUseGroup::Documents;
    }
    if [
        "bot", "alert", "telegram", "discord", "feishu", "slack", "notify", "webhook",
    ]
    .iter()
    .any(|kw| text.contains(kw))
    {
        return DiscoverUseGroup::Bots;
    }
    DiscoverUseGroup::Development
}

pub(crate) fn classify_community_use_group(
    category: Option<&str>,
    slug: &str,
    name: &str,
    description: &str,
    tags: &[String],
) -> DiscoverUseGroup {
    let cat = category.unwrap_or("").to_ascii_lowercase();
    let text = format!("{slug} {name} {description} {}", tags.join(" ")).to_ascii_lowercase();
    if matches!(
        cat.as_str(),
        "communication" | "bots" | "messaging" | "channels" | "alerts"
    ) || [
        "feishu", "lark", "telegram", "discord", "slack", "wechat", "wecom", "dingtalk",
        "whatsapp", "ntfy", "pushover", "alert", "webhook", "pulse", "bot",
    ]
    .iter()
    .any(|kw| text.contains(kw))
    {
        return DiscoverUseGroup::Bots;
    }
    if matches!(cat.as_str(), "design" | "frontend" | "ui")
        || ["figma", "canva", "design", "shadcn", "frontend", "theme"]
            .iter()
            .any(|kw| text.contains(kw))
    {
        return DiscoverUseGroup::Design;
    }
    if matches!(cat.as_str(), "documents" | "data" | "productivity" | "docs")
        || [
            "pdf",
            "docx",
            "xlsx",
            "pptx",
            "spreadsheet",
            "document",
            "notion",
            "airtable",
            "database",
            "sql",
        ]
        .iter()
        .any(|kw| text.contains(kw))
    {
        return DiscoverUseGroup::Documents;
    }
    DiscoverUseGroup::Development
}

pub(crate) fn infer_skill_scenario(
    category: Option<&str>,
    name: &str,
    description: &str,
) -> SkillScenario {
    match category {
        Some("documents" | "docs" | "research") => return SkillScenario::Docs,
        Some("frontend" | "design") => return SkillScenario::Frontend,
        Some("backend" | "data") => return SkillScenario::Backend,
        Some("mobile") => return SkillScenario::Mobile,
        Some("security") => return SkillScenario::Security,
        _ => {}
    }
    let text = format!("{name} {description}").to_ascii_lowercase();
    if [
        "pdf", "docx", "xlsx", "pptx", "doc", "word", "excel", "slides", "guide",
    ]
    .iter()
    .any(|kw| text.contains(kw))
    {
        SkillScenario::Docs
    } else if [
        "react", "vue", "css", "tailwind", "frontend", "ui", "design", "figma", "brand", "art",
    ]
    .iter()
    .any(|kw| text.contains(kw))
    {
        SkillScenario::Frontend
    } else if [
        "sql", "postgres", "redis", "api", "backend", "server", "database", "docker",
    ]
    .iter()
    .any(|kw| text.contains(kw))
    {
        SkillScenario::Backend
    } else if [
        "ios",
        "android",
        "swift",
        "kotlin",
        "mobile",
        "flutter",
        "react native",
    ]
    .iter()
    .any(|kw| text.contains(kw))
    {
        SkillScenario::Mobile
    } else if [
        "security", "audit", "auth", "vuln", "owasp", "secret", "cve",
    ]
    .iter()
    .any(|kw| text.contains(kw))
    {
        SkillScenario::Security
    } else {
        SkillScenario::Dev
    }
}

pub(crate) fn infer_mcp_category(
    section_id: Option<&str>,
    id: &str,
    title: &str,
    description: &str,
) -> McpCategory {
    match section_id {
        Some("design") => return McpCategory::Design,
        Some("data") => return McpCategory::Data,
        Some("productivity") => return McpCategory::Productivity,
        _ => {}
    }
    match classify_mcp_use_group(section_id.unwrap_or(""), id, title, description) {
        DiscoverUseGroup::Design => McpCategory::Design,
        DiscoverUseGroup::Bots => McpCategory::Bots,
        DiscoverUseGroup::Documents => {
            let text = format!("{id} {title} {description}").to_ascii_lowercase();
            if [
                "postgres",
                "sqlite",
                "mysql",
                "snowflake",
                "bigquery",
                "sql",
                "database",
            ]
            .iter()
            .any(|kw| text.contains(kw))
            {
                McpCategory::Data
            } else {
                McpCategory::Productivity
            }
        }
        DiscoverUseGroup::Development => McpCategory::Development,
    }
}

pub(crate) fn format_publisher_label(handle: &str, official: bool) -> String {
    if official
        && (handle.eq_ignore_ascii_case("kettu-labs") || handle.eq_ignore_ascii_case("kettu"))
    {
        return "Kettu".to_owned();
    }
    if official && !handle.starts_with('@') {
        return handle.to_owned();
    }
    if handle.starts_with('@') {
        handle.to_owned()
    } else {
        format!("@{handle}")
    }
}

pub(crate) fn render_market_page_head(
    title: impl Into<SharedString>,
    subtitle: Option<SharedString>,
    end: Option<AnyElement>,
    t: Theme,
) -> Div {
    let title: SharedString = title.into();
    let scale = t.ui_scale();
    row()
        .w_full()
        .min_w_0()
        .pt(px(8.))
        .items_end()
        .justify_between()
        .flex_wrap()
        .gap(px(12.))
        .child(
            col()
                .flex_1()
                .min_w(px(180.))
                .max_w_full()
                .gap(px(4.))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .line_clamp(2)
                        .text_ellipsis()
                        .text_size(px(24. * scale))
                        .line_height(px(32. * scale))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("fill-ink"))
                        .child(title),
                )
                .when_some(subtitle, |el, sub| {
                    el.child(
                        div()
                            .text_size(px(13.5 * scale))
                            .line_height(px(20. * scale))
                            .text_color(t.c("text-secondary"))
                            .child(sub),
                    )
                }),
        )
        .when_some(end, |el, right| {
            el.child(
                row()
                    .min_w_0()
                    .max_w_full()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(right),
            )
        })
}

pub(crate) fn render_discover_section_head(
    title: &'static str,
    count: Option<usize>,
    subtitle: Option<&'static str>,
    see_all: Option<(SharedString, WindowAction)>,
    t: Theme,
    cx: &mut gpui::Context<crate::Workbench>,
) -> Div {
    row()
        .w_full()
        .mb(px(10.))
        .justify_between()
        .items_baseline()
        .gap(px(8.))
        .child(
            row()
                .flex_wrap()
                .items_baseline()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(16. * t.ui_scale()))
                        .line_height(px(22. * t.ui_scale()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("fill-ink"))
                        .child(title),
                )
                .when_some(count, |el, n| {
                    el.child(
                        div()
                            .text_size(px(13.))
                            .text_color(t.c("shell-faint"))
                            .child(n.to_string()),
                    )
                })
                .when_some(subtitle, |el, sub| {
                    el.child(
                        div()
                            .text_size(px(12.5))
                            .line_height(px(18.))
                            .text_color(t.c("shell-muted"))
                            .child(sub),
                    )
                }),
        )
        .when_some(see_all, |el, (id, on_click)| {
            let lbl = t.tr("See all", "查看全部");
            el.child(
                row()
                    .id(id)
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
                    .text_size(px(12.5))
                    .text_color(t.c("text-secondary"))
                    .hover(|s| s.text_color(t.c("fill-ink")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        on_click(this, window, cx);
                    }))
                    .child(lbl)
                    .child(icon("ArrowRight01Icon", 13., t.c("text-secondary"))),
            )
        })
}

pub(super) fn render_sort_trigger(
    live: bool,
    current: MarketSort,
    open: bool,
    t: Theme,
    cx: &mut gpui::Context<crate::Workbench>,
) -> Div {
    let label = current.label(t);
    let trigger = crate::ui::test_target(row(), "market-sort")
        .id("market-sort-trigger")
        .role(gpui::Role::Button)
        .aria_label(format!("{} {}", t.tr("Sort", "排序"), label))
        .flex_none()
        .h(px(28. * t.ui_scale()))
        .px(px(8.))
        .gap(px(4.))
        .rounded(px(7.))
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
        .hover(|s| s.bg(t.c("bg-hover")))
        .when(open, |el| el.bg(t.c("bg-hover")))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _, _, cx| {
            this.catalog.add_menu_open = false;
            this.catalog.sort_menu_open = !live && !open;
            this.live_market.sort_menu_open = live && !open;
            cx.notify();
        }))
        .text_size(px(t.ui))
        .text_color(t.c("text-secondary"))
        .child(label)
        .child(icon("ArrowDown01Icon", 13., t.c("text-secondary")));
    let mut anchor = div().relative().flex_none().child(trigger);
    if !open {
        return anchor;
    }
    let item = |sort: MarketSort| {
        let selected = current == sort;
        let lbl = sort.label(t);
        let id = SharedString::from(format!("market-sort-{sort:?}"));
        crate::ui::test_target(row(), &id)
            .id(id)
            .role(gpui::Role::MenuItem)
            .aria_label(lbl)
            .aria_selected(selected)
            .w_full()
            .h(px(30. * t.ui_scale()))
            .px(px(10.))
            .justify_between()
            .rounded(px(7.))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
            .when(selected, |el| {
                el.bg(t.c("shell-select")).text_color(t.c("fill-ink"))
            })
            .when(!selected, |el| {
                el.text_color(t.c("text-primary"))
                    .hover(|s| s.bg(t.c("bg-hover")))
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                this.focus.focus(window, cx);
                if live {
                    this.live_market.sort = sort;
                } else {
                    this.catalog.market_sort = sort;
                }
                this.live_market.sort_menu_open = false;
                this.catalog.sort_menu_open = false;
                cx.notify();
            }))
            .child(
                div()
                    .text_size(px(t.ui))
                    .font_weight(if selected {
                        text_medium(lbl)
                    } else {
                        FontWeight::NORMAL
                    })
                    .child(lbl),
            )
            .when(selected, |el| {
                el.child(icon("Tick02Icon", 13., t.c("control-on")))
            })
    };
    let menu = col()
        .id("market-sort-menu")
        .occlude()
        .role(gpui::Role::Menu)
        .w(px(178. * t.ui_scale()))
        .p(px(5.))
        .rounded(px(11.))
        .bg(t.c("bg-raised"))
        .border_1()
        .border_color(t.c("border-default"))
        .shadow(float_shadow(t))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(item(MarketSort::Popular))
        .when(live, |el| {
            el.child(item(MarketSort::Recent))
                .child(item(MarketSort::Official))
        })
        .child(item(MarketSort::Az));
    anchor = anchor.child(
        div().absolute().top_full().right_0().child(
            gpui::deferred(
                gpui::anchored()
                    .anchor(gpui::Anchor::TopRight)
                    .offset(gpui::point(px(0.), px(6.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(crate::ui::motion::enter(
                        menu,
                        "market-sort-enter",
                        (0., -3.),
                        140,
                        t,
                    )),
            )
            .with_priority(30),
        ),
    );
    anchor
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FilterChipDot {
    Warn,
    Update,
}

#[derive(IntoElement)]
struct FilterLabel {
    id: SharedString,
    label: SharedString,
    count: Option<usize>,
    swatch: Option<Hsla>,
    dot: Option<FilterChipDot>,
    selected: bool,
    theme: Theme,
}

impl RenderOnce for FilterLabel {
    fn render(self, window: &mut gpui::Window, cx: &mut gpui::App) -> impl IntoElement {
        let t = self.theme;
        let now = cx.background_executor().now();
        let to = [if self.selected { 1. } else { 0. }];
        let tween =
            window.use_keyed_state(self.id, cx, |_, _| crate::ui::motion::Tween::new(to, now));
        let ([amount], moving) = tween.update(cx, |state, _| {
            state.sample(to, now, 160., [0.16, 1., 0.3, 1.], t.reduce_motion)
        });
        if moving {
            window.request_animation_frame();
        }
        let dot_color = self.dot.map(|d| match d {
            FilterChipDot::Warn => t.c("attention"),
            FilterChipDot::Update => t.c("control-on"),
        });
        let shift = if dot_color.is_some() { -1. } else { -6. };
        let text = row()
            .min_w_0()
            .gap(px(5.))
            .when_some(self.swatch, |el, color| {
                el.child(div().flex_none().size(px(7.)).rounded_full().bg(color))
            })
            .child(div().min_w_0().truncate().child(self.label))
            .when_some(self.count, |el, n| {
                el.child(
                    div()
                        .text_size(px(12. * t.ui_scale()))
                        .font_weight(FontWeight::NORMAL)
                        .opacity(if self.selected { 0.72 } else { 0.65 })
                        .child(n.to_string()),
                )
            })
            .when_some(dot_color, |el, color| {
                el.child(
                    div()
                        .flex_none()
                        .size(px(6.))
                        .rounded_full()
                        .bg(color)
                        .opacity((1. - amount).clamp(0., 1.)),
                )
            });
        row()
            .relative()
            .min_w_0()
            .child(crate::ui::motion::Translate {
                offset: gpui::point(px(shift * amount), px(0.)),
                child: text.into_any_element(),
            })
            .when(amount > 0., |el| {
                el.child(
                    row()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right(px(-10.))
                        .opacity(0.75 * amount)
                        .child(icon("Cancel01Icon", 11., t.c("control-on"))),
                )
            })
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_filter_chip(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    count: Option<usize>,
    swatch: Option<Hsla>,
    selected: bool,
    t: Theme,
    on_click: impl Fn(&mut crate::Workbench, &mut gpui::Context<crate::Workbench>) + 'static,
    cx: &mut gpui::Context<crate::Workbench>,
) -> Stateful<Div> {
    render_filter_chip_with_dot(id, label, count, swatch, None, selected, t, on_click, cx)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_filter_chip_with_dot(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    count: Option<usize>,
    swatch: Option<Hsla>,
    dot: Option<FilterChipDot>,
    selected: bool,
    t: Theme,
    on_click: impl Fn(&mut crate::Workbench, &mut gpui::Context<crate::Workbench>) + 'static,
    cx: &mut gpui::Context<crate::Workbench>,
) -> Stateful<Div> {
    let id = id.into();
    let label = label.into();
    crate::ui::test_target(row(), &id)
        .id(id.clone())
        .role(gpui::Role::Button)
        .aria_label(label.clone())
        .aria_selected(selected)
        .flex_none()
        .max_w_full()
        .h(px(28. * t.ui_scale()))
        .px(px(14.))
        .rounded_full()
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .border_1()
        .text_size(px(t.ui))
        .font_weight(if selected {
            text_medium(&label)
        } else {
            FontWeight::NORMAL
        })
        .focus_visible(move |s| s.border_color(t.c("focus")))
        .when(selected, |el| {
            el.border_color(gpui::transparent_black())
                .bg(t.c("control-on").opacity(0.09))
                .text_color(t.c("control-on"))
                .tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(
                        t.tr("Click again to show everything", "再点一下，全都显示"),
                    )
                    .build(window, cx)
                })
        })
        .when(!selected, |el| {
            el.border_color(t.c("border-subtle"))
                .text_color(t.c("text-secondary"))
                .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("fill-ink")))
        })
        .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
        .child(FilterLabel {
            id: format!("{id}-selection").into(),
            label,
            count,
            swatch,
            dot,
            selected,
            theme: t,
        })
}

/// Top-right quiet refresh icon button (`mk4-iconbtn`) in Installed / Updates headers.
pub(crate) fn render_icon_refresh_button(
    id: impl Into<ElementId>,
    busy: bool,
    t: Theme,
    on_click: impl Fn(&mut crate::Workbench, &mut gpui::Context<crate::Workbench>) + 'static,
    cx: &mut gpui::Context<crate::Workbench>,
) -> Stateful<Div> {
    row()
        .id(id.into())
        .role(gpui::Role::Button)
        .aria_label(t.tr("Check now", "立即检查"))
        .flex_none()
        .w(px(28.))
        .h(px(28.))
        .justify_center()
        .rounded(px(7.))
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
        .when(busy, |el| el.opacity(0.45).cursor_default())
        .when(!busy, |el| el.hover(|s| s.bg(t.c("bg-hover"))))
        .on_click(cx.listener(move |this, _, _, cx| {
            if !busy {
                on_click(this, cx);
            }
        }))
        .child(icon("RefreshIcon", 16., t.c("shell-muted")))
}

pub(crate) struct InboxItemView {
    pub(crate) id: SharedString,
    pub(crate) tile: TileBrand,
    pub(crate) image: Option<ResolvedTileImage>,
    pub(crate) title: SharedString,
    pub(crate) marker: SharedString,
    pub(crate) note: SharedString,
    pub(crate) action_label: SharedString,
}

/// Right-side floating "Needs you" drawer (`mk-ib-drawer`) with scrim.
pub(crate) fn render_needs_inbox_drawer(
    id_prefix: &'static str,
    items: Vec<(InboxItemView, CxAction)>,
    t: Theme,
    on_close: impl Fn(&mut crate::Workbench, &mut gpui::Context<crate::Workbench>) + Clone + 'static,
    cx: &mut gpui::Context<crate::Workbench>,
) -> AnyElement {
    let close_scrim = on_close.clone();
    let close_btn = on_close;
    let count = items.len();
    let title = t.tr("Needs you", "待处理");

    let body: AnyElement = if items.is_empty() {
        col()
            .w_full()
            .items_center()
            .py(px(56.))
            .px(px(24.))
            .gap(px(8.))
            .child(
                row()
                    .w(px(40.))
                    .h(px(40.))
                    .justify_center()
                    .rounded(px(12.))
                    .bg(t.c("bg-subtle"))
                    .child(icon("Tick02Icon", 18., t.c("success"))),
            )
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("fill-ink"))
                    .child(t.tr("Nothing needs your attention", "目前没有待处理事项")),
            )
            .child(
                div()
                    .max_w(px(300.))
                    .text_center()
                    .text_size(px(12.5))
                    .line_height(px(18.))
                    .text_color(t.c("text-secondary"))
                    .child(t.tr(
                        "Sign-in prompts, plugin setup steps, and permission reviews appear here.",
                        "需要登录、配置插件或审核权限变更的扩展都会集中显示在这里。",
                    )),
            )
            .into_any_element()
    } else {
        col()
            .w_full()
            .gap(px(4.))
            .children(items.into_iter().map(|(item, on_open)| {
                row()
                    .id(item.id.clone())
                    .role(gpui::Role::Button)
                    .aria_label(item.title.clone())
                    .w_full()
                    .p(px(10.))
                    .gap(px(10.))
                    .rounded(px(10.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, _, cx| on_open(this, cx)))
                    .child(render_market_tile_sized(
                        item.image.as_ref(),
                        item.tile,
                        30.,
                        t,
                    ))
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
                                            .truncate()
                                            .text_size(px(13.))
                                            .font_weight(text_medium(&item.title))
                                            .text_color(t.c("fill-ink"))
                                            .child(item.title),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("attention"))
                                            .child(item.marker),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .line_height(px(17.))
                                    .text_color(t.c("shell-muted"))
                                    .child(item.note),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .px(px(10.))
                            .py(px(4.))
                            .rounded(px(7.))
                            .bg(t.c("segment-track"))
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("fill-ink"))
                            .child(item.action_label),
                    )
            }))
            .into_any_element()
    };

    div()
        .id(SharedString::from(format!("{id_prefix}-inbox-layer")))
        .absolute()
        .inset_0()
        .child(
            div()
                .id(SharedString::from(format!("{id_prefix}-inbox-scrim")))
                .absolute()
                .inset_0()
                .bg(t.c("scrim").opacity(if t.dark { 0.65 } else { 0.35 }))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| close_scrim(this, cx))),
        )
        .child(
            col()
                .id(SharedString::from(format!("{id_prefix}-inbox-drawer")))
                .occlude()
                .absolute()
                .top(px(10.))
                .right(px(10.))
                .bottom(px(10.))
                .w(px(440.))
                .max_w(px(440.))
                .rounded(px(14.))
                .bg(t.c("shell-card"))
                .border_1()
                .border_color(t.c("border-default"))
                .shadow(float_shadow(t))
                .overflow_hidden()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    row()
                        .w_full()
                        .pt(px(16.))
                        .pl(px(18.))
                        .pr(px(12.))
                        .pb(px(12.))
                        .gap(px(8.))
                        .border_b_1()
                        .border_color(t.c("border-subtle"))
                        .child(icon("InboxIcon", 16., t.c("fill-ink")))
                        .child(
                            div()
                                .text_size(px(16.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("fill-ink"))
                                .child(title),
                        )
                        .when(count > 0, |el| {
                            el.child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(t.c("shell-faint"))
                                    .child(count.to_string()),
                            )
                        })
                        .child(
                            row()
                                .id(SharedString::from(format!("{id_prefix}-inbox-close")))
                                .role(gpui::Role::Button)
                                .aria_label(t.tr("Close", "关闭"))
                                .ml_auto()
                                .w(px(28.))
                                .h(px(28.))
                                .justify_center()
                                .rounded(px(7.))
                                .cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .on_click(cx.listener(move |this, _, _, cx| close_btn(this, cx)))
                                .child(icon("Cancel01Icon", 15., t.c("shell-muted"))),
                        ),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("{id_prefix}-inbox-scroll")))
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p(px(10.))
                        .child(body),
                ),
        )
        .into_any_element()
}
