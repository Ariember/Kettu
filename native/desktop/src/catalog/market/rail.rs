//! Persistent Marketplace section rail (`mk4-rail`), responsive width modes
//! (wide 224 px, compact 56 px icon rail, <900 px overlay drawer), search box,
//! and `+` Add popover menu. Mirrors Settings navigation and upstream `market-rail.tsx`.

use gpui::prelude::*;
use gpui::{
    AnyElement, Div, ElementId, Entity, Focusable, FontWeight, MouseButton, Stateful, Window, div,
    px,
};
use gpui_component::input::{Input, InputState};

use super::components::WindowAction;
use crate::catalog::widgets::{float_shadow, kettu_fox_icon, text_medium};
use crate::catalog::{MarketKindFilter, MarketSpace};
use crate::settings::controls;
use crate::ui::{SCROLLBAR_WIDTH, Theme, col, icon, row};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RailMode {
    Wide,
    Compact,
    Hidden,
}

impl RailMode {
    pub(crate) fn for_width(width: f32) -> Self {
        if width >= 1180. {
            Self::Wide
        } else if width >= 860. {
            Self::Compact
        } else {
            Self::Hidden
        }
    }

    pub(crate) fn rail_width(self) -> f32 {
        match self {
            Self::Wide => 224.,
            Self::Compact => 56.,
            Self::Hidden => 0.,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RailNavTarget {
    Discover,
    Plugins,
    Skills,
    Mcp,
    Workflows,
    Themes,
    Installed,
    Updates,
    Builtin,
    Published,
    Publish,
}

impl RailNavTarget {
    pub(crate) fn is_selected(
        self,
        space: MarketSpace,
        discover_kind: MarketKindFilter,
        searching: bool,
    ) -> bool {
        if searching {
            return false;
        }
        match self {
            Self::Discover => {
                space == MarketSpace::Discover && discover_kind == MarketKindFilter::All
            }
            Self::Plugins => {
                space == MarketSpace::Discover && discover_kind == MarketKindFilter::Plugins
            }
            Self::Skills => {
                space == MarketSpace::Discover && discover_kind == MarketKindFilter::Skills
            }
            Self::Mcp => space == MarketSpace::Discover && discover_kind == MarketKindFilter::Mcp,
            Self::Workflows => {
                space == MarketSpace::Discover && discover_kind == MarketKindFilter::Workflows
            }
            Self::Themes => {
                space == MarketSpace::Discover && discover_kind == MarketKindFilter::Themes
            }
            Self::Installed => space == MarketSpace::Installed,
            Self::Updates => space == MarketSpace::Updates,
            Self::Builtin => space == MarketSpace::Builtin,
            Self::Published => space == MarketSpace::You,
            Self::Publish => false,
        }
    }

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Discover => t.tr("Discover", "发现"),
            Self::Plugins => t.tr("Plugins", "插件"),
            Self::Skills => t.tr("Skills", "技能"),
            Self::Mcp => t.tr("MCP servers", "MCP 服务器"),
            Self::Workflows => t.tr("Workflows", "工作流"),
            Self::Themes => t.tr("Appearance", "外观"),
            Self::Installed => t.tr("Installed", "已安装"),
            Self::Updates => t.tr("Updates", "更新"),
            Self::Builtin => t.tr("Built into Kettu", "Kettu 内置能力"),
            Self::Published => t.tr("Your listings", "你发布的内容"),
            Self::Publish => t.tr("Publish", "发布"),
        }
    }

    pub(crate) fn icon_name(self) -> Option<&'static str> {
        match self {
            Self::Discover => Some("Compass01Icon"),
            Self::Plugins => Some("PuzzleIcon"),
            Self::Skills => Some("SparklesIcon"),
            Self::Mcp => Some("PlugSocketIcon"),
            Self::Workflows => Some("WorkflowSquare03Icon"),
            Self::Themes => Some("PaintBoardIcon"),
            Self::Installed => Some("PackageIcon"),
            Self::Updates => Some("ArrowReloadHorizontalIcon"),
            Self::Builtin => None,
            Self::Published => Some("Store01Icon"),
            Self::Publish => Some("Upload04Icon"),
        }
    }

    pub(crate) fn element_id(self, prefix: &'static str) -> gpui::SharedString {
        let suffix = match self {
            Self::Discover => "discover",
            Self::Plugins => "plugins",
            Self::Skills => "skills",
            Self::Mcp => "mcp",
            Self::Workflows => "workflows",
            Self::Themes => "themes",
            Self::Installed => "installed",
            Self::Updates => "updates",
            Self::Builtin => "builtin",
            Self::Published => "published",
            Self::Publish => "publish",
        };
        gpui::SharedString::from(format!("{prefix}-rail-{suffix}"))
    }
}

