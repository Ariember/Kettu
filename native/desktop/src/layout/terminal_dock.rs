//! Terminal placement state, narrow-window reconciliation, and focus routing
//! for side-panel vs. bottom-docked terminals.
//!
//! Moving or hiding the terminal dock never kills, restarts, or recreates live
//! PTYs: the host session bindings stay intact in `Workbench::live_terminal`,
//! and the next render resizes the viewport naturally.
use super::{Panel, TerminalPlacement};
use crate::{Page, Pane, Workbench};
use gpui::{Context, Window};

fn needs_full_reconcile(
    prev: Option<(TerminalPlacement, bool)>,
    placement: TerminalPlacement,
    narrow: bool,
) -> bool {
    match prev {
        None => true,
        Some((prev_placement, prev_narrow)) => {
            prev_placement != placement
                || (placement == TerminalPlacement::Bottom && prev_narrow != narrow)
        }
    }
}

fn panel_needs_active_reconcile(
    panel: &Panel,
    active_pane: Option<Pane>,
    placement: TerminalPlacement,
    narrow: bool,
) -> bool {
    let effective_bottom = placement == TerminalPlacement::Bottom && !narrow;
    if effective_bottom {
        active_pane == Some(Pane::Terminal)
            || panel.current == Some(Pane::Terminal)
            || panel.narrow_parked_bottom_terminal
            || panel.last == Pane::Terminal
            || panel.tabs.contains(&Pane::Terminal)
    } else {
        let remember_parked = placement == TerminalPlacement::Bottom && narrow;
        panel.bottom_terminal_open || (!remember_parked && panel.narrow_parked_bottom_terminal)
    }
}

pub(crate) fn bottom_terminal_intercepts_close(
    bottom_open: bool,
    panel_covers_chat: bool,
    bottom_used: bool,
    bottom_focused: bool,
) -> bool {
    bottom_open && !panel_covers_chat && (bottom_used || bottom_focused)
}

impl Panel {
    /// Removes `Pane::Terminal` from the side panel tab strip and updates `last` / `current`.
    ///
    /// When `Pane::Terminal` was active in the side panel, falls back to the nearest remaining
    /// side tab (or closes the side panel when no other side tabs exist) and opens the bottom
    /// terminal dock. Also restores `bottom_terminal_open` when returning from a temporary narrow
    /// side-dock.
    pub(super) fn migrate_terminal_to_bottom(&mut self, force_open: bool) -> bool {
        let was_active = self.current == Some(Pane::Terminal);
        let was_parked = self.narrow_parked_bottom_terminal;
        self.narrow_parked_bottom_terminal = false;
        let removed_index = self.tabs.iter().position(|&p| p == Pane::Terminal);
        if let Some(index) = removed_index {
            self.tabs.remove(index);
        }
        let fallback = removed_index
            .and_then(|index| self.tabs.get(index).or_else(|| self.tabs.last()).copied())
            .or_else(|| self.tabs.last().copied());
        if self.last == Pane::Terminal {
            self.last = fallback.unwrap_or(Pane::Surfaces);
        }
        let mut changed = removed_index.is_some() || was_active;
        if was_active {
            self.current = fallback;
            self.bottom_terminal_open = true;
            changed = true;
        } else if ((was_parked && removed_index.is_some()) || force_open)
            && !self.bottom_terminal_open
        {
            self.bottom_terminal_open = true;
            changed = true;
        }
        changed
    }

    /// Docks an open bottom terminal back into the side panel.
    ///
    /// When `activate` is true or no side pane is currently showing, `Pane::Terminal` becomes the
    /// active side pane. During a temporary narrow-window transition while another side pane (such
    /// as Files or Git) is showing, keeps that side pane active, appends `Pane::Terminal` to
    /// `tabs`, and remembers the parked state so widening restores both surfaces.
    pub(super) fn migrate_terminal_to_side(
        &mut self,
        activate: bool,
        remember_parked: bool,
    ) -> bool {
        if !self.bottom_terminal_open {
            if !remember_parked {
                self.narrow_parked_bottom_terminal = false;
            }
            return false;
        }
        self.bottom_terminal_open = false;
        if activate || self.current.is_none() {
            self.narrow_parked_bottom_terminal = false;
            self.select(Some(Pane::Terminal));
        } else {
            if !self.tabs.contains(&Pane::Terminal) {
                self.tabs.push(Pane::Terminal);
            }
            self.narrow_parked_bottom_terminal = remember_parked;
        }
        true
    }
}

