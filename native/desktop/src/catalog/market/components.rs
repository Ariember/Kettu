//! Shared `mk4` Marketplace UI primitives matching upstream:
//! - `MarketPageHead`: 22px title + subtitle + right-side controls
//! - `GetPill`: quiet grey install / done / update / busy pill
//! - `FeaturedCard`: 3-up tinted banner cover card with watermark glyph, kind tag, overlapping 48px tile, and footer scope note
//! - `DiscoverRow` & `DiscoverRowGrid`: 2-column uniform-height (80px) borderless list rows with hairline dividers
//! - `KindOverviewCard` & `ImportOverviewCard`: Installed Overview 3-column summary cards + dashed agent import card
//! - `SortDropdown`: `排序 热门 v` dropdown button & popover
//! - `NeedsInboxButton` & `NeedsInboxDrawer`: `待处理` button and right-side sliding inbox panel

use gpui::prelude::*;
use gpui::{
    AnyElement, Div, ElementId, FontWeight, Hsla, MouseButton, SharedString, Stateful, div, px,
};

use crate::catalog::data::TileBrand;
use crate::catalog::widgets::{
    BtnSize, BtnVariant, button_base, catalog_card_shadow, float_shadow, text_medium,
    tile_accent_color, tile_watermark_svg,
};
use crate::catalog::{MarketSort, McpCategory, SkillScenario};
use crate::market_live::images::{ResolvedTileImage, render_market_tile_sized};
use crate::ui::{Theme, col, icon, row};

pub(crate) type WindowAction =
    Box<dyn Fn(&mut crate::Workbench, &mut gpui::Window, &mut gpui::Context<crate::Workbench>)>;
pub(crate) type CxAction = Box<dyn Fn(&mut crate::Workbench, &mut gpui::Context<crate::Workbench>)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum GetPillState {
    Install,
    Busy,
    Done,
    Update,
    Use,
}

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
    kind: &str,
    category: Option<&str>,
    slug: &str,
    name: &str,
    description: &str,
    tags: &[String],
) -> DiscoverUseGroup {
    if kind == "theme" || kind == "avatar-pack" {
        return DiscoverUseGroup::Design;
    }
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

/// Shared top header (`mk4-head`): 22px title, optional rail toggle button, subtitle, and right controls.
pub(crate) fn render_market_page_head(
    title: impl Into<SharedString>,
    subtitle: Option<SharedString>,
    rail_toggle: Option<AnyElement>,
    end: Option<AnyElement>,
    t: Theme,
) -> Div {
    let title: SharedString = title.into();
    row()
        .w_full()
        .items_start()
        .justify_between()
        .flex_wrap()
        .gap(px(12.))
        .child(
            col()
                .flex_1()
                .min_w(px(240.))
                .gap(px(4.))
                .child(
                    row().gap(px(8.)).children(rail_toggle).child(
                        div()
                            .text_size(px(22.))
                            .line_height(px(28.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("fill-ink"))
                            .child(title),
                    ),
                )
                .when_some(subtitle, |el, sub| {
                    el.child(
                        div()
                            .max_w(px(620.))
                            .text_size(px(t.ui))
                            .line_height(px(19.))
                            .text_color(t.c("text-secondary"))
                            .child(sub),
                    )
                }),
        )
        .when_some(end, |el, right| {
            el.child(row().flex_none().pt(px(2.)).gap(px(8.)).child(right))
        })
}

/// Quiet grey `GetPill` (`mx-get`) shared across Featured cards, Discover rows, and search hits.
pub(crate) fn render_get_pill(
    id: impl Into<ElementId>,
    state: GetPillState,
    label: impl Into<SharedString>,
    t: Theme,
) -> Stateful<Div> {
    let label: SharedString = label.into();
    let base = row()
        .id(id.into())
        .role(gpui::Role::Button)
        .aria_label(label.clone())
        .flex_none()
        .h(px(24.))
        .justify_center()
        .gap(px(4.))
        .rounded(px(12.))
        .text_size(px(12.))
        .line_height(px(14.))
        .whitespace_nowrap()
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

    match state {
        GetPillState::Done => base
            .px(px(6.))
            .font_weight(text_medium(&label))
            .text_color(t.c("shell-muted"))
            .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("fill-ink")))
            .child(icon("Tick02Icon", 13., t.c("shell-muted")))
            .child(label),
        GetPillState::Busy => base
            .min_w(px(64.))
            .px(px(11.))
            .bg(t.c("segment-track"))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(t.c("shell-muted"))
            .cursor_default()
            .child(label),
        GetPillState::Update => base
            .min_w(px(64.))
            .px(px(11.))
            .bg(t.c("primary-from"))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(t.c("primary-foreground"))
            .hover(|s| s.bg(t.c("primary-hover-from")))
            .child(label),
        GetPillState::Install | GetPillState::Use => base
            .min_w(px(64.))
            .px(px(11.))
            .bg(t.c("segment-track"))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(t.c("fill-ink"))
            .hover(|s| s.bg(t.c("bg-selected")))
            .child(label),
    }
}

