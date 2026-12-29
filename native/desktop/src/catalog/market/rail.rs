//! Shared Marketplace navigation and responsive page geometry.

use gpui::prelude::*;
use gpui::{
    AnyElement, Div, Entity, Focusable, FontWeight, MouseButton, Window, WindowControlArea, div, px,
};
use gpui_component::input::{Input, InputState};
use gpui_component::tooltip::Tooltip;

use crate::Workbench;
use crate::catalog::widgets::{float_shadow, text_medium};
use crate::catalog::{MarketKindFilter, MarketSpace, MarketSubView};
use crate::settings::DEFAULT_UI_SIZE;
use crate::ui::{SCROLLBAR_WIDTH, Theme, col, icon, row, test_target};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RailMode {
    Wide,
    Compact,
}

impl RailMode {
    pub(crate) fn for_width(width: f32, zh: bool) -> Self {
        if width > if zh { 900. } else { 940. } {
            Self::Wide
        } else {
            Self::Compact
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
    Installed,
    Updates,
    Builtin,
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
            return discover_kind != MarketKindFilter::All && self == Self::for_kind(discover_kind);
        }
        match space {
            MarketSpace::Discover => self == Self::for_kind(discover_kind),
            MarketSpace::Installed | MarketSpace::Updates | MarketSpace::Builtin => {
                self == Self::Installed
            }
            MarketSpace::You => self == Self::Publish,
        }
    }

    pub(super) fn for_kind(kind: MarketKindFilter) -> Self {
        match kind {
            MarketKindFilter::All => Self::Discover,
            MarketKindFilter::Plugins => Self::Plugins,
            MarketKindFilter::Skills => Self::Skills,
            MarketKindFilter::Mcp => Self::Mcp,
            MarketKindFilter::Workflows => Self::Workflows,
        }
    }

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Discover => t.tr("Discover", "发现"),
            Self::Plugins => t.tr("Plugins", "插件"),
            Self::Skills => t.tr("Skills", "技能"),
            Self::Mcp => t.tr("MCP servers", "MCP 服务器"),
            Self::Workflows => t.tr("Workflows", "工作流"),
            Self::Installed => t.tr("Installed", "已安装"),
            Self::Updates => t.tr("Updates", "更新"),
            Self::Builtin => t.tr("Built in", "Kettu 内置"),
            Self::Publish => t.tr("Publish", "发布"),
        }
    }

    pub(crate) fn icon_name(self) -> &'static str {
        match self {
            Self::Discover => "DiscoverCircleIcon",
            Self::Plugins => "PuzzleIcon",
            Self::Skills => "SparklesIcon",
            Self::Mcp => "PlugSocketIcon",
            Self::Workflows => "WorkflowSquare03Icon",
            Self::Installed => "PackageIcon",
            Self::Updates => "ArrowReloadHorizontalIcon",
            Self::Builtin => "PlugSocketIcon",
            Self::Publish => "Upload04Icon",
        }
    }

    fn anchor(self) -> bool {
        matches!(self, Self::Discover | Self::Installed | Self::Publish)
    }

    pub(super) fn icon_only(self, room: f32, zh: bool) -> bool {
        match self {
            Self::Discover => !zh && room <= 740.,
            Self::Installed | Self::Publish => room <= if zh { 620. } else { 1080. },
            _ => false,
        }
    }

    fn test_id(self) -> &'static str {
        match self {
            Self::Discover => "market-discover",
            Self::Plugins => "market-plugins",
            Self::Skills => "market-skills",
            Self::Mcp => "market-mcp",
            Self::Workflows => "market-workflows",
            Self::Installed => "market-installed",
            Self::Updates => "market-updates",
            Self::Builtin => "market-builtin",
            Self::Publish => "market-publish",
        }
    }

    pub(crate) fn element_id(self, prefix: &'static str) -> gpui::SharedString {
        gpui::SharedString::from(format!("{prefix}-{}", self.test_id()))
    }
}