impl Workbench {
    pub(crate) fn terminal_in_bottom(&self) -> bool {
        self.layout.terminal_placement == TerminalPlacement::Bottom && !self.layout.narrow
    }

    pub(crate) fn terminal_bottom_open(&self) -> bool {
        self.page == Page::Chat
            && self.terminal_in_bottom()
            && !self.layout.panel_covers_chat_cached_width(self.pane)
            && self
                .sessions
                .get(self.active)
                .is_some_and(|session| session.panel.bottom_terminal_open)
    }

    pub(crate) fn terminal_visible(&self) -> bool {
        self.bot_terminal_open()
            || (self.page == Page::Chat
                && (self.pane == Some(Pane::Terminal) || self.terminal_bottom_open()))
    }

    pub(crate) fn bottom_terminal_has_focus(&self, window: &Window, cx: &Context<Self>) -> bool {
        if !self.terminal_bottom_open() || self.panel_covers_chat(window) {
            return false;
        }
        self.layout
            .bottom_terminal_focus
            .as_ref()
            .is_some_and(|handle| handle.contains_focused(window, cx))
            || self.terminal_inner_focused(window, cx)
    }

    pub(crate) fn terminal_shortcuts_active(&self, window: &Window, cx: &Context<Self>) -> bool {
        if self.page != Page::Chat {
            return false;
        }
        if self.pane == Some(Pane::Terminal) {
            return true;
        }
        bottom_terminal_intercepts_close(
            self.terminal_bottom_open(),
            self.panel_covers_chat(window),
            self.layout.bottom_terminal_used,
            self.bottom_terminal_has_focus(window, cx),
        )
    }

    pub(crate) fn focus_terminal_fallback(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.terminal_bottom_open()
            && !self.panel_covers_chat(window)
            && let Some(focus) = self.layout.bottom_terminal_focus.as_ref()
        {
            focus.focus(window, cx);
        } else {
            self.focus.focus(window, cx);
        }
    }

    pub(super) fn open_bottom_terminal(&mut self, cx: &mut Context<Self>) {
        let active = self.active;
        if active >= self.sessions.len() {
            return;
        }
        self.layout.maximized = false;
        if self.layout.panel_covers_chat_cached_width(self.pane) {
            let was_side_open = self.pane.is_some();
            self.pane = None;
            self.sessions[active].panel.select(None);
            let floating = self.board_uses_floating(active);
            let auto_hide = self.settings.auto_hide_floating_board;
            self.sessions[active].panel.reconcile_side_panel_transition(
                was_side_open,
                false,
                auto_hide,
                floating,
            );
            self.sync_request_panel(cx);
            self.sync_working_diff(cx);
        }
        let session = &mut self.sessions[active];
        session.panel.bottom_terminal_open = true;
        session.panel.narrow_parked_bottom_terminal = false;
        self.tab_strip.dismiss();
        self.tab_strip.used = false;
        self.layout.bottom_terminal_used = true;
        self.layout.tabs_menu = false;
        cx.notify();
    }

    fn apply_active_side_transition(&mut self, active: usize, was_side_open: bool) {
        let next_pane = self.pane;
        let floating = self.board_uses_floating(active);
        let auto_hide = self.settings.auto_hide_floating_board;
        let panel = &mut self.sessions[active].panel;
        if next_pane == Some(Pane::Board) {
            panel.floating_board_open = false;
            panel.floating_board_auto_hidden = false;
        } else {
            panel.reconcile_side_panel_transition(
                was_side_open,
                next_pane.is_some(),
                auto_hide,
                floating,
            );
        }
    }

    fn finish_active_bottom_reconcile(
        &mut self,
        active: usize,
        was_side_open: bool,
        was_active_terminal_side: bool,
    ) {
        let next_pane = self.sessions[active].panel.current;
        let bottom_open = self.sessions[active].panel.bottom_terminal_open;
        self.pane = next_pane;
        if next_pane.is_none() || bottom_open {
            self.layout.maximized = false;
        }
        if was_active_terminal_side && bottom_open && self.tab_strip.used {
            self.tab_strip.used = false;
            self.layout.bottom_terminal_used = true;
        }
        self.apply_active_side_transition(active, was_side_open);
    }