pub(crate) const BROWSE_TARGETS: [RailNavTarget; 6] = [
    RailNavTarget::Discover,
    RailNavTarget::Plugins,
    RailNavTarget::Skills,
    RailNavTarget::Mcp,
    RailNavTarget::Workflows,
    RailNavTarget::Themes,
];

pub(crate) const LIBRARY_TARGETS: [RailNavTarget; 3] = [
    RailNavTarget::Installed,
    RailNavTarget::Updates,
    RailNavTarget::Builtin,
];

pub(crate) const PUBLISHING_TARGETS: [RailNavTarget; 2] =
    [RailNavTarget::Published, RailNavTarget::Publish];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AddMenuAction {
    Github,
    Local,
    Mcp,
    ImportAgents,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct RailCounts {
    pub(crate) installed_total: usize,
    pub(crate) installed_needs: usize,
    pub(crate) updates_ready: usize,
    pub(crate) import_count: usize,
    pub(crate) show_publishing: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct MarketLayout {
    pub(crate) pane: f32,
    pub(crate) top: f32,
    pub(crate) bottom: f32,
    column: f32,
}

impl MarketLayout {
    pub(super) fn new(width: f32, rail: RailMode) -> Self {
        let pane = (width - rail.rail_width()).max(1.);
        let available = (pane - SCROLLBAR_WIDTH).max(1.);
        let (sides, top, bottom) = if available <= 600. {
            (40., 24., 56.)
        } else {
            (88., 30., 72.)
        };
        Self {
            pane,
            top,
            bottom,
            column: (available - sides).clamp(1., 888.),
        }
    }

    pub(crate) fn width(self, list: bool) -> f32 {
        if list {
            self.column.min(760.)
        } else {
            self.column
        }
    }
}

pub(crate) fn render_rail_toggle_button(
    id: impl Into<ElementId>,
    t: Theme,
    on_click: impl Fn(&mut crate::Workbench, &mut Window, &mut gpui::Context<crate::Workbench>)
    + 'static,
    cx: &mut gpui::Context<crate::Workbench>,
) -> Stateful<Div> {
    row()
        .id(id.into())
        .role(gpui::Role::Button)
        .aria_label(t.tr("Open marketplace sections", "打开市场导航"))
        .flex_none()
        .w(px(28.))
        .h(px(28.))
        .justify_center()
        .rounded(px(7.))
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
        .hover(|s| s.bg(t.c("bg-hover")))
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        .child(icon("Menu01Icon", 16., t.c("shell-muted")))
}

pub(crate) fn render_rail_search_box(
    id_prefix: &'static str,
    input: &Entity<InputState>,
    query: &str,
    show_shortcut: bool,
    window: &Window,
    t: Theme,
    cx: &mut gpui::Context<crate::Workbench>,
) -> Div {
    let focus_handle = input.read(cx).focus_handle(cx);
    let focused = focus_handle.is_focused(window);
    let filled = !query.trim().is_empty();
    let clear_input = input.clone();
    let hint = if cfg!(target_os = "macos") {
        "⌘F"
    } else {
        "Ctrl+F"
    };

    row()
        .h(px(32.))
        .pl(px(10.))
        .pr(px(8.))
        .gap(px(8.))
        .rounded(px(9.))
        .bg(t.c("shell-card"))
        .shadow(controls::card_shadows(t, focused || filled))
        .cursor_text()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |_, _, window, cx| {
                if !focus_handle.is_focused(window) {
                    focus_handle.focus(window, cx);
                }
                window.prevent_default();
                cx.notify();
            }),
        )
        .child(icon("Search01Icon", 14., t.c("shell-muted")))
        .child(
            div().flex_1().min_w_0().child(
                Input::new(input)
                    .appearance(false)
                    .bordered(false)
                    .focus_bordered(false)
                    .px_0()
                    .py_0()
                    .w_full()
                    .text_size(px(t.ui))
                    .text_color(t.c("shell-ink")),
            ),
        )
        .when(query.is_empty() && show_shortcut, |el| {
            el.child(
                div()
                    .flex_shrink_0()
                    .text_size(px(11.5))
                    .text_color(t.c("shell-faint"))
                    .child(hint),
            )
        })
        .when(!query.is_empty(), |el| {
            el.child(
                row()
                    .id(gpui::SharedString::from(format!(
                        "{id_prefix}-search-clear"
                    )))
                    .role(gpui::Role::Button)
                    .aria_label(t.tr("Clear search", "清除搜索"))
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                    .cursor_pointer()
                    .w(px(18.))
                    .h(px(18.))
                    .justify_center()
                    .rounded(px(99.))
                    .bg(t.c("shell-chip"))
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |_, _, window, cx| {
                        clear_input.update(cx, |state, cx| {
                            state.clean(window, cx);
                            state.focus(window, cx);
                        });
                        cx.notify();
                    }))
                    .child(icon("Cancel01Icon", 10., t.c("shell-muted"))),
            )
        })
}

