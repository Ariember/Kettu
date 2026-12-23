//! The toolbar preview and the physical title bar share their order and fold rules.
use super::*;
use crate::sidebar::{SIDEBAR_PAGES, page_icon};
use gpui::{CursorStyle, DragMoveEvent, Empty, KeyDownEvent};

const MAC: bool = cfg!(target_os = "macos");

#[derive(Clone, Copy, PartialEq, Eq)]
enum Group {
    Sidebar,
    Toolbar,
}

#[derive(Clone, Copy)]
struct Slot(Group, usize);

fn move_page(order: &mut [SidebarPage; 6], from: usize, to: usize) {
    if from >= order.len() || to >= order.len() {
        return;
    }
    if from < to {
        order[from..=to].rotate_left(1);
    } else if to < from {
        order[to..=from].rotate_right(1);
    }
}

impl Workbench {
    fn move_setting(&mut self, Slot(group, from): Slot, to: usize, cx: &mut Context<Self>) {
        self.settings.appearance.toolbar_preview = None;
        match group {
            Group::Toolbar => self.settings.toolbar.reorder(from, to, MAC),
            Group::Sidebar => move_page(&mut self.settings.sidebar_order, from, to),
        }
        self.sync_live_settings(cx);
        cx.notify();
    }
}

fn target(
    row: Stateful<Div>,
    t: Theme,
    Slot(group, to): Slot,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    row.drag_over::<Slot>(move |style, source, _, _| {
        if source.0 != group || source.1 == to {
            style
        } else {
            style.bg(t.c("control-on-tint"))
        }
    })
    .on_drag_move::<Slot>(
        cx.listener(move |this, event: &DragMoveEvent<Slot>, _, cx| {
            if group != Group::Toolbar || !event.bounds.contains(&event.event.position) {
                return;
            }
            let Slot(origin, from) = *event.drag(cx);
            let hover = (origin == group && from != to).then_some((from, to));
            if this.settings.appearance.toolbar_preview != hover {
                this.settings.appearance.toolbar_preview = hover;
                cx.notify();
            }
        }),
    )
    .on_drop(cx.listener(move |this, source: &Slot, _, cx| {
        if source.0 == group {
            this.move_setting(*source, to, cx);
        }
    }))
}

fn grip(t: Theme, slot: Slot, name: &'static str, cx: &mut Context<Workbench>) -> Stateful<Div> {
    let (key, label) = match slot.0 {
        Group::Sidebar => ("sidebar-grip", t.setting("appearance.sidebarPages.move")),
        Group::Toolbar => ("toolbar-grip", t.setting("appearance.toolbar.move")),
    };
    let title = label.replace("{{name}}", name);
    row()
        .id((key, slot.1))
        .role(Role::Button)
        .aria_label(title.clone())
        .size(px(24.))
        .flex_none()
        .justify_center()
        .rounded(px(6.))
        .focusable()
        .tab_stop(true)
        .cursor(CursorStyle::OpenHand)
        .focus_visible(|s| s.bg(t.c("control-on-tint")))
        .hover(|s| s.bg(t.c("shell-hover")))
        .tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
        .on_drag(slot, |_, _, _, cx| cx.new(|_| Empty))
        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
            let to = match event.keystroke.key.as_str() {
                "up" => slot.1.saturating_sub(1),
                "down" => slot.1 + 1,
                _ => return,
            };
            cx.stop_propagation();
            this.move_setting(slot, to, cx);
        }))
        .child(icon("DragDropVerticalIcon", 16., t.c("shell-faint")))
}

struct Item {
    id: &'static str,
    label: &'static str,
    glyph: &'static str,
    slot: Option<Slot>,
}

