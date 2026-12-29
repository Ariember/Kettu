//! The native side panel keeps tab order per conversation. Only the tab strip
//! scrolls, so the add, expand and hide controls stay reachable on narrow sheets.
mod presentation;

use super::{TOOL_GAP, TOOL_SIZE, tool_button};
use crate::{
    Page, Pane, Workbench,
    artifacts_live::{
        ArtifactContent, ArtifactDetail, ArtifactSummary, LiveKind, deck::session_slides,
    },
    layout::HEADER,
    ui::{Theme, col, icon, motion, row, test_target},
};
use gpui::{
    Anchor, Animation, AnimationExt, AnyElement, Bounds, Context, Div, FocusHandle, KeyDownEvent,
    MouseButton, MouseDownEvent, Pixels, Point, Render, Role, ScrollHandle, SharedString, Window,
    WindowControlArea, anchored, deferred, div, prelude::*, px,
};
use gpui_component::tooltip::Tooltip;
use std::{cell::Cell, rc::Rc};

#[derive(Default)]
pub(crate) struct TabStrip {
    pub(crate) focus: Option<FocusHandle>,
    pub(crate) used: bool,
    scroll: ScrollHandle,
    last: Option<StripLayout>,
    tab_focus: Vec<(Pane, FocusHandle)>,
    count_focus: Option<FocusHandle>,
    hovered: Option<Pane>,
    menu: Option<Menu>,
    menu_scroll: ScrollHandle,
    highlighted: usize,
    seen_board: presentation::BoardActivity,
    menu_fill: motion::GlideFill,
}

#[derive(PartialEq)]
struct StripLayout {
    owner: usize,
    active: Pane,
    room: u32,
    widths: Vec<(Pane, u32)>,
}

#[derive(Clone, Copy)]
struct Menu {
    at: Point<Pixels>,
    tab: Option<Pane>,
    owner: usize,
}

#[derive(Clone, Copy)]
enum Action {
    Open(Pane),
    MoveTerminalBottom,
    CloseTerminals,
    Close(Pane),
    Others(Pane),
    Right(Pane),
}

impl Action {
    fn available(self, tabs: &[Pane]) -> bool {
        match self {
            Self::Others(_) => tabs.len() > 1,
            Self::Right(tab) => tabs.last() != Some(&tab),
            _ => true,
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Open(tab) => tab.icon(),
            Self::MoveTerminalBottom => "SidebarBottomIcon",
            Self::Close(_) => "Cancel01Icon",
            Self::Right(_) => "ArrowRight01Icon",
            Self::Others(_) | Self::CloseTerminals => "CancelCircleIcon",
        }
    }

    fn group(self, t: Theme) -> Option<&'static str> {
        match self {
            Self::Open(Pane::Terminal) => Some(t.tr("Terminals", "终端")),
            Self::Open(Pane::Devices) => Some(t.tr("Devices", "设备")),
            Self::Open(_) => Some(t.tr("Panels", "面板")),
            _ => None,
        }
    }
}

impl TabStrip {
    pub(crate) fn dismiss(&mut self) {
        self.menu = None;
    }

    fn handle(&mut self, tab: Pane, cx: &mut Context<Workbench>) -> FocusHandle {
        if let Some((_, focus)) = self.tab_focus.iter().find(|(p, _)| *p == tab) {
            return focus.clone();
        }
        let focus = cx.focus_handle();
        self.tab_focus.push((tab, focus.clone()));
        focus
    }
}

const TAB_GAP: f32 = 3.;
const TAB_INSET: f32 = 4.;
const ICON_TAB: f32 = 28.;
const TITLED_TAB_MIN: f32 = 88.;
// Keep the icon and the close button independently clickable at minimum width.
const ICON_AND_CLOSE: f32 = 6. + 16. + 4. + 18. + 4.;

fn tool_size(t: Theme) -> f32 {
    (TOOL_SIZE * t.ui_scale()).round().clamp(22., HEADER)
}

fn tab_button(
    id: &'static str,
    name: &'static str,
    label: &'static str,
    t: Theme,
    width: f32,
) -> gpui::Stateful<Div> {
    tool_button(id, label, t)
        .group(id)
        .w(px(width))
        .h(px(tool_size(t)))
        .hover(|s| s.bg(t.c("pane-tab-tool-hover")))
        .active(|s| s.bg(t.c("shell-select")))
        .child(
            icon(name, 16., t.c("pane-tab-icon"))
                .group_hover(id, |s| s.text_color(t.c("pane-tab-ink-active"))),
        )
}

fn close_opacity(
    tab: Pane,
    active: bool,
    revealed: bool,
    panel_moving: bool,
    t: Theme,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> f32 {
    let alpha = if revealed {
        1.
    } else if active {
        0.54
    } else {
        0.
    };
    let now = cx.background_executor().now();
    let state = window.use_keyed_state(("tab-close-fade", tab as usize), cx, |_, _| {
        Cell::new(motion::Tween::new([alpha], now))
    });
    let mut fade = state.read(cx).get();
    let ([value], moving) = fade.sample(
        [alpha],
        now,
        if revealed { 140. } else { 120. },
        [0.22, 1., 0.36, 1.],
        t.reduce_motion,
    );
    state.read(cx).set(fade);
    if moving && !panel_moving {
        window.request_animation_frame();
    }
    value
}

// Match computeTabRowFit. Preserve the selected title, let the shorter
// neighbours occupy their natural widths and cap only the longer titles.
fn fit(widths: &[f32], selected: usize, room: f32) -> Option<f32> {
    let mut budget = room
        - widths.get(selected).copied().unwrap_or(0.)
        - TAB_GAP * widths.len().saturating_sub(1) as f32;
    let mut rest: Vec<_> = widths
        .iter()
        .copied()
        .enumerate()
        .filter_map(|(i, width)| (i != selected).then_some(width))
        .collect();
    rest.sort_by(f32::total_cmp);
    for (index, width) in rest.iter().enumerate() {
        let count = (rest.len() - index) as f32;
        if width * count > budget {
            let cap = (budget / count).floor();
            return (cap >= 72.).then_some(cap);
        }
        budget -= width;
    }
    Some(f32::INFINITY)
}

struct Drag {
    session: usize,
    pane: Pane,
}
struct DragView(Theme, SharedString);

impl Render for DragView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        row()
            .h(px(30.))
            .px(px(10.))
            .rounded(px(8.))
            .bg(self.0.c("pane-tab-card"))
            .text_color(self.0.c("pane-tab-ink-active"))
            .shadow_md()
            .child(self.1.clone())
    }
}