pub(crate) fn render_add_menu_popover(
    id_prefix: &'static str,
    left: f32,
    top: f32,
    import_count: usize,
    t: Theme,
    on_action: impl Fn(
        &mut crate::Workbench,
        AddMenuAction,
        &mut Window,
        &mut gpui::Context<crate::Workbench>,
    ) + Clone
    + 'static,
    cx: &mut gpui::Context<crate::Workbench>,
) -> AnyElement {
    let menu_item = |suffix: &'static str,
                     action: AddMenuAction,
                     ic: &'static str,
                     title: &'static str,
                     desc: Option<&'static str>,
                     badge: Option<String>| {
        let handler = on_action.clone();
        row()
            .id(gpui::SharedString::from(format!(
                "{id_prefix}-add-{suffix}"
            )))
            .role(gpui::Role::MenuItem)
            .aria_label(title)
            .w_full()
            .min_h(px(30.))
            .px(px(9.))
            .py(px(if desc.is_some() { 7. } else { 5. }))
            .gap(px(9.))
            .when(desc.is_some(), |el| el.items_start())
            .rounded(px(7.))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .hover(|s| s.bg(t.c("bg-hover")))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                handler(this, action, window, cx);
            }))
            .child(
                div()
                    .pt(px(if desc.is_some() { 1. } else { 0. }))
                    .flex_none()
                    .child(icon(ic, 16., t.c("text-secondary"))),
            )
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .line_height(px(18.))
                            .font_weight(text_medium(title))
                            .text_color(t.c("fill-ink"))
                            .child(title),
                    )
                    .when_some(desc, |el, d| {
                        el.child(
                            div()
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .text_color(t.c("shell-muted"))
                                .child(d),
                        )
                    }),
            )
            .when_some(badge, |el, b| {
                el.child(
                    div()
                        .pl(px(12.))
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(t.c("shell-muted"))
                        .child(b),
                )
            })
    };

    let import_badge = (import_count > 0).then(|| {
        if t.zh {
            format!("发现 {import_count} 项")
        } else {
            format!("{import_count} found")
        }
    });

    col()
        .id(gpui::SharedString::from(format!("{id_prefix}-add-popover")))
        .occlude()
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(276.))
        .p(px(5.))
        .rounded(px(12.))
        .bg(t.c("bg-raised"))
        .border_1()
        .border_color(t.c("border-default"))
        .shadow(float_shadow(t))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(menu_item(
            "github",
            AddMenuAction::Github,
            "Github01Icon",
            t.tr("From GitHub", "从 GitHub 添加"),
            Some(t.tr(
                "A plugin, skill, or workflow repo",
                "插件、技能或工作流仓库",
            )),
            None,
        ))
        .child(menu_item(
            "local",
            AddMenuAction::Local,
            "Folder01Icon",
            t.tr("From a local folder or file", "从本机文件夹或文件添加"),
            Some(t.tr(
                "Load a local plugin, skill, or workflow",
                "加载本机插件、技能或工作流",
            )),
            None,
        ))
        .child(menu_item(
            "mcp",
            AddMenuAction::Mcp,
            "PlugSocketIcon",
            t.tr("Add MCP server", "添加 MCP 服务器"),
            Some(t.tr(
                "Paste a command, URL, or JSON config",
                "粘贴命令、URL 或 JSON 配置",
            )),
            None,
        ))
        .child(div().w_full().h(px(1.)).my(px(5.)).bg(t.c("border-subtle")))
        .child(menu_item(
            "import",
            AddMenuAction::ImportAgents,
            "FileImportIcon",
            t.tr("Import from your agents", "从你的智能体导入"),
            None,
            import_badge,
        ))
        .into_any_element()
}