fn line(
    this: &Workbench,
    item: Item,
    end: impl IntoElement,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let t = this.theme;
    let Item {
        id,
        label,
        glyph,
        slot,
    } = item;
    let mut line = row()
        .id(id)
        .min_h(px(44.))
        .py(px(6.))
        .pl(px(8.))
        .pr(px(16.))
        .gap(px(8.));
    if let Some(slot) = slot {
        line = target(line, t, slot, cx).child(grip(t, slot, label, cx));
    } else {
        line = line.child(div().w(px(24.)).flex_none());
    }
    let line = line
        .child(icon(glyph, 16., t.c("shell-muted")))
        .when(id == "appearance-toolbar-history", |el| {
            el.child(
                div()
                    .ml(px(-8.))
                    .child(icon("ArrowRight01Icon", 16., t.c("shell-muted"))),
            )
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .font_weight(FontWeight::MEDIUM)
                .text_size(px(13.))
                .text_color(t.c("shell-ink"))
                .child(label),
        )
        .child(end);
    this.settings.row_state().apply(line, id, t, false, label)
}

fn restore(this: &Workbench, group: Group, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let (id, label, disabled) = match group {
        Group::Toolbar => (
            "toolbar-restore",
            t.setting("appearance.toolbar.restore"),
            this.settings.toolbar.is_default(MAC),
        ),
        Group::Sidebar => (
            "sidebar-restore",
            t.setting("appearance.sidebarPages.restore"),
            this.settings.sidebar_order == SidebarPage::ALL
                && this.settings.sidebar_pages.iter().all(|&shown| shown),
        ),
    };
    row()
        .min_h(px(48.))
        .px(px(16.))
        .py(px(9.))
        .border_t(px(0.5))
        .border_color(t.c("border-subtle"))
        .child(
            row()
                .id(id)
                .role(Role::Button)
                .aria_label(label)
                .px(px(11.))
                .h(px(30.))
                .rounded(px(7.))
                .border_1()
                .border_color(t.c("border-default"))
                .bg(t.c("bg-surface"))
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-ink"))
                .when(disabled, |el| el.opacity(0.45))
                .when(!disabled, |el| {
                    el.cursor_pointer()
                        .focusable()
                        .tab_stop(true)
                        .hover(|s| s.bg(t.c("shell-hover")))
                        .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            match group {
                                Group::Toolbar => {
                                    this.settings.toolbar = Toolbar::default();
                                }
                                Group::Sidebar => {
                                    this.settings.sidebar_order = SidebarPage::ALL;
                                    this.settings.sidebar_pages.fill(true);
                                }
                            }
                            this.sync_live_settings(cx);
                            cx.notify();
                        }))
                })
                .child(label),
        )
}

fn preview(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let width = this.layout.sidebar;
    let mut layout = this.settings.toolbar.clone();
    if let Some((from, to)) = this.settings.appearance.toolbar_preview
        && cx.has_active_drag()
    {
        layout.reorder(from, to, MAC);
    }
    let folded = layout.fold(width, MAC, None);
    let glyph = |name, width| {
        row()
            .w(px(width))
            .flex_none()
            .justify_center()
            .child(icon(name, 16., t.c("shell-muted")))
    };
    let mut side = row()
        .flex_none()
        .w(px(width))
        .h_full()
        .px(px(8.))
        .overflow_hidden();
    if MAC {
        side = side.child(
            row().w(px(84.)).gap(px(8.)).children(
                [0xff5f57, 0xfebc2e, 0x28c840]
                    .map(|color| div().size(px(12.)).rounded_full().bg(gpui::rgb(color))),
            ),
        );
    }
    side = side.child(glyph("SidebarLeftIcon", 30.));
    if layout.visible(ToolbarItem::History) {
        side = side
            .child(glyph("ArrowLeft01Icon", 24.))
            .child(glyph("ArrowRight01Icon", 24.).opacity(0.5));
    }
    side = side
        .children(folded.left.into_iter().map(|item| glyph(item.glyph(), 26.)))
        .child(div().flex_1().min_w(px(6.)));
    if !folded.more.is_empty() {
        side = side.child(glyph("MoreHorizontalIcon", 28.));
    }
    side = side.children(
        folded
            .right
            .into_iter()
            .map(|item| glyph(item.glyph(), 28.).ml(px(2.))),
    );
    row()
        .flex_wrap()
        .gap(px(14.))
        .py(px(12.))
        .px(px(16.))
        .child(
            row()
                .w(px(width + 68.))
                .h(px(50.))
                .max_w_full()
                .overflow_hidden()
                .rounded(px(8.))
                .bg(t.c("bg-sidebar"))
                .border(px(0.5))
                .border_color(t.c("border-strong"))
                .child(side)
                .child(
                    div()
                        .flex_1()
                        .h_full()
                        .pt(px(6.))
                        .child(div().size_full().rounded_tl(px(10.)).bg(t.c("bg-app"))),
                ),
        )
        .child(
            div()
                .text_size(px(12.))
                .text_color(t.c("shell-faint"))
                .child(t.setting("appearance.toolbar.previewNote")),
        )
}

