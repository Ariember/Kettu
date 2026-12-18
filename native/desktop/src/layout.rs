use crate::{Pane, Workbench};
use gpui::{
    Context, CursorStyle, DragMoveEvent, Empty, FocusHandle, KeyDownEvent, Window, div, prelude::*,
    px,
};

pub const GAP: f32 = 8.;
pub const HEADER: f32 = 52.;
pub const BAND: f32 = if cfg!(target_os = "macos") { 0. } else { 40. };
const SIDEBAR: f32 = 272.;
const MIN_SHEET: f32 = 360.;
const NARROW: f32 = 760.;
const RESIZER_HIT: f32 = 14.;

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
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            sidebar: SIDEBAR,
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

pub struct Panel {
    pub current: Option<Pane>,
    last: Pane,
    pub tabs: Vec<Pane>,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            current: None,
            last: Pane::Surfaces,
            tabs: vec![],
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

    fn close(&mut self, tab: Pane, collapse_empty: bool) {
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
}

impl Layout {
    pub fn column(&self, available: f32, prose: f32, wide: bool) -> f32 {
        let preset = if wide { 72. } else { 48. };
        self.thread_width
            .unwrap_or(preset * (prose + 1.) + 8.)
            .min(available)
            .round()
    }

    fn left(&self, w: f32) -> f32 {
        if w < NARROW || self.collapsed {
            GAP
        } else {
            self.sidebar.min(w - GAP - MIN_SHEET)
        }
    }

    pub fn frame(&mut self, w: f32, h: f32, pane: Option<Pane>) -> Frame {
        self.narrow = w < NARROW;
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
            height: (h - BAND - 2. * GAP).max(0.),
        }
    }

    fn resize(&mut self, divider: Divider, x: f32, w: f32) {
        match divider {
            Divider::Sidebar => self.sidebar = x.round().clamp(220., 400.),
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
        self.sidebar.peek.clear();
        if self.layout.narrow {
            self.layout.drawer = !self.layout.drawer;
        } else {
            self.layout.collapsed = !self.layout.collapsed;
        }
        cx.notify();
    }

    pub(crate) fn show_pane(&mut self, pane: Option<Pane>, cx: &mut Context<Self>) {
        if self.live.is_some() && pane.is_some_and(|tab| !tab.available_in_live()) {
            self.layout.tabs_menu = false;
            self.notice(crate::host::live::label("unsupported_op", self.theme), cx);
            return;
        }
        self.pane = pane;
        self.tab_strip.dismiss();
        self.tab_strip.used = pane.is_some();
        self.sessions[self.active].panel.select(pane);
        self.sync_request_panel(cx);
        self.sync_working_diff(cx);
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
        if self.panel_covers_chat(window) {
            self.show_pane(None, cx);
        }
        self.composer.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn focus_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.pane {
            Some(Pane::Surfaces) => self.focus_surfaces(window, cx),
            Some(Pane::SideChat) => self
                .ensure_side_session(self.active, window, cx)
                .update(cx, |state, cx| state.focus(window, cx)),
            Some(Pane::Terminal) => self.focus_terminal_pane(window, cx),
            None => self.composer.focus(window, cx),
            _ => self.focus.focus(window, cx),
        }
    }

    pub(crate) fn activate_tab(&mut self, tab: Pane, window: &mut Window, cx: &mut Context<Self>) {
        self.show_pane(Some(tab), cx);
        self.focus_panel(window, cx);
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
            Pane::Diff => self.clear_working_diff(),
            Pane::Git => self.close_turn_review(cx),
            _ => {}
        }
        if self.pane != next {
            self.show_pane(next, cx);
            self.focus_panel(window, cx);
        } else {
            cx.notify();
        }
    }

    pub(crate) fn toggle_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = self
            .pane
            .is_none()
            .then_some(self.sessions[self.active].panel.last);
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
            .top(px(BAND + GAP))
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
                        Divider::Sidebar => this.layout.sidebar = SIDEBAR,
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
        self.layout.resize(
            *event.drag(cx),
            event.event.position.x.as_f32(),
            window.viewport_size().width.as_f32(),
        );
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
}
