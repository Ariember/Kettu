mod terminal_dock;

pub(crate) use terminal_dock::bottom_terminal_intercepts_close;

use crate::{Pane, Workbench};
use gpui::{
    Context, CursorStyle, DragMoveEvent, Empty, FocusHandle, KeyDownEvent, Window, div, prelude::*,
    px,
};

pub const GAP: f32 = 8.;
pub const TITLE_ROW: f32 = 44.;
pub const HEADER: f32 = TITLE_ROW;
pub const BAND: f32 = 0.;
pub const HAS_CAPTION_BUTTONS: bool = !cfg!(target_os = "macos");
pub const CAPTION_WIDTH: f32 = 138.;
pub const CAPTION_ROOM: f32 = if HAS_CAPTION_BUTTONS {
    CAPTION_WIDTH - GAP
} else {
    0.
};
pub(crate) const MIN_FLOATING_BOARD_STAGE_PX: f32 = 720.;
pub(crate) const WIDE_BOARD_WINDOW_PX: f32 = 1100.;
pub(crate) const NARROW: f32 = 760.;
const DEFAULT_BOTTOM_TERMINAL_HEIGHT: f32 = 260.;
const SIDEBAR: f32 = 272.;
const MIN_SHEET: f32 = 360.;
const RESIZER_HIT: f32 = 14.;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum TerminalPlacement {
    #[default]
    Side,
    Bottom,
}

#[derive(Clone, Copy, Debug)]
pub enum Divider {
    Sidebar,
    Panel,
}

const MIN_COLUMN: f32 = 480.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ColumnEdge {
    pub right: bool,
    pub available: f32,
}

impl ColumnEdge {
    fn clamp(self, wanted: f32) -> f32 {
        wanted
            .clamp(MIN_COLUMN.min(self.available), self.available)
            .round()
    }
    fn drag(self, start: f32, dx: f32) -> f32 {
        self.clamp(start + if self.right { 2. * dx } else { -2. * dx })
    }
    fn step(self, start: f32, right: bool, shift: bool) -> f32 {
        let amount = if shift { 192. } else { 48. };
        self.clamp(start + if self.right == right { amount } else { -amount })
    }
}

pub struct Layout {
    pub sidebar: f32,
    pub(crate) activity_sidebar: bool,
    pub collapsed: bool,
    pub drawer: bool,
    pub(crate) drawer_was_open: bool,
    pub(crate) drawer_focus: Option<FocusHandle>,
    pub narrow: bool,
    pub panel_width: Option<f32>,
    pub thread_width: Option<f32>,
    grab: Option<(f32, f32)>,
    pub maximized: bool,
    pub tabs_menu: bool,
    pub(crate) board_last_open: bool,
    pub(crate) terminal_placement: TerminalPlacement,
    pub(crate) bottom_terminal_height: f32,
    pub(crate) bottom_terminal_used: bool,
    pub(crate) bottom_terminal_focus: Option<FocusHandle>,
    viewport_width: Option<f32>,
    reconciled_terminal_dock: Option<(TerminalPlacement, bool)>,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            sidebar: SIDEBAR,
            activity_sidebar: false,
            collapsed: false,
            drawer: false,
            drawer_was_open: false,
            drawer_focus: None,
            narrow: false,
            panel_width: None,
            thread_width: None,
            grab: None,
            maximized: false,
            tabs_menu: false,
            board_last_open: false,
            terminal_placement: TerminalPlacement::Side,
            bottom_terminal_height: DEFAULT_BOTTOM_TERMINAL_HEIGHT,
            bottom_terminal_used: false,
            bottom_terminal_focus: None,
            viewport_width: None,
            reconciled_terminal_dock: None,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Frame {
    pub left: f32,
    pub content: f32,
    pub panel: f32,
    pub height: f32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PluginPaneTarget {
    pub(crate) plugin_id: String,
    pub(crate) view_id: String,
    pub(crate) title: Option<String>,
    pub(crate) icon: Option<String>,
    pub(crate) params: std::collections::BTreeMap<String, String>,
}

pub struct Panel {
    pub current: Option<Pane>,
    last: Pane,
    pub tabs: Vec<Pane>,
    pub(crate) plugin_panes: Vec<PluginPaneTarget>,
    pub(crate) active_plugin_pane: Option<usize>,
    pub(crate) bottom_terminal_open: bool,
    pub(super) narrow_parked_bottom_terminal: bool,
    pub(crate) floating_board_open: bool,
    pub(crate) floating_board_auto_hidden: bool,
    board_draft_seen: bool,
    board_default_applied: bool,
    board_draft_choice: Option<bool>,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            current: None,
            last: Pane::Surfaces,
            tabs: vec![],
            plugin_panes: vec![],
            active_plugin_pane: None,
            bottom_terminal_open: false,
            narrow_parked_bottom_terminal: false,
            floating_board_open: false,
            floating_board_auto_hidden: false,
            board_draft_seen: false,
            board_default_applied: false,
            board_draft_choice: None,
        }
    }
}

impl Panel {
    pub fn select(&mut self, pane: Option<Pane>) {
        if let Some(tab) = pane {
            self.last = tab;
            if tab != Pane::Surfaces && !self.tabs.contains(&tab) {
                self.tabs.push(tab);
            }
        }
        self.current = pane;
    }

    pub(crate) fn open_plugin_pane(&mut self, target: PluginPaneTarget) {
        if let Some(idx) = self
            .plugin_panes
            .iter()
            .position(|p| p.plugin_id == target.plugin_id && p.view_id == target.view_id)
        {
            self.plugin_panes[idx] = target;
            self.active_plugin_pane = Some(idx);
        } else {
            self.plugin_panes.push(target);
            self.active_plugin_pane = Some(self.plugin_panes.len() - 1);
        }
        self.select(Some(Pane::Plugin));
    }

    pub(crate) fn active_plugin_pane(&self) -> Option<&PluginPaneTarget> {
        self.active_plugin_pane
            .and_then(|idx| self.plugin_panes.get(idx))
            .or_else(|| self.plugin_panes.last())
    }

    pub(crate) fn select_plugin_pane(&mut self, index: usize) -> bool {
        if index >= self.plugin_panes.len() {
            return false;
        }
        self.active_plugin_pane = Some(index);
        self.select(Some(Pane::Plugin));
        true
    }

    pub(crate) fn has_plugin_pane(&self, plugin_id: &str, view_id: &str) -> bool {
        self.plugin_panes
            .iter()
            .any(|p| p.plugin_id == plugin_id && p.view_id == view_id)
    }