pub(super) fn toolbar(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let zone = |id, title: &'static str, note: &'static str| {
        row()
            .id(id)
            .px(px(8.))
            .pt(px(12.))
            .pb(px(4.))
            .gap(px(8.))
            .text_size(px(12.))
            .line_height(px(16.))
            .border_t(px(0.5))
            .border_color(t.c("border-subtle"))
            .child(
                div()
                    .text_color(t.c("shell-muted"))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .text_color(t.c("shell-faint"))
                    .child(note),
            )
    };
    let left = if MAC {
        t.setting("appearance.toolbar.leftNote")
    } else {
        t.setting("appearance.toolbar.leftNoteBand")
    };
    let toggle = Item {
        id: "appearance-toolbar-toggle",
        label: t.setting("appearance.toolbar.items.toggle"),
        glyph: "SidebarLeftIcon",
        slot: None,
    };
    let mut sheet = card(t, false)
        .child(preview(this, cx))
        .child(zone(
            "toolbar-zone-left",
            t.setting("appearance.toolbar.left"),
            left,
        ))
        .child(line(
            this,
            toggle,
            div()
                .text_size(px(12.))
                .text_color(t.c("shell-faint"))
                .child(t.setting("appearance.toolbar.alwaysShown")),
            cx,
        ));
    let items = std::iter::once((None, Some(ToolbarItem::History))).chain(
        this.settings
            .toolbar
            .entries(MAC)
            .into_iter()
            .enumerate()
            .map(|(i, item)| (Some(Slot(Group::Toolbar, i)), item)),
    );
    for (slot, item) in items {
        if let Some(item) = item {
            let label = item.label(t);
            let toggle = switch_btn(
                t,
                ("toggle-toolbar", item as usize),
                this.settings.toolbar.visible(item),
                false,
                cx,
                move |this, _, cx| {
                    this.settings.toolbar.toggle(item);
                    this.sync_live_settings(cx);
                    cx.notify();
                },
            )
            .aria_label(label);
            sheet = sheet.child(line(
                this,
                Item {
                    id: item.row(),
                    label,
                    glyph: item.glyph(),
                    slot,
                },
                toggle,
                cx,
            ));
        } else if let Some(slot) = slot {
            let right = zone(
                "toolbar-zone-right",
                t.setting("appearance.toolbar.right"),
                t.setting("appearance.toolbar.rightNote"),
            );
            sheet = sheet.child(target(right, t, slot, cx));
        }
    }
    sheet.child(restore(this, Group::Toolbar, cx))
}