pub(crate) fn render_publisher_inline(publisher: &str, verified: bool, t: Theme) -> Div {
    row()
        .gap(px(3.))
        .min_w_0()
        .child(
            div()
                .truncate()
                .text_size(px(12.))
                .line_height(px(16.))
                .text_color(t.c("shell-muted"))
                .child(publisher.to_owned()),
        )
        .when(verified, |el| {
            el.child(
                div()
                    .flex_none()
                    .child(icon("CheckmarkBadge01Icon", 12.5, t.c("control-on"))),
            )
        })
}

/// Data needed to render either a `FeaturedCard` (`mk4-fc`) or a `DiscoverRow` (`mx-drow`).
pub(crate) struct MarketEntryView {
    pub(crate) id: SharedString,
    pub(crate) tile: TileBrand,
    pub(crate) image: Option<ResolvedTileImage>,
    pub(crate) title: SharedString,
    pub(crate) publisher: SharedString,
    pub(crate) verified: bool,
    pub(crate) kind_label: Option<&'static str>,
    pub(crate) description: SharedString,
    pub(crate) why_text: Option<SharedString>,
    pub(crate) pill_state: GetPillState,
    pub(crate) pill_label: SharedString,
}

/// 3-up Featured cover card (`mk4-fc`), faithfully matching upstream Screenshot 1.
pub(crate) fn render_featured_card(
    entry: &MarketEntryView,
    t: Theme,
    on_open: impl Fn(&mut crate::Workbench, &mut gpui::Window, &mut gpui::Context<crate::Workbench>)
    + 'static,
    on_action: impl Fn(&mut crate::Workbench, &mut gpui::Window, &mut gpui::Context<crate::Workbench>)
    + 'static,
    cx: &mut gpui::Context<crate::Workbench>,
) -> Stateful<Div> {
    let accent = tile_accent_color(entry.tile, t);
    let cover_bg = accent.opacity(if t.dark { 0.16 } else { 0.12 });
    let watermark_color = accent.opacity(if t.dark { 0.22 } else { 0.15 });
    let card_bg = t.c("shell-card");

    let cover = div()
        .relative()
        .w_full()
        .h(px(84.))
        .bg(cover_bg)
        .overflow_hidden()
        .child(
            div()
                .absolute()
                .right(px(-10.))
                .top(px(-14.))
                .child(tile_watermark_svg(entry.tile, 108., watermark_color)),
        )
        .when_some(entry.kind_label, |el, kind| {
            el.child(
                row()
                    .absolute()
                    .left(px(14.))
                    .top(px(12.))
                    .h(px(20.))
                    .px(px(8.))
                    .rounded(px(10.))
                    .bg(card_bg.opacity(if t.dark { 0.82 } else { 0.84 }))
                    .text_size(px(11.5))
                    .font_weight(text_medium(kind))
                    .text_color(t.c("text-secondary"))
                    .child(kind),
            )
        });

    let overlapping_tile = div()
        .absolute()
        .left(px(14.))
        .top(px(58.))
        .rounded(px(14.))
        .bg(card_bg)
        .p(px(3.))
        .child(render_market_tile_sized(
            entry.image.as_ref(),
            entry.tile,
            48.,
            t,
        ));

    let action_btn = render_get_pill(
        SharedString::from(format!("{}-act", entry.id)),
        entry.pill_state,
        entry.pill_label.clone(),
        t,
    )
    .on_click(cx.listener(move |this, _, window, cx| on_action(this, window, cx)));

    col()
        .id(entry.id.clone())
        .role(gpui::Role::Button)
        .aria_label(entry.title.clone())
        .relative()
        .flex_1()
        .min_w_0()
        .rounded(px(14.))
        .bg(card_bg)
        .shadow(catalog_card_shadow(t, false))
        .overflow_hidden()
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
        .hover(move |s| s.shadow(catalog_card_shadow(t, true)))
        .on_click(cx.listener(move |this, _, window, cx| on_open(this, window, cx)))
        .child(cover)
        .child(overlapping_tile)
        .child(
            col()
                .flex_1()
                .w_full()
                .pt(px(14.))
                .px(px(16.))
                .pb(px(14.))
                .gap(px(4.))
                .child(
                    row()
                        .w_full()
                        .min_h(px(24.))
                        .justify_end()
                        .child(action_btn),
                )
                .child(
                    div()
                        .mt(px(4.))
                        .truncate()
                        .text_size(px(15.))
                        .line_height(px(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("fill-ink"))
                        .child(entry.title.clone()),
                )
                .when(!entry.publisher.is_empty(), |el| {
                    el.child(render_publisher_inline(&entry.publisher, entry.verified, t))
                })
                .child(
                    div()
                        .mt(px(6.))
                        .mb(px(10.))
                        .min_h(px(38.))
                        .max_h(px(38.))
                        .overflow_hidden()
                        .text_size(px(13.))
                        .line_height(px(19.))
                        .text_color(t.c("text-secondary"))
                        .child(entry.description.clone()),
                )
                .when_some(entry.why_text.clone(), |el, why| {
                    el.child(
                        row()
                            .mt_auto()
                            .pt(px(10.))
                            .gap(px(6.))
                            .border_t_1()
                            .border_color(t.c("border-subtle"))
                            .child(icon("InformationCircleIcon", 13., t.c("shell-faint")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.))
                                    .line_height(px(16.))
                                    .text_color(t.c("shell-muted"))
                                    .child(why),
                            ),
                    )
                }),
        )
}

