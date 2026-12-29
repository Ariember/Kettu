//! GPUI rendering for the 4-column customizable tray widget panel, including
//! built-in widgets, plugin `tray.widget` tiles, edit controls, and Add drawer.
use super::model::{
    BuiltinKind, PresetId, WidgetItem, WidgetKind, WidgetSize, matching_preset, pack_rows,
};
use crate::{
    Page, Workbench,
    host::notifications::slot_item::{first_slot_item, resolve_icon},
    hosts_live::incoming::HostState,
    market_live::slots::{Entry, SlotItemTarget},
    settings::{ColorMode, SectionId, SidebarPage},
    ui::{Theme, col, icon, row},
};
use gpui::{Context, Div, FontWeight, Hsla, MouseButton, Role, Window, div, prelude::*, px};
use std::collections::{HashMap, HashSet};

const QUICK_PAGES: [(SidebarPage, Page, &str); 4] = [
    (SidebarPage::Usage, Page::Usage, "PieChartIcon"),
    (SidebarPage::Routines, Page::Routines, "TimeScheduleIcon"),
    (SidebarPage::Artifacts, Page::Artifacts, "StackStarIcon"),
    (SidebarPage::Marketplace, Page::Marketplace, "Store01Icon"),
];

struct CellContext<'a> {
    total: usize,
    editing: bool,
    usage_week: bool,
    plugin_by_key: &'a HashMap<&'a str, &'a Entry>,
}

struct SwitchTileSpec {
    id: &'static str,
    size: WidgetSize,
    editing: bool,
    icon_name: &'static str,
    title: &'static str,
    short: &'static str,
    note: String,
    accent: Option<Hsla>,
}