pub(super) const KIND_FILTERS: [MarketKindFilter; 4] = [
    MarketKindFilter::Mcp,
    MarketKindFilter::Skills,
    MarketKindFilter::Workflows,
    MarketKindFilter::Plugins,
];

pub(crate) const BROWSE_TARGETS: [RailNavTarget; 5] = [
    RailNavTarget::Discover,
    RailNavTarget::Mcp,
    RailNavTarget::Skills,
    RailNavTarget::Workflows,
    RailNavTarget::Plugins,
];

pub(super) fn library_targets(show_publishing: bool) -> impl Iterator<Item = RailNavTarget> {
    std::iter::once(RailNavTarget::Installed)
        .chain(show_publishing.then_some(RailNavTarget::Publish))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AddMenuAction {
    Github,
    Local,
    Mcp,
    ImportAgents,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RailCounts {
    pub(crate) installed_needs: usize,
    pub(crate) publish_needs: usize,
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
    pub(super) fn new(width: f32, ui: f32) -> Self {
        let pane = width.max(1.);
        let sides = if pane > 860. { 64. } else { 48. };
        let scale = ui / f32::from(DEFAULT_UI_SIZE);
        Self {
            pane,
            top: 24.,
            bottom: 72.,
            column: (pane - SCROLLBAR_WIDTH - sides).clamp(1., 880. * scale),
        }
    }

    pub(crate) fn column(self, list: bool) -> Div {
        col()
            .w(px(self.width(list)))
            .mx_auto()
            .pt(px(self.top))
            .pb(px(self.bottom))
    }

    pub(crate) fn width(self, _list: bool) -> f32 {
        self.column
    }
}

fn render_search_box(
    input: &Entity<InputState>,
    query: &str,
    show_shortcut: bool,
    window: &Window,
    t: Theme,
    cx: &mut gpui::Context<crate::Workbench>,
) -> Div {
    let focus_handle = input.read(cx).focus_handle(cx);
    let focused = focus_handle.is_focused(window);

    let clear_input = input.clone();
    let hint = if cfg!(target_os = "macos") {
        "⌘F"
    } else {
        "Ctrl+F"
    };

    test_target(row(), "market-search-box")
        .h(px(28. * t.ui_scale()))
        .pl(px(10.))
        .pr(px(9.))
        .gap(px(7.))
        .rounded(px(8.))
        .bg(t.c("bg-app"))
        .border_1()
        .border_color(if focused {
            t.c("control-on")
        } else {
            t.c("border-default")
        })
        .when(focused, |el| {
            el.shadow(vec![gpui::BoxShadow {
                color: t.c("control-on").opacity(0.16),
                offset: gpui::point(px(0.), px(0.)),
                blur_radius: px(0.),
                spread_radius: px(3.),
                inset: false,
            }])
        })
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
                    .text_size(px(11.5 * t.ui_scale()))
                    .text_color(t.c("shell-faint"))
                    .child(hint),
            )
        })
        .when(!query.is_empty(), |el| {
            el.child(
                test_target(row(), "market-search-clear")
                    .id("market-search-clear")
                    .role(gpui::Role::Button)
                    .aria_label(t.tr("Clear search", "清除搜索"))
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                    .cursor_pointer()
                    .size(px(16.))
                    .justify_center()
                    .rounded(px(99.))
                    .bg(t.c("shell-chip"))
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(move |_, _, window, cx| {
                        clear_input.update(cx, |state, cx| {
                            state.clean(window, cx);
                            state.focus(window, cx);
                        });
                        cx.notify();
                    }))
                    .child(icon("Cancel01Icon", 11., t.c("shell-muted"))),
            )
        })
}