fn sidebar_style_preview(t: Theme, activity: bool) -> Div {
    let line = |w: f32, active: bool| {
        row()
            .gap(px(4.))
            .child(
                div()
                    .size(px(5.))
                    .rounded(px(1.5))
                    .bg(if active {
                        t.c("control-on")
                    } else {
                        t.c("shell-faint")
                    })
                    .opacity(if active { 0.9 } else { 0.5 }),
            )
            .child(
                div()
                    .h(px(3.5))
                    .w(px(w))
                    .rounded_full()
                    .bg(if active {
                        t.c("shell-ink")
                    } else {
                        t.c("shell-muted")
                    })
                    .opacity(if active { 0.7 } else { 0.35 }),
            )
    };
    let main = col()
        .flex_1()
        .h_full()
        .p(px(7.))
        .gap(px(5.))
        .bg(t.c("bg-app"))
        .child(
            div()
                .h(px(4.5))
                .w(px(36.))
                .rounded_full()
                .bg(t.c("shell-ink"))
                .opacity(0.45),
        )
        .child(
            div()
                .h(px(3.5))
                .w(px(54.))
                .rounded_full()
                .bg(t.c("shell-muted"))
                .opacity(0.25),
        )
        .child(
            div()
                .h(px(3.5))
                .w(px(42.))
                .rounded_full()
                .bg(t.c("shell-muted"))
                .opacity(0.25),
        )
        .child(
            div()
                .mt_auto()
                .h(px(12.))
                .w_full()
                .rounded(px(4.))
                .bg(t.c("shell-card"))
                .border(px(0.5))
                .border_color(t.c("border-subtle")),
        );
    let mut frame = row()
        .w_full()
        .h(px(72.))
        .overflow_hidden()
        .rounded(px(7.))
        .bg(t.c("bg-sidebar"))
        .border(px(0.5))
        .border_color(t.c("border-default"));
    if activity {
        frame = frame
            .child(
                col()
                    .w(px(16.))
                    .h_full()
                    .py(px(6.))
                    .items_center()
                    .gap(px(4.))
                    .border_r(px(0.5))
                    .border_color(t.c("border-subtle"))
                    .children((0..4).map(|i| {
                        div().size(px(7.)).rounded(px(2.)).bg(if i == 1 {
                            t.c("control-on")
                        } else {
                            t.c("shell-faint")
                        })
                    })),
            )
            .child(
                col()
                    .w(px(46.))
                    .h_full()
                    .p(px(5.))
                    .gap(px(4.))
                    .border_r(px(0.5))
                    .border_color(t.c("border-subtle"))
                    .child(line(24., true))
                    .child(line(20., false))
                    .child(div().h(px(0.5)).w_full().bg(t.c("border-subtle")))
                    .child(line(26., false))
                    .child(line(18., false)),
            );
    } else {
        frame = frame.child(
            col()
                .w(px(56.))
                .h_full()
                .p(px(5.))
                .gap(px(3.5))
                .border_r(px(0.5))
                .border_color(t.c("border-subtle"))
                .child(line(30., false))
                .child(line(24., false))
                .child(line(28., false))
                .child(div().h(px(0.5)).w_full().bg(t.c("border-subtle")))
                .child(line(26., true))
                .child(line(22., false)),
        );
    }
    frame.child(main)
}

fn sidebar_style_picker(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let activity = this.settings.activity_sidebar;
    let narrow = this.settings.narrow_page;
    let mut wrap = if narrow { col() } else { row().items_stretch() }.gap(px(10.));
    for option in [false, true] {
        let selected = activity == option;
        let key = if option { "activity" } else { "classic" };
        let name = t.setting(&format!("appearance.sidebarStyle.{key}.name"));
        let desc = t.setting(&format!("appearance.sidebarStyle.{key}.description"));
        wrap = wrap.child(
            tile(t, ("sidebar-style", usize::from(option)), name, selected)
                .items_start()
                .child(sidebar_style_preview(t, option))
                .child(tile_label(t, name, selected, None))
                .child(
                    div()
                        .text_size(px(11.5))
                        .line_height(px(15.))
                        .text_color(t.c("shell-muted"))
                        .child(desc),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.settings.activity_sidebar != option {
                        this.settings.activity_sidebar = option;
                        this.sync_live_settings(cx);
                        cx.notify();
                    }
                })),
        );
    }
    wrap
}