/// Borderless uniform-height (80px) Discover / Kind row (`mx-drow`), matching Screenshots 1 & 2.
pub(crate) fn render_discover_row(
    entry: &MarketEntryView,
    show_top_divider: bool,
    t: Theme,
    on_open: impl Fn(&mut crate::Workbench, &mut gpui::Window, &mut gpui::Context<crate::Workbench>)
    + 'static,
    on_action: impl Fn(&mut crate::Workbench, &mut gpui::Window, &mut gpui::Context<crate::Workbench>)
    + 'static,
    cx: &mut gpui::Context<crate::Workbench>,
) -> Stateful<Div> {
    let action_btn = render_get_pill(
        SharedString::from(format!("{}-act", entry.id)),
        entry.pill_state,
        entry.pill_label.clone(),
        t,
    )
    .on_click(cx.listener(move |this, _, window, cx| on_action(this, window, cx)));

    row()
        .id(entry.id.clone())
        .role(gpui::Role::Button)
        .aria_label(entry.title.clone())
        .relative()
        .w_full()
        .h(px(80.))
        .px(px(10.))
        .gap(px(14.))
        .rounded(px(11.))
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
        .hover(|s| s.bg(t.c("bg-hover")))
        .on_click(cx.listener(move |this, _, window, cx| on_open(this, window, cx)))
        .when(show_top_divider, |el| {
            el.child(
                div()
                    .absolute()
                    .top_0()
                    .left(px(76.))
                    .right(px(10.))
                    .h(px(1.))
                    .bg(t.c("border-subtle")),
            )
        })
        .child(render_market_tile_sized(
            entry.image.as_ref(),
            entry.tile,
            52.,
            t,
        ))
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .truncate()
                        .text_size(px(14.))
                        .line_height(px(19.))
                        .font_weight(text_medium(&entry.title))
                        .text_color(t.c("fill-ink"))
                        .child(entry.title.clone()),
                )
                .when(!entry.description.is_empty(), |el| {
                    el.child(
                        div()
                            .truncate()
                            .text_size(px(12.5))
                            .line_height(px(17.))
                            .text_color(t.c("text-secondary"))
                            .child(entry.description.clone()),
                    )
                })
                .child(
                    row()
                        .min_w_0()
                        .gap(px(4.))
                        .when(!entry.publisher.is_empty(), |r| {
                            r.child(render_publisher_inline(&entry.publisher, entry.verified, t))
                        })
                        .when(
                            !entry.publisher.is_empty() && entry.kind_label.is_some(),
                            |r| {
                                r.child(
                                    div()
                                        .flex_none()
                                        .text_size(px(12.))
                                        .text_color(t.c("shell-faint"))
                                        .child("·"),
                                )
                            },
                        )
                        .when_some(entry.kind_label, |r, kind| {
                            r.child(
                                div()
                                    .flex_none()
                                    .text_size(px(12.))
                                    .line_height(px(16.))
                                    .text_color(t.c("shell-muted"))
                                    .child(kind),
                            )
                        }),
                ),
        )
        .child(action_btn)
}