pub(crate) fn render_add_menu_popover(
    id_prefix: &'static str,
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
            .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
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

impl Workbench {
    pub(crate) fn market_navigation_visible(&self) -> bool {
        self.workspace_includes_local()
            && !self.live_workflows.visible
            && (self.live.is_some()
                || !matches!(
                    self.catalog.market_view,
                    MarketSubView::WorkflowEditor(_) | MarketSubView::WorkflowRunPreview(_)
                ))
    }

    fn prefetch_market_target(&mut self, target: RailNavTarget, cx: &mut gpui::Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        match target {
            RailNavTarget::Installed => self.ensure_extension_status(cx),
            RailNavTarget::Publish => self.prefetch_market_publish(cx),
            _ => {}
        }
    }

    pub(crate) fn market_header(
        &mut self,
        width: f32,
        cornered: bool,
        shift: f32,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        self.ensure_inputs(window, cx);
        let t = self.theme;
        let left = self.header_left_padding(cornered, 20.);
        let right = crate::shell::header_right_padding(crate::layout::HAS_CAPTION_BUTTONS);
        let room = (width - shift - left - right).max(0.);
        let compact = RailMode::for_width(room, t.zh) == RailMode::Compact;
        let tight = room <= if t.zh { 700. } else { 810. };
        let gap = if room <= 620. {
            6.
        } else if compact {
            8.
        } else {
            10.
        };
        let input = self
            .catalog
            .inputs
            .market_search
            .clone()
            .expect("market inputs initialized");
        let focused = input.read(cx).focus_handle(cx).is_focused(window);
        let query = input.read(cx).value().to_string();
        let finding = compact && (focused || (self.catalog.rail_overlay_open && !query.is_empty()));
        self.catalog.rail_overlay_open = finding;
        let counts = self.market_nav_counts();
        let (space, kind) = self.market_section();
        let title = crate::sidebar::page_label(crate::Page::Marketplace, t);
        let locked = self.market_add_wizard_open()
            || self.live_market.install.modal_mode.is_some()
            || self.market_publish_has_overlay();
        let mut items = row()
            .relative()
            .h_full()
            .flex_1()
            .min_w_0()
            .gap(px(gap))
            .when(!finding && !tight, |el| {
                el.child(
                    row()
                        .flex_none()
                        .gap(px(8.))
                        .window_control_area(WindowControlArea::Drag)
                        .child(icon(
                            crate::sidebar::page_icon(crate::Page::Marketplace),
                            16.,
                            t.c("shell-ink"),
                        ))
                        .when(room > if t.zh { 960. } else { 1180. }, |el| {
                            el.text_size(px(t.ui))
                                .font_weight(text_medium(title))
                                .text_color(t.c("shell-ink"))
                                .child(title)
                        })
                        .child(
                            div()
                                .flex_none()
                                .ml(px(4.))
                                .w(px(1.))
                                .h(px(16.))
                                .bg(t.c("border-default")),
                        ),
                )
            });
        // The 48px title drag strip overlaps 6px of each neighbouring gap.
        let drag = || {
            div()
                .flex_none()
                .w(px(36.))
                .h_full()
                .window_control_area(WindowControlArea::Drag)
        };
        if !finding {
            let nav = render_navigation(
                room,
                counts,
                space,
                kind,
                !query.trim().is_empty(),
                window,
                t,
                cx,
            );
            items = items.child(nav).child(drag());
        }
        if compact && !finding {
            let label = t.tr("Search the Marketplace", "搜索市场");
            let shortcut = format!("{label}   Ctrl+F");
            items =
                items.child(
                    test_target(row(), "market-search-open")
                        .id("market-search-open")
                        .role(gpui::Role::Button)
                        .aria_label(label)
                        .flex_none()
                        .size(px(28. * t.ui_scale()))
                        .justify_center()
                        .rounded(px(8.))
                        .cursor_pointer()
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .tooltip(move |window, cx| Tooltip::new(shortcut.clone()).build(window, cx))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.focus_marketplace_search(window, cx)
                        }))
                        .child(icon("Search01Icon", 15., t.c("text-secondary"))),
                );
        } else {
            let search_width = (room - if t.zh { 620. } else { 766. }).clamp(128., 200.);
            let search = render_search_box(
                &input,
                &query,
                finding || search_width >= 154. * t.ui_scale(),
                window,
                t,
                cx,
            )
            .when(finding, |el| el.flex_1().min_w_0())
            .when(!finding, |el| el.flex_none().w(px(search_width)));
            items = items.child(search);
        }
        items = items
            .when(finding, |el| el.child(drag()))
            .child(self.market_add_button(compact, cx));

        row()
            .id("market-header")
            .h(px(crate::layout::HEADER))
            .flex_none()
            .min_w_0()
            .ml(px(shift))
            .pl(px(left))
            .pr(px(right))
            .child(items.when(locked, |el| {
                el.child(div().absolute().inset_0().occlude().on_mouse_down(
                    MouseButton::Left,
                    |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    },
                ))
            }))
            .into_any_element()
    }
}