    pub(crate) fn close_plugin_pane(&mut self, index: usize, collapse_empty: bool) -> bool {
        if index >= self.plugin_panes.len() {
            return false;
        }
        self.plugin_panes.remove(index);
        if self.plugin_panes.is_empty() {
            self.active_plugin_pane = None;
            self.close(Pane::Plugin, collapse_empty);
        } else {
            let next = match self.active_plugin_pane {
                Some(active) if active == index => index.min(self.plugin_panes.len() - 1),
                Some(active) if active > index => active - 1,
                Some(active) => active.min(self.plugin_panes.len() - 1),
                None => self.plugin_panes.len() - 1,
            };
            self.active_plugin_pane = Some(next);
        }
        true
    }

    #[allow(dead_code)] // Mirrors upstream `dropGonePluginPanes` for startup/reload cleanup.
    pub(crate) fn drop_missing_plugin_panes(
        &mut self,
        present: &std::collections::HashSet<(String, String)>,
        collapse_empty: bool,
    ) {
        let mut idx = 0;
        while idx < self.plugin_panes.len() {
            let keep = present.contains(&(
                self.plugin_panes[idx].plugin_id.clone(),
                self.plugin_panes[idx].view_id.clone(),
            ));
            if keep {
                idx += 1;
            } else {
                self.close_plugin_pane(idx, collapse_empty);
            }
        }
    }

    fn close(&mut self, tab: Pane, collapse_empty: bool) {
        if tab == Pane::Terminal {
            self.narrow_parked_bottom_terminal = false;
        }
        if tab == Pane::Plugin {
            self.plugin_panes.clear();
            self.active_plugin_pane = None;
        }
        let Some(index) = self.tabs.iter().position(|&other| other == tab) else {
            return;
        };
        self.tabs.remove(index);
        if self.last == tab {
            self.last = self
                .tabs
                .get(index)
                .or_else(|| self.tabs.last())
                .copied()
                .unwrap_or(Pane::Surfaces);
        }
        if self.current == Some(tab) {
            self.current = (!collapse_empty || !self.tabs.is_empty()).then_some(self.last);
        }
    }

    pub(crate) fn move_to(&mut self, tab: Pane, target: Pane) {
        if let Some(from) = self.tabs.iter().position(|&p| p == tab)
            && let Some(to) = self.tabs.iter().position(|&p| p == target)
            && from != to
        {
            self.tabs.remove(from);
            self.tabs.insert(to, tab);
        }
    }

    /// Mirrors `reconcileFloatingBoardSidePanelTransition` in `src/shared/floating-board-auto-hide.ts`.
    pub(crate) fn reconcile_side_panel_transition(
        &mut self,
        was_side_open: bool,
        is_side_open: bool,
        auto_hide_enabled: bool,
        floating: bool,
    ) {
        if !auto_hide_enabled || !floating {
            self.floating_board_auto_hidden = false;
        } else if !was_side_open && is_side_open {
            if self.floating_board_open {
                self.floating_board_open = false;
                self.floating_board_auto_hidden = true;
            } else {
                self.floating_board_auto_hidden = false;
            }
        } else if was_side_open && !is_side_open {
            if self.floating_board_auto_hidden {
                self.floating_board_open = true;
                self.floating_board_auto_hidden = false;
            }
        } else if !is_side_open || (self.floating_board_open && self.floating_board_auto_hidden) {
            self.floating_board_auto_hidden = false;
        }
    }

    /// Mirrors `applyManualFloatingBoardChange` in `src/shared/floating-board-auto-hide.ts`.
    /// Returns `(next_open, should_collapse_side_panel)`.
    pub(crate) fn apply_manual_floating_board(
        &mut self,
        open: Option<bool>,
        auto_hide_enabled: bool,
        side_panel_open: bool,
    ) -> (bool, bool) {
        let next_open = open.unwrap_or(!self.floating_board_open);
        self.floating_board_open = next_open;
        self.floating_board_auto_hidden = false;
        let should_collapse_side_panel = next_open && auto_hide_enabled && side_panel_open;
        (next_open, should_collapse_side_panel)
    }

    /// Mirrors `applyNewSessionFloatingBoardDefault` in `src/shared/floating-board-auto-hide.ts`.
    pub(crate) fn apply_new_session_floating_default(
        &mut self,
        side_panel_open: bool,
        auto_hide_enabled: bool,
    ) {
        if self.floating_board_open || self.floating_board_auto_hidden {
            return;
        }
        if auto_hide_enabled && side_panel_open {
            self.floating_board_auto_hidden = true;
        } else {
            self.floating_board_open = true;
        }
    }

    /// Undocks `Pane::Board` into floating mode, returning whether the side panel became closed.
    pub(crate) fn migrate_board_to_floating(&mut self) -> bool {
        self.floating_board_auto_hidden = false;
        let was_active = self.current == Some(Pane::Board);
        if let Some(index) = self.tabs.iter().position(|&p| p == Pane::Board) {
            self.tabs.remove(index);
            if self.last == Pane::Board {
                self.last = self
                    .tabs
                    .get(index)
                    .or_else(|| self.tabs.last())
                    .copied()
                    .unwrap_or(Pane::Surfaces);
            }
        }
        if was_active {
            self.current = None;
            self.floating_board_open = true;
            true
        } else {
            false
        }
    }

    /// Docks an open floating board back into the side panel when no other side pane is showing.
    pub(crate) fn migrate_board_to_side(&mut self) -> bool {
        let was_floating = self.floating_board_open;
        self.floating_board_open = false;
        self.floating_board_auto_hidden = false;
        if was_floating && self.current.is_none() {
            self.select(Some(Pane::Board));
            true
        } else {
            false
        }
    }
}

/// Mirrors `shouldAutoOpenNewSessionBoard` in upstream `stores/view.ts:4281`.
pub(crate) fn should_auto_open_new_session_board(
    mode: usize,
    board_last_open: bool,
    viewport_width: f32,
    narrow: bool,
) -> bool {
    if mode == 0 || narrow || viewport_width < WIDE_BOARD_WINDOW_PX {
        return false;
    }
    match mode {
        1 => true,
        2 => board_last_open,
        _ => false,
    }
}

pub(crate) fn remote_pane_unavailable_notice(tab: Pane, t: crate::ui::Theme) -> &'static str {
    match tab {
        Pane::Board => t.tr(
            "Board is unavailable in a remote host window.",
            "远端主机窗口暂不支持看板。",
        ),
        Pane::Swarm => t.tr(
            "Swarm is unavailable in a remote host window.",
            "远端主机窗口暂不支持 Swarm。",
        ),
        Pane::Artifacts | Pane::Deck => t.tr(
            "Local artifacts are unavailable in a remote host window.",
            "远端主机窗口暂不支持本机产物。",
        ),
        Pane::Devices => t.tr(
            "Mobile devices are unavailable in a remote host window.",
            "远端主机窗口暂不支持移动设备。",
        ),
        _ => t.tr(
            "This feature is unavailable in a remote host window.",
            "远端主机窗口暂不支持此功能。",
        ),
    }
}