/// Arrange rows in 2 columns (24px column gap) when `col_w >= 640`, else 1 column.
pub(crate) fn render_discover_row_columns(rows: Vec<AnyElement>, two_cols: bool) -> Div {
    let cols = if two_cols { 2 } else { 1 };
    let mut grid = col().w_full().mx(px(-10.));
    let mut iter = rows.into_iter();
    loop {
        let mut line = row().w_full().gap(px(24.));
        let mut filled = 0;
        for _ in 0..cols {
            if let Some(el) = iter.next() {
                line = line.child(div().flex_1().min_w_0().child(el));
                filled += 1;
            } else if filled > 0 {
                line = line.child(div().flex_1().min_w_0());
            }
        }
        if filled == 0 {
            break;
        }
        grid = grid.child(line);
    }
    grid
}

/// Arrange 3-up Featured cards (3 cols >= 740, 2 cols >= 500, 1 col below).
pub(crate) fn render_featured_grid(cards: Vec<AnyElement>, col_w: f32) -> Div {
    let cols = if col_w >= 740. {
        3
    } else if col_w >= 500. {
        2
    } else {
        1
    };
    let mut grid = col().w_full().gap(px(14.));
    let mut iter = cards.into_iter();
    loop {
        let mut line = row().w_full().items_stretch().gap(px(14.));
        let mut filled = 0;
        for _ in 0..cols {
            if let Some(el) = iter.next() {
                line = line.child(div().flex_1().min_w_0().flex().child(el));
                filled += 1;
            } else if filled > 0 {
                line = line.child(div().flex_1().min_w_0());
            }
        }
        if filled == 0 {
            break;
        }
        grid = grid.child(line);
    }
    grid
}

/// Discover section heading (`mx-sechead`): Title + optional count / subtitle + optional `查看全部 >`.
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
                        .text_size(px(15.))
                        .line_height(px(20.))
                        .font_weight(text_medium(title))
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

/// `排序 热门 v` sort dropdown trigger (`mx-drop`).
pub(crate) fn render_sort_trigger(
    id: impl Into<ElementId>,
    sort: MarketSort,
    t: Theme,
    on_toggle: impl Fn(&mut crate::Workbench, &mut gpui::Window, &mut gpui::Context<crate::Workbench>)
    + 'static,
    cx: &mut gpui::Context<crate::Workbench>,
) -> Stateful<Div> {
    let sort_prefix = t.tr("Sort", "排序");
    let sort_value = sort.label(t);
    row()
        .id(id.into())
        .role(gpui::Role::Button)
        .aria_label(format!("{sort_prefix} {sort_value}"))
        .flex_none()
        .h(px(28.))
        .pl(px(8.))
        .pr(px(6.))
        .gap(px(4.))
        .rounded(px(7.))
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
        .hover(|s| s.bg(t.c("bg-hover")))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _, window, cx| on_toggle(this, window, cx)))
        .child(
            div()
                .text_size(px(12.5))
                .text_color(t.c("text-secondary"))
                .child(sort_prefix),
        )
        .child(
            div()
                .text_size(px(12.5))
                .font_weight(text_medium(sort_value))
                .text_color(t.c("fill-ink"))
                .child(sort_value),
        )
        .child(icon("ArrowDown01Icon", 13., t.c("text-secondary")))
}