fn live_deck_title<'a>(
    session_key: Option<&str>,
    active_session_key: Option<&str>,
    active_artifact_id: Option<&str>,
    remembered_artifact_id: Option<&str>,
    detail: Option<&'a ArtifactDetail>,
    items: &'a [ArtifactSummary],
) -> Option<&'a str> {
    let session_key = session_key?;
    if active_session_key == Some(session_key)
        && let Some(detail) = detail
        && detail.summary.deleted_at.is_none()
        && detail.summary.kind == LiveKind::Slides
        && detail.summary.supported
        && detail.summary.session_id.as_deref() == Some(session_key)
    {
        let title = detail.title.trim();
        if !title.is_empty() {
            return Some(title);
        }
        let summary_title = detail.summary.title.trim();
        if !summary_title.is_empty() {
            return Some(summary_title);
        }
        if let ArtifactContent::Slides {
            deck_title: Some(deck_title),
            ..
        } = &detail.content
        {
            let deck_title = deck_title.trim();
            if !deck_title.is_empty() {
                return Some(deck_title);
            }
        }
    }
    let slides = session_slides(items, session_key);
    let preferred_id = if active_session_key == Some(session_key) {
        active_artifact_id.or(remembered_artifact_id)
    } else {
        None
    };
    if let Some(id) = preferred_id
        && let Some(item) = slides.iter().copied().find(|item| item.id == id)
    {
        let title = item.title.trim();
        if !title.is_empty() {
            return Some(title);
        }
    }
    slides
        .first()
        .map(|item| item.title.trim())
        .filter(|title| !title.is_empty())
}

fn filter_visible_side_tabs(tabs: &[Pane], hide_terminal: bool, remote: bool) -> Vec<Pane> {
    tabs.iter()
        .copied()
        .filter(|&p| {
            (!hide_terminal || p != Pane::Terminal) && (!remote || p.available_in_remote())
        })
        .collect()
}

impl Workbench {
    pub(crate) fn live_deck_label(&self) -> SharedString {
        let fallback = self.theme.tr("Slides", "幻灯片");
        let Some(session_key) = self.current_local_live_session_key() else {
            return fallback.into();
        };
        let deck = &self.live_artifacts.deck;
        let remembered = (deck.active_session_key.as_deref() == Some(session_key))
            .then(|| deck.current_selection().artifact_id)
            .flatten();
        live_deck_title(
            Some(session_key),
            deck.active_session_key.as_deref(),
            deck.active_artifact_id.as_deref(),
            remembered.as_deref(),
            deck.detail.as_ref(),
            &self.live_artifacts.items,
        )
        .map_or_else(|| fallback.into(), |title| title.to_owned().into())
    }

    fn label_for_tab(&self, tab: Pane) -> SharedString {
        if tab == Pane::Diff {
            let file = if self.live.is_some() {
                self.live_diff_title()
            } else {
                self.working_title()
            };
            if let Some(file) = file {
                return file.to_owned().into();
            }
            return tab.label(self.theme).into();
        }
        if tab == Pane::Deck && self.live.is_some() {
            return self.live_deck_label();
        }
        if tab == Pane::Git && self.turn_review_title().is_some() {
            return self.theme.tr("Turn changes", "本轮改动").into();
        }
        if tab == Pane::Plugin {
            return self.active_plugin_pane_tab_label();
        }
        tab.label(self.theme).into()
    }

    fn close_surface(&mut self, tab: Pane, window: &mut Window, cx: &mut Context<Self>) {
        if tab == Pane::Git && self.turn_review_title().is_some() {
            self.close_turn_review(cx);
        } else if tab == Pane::Plugin && self.sessions[self.active].panel.plugin_panes.len() > 1 {
            self.close_active_plugin_side_pane(window, cx);
        } else {
            self.close_panel_tab(tab, window, cx);
        }
    }