fn should_ensure_live_diff_git(live: bool, on_chat: bool, pane: Option<Pane>) -> bool {
    live && on_chat && pane == Some(Pane::Diff)
}

fn devices_pane_allowed(live: bool, remote: bool, started: bool) -> bool {
    live && !remote && started
}

fn should_clear_live_device_view(previous: Option<Pane>, next: Option<Pane>) -> bool {
    previous == Some(Pane::Devices) && next != Some(Pane::Devices)
}

fn panel_toggle_target(
    panel: &Panel,
    current: Option<Pane>,
    terminal_in_bottom: bool,
    remote: bool,
) -> Option<Pane> {
    let mut next = current.is_none().then_some(panel.last);
    if (terminal_in_bottom && next == Some(Pane::Terminal))
        || (remote && next.is_some_and(|p| !p.available_in_remote()))
    {
        next = panel
            .tabs
            .iter()
            .copied()
            .find(|&p| {
                (!terminal_in_bottom || p != Pane::Terminal) && (!remote || p.available_in_remote())
            })
            .or(Some(Pane::Surfaces));
    }
    next
}

impl Layout {
    pub fn column(&self, available: f32, prose: f32, wide: bool) -> f32 {
        let preset = if wide { 72. } else { 48. };
        self.thread_width
            .unwrap_or(preset * (prose + 1.) + 8.)
            .min(available)
            .round()
    }

    pub(crate) fn expanded_sidebar_width(&self, w: f32) -> f32 {
        crate::sidebar::activity_bar::effective_expanded_sidebar_width(
            self.activity_sidebar,
            self.sidebar,
            w,
            GAP,
            MIN_SHEET,
        )
    }

    fn left(&self, w: f32) -> f32 {
        if w < NARROW || self.collapsed {
            crate::sidebar::activity_bar::collapsed_left_inset(self.activity_sidebar, GAP)
        } else {
            self.expanded_sidebar_width(w)
        }
    }

    pub fn frame(&mut self, w: f32, h: f32, pane: Option<Pane>) -> Frame {
        self.narrow = w < NARROW;
        self.viewport_width = Some(w);
        if !self.narrow {
            self.drawer = false;
        }
        self.geometry(w, h, pane)
    }

    pub(crate) fn can_split(&self, w: f32) -> bool {
        let left = self.left(w);
        let available = (w - left - GAP).max(0.);
        available - GAP >= 2. * MIN_SHEET
    }

    pub(crate) fn panel_covers_chat_cached_width(&self, pane: Option<Pane>) -> bool {
        pane.is_some()
            && (self.maximized || self.viewport_width.is_some_and(|w| !self.can_split(w)))
    }

    pub(crate) fn show_expand_pane(&self, w: f32) -> bool {
        self.maximized || self.can_split(w)
    }

    pub(crate) fn geometry(&self, w: f32, h: f32, pane: Option<Pane>) -> Frame {
        let left = self.left(w);
        let available = (w - left - GAP).max(0.);
        let split_width = available - GAP;
        let (content, panel) = match pane {
            None => (available, 0.),
            Some(_) if self.maximized || split_width < 2. * MIN_SHEET => (0., available),
            Some(tab) => {
                let default_width = if tab == Pane::Deck && available >= 648. + 560. {
                    648.
                } else {
                    480.
                };
                let panel = self
                    .panel_width
                    .unwrap_or(default_width)
                    .clamp(MIN_SHEET, split_width - MIN_SHEET);
                (split_width - panel, panel)
            }
        };
        Frame {
            left,
            content,
            panel,
            height: (h - GAP).max(0.),
        }
    }

    fn resize(&mut self, divider: Divider, x: f32, w: f32) {
        match divider {
            Divider::Sidebar => {
                self.sidebar =
                    crate::sidebar::activity_bar::clamp_sidebar_width(self.activity_sidebar, x);
            }
            Divider::Panel => {
                let space = w - self.left(w) - GAP * 2.;
                if space >= MIN_SHEET * 2. {
                    let desired = (w - GAP * 1.5 - x).round();
                    self.panel_width = Some(desired.clamp(MIN_SHEET, space - MIN_SHEET));
                }
            }
        }
    }
}