pub(crate) struct MarketRailRenderArgs<'a> {
    pub(crate) id_prefix: &'static str,
    pub(crate) compact: bool,
    pub(crate) overlay: bool,
    pub(crate) space: MarketSpace,
    pub(crate) discover_kind: MarketKindFilter,
    pub(crate) searching: bool,
    pub(crate) query: &'a str,
    pub(crate) search_input: Option<&'a Entity<InputState>>,
    pub(crate) add_menu_open: bool,
    pub(crate) counts: RailCounts,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_market_rail(
    args: MarketRailRenderArgs<'_>,
    window: &Window,
    t: Theme,
    on_select: impl Fn(
        &mut crate::Workbench,
        RailNavTarget,
        &mut Window,
        &mut gpui::Context<crate::Workbench>,
    ) + Clone
    + 'static,
    on_toggle_add: impl Fn(&mut crate::Workbench, &mut Window, &mut gpui::Context<crate::Workbench>)
    + 'static,
    on_close_overlay: Option<WindowAction>,
    cx: &mut gpui::Context<crate::Workbench>,
) -> Div {
    let rail_w = if args.compact { 56. } else { 224. };
    let render_row = |target: RailNavTarget| -> Stateful<Div> {
        let selected = target.is_selected(args.space, args.discover_kind, args.searching);
        let label = target.label(t);
        let click = on_select.clone();

        let (badge, badge_tone, muted_count): (Option<usize>, Option<&'static str>, Option<usize>) =
            match target {
                RailNavTarget::Installed => {
                    if args.counts.installed_needs > 0 {
                        (Some(args.counts.installed_needs), Some("attention"), None)
                    } else if args.counts.installed_total > 0 {
                        (None, None, Some(args.counts.installed_total))
                    } else {
                        (None, None, None)
                    }
                }
                RailNavTarget::Updates if args.counts.updates_ready > 0 => {
                    (Some(args.counts.updates_ready), Some("info"), None)
                }
                _ => (None, None, None),
            };

        let icon_color = if selected {
            t.c("shell-ink")
        } else {
            t.c("shell-muted")
        };

        let icon_el: AnyElement = if let Some(ic) = target.icon_name() {
            icon(ic, 15., icon_color).into_any_element()
        } else {
            kettu_fox_icon(16.).into_any_element()
        };

        let mut item = row()
            .id(target.element_id(args.id_prefix))
            .role(gpui::Role::Button)
            .aria_label(label)
            .flex_none()
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
            .rounded(px(8.))
            .when(selected, |el| el.bg(t.c("shell-select")))
            .when(!selected, |el| el.hover(|s| s.bg(t.c("shell-hover"))))
            .on_click(cx.listener(move |this, _, window, cx| {
                click(this, target, window, cx);
            }));

        if args.compact {
            item = item
                .relative()
                .w(px(38.))
                .h(px(34.))
                .justify_center()
                .child(icon_el)
                .when_some(badge, |el, count| {
                    let (bg, fg) = if badge_tone == Some("attention") {
                        (t.c("attention-dot").opacity(0.18), t.c("attention"))
                    } else {
                        (t.c("control-on-tint"), t.c("control-on"))
                    };
                    el.child(
                        row()
                            .absolute()
                            .top(px(2.))
                            .right(px(1.))
                            .min_w(px(15.))
                            .h(px(15.))
                            .px(px(3.))
                            .justify_center()
                            .rounded(px(999.))
                            .bg(bg)
                            .text_size(px(10.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(fg)
                            .child(count.to_string()),
                    )
                });
        } else {
            item = item
                .w_full()
                .h(px(30.))
                .px(px(8.))
                .gap(px(8.))
                .child(icon_el)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(t.ui))
                        .line_height(px(20.))
                        .font_weight(if selected {
                            text_medium(label)
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if selected {
                            t.c("shell-ink")
                        } else {
                            t.c("shell-row")
                        })
                        .child(label),
                )
                .when_some(badge, |el, count| {
                    let (bg, fg) = if badge_tone == Some("attention") {
                        (t.c("attention-dot").opacity(0.16), t.c("attention"))
                    } else {
                        (t.c("control-on-tint"), t.c("control-on"))
                    };
                    el.child(
                        row()
                            .flex_none()
                            .min_w(px(18.))
                            .h(px(18.))
                            .px(px(5.))
                            .justify_center()
                            .rounded(px(999.))
                            .bg(bg)
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(fg)
                            .child(count.to_string()),
                    )
                })
                .when_some(muted_count, |el, count| {
                    el.child(
                        div()
                            .flex_none()
                            .mr(px(4.))
                            .text_size(px(12.))
                            .text_color(t.c("shell-faint"))
                            .child(count.to_string()),
                    )
                });
        }

        item
    };

    let add_btn = row()
        .id(gpui::SharedString::from(format!(
            "{}-rail-add",
            args.id_prefix
        )))
        .role(gpui::Role::Button)
        .aria_label(t.tr("Add", "添加"))
        .flex_none()
        .w(px(if args.compact { 38. } else { 26. }))
        .h(px(if args.compact { 34. } else { 26. }))
        .justify_center()
        .rounded(px(if args.compact { 8. } else { 7. }))
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
        .when(args.add_menu_open, |el| el.bg(t.c("shell-select")))
        .when(!args.add_menu_open, |el| {
            el.hover(|s| s.bg(t.c("shell-hover")))
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _, window, cx| on_toggle_add(this, window, cx)))
        .child(icon(
            "PlusSignIcon",
            if args.compact { 17. } else { 15. },
            if args.add_menu_open {
                t.c("shell-ink")
            } else {
                t.c("shell-muted")
            },
        ));

    let mut groups = col()
        .w_full()
        .when(args.compact, |el| el.items_center())
        .child(
            col()
                .w_full()
                .gap(px(1.))
                .when(args.compact, |el| el.items_center())
                .children(BROWSE_TARGETS.into_iter().map(render_row)),
        )
        .child(
            div()
                .w_full()
                .h(px(0.5))
                .my(px(6.))
                .bg(t.c("border-subtle")),
        )
        .child(
            col()
                .w_full()
                .gap(px(1.))
                .when(args.compact, |el| el.items_center())
                .children(LIBRARY_TARGETS.into_iter().map(render_row)),
        );

    if args.counts.show_publishing {
        groups = groups
            .child(
                div()
                    .w_full()
                    .h(px(0.5))
                    .my(px(6.))
                    .bg(t.c("border-subtle")),
            )
            .child(
                col()
                    .w_full()
                    .gap(px(1.))
                    .when(args.compact, |el| el.items_center())
                    .children(PUBLISHING_TARGETS.into_iter().map(render_row)),
            );
    }

    let bg = if args.overlay {
        t.c("bg-sidebar")
    } else {
        t.c("shell-frame")
    };

    let mut rail = col()
        .relative()
        .flex_none()
        .w(px(rail_w))
        .h_full()
        .bg(bg)
        .border_r(px(0.5))
        .border_color(t.c("border-subtle"))
        .when(args.compact, |el| {
            el.pt(px(14.)).pb(px(12.)).px(px(8.)).items_center()
        })
        .when(!args.compact, |el| {
            el.pt(px(16.)).pb(px(12.)).pl(px(12.)).pr(px(10.))
        });

    if args.compact {
        let search_btn = row()
            .id(gpui::SharedString::from(format!(
                "{}-compact-search",
                args.id_prefix
            )))
            .role(gpui::Role::Button)
            .aria_label(t.tr("Search the Marketplace", "搜索市场"))
            .flex_none()
            .w(px(38.))
            .h(px(34.))
            .mb(px(8.))
            .justify_center()
            .rounded(px(8.))
            .bg(t.c("shell-card"))
            .shadow(controls::card_shadows(t, args.searching))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .hover(|s| s.bg(t.c("bg-hover")))
            .on_click(cx.listener(|this, _, window, cx| {
                this.focus_marketplace_search(window, cx);
            }))
            .child(icon("Search01Icon", 16., t.c("shell-muted")));

        rail = rail
            .child(div().mb(px(8.)).child(add_btn))
            .child(search_btn);
    } else {
        let head = row()
            .w_full()
            .pl(px(6.))
            .pt(px(2.))
            .pb(px(12.))
            .gap(px(4.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(14.))
                    .line_height(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("shell-ink"))
                    .child(t.tr("Marketplace", "市场")),
            )
            .child(add_btn)
            .when_some(on_close_overlay, |el, close| {
                el.child(
                    row()
                        .id(gpui::SharedString::from(format!(
                            "{}-rail-close",
                            args.id_prefix
                        )))
                        .role(gpui::Role::Button)
                        .aria_label(t.tr("Close navigation", "关闭导航"))
                        .w(px(26.))
                        .h(px(26.))
                        .justify_center()
                        .rounded(px(7.))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("shell-hover")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            close(this, window, cx);
                        }))
                        .child(icon("Cancel01Icon", 15., t.c("shell-muted"))),
                )
            });

        rail = rail.child(head).when_some(args.search_input, |el, inp| {
            el.child(div().w_full().mb(px(10.)).child(render_rail_search_box(
                args.id_prefix,
                inp,
                args.query,
                !args.overlay,
                window,
                t,
                cx,
            )))
        });
    }

    rail.child(
        div()
            .id(gpui::SharedString::from(format!(
                "{}-rail-list",
                args.id_prefix
            )))
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .child(groups),
    )
}