    pub(crate) fn close_used_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.tab_strip.menu.is_some() {
            self.tab_strip.dismiss();
            self.focus_panel(window, cx);
            cx.notify();
            return true;
        }
        if crate::layout::bottom_terminal_intercepts_close(
            self.terminal_bottom_open(),
            self.panel_covers_chat(window),
            self.layout.bottom_terminal_used,
            self.bottom_terminal_has_focus(window, cx),
        ) {
            if !self.close_active_terminal(window, cx) {
                self.hide_bottom_terminal(window, cx);
            }
            return true;
        }
        let Some(tab) = self.pane else { return false };
        let focused = self
            .tab_strip
            .focus
            .as_ref()
            .is_some_and(|h| h.contains_focused(window, cx));
        if !self.tab_strip.used && !focused && !self.panel_covers_chat(window) {
            return false;
        }
        if self.layout.tabs_menu {
            self.layout.tabs_menu = false;
            self.focus.focus(window, cx);
            cx.notify();
            return true;
        }
        match tab {
            Pane::Surfaces => self.toggle_panel(window, cx),
            Pane::Files if self.close_active_file(window, cx) => (),
            Pane::Terminal if self.close_active_terminal(window, cx) => (),
            _ => self.close_surface(tab, window, cx),
        }
        true
    }

    fn open_tab_menu(
        &mut self,
        tab: Option<Pane>,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tab_strip.menu = Some(Menu {
            at,
            tab,
            owner: self.active,
        });
        self.tab_strip.highlighted = 0;
        self.tab_strip.menu_scroll.scroll_to_item(0);
        self.layout.tabs_menu = false;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn visible_side_tabs(&self) -> Vec<Pane> {
        filter_visible_side_tabs(
            &self.sessions[self.active].panel.tabs,
            self.terminal_in_bottom(),
            self.live.is_some() && self.is_remote_workspace(),
        )
    }

    fn tab_key(
        &mut self,
        tab: Pane,
        bounds: Bounds<Pixels>,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overlay.is_some()
            || self.tab_strip.menu.is_some()
            || self.layout.tabs_menu
            || crate::keys::is_ime_preedit(&event.keystroke)
            || !self.tab_strip.handle(tab, cx).is_focused(window)
        {
            return;
        }
        let tabs = self.visible_side_tabs();
        let Some(index) = tabs.iter().position(|p| *p == tab) else {
            return;
        };
        if crate::keys::matches_binding(&event.keystroke, "Shift+F10")
            || matches!(
                event.keystroke.key.as_str(),
                "contextmenu" | "menu" | "apps"
            )
        {
            if !event.is_held {
                self.open_tab_menu(
                    Some(tab),
                    gpui::point(bounds.left(), bounds.bottom() + px(4.)),
                    window,
                    cx,
                );
            }
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if event.keystroke.modifiers.modified() {
            return;
        }
        let target = match event.keystroke.key.as_str() {
            "left" => (index + tabs.len() - 1) % tabs.len(),
            "right" => (index + 1) % tabs.len(),
            "home" => 0,
            "end" => tabs.len() - 1,
            _ => return,
        };
        let next = tabs[target];
        self.show_pane(Some(next), cx);
        if self.pane == Some(next) {
            self.tab_strip.handle(next, cx).focus(window, cx);
            self.tab_strip.scroll.scroll_to_item(target);
        }
        cx.stop_propagation();
        window.prevent_default();
        cx.notify();
    }

    fn tab_actions(&self, menu: Menu) -> Vec<(SharedString, Action)> {
        let t = self.theme;
        let tabs = self.visible_side_tabs();
        let Some(tab) = menu.tab else {
            return tabs
                .into_iter()
                .map(|p| (self.label_for_tab(p), Action::Open(p)))
                .collect();
        };
        if !tabs.contains(&tab) {
            return Vec::new();
        }
        let mut actions = Vec::new();
        if tab == Pane::Terminal && !self.layout.narrow && !self.terminal_in_bottom() {
            actions.push((
                t.tr("Move to bottom", "移到底部").into(),
                Action::MoveTerminalBottom,
            ));
        }
        actions.push((t.tr("Close tab", "关闭标签页").into(), Action::Close(tab)));
        actions.push((
            t.tr("Close other tabs", "关闭其他标签页").into(),
            Action::Others(tab),
        ));
        actions.push((
            t.tr("Close tabs to the right", "关闭右侧标签页").into(),
            Action::Right(tab),
        ));
        if tab == Pane::Terminal
            && self
                .tab_terminal_panel()
                .is_some_and(|panel| panel.tabs.len() > 1)
        {
            actions.push((
                t.tr("Close all terminals", "关闭所有终端").into(),
                Action::CloseTerminals,
            ));
        }
        actions
    }

    fn run_tab_action(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.tab_strip.menu.take() else {
            return;
        };
        if menu.owner != self.active || self.overlay.is_some() || self.page != Page::Chat {
            cx.notify();
            return;
        }
        let tabs = self.visible_side_tabs();
        if !action.available(&tabs) || menu.tab.is_some_and(|tab| !tabs.contains(&tab)) {
            cx.notify();
            return;
        }
        match action {
            Action::Open(p) if tabs.contains(&p) => self.activate_tab(p, window, cx),
            Action::Open(_) => {}
            Action::CloseTerminals => {
                if self
                    .tab_terminal_panel()
                    .is_some_and(|panel| panel.tabs.len() > 1)
                {
                    self.show_pane(Some(Pane::Terminal), cx);
                    let _ = self.close_all_live_terminals(None, true, false, cx);
                }
            }
            Action::MoveTerminalBottom => {
                self.move_terminal_placement(crate::layout::TerminalPlacement::Bottom, window, cx);
                return;
            }
            Action::Close(p) => self.close_surface(p, window, cx),
            Action::Others(keep) | Action::Right(keep) => {
                let Some(index) = tabs.iter().position(|&p| p == keep) else {
                    return;
                };
                let remove = &tabs[if matches!(action, Action::Right(_)) {
                    index + 1
                } else {
                    0
                }..];
                if self.pane.is_some_and(|p| p != keep && remove.contains(&p)) {
                    self.activate_tab(keep, window, cx);
                }
                for &tab in remove.iter().filter(|&&p| p != keep) {
                    self.close_panel_tab(tab, window, cx);
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn tab_menu_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(menu) = self.tab_strip.menu else {
            return false;
        };
        if menu.owner != self.active
            || self.overlay.is_some()
            || self.page != Page::Chat
            || !self.focus.is_focused(window)
        {
            self.tab_strip.dismiss();
            cx.notify();
            return false;
        }
        if crate::keys::is_ime_preedit(&event.keystroke) || event.keystroke.modifiers.modified() {
            return false;
        }
        let actions = self.tab_actions(menu);
        let tabs = self.visible_side_tabs();
        let available: Vec<_> = actions
            .iter()
            .enumerate()
            .filter_map(|(i, (_, action))| action.available(&tabs).then_some(i))
            .collect();
        let n = available.len();
        if n == 0 {
            self.tab_strip.dismiss();
            return false;
        }
        let old = available
            .iter()
            .position(|&index| index == self.tab_strip.highlighted)
            .unwrap_or(0);
        match event.keystroke.key.as_str() {
            "up" => self.tab_strip.highlighted = available[(old + n - 1) % n],
            "down" => self.tab_strip.highlighted = available[(old + 1) % n],
            "home" => self.tab_strip.highlighted = available[0],
            "end" => self.tab_strip.highlighted = available[n - 1],
            "escape" => {
                self.tab_strip.dismiss();
                if let Some(tab) = menu.tab {
                    self.tab_strip.handle(tab, cx).focus(window, cx);
                } else if let Some(focus) = self.tab_strip.count_focus.as_ref() {
                    focus.focus(window, cx);
                }
            }
            "enter" | "space" => {
                if !event.is_held && self.tab_strip.highlighted == available[old] {
                    let action = actions[available[old]].1;
                    self.run_tab_action(action, window, cx);
                    if !matches!(action, Action::MoveTerminalBottom | Action::CloseTerminals)
                        && self.overlay.is_none()
                        && let Some(active) = self.pane
                        && self.visible_side_tabs().contains(&active)
                    {
                        self.tab_strip.handle(active, cx).focus(window, cx);
                    }
                }
            }
            _ => return false,
        }
        if self.tab_strip.menu.is_some() {
            self.tab_strip
                .menu_scroll
                .scroll_to_item(self.tab_strip.highlighted);
        }
        cx.notify();
        cx.stop_propagation();
        window.prevent_default();
        true
    }

    fn render_tab_menu(&self, menu: Menu, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let scale = t.ui_scale();
        let viewport = window.viewport_size();
        let heading = if menu.tab.is_none() {
            20. * scale + 8.
        } else {
            0.
        };
        let max_h = (viewport.height.as_f32() - 32. - heading)
            .max(0.)
            .min(360. * scale);
        let mut panel = col()
            .id("tabs-popup")
            .role(Role::Menu)
            .w(px(
                (224. * scale).min((viewport.width.as_f32() - 16.).max(0.))
            ))
            .text_size(px(t.ui))
            .line_height(px(20. * scale))
            .p(px(crate::ui::MENU_PADDING))
            .occlude()
            .rounded(crate::ui::menu_radius())
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|app, _, _, cx| {
                app.tab_strip.dismiss();
                cx.stop_propagation();
                cx.notify();
            }));
        if menu.tab.is_none() {
            let count = self.visible_side_tabs().len();
            panel = panel.child(
                div()
                    .px(px(8.))
                    .py(px(4.))
                    .text_size(px(12. * scale))
                    .text_color(t.c("text-tertiary"))
                    .child(if t.zh {
                        format!("{count} 个标签页")
                    } else {
                        format!("{count} tabs")
                    }),
            );
        }
        let mut items = col()
            .id("tab-actions-list")
            .w_full()
            .max_h(px(max_h))
            .overflow_y_scroll()
            .track_scroll(&self.tab_strip.menu_scroll);
        let tabs = self.visible_side_tabs();
        let mut previous_group = None;
        for (i, (label, action)) in self.tab_actions(menu).into_iter().enumerate() {
            let enabled = action.available(&tabs);
            let group = action.group(t);
            let heading = group.filter(|_| group != previous_group);
            previous_group = group;
            let checked = matches!(action, Action::Open(p) if Some(p) == self.pane);
            let item = test_target(row(), &format!("tab-action-{i}"))
                .id(("panel-tab-action", i))
                .role(Role::MenuItem)
                .aria_label(label.clone())
                .aria_selected(checked)
                .w_full()
                .relative()
                .flex_none()
                .h(px(32. * scale))
                .gap(px(10.))
                .px(px(8.))
                .rounded(crate::ui::menu_item_radius())
                .when(!enabled, |el| {
                    el.opacity(0.45)
                        .aria_description(t.tr("Unavailable", "不可用"))
                })
                .when(i == self.tab_strip.highlighted && enabled, |el| {
                    el.child(self.tab_strip.menu_fill.target())
                })
                .when(enabled, |el| {
                    el.cursor_pointer()
                        .on_mouse_move(cx.listener(move |app, _, _, cx| {
                            if app.tab_strip.highlighted != i {
                                app.tab_strip.highlighted = i;
                                cx.notify();
                            }
                        }))
                        .on_click(cx.listener(move |app, _, window, cx| {
                            app.run_tab_action(action, window, cx)
                        }))
                })
                .child(icon(action.icon(), 15., t.c("shell-muted")))
                .child(div().flex_1().min_w_0().truncate().child(label))
                .when(checked, |row| {
                    row.child(icon("Tick02Icon", 14., t.c("control-on")))
                });
            // Keep each heading with its action so scroll_to_item uses keyboard indices
            // even when a user's drag order interleaves terminals and other tools.
            items = items.child(
                col()
                    .w_full()
                    .flex_none()
                    .when_some(heading, |section, heading| {
                        section.child(
                            test_target(div(), &format!("tab-group-{i}"))
                                .w_full()
                                .border_t_1()
                                .border_color(t.c("border-subtle"))
                                .mt(px(3.))
                                .py(px(4.))
                                .px(px(8.))
                                .text_size(px(12. * scale))
                                .text_color(t.c("text-tertiary"))
                                .child(heading),
                        )
                    })
                    .when(i > 0 && matches!(action, Action::Close(_)), |section| {
                        section.child(div().w_full().my(px(4.)).h(px(1.)).bg(t.c("border-subtle")))
                    })
                    .child(item),
            );
        }
        panel = panel.child(
            div()
                .relative()
                .max_h(px(max_h))
                .child(self.tab_strip.menu_fill.layer(motion::Fill::Menu, t))
                .child(items)
                .child(crate::ui::scrollbar(
                    "tab-actions-scrollbar",
                    &self.tab_strip.menu_scroll,
                    t,
                )),
        );
        deferred(
            anchored()
                .position(menu.at)
                .anchor(if menu.tab.is_some() {
                    Anchor::TopLeft
                } else {
                    Anchor::TopRight
                })
                .snap_to_window_with_margin(px(8.))
                .child(crate::ui::motion::enter(
                    panel,
                    "tabs-menu-in",
                    (0., -3.),
                    140,
                    t,
                )),
        )
        .with_priority(100)
        .into_any_element()
    }
    pub(super) fn tabs(
        &mut self,
        active: Pane,
        width: f32,
        height: f32,
        edges: super::HeaderEdges,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let super::HeaderEdges {
            cornered,
            captioned,
        } = edges;
        let t = self.theme;
        let owner = self.active;
        let open = self.visible_side_tabs();
        if self.tab_strip.menu.is_some_and(|menu| {
            menu.owner != owner || menu.tab.is_some_and(|tab| !open.contains(&tab))
        }) {
            self.tab_strip.dismiss();
        }
        let left_pad = self.header_left_padding(cornered, 10.);
        let right_pad = super::header_right_padding(captioned);
        let mut header = row()
            .h(px(HEADER))
            .flex_shrink_0()
            .w_full()
            .pl(px(left_pad))
            .pr(px(right_pad))
            .gap(px(TOOL_GAP));
        let show_move_bottom =
            !self.layout.narrow && !self.terminal_in_bottom() && active == Pane::Terminal;
        let show_expand = self
            .layout
            .show_expand_pane(window.viewport_size().width.as_f32());
        let buttons = (2 + usize::from(show_expand) + usize::from(show_move_bottom)) as f32;
        // The spacer after Add is a separate flex child. The count menu only
        // participates after we decide whether tab titles can fit.
        let budget = width - left_pad - right_pad - 2. * TAB_INSET - (buttons + 1.) * TOOL_GAP;
        let available = (budget - buttons * tool_size(t)).max(0.);
        let selected = open.iter().position(|&p| p == active);
        let tab_height = tool_size(t);
        let labels: Vec<_> = open.iter().map(|&p| self.label_for_tab(p)).collect();
        let marks: Vec<_> = open
            .iter()
            .map(|&tab| self.tab_mark(tab, tab == active))
            .collect();
        let widths: Vec<_> = labels
            .iter()
            .enumerate()
            .map(|(i, label)| {
                let mut run = window.text_style().to_run(label.len());
                run.font = self.settings.ui_font();
                if selected == Some(i) {
                    run.font.weight = crate::ui::text_medium(label);
                }
                let preview = open[i] == Pane::Diff;
                if preview {
                    run.font.style = gpui::FontStyle::Italic;
                }
                let line = window
                    .text_system()
                    .shape_line(label.clone(), px(t.ui), &[run], None);
                // Keep the close slot on inactive tabs. The label must stay
                // still when the hover button appears or the selection moves.
                let number = marks[i].number.as_ref().map_or(0., |(text, _)| {
                    let mut run = window.text_style().to_run(text.len());
                    run.font = self.settings.ui_font();
                    window
                        .text_system()
                        .shape_line(text.clone(), px(12. * t.ui_scale()), &[run], None)
                        .width
                        .as_f32()
                        + 6.
                });
                let side = 9. + 16. + 6. + 24. + number + if preview { 2. } else { 0. };
                (line.width.as_f32() + side).ceil().min(180. * t.ui_scale())
            })
            .collect();
        let limit = fit(&widths, selected.unwrap_or(open.len()), available);
        let compact = limit.is_none();
        let count = open.len().to_string();
        let count_width = 32. + (count.len() as f32 * 8. * t.ui_scale()).ceil();
        let count_only = compact && available < ICON_AND_CLOSE + TOOL_GAP + count_width;
        let count_width = if count_only { 32. } else { count_width };
        let budget = budget - if compact { count_width + TOOL_GAP } else { 0. };
        let tool_width = if open.is_empty() {
            tool_size(t)
        } else {
            ((budget - ICON_AND_CLOSE) / buttons)
                .floor()
                .max(24.)
                .min(tool_size(t))
        };
        let room = (budget - buttons * tool_width).max(0.);
        let current = StripLayout {
            owner,
            active,
            room: room.to_bits(),
            widths: open
                .iter()
                .copied()
                .zip(widths.iter().map(|w| w.to_bits()))
                .collect(),
        };
        if self.tab_strip.last.as_ref() != Some(&current) {
            if self
                .tab_strip
                .last
                .as_ref()
                .is_none_or(|last| last.owner != owner)
                || self.tab_strip.hovered.is_some_and(|p| !open.contains(&p))
            {
                self.tab_strip.hovered = None;
            }
            if let Some(selected) = selected {
                self.tab_strip.scroll.scroll_to_item(selected);
            }
            self.tab_strip.last = Some(current);
        }
        let mut tabs = row()
            .id("panel-tabs")
            .role(Role::TabList)
            .aria_label(t.tr("Side panel tabs", "侧边面板标签页"))
            .text_size(px(t.ui))
            .line_height(px(20. * t.ui_scale()))
            .min_w_0()
            .h_full()
            .gap(px(TAB_GAP))
            .px(px(TAB_INSET))
            .max_w(px(room + 2. * TAB_INSET))
            .overflow_x_scroll()
            .track_scroll(&self.tab_strip.scroll);
        for (i, &tab) in open.iter().enumerate() {
            let on = tab == active;
            let preview = tab == Pane::Diff;
            let reviewing_turn = tab == Pane::Git && self.turn_review_title().is_some();
            let label = labels[i].clone();
            let mark = &marks[i];
            let tip = mark.title(&label);
            let ghost = label.clone();
            let tight = compact && !on;
            let icon_and_close = on && room < TITLED_TAB_MIN;
            // An explicitly tracked GPUI focus handle owns its Tab stop.
            let focus = self.tab_strip.handle(tab, cx);
            let tab_stop = on || (selected.is_none() && i == 0);
            let focus = if focus.tab_stop != tab_stop {
                focus.tab_stop(tab_stop)
            } else {
                focus
            };
            let hovered = self.tab_strip.hovered == Some(tab);
            let reveal_close =
                hovered || (focus.is_focused(window) && window.last_input_was_keyboard());
            let paint = mark.paint(t, on, hovered).animate(
                tab,
                t.reduce_motion || self.glide.moving(),
                window,
                cx,
            );
            let face = Rc::new(Cell::new(Bounds::default()));
            let measured = face.clone();
            let tab_width = if tight {
                ICON_TAB
            } else if icon_and_close {
                ICON_AND_CLOSE
            } else if compact {
                let cap = room - (open.len() - 1) as f32 * (ICON_TAB + TAB_GAP);
                widths[i].min(cap).max(TITLED_TAB_MIN)
            } else if on {
                widths[i].min(room)
            } else {
                widths[i].min(limit.unwrap_or(ICON_TAB))
            };
            let mut item = test_target(row(), &format!("tab-{tab:?}"))
                .id(("pane", tab as usize))
                .group("pane-tab")
                .relative()
                .role(Role::Tab)
                .aria_selected(on)
                .aria_label(tip.clone())
                .track_focus(&focus)
                .h(px(tab_height))
                .min_w_0()
                .flex_none()
                .w(px(tab_width))
                .rounded(px(crate::settings::themes::radius("tab-radius", 8.)))
                .gap(px(6.))
                .cursor_pointer()
                .when(tight, |d| d.justify_center())
                .when(icon_and_close, |d| d.pl(px(6.)))
                .when(!tight && !icon_and_close, |d| d.pl(px(9.)).pr(px(24.)))
                .bg(paint.background)
                .text_color(paint.text)
                .when(on && paint.edge.is_none(), |el| {
                    let ink = t.c("canvas-ink");
                    let rim = if t.dark {
                        t.c("canvas").opacity(0.09)
                    } else {
                        t.c("border-default")
                    };
                    el.shadow(vec![
                        gpui::BoxShadow::new(
                            px(0.),
                            px(1.),
                            ink.opacity(if t.dark { 0.45 } else { 0.04 }),
                        )
                        .blur_radius(px(1.)),
                        gpui::BoxShadow::new(
                            px(0.),
                            px(2.),
                            ink.opacity(if t.dark { 0.4 } else { 0.06 }),
                        )
                        .blur_radius(px(if t.dark { 3. } else { 2. }))
                        .spread_radius(px(-2.)),
                        gpui::BoxShadow::new(px(0.), px(0.), rim).spread_radius(px(0.5)),
                    ])
                })
                .when_some(paint.edge, |el, edge| {
                    el.shadow(vec![
                        gpui::BoxShadow::new(px(0.), px(0.), edge).spread_radius(px(1.5)),
                    ])
                })
                .focus_visible(|s| {
                    s.shadow(vec![
                        gpui::BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color"))
                            .spread_radius(px(1.5))
                            .inset(),
                    ])
                })
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .when(on, |d| d.font_weight(crate::ui::text_medium(&label)))
                .on_hover(cx.listener(move |app, &over: &bool, _, cx| {
                    if app.active == owner && over != (app.tab_strip.hovered == Some(tab)) {
                        app.tab_strip.hovered = over.then_some(tab);
                        // The moving strip can cross the pointer on its own.
                        if !app.glide.moving() {
                            cx.notify();
                        }
                    }
                }))
                .on_key_down(cx.listener(move |app, event, window, cx| {
                    app.tab_key(tab, face.get(), event, window, cx);
                }))
                .on_click(cx.listener(move |app, _, window, cx| app.activate_tab(tab, window, cx)))
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |app, _, window, cx| {
                        cx.stop_propagation();
                        app.close_surface(tab, window, cx);
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |app, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        app.open_tab_menu(Some(tab), event.position, window, cx);
                    }),
                )
                .on_drag(
                    Drag {
                        session: owner,
                        pane: tab,
                    },
                    move |_, _, _, cx| cx.new(|_| DragView(t, ghost.clone())),
                )
                .drag_over::<Drag>(move |s, d, _, _| {
                    if d.session == owner && d.pane != tab {
                        s.bg(t.c("control-on-tint"))
                    } else {
                        s
                    }
                })
                .on_drop(cx.listener(move |app, d: &Drag, window, cx| {
                    if d.session == owner && owner == app.active {
                        if d.pane == tab {
                            app.activate_tab(tab, window, cx);
                        } else {
                            app.sessions[owner].panel.move_to(d.pane, tab);
                        }
                        cx.notify();
                    }
                }))
                .child(mark.icon(
                    tab,
                    if reviewing_turn {
                        "GitCompareIcon"
                    } else {
                        tab.icon()
                    },
                    paint,
                    t,
                    tight,
                ));
            if !tight && !icon_and_close {
                item = item.child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .when(preview, |d| d.italic().pr(px(2.)))
                        .child(label),
                );
                if let Some((value, color)) = &mark.number {
                    item = item.child(
                        test_target(div(), &format!("tab-number-{tab:?}"))
                            .flex_none()
                            .text_size(px(12. * t.ui_scale()))
                            .text_color(*color)
                            .child(value.clone()),
                    );
                }
            }
            if !tight {
                let close = if reviewing_turn {
                    t.tr("Back to Git", "返回 Git")
                } else {
                    t.tr("Close tab", "关闭标签页")
                };
                let id = if !on {
                    "background-tab-close"
                } else if reviewing_turn {
                    "turn-review-close"
                } else {
                    "tab-close"
                };
                let opacity = close_opacity(
                    tab,
                    on && !mark.has_dot(),
                    reveal_close,
                    self.glide.moving(),
                    t,
                    window,
                    cx,
                );
                item = item.children(mark.dot(tab, false, 1. - opacity, t)).child(
                    test_target(row(), id)
                        .id(("close-tab", tab as usize))
                        .role(Role::Button)
                        .aria_label(close)
                        .focusable()
                        .tab_stop(on)
                        .justify_center()
                        .absolute()
                        .right(px(4.))
                        .top(px((tab_height - 18.) * 0.5))
                        .size(px(18.))
                        .flex_none()
                        .opacity(opacity)
                        .when(!on && !reveal_close, |el| el.invisible())
                        .focus_visible(|s| s.opacity(1.).bg(t.c("control-on-tint")))
                        .rounded(px(5.))
                        .hover(|s| s.bg(t.c("pane-tab-x-hover")).opacity(1.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |app, _, window, cx| {
                            cx.stop_propagation();
                            app.close_surface(tab, window, cx);
                        }))
                        .child(icon("Cancel01Icon", 11., paint.close)),
                );
            }
            let item = item.child(
                gpui::canvas(
                    move |rect, _, _| {
                        measured.set(rect);
                        #[cfg(feature = "visual-tests")]
                        if on {
                            crate::visual_tests::record_target("selected-tab-face", rect);
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            );
            // Tabs mounted with a sliding panel already inherit its fade.
            // Remember this at mount so settling does not start another fade.
            let with_panel =
                window.use_keyed_state(("tab-with-panel", tab as usize), cx, |_, _| {
                    self.glide.moving()
                });
            tabs = if t.reduce_motion || *with_panel.read(cx) {
                tabs.child(item)
            } else {
                tabs.child(item.with_animation(
                    ("panel-tab-enter", tab as usize),
                    Animation::new(std::time::Duration::from_millis(160)),
                    |el, p| el.opacity(super::glide::bezier(p, [0.22, 1., 0.36, 1.])),
                ))
            };
        }
        if !open.is_empty() {
            header = header.child(tabs);
        }
        let maximized = self.layout.maximized;
        let mut add = div().relative().flex_none().child(
            tab_button(
                "add-pane",
                "Add01Icon",
                Pane::Surfaces.label(t),
                t,
                tool_width,
            )
            .aria_expanded(self.layout.tabs_menu)
            .on_click(cx.listener(|app, _, window, cx| {
                app.tab_strip.dismiss();
                app.layout.tabs_menu = app.pane != Some(Pane::Surfaces) && !app.layout.tabs_menu;
                if app.layout.tabs_menu || app.pane == Some(Pane::Surfaces) {
                    app.focus_surfaces(window, cx);
                }
                cx.notify();
            })),
        );
        if self.layout.tabs_menu {
            add = add.child(self.surface_menu(width, height, window, cx));
        }
        if let Some(menu) = self.tab_strip.menu {
            add = add.child(self.render_tab_menu(menu, window, cx));
        }
        header = header.child(add).child(
            div()
                .h_full()
                .flex_1()
                .min_w_0()
                .window_control_area(WindowControlArea::Drag),
        );
        if compact {
            let label = t.tr("List tabs", "标签页列表");
            let focus = self
                .tab_strip
                .count_focus
                .get_or_insert_with(|| cx.focus_handle().tab_stop(true))
                .clone();
            header = header.child(
                test_target(row(), "panel-tabs-list")
                    .id("panel-tab-count")
                    .role(Role::Button)
                    .aria_label(label)
                    .aria_expanded(self.tab_strip.menu.is_some_and(|m| m.tab.is_none()))
                    .track_focus(&focus)
                    .w(px(count_width))
                    .h(px((24. * t.ui_scale()).round().min(HEADER)))
                    .rounded(px(7.))
                    .flex_none()
                    .justify_center()
                    .cursor_pointer()
                    .bg(t.c("pane-tab-hover"))
                    .text_color(t.c("pane-tab-ink"))
                    .focus_visible(|style| style.bg(t.c("control-on-tint")))
                    .hover(|s| {
                        s.bg(t.c("pane-tab-tool-hover"))
                            .text_color(t.c("pane-tab-ink-active"))
                    })
                    .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
                    .child(
                        row()
                            .size_full()
                            .justify_center()
                            .gap(px(4.))
                            .text_size(px(if count_only {
                                (12. * t.ui_scale()).min(16.)
                            } else {
                                12. * t.ui_scale()
                            }))
                            .child(count)
                            .when(!count_only, |row| {
                                row.child(icon("ArrowDown01Icon", 12., t.c("pane-tab-icon")))
                            }),
                    )
                    .on_click(cx.listener(|app, e: &gpui::ClickEvent, window, cx| {
                        app.open_tab_menu(None, e.position(), window, cx)
                    })),
            );
        }
        header
            .when(show_move_bottom, |el| {
                el.child(
                    tab_button(
                        "move-terminal-bottom",
                        "SidebarBottomIcon",
                        t.tr("Move terminal to bottom", "将终端移到底部"),
                        t,
                        tool_width,
                    )
                    .on_click(cx.listener(|app, _, window, cx| {
                        app.move_terminal_placement(
                            crate::layout::TerminalPlacement::Bottom,
                            window,
                            cx,
                        );
                    })),
                )
            })
            .when(show_expand, |el| {
                el.child(
                    tab_button(
                        "expand-pane",
                        if maximized {
                            "ArrowShrink01Icon"
                        } else {
                            "ArrowExpand01Icon"
                        },
                        if maximized {
                            t.tr("Restore side panel", "还原侧边面板")
                        } else {
                            t.tr("Maximize side panel", "最大化侧边面板")
                        },
                        t,
                        tool_width,
                    )
                    .on_click(cx.listener(|app, _, window, cx| {
                        let w = window.viewport_size().width.as_f32();
                        if app.layout.maximized {
                            app.layout.maximized = false;
                            cx.notify();
                        } else if app.layout.can_split(w) {
                            app.layout.maximized = true;
                            app.layout.bottom_terminal_used = false;
                            app.tab_strip.used = true;
                            app.focus_panel(window, cx);
                            cx.notify();
                        }
                    })),
                )
            })
            .child(
                tab_button(
                    "close-side-panel",
                    "SidebarRightIcon",
                    t.tr("Hide side panel", "隐藏侧边面板"),
                    t,
                    tool_width,
                )
                .on_click(cx.listener(|app, _, window, cx| app.toggle_panel(window, cx))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_width_and_short_peers_are_preserved_before_collapsing_labels() {
        assert_eq!(fit(&[], 0, 0.), Some(f32::INFINITY));
        assert_eq!(fit(&[110., 48., 132.], 0, 300.), Some(f32::INFINITY));
        assert_eq!(fit(&[110., 48., 132.], 0, 240.), Some(76.));
        assert_eq!(fit(&[110., 48., 132.], 0, 232.), None);
        assert_eq!(fit(&[48., 110., 132.], 2, 256.), None);
        assert_eq!(fit(&[48., 110., 132.], 2, 258.), Some(72.));
    }

    fn summary(
        id: &str,
        title: &str,
        kind: LiveKind,
        session_id: Option<&str>,
        updated_at: i64,
    ) -> ArtifactSummary {
        ArtifactSummary {
            id: id.into(),
            title: title.into(),
            kind,
            project: Some("/repo".into()),
            project_name: Some("repo".into()),
            session_id: session_id.map(str::to_owned),
            session_title: None,
            agent_id: None,
            version: 1,
            size: 128,
            updated_at,
            deleted_at: None,
            unseen: false,
            editing: false,
            supported: true,
        }
    }

    #[test]
    fn live_deck_title_scopes_to_active_session_and_never_uses_demo_fallback() {
        let mut deleted = summary("art-del", "Deleted Deck", LiveKind::Slides, Some("s1"), 900);
        deleted.deleted_at = Some(950);
        let mut unsupported = summary(
            "art-unsup",
            "Unsupported Deck",
            LiveKind::Slides,
            Some("s1"),
            850,
        );
        unsupported.supported = false;
        let items = vec![
            deleted,
            unsupported,
            summary("art-doc", "Design Doc", LiveKind::Document, Some("s1"), 800),
            summary("art-old", "Launch Plan", LiveKind::Slides, Some("s1"), 100),
            summary("art-new", "Roadmap v2", LiveKind::Slides, Some("s1"), 200),
            summary(
                "art-other",
                "Other Session",
                LiveKind::Slides,
                Some("s2"),
                500,
            ),
        ];

        assert_eq!(
            live_deck_title(Some("s1"), None, None, None, None, &items),
            Some("Roadmap v2")
        );
        assert_eq!(
            live_deck_title(Some("s1"), Some("s1"), Some("art-old"), None, None, &items),
            Some("Launch Plan")
        );
        assert_eq!(
            live_deck_title(
                Some("s1"),
                Some("s2"),
                Some("art-other"),
                None,
                None,
                &items
            ),
            Some("Roadmap v2")
        );
        assert_eq!(
            live_deck_title(Some("s3"), None, None, None, None, &items),
            None
        );
        assert_eq!(live_deck_title(None, None, None, None, None, &items), None);

        let blank_items = vec![summary(
            "art-blank",
            "   ",
            LiveKind::Slides,
            Some("s1"),
            10,
        )];
        assert_eq!(
            live_deck_title(Some("s1"), None, None, None, None, &blank_items),
            None
        );
    }

    #[test]
    fn remote_side_tabs_keep_remote_panes_and_hide_local_only_tools() {
        let all = [
            Pane::Terminal,
            Pane::Files,
            Pane::Git,
            Pane::Diff,
            Pane::Board,
            Pane::Swarm,
            Pane::Artifacts,
            Pane::Deck,
            Pane::Devices,
            Pane::SideChat,
            Pane::Requests,
            Pane::Plugin,
        ];
        assert_eq!(filter_visible_side_tabs(&all, false, false), all.to_vec());
        assert_eq!(
            filter_visible_side_tabs(&all, false, true),
            vec![
                Pane::Terminal,
                Pane::Files,
                Pane::Git,
                Pane::Diff,
                Pane::SideChat,
                Pane::Requests,
                Pane::Plugin,
            ]
        );
        assert_eq!(
            filter_visible_side_tabs(&all, true, true),
            vec![
                Pane::Files,
                Pane::Git,
                Pane::Diff,
                Pane::SideChat,
                Pane::Requests,
                Pane::Plugin,
            ]
        );
    }
}