    fn finish_active_side_reconcile(
        &mut self,
        active: usize,
        was_side_open: bool,
        bottom_was_used: bool,
    ) {
        let next_pane = self.sessions[active].panel.current;
        self.pane = next_pane;
        if !was_side_open && next_pane.is_some() {
            self.layout.maximized = false;
        }
        if next_pane == Some(Pane::Terminal) && bottom_was_used {
            self.tab_strip.used = true;
        }
        self.apply_active_side_transition(active, was_side_open);
    }

    /// Reconciles per-session terminal dock state across narrow/wide transitions or
    /// restored placement preferences. Steady-state frames inspect only the active
    /// panel in O(1); full-session migration runs only when placement or narrow
    /// threshold changes. Never mutates `terminal_placement` or writes to disk.
    pub(crate) fn reconcile_terminal_dock(&mut self, narrow: bool) {
        self.layout.narrow = narrow;
        let active = self.active;
        if active >= self.sessions.len() {
            return;
        }
        let placement = self.layout.terminal_placement;
        let full_pass =
            needs_full_reconcile(self.layout.reconciled_terminal_dock, placement, narrow);
        self.layout.reconciled_terminal_dock = Some((placement, narrow));

        let effective_bottom = self.terminal_in_bottom();
        if !full_pass {
            if !effective_bottom && self.layout.bottom_terminal_used {
                self.layout.bottom_terminal_used = false;
            }
            if !panel_needs_active_reconcile(
                &self.sessions[active].panel,
                self.pane,
                placement,
                narrow,
            ) {
                return;
            }
            let was_side_open = self.pane.is_some();
            let was_active_terminal_side = self.pane == Some(Pane::Terminal);
            self.sessions[active].panel.current = self.pane;
            if effective_bottom {
                if self.sessions[active]
                    .panel
                    .migrate_terminal_to_bottom(false)
                {
                    self.finish_active_bottom_reconcile(
                        active,
                        was_side_open,
                        was_active_terminal_side,
                    );
                }
            } else {
                let remember_parked = placement == TerminalPlacement::Bottom && narrow;
                if self.sessions[active]
                    .panel
                    .migrate_terminal_to_side(!remember_parked, remember_parked)
                {
                    self.finish_active_side_reconcile(active, was_side_open, false);
                }
            }
            return;
        }

        let was_side_open = self.pane.is_some();
        let was_active_terminal_side = self.pane == Some(Pane::Terminal);
        self.sessions[active].panel.current = self.pane;

        if effective_bottom {
            let mut active_changed = false;
            for (idx, session) in self.sessions.iter_mut().enumerate() {
                if session.panel.migrate_terminal_to_bottom(false) && idx == active {
                    active_changed = true;
                }
            }
            if active_changed {
                self.finish_active_bottom_reconcile(
                    active,
                    was_side_open,
                    was_active_terminal_side,
                );
            }
            return;
        }

        let bottom_was_used = self.layout.bottom_terminal_used;
        self.layout.bottom_terminal_used = false;
        let remember_parked = placement == TerminalPlacement::Bottom && narrow;
        let mut active_changed = false;
        for (idx, session) in self.sessions.iter_mut().enumerate() {
            let activate = !remember_parked || (idx == active && bottom_was_used);
            if session
                .panel
                .migrate_terminal_to_side(activate, remember_parked)
                && idx == active
            {
                active_changed = true;
            }
        }
        if active_changed {
            self.finish_active_side_reconcile(active, was_side_open, bottom_was_used);
        }
    }