impl Workbench {
    /// Renders the tray widget popover when open. Caller overlays it above main
    /// workbench content (below confirmation dialogs).
    pub(crate) fn render_tray_panel(
        &self,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let state = &self.live_settings.desktop.widgets;
        if !state.open || self.is_remote_workspace() {
            return None;
        }
        let t = self.theme;
        let editing = state.editing;
        let drawer_open = state.drawer_open;
        let usage_week = state.usage_week;
        let items = state.resolved_widgets(&self.settings.tray_widgets);

        let plugin_entries: Vec<&Entry> = self
            .plugin_slots("tray.widget")
            .filter(|entry| entry.shown)
            .collect();
        let plugin_by_key: HashMap<&str, &Entry> = plugin_entries
            .iter()
            .copied()
            .map(|entry| (entry.key.as_str(), entry))
            .collect();

        let panel_w = (width - 24.).clamp(280., 356.);
        let max_h = (height - 48.).max(260.);
        let rows = pack_rows(&items);

        let cell_ctx = CellContext {
            total: items.len(),
            editing,
            usage_week,
            plugin_by_key: &plugin_by_key,
        };
        let mut grid = col().w_full().gap(px(8.));
        if items.is_empty() {
            grid = grid.child(
                row()
                    .w_full()
                    .py(px(24.))
                    .justify_center()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "Click + Add below to place widgets",
                        "点下方「+ 添加」放置小组件",
                    )),
            );
        } else {
            for row_indices in rows {
                let mut line = row().w_full().gap(px(8.)).items_stretch();
                for idx in row_indices {
                    let item = &items[idx];
                    let tile = self.render_tray_widget_cell(item, idx, &cell_ctx, cx);
                    line = line.child(tile);
                }
                grid = grid.child(line);
            }
        }

        let placed_keys: HashSet<&str> = items.iter().map(|i| i.kind.as_wire()).collect();
        let avail_count = BuiltinKind::ALL
            .iter()
            .filter(|k| !placed_keys.contains(k.as_wire()))
            .count()
            + plugin_entries
                .iter()
                .filter(|entry| !placed_keys.contains(entry.key.as_str()))
                .count();

        let mut panel = col()
            .id("tray-widget-panel")
            .occlude()
            .w(px(panel_w))
            .max_h(px(max_h))
            .overflow_hidden()
            .rounded(px(14.))
            .border_1()
            .border_color(t.c("border-default"))
            .bg(t.c("bg-surface"))
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

        let mut body = col()
            .id("tray-widget-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(10.))
            .gap(px(8.))
            .child(grid);

        if editing && drawer_open {
            body = body.child(self.render_add_widget_drawer(
                &items,
                &placed_keys,
                &plugin_entries,
                cx,
            ));
        }

        panel =
            panel
                .child(body)
                .child(self.render_tray_footer(editing, drawer_open, avail_count, cx));

        let mut motion_theme = t;
        motion_theme.reduce_motion = !self.settings.allows_motion(cx.active_window().is_some());

        Some(
            div().absolute().inset_0().child(
                div()
                    .id("tray-widget-backdrop")
                    .size_full()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.close_tray_panel(cx);
                        }),
                    )
                    .child(
                        div()
                            .absolute()
                            .top(px(if cfg!(target_os = "macos") { 12. } else { 44. }))
                            .right(px(12.))
                            .child(crate::ui::motion::enter(
                                panel,
                                "tray-panel-enter",
                                (0., -6.),
                                160,
                                motion_theme,
                            )),
                    ),
            ),
        )
    }

    fn render_tray_widget_cell(
        &self,
        item: &WidgetItem,
        index: usize,
        ctx: &CellContext<'_>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let editing = ctx.editing;
        let total = ctx.total;
        let span = item.size.cols();
        let inner = match &item.kind {
            WidgetKind::Builtin(BuiltinKind::NewSession) => {
                self.render_new_session_tile(item.size, editing, cx)
            }
            WidgetKind::Builtin(BuiltinKind::OpenKettu) => {
                self.render_open_kettu_tile(item.size, editing, cx)
            }
            WidgetKind::Builtin(BuiltinKind::Pages) => self.render_quick_pages_tile(editing, cx),
            WidgetKind::Builtin(BuiltinKind::Remote) => {
                self.render_remote_tile(item.size, editing, cx)
            }
            WidgetKind::Builtin(BuiltinKind::Island) => {
                self.render_island_tile(item.size, editing, cx)
            }
            WidgetKind::Builtin(BuiltinKind::Sound) => {
                self.render_sound_tile(item.size, editing, cx)
            }
            WidgetKind::Builtin(BuiltinKind::PreventSleep) => {
                self.render_prevent_sleep_tile(item.size, editing, cx)
            }
            WidgetKind::Builtin(BuiltinKind::Theme) => {
                self.render_theme_tile(item.size, editing, cx)
            }
            WidgetKind::Builtin(BuiltinKind::Usage) => {
                self.render_usage_tile(item.size, editing, ctx.usage_week, cx)
            }
            WidgetKind::Builtin(BuiltinKind::Limits) => {
                self.render_limits_tile(item.size, editing, cx)
            }
            WidgetKind::Builtin(BuiltinKind::Routines) => {
                self.render_routines_tile(item.size, editing, cx)
            }
            WidgetKind::Plugin(key) => self.render_plugin_tile(
                key,
                ctx.plugin_by_key.get(key.as_str()).copied(),
                item.size,
                editing,
                cx,
            ),
        };

        let mut cell = div()
            .relative()
            .min_w_0()
            .flex_grow(span as f32)
            .flex_basis(px(0.))
            .child(inner);

        if editing {
            let kind_remove = item.kind.clone();
            let kind_resize = item.kind.clone();
            let can_resize = item.kind.allowed_sizes().len() > 1;
            let size_label = item.size.chip_label(t.zh);
            let controls = row()
                .absolute()
                .top(px(4.))
                .right(px(4.))
                .gap(px(3.))
                .when(index > 0, |el| {
                    el.child(
                        row()
                            .id(("tray-move-prev", index))
                            .role(Role::Button)
                            .aria_label(t.tr("Move earlier", "前移"))
                            .size(px(18.))
                            .justify_center()
                            .rounded(px(5.))
                            .bg(t.c("bg-surface"))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-selected")))
                            .child(icon("ArrowUp01Icon", 10., t.c("text-secondary")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.move_tray_widget(index, -1, cx);
                            })),
                    )
                })
                .when(index + 1 < total, |el| {
                    el.child(
                        row()
                            .id(("tray-move-next", index))
                            .role(Role::Button)
                            .aria_label(t.tr("Move later", "后移"))
                            .size(px(18.))
                            .justify_center()
                            .rounded(px(5.))
                            .bg(t.c("bg-surface"))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-selected")))
                            .child(icon("ArrowDown01Icon", 10., t.c("text-secondary")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.move_tray_widget(index, 1, cx);
                            })),
                    )
                })
                .when(can_resize, |el| {
                    el.child(
                        row()
                            .id(("tray-resize", index))
                            .role(Role::Button)
                            .aria_label(size_label)
                            .h(px(18.))
                            .px(px(5.))
                            .justify_center()
                            .rounded(px(5.))
                            .bg(t.c("bg-surface"))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .text_size(px(10.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-secondary"))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-selected")))
                            .child(size_label)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.cycle_tray_widget_size(&kind_resize, cx);
                            })),
                    )
                })
                .child(
                    row()
                        .id(("tray-remove", index))
                        .role(Role::Button)
                        .aria_label(t.tr("Remove widget", "移除组件"))
                        .size(px(18.))
                        .justify_center()
                        .rounded(px(5.))
                        .bg(t.c("bg-surface"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-selected")))
                        .child(icon("Cancel01Icon", 10., t.c("danger")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.remove_tray_widget(&kind_remove, cx);
                        })),
                );
            cell = cell.child(controls);
        }

        cell
    }

    fn tile_surface(&self, t: Theme, tone: Option<Hsla>, editing: bool) -> Div {
        let mut box_el = div()
            .w_full()
            .rounded(px(10.))
            .border_1()
            .border_color(tone.unwrap_or_else(|| t.c("border-subtle")))
            .bg(t.c("bg-subtle"))
            .overflow_hidden();
        if !editing {
            box_el = box_el.cursor_pointer().hover(|s| s.bg(t.c("bg-selected")));
        }
        box_el
    }

    fn render_new_session_tile(
        &self,
        size: WidgetSize,
        editing: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let kbd = if cfg!(target_os = "macos") {
            "⌘N"
        } else {
            "Ctrl+N"
        };
        let label = t.tr("New session", "新建会话");
        let short = t.tr("New", "新建");
        let inner = match size {
            WidgetSize::S1x1 => col()
                .w_full()
                .h(px(54.))
                .items_center()
                .justify_center()
                .gap(px(4.))
                .child(icon("PencilEdit02Icon", 16., t.c("text-primary")))
                .child(
                    div()
                        .text_size(px(t.ui - 2.))
                        .text_color(t.c("text-secondary"))
                        .child(short),
                ),
            WidgetSize::S4x1 => row()
                .w_full()
                .h(px(42.))
                .px(px(11.))
                .justify_between()
                .child(
                    row()
                        .gap(px(8.))
                        .child(icon("PencilEdit02Icon", 15., t.c("text-primary")))
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-primary"))
                                .child(label),
                        ),
                )
                .child(
                    div()
                        .text_size(px(t.ui - 2.))
                        .text_color(t.c("text-tertiary"))
                        .child(kbd),
                ),
            _ => row()
                .w_full()
                .h(px(54.))
                .px(px(10.))
                .gap(px(8.))
                .child(icon("PencilEdit02Icon", 16., t.c("text-primary")))
                .child(
                    col()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-primary"))
                                .child(label),
                        )
                        .child(
                            div()
                                .text_size(px(t.ui - 2.))
                                .text_color(t.c("text-tertiary"))
                                .child(kbd),
                        ),
                ),
        };
        div().w_full().child(
            self.tile_surface(t, None, editing)
                .id("tray-tile-new-session")
                .role(Role::Button)
                .aria_label(label)
                .child(inner)
                .when(!editing, |el| {
                    el.on_click(cx.listener(|this, _, window, cx| {
                        this.close_tray_panel(cx);
                        this.new_session(this.new_session_shortcut_project(), window, cx);
                    }))
                }),
        )
    }

    fn render_open_kettu_tile(
        &self,
        size: WidgetSize,
        editing: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let kbd = if cfg!(target_os = "macos") {
            "⌘O"
        } else {
            "Ctrl+O"
        };
        let label = t.tr("Open Kettu", "打开 Kettu");
        let inner = match size {
            WidgetSize::S1x1 => col()
                .w_full()
                .h(px(54.))
                .items_center()
                .justify_center()
                .gap(px(4.))
                .child(icon("ComputerIcon", 16., t.c("text-primary")))
                .child(
                    div()
                        .text_size(px(t.ui - 2.))
                        .text_color(t.c("text-secondary"))
                        .child("Kettu"),
                ),
            _ => row()
                .w_full()
                .h(px(54.))
                .px(px(10.))
                .gap(px(8.))
                .child(icon("ComputerIcon", 16., t.c("text-primary")))
                .child(
                    col()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-primary"))
                                .child(label),
                        )
                        .child(
                            div()
                                .text_size(px(t.ui - 2.))
                                .text_color(t.c("text-tertiary"))
                                .child(kbd),
                        ),
                ),
        };
        div().w_full().child(
            self.tile_surface(t, None, editing)
                .id("tray-tile-open-kettu")
                .role(Role::Button)
                .aria_label(label)
                .child(inner)
                .when(!editing, |el| {
                    el.on_click(cx.listener(|this, _, window, cx| {
                        this.close_tray_panel(cx);
                        window.activate_window();
                    }))
                }),
        )
    }

    fn render_quick_pages_tile(&self, editing: bool, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let mut visible: Vec<(Page, &'static str, &'static str)> = Vec::new();
        for sp in self.settings.sidebar_order {
            if !self.settings.sidebar_pages[sp.index()] {
                continue;
            }
            if let Some((_, page, icon_name)) = QUICK_PAGES
                .iter()
                .find(|(candidate, _, _)| *candidate == sp)
            {
                let label = match page {
                    Page::Usage => t.tr("Usage", "用量"),
                    Page::Routines => t.tr("Routines", "定时任务"),
                    Page::Artifacts => t.tr("Artifacts", "产物"),
                    Page::Marketplace => t.tr("Market", "市场"),
                    _ => "",
                };
                visible.push((*page, *icon_name, label));
            }
        }
        if visible.is_empty() {
            visible = vec![
                (Page::Usage, "PieChartIcon", t.tr("Usage", "用量")),
                (
                    Page::Routines,
                    "TimeScheduleIcon",
                    t.tr("Routines", "定时任务"),
                ),
                (Page::Artifacts, "StackStarIcon", t.tr("Artifacts", "产物")),
                (Page::Marketplace, "Store01Icon", t.tr("Market", "市场")),
            ];
        }
        let routine_signal = self.routine_indicator_color(t);
        let mut bar = row()
            .w_full()
            .p(px(4.))
            .gap(px(4.))
            .rounded(px(10.))
            .border_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-subtle"));
        for (idx, (page, icon_name, label)) in visible.into_iter().enumerate() {
            let dot = (page == Page::Routines).then_some(routine_signal).flatten();
            bar = bar.child(
                col()
                    .id(("tray-quick-page", idx))
                    .role(Role::Button)
                    .aria_label(label)
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .py(px(6.))
                    .items_center()
                    .justify_center()
                    .gap(px(3.))
                    .rounded(px(7.))
                    .when(!editing, |el| {
                        el.cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-selected")))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.close_tray_panel(cx);
                                this.navigate(page, window, cx);
                            }))
                    })
                    .when_some(dot, |el, color| {
                        el.child(
                            div()
                                .absolute()
                                .top(px(5.))
                                .right(px(10.))
                                .size(px(6.))
                                .rounded_full()
                                .bg(color),
                        )
                    })
                    .child(icon(icon_name, 15., t.c("text-primary")))
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .text_center()
                            .text_size(px(t.ui - 2.))
                            .text_color(t.c("text-secondary"))
                            .child(label),
                    ),
            );
        }
        bar
    }

    fn routine_indicator_color(&self, t: Theme) -> Option<Hsla> {
        let mut waiting = false;
        let mut failed = false;
        let mut unread = false;
        for routine in &self.live_routines.routines {
            if routine
                .active_run
                .as_ref()
                .is_some_and(|r| r.status == "waiting")
            {
                waiting = true;
            }
            if routine.unseen.failed > 0
                || routine
                    .last_run
                    .as_ref()
                    .is_some_and(|r| r.has_error || r.status == "failed")
            {
                failed = true;
            }
            if routine.unseen.total() > 0 {
                unread = true;
            }
        }
        if waiting {
            Some(t.c("warning"))
        } else if failed {
            Some(t.c("danger"))
        } else if unread {
            Some(t.c("control-on"))
        } else {
            None
        }
    }

    fn render_switch_tile(
        &self,
        spec: SwitchTileSpec,
        on_toggle: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        on_settings: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Div {
        let SwitchTileSpec {
            id,
            size,
            editing,
            icon_name,
            title,
            short,
            note,
            accent,
        } = spec;
        let t = self.theme;
        let icon_color = accent.unwrap_or_else(|| t.c("text-secondary"));
        if size == WidgetSize::S1x1 {
            return div().w_full().child(
                self.tile_surface(t, accent, editing)
                    .id(id)
                    .role(Role::Button)
                    .aria_label(format!("{title}: {note}"))
                    .relative()
                    .child(
                        col()
                            .w_full()
                            .h(px(54.))
                            .items_center()
                            .justify_center()
                            .gap(px(4.))
                            .when_some(accent, |el, color| {
                                el.child(
                                    div()
                                        .absolute()
                                        .top(px(6.))
                                        .right(px(6.))
                                        .size(px(6.))
                                        .rounded_full()
                                        .bg(color),
                                )
                            })
                            .child(icon(icon_name, 16., icon_color))
                            .child(
                                div()
                                    .w_full()
                                    .truncate()
                                    .text_center()
                                    .text_size(px(t.ui - 2.))
                                    .text_color(t.c("text-secondary"))
                                    .child(short),
                            ),
                    )
                    .when(!editing, |el| {
                        el.on_click(cx.listener(move |this, _, window, cx| {
                            on_toggle(this, window, cx);
                        }))
                    }),
            );
        }

        div().w_full().child(
            self.tile_surface(t, accent, editing)
                .id(id)
                .role(Role::Button)
                .aria_label(format!("{title}: {note}"))
                .child(
                    row()
                        .w_full()
                        .h(px(54.))
                        .px(px(10.))
                        .gap(px(8.))
                        .child(icon(icon_name, 16., icon_color))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(1.))
                                .child(
                                    div()
                                        .truncate()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-primary"))
                                        .child(title),
                                )
                                .child(
                                    row()
                                        .gap(px(5.))
                                        .when_some(accent, |el, color| {
                                            el.child(
                                                div()
                                                    .size(px(6.))
                                                    .flex_shrink_0()
                                                    .rounded_full()
                                                    .bg(color),
                                            )
                                        })
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(t.ui - 2.))
                                                .text_color(t.c("text-secondary"))
                                                .child(note),
                                        ),
                                ),
                        )
                        .when(!editing, |el| {
                            el.child(
                                row()
                                    .id((id, 1usize))
                                    .role(Role::Button)
                                    .aria_label(t.tr("Settings", "设置"))
                                    .size(px(22.))
                                    .flex_shrink_0()
                                    .justify_center()
                                    .rounded(px(6.))
                                    .hover(|s| s.bg(t.c("bg-surface")))
                                    .child(icon("ArrowRight01Icon", 13., t.c("text-tertiary")))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        on_settings(this, window, cx);
                                    })),
                            )
                        }),
                )
                .when(!editing, |el| {
                    el.on_click(cx.listener(move |this, _, window, cx| {
                        on_toggle(this, window, cx);
                    }))
                }),
        )
    }

    fn render_remote_tile(&self, size: WidgetSize, editing: bool, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let snap = self.live_hosts.incoming.snapshot.as_ref();
        let busy = self.live_hosts.incoming.is_busy();
        let (note, accent) = if self.live.is_none() {
            if self.settings.remote_access {
                (t.tr("On", "已打开").to_owned(), Some(t.c("control-on")))
            } else {
                (t.tr("Off", "已关闭").to_owned(), None)
            }
        } else if busy {
            (
                t.tr("Starting…", "正在打开…").to_owned(),
                Some(t.c("control-on")),
            )
        } else if let Some(s) = snap {
            if !s.enabled {
                (t.tr("Off", "已关闭").to_owned(), None)
            } else if s.state == HostState::Failed {
                (
                    t.tr("Failed · Retry", "失败 · 重试").to_owned(),
                    Some(t.c("danger")),
                )
            } else if s.relay.issue.is_some() {
                (
                    t.tr("Relay issue", "中继异常").to_owned(),
                    Some(t.c("warning")),
                )
            } else if !s.sessions.is_empty() {
                let n = s.sessions.len();
                let txt = if t.zh {
                    format!("{n} 台在线")
                } else {
                    format!("On · {n} online")
                };
                (txt, Some(t.c("control-on")))
            } else if !s.devices.is_empty() {
                let n = s.devices.len();
                let txt = if t.zh {
                    format!("{n} 台设备")
                } else {
                    format!("{n} devices")
                };
                (txt, Some(t.c("control-on")))
            } else {
                (
                    t.tr("On · no devices", "已打开 · 无设备").to_owned(),
                    Some(t.c("control-on")),
                )
            }
        } else {
            (t.tr("Off", "已关闭").to_owned(), None)
        };
        self.render_switch_tile(
            SwitchTileSpec {
                id: "tray-tile-remote",
                size,
                editing,
                icon_name: "ComputerPhoneSyncIcon",
                title: t.tr("Remote access", "远程访问"),
                short: t.tr("Remote", "远程"),
                note,
                accent,
            },
            |this, _, cx| this.toggle_tray_remote(cx),
            |this, window, cx| {
                this.close_tray_panel(cx);
                this.open_remote_access_settings(window, cx);
            },
            cx,
        )
    }

    fn render_island_tile(&self, size: WidgetSize, editing: bool, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let on = self.settings.notification_island;
        let note = if on {
            t.tr("On", "已打开")
        } else {
            t.tr("Off", "已关闭")
        }
        .to_owned();
        self.render_switch_tile(
            SwitchTileSpec {
                id: "tray-tile-island",
                size,
                editing,
                icon_name: "AlignBoxTopCenterIcon",
                title: t.tr("Dynamic Island", "灵动岛"),
                short: t.tr("Island", "灵动岛"),
                note,
                accent: on.then(|| t.c("control-on")),
            },
            |this, _, cx| {
                this.settings.notification_island = !this.settings.notification_island;
                if !this.settings.notification_island {
                    this.clear_foreground_notice();
                }
                this.sync_live_settings(cx);
                cx.notify();
            },
            |this, window, cx| this.open_tray_setting_section(SectionId::Notifications, window, cx),
            cx,
        )
    }

    fn render_sound_tile(&self, size: WidgetSize, editing: bool, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let on = self.settings.notify_sound;
        let icon_name = if on {
            "VolumeHighIcon"
        } else {
            "VolumeOffIcon"
        };
        let note = if on {
            t.tr("On", "已开启")
        } else {
            t.tr("Muted", "已静音")
        }
        .to_owned();
        self.render_switch_tile(
            SwitchTileSpec {
                id: "tray-tile-sound",
                size,
                editing,
                icon_name,
                title: t.tr("Sound", "提示音"),
                short: t.tr("Sound", "提示音"),
                note,
                accent: on.then(|| t.c("control-on")),
            },
            |this, _, cx| {
                this.settings.notify_sound = !this.settings.notify_sound;
                this.sync_live_settings(cx);
                cx.notify();
            },
            |this, window, cx| this.open_tray_setting_section(SectionId::Notifications, window, cx),
            cx,
        )
    }

    fn render_prevent_sleep_tile(
        &self,
        size: WidgetSize,
        editing: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mode = self
            .live_hosts
            .incoming
            .snapshot
            .as_ref()
            .map(|s| s.prevent_sleep.as_str())
            .unwrap_or("off");
        let (note, short, accent) = match mode {
            "ac" => (
                t.tr("On AC", "接通电源时").to_owned(),
                t.tr("AC", "充电"),
                Some(t.c("control-on")),
            ),
            "always" => (
                t.tr("Always", "始终保持").to_owned(),
                t.tr("Always", "常亮"),
                Some(t.c("control-on")),
            ),
            _ => (
                t.tr("Off", "已关闭").to_owned(),
                t.tr("Awake", "防休眠"),
                None,
            ),
        };
        self.render_switch_tile(
            SwitchTileSpec {
                id: "tray-tile-awake",
                size,
                editing,
                icon_name: "Coffee01Icon",
                title: t.tr("Keep awake", "防止休眠"),
                short,
                note,
                accent,
            },
            |this, window, cx| this.cycle_tray_prevent_sleep(window, cx),
            |this, window, cx| {
                this.close_tray_panel(cx);
                this.open_remote_access_settings(window, cx);
            },
            cx,
        )
    }

    fn render_theme_tile(&self, size: WidgetSize, editing: bool, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let (icon_name, note, short) = match self.settings.color_mode {
            ColorMode::System => (
                "DarkModeIcon",
                t.tr("System", "跟随系统").to_owned(),
                t.tr("Auto", "自动"),
            ),
            ColorMode::Light => (
                "Sun03Icon",
                t.tr("Light", "浅色").to_owned(),
                t.tr("Light", "浅色"),
            ),
            ColorMode::Dark => (
                "Moon02Icon",
                t.tr("Dark", "深色").to_owned(),
                t.tr("Dark", "深色"),
            ),
        };
        self.render_switch_tile(
            SwitchTileSpec {
                id: "tray-tile-theme",
                size,
                editing,
                icon_name,
                title: t.tr("Appearance", "外观"),
                short,
                note,
                accent: None,
            },
            |this, window, cx| this.cycle_tray_theme(window, cx),
            |this, window, cx| this.open_tray_setting_section(SectionId::Appearance, window, cx),
            cx,
        )
    }

    fn render_usage_tile(
        &self,
        size: WidgetSize,
        editing: bool,
        usage_week: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let (cost, tokens, turns, scanning) = self.tray_usage_totals(usage_week);
        let headline = if let Some(usd) = cost {
            format_usd(usd)
        } else if tokens > 0. {
            format_compact_tokens(tokens)
        } else if scanning {
            t.tr("Scanning…", "扫描中…").to_owned()
        } else {
            t.tr("No usage", "暂无用量").to_owned()
        };
        let sub = if tokens > 0. {
            let tok = format_compact_tokens(tokens);
            if t.zh {
                format!("{tok} tokens · {turns} 轮")
            } else {
                format!("{tok} tokens · {turns} turns")
            }
        } else if usage_week {
            t.tr("No usage in the last 7 days", "近 7 天暂无用量记录")
                .to_owned()
        } else {
            t.tr("No usage recorded today", "今日暂无用量记录")
                .to_owned()
        };

        if size == WidgetSize::S4x1 {
            return div().w_full().child(
                self.tile_surface(t, None, editing)
                    .id("tray-tile-usage")
                    .role(Role::Button)
                    .child(
                        row()
                            .w_full()
                            .h(px(42.))
                            .px(px(11.))
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                row()
                                    .min_w_0()
                                    .gap(px(8.))
                                    .child(icon("Coins01Icon", 15., t.c("text-primary")))
                                    .child(
                                        div()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-primary"))
                                            .child(t.tr("Usage", "用量")),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(t.ui - 2.))
                                            .text_color(t.c("text-secondary"))
                                            .child(sub),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(headline),
                            ),
                    )
                    .when(!editing, |el| {
                        el.on_click(cx.listener(|this, _, window, cx| {
                            this.close_tray_panel(cx);
                            this.navigate(Page::Usage, window, cx);
                        }))
                    }),
            );
        }

        let range_toggle = row()
            .gap(px(2.))
            .p(px(2.))
            .rounded(px(6.))
            .bg(t.c("bg-surface"))
            .child(
                div()
                    .id("tray-usage-today")
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .text_size(px(t.ui - 2.5))
                    .when(!usage_week, |el| {
                        el.bg(t.c("bg-selected"))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                    })
                    .when(usage_week, |el| el.text_color(t.c("text-tertiary")))
                    .when(!editing, |el| {
                        el.cursor_pointer().on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.live_settings.desktop.widgets.usage_week = false;
                            cx.notify();
                        }))
                    })
                    .child(t.tr("Today", "今日")),
            )
            .child(
                div()
                    .id("tray-usage-week")
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .text_size(px(t.ui - 2.5))
                    .when(usage_week, |el| {
                        el.bg(t.c("bg-selected"))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                    })
                    .when(!usage_week, |el| el.text_color(t.c("text-tertiary")))
                    .when(!editing, |el| {
                        el.cursor_pointer().on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.live_settings.desktop.widgets.usage_week = true;
                            cx.notify();
                        }))
                    })
                    .child(t.tr("7d", "7 天")),
            );

        div().w_full().child(
            self.tile_surface(t, None, editing)
                .id("tray-tile-usage")
                .role(Role::Button)
                .child(
                    col()
                        .w_full()
                        .p(px(11.))
                        .gap(px(6.))
                        .child(
                            row()
                                .w_full()
                                .justify_between()
                                .child(
                                    row()
                                        .gap(px(6.))
                                        .child(icon("Coins01Icon", 14., t.c("text-secondary")))
                                        .child(
                                            div()
                                                .text_size(px(t.ui - 1.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("text-secondary"))
                                                .child(t.tr("Usage", "用量")),
                                        ),
                                )
                                .child(range_toggle),
                        )
                        .child(
                            div()
                                .text_size(px(t.ui + 6.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("text-primary"))
                                .child(headline),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(t.ui - 2.))
                                .text_color(t.c("text-secondary"))
                                .child(sub),
                        ),
                )
                .when(!editing, |el| {
                    el.on_click(cx.listener(|this, _, window, cx| {
                        this.close_tray_panel(cx);
                        this.navigate(Page::Usage, window, cx);
                    }))
                }),
        )
    }

    fn tray_usage_totals(&self, week: bool) -> (Option<f64>, f64, u64, bool) {
        let Some(snap) = self.live_usage.snapshot.as_ref() else {
            return (None, 0., 0, self.live_usage.in_flight.is_some());
        };
        let scanning = snap.status.scanning.is_some();
        let today_index = snap
            .starts
            .iter()
            .position(|&start| start == snap.today)
            .or_else(|| snap.starts.len().checked_sub(1));
        let mut cost: Option<f64> = None;
        let mut tokens = 0.;
        let mut turns = 0u64;
        for day in &snap.summary.days {
            if !week && today_index.is_some_and(|idx| day.day != idx) {
                continue;
            }
            tokens += day.parts.total_tokens();
            turns = turns.saturating_add(day.parts.turns);
            if let Some(c) = day.parts.cost {
                cost = Some(cost.unwrap_or(0.) + c);
            }
        }
        (cost, tokens, turns, scanning)
    }

    fn render_limits_tile(&self, size: WidgetSize, editing: bool, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let show_left = self.settings.usage_show_left;
        let cards = self.live_usage.plan_cards();
        let mut rows_data: Vec<(String, String, f32, Hsla)> = Vec::new();
        for card in cards {
            let Some(limit) = card
                .limits
                .iter()
                .filter_map(|l| l.used_percent.map(|pct| (l, pct)))
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(l, _)| l)
            else {
                continue;
            };
            let used = limit.used_percent.unwrap_or(0.).clamp(0., 100.) as f32;
            let shown = if show_left {
                (100. - used).clamp(0., 100.)
            } else {
                used
            };
            let color = if used >= 95. {
                t.c("danger")
            } else if used >= 80. {
                t.c("warning")
            } else {
                t.c("control-on")
            };
            let pct_label = if used >= 100. {
                t.tr("Used up", "已用完").to_owned()
            } else if show_left {
                if t.zh {
                    format!("剩 {}%", shown.round() as u8)
                } else {
                    format!("{}% left", shown.round() as u8)
                }
            } else {
                format!("{}%", shown.round() as u8)
            };
            let label = if limit.label.trim().is_empty() {
                card.display_agent_name().to_owned()
            } else {
                format!("{} · {}", card.display_agent_name(), limit.label)
            };
            rows_data.push((label, pct_label, used, color));
            if rows_data.len() >= 3 {
                break;
            }
        }

        if size == WidgetSize::S4x1 {
            let summary = if let Some((name, pct, _, _)) = rows_data.first() {
                format!("{name} · {pct}")
            } else {
                t.tr("No plan limits yet", "暂无套餐限额").to_owned()
            };
            return div().w_full().child(
                self.tile_surface(t, None, editing)
                    .id("tray-tile-limits")
                    .role(Role::Button)
                    .child(
                        row()
                            .w_full()
                            .h(px(42.))
                            .px(px(11.))
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                row()
                                    .min_w_0()
                                    .gap(px(8.))
                                    .child(icon("PieChartIcon", 15., t.c("text-primary")))
                                    .child(
                                        div()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-primary"))
                                            .child(t.tr("Plan limits", "套餐限额")),
                                    ),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(t.ui - 2.))
                                    .text_color(t.c("text-secondary"))
                                    .child(summary),
                            ),
                    )
                    .when(!editing, |el| {
                        el.on_click(cx.listener(|this, _, window, cx| {
                            this.close_tray_panel(cx);
                            this.navigate(Page::Usage, window, cx);
                        }))
                    }),
            );
        }

        let mut content = col().w_full().p(px(11.)).gap(px(7.)).child(
            row()
                .w_full()
                .justify_between()
                .child(
                    row()
                        .gap(px(6.))
                        .child(icon("PieChartIcon", 14., t.c("text-secondary")))
                        .child(
                            div()
                                .text_size(px(t.ui - 1.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-secondary"))
                                .child(t.tr("Plan limits", "套餐限额")),
                        ),
                )
                .child(
                    div()
                        .text_size(px(t.ui - 2.))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("See Usage", "查看用量")),
                ),
        );

        if rows_data.is_empty() {
            content = content.child(
                div()
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "Sign in to an agent to see plan windows",
                        "登录任意 Agent 账号后即可查看额度",
                    )),
            );
        } else {
            let bar_height = if size == WidgetSize::S4x2Bars { 6. } else { 4. };
            for (label, pct_label, used, color) in rows_data {
                content = content.child(
                    col()
                        .w_full()
                        .gap(px(3.))
                        .child(
                            row()
                                .w_full()
                                .justify_between()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(t.ui - 1.5))
                                        .text_color(t.c("text-primary"))
                                        .child(label),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(px(t.ui - 1.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(color)
                                        .child(pct_label),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(px(bar_height))
                                .rounded_full()
                                .bg(t.c("bg-surface"))
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .w(gpui::relative((used / 100.).clamp(0., 1.)))
                                        .rounded_full()
                                        .bg(color),
                                ),
                        ),
                );
            }
        }

        div().w_full().child(
            self.tile_surface(t, None, editing)
                .id("tray-tile-limits")
                .role(Role::Button)
                .child(content)
                .when(!editing, |el| {
                    el.on_click(cx.listener(|this, _, window, cx| {
                        this.close_tray_panel(cx);
                        this.navigate(Page::Usage, window, cx);
                    }))
                }),
        )
    }

    fn render_routines_tile(&self, size: WidgetSize, editing: bool, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let mut waiting = 0usize;
        let mut running = 0usize;
        let mut failed = 0usize;
        let mut active = 0usize;
        for r in &self.live_routines.routines {
            if r.enabled {
                active += 1;
            }
            if let Some(run) = &r.active_run {
                if run.status == "waiting" {
                    waiting += 1;
                } else if run.is_active() {
                    running += 1;
                }
            }
            if r.unseen.failed > 0
                || r.last_run
                    .as_ref()
                    .is_some_and(|run| run.has_error || run.status == "failed")
            {
                failed += 1;
            }
        }
        let (pill, tone) = if waiting > 0 {
            (
                if t.zh {
                    format!("{waiting} 待审批")
                } else {
                    format!("{waiting} waiting")
                },
                Some(t.c("warning")),
            )
        } else if running > 0 {
            (
                t.tr("Running", "运行中").to_owned(),
                Some(t.c("control-on")),
            )
        } else if failed > 0 {
            (
                if t.zh {
                    format!("{failed} 失败")
                } else {
                    format!("{failed} failed")
                },
                Some(t.c("danger")),
            )
        } else {
            (
                if t.zh {
                    format!("{active} 启用")
                } else {
                    format!("{active} active")
                },
                None,
            )
        };

        let inner = if size == WidgetSize::S4x1 {
            row()
                .w_full()
                .h(px(42.))
                .px(px(11.))
                .justify_between()
                .child(
                    row()
                        .gap(px(8.))
                        .child(icon(
                            "TimeScheduleIcon",
                            15.,
                            tone.unwrap_or_else(|| t.c("text-primary")),
                        ))
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-primary"))
                                .child(t.tr("Routines", "定时任务")),
                        ),
                )
                .child(
                    div()
                        .text_size(px(t.ui - 1.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(tone.unwrap_or_else(|| t.c("text-secondary")))
                        .child(pill),
                )
        } else {
            row()
                .w_full()
                .h(px(54.))
                .px(px(10.))
                .gap(px(8.))
                .child(icon(
                    "TimeScheduleIcon",
                    16.,
                    tone.unwrap_or_else(|| t.c("text-primary")),
                ))
                .child(
                    col()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-primary"))
                                .child(t.tr("Routines", "定时任务")),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(t.ui - 2.))
                                .text_color(tone.unwrap_or_else(|| t.c("text-secondary")))
                                .child(pill),
                        ),
                )
        };

        div().w_full().child(
            self.tile_surface(t, tone, editing)
                .id("tray-tile-routines")
                .role(Role::Button)
                .child(inner)
                .when(!editing, |el| {
                    el.on_click(cx.listener(|this, _, window, cx| {
                        this.close_tray_panel(cx);
                        this.navigate(Page::Routines, window, cx);
                    }))
                }),
        )
    }

    fn render_plugin_tile(
        &self,
        key: &str,
        entry: Option<&Entry>,
        size: WidgetSize,
        editing: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let raw_items = entry.map(|e| self.plugin_slot_items(e)).unwrap_or_default();
        let item = first_slot_item(&raw_items);
        let title = item
            .as_ref()
            .map(|i| i.text.clone())
            .or_else(|| entry.map(|e| e.title.clone()))
            .unwrap_or_else(|| t.tr("Plugin", "插件").to_owned());
        let note = match (entry, item.as_ref()) {
            (None, _) => t.tr("Off or removed", "已关闭或移除").to_owned(),
            (Some(e), Some(i)) => i.detail.clone().unwrap_or_else(|| e.plugin_name.clone()),
            (Some(e), None) => e.plugin_name.clone(),
        };
        let value = item.as_ref().and_then(|i| i.display_value());
        let tone_color = item.as_ref().and_then(|i| i.tone).map(|tone| tone.color(t));
        let progress = item.as_ref().and_then(|i| i.progress);
        let icon_name = if entry.is_none() {
            "Alert02Icon"
        } else {
            resolve_icon(item.as_ref(), entry.and_then(|e| e.icon.as_deref()))
        };
        let icon_color = tone_color.unwrap_or_else(|| {
            if entry.is_none() {
                t.c("text-tertiary")
            } else {
                t.c("text-primary")
            }
        });
        let target = match item.as_ref() {
            Some(it) => SlotItemTarget::Item(it.to_lead()),
            None => SlotItemTarget::Empty,
        };
        let owned_entry = entry.cloned();
        let tile_id = format!("tray-plugin-{key}");

        let body = if size == WidgetSize::S4x1 {
            row()
                .w_full()
                .h(px(42.))
                .px(px(11.))
                .justify_between()
                .gap(px(8.))
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .gap(px(8.))
                        .child(icon(icon_name, 15., icon_color))
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-primary"))
                                .child(title),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(t.ui - 2.))
                                .text_color(t.c("text-secondary"))
                                .child(note),
                        ),
                )
                .when_some(value, |el, val| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(t.ui - 1.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tone_color.unwrap_or_else(|| t.c("text-primary")))
                            .child(val),
                    )
                })
        } else {
            row()
                .w_full()
                .h(px(54.))
                .px(px(10.))
                .gap(px(8.))
                .child(icon(icon_name, 16., icon_color))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.))
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-primary"))
                                .child(title),
                        )
                        .child(
                            row()
                                .gap(px(5.))
                                .when_some(value, |el, val| {
                                    el.child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(t.ui - 2.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(
                                                tone_color.unwrap_or_else(|| t.c("text-primary")),
                                            )
                                            .child(val),
                                    )
                                })
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(t.ui - 2.))
                                        .text_color(t.c("text-secondary"))
                                        .child(note),
                                ),
                        ),
                )
        };

        let mut surface = self
            .tile_surface(t, tone_color, editing || owned_entry.is_none())
            .id(gpui::SharedString::from(tile_id))
            .role(Role::Button)
            .child(body);

        if let Some(pct) = progress {
            surface = surface.child(
                div().w_full().h(px(2.)).bg(t.c("bg-surface")).child(
                    div()
                        .h_full()
                        .w(gpui::relative((pct / 100.).clamp(0., 1.)))
                        .bg(tone_color.unwrap_or_else(|| t.c("control-on"))),
                ),
            );
        }

        if !editing && let Some(target_entry) = owned_entry {
            surface = surface.on_click(cx.listener(move |this, _, window, cx| {
                this.close_tray_panel(cx);
                this.invoke_plugin_slot_item(target_entry.clone(), target.clone(), window, cx);
            }));
        }

        div().w_full().child(surface)
    }

    fn render_add_widget_drawer(
        &self,
        items: &[WidgetItem],
        placed_keys: &HashSet<&str>,
        plugin_entries: &[&Entry],
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let active_preset = matching_preset(items);

        let mut presets = row().gap(px(4.));
        for preset in PresetId::ALL {
            let is_active = active_preset == Some(preset);
            presets = presets.child(
                div()
                    .id(("tray-preset", preset as usize))
                    .role(Role::Button)
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(6.))
                    .text_size(px(t.ui - 2.))
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_pointer()
                    .when(is_active, |el| {
                        el.bg(t.c("control-on-tint")).text_color(t.c("control-on"))
                    })
                    .when(!is_active, |el| {
                        el.bg(t.c("bg-subtle"))
                            .text_color(t.c("text-secondary"))
                            .hover(|s| s.bg(t.c("bg-selected")))
                    })
                    .child(preset.label(t.zh))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.apply_tray_preset(preset, cx);
                    })),
            );
        }

        let mut candidates: Vec<(WidgetKind, &'static str, String, String, String)> = Vec::new();
        for kind in BuiltinKind::ALL {
            if placed_keys.contains(kind.as_wire()) {
                continue;
            }
            let sizes = kind
                .allowed_sizes()
                .iter()
                .map(|s| s.chip_label(t.zh))
                .collect::<Vec<_>>()
                .join("·");
            candidates.push((
                WidgetKind::Builtin(kind),
                kind.icon(),
                kind.name(t.zh).to_owned(),
                kind.description(t.zh).to_owned(),
                sizes,
            ));
        }
        for entry in plugin_entries {
            if placed_keys.contains(entry.key.as_str()) {
                continue;
            }
            let sub = if t.zh {
                format!("来自 {}", entry.plugin_name)
            } else {
                format!("From {}", entry.plugin_name)
            };
            candidates.push((
                WidgetKind::Plugin(entry.key.clone()),
                resolve_icon(None, entry.icon.as_deref()),
                entry.title.clone(),
                sub,
                "2×1·4×1".to_owned(),
            ));
        }

        let mut list = col().w_full().gap(px(4.));
        if candidates.is_empty() {
            list = list.child(
                div()
                    .py(px(12.))
                    .text_center()
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("All widgets are on your panel", "所有小组件均已添加到面板")),
            );
        } else {
            for (idx, (kind, icon_name, name, desc, sizes)) in candidates.into_iter().enumerate() {
                list = list.child(
                    row()
                        .w_full()
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(8.))
                        .bg(t.c("bg-subtle"))
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            row()
                                .flex_1()
                                .min_w_0()
                                .gap(px(8.))
                                .child(icon(icon_name, 14., t.c("text-secondary")))
                                .child(
                                    col()
                                        .flex_1()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(t.ui - 1.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("text-primary"))
                                                .child(name),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(t.ui - 2.))
                                                .text_color(t.c("text-secondary"))
                                                .child(desc),
                                        ),
                                ),
                        )
                        .child(
                            row()
                                .flex_shrink_0()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .text_size(px(t.ui - 2.5))
                                        .text_color(t.c("text-tertiary"))
                                        .child(sizes),
                                )
                                .child(
                                    row()
                                        .id(("tray-add-widget", idx))
                                        .role(Role::Button)
                                        .aria_label(t.tr("Add", "添加"))
                                        .size(px(22.))
                                        .justify_center()
                                        .rounded(px(6.))
                                        .bg(t.c("bg-surface"))
                                        .border_1()
                                        .border_color(t.c("border-default"))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(t.c("bg-selected")))
                                        .child(icon("PlusSignIcon", 12., t.c("text-primary")))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.add_tray_widget(kind.clone(), cx);
                                        })),
                                ),
                        ),
                );
            }
        }

        col()
            .w_full()
            .pt(px(8.))
            .gap(px(8.))
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(t.ui - 2.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Presets", "预设")),
                    )
                    .child(presets),
            )
            .child(list)
    }

    fn render_tray_footer(
        &self,
        editing: bool,
        drawer_open: bool,
        avail_count: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let footer = row()
            .w_full()
            .px(px(10.))
            .py(px(8.))
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .justify_between();

        if editing {
            let add_label = if drawer_open {
                t.tr("Close", "收起").to_owned()
            } else if avail_count > 0 {
                format!("{} ({avail_count})", t.tr("Add", "添加"))
            } else {
                t.tr("Add", "添加").to_owned()
            };
            return footer
                .child(
                    row()
                        .id("tray-footer-add")
                        .role(Role::Button)
                        .gap(px(4.))
                        .px(px(8.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .bg(t.c("bg-subtle"))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-selected")))
                        .text_size(px(t.ui - 1.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(icon(
                            if drawer_open {
                                "Cancel01Icon"
                            } else {
                                "PlusSignIcon"
                            },
                            11.,
                            t.c("text-primary"),
                        ))
                        .child(add_label)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_settings.desktop.widgets.drawer_open =
                                !this.live_settings.desktop.widgets.drawer_open;
                            cx.notify();
                        })),
                )
                .child(
                    row()
                        .gap(px(6.))
                        .child(
                            row()
                                .id("tray-footer-reset")
                                .role(Role::Button)
                                .gap(px(4.))
                                .px(px(7.))
                                .py(px(4.))
                                .rounded(px(6.))
                                .cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-subtle")))
                                .text_size(px(t.ui - 1.5))
                                .text_color(t.c("text-secondary"))
                                .child(icon("RefreshIcon", 12., t.c("text-secondary")))
                                .child(t.tr("Reset", "重置"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.apply_tray_preset(PresetId::Balanced, cx);
                                })),
                        )
                        .child(
                            div()
                                .id("tray-footer-done")
                                .role(Role::Button)
                                .px(px(10.))
                                .py(px(4.))
                                .rounded(px(6.))
                                .bg(t.c("control-on-tint"))
                                .cursor_pointer()
                                .text_size(px(t.ui - 1.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("control-on"))
                                .child(t.tr("Done", "完成"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.live_settings.desktop.widgets.drawer_open = false;
                                    this.live_settings.desktop.widgets.editing = false;
                                    cx.notify();
                                })),
                        ),
                );
        }

        let settings_kbd = if cfg!(target_os = "macos") {
            "⌘,"
        } else {
            "Ctrl+,"
        };
        footer
            .child(
                row()
                    .id("tray-footer-settings")
                    .role(Role::Button)
                    .gap(px(5.))
                    .px(px(7.))
                    .py(px(4.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-subtle")))
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("text-secondary"))
                    .child(t.tr("Settings…", "设置…"))
                    .child(
                        div()
                            .text_size(px(t.ui - 2.5))
                            .text_color(t.c("text-tertiary"))
                            .child(settings_kbd),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_tray_panel(cx);
                        this.navigate(Page::Settings, window, cx);
                    })),
            )
            .child(
                row()
                    .gap(px(6.))
                    .child(
                        row()
                            .id("tray-footer-edit")
                            .role(Role::Button)
                            .gap(px(4.))
                            .px(px(7.))
                            .py(px(4.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-subtle")))
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("text-secondary"))
                            .child(icon("SlidersHorizontalIcon", 12., t.c("text-secondary")))
                            .child(t.tr("Edit", "编辑"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_settings.desktop.widgets.editing = true;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id("tray-footer-quit")
                            .role(Role::Button)
                            .px(px(7.))
                            .py(px(4.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-subtle")))
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr("Quit", "退出"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_tray_panel(cx);
                                if this.can_quit_window(window, cx) {
                                    window.remove_window();
                                }
                            })),
                    ),
            )
    }
}

fn format_usd(amount: f64) -> String {
    if amount >= 100. {
        format!("${amount:.0}")
    } else if amount >= 10. {
        format!("${amount:.1}")
    } else {
        format!("${amount:.2}")
    }
}

fn format_compact_tokens(tokens: f64) -> String {
    if tokens >= 1_000_000_000. {
        format!("{:.1}B", tokens / 1_000_000_000.)
    } else if tokens >= 1_000_000. {
        format!("{:.1}M", tokens / 1_000_000.)
    } else if tokens >= 1_000. {
        format!("{:.1}K", tokens / 1_000.)
    } else {
        format!("{}", tokens.round() as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_usd_and_token_figures_compactly() {
        assert_eq!(format_usd(0.42), "$0.42");
        assert_eq!(format_usd(12.34), "$12.3");
        assert_eq!(format_usd(128.9), "$129");
        assert_eq!(format_compact_tokens(850.), "850");
        assert_eq!(format_compact_tokens(14_200.), "14.2K");
        assert_eq!(format_compact_tokens(2_450_000.), "2.5M");
        assert_eq!(format_compact_tokens(1_200_000_000.), "1.2B");
    }
}