pub(crate) fn render_sort_popover(
    id_prefix: &'static str,
    current: MarketSort,
    right_inset: f32,
    top: f32,
    t: Theme,
    on_pick: impl Fn(&mut crate::Workbench, MarketSort, &mut gpui::Context<crate::Workbench>)
    + Clone
    + 'static,
    cx: &mut gpui::Context<crate::Workbench>,
) -> AnyElement {
    let item = |sort: MarketSort| {
        let selected = current == sort;
        let lbl = sort.label(t);
        let pick = on_pick.clone();
        row()
            .id(gpui::SharedString::from(format!(
                "{id_prefix}-sort-{sort:?}"
            )))
            .role(gpui::Role::MenuItem)
            .aria_label(lbl)
            .w_full()
            .h(px(30.))
            .px(px(10.))
            .justify_between()
            .rounded(px(7.))
            .cursor_pointer()
            .when(selected, |el| {
                el.bg(t.c("shell-select")).text_color(t.c("fill-ink"))
            })
            .when(!selected, |el| {
                el.text_color(t.c("text-primary"))
                    .hover(|s| s.bg(t.c("bg-hover")))
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| pick(this, sort, cx)))
            .child(
                div()
                    .text_size(px(13.))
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

    col()
        .id(SharedString::from(format!("{id_prefix}-sort-popover")))
        .occlude()
        .absolute()
        .right(px(right_inset))
        .top(px(top))
        .w(px(148.))
        .p(px(5.))
        .rounded(px(11.))
        .bg(t.c("bg-raised"))
        .border_1()
        .border_color(t.c("border-default"))
        .shadow(float_shadow(t))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(item(MarketSort::Popular))
        .when(id_prefix == "live-mkt", |d| {
            d.child(item(MarketSort::Recent))
                .child(item(MarketSort::Official))
        })
        .child(item(MarketSort::Az))
        .into_any_element()
}

/// Filter chip (`mx-fchip`) used on Skills (scenario chips), MCP (category chips), Appearance (mode chips).
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_filter_chip(
    id: impl Into<ElementId>,
    label: &'static str,
    count: Option<usize>,
    swatch: Option<Hsla>,
    selected: bool,
    t: Theme,
    on_click: impl Fn(&mut crate::Workbench, &mut gpui::Context<crate::Workbench>) + 'static,
    cx: &mut gpui::Context<crate::Workbench>,
) -> Stateful<Div> {
    row()
        .id(id.into())
        .role(gpui::Role::Button)
        .aria_label(label)
        .flex_none()
        .h(px(28.))
        .px(px(11.))
        .gap(px(6.))
        .rounded(px(14.))
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
        .when(selected, |el| {
            el.bg(t.c("primary-from"))
                .text_color(t.c("primary-foreground"))
                .font_weight(text_medium(label))
        })
        .when(!selected, |el| {
            el.border_1()
                .border_color(t.c("border-default"))
                .text_color(t.c("text-primary"))
                .hover(|s| s.bg(t.c("bg-hover")))
        })
        .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
        .when_some(swatch, |el, color| {
            el.child(div().w(px(7.)).h(px(7.)).rounded_full().bg(color))
        })
        .child(div().text_size(px(12.5)).child(label))
        .when_some(count, |el, n| {
            el.child(
                div()
                    .text_size(px(11.5))
                    .opacity(if selected { 0.78 } else { 0.62 })
                    .child(n.to_string()),
            )
        })
}

/// Mini 30×30 theme swatch tile (`mk4-theme-tile`) for the Appearance Overview card stack (Screenshot 3).
pub(crate) fn render_theme_stack_tile(
    side_bg: Hsla,
    app_bg: Hsla,
    accent: Hsla,
    t: Theme,
) -> AnyElement {
    row()
        .flex_none()
        .w(px(30.))
        .h(px(30.))
        .rounded(px(9.))
        .overflow_hidden()
        .bg(app_bg)
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(div().w(px(10.)).h_full().bg(side_bg))
        .child(
            row()
                .flex_1()
                .h_full()
                .items_center()
                .justify_center()
                .child(div().w(px(7.)).h(px(7.)).rounded_full().bg(accent)),
        )
        .into_any_element()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KindOverviewStatusTone {
    Ok,
    Warn,
    Update,
    Muted,
}

/// Overview summary card (`mk4-kc`), matching Screenshot 3 (`插件 2 >`, `MCP 服务器 2 >`, etc.).
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_kind_overview_card(
    id: impl Into<ElementId>,
    icon_name: &'static str,
    title: &'static str,
    count: usize,
    tiles: Vec<AnyElement>,
    more_count: usize,
    status_text: SharedString,
    status_tone: KindOverviewStatusTone,
    t: Theme,
    on_open: impl Fn(&mut crate::Workbench, &mut gpui::Context<crate::Workbench>) + 'static,
    cx: &mut gpui::Context<crate::Workbench>,
) -> Stateful<Div> {
    let card_bg = t.c("shell-card");
    let has_tiles = !tiles.is_empty();
    let stack = row()
        .items_center()
        .min_h(px(30.))
        .children(tiles.into_iter().enumerate().map(|(i, tile)| {
            div()
                .flex_none()
                .when(i > 0, |el| el.ml(px(-5.)))
                .rounded(px(10.))
                .bg(card_bg)
                .p(px(2.))
                .child(tile)
        }))
        .when(more_count > 0, |el| {
            el.child(
                row()
                    .flex_none()
                    .ml(px(-4.))
                    .h(px(30.))
                    .min_w(px(30.))
                    .px(px(7.))
                    .justify_center()
                    .rounded(px(9.))
                    .bg(t.c("bg-subtle"))
                    .border_2()
                    .border_color(card_bg)
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-secondary"))
                    .child(format!("+{more_count}")),
            )
        });

    let status_row = match status_tone {
        KindOverviewStatusTone::Ok => row()
            .gap(px(6.))
            .child(div().w(px(6.)).h(px(6.)).rounded_full().bg(t.c("success")))
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(17.))
                    .text_color(t.c("shell-muted"))
                    .child(status_text),
            ),
        KindOverviewStatusTone::Warn => row()
            .gap(px(5.))
            .child(icon("Alert02Icon", 13., t.c("attention")))
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(17.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("attention"))
                    .child(status_text),
            ),
        KindOverviewStatusTone::Update => row()
            .gap(px(6.))
            .child(
                div()
                    .w(px(6.))
                    .h(px(6.))
                    .rounded_full()
                    .bg(t.c("control-on")),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(17.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("control-on"))
                    .child(status_text),
            ),
        KindOverviewStatusTone::Muted => row().child(
            div()
                .text_size(px(12.5))
                .line_height(px(17.))
                .text_color(t.c("shell-muted"))
                .child(status_text),
        ),
    };

    col()
        .id(id.into())
        .role(gpui::Role::Button)
        .aria_label(title)
        .flex_1()
        .min_w_0()
        .min_h(px(116.))
        .pt(px(13.))
        .px(px(14.))
        .pb(px(14.))
        .gap(px(12.))
        .rounded(px(12.))
        .bg(card_bg)
        .shadow(catalog_card_shadow(t, false))
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
        .hover(move |s| s.shadow(catalog_card_shadow(t, true)))
        .on_click(cx.listener(move |this, _, _, cx| on_open(this, cx)))
        .child(
            row()
                .w_full()
                .gap(px(7.))
                .child(icon(icon_name, 16., t.c("shell-muted")))
                .child(
                    div()
                        .text_size(px(13.5))
                        .line_height(px(18.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("fill-ink"))
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.c("shell-faint"))
                        .child(count.to_string()),
                )
                .child(
                    div()
                        .ml_auto()
                        .child(icon("ArrowRight01Icon", 15., t.c("shell-faint"))),
                ),
        )
        .when(has_tiles, |el| el.child(stack))
        .child(div().mt_auto().child(status_row))
}