    pub(crate) fn move_terminal_placement(
        &mut self,
        placement: TerminalPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if placement == TerminalPlacement::Bottom && self.layout.narrow {
            return;
        }
        let active = self.active;
        if active >= self.sessions.len() {
            return;
        }
        if self.layout.terminal_placement == placement {
            if placement == TerminalPlacement::Bottom {
                self.open_bottom_terminal(cx);
                self.focus_terminal_pane(window, cx);
            }
            return;
        }

        let was_side_open = self.pane.is_some();
        self.layout.terminal_placement = placement;
        self.layout.reconciled_terminal_dock = Some((placement, self.layout.narrow));
        self.sessions[active].panel.current = self.pane;

        match placement {
            TerminalPlacement::Bottom => {
                for (idx, session) in self.sessions.iter_mut().enumerate() {
                    session.panel.migrate_terminal_to_bottom(idx == active);
                }
                self.pane = self.sessions[active].panel.current;
                self.layout.maximized = false;
                if self.layout.panel_covers_chat_cached_width(self.pane) {
                    self.pane = None;
                    self.sessions[active].panel.select(None);
                }
                self.layout.tabs_menu = false;
                self.tab_strip.dismiss();
                self.tab_strip.used = false;
                self.layout.bottom_terminal_used = true;
            }
            TerminalPlacement::Side => {
                for (idx, session) in self.sessions.iter_mut().enumerate() {
                    let migrated = session.panel.migrate_terminal_to_side(true, false);
                    if idx == active && !migrated {
                        session.panel.select(Some(Pane::Terminal));
                    }
                }
                self.pane = self.sessions[active].panel.current;
                if !was_side_open {
                    self.layout.maximized = false;
                }
                self.layout.tabs_menu = false;
                self.tab_strip.dismiss();
                self.layout.bottom_terminal_used = false;
                self.tab_strip.used = true;
            }
        }

        self.apply_active_side_transition(active, was_side_open);
        self.sync_request_panel(cx);
        self.sync_working_diff(cx);
        if let Some(live_panel) = self.live_terminal.panels.get_mut(&active)
            && live_panel.search.is_none()
            && live_panel.rename.is_none()
            && live_panel.confirm.is_none()
        {
            live_panel.focus_requested = true;
        }
        self.remember_live_terminal_dock(cx);
        self.focus_terminal_pane(window, cx);
        cx.notify();
    }