impl Workbench {
    pub(crate) fn column_edge(
        &self,
        right: bool,
        width: f32,
        available: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = self.theme;
        let edge = ColumnEdge { right, available };
        let id = if right { "column-right" } else { "column-left" };
        // The full scrolling viewport includes the 32px insets on both sides.
        let inset = px((available - width) * 0.5 + 32. - 15.);
        let ink = t.c("border-strong");
        div()
            .id(id)
            .absolute()
            .top_0()
            .bottom_0()
            .w(px(12.))
            .when(right, |d| d.right(inset))
            .when(!right, |d| d.left(inset))
            .cursor(CursorStyle::ResizeColumn)
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| s.bg(t.c("control-on-tint")))
            .group(id)
            .flex()
            .justify_center()
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, _| {
                    this.layout.grab = Some((event.position.x.as_f32(), width));
                }),
            )
            .on_drag(edge, |_, _, _, cx| cx.new(|_| Empty))
            .on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                if event.click_count() == 2 {
                    this.layout.thread_width = None;
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                this.layout.thread_width = match event.keystroke.key.as_str() {
                    "home" => None,
                    key @ ("left" | "right") => {
                        Some(edge.step(width, key == "right", event.keystroke.modifiers.shift))
                    }
                    _ => return,
                };
                window.prevent_default();
                cx.stop_propagation();
                cx.notify();
            }))
            .child(div().w(px(1.)).h_full().group_hover(id, move |s| s.bg(ink)))
    }

    pub(crate) fn drag_column(
        &mut self,
        event: &DragMoveEvent<ColumnEdge>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((x, start)) = self.layout.grab {
            let width = event
                .drag(cx)
                .drag(start, event.event.position.x.as_f32() - x);
            if self.layout.thread_width != Some(width) {
                self.layout.thread_width = Some(width);
                cx.notify();
            }
        }
    }

    pub(crate) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.toggle_sidebar_with_pointer(false, cx);
    }

    pub(crate) fn toggle_sidebar_with_pointer(
        &mut self,
        from_pointer: bool,
        cx: &mut Context<Self>,
    ) {
        if self.layout.narrow {
            self.sidebar.peek.clear();
            self.layout.drawer = !self.layout.drawer;
        } else {
            let collapsing = !self.layout.collapsed;
            self.layout.collapsed = collapsing;
            if collapsing {
                self.sidebar.peek.on_collapse(from_pointer);
            } else {
                self.sidebar.peek.on_expand();
            }
            if self.layout.panel_covers_chat_cached_width(self.pane) {
                self.layout.bottom_terminal_used = false;
            }
        }
        cx.notify();
    }

    pub(crate) fn board_uses_floating(&self, index: usize) -> bool {
        !(self.live.is_some() && self.is_remote_workspace())
            && self.settings.board_placement_floating
            && self
                .sessions
                .get(index)
                .is_some_and(|s| !s.is_draft() && !s.archived)
    }

    pub(crate) fn board_is_open(&self, index: usize) -> bool {
        let Some(session) = self.sessions.get(index) else {
            return false;
        };
        let side_open = if index == self.active {
            self.pane == Some(Pane::Board)
        } else {
            session.panel.current == Some(Pane::Board)
        };
        if self.board_uses_floating(index) {
            session.panel.floating_board_open || side_open
        } else {
            side_open
        }
    }

    fn collapse_side_pane_for_floating_board(&mut self, cx: &mut Context<Self>) {
        let leaving_devices = should_clear_live_device_view(self.pane, None);
        self.pane = None;
        if leaving_devices {
            self.leave_live_devices(cx);
        }
        self.tab_strip.dismiss();
        self.tab_strip.used = false;
        self.sessions[self.active].panel.select(None);
        self.sync_request_panel(cx);
        self.sync_working_diff(cx);
        self.layout.tabs_menu = false;
        self.layout.maximized = false;
    }

    pub(crate) fn toggle_board(
        &mut self,
        explicit: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page != crate::Page::Chat {
            return;
        }
        if self.live.is_some() && self.is_remote_workspace() {
            self.layout.tabs_menu = false;
            if explicit != Some(false) {
                self.notice(remote_pane_unavailable_notice(Pane::Board, self.theme), cx);
            }
            return;
        }
        let id = self.active;
        if self.board_uses_floating(id) {
            if self.pane == Some(Pane::Board) {
                let next_open = explicit.unwrap_or(false);
                self.collapse_side_pane_for_floating_board(cx);
                let panel = &mut self.sessions[id].panel;
                panel.migrate_board_to_floating();
                panel.floating_board_open = next_open;
                panel.floating_board_auto_hidden = false;
                self.layout.board_last_open = next_open;
                self.remember_live_board_view(cx);
                cx.notify();
                return;
            }
            let side_panel_open = self.pane.is_some();
            let auto_hide = self.settings.auto_hide_floating_board;
            let (next_open, collapse_side) = self.sessions[id].panel.apply_manual_floating_board(
                explicit,
                auto_hide,
                side_panel_open,
            );
            if collapse_side {
                self.collapse_side_pane_for_floating_board(cx);
            }
            self.layout.board_last_open = next_open;
            self.remember_live_board_view(cx);
            cx.notify();
            return;
        }
        let currently_open = self.pane == Some(Pane::Board);
        let next_open = explicit.unwrap_or(!currently_open);
        if self.sessions[id].is_draft() {
            self.sessions[id].panel.board_draft_choice = Some(next_open);
        }
        self.layout.board_last_open = next_open;
        if next_open {
            self.activate_tab(Pane::Board, window, cx);
        } else if currently_open {
            self.show_pane(None, cx);
            self.focus_panel(window, cx);
        }
        self.remember_live_board_view(cx);
    }

    pub(crate) fn set_board_placement(&mut self, floating: bool, cx: &mut Context<Self>) {
        if self.settings.board_placement_floating == floating {
            return;
        }
        self.settings.board_placement_floating = floating;
        let active = self.active;
        if floating {
            for (idx, session) in self.sessions.iter_mut().enumerate() {
                session.panel.floating_board_auto_hidden = false;
                if session.is_draft() || session.archived {
                    continue;
                }
                if idx == active && self.pane == Some(Pane::Board) {
                    session.panel.current = Some(Pane::Board);
                }
                if session.panel.migrate_board_to_floating() && idx == active {
                    self.pane = session.panel.current;
                    if self.pane.is_none() {
                        self.layout.maximized = false;
                    }
                }
            }
        } else {
            for (idx, session) in self.sessions.iter_mut().enumerate() {
                if idx == active && self.pane.is_some() {
                    session.panel.current = self.pane;
                }
                if session.panel.migrate_board_to_side() && idx == active {
                    self.pane = Some(Pane::Board);
                    self.layout.maximized = false;
                }
            }
        }
        self.remember_live_board_view(cx);
        cx.notify();
    }

    pub(crate) fn set_new_session_board(&mut self, mode: usize, cx: &mut Context<Self>) {
        let normalized = if mode <= 2 { mode } else { 0 };
        if self.settings.new_session_board == normalized {
            return;
        }
        self.settings.new_session_board = normalized;
        self.remember_live_board_view(cx);
        cx.notify();
    }

    pub(crate) fn set_auto_hide_floating_board(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.settings.auto_hide_floating_board = enabled;
        if !enabled {
            for session in &mut self.sessions {
                session.panel.floating_board_auto_hidden = false;
            }
        }
        cx.notify();
    }

    /// Applies the new-session board default exactly once when a draft transitions into
    /// a newly created formal session on a wide viewport (`>= 1100px`). Never triggers
    /// when opening an already-existing historical session, and performs zero writes on
    /// steady-state frames.
    pub(crate) fn sync_new_session_board_default(&mut self, viewport_width: f32) {
        if self.live.is_some() && self.is_remote_workspace() {
            return;
        }
        let id = self.active;
        let Some(session) = self.sessions.get(id) else {
            return;
        };
        let is_draft = session.is_draft();
        let archived = session.archived;
        let panel = &mut self.sessions[id].panel;
        if is_draft {
            if !panel.board_draft_seen {
                panel.board_draft_seen = true;
            }
            return;
        }
        if !panel.board_draft_seen || panel.board_default_applied {
            return;
        }
        panel.board_draft_seen = false;
        panel.board_default_applied = true;
        if archived || panel.board_draft_choice.is_some() {
            return;
        }
        let narrow = viewport_width < NARROW;
        if !should_auto_open_new_session_board(
            self.settings.new_session_board,
            self.layout.board_last_open,
            viewport_width,
            narrow,
        ) {
            return;
        }
        if self.settings.board_placement_floating {
            let side_open = self.pane.is_some();
            let auto_hide = self.settings.auto_hide_floating_board;
            self.sessions[id]
                .panel
                .apply_new_session_floating_default(side_open, auto_hide);
        } else if self.pane.is_none() {
            self.pane = Some(Pane::Board);
            self.sessions[id].panel.select(Some(Pane::Board));
            self.layout.maximized = false;
        }
    }

    pub(crate) fn show_pane(&mut self, pane: Option<Pane>, cx: &mut Context<Self>) {
        if self.live.is_some()
            && self.is_remote_workspace()
            && let Some(tab) = pane.filter(|tab| !tab.available_in_remote())
        {
            self.layout.tabs_menu = false;
            self.notice(remote_pane_unavailable_notice(tab, self.theme), cx);
            return;
        }
        if pane == Some(Pane::Devices)
            && !devices_pane_allowed(
                self.live.is_some(),
                self.is_remote_workspace(),
                !self.sessions[self.active].messages.is_empty(),
            )
        {
            self.layout.tabs_menu = false;
            self.notice(
                if self.live.is_some() {
                    self.theme.tr("After the first message", "发出第一条消息后")
                } else {
                    self.theme.tr("Currently unavailable", "当前不可用")
                },
                cx,
            );
            return;
        }
        if pane == Some(Pane::Terminal) && self.terminal_in_bottom() {
            self.open_bottom_terminal(cx);
            return;
        }
        let leaving_devices = should_clear_live_device_view(self.pane, pane);
        let was_side_open = self.pane.is_some();
        self.pane = pane;
        if leaving_devices {
            self.leave_live_devices(cx);
        }
        self.tab_strip.dismiss();
        self.tab_strip.used = pane.is_some();
        if pane.is_some() {
            self.layout.bottom_terminal_used = false;
        }
        self.sessions[self.active].panel.select(pane);
        let floating = self.board_uses_floating(self.active);
        let auto_hide = self.settings.auto_hide_floating_board;
        let panel = &mut self.sessions[self.active].panel;
        if pane == Some(Pane::Board) {
            panel.floating_board_open = false;
            panel.floating_board_auto_hidden = false;
        } else {
            panel.reconcile_side_panel_transition(
                was_side_open,
                pane.is_some(),
                auto_hide,
                floating,
            );
        }
        self.sync_request_panel(cx);
        if self.live.is_none() {
            self.sync_working_diff(cx);
        } else if !self.is_remote_workspace() && pane == Some(Pane::Deck) {
            self.ensure_live_artifacts_loaded(cx);
        }
        self.layout.tabs_menu = false;
        if pane.is_none() {
            self.layout.maximized = false;
        }
        cx.notify();
    }

    /// A narrow sheet can cover the chat even when the maximize toggle is off.
    pub(crate) fn panel_covers_chat(&self, window: &Window) -> bool {
        let size = window.viewport_size();
        self.pane.is_some()
            && self
                .layout
                .geometry(size.width.as_f32(), size.height.as_f32(), self.pane)
                .content
                == 0.
    }

    /// Explicit keyboard navigation must return to a visible input. Merely
    /// focusing the editor leaves a full-width side sheet in front of it.
    pub(crate) fn reveal_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.layout.maximized = false;
        self.layout.drawer = false;
        self.layout.tabs_menu = false;
        self.tab_strip.dismiss();
        self.tab_strip.used = false;
        self.layout.bottom_terminal_used = false;
        if self.panel_covers_chat(window) {
            self.show_pane(None, cx);
        }
        self.composer.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn focus_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if should_ensure_live_diff_git(
            self.live.is_some(),
            self.page == crate::Page::Chat,
            self.pane,
        ) {
            self.ensure_git_pane(window, cx);
        }
        match self.pane {
            Some(Pane::Surfaces) => self.focus_surfaces(window, cx),
            Some(Pane::SideChat) => self
                .ensure_side_session(self.active, window, cx)
                .update(cx, |state, cx| state.focus(window, cx)),
            Some(Pane::Terminal) => self.focus_terminal_pane(window, cx),
            Some(Pane::Deck) if self.live.is_some() && !self.is_remote_workspace() => {
                let focus = self
                    .live_artifacts
                    .deck
                    .focus
                    .get_or_insert_with(|| cx.focus_handle().tab_stop(true))
                    .clone();
                focus.focus(window, cx);
            }
            None => self.composer.focus(window, cx),
            _ => self.focus.focus(window, cx),
        }
    }

    pub(crate) fn activate_tab(&mut self, tab: Pane, window: &mut Window, cx: &mut Context<Self>) {
        self.show_pane(Some(tab), cx);
        if tab == Pane::Terminal && self.terminal_in_bottom() {
            self.focus_terminal_pane(window, cx);
        } else {
            self.focus_panel(window, cx);
        }
    }

    pub(crate) fn close_panel_tab(
        &mut self,
        tab: Pane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = &mut self.sessions[self.active].panel;
        panel.close(tab, self.settings.collapse_empty_panel);
        let next = panel.current;
        match tab {
            Pane::Diff => {
                if self.live.is_some() {
                    self.clear_live_diff();
                } else {
                    self.clear_working_diff();
                }
            }
            Pane::Deck if self.live.is_some() => self.live_artifacts.deck.clear_active(),
            Pane::Devices => self.leave_live_devices(cx),
            Pane::Git => self.close_turn_review(cx),
            Pane::Plugin => self.on_plugin_side_pane_closed(cx),
            _ => {}
        }
        if self.pane != next {
            self.show_pane(next, cx);
            self.focus_panel(window, cx);
        } else {
            cx.notify();
        }
        if tab == Pane::Board && !self.board_uses_floating(self.active) {
            self.layout.board_last_open = false;
            self.remember_live_board_view(cx);
        }
    }

    pub(crate) fn toggle_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = panel_toggle_target(
            &self.sessions[self.active].panel,
            self.pane,
            self.terminal_in_bottom(),
            self.live.is_some() && self.is_remote_workspace(),
        );
        self.show_pane(next, cx);
        self.focus_panel(window, cx);
    }

    pub(crate) fn divider(
        &self,
        which: Divider,
        x: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (id, ink) = match which {
            Divider::Sidebar => ("resize-sidebar", self.theme.c("border-strong")),
            Divider::Panel => ("resize-panel", self.theme.c("border-strong")),
        };
        div()
            .id(id)
            .absolute()
            .top(px(TITLE_ROW))
            .bottom(px(GAP))
            .left(px(x - RESIZER_HIT / 2.))
            .w(px(RESIZER_HIT))
            .flex()
            .justify_center()
            .group(id)
            .cursor(CursorStyle::ResizeColumn)
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| s.bg(self.theme.c("control-on-tint")))
            .on_drag(which, |_, _, _, cx| cx.new(|_| Empty))
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                if event.click_count() == 2 {
                    match which {
                        Divider::Sidebar => {
                            let (_, default_w, _) =
                                crate::sidebar::activity_bar::sidebar_width_bounds(
                                    this.settings.activity_sidebar,
                                );
                            this.remember_sidebar_width(default_w);
                        }
                        Divider::Panel => this.layout.panel_width = None,
                    }
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let step = if event.keystroke.modifiers.shift {
                    48.
                } else {
                    16.
                };
                let delta = match event.keystroke.key.as_str() {
                    "left" => -step,
                    "right" => step,
                    _ => return,
                };
                this.layout
                    .resize(which, x + delta, window.viewport_size().width.as_f32());
                if matches!(which, Divider::Sidebar) {
                    this.remember_sidebar_width(this.layout.sidebar);
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .child(div().w(px(1.)).h_full().group_hover(id, move |s| s.bg(ink)))
    }

    pub(crate) fn drag_divider(
        &mut self,
        event: &DragMoveEvent<Divider>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let which = *event.drag(cx);
        self.layout.resize(
            which,
            event.event.position.x.as_f32(),
            window.viewport_size().width.as_f32(),
        );
        if matches!(which, Divider::Sidebar) {
            self.remember_sidebar_width(self.layout.sidebar);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn centered_column_respects_both_edges_the_preset_and_the_viewport() {
        let mut layout = Layout::default();
        assert_eq!(layout.column(1200., 14., false), 728.);
        assert_eq!(layout.column(1200., 14., true), 1088.);
        let right = ColumnEdge {
            right: true,
            available: 984.,
        };
        let left = ColumnEdge {
            right: false,
            ..right
        };
        assert_eq!(left.drag(728., -50.), right.drag(728., 50.));
        assert_eq!(right.drag(728., 50.), 828.);
        assert_eq!(left.step(728., false, false), 776.);
        assert_eq!(right.step(728., false, true), 536.);
        assert_eq!(right.step(550., false, true), 480.);
        assert_eq!(left.step(971., false, true), 984.);
        layout.thread_width = Some(810.);
        assert_eq!(layout.column(320., 14., true), 320.);
        assert_eq!(layout.column(1200., 14., false), 810.);
    }

    #[test]
    fn hiding_is_distinct_from_closing_a_tab() {
        let mut panel = Panel::default();
        panel.select(Some(Pane::Files));
        panel.select(Some(Pane::Git));
        panel.select(Some(Pane::Deck));
        panel.select(Some(Pane::Terminal));
        panel.select(Some(Pane::Deck));
        panel.select(None);
        assert_eq!(panel.last, Pane::Deck);
        assert_eq!(
            panel.tabs,
            vec![Pane::Files, Pane::Git, Pane::Deck, Pane::Terminal]
        );
        panel.select(Some(panel.last));
        panel.close(Pane::Deck, false);
        assert_eq!(panel.current, Some(Pane::Terminal));
        panel.close(Pane::Files, false);
        assert_eq!(panel.current, Some(Pane::Terminal));
        assert_eq!(panel.tabs, vec![Pane::Git, Pane::Terminal]);
    }

    #[test]
    fn closing_the_last_tab_returns_to_the_picker_or_hides_it_by_preference() {
        for collapse in [true, false] {
            let mut panel = Panel::default();
            panel.select(Some(panel.last));
            assert_eq!(panel.current, Some(Pane::Surfaces));
            assert!(panel.tabs.is_empty());
            panel.select(Some(Pane::Artifacts));
            panel.select(Some(Pane::Artifacts));
            assert_eq!(panel.tabs, vec![Pane::Artifacts]);
            panel.close(Pane::Artifacts, collapse);
            assert!(panel.tabs.is_empty());
            assert_eq!(panel.current, (!collapse).then_some(Pane::Surfaces));
            assert_eq!(panel.last, Pane::Surfaces);
        }
    }

    #[test]
    fn moving_tabs_never_changes_focus_and_changes_the_next_neighbor() {
        let mut panel = Panel::default();
        for tab in [Pane::Files, Pane::Git, Pane::Board] {
            panel.select(Some(tab));
        }
        panel.move_to(Pane::Board, Pane::Files);
        assert_eq!(panel.tabs, vec![Pane::Board, Pane::Files, Pane::Git]);
        assert_eq!(panel.current, Some(Pane::Board));
        panel.close(Pane::Board, false);
        assert_eq!(panel.current, Some(Pane::Files));
        panel.select(Some(Pane::Git));
        panel.close(Pane::Git, false);
        assert_eq!(panel.current, Some(Pane::Files));
    }
    #[test]
    fn title_row_and_sheet_height_match_unified_chrome() {
        assert_eq!(TITLE_ROW, 44.);
        assert_eq!(HEADER, 44.);
        assert_eq!(BAND, 0.);
        assert_eq!(CAPTION_WIDTH, 138.);
        assert_eq!(CAPTION_ROOM, if HAS_CAPTION_BUTTONS { 130. } else { 0. });
        let mut layout = Layout::default();
        let f = layout.frame(1280., 820., None);
        assert_eq!(f.height, 820. - GAP);
    }

    #[test]
    fn workbench_matches_sheet_gaps_and_minimum_width() {
        let mut layout = Layout::default();
        let f = layout.frame(1280., 820., Some(Pane::Deck));
        assert_eq!((f.left, f.content, f.panel), (272., 512., 480.));
        for width in [640., 759., 760., 820., 1000., 1100., 1280., 1600., 2550.] {
            for desired in [180., 272., 400.] {
                layout.resize(Divider::Sidebar, desired, width);
                for pane in [None, Some(Pane::Deck), Some(Pane::Files)] {
                    let f = layout.frame(width, 700., pane);
                    let gutter = if f.content > 0. && f.panel > 0. {
                        GAP
                    } else {
                        0.
                    };
                    assert_eq!(f.left + f.content + gutter + f.panel + GAP, width);
                    assert!(f.content == 0. || f.content >= MIN_SHEET);
                    assert!(f.panel == 0. || f.panel >= MIN_SHEET);
                }
            }
        }
    }

    #[test]
    fn drawer_and_panel_resizes_preserve_the_desktop_split() {
        let mut layout = Layout::default();
        layout.resize(Divider::Panel, 808., 1280.);
        assert_eq!(layout.frame(1280., 820., Some(Pane::Files)).panel, 460.);
        let f = layout.frame(640., 600., Some(Pane::Git));
        assert!(layout.narrow);
        assert_eq!((f.left, f.content, f.panel), (8., 0., 624.));
        layout.drawer = true;
        let f = layout.frame(1280., 820., Some(Pane::Git));
        assert_eq!(f.panel, 460.);
        assert!(!layout.drawer);
        assert!(!layout.narrow);
    }

    #[test]
    fn expand_pane_hides_when_split_impossible_but_preserves_manual_restore() {
        let mut layout = Layout::default();
        // Narrow below 2 * MIN_SHEET + 3 * GAP (744px -> left=8, available=728, split_width=720px).
        assert!(!layout.can_split(640.));
        assert!(!layout.show_expand_pane(640.));
        assert!(!layout.can_split(743.));
        assert!(!layout.show_expand_pane(743.));
        assert!(layout.can_split(744.));
        assert!(layout.show_expand_pane(744.));

        // Wide window with docked 272px sidebar needs 272 + 720 + 16 = 1008px to split.
        assert!(!layout.can_split(1007.));
        assert!(!layout.show_expand_pane(1007.));
        assert!(layout.can_split(1008.));
        assert!(layout.show_expand_pane(1008.));
        layout.collapsed = true;
        assert!(layout.can_split(900.));
        assert!(layout.show_expand_pane(900.));
        layout.collapsed = false;

        // If the user explicitly maximized while wide, narrowing keeps the restore control
        // available so clearing it returns to split view once widened again.
        layout.maximized = true;
        assert!(!layout.can_split(640.));
        assert!(layout.show_expand_pane(640.));
        layout.maximized = false;
        assert!(!layout.show_expand_pane(640.));
        let wide = layout.frame(1280., 820., Some(Pane::Files));
        assert!(wide.content >= MIN_SHEET && wide.panel >= MIN_SHEET);
    }

    #[test]
    fn floating_board_auto_hide_reconciles_open_switch_close_and_manual_override() {
        let mut panel = Panel::default();
        assert!(!panel.floating_board_open && !panel.floating_board_auto_hidden);

        // Manual open when no side panel is open.
        assert_eq!(
            panel.apply_manual_floating_board(None, true, false),
            (true, false)
        );
        assert!(panel.floating_board_open && !panel.floating_board_auto_hidden);

        // Opening a side panel auto-hides the floating board.
        panel.reconcile_side_panel_transition(false, true, true, true);
        assert!(!panel.floating_board_open && panel.floating_board_auto_hidden);

        // Switching tabs while side panel stays open preserves auto-hidden marker.
        panel.reconcile_side_panel_transition(true, true, true, true);
        assert!(!panel.floating_board_open && panel.floating_board_auto_hidden);

        // Closing the side panel restores the floating board automatically.
        panel.reconcile_side_panel_transition(true, false, true, true);
        assert!(panel.floating_board_open && !panel.floating_board_auto_hidden);

        // Opening side panel again -> explicit manual close clears auto-hidden so later close stays closed.
        panel.reconcile_side_panel_transition(false, true, true, true);
        assert!(panel.floating_board_auto_hidden);
        assert_eq!(
            panel.apply_manual_floating_board(Some(false), true, true),
            (false, false)
        );
        assert!(!panel.floating_board_open && !panel.floating_board_auto_hidden);
        panel.reconcile_side_panel_transition(true, false, true, true);
        assert!(!panel.floating_board_open && !panel.floating_board_auto_hidden);

        // Manual open while a side panel is open signals mutual-exclusion collapse when auto-hide is enabled.
        assert_eq!(
            panel.apply_manual_floating_board(Some(true), true, true),
            (true, true)
        );
        assert!(panel.floating_board_open && !panel.floating_board_auto_hidden);
        assert_eq!(
            panel.apply_manual_floating_board(Some(true), false, true),
            (true, false)
        );
    }

    #[test]
    fn new_session_board_default_respects_mode_width_and_side_panel() {
        let default_mode = crate::settings::Settings::default().new_session_board;
        assert_eq!(default_mode, 0);
        assert!(!Layout::default().board_last_open);
        assert!(!should_auto_open_new_session_board(
            default_mode,
            true,
            1400.,
            false
        ));
        assert!(!should_auto_open_new_session_board(99, true, 1400., false));
        assert!(!should_auto_open_new_session_board(0, true, 1400., false));
        assert!(!should_auto_open_new_session_board(1, false, 1099., false));
        assert!(!should_auto_open_new_session_board(1, false, 1200., true));
        assert!(should_auto_open_new_session_board(1, false, 1100., false));
        assert!(!should_auto_open_new_session_board(2, false, 1280., false));
        assert!(should_auto_open_new_session_board(2, true, 1280., false));

        // When a side panel is already open and auto-hide is enabled, new-session default records auto-hidden.
        let mut with_side = Panel::default();
        with_side.apply_new_session_floating_default(true, true);
        assert!(!with_side.floating_board_open && with_side.floating_board_auto_hidden);
        with_side.reconcile_side_panel_transition(true, false, true, true);
        assert!(with_side.floating_board_open && !with_side.floating_board_auto_hidden);

        // When no side panel is open, new-session default opens immediately.
        let mut clean = Panel::default();
        clean.apply_new_session_floating_default(false, true);
        assert!(clean.floating_board_open && !clean.floating_board_auto_hidden);
    }

    #[test]
    fn board_placement_migration_preserves_other_tabs_and_never_duplicates() {
        // Active Board tab undocks to floating and keeps other tabs intact.
        let mut panel = Panel::default();
        panel.select(Some(Pane::Files));
        panel.select(Some(Pane::Board));
        assert!(panel.migrate_board_to_floating());
        assert_eq!(panel.current, None);
        assert_eq!(panel.tabs, vec![Pane::Files]);
        assert!(panel.floating_board_open && !panel.floating_board_auto_hidden);

        // Switching back to Side mode docks Board when no other side pane is showing.
        assert!(panel.migrate_board_to_side());
        assert_eq!(panel.current, Some(Pane::Board));
        assert!(!panel.floating_board_open);
        assert_eq!(panel.tabs, vec![Pane::Files, Pane::Board]);

        // Background Board tab removed cleanly without disrupting active Files pane or opening floating.
        panel.select(Some(Pane::Files));
        assert!(!panel.migrate_board_to_floating());
        assert_eq!(panel.current, Some(Pane::Files));
        assert_eq!(panel.tabs, vec![Pane::Files]);
        assert!(!panel.floating_board_open);
    }

    #[test]
    fn live_diff_git_ensure_runs_for_live_chat_diff_only() {
        assert!(should_ensure_live_diff_git(true, true, Some(Pane::Diff)));
        assert!(!should_ensure_live_diff_git(false, true, Some(Pane::Diff)));
        assert!(!should_ensure_live_diff_git(true, false, Some(Pane::Diff)));
        assert!(!should_ensure_live_diff_git(true, true, Some(Pane::Git)));
        assert!(!should_ensure_live_diff_git(true, true, None));
    }

    #[test]
    fn panel_toggle_reopens_remote_terminal_and_diff_but_skips_local_only_panes_in_remote() {
        // Fresh panel starts closed without auto-opening Terminal or any other pane.
        let fresh = Panel::default();
        assert_eq!(fresh.current, None);
        assert!(!fresh.bottom_terminal_open);
        assert!(fresh.tabs.is_empty());

        let mut panel = Panel::default();
        panel.select(Some(Pane::Files));
        panel.select(Some(Pane::Diff));
        panel.select(None);
        assert_eq!(
            panel_toggle_target(&panel, None, false, false),
            Some(Pane::Diff)
        );
        assert_eq!(
            panel_toggle_target(&panel, None, false, true),
            Some(Pane::Diff)
        );
        assert_eq!(
            panel_toggle_target(&panel, Some(Pane::Diff), false, true),
            None
        );

        panel.select(Some(Pane::Terminal));
        panel.select(None);
        assert_eq!(
            panel_toggle_target(&panel, None, false, true),
            Some(Pane::Terminal)
        );
        assert_eq!(
            panel_toggle_target(&panel, None, true, true),
            Some(Pane::Files)
        );

        panel.select(Some(Pane::Deck));
        panel.select(None);
        assert_eq!(
            panel_toggle_target(&panel, None, false, false),
            Some(Pane::Deck)
        );
        assert_eq!(
            panel_toggle_target(&panel, None, false, true),
            Some(Pane::Files)
        );

        let mut local_only = Panel::default();
        local_only.select(Some(Pane::Board));
        local_only.select(Some(Pane::Swarm));
        local_only.select(Some(Pane::Artifacts));
        local_only.select(Some(Pane::Devices));
        local_only.select(None);
        assert_eq!(
            panel_toggle_target(&local_only, None, false, true),
            Some(Pane::Surfaces)
        );
    }

    #[test]
    fn devices_pane_requires_started_local_live_and_clears_on_leave() {
        assert!(devices_pane_allowed(true, false, true));
        assert!(!devices_pane_allowed(true, false, false));
        assert!(!devices_pane_allowed(true, true, true));
        assert!(!devices_pane_allowed(false, false, true));

        assert!(should_clear_live_device_view(Some(Pane::Devices), None));
        assert!(should_clear_live_device_view(
            Some(Pane::Devices),
            Some(Pane::Files)
        ));
        assert!(!should_clear_live_device_view(
            Some(Pane::Devices),
            Some(Pane::Devices)
        ));
        assert!(!should_clear_live_device_view(Some(Pane::Files), None));
        assert!(!should_clear_live_device_view(None, Some(Pane::Devices)));
    }

    #[test]
    fn activity_sidebar_layout_pins_52px_rail_and_clamps_289_to_480() {
        let mut layout = Layout {
            activity_sidebar: true,
            sidebar: crate::sidebar::activity_bar::ACTIVITY_SIDEBAR_WIDTH_DEFAULT,
            ..Default::default()
        };
        let wide = layout.frame(1280., 820., Some(Pane::Files));
        assert_eq!(wide.left, 324.);
        assert_eq!(wide.left + wide.content + GAP + wide.panel + GAP, 1280.);

        // Collapsing wide keeps the 52 px Activity bar pinned instead of collapsing to GAP (8 px).
        layout.collapsed = true;
        let collapsed = layout.frame(1280., 820., None);
        assert_eq!(collapsed.left, 52.);
        assert_eq!(collapsed.content, 1280. - 52. - GAP);

        // Narrow window also pins the 52 px Activity bar while collapsing the explorer panel.
        layout.collapsed = false;
        let narrow = layout.frame(640., 700., None);
        assert!(layout.narrow);
        assert_eq!(narrow.left, 52.);
        assert_eq!(narrow.content, 640. - 52. - GAP);

        // Resize clamps to [289, 480] in Activity bar mode.
        layout.resize(Divider::Sidebar, 200., 1400.);
        assert_eq!(layout.sidebar, 289.);
        layout.resize(Divider::Sidebar, 600., 1400.);
        assert_eq!(layout.sidebar, 480.);
    }

    #[test]
    fn panel_plugin_panes_track_per_session_tabs_switch_and_collapse() {
        let mut panel = Panel::default();
        panel.select(Some(Pane::Files));
        panel.open_plugin_pane(PluginPaneTarget {
            plugin_id: "linear".into(),
            view_id: "issues".into(),
            title: Some("Issues".into()),
            icon: None,
            params: std::collections::BTreeMap::from([("team".into(), "eng".into())]),
        });
        assert_eq!(panel.current, Some(Pane::Plugin));
        assert_eq!(panel.tabs, vec![Pane::Files, Pane::Plugin]);
        assert!(panel.has_plugin_pane("linear", "issues"));
        assert_eq!(
            panel.active_plugin_pane().map(|p| p.view_id.as_str()),
            Some("issues")
        );

        // Opening a second pane keeps both open and switches active index.
        panel.open_plugin_pane(PluginPaneTarget {
            plugin_id: "ci".into(),
            view_id: "runs".into(),
            title: Some("CI Runs".into()),
            icon: None,
            params: std::collections::BTreeMap::new(),
        });
        assert_eq!(panel.plugin_panes.len(), 2);
        assert_eq!(panel.active_plugin_pane, Some(1));

        // Re-opening existing (plugin_id, view_id) updates params in-place without duplicates.
        panel.open_plugin_pane(PluginPaneTarget {
            plugin_id: "linear".into(),
            view_id: "issues".into(),
            title: Some("Issues".into()),
            icon: None,
            params: std::collections::BTreeMap::from([("team".into(), "core".into())]),
        });
        assert_eq!(panel.plugin_panes.len(), 2);
        assert_eq!(panel.active_plugin_pane, Some(0));
        assert_eq!(
            panel
                .active_plugin_pane()
                .and_then(|p| p.params.get("team"))
                .map(String::as_str),
            Some("core")
        );

        // Closing one plugin pane keeps Pane::Plugin open with the remaining view.
        assert!(panel.close_plugin_pane(0, true));
        assert_eq!(panel.current, Some(Pane::Plugin));
        assert_eq!(panel.plugin_panes.len(), 1);
        assert_eq!(
            panel.active_plugin_pane().map(|p| p.view_id.as_str()),
            Some("runs")
        );

        // Closing the last plugin pane removes Pane::Plugin and falls back to Files.
        assert!(panel.close_plugin_pane(0, true));
        assert!(panel.plugin_panes.is_empty());
        assert_eq!(panel.tabs, vec![Pane::Files]);
        assert_eq!(panel.current, Some(Pane::Files));

        // drop_missing_plugin_panes removes uninstalled/disabled panes cleanly.
        panel.open_plugin_pane(PluginPaneTarget {
            plugin_id: "gone".into(),
            view_id: "pane".into(),
            title: None,
            icon: None,
            params: std::collections::BTreeMap::new(),
        });
        let present = std::collections::HashSet::new();
        panel.drop_missing_plugin_panes(&present, true);
        assert!(panel.plugin_panes.is_empty());
        assert_eq!(panel.tabs, vec![Pane::Files]);
    }
}