pub(super) fn sidebar(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let s = &this.settings;
    let state = s.row_state();
    let hover_desc = if s.activity_sidebar {
        t.setting("appearance.sidebarHover.descriptionActivity")
    } else {
        t.setting("appearance.sidebarHover.description")
    };
    let pages_heading = if s.activity_sidebar {
        t.setting("appearance.sidebarPages.headingActivity")
    } else {
        t.setting("appearance.sidebarPages.headingClassic")
    };
    let pages_desc = if s.activity_sidebar {
        t.setting("appearance.sidebarPages.descriptionActivity")
    } else {
        t.setting("appearance.sidebarPages.descriptionClassic")
    };
    let mut sheet = card(t, false)
        .child(setting_block_row(
            t,
            ("appearance-sidebar-style", state, true),
            (
                t.setting("appearance.sidebarStyle.name"),
                Some(t.setting("appearance.sidebarStyle.description")),
            ),
            None,
            sidebar_style_picker(this, cx),
        ))
        .child(setting_row(
            t,
            "appearance-sidebar-hover",
            state,
            false,
            t.setting("appearance.sidebarHover.name"),
            Some(hover_desc),
            switch_btn(
                t,
                "sw-sidebar-hover",
                s.hover_open_sidebar,
                false,
                cx,
                |this, _, cx| {
                    this.settings.hover_open_sidebar = !this.settings.hover_open_sidebar;
                    this.sync_live_settings(cx);
                    cx.notify();
                },
            ),
        ))
        .child(setting_row(
            t,
            "appearance-sidebar-auto-follow",
            state,
            false,
            t.setting("appearance.sidebarAutoFollow.name"),
            Some(t.setting("appearance.sidebarAutoFollow.description")),
            switch_btn(
                t,
                "sw-sidebar-follow",
                s.sidebar_auto_follow,
                false,
                cx,
                |this, _, cx| {
                    this.settings.sidebar_auto_follow = !this.settings.sidebar_auto_follow;
                    this.sync_live_settings(cx);
                    cx.notify();
                },
            ),
        ))
        .child(setting_row(
            t,
            "appearance-sidebar-activity-time",
            state,
            false,
            t.setting("appearance.sidebarActivityTime.name"),
            Some(t.setting("appearance.sidebarActivityTime.description")),
            switch_btn(
                t,
                "sw-sidebar-activity-time",
                s.sidebar_activity_time,
                false,
                cx,
                |this, _, cx| {
                    this.settings.sidebar_activity_time = !this.settings.sidebar_activity_time;
                    this.sync_live_settings(cx);
                    cx.notify();
                },
            ),
        ))
        .child(setting_row(
            t,
            "appearance-close-side-panel-with-last-tab",
            state,
            false,
            t.setting("appearance.closeSidePanelWithLastTab.name"),
            Some(t.setting("appearance.closeSidePanelWithLastTab.description")),
            switch_btn(
                t,
                "sw-close-last-tab",
                s.collapse_empty_panel,
                false,
                cx,
                |this, _, cx| {
                    this.settings.collapse_empty_panel = !this.settings.collapse_empty_panel;
                    this.sync_live_settings(cx);
                    cx.notify();
                },
            ),
        ))
        .child(setting_row(
            t,
            "appearance-sidebar-pins",
            state,
            false,
            t.setting("appearance.sidebarArrangement.name"),
            Some(t.setting("appearance.sidebarArrangement.description")),
            crate::settings::controls::segmented_small(
                t,
                "seg-sidebar-pins",
                s.flat_sidebar,
                &[
                    (
                        false,
                        t.setting("appearance.sidebarArrangement.byHost.name"),
                    ),
                    (true, t.setting("appearance.sidebarArrangement.flat.name")),
                ],
                cx,
                |this, global, _, cx| {
                    this.settings.flat_sidebar = global;
                    this.sync_live_settings(cx);
                    cx.notify();
                },
            ),
        ))
        .child(
            col()
                .px(px(16.))
                .pt(px(12.))
                .pb(px(6.))
                .gap(px(2.))
                .border_t(px(0.5))
                .border_color(t.c("border-subtle"))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("shell-muted"))
                        .child(pages_heading),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .line_height(px(16.))
                        .text_color(t.c("shell-faint"))
                        .child(pages_desc),
                ),
        );
    for (index, page) in s.sidebar_order.into_iter().enumerate() {
        let idx = page.index();
        if !super::super::client_pages::sidebar_page_pill_visible(idx, this.live.is_some()) {
            continue;
        }
        let nav = SIDEBAR_PAGES[idx];
        let label = page.label(t);
        let item = Item {
            label,
            id: page.row(),
            glyph: page_icon(nav),
            slot: Some(Slot(Group::Sidebar, index)),
        };
        let toggle = switch_btn(
            t,
            ("toggle-sidebar-page", idx),
            s.sidebar_pages[idx],
            false,
            cx,
            move |this, _, cx| {
                this.settings.sidebar_pages[idx] = !this.settings.sidebar_pages[idx];
                this.sync_live_settings(cx);
                cx.notify();
            },
        )
        .aria_label(label);
        sheet = sheet.child(line(this, item, toggle, cx));
    }
    sheet.child(restore(this, Group::Sidebar, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reordering_does_not_change_visibility_or_remove_intermediate_pages() {
        let mut order = SidebarPage::ALL;
        move_page(&mut order, 5, 1);
        assert_eq!(order[1], SidebarPage::RemoteDesktop);
        assert_eq!(order[2], SidebarPage::Artifacts);
        move_page(&mut order, 1, 5);
        assert_eq!(order, SidebarPage::ALL);
        move_page(&mut order, 3, 6);
        assert_eq!(order, SidebarPage::ALL);
    }
}