    pub(crate) fn hide_bottom_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.sessions.get(self.active) else {
            return;
        };
        if !session.panel.bottom_terminal_open {
            return;
        }
        let was_focused = self.bottom_terminal_has_focus(window, cx);
        let session = &mut self.sessions[self.active];
        session.panel.bottom_terminal_open = false;
        session.panel.narrow_parked_bottom_terminal = false;
        self.layout.bottom_terminal_used = false;
        self.clear_terminal_selection(cx);
        if was_focused && self.overlay.is_none() {
            if self.panel_covers_chat(window) {
                self.focus_panel(window, cx);
            } else {
                self.composer.focus(window, cx);
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Layout;

    #[test]
    fn terminal_dock_defaults_match_shared_contract() {
        let layout = Layout::default();
        assert_eq!(layout.terminal_placement, TerminalPlacement::Side);
        assert_eq!(layout.bottom_terminal_height, 260.);
        assert!(!layout.bottom_terminal_used);
        assert!(layout.bottom_terminal_focus.is_none());

        let panel = Panel::default();
        assert!(!panel.bottom_terminal_open);
        assert!(!panel.narrow_parked_bottom_terminal);
    }

    #[test]
    fn full_reconcile_only_runs_on_effective_placement_or_initial_transitions() {
        use TerminalPlacement::{Bottom, Side};
        // First render always reconciles once.
        assert!(needs_full_reconcile(None, Side, false));
        assert!(needs_full_reconcile(None, Bottom, true));

        // Steady-state frames never trigger a full-session scan.
        assert!(!needs_full_reconcile(Some((Side, false)), Side, false));
        assert!(!needs_full_reconcile(Some((Side, true)), Side, true));
        assert!(!needs_full_reconcile(Some((Bottom, false)), Bottom, false));
        assert!(!needs_full_reconcile(Some((Bottom, true)), Bottom, true));

        // Narrow threshold crossings in Side mode do not change effective placement.
        assert!(!needs_full_reconcile(Some((Side, false)), Side, true));
        assert!(!needs_full_reconcile(Some((Side, true)), Side, false));

        // Narrow threshold crossings in Bottom mode flip effective placement -> full pass.
        assert!(needs_full_reconcile(Some((Bottom, false)), Bottom, true));
        assert!(needs_full_reconcile(Some((Bottom, true)), Bottom, false));

        // Restored/external placement changes always run a full pass, even while narrow.
        assert!(needs_full_reconcile(Some((Side, false)), Bottom, false));
        assert!(needs_full_reconcile(Some((Bottom, false)), Side, false));
        assert!(needs_full_reconcile(Some((Bottom, true)), Side, true));
        assert!(needs_full_reconcile(Some((Side, true)), Bottom, true));

        // Clean panels in steady state skip active-panel writes completely.
        let mut clean = Panel::default();
        clean.select(Some(Pane::Files));
        assert!(!panel_needs_active_reconcile(
            &clean,
            Some(Pane::Files),
            Side,
            false
        ));
        assert!(!panel_needs_active_reconcile(
            &clean,
            Some(Pane::Files),
            Bottom,
            false
        ));

        // Dirty active panel (e.g. session switched in before migration) is still caught in O(1).
        clean.bottom_terminal_open = true;
        assert!(!panel_needs_active_reconcile(
            &clean,
            Some(Pane::Files),
            Bottom,
            false
        ));
        assert!(panel_needs_active_reconcile(
            &clean,
            Some(Pane::Files),
            Side,
            false
        ));
        assert!(panel_needs_active_reconcile(
            &clean,
            Some(Pane::Files),
            Bottom,
            true
        ));

        let mut side_term = Panel::default();
        side_term.select(Some(Pane::Terminal));
        assert!(panel_needs_active_reconcile(
            &side_term,
            Some(Pane::Terminal),
            Bottom,
            false
        ));
    }

    #[test]
    fn covered_bottom_terminal_never_intercepts_close_or_shortcuts_at_min_height() {
        let mut layout = Layout::default();
        // Verify cached-width coverage matches exact geometry across widths at min height 600.
        for collapsed in [false, true] {
            layout.collapsed = collapsed;
            for maximized in [false, true] {
                layout.maximized = maximized;
                for width in [640., 759., 760., 900., 1007., 1008., 1280.] {
                    let f = layout.frame(width, 600., Some(Pane::Files));
                    assert_eq!(
                        layout.panel_covers_chat_cached_width(Some(Pane::Files)),
                        f.content == 0.,
                        "mismatch at w={width} collapsed={collapsed} maximized={maximized}"
                    );
                    assert!(!layout.panel_covers_chat_cached_width(None));
                }
            }
        }

        // At 900x600 with docked sidebar (272px), window is not narrow (>= 760) yet Files
        // covers chat (content == 0): hidden bottom terminal must not swallow Mod+W or keys.
        layout.collapsed = false;
        layout.maximized = false;
        let medium = layout.frame(900., 600., Some(Pane::Files));
        assert!(!layout.narrow);
        assert_eq!(medium.content, 0.);
        let covered = layout.panel_covers_chat_cached_width(Some(Pane::Files));
        assert!(covered);
        assert!(!bottom_terminal_intercepts_close(true, covered, true, true));

        // Collapsing sidebar at 900x600 restores split room and bottom terminal interaction.
        layout.collapsed = true;
        assert!(!layout.panel_covers_chat_cached_width(Some(Pane::Files)));
        assert!(bottom_terminal_intercepts_close(true, false, true, false));
        assert!(bottom_terminal_intercepts_close(true, false, false, true));
        assert!(!bottom_terminal_intercepts_close(true, false, false, false));

        // Maximizing side panel at 1280x600 covers chat -> bottom terminal stops intercepting.
        layout.collapsed = false;
        layout.maximized = true;
        let wide_max = layout.frame(1280., 600., Some(Pane::Files));
        assert_eq!(wide_max.content, 0.);
        assert!(layout.panel_covers_chat_cached_width(Some(Pane::Files)));
        assert!(!bottom_terminal_intercepts_close(true, true, true, true));
    }

    #[test]
    fn move_to_bottom_preserves_other_side_tabs_or_restores_floating_board() {
        // When Files and Terminal are open, moving Terminal to bottom keeps Files active.
        let mut with_files = Panel::default();
        with_files.select(Some(Pane::Files));
        with_files.select(Some(Pane::Terminal));
        assert!(with_files.migrate_terminal_to_bottom(true));
        assert_eq!(with_files.current, Some(Pane::Files));
        assert_eq!(with_files.tabs, vec![Pane::Files]);
        assert!(with_files.bottom_terminal_open);

        // Moving back to side docks Terminal alongside Files and closes the bottom flag.
        assert!(with_files.migrate_terminal_to_side(true, false));
        assert_eq!(with_files.current, Some(Pane::Terminal));
        assert_eq!(with_files.tabs, vec![Pane::Files, Pane::Terminal]);
        assert!(!with_files.bottom_terminal_open);

        // When Terminal is the only side tab, moving to bottom closes the side panel and
        // lets an auto-hidden floating board restore.
        let mut only_terminal = Panel {
            floating_board_open: true,
            ..Panel::default()
        };
        only_terminal.select(Some(Pane::Terminal));
        only_terminal.reconcile_side_panel_transition(false, true, true, true);
        assert!(!only_terminal.floating_board_open && only_terminal.floating_board_auto_hidden);

        assert!(only_terminal.migrate_terminal_to_bottom(true));
        assert_eq!(only_terminal.current, None);
        assert!(only_terminal.tabs.is_empty());
        assert!(only_terminal.bottom_terminal_open);
        only_terminal.reconcile_side_panel_transition(true, false, true, true);
        assert!(only_terminal.floating_board_open && !only_terminal.floating_board_auto_hidden);

        // Moving back to side re-opens the side panel and auto-hides the floating board again.
        assert!(only_terminal.migrate_terminal_to_side(true, false));
        assert_eq!(only_terminal.current, Some(Pane::Terminal));
        only_terminal.reconcile_side_panel_transition(false, true, true, true);
        assert!(!only_terminal.floating_board_open && only_terminal.floating_board_auto_hidden);
    }

    #[test]
    fn narrow_round_trip_preserves_files_and_bottom_terminal_without_resurrecting_closed() {
        // Wide: Files on side + bottom terminal open (side panel was last used).
        let mut panel = Panel::default();
        panel.select(Some(Pane::Files));
        panel.bottom_terminal_open = true;

        // Shrink to narrow: keeps Files active, parks Terminal in tabs.
        assert!(panel.migrate_terminal_to_side(false, true));
        assert_eq!(panel.current, Some(Pane::Files));
        assert_eq!(panel.tabs, vec![Pane::Files, Pane::Terminal]);
        assert!(!panel.bottom_terminal_open);
        assert!(panel.narrow_parked_bottom_terminal);

        // Widen back: restores bottom terminal and removes Terminal from side tabs.
        assert!(panel.migrate_terminal_to_bottom(false));
        assert_eq!(panel.current, Some(Pane::Files));
        assert_eq!(panel.tabs, vec![Pane::Files]);
        assert!(panel.bottom_terminal_open);
        assert!(!panel.narrow_parked_bottom_terminal);

        // Shrink again, then user explicitly closes Terminal tab while narrow.
        assert!(panel.migrate_terminal_to_side(false, true));
        panel.close(Pane::Terminal, false);
        assert!(!panel.narrow_parked_bottom_terminal);
        assert_eq!(panel.tabs, vec![Pane::Files]);

        // Widening back must NOT resurrect the closed bottom terminal.
        assert!(!panel.migrate_terminal_to_bottom(false));
        assert_eq!(panel.current, Some(Pane::Files));
        assert!(!panel.bottom_terminal_open);
    }

    #[test]
    fn narrow_hidden_side_terminal_and_inactive_sessions_do_not_pop_bottom_dock() {
        // Session where user hid the side panel while Terminal was in tabs.
        let mut hidden = Panel::default();
        hidden.select(Some(Pane::Terminal));
        hidden.select(None);
        assert!(hidden.migrate_terminal_to_bottom(false));
        assert_eq!(hidden.current, None);
        assert!(hidden.tabs.is_empty());
        assert!(!hidden.bottom_terminal_open);

        // Background session showing Git while Terminal sits inactive in its tabs.
        let mut inactive = Panel::default();
        inactive.select(Some(Pane::Terminal));
        inactive.select(Some(Pane::Git));
        assert!(inactive.migrate_terminal_to_bottom(false));
        assert_eq!(inactive.current, Some(Pane::Git));
        assert_eq!(inactive.tabs, vec![Pane::Git]);
        assert!(!inactive.bottom_terminal_open);
    }
}