/// Dashed 6th Overview card: "In your agents" (`在你的智能体中 N`), matching Screenshot 3.
pub(crate) fn render_import_overview_card(
    id: impl Into<ElementId>,
    count: usize,
    agent_marks: &[&'static str],
    summary: SharedString,
    t: Theme,
    on_review: impl Fn(&mut crate::Workbench, &mut gpui::Context<crate::Workbench>) + 'static,
    cx: &mut gpui::Context<crate::Workbench>,
) -> Div {
    let title = t.tr("In your agents", "在你的智能体中");
    col()
        .flex_1()
        .min_w_0()
        .min_h(px(116.))
        .pt(px(13.))
        .px(px(14.))
        .pb(px(14.))
        .gap(px(10.))
        .rounded(px(12.))
        .border_1()
        .border_dashed()
        .border_color(t.c("border-strong"))
        .child(
            row()
                .w_full()
                .gap(px(7.))
                .child(icon("FileImportIcon", 16., t.c("shell-muted")))
                .child(
                    div()
                        .text_size(px(13.5))
                        .line_height(px(18.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("fill-ink"))
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.c("shell-faint"))
                        .child(count.to_string()),
                ),
        )
        .child(
            row()
                .items_start()
                .gap(px(8.))
                .when(!agent_marks.is_empty(), |el| {
                    el.child(
                        row().flex_none().pt(px(1.)).gap(px(3.)).children(
                            agent_marks
                                .iter()
                                .take(3)
                                .map(|&m| icon(m, 15., t.c("shell-ink"))),
                        ),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(12.5))
                        .line_height(px(17.))
                        .text_color(t.c("text-secondary"))
                        .child(summary),
                ),
        )
        .child(
            row().mt_auto().child(
                button_base(
                    id,
                    t.tr("Review and import", "查看并导入"),
                    None,
                    BtnVariant::Secondary,
                    BtnSize::Xs,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| on_review(this, cx))),
            ),
        )
}

/// Arrange Overview kind cards in a 3-column grid (2 cols below 700, 1 col below 460).
pub(crate) fn render_overview_cards_grid(cards: Vec<AnyElement>, col_w: f32) -> Div {
    let cols = if col_w >= 700. {
        3
    } else if col_w >= 460. {
        2
    } else {
        1
    };
    let mut grid = col().w_full().gap(px(12.));
    let mut iter = cards.into_iter();
    loop {
        let mut line = row().w_full().items_stretch().gap(px(12.));
        let mut filled = 0;
        for _ in 0..cols {
            if let Some(el) = iter.next() {
                line = line.child(div().flex_1().min_w_0().flex().child(el));
                filled += 1;
            } else if filled > 0 {
                line = line.child(div().flex_1().min_w_0());
            }
        }
        if filled == 0 {
            break;
        }
        grid = grid.child(line);
    }
    grid
}

/// Top-right `待处理` ("Needs you") button in Installed page header (Screenshot 3).
pub(crate) fn render_needs_inbox_button(
    id: impl Into<ElementId>,
    count: usize,
    open: bool,
    t: Theme,
    on_click: impl Fn(&mut crate::Workbench, &mut gpui::Context<crate::Workbench>) + 'static,
    cx: &mut gpui::Context<crate::Workbench>,
) -> Stateful<Div> {
    let label = t.tr("Needs you", "待处理");
    let attention = count > 0;
    row()
        .id(id.into())
        .role(gpui::Role::Button)
        .aria_label(label)
        .flex_none()
        .h(px(30.))
        .px(px(9.))
        .gap(px(6.))
        .rounded(px(8.))
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
        .when(attention, |el| {
            el.bg(t.c("attention-dot").opacity(if open { 0.18 } else { 0.11 }))
                .text_color(t.c("attention"))
                .font_weight(text_medium(label))
                .hover(|s| s.bg(t.c("attention-dot").opacity(0.18)))
        })
        .when(!attention, |el| {
            el.when(open, |e| e.bg(t.c("bg-selected")))
                .text_color(t.c("text-primary"))
                .hover(|s| s.bg(t.c("bg-selected")))
        })
        .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
        .child(icon(
            "InboxIcon",
            15.,
            if attention {
                t.c("attention")
            } else {
                t.c("shell-muted")
            },
        ))
        .child(div().text_size(px(t.ui)).child(label))
        .when(count > 0, |el| {
            el.child(
                row()
                    .min_w(px(18.))
                    .h(px(18.))
                    .px(px(5.))
                    .justify_center()
                    .rounded(px(999.))
                    .bg(t.c("attention-dot"))
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("on-fill"))
                    .child(count.to_string()),
            )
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

/// Right-side floating `待处理` ("Needs you") drawer (`mk-ib-drawer`) with scrim.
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
