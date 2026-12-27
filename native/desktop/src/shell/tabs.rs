//! The native side panel keeps tab order per conversation. Only the tab strip
//! scrolls, so the add, expand and hide controls stay reachable on narrow sheets.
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
    Anchor, Animation, AnimationExt, AnyElement, Context, Div, FocusHandle, KeyDownEvent,
    MouseButton, MouseDownEvent, Pixels, Point, Render, Role, ScrollHandle, SharedString, Window,
    WindowControlArea, anchored, deferred, div, prelude::*, px,
};
use gpui_component::tooltip::Tooltip;
use std::cell::Cell;

#[derive(Default)]
pub(crate) struct TabStrip {
    pub(crate) focus: Option<FocusHandle>,
    pub(crate) used: bool,
    scroll: ScrollHandle,
    last: Option<(usize, Pane, Vec<Pane>, u32, u32)>,
    tab_focus: Vec<(Pane, FocusHandle)>,
    count_focus: Option<FocusHandle>,
    hovered: Option<Pane>,
    menu: Option<Menu>,
    menu_scroll: ScrollHandle,
    highlighted: usize,
}

#[derive(Clone, Copy)]
struct Menu {
    at: Point<Pixels>,
    tab: Option<Pane>,
}

#[derive(Clone, Copy)]
enum Action {
    Open(Pane),
    MoveTerminalBottom,
    Close(Pane),
    Others(Pane),
    Right(Pane),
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
        self.tab_strip.menu = Some(Menu { at, tab });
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
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overlay.is_some()
            || self.tab_strip.menu.is_some()
            || self.layout.tabs_menu
            || crate::keys::is_ime_preedit(&event.keystroke)
            || event.keystroke.modifiers.modified()
            || !self.tab_strip.handle(tab, cx).is_focused(window)
        {
            return;
        }
        let tabs = self.visible_side_tabs();
        let Some(index) = tabs.iter().position(|p| *p == tab) else {
            return;
        };
        let target = match event.keystroke.key.as_str() {
            "left" => (index + tabs.len() - 1) % tabs.len(),
            "right" => (index + 1) % tabs.len(),
            "home" => 0,
            "end" => tabs.len() - 1,
            _ => return,
        };
        let next = tabs[target];
        self.show_pane(Some(next), cx);
        self.tab_strip.handle(next, cx).focus(window, cx);
        self.tab_strip.scroll.scroll_to_item(target);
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
        let mut actions = Vec::new();
        if tab == Pane::Terminal && !self.layout.narrow && !self.terminal_in_bottom() {
            actions.push((
                t.tr("Move to bottom", "移到底部").into(),
                Action::MoveTerminalBottom,
            ));
        }
        actions.push((t.tr("Close tab", "关闭标签页").into(), Action::Close(tab)));
        if tabs.len() > 1 {
            actions.push((
                t.tr("Close other tabs", "关闭其他标签页").into(),
                Action::Others(tab),
            ));
        }
        if tabs.last() != Some(&tab) {
            actions.push((
                t.tr("Close tabs to the right", "关闭右侧标签页").into(),
                Action::Right(tab),
            ));
        }
        actions
    }

    fn run_tab_action(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        self.tab_strip.dismiss();
        let tabs = self.visible_side_tabs();
        match action {
            Action::Open(p) => self.activate_tab(p, window, cx),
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
        if self.overlay.is_some() || self.page != Page::Chat || !self.focus.is_focused(window) {
            self.tab_strip.dismiss();
            cx.notify();
            return false;
        }
        if crate::keys::is_ime_preedit(&event.keystroke) || event.keystroke.modifiers.modified() {
            return false;
        }
        let actions = self.tab_actions(menu);
        let n = actions.len();
        if n == 0 {
            self.tab_strip.dismiss();
            return false;
        }
        let old = self.tab_strip.highlighted.min(n - 1);
        match event.keystroke.key.as_str() {
            "up" => self.tab_strip.highlighted = (old + n - 1) % n,
            "down" => self.tab_strip.highlighted = (old + 1) % n,
            "home" => self.tab_strip.highlighted = 0,
            "end" => self.tab_strip.highlighted = n - 1,
            "escape" => {
                self.tab_strip.dismiss();
                if let Some(tab) = menu.tab {
                    self.tab_strip.handle(tab, cx).focus(window, cx);
                } else if let Some(focus) = self.tab_strip.count_focus.as_ref() {
                    focus.focus(window, cx);
                }
            }
            "enter" | "space" => self.run_tab_action(actions[old].1, window, cx),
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
            .p(px(5.))
            .occlude()
            .rounded(px(12.))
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
        for (i, (label, action)) in self.tab_actions(menu).into_iter().enumerate() {
            let mut item = test_target(row(), &format!("tab-action-{i}"))
                .id(("panel-tab-action", i))
                .role(Role::MenuItem)
                .aria_label(label.clone())
                .flex_none()
                .h(px(32. * scale))
                .gap(px(8.))
                .px(px(8.))
                .rounded(px(6.))
                .cursor_pointer()
                .when(i == self.tab_strip.highlighted, |el| {
                    el.bg(t.c("shell-hover"))
                })
                .on_mouse_move(cx.listener(move |app, _, _, cx| {
                    if app.tab_strip.highlighted != i {
                        app.tab_strip.highlighted = i;
                        cx.notify();
                    }
                }))
                .on_click(
                    cx.listener(move |app, _, window, cx| app.run_tab_action(action, window, cx)),
                );
            if let Action::Open(tab) = action {
                item = item.child(icon(tab.icon(), 15., t.c("shell-muted")));
            } else if matches!(action, Action::MoveTerminalBottom) {
                item = item.child(icon("SidebarBottomIcon", 15., t.c("shell-muted")));
            }
            item = item.child(div().flex_1().min_w_0().truncate().child(label));
            if matches!(action,Action::Open(p) if Some(p)==self.pane) {
                item = item.child(icon("Tick02Icon", 14., t.c("control-on")));
            }
            items = items.child(item);
        }
        panel = panel.child(div().relative().max_h(px(max_h)).child(items).child(
            crate::ui::scrollbar("tab-actions-scrollbar", &self.tab_strip.menu_scroll, t),
        ));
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
        let selected = open.iter().position(|&p| p == active).unwrap_or(0);
        let tab_height = tool_size(t);
        let labels: Vec<_> = open.iter().map(|&p| self.label_for_tab(p)).collect();
        let widths: Vec<_> = labels
            .iter()
            .enumerate()
            .map(|(i, label)| {
                let mut run = window.text_style().to_run(label.len());
                run.font = self.settings.ui_font();
                if i == selected {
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
                let side = 9. + 16. + 6. + 24. + if preview { 2. } else { 0. };
                (line.width.as_f32() + side).ceil().min(180. * t.ui_scale())
            })
            .collect();
        let limit = fit(&widths, selected, available);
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
        let current = (owner, active, open.clone(), room.to_bits(), t.ui.to_bits());
        if self.tab_strip.last.as_ref() != Some(&current) {
            self.tab_strip.hovered = None;
            if !open.is_empty() {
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
            let tip = label.clone();
            let ghost = label.clone();
            let tight = compact && !on;
            let icon_and_close = on && room < TITLED_TAB_MIN;
            let focus = self.tab_strip.handle(tab, cx);
            let reveal_close = self.tab_strip.hovered == Some(tab)
                || (focus.is_focused(window) && window.last_input_was_keyboard());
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
                .aria_label(label.clone())
                .track_focus(&focus)
                .tab_stop(on || (active == Pane::Surfaces && i == 0))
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
                .focus_visible(|s| s.bg(t.c("control-on-tint")))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .when(on, |d| {
                    d.bg(t.c("tab-active-bg"))
                        .font_weight(crate::ui::text_medium(&label))
                })
                .when(!on, |d| {
                    d.hover(|s| {
                        s.bg(t.c("pane-tab-hover"))
                            .text_color(t.c("pane-tab-ink-active"))
                    })
                })
                .text_color(t.c(if on {
                    "pane-tab-ink-active"
                } else {
                    "pane-tab-ink"
                }))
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
                    app.tab_key(tab, event, window, cx);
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
                .on_drop(cx.listener(move |app, d: &Drag, _, cx| {
                    if d.session == owner && owner == app.active {
                        app.sessions[owner].panel.move_to(d.pane, tab);
                        cx.notify();
                    }
                }))
                .child(
                    row().size(px(16.)).flex_none().justify_center().child(
                        icon(
                            if reviewing_turn {
                                "GitCompareIcon"
                            } else {
                                tab.icon()
                            },
                            14.,
                            t.c(if on {
                                "pane-tab-icon-active"
                            } else {
                                "pane-tab-icon"
                            }),
                        )
                        .group_hover("pane-tab", |s| s.text_color(t.c("pane-tab-icon-active"))),
                    ),
                );
            if !tight && !icon_and_close {
                item = item.child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .when(preview, |d| d.italic().pr(px(2.)))
                        .child(label),
                );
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
                item = item.child(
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
                        .opacity(close_opacity(
                            tab,
                            on,
                            reveal_close,
                            self.glide.moving(),
                            t,
                            window,
                            cx,
                        ))
                        .focus_visible(|s| s.opacity(1.).bg(t.c("control-on-tint")))
                        .rounded(px(5.))
                        .hover(|s| s.bg(t.c("pane-tab-x-hover")).opacity(1.))
                        .on_click(cx.listener(move |app, _, window, cx| {
                            cx.stop_propagation();
                            app.close_surface(tab, window, cx);
                        }))
                        .child(icon("Cancel01Icon", 11., t.c("text-tertiary"))),
                );
            }
            #[cfg(feature = "visual-tests")]
            let item = item.when(on, |tab| {
                tab.child(
                    gpui::canvas(
                        |rect, _, _| crate::visual_tests::record_target("selected-tab-face", rect),
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
            });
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
                .get_or_insert_with(|| cx.focus_handle())
                .clone();
            header = header.child(
                test_target(row(), "panel-tabs-list")
                    .id("panel-tab-count")
                    .role(Role::Button)
                    .aria_label(label)
                    .aria_expanded(self.tab_strip.menu.is_some_and(|m| m.tab.is_none()))
                    .track_focus(&focus)
                    .tab_stop(true)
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