#[allow(clippy::too_many_arguments)]
fn render_navigation(
    room: f32,
    counts: RailCounts,
    space: MarketSpace,
    kind: MarketKindFilter,
    searching: bool,
    window: &mut Window,
    t: Theme,
    cx: &mut gpui::Context<Workbench>,
) -> Div {
    let tight = room <= if t.zh { 700. } else { 810. };
    let targets: Vec<_> = BROWSE_TARGETS
        .into_iter()
        .chain(library_targets(counts.show_publishing))
        .collect();
    let selected = targets
        .iter()
        .position(|target| target.is_selected(space, kind, searching));
    let state = window.use_keyed_state("market-nav-scroll", cx, |_, _| {
        (gpui::ScrollHandle::new(), None)
    });
    // The absolute hover layer and the group separator are also scroll children.
    let child = |index: usize| index + 1 + usize::from(index >= BROWSE_TARGETS.len());
    let scroll = state.update(cx, |(scroll, last), _| {
        let key = (selected, room, t.ui, t.zh, counts);
        if *last != Some(key) {
            if let Some(index) = selected {
                scroll.scroll_to_item(child(index));
            }
            *last = Some(key);
        }
        scroll.clone()
    });
    let fill = crate::ui::motion::GlideFill::default();
    let hovered = window.use_keyed_state("market-nav-hover", cx, |_, _| None::<RailNavTarget>);
    let active = *hovered.read(cx);
    let mut nav = row()
        .id("market-nav")
        .role(gpui::Role::TabList)
        .aria_label(crate::sidebar::page_label(crate::Page::Marketplace, t))
        .relative()
        .flex_1()
        .min_w_0()
        .h(px(32. * t.ui_scale()))
        .gap(px(if room <= 620. { 1. } else { 2. }))
        .overflow_x_scroll()
        .track_scroll(&scroll)
        .child(fill.layer(crate::ui::motion::Fill::Market, t));
    let handles: Vec<_> = targets
        .iter()
        .map(|target| {
            window
                .use_keyed_state(target.element_id("market-focus"), cx, |_, cx| {
                    cx.focus_handle().tab_stop(true)
                })
                .read(cx)
                .clone()
        })
        .collect();
    for (i, &target) in targets.iter().enumerate() {
        if i == BROWSE_TARGETS.len() {
            nav = nav.child(
                div()
                    .flex_none()
                    .w(px(1.))
                    .h(px(16.))
                    .mx(px(if tight { 5. } else { 7. }))
                    .bg(t.c("border-default")),
            );
        }
        let icon_only = target.icon_only(room, t.zh);
        let pad = if tight || icon_only { 7. } else { 9. };
        let selected = selected == Some(i);
        let badge = match target {
            RailNavTarget::Installed => counts.installed_needs,
            RailNavTarget::Publish => counts.publish_needs,
            _ => 0,
        };
        let label = target.label(t);
        let name = if badge > 0 {
            format!("{label} · {badge}")
        } else {
            label.to_owned()
        };
        let hovered = hovered.clone();
        let focus = handles[i].clone();
        if window.last_input_was_keyboard() && focus.is_focused(window) {
            window.use_keyed_state(("market-nav-focus", i), cx, |_, _| {
                scroll.scroll_to_item(child(i))
            });
        }
        let handles = handles.clone();
        let glyph = target.icon_name();
        let button = test_target(row(), target.test_id())
            .id(target.element_id("market"))
            .role(gpui::Role::Tab)
            .aria_label(name.clone())
            .aria_selected(selected)
            .relative()
            .flex_none()
            .gap(px(5.))
            .px(px(pad))
            .h(px(28. * t.ui_scale()))
            .min_w(px(if icon_only { 26. } else { 0. }))
            .justify_center()
            .rounded(px(8.))
            .cursor_pointer()
            .track_focus(&focus)
            .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
            .when(cfg!(feature = "visual-tests"), |el| {
                el.child(div().absolute().inset_0())
            })
            .when(selected, |el| el.bg(t.c("shell-select")))
            .when(!selected && active == Some(target), |el| {
                el.child(fill.target())
            })
            .when(icon_only, |el| {
                el.tooltip(move |window, cx| Tooltip::new(name.clone()).build(window, cx))
            })
            .on_hover(cx.listener(move |this, &over: &bool, _, cx| {
                if over {
                    this.prefetch_market_target(target, cx);
                }
                hovered.update(cx, |current, cx| {
                    if over {
                        *current = Some(target);
                    } else if *current == Some(target) {
                        *current = None;
                    } else {
                        return;
                    }
                    cx.notify();
                });
            }))
            .on_key_down(
                cx.listener(move |this, event: &gpui::KeyDownEvent, window, cx| {
                    if event.keystroke.modifiers.modified() {
                        return;
                    }
                    let count = handles.len();
                    let next = match event.keystroke.key.as_str() {
                        "left" => (i + count - 1) % count,
                        "right" => (i + 1) % count,
                        "home" => 0,
                        "end" => count - 1,
                        _ => return,
                    };
                    handles[next].focus(window, cx);
                    if next >= BROWSE_TARGETS.len() {
                        this.prefetch_market_target(
                            if next == BROWSE_TARGETS.len() {
                                RailNavTarget::Installed
                            } else {
                                RailNavTarget::Publish
                            },
                            cx,
                        );
                    }
                    window.prevent_default();
                    cx.stop_propagation();
                }),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select_market_section(target, window, cx);
            }))
            .text_size(px(t.ui))
            .text_color(if selected || active == Some(target) {
                t.c("shell-ink")
            } else {
                t.c("shell-row")
            })
            .font_weight(text_medium(label))
            .whitespace_nowrap()
            .when(target.anchor(), |el| {
                el.child(icon(
                    glyph,
                    14.,
                    if selected || active == Some(target) {
                        t.c("shell-ink")
                    } else {
                        t.c("shell-row")
                    },
                ))
            })
            .when(!icon_only, |el| el.child(label))
            .when(badge > 0, |el| {
                el.child(
                    div()
                        .flex_none()
                        .min_w(px(16.))
                        .px(px(4.))
                        .rounded(px(5.))
                        .text_center()
                        .bg(t.c("attention").opacity(0.12))
                        .text_color(t.c("attention"))
                        .text_size(px(11. * t.ui_scale()))
                        .line_height(px(16. * t.ui_scale()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(if badge > 99 {
                            "99+".to_owned()
                        } else {
                            badge.to_string()
                        }),
                )
            });
        nav = nav.child(button);
    }
    row().relative().flex_1().min_w_0().child(nav).child(
        gpui::canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let offset = -scroll.offset().x;
                let bg = t.c("bg-sidebar");
                for (right, visible) in [
                    (false, offset > px(1.)),
                    (true, offset + px(1.) < scroll.max_offset().x),
                ] {
                    if !visible {
                        continue;
                    }
                    let mut edge = bounds;
                    edge.size.width = bounds.size.width.min(px(16.));
                    if right {
                        edge.origin.x = bounds.right() - edge.size.width;
                    }
                    window.paint_quad(gpui::fill(
                        edge,
                        gpui::linear_gradient(
                            if right { 270. } else { 90. },
                            gpui::linear_color_stop(bg, 0.),
                            gpui::linear_color_stop(bg.opacity(0.), 1.),
                        ),
                    ));
                }
            },
        )
        .absolute()
        .inset_0(),
    )
}
