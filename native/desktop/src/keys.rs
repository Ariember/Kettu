mod capture_area;
mod focus;
pub(crate) mod wheel_zoom;

use gpui::{
    Context, Focusable as _, KeyDownEvent, Keystroke, Modifiers, MouseButton, MouseUpEvent,
    NavigationDirection, Window,
};

use crate::{Page, Pane, Workbench, actions::Overlay, search::Mode, settings::SHORTCUT_DEFS};

pub(crate) use self::focus::FocusContext;
use self::{
    focus::{
        EscapeCancelGate, FinderShortcutDecision, FinderShortcutInput, can_escape_cancel_turn,
        history_step_allowed, resolve_finder_shortcut, shortcuts_equivalent,
        should_allow_shortcut_in_focus,
    },
    wheel_zoom::ZoomStep,
};

/// GPUI on Windows drops control characters from key_char. Its IME heuristic
/// then reports plain Enter and Tab as preedit. Text fields must also check
/// their own marked range before handling either key.
pub(crate) fn is_ime_preedit(stroke: &Keystroke) -> bool {
    if cfg!(windows) && matches!(stroke.key.as_str(), "enter" | "tab") {
        return false;
    }
    stroke.is_ime_in_progress()
}

/// GPUI on Windows turns Shift plus a punctuation or digit key into its
/// printable symbol and removes Shift from the modifiers. Compare and record
/// the same physical shortcut without changing the character sent to editors.
pub(crate) fn shortcut_parts(stroke: &Keystroke) -> (Modifiers, &str) {
    let mut mods = stroke.modifiers;
    let key = stroke.key.as_str();
    if !mods.shift && !cfg!(windows) {
        return (mods, key);
    }
    let base = match key {
        "<" => ",",
        ">" => ".",
        ":" => ";",
        "\"" => "'",
        "|" => "\\",
        "{" => "[",
        "}" => "]",
        "?" => "/",
        "+" => "=",
        "~" => "`",
        "_" => "-",
        "!" => "1",
        "@" => "2",
        "#" => "3",
        "$" => "4",
        "%" => "5",
        "^" => "6",
        "&" => "7",
        "*" => "8",
        "(" => "9",
        ")" => "0",
        _ => return (mods, key),
    };
    mods.shift = true;
    (mods, base)
}

pub(crate) fn matches_binding(stroke: &Keystroke, binding: &str) -> bool {
    let mut parts = binding.split('+');
    let Some(key) = parts.next_back() else {
        return false;
    };
    let mut required = Modifiers::default();
    for part in parts {
        match part {
            "Mod" if cfg!(target_os = "macos") => required.platform = true,
            "Mod" | "Ctrl" => required.control = true,
            "Super" => required.platform = true,
            "Alt" => required.alt = true,
            "Shift" => required.shift = true,
            _ => return false,
        }
    }
    let (mods, actual) = shortcut_parts(stroke);
    if mods != required {
        return false;
    }
    let actual = if actual == "escape" { "Esc" } else { actual };
    actual.eq_ignore_ascii_case(key)
}

fn handles_quit_shortcut(
    overlay: Option<Overlay>,
    recording: bool,
    terminal: bool,
    mac: bool,
) -> bool {
    match overlay {
        Some(Overlay::Settings) => !recording,
        None => mac || !terminal,
        _ => false,
    }
}

fn terminal_copy_key(stroke: &Keystroke, is_mac: bool, is_live: bool, ctrl_c_copy: bool) -> bool {
    if is_mac {
        return matches_binding(stroke, "Super+C");
    }
    matches_binding(stroke, "Ctrl+Shift+C")
        || ((!is_live || ctrl_c_copy) && matches_binding(stroke, "Ctrl+C"))
}

fn mouse_nav_direction(button: MouseButton, blocked: bool) -> Option<NavigationDirection> {
    if blocked {
        return None;
    }
    match button {
        MouseButton::Navigate(direction) => Some(direction),
        _ => None,
    }
}

impl Workbench {
    pub(crate) fn handle_mouse_nav(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let blocked = self.onboarding.is_some()
            || self.overlay.is_some()
            || self.layout.drawer
            || self.layout.tabs_menu
            || self.sidebar.has_popup()
            || self.has_blocking_non_overlay_popup()
            || self.settings.recording_shortcut();
        if crate::inline_surface::owns_navigation(event, window) {
            return false;
        }
        let Some(direction) = mouse_nav_direction(event.button, blocked) else {
            return false;
        };
        match direction {
            NavigationDirection::Back => self.back(window, cx),
            NavigationDirection::Forward => self.forward(window, cx),
        }
        cx.stop_propagation();
        true
    }
    fn cycle_session(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let order = self.visible_sidebar_sessions();
        let current = (self.page == Page::Chat
            && self
                .sessions
                .get(self.active)
                .is_some_and(|s| s.session_available() && !s.is_draft()))
        .then_some(self.active);
        if let Some(id) = crate::sidebar::step_in_order(&order, current, forward) {
            self.open_session(id, window, cx);
        }
    }

    pub(crate) fn toggle_tab(&mut self, tab: Pane, window: &mut Window, cx: &mut Context<Self>) {
        if self.page != Page::Chat {
            self.navigate(Page::Chat, window, cx);
        }
        if tab == Pane::Terminal && self.terminal_in_bottom() {
            if self.sessions[self.active].panel.bottom_terminal_open {
                self.hide_bottom_terminal(window, cx);
            } else {
                self.show_pane(Some(Pane::Terminal), cx);
                self.focus_terminal_pane(window, cx);
            }
            return;
        }
        let hiding = self.pane == Some(tab);
        self.show_pane((!hiding).then_some(tab), cx);
        self.focus_panel(window, cx);
    }

    fn collect_focus_context(&self, window: &Window, cx: &Context<Self>) -> FocusContext {
        let in_terminal = self.terminal_inner_focused(window, cx);
        let in_code_editor = !in_terminal && self.code_editor_has_focus(window, cx);
        let in_composer =
            !in_terminal && !in_code_editor && self.composer.editor_focused(window, cx);
        let in_text_input = !in_terminal
            && !in_code_editor
            && !in_composer
            && (self.query.read(cx).focus_handle(cx).is_focused(window)
                || self.thread_find_input_focused(window, cx)
                || self.files_markdown_find_input_focused(window, cx));
        FocusContext {
            recording: self.settings.recording_shortcut(),
            in_terminal,
            in_code_editor,
            in_text_input,
            in_composer,
        }
    }

    pub(crate) fn has_blocking_non_overlay_popup(&self) -> bool {
        self.is_tray_panel_open()
            || self.is_market_views_open()
            || self.live_market.publish.has_overlay()
            || self.live_ssh.sign_in.current().is_some()
            || self.remote_folder_picker_open()
            || self.edit_project_dialog_open()
            || self.migration_dialog_open()
            || self.has_market_view_prompt()
            || self.report_dialog_open()
            || self.installed_notes_open()
            || self.hosting_dialog_open()
            || self.session_delete_dialog().is_some()
            || self.links.showing()
            || self.turn_undo_blocking_chat()
            || self.composer.open_menu.is_some()
            || self.composer.has_quote_preview_open()
    }

    pub(crate) fn has_escape_popup(&self) -> bool {
        self.overlay.is_none()
            && ((self.page == Page::Chat && self.header_popup.is_open())
                || self.sidebar.has_popup()
                || self.sidebar.has_session_preview())
    }

    fn handle_finder_custom_shortcut(
        &mut self,
        mode: Mode,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let stroke = &event.keystroke;
        if is_ime_preedit(stroke) {
            return false;
        }
        let live = self.live.is_some();
        let in_session = self.page == Page::Chat
            && self
                .sessions
                .get(self.active)
                .is_some_and(|session| !session.messages.is_empty());
        let decision = resolve_finder_shortcut(
            stroke,
            FinderShortcutInput {
                mode,
                is_held: event.is_held,
                in_session,
                is_mac: cfg!(target_os = "macos"),
                search_allowed: !live || crate::settings::live_shortcut("searchSessions"),
                search_binding: self.settings.shortcuts.binding("searchSessions"),
                jump_allowed: !live || crate::settings::live_shortcut("jumpToMessage"),
                jump_binding: self.settings.shortcuts.binding("jumpToMessage"),
            },
        );
        match decision {
            FinderShortcutDecision::PassThrough => false,
            FinderShortcutDecision::Open(target) => {
                self.begin_search(target, window, cx);
                cx.stop_propagation();
                window.prevent_default();
                true
            }
            FinderShortcutDecision::Dismiss => {
                self.dismiss_finder(mode, window, cx);
                cx.stop_propagation();
                window.prevent_default();
                true
            }
            FinderShortcutDecision::Suppress => {
                cx.stop_propagation();
                window.prevent_default();
                true
            }
        }
    }

    fn dispatch_custom_shortcut(
        &mut self,
        stroke: &Keystroke,
        is_held: bool,
        focus: FocusContext,
        only_terminal_toggle: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let is_mac = cfg!(target_os = "macos");
        let Some((definition, combo)) = SHORTCUT_DEFS
            .iter()
            .zip(&self.settings.shortcuts.bindings)
            .find(|(def, combo)| {
                (!only_terminal_toggle || def.row_id == "toggleTerminal")
                    && (self.live.is_none() || crate::settings::live_shortcut(def.row_id))
                    && matches_binding(stroke, combo)
            })
        else {
            return false;
        };
        let action = definition.row_id;
        let is_customized = !shortcuts_equivalent(combo, definition.default_combo, is_mac);
        if !should_allow_shortcut_in_focus(action, combo, focus, is_mac, is_customized) {
            return false;
        }
        if is_held && !matches!(action, "previousSession" | "nextSession") {
            return true;
        }
        let in_session = self.page == Page::Chat
            && self
                .sessions
                .get(self.active)
                .is_some_and(|session| !session.messages.is_empty());
        match action {
            "newSession" => {
                let project = self.new_session_shortcut_project();
                self.new_session(project, window, cx);
            }
            "newSessionNoProject" => self.new_session(None, window, cx),
            "searchSessions" => self.search(window, cx),
            "openProject" => self.prompt_open_project(window, cx),
            "settings" => self.navigate(Page::Settings, window, cx),
            "toggleSidebar" => self.toggle_sidebar(cx),
            "toggleSidePanel" if self.page == Page::Chat && self.active < self.sessions.len() => {
                self.toggle_panel(window, cx);
            }
            "toggleAlwaysOnTop" => self.toggle_pin(window, cx),
            "showShortcuts" => self.open_shortcuts(window, cx),
            "previousSession" | "nextSession" => {
                self.cycle_session(action == "nextSession", window, cx);
            }
            "jumpToMessage" if in_session => self.begin_search(Mode::Outline, window, cx),
            "focusComposer" if !focus.in_terminal => {
                if self.page != Page::Chat {
                    self.navigate(Page::Chat, window, cx);
                }
                self.reveal_composer(window, cx);
            }
            "toggleSwarm" if in_session => self.toggle_tab(Pane::Swarm, window, cx),
            "sideChat" if in_session => self.toggle_tab(Pane::SideChat, window, cx),
            "toggleTerminal" => self.toggle_tab(Pane::Terminal, window, cx),
            _ => return false,
        }
        true
    }

    pub(crate) fn handle_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches_binding(&event.keystroke, "Esc")
            && self.dragging_sidebar_folder()
            && cx.stop_active_drag(window)
        {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if self.live_ssh.sign_in.current().is_some() {
            if (matches_binding(&event.keystroke, "Esc")
                || matches_binding(&event.keystroke, "Mod+W"))
                && !self.live_ssh.sign_in.is_composing(window, cx)
            {
                if !event.is_held {
                    self.answer_ssh_sign_in(true, window, cx);
                }
                window.prevent_default();
                cx.stop_propagation();
            }
            return;
        }
        if self.edit_project_dialog_open() {
            return;
        }
        if self.overlay != Some(Overlay::Settings) && self.migration_dialog_open() {
            if matches_binding(&event.keystroke, "Esc") && !is_ime_preedit(&event.keystroke) {
                if !event.is_held {
                    self.handle_migration_escape(cx);
                }
                window.prevent_default();
                cx.stop_propagation();
            }
            return;
        }
        if self.remote_folder_picker_open() {
            if matches_binding(&event.keystroke, "Mod+L") && !is_ime_preedit(&event.keystroke) {
                if !event.is_held {
                    self.focus_remote_folder_path_input(window, cx);
                }
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
            if matches_binding(&event.keystroke, "Esc")
                && !is_ime_preedit(&event.keystroke)
                && !self.remote_folder_picker_is_composing(cx)
            {
                if !event.is_held && !self.cancel_remote_folder_path_edit(cx) {
                    self.close_remote_folder_picker(cx);
                }
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
            if self.remote_folder_picker_editing_path() {
                return;
            }
        }
        if matches_binding(&event.keystroke, "Esc")
            && !is_ime_preedit(&event.keystroke)
            && self.has_market_view_prompt()
        {
            if !event.is_held {
                self.dismiss_market_view_prompt(cx);
            }
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if self.report_dialog_open() {
            if matches_binding(&event.keystroke, "Esc")
                || matches_binding(&event.keystroke, "Mod+W")
            {
                if !event.is_held {
                    self.dismiss_report_dialog(window, cx);
                }
                window.prevent_default();
                cx.stop_propagation();
            }
            return;
        }
        if self.installed_notes_open() || self.browser_update_focus().is_some() {
            if matches_binding(&event.keystroke, "Esc")
                || matches_binding(&event.keystroke, "Mod+W")
            {
                if !event.is_held && !self.close_browser_update(window, cx) {
                    self.close_installed_notes(window, cx);
                }
                window.prevent_default();
                cx.stop_propagation();
            }
            return;
        }
        if self.hosting_dialog_open() {
            if matches_binding(&event.keystroke, "Esc")
                || matches_binding(&event.keystroke, "Mod+W")
            {
                if !event.is_held
                    && !(matches_binding(&event.keystroke, "Esc")
                        && self.close_pair_address_menu(cx))
                {
                    self.dismiss_hosting_pair(cx);
                }
                window.prevent_default();
                cx.stop_propagation();
            }
            return;
        }
        if self.link_key(event, window, cx)
            || self.lightbox_key(event, window, cx)
            || self.onboarding.is_some()
            || matches!(
                self.overlay,
                Some(Overlay::Session(..) | Overlay::SessionMore(..))
            )
        {
            return;
        }
        if self.tab_menu_key(event, window, cx) || self.surface_key(event, window, cx) {
            return;
        }
        if self.sidebar_pin_key(event, window, cx) {
            return;
        }
        // Hover leaves focus in Find or the composer. Reserve Escape for the
        // visible popover before a focused input can stop a turn or reject a review.
        let popup_escape = matches_binding(&event.keystroke, "Esc") && self.has_escape_popup();
        if self.overlay.is_none()
            && !popup_escape
            && !self.layout.drawer
            && !self.layout.tabs_menu
            && !self.sidebar.has_popup()
            && !self.sidebar.peek.visible()
        {
            if self.page == Page::Chat
                && self.pane == Some(Pane::Files)
                && matches_binding(&event.keystroke, "Esc")
                && !is_ime_preedit(&event.keystroke)
                && self.dismiss_file_stage_menu(event.is_held, cx)
            {
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
            if self.page == Page::Chat && self.queue_key(event, window, cx) {
                return;
            }
            if self.page == Page::Chat && self.handle_message_edit_key(event, window, cx) {
                return;
            }
            if self.page == Page::Chat
                && !self.has_blocking_non_overlay_popup()
                && self.files_markdown_find_input_focused(window, cx)
                && self.handle_files_markdown_find_key(event, window, cx)
            {
                return;
            }
            // An empty composer can reject a review with Escape. A visible
            // Find bar must still get the first press after focus moves back.
            let composer_escape = self.page == Page::Chat
                && matches_binding(&event.keystroke, "Esc")
                && self.composer.editor_focused(window, cx)
                && !self.composer.is_composing(cx);
            if self.page == Page::Chat
                && !self.has_blocking_non_overlay_popup()
                && (self.thread_find_input_focused(window, cx) || composer_escape)
                && self.handle_thread_find_key(event, window, cx)
            {
                return;
            }
            if self.page == Page::Chat
                && !self.panel_covers_chat(window)
                && self.waiting_composer_key(event, window, cx)
            {
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
            if self.page == Page::Chat && self.terminal_find_key(event, window, cx) {
                return;
            }
            if self.page == Page::Chat
                && !self.has_blocking_non_overlay_popup()
                && self.handle_files_markdown_find_key(event, window, cx)
            {
                return;
            }
            if self.page == Page::Chat
                && !self.has_blocking_non_overlay_popup()
                && self.handle_thread_find_key(event, window, cx)
            {
                return;
            }
            if composer_escape
                && !self.has_blocking_non_overlay_popup()
                && self
                    .sessions
                    .get(self.active)
                    .is_some_and(|s| s.running && !s.waiting)
            {
                if !event.is_held {
                    self.stop(window, cx);
                }
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
            if self.page == Page::Overview
                && !(self.live.is_some() && self.live_tasks.visible)
                && self.overview_key(event, window, cx)
            {
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
        }
        if self.session_delete_dialog().is_some() {
            return;
        }
        let stroke = &event.keystroke;
        let matches = |key| matches_binding(stroke, key);
        let focus = self.collect_focus_context(window, cx);
        if self.handle_capture_area_shortcut(event, focus.in_terminal, window, cx) {
            return;
        }
        // One physical press closes one surface. Holding the key must not
        // continue into another tab, a split or the navigation history.
        // Keep held Ctrl+W working inside Windows/Linux terminals (word delete).
        if event.is_held
            && matches("Mod+W")
            && !(self.overlay.is_none() && focus.in_terminal && !cfg!(target_os = "macos"))
        {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if matches!(
            self.overlay,
            Some(Overlay::History | Overlay::HistoryMenu(..))
        ) {
            self.history_key(event, window, cx);
            return;
        }
        if let Some(Overlay::Find(mode)) = self.overlay {
            if self.handle_finder_custom_shortcut(mode, event, window, cx) {
                return;
            }
            if !self.finder_key(event, window, cx) {
                return;
            }
        } else if matches("Esc") {
            if self.overlay.is_none()
                && self.page == crate::Page::Bots
                && self.close_channel_editor(cx)
            {
                cx.stop_propagation();
                return;
            }
            if self.query.read(cx).is_composing()
                || self.composer.is_composing(cx)
                || self.composer.worktree.is_composing(cx)
                || (popup_escape
                    && (is_ime_preedit(stroke)
                        || self
                            .thread_find_input()
                            .is_some_and(|input| input.read(cx).is_composing())))
                || (self.overlay == Some(Overlay::Settings)
                    && (self.settings.is_composing(window, cx)
                        || self.live_hosts.topology.search_composing(cx)))
            {
                return;
            }
            if self.overlay == Some(Overlay::Settings)
                && self
                    .live_settings
                    .system
                    .diagnostics
                    .editor
                    .as_ref()
                    .is_some_and(|editor| editor.description.read(cx).is_composing())
            {
                return;
            }
            if self.overlay.is_none()
                && (self.dismiss_session_controls_dialog(cx)
                    || self.close_session_browser_panel(cx))
            {
                cx.stop_propagation();
                return;
            }
            if popup_escape
                || (event.is_held
                    && self.overlay.is_none()
                    && (self.layout.drawer || self.sidebar.peek.visible()))
            {
                if !event.is_held && !self.close_header_popup(cx) && self.close_sidebar_popups(cx) {
                    cx.notify();
                }
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
            if self.overlay.is_none() && self.clear_session_selection(cx) {
                cx.stop_propagation();
                return;
            }
            if self.overlay.is_none()
                && self.page == crate::Page::Marketplace
                && (self.dismiss_plugin_review(cx)
                    || self.dismiss_marketplace_popups(window, cx)
                    || self.dismiss_market_extension(window, cx))
            {
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if self.overlay == Some(Overlay::Settings)
                && (self.handle_migration_escape(cx)
                    || self.handle_ssh_escape(window, cx)
                    || self.handle_archives_escape(window, cx))
            {
                return;
            }
            if self.overlay == Some(Overlay::Settings)
                && (self.close_computer_files(window, cx)
                    || self.close_route_dialog(window, cx)
                    || self.close_sync_dialog(window, cx)
                    || self.close_workspace_dialogs(window, cx)
                    || self.cancel_workspace_rename(window, cx)
                    || (self.live_hosts.topology.open
                        && self.settings.close_confirmation(window, cx))
                    || self.close_topology_overlay(window, cx)
                    || self.close_add_computer(window, cx)
                    || self.escape_relay_editor(window, cx)
                    || self.cancel_hosting_port(window, cx)
                    || self.cancel_device_name(window, cx)
                    || self.cancel_host_name_edit(window, cx)
                    || self.handle_catalog_escape(window, cx)
                    || self.settings.consume_escape(window, cx))
            {
                cx.notify();
            } else if self.overlay.is_none() && self.thread_insights.open {
                self.close_thread_insights(cx);
            } else if self.consume_worktree_escape(window, cx) {
                return;
            } else if self.overlay.is_none()
                && self.page == Page::Chat
                && self.composer.collapse_quote_preview()
            {
                cx.notify();
            } else if self.overlay.is_some() || self.layout.drawer || self.layout.tabs_menu {
                self.dismiss(window, cx);
            } else if self.sidebar.peek.visible() {
                self.close_sidebar_popups(cx);
                self.sidebar.peek.clear();
                cx.notify();
            } else if self.page == Page::Artifacts && self.artifacts_escape(window, cx) {
                cx.notify();
            } else if self.overlay.is_none()
                && focus.in_code_editor
                && self.close_focused_code_editor_search(window, cx)
            {
                cx.notify();
            } else if self.layout.maximized {
                self.layout.maximized = false;
                cx.notify();
            } else {
                let side_panel_focused = self
                    .tab_strip
                    .focus
                    .as_ref()
                    .is_some_and(|handle| handle.contains_focused(window, cx))
                    || self.bottom_terminal_has_focus(window, cx);
                let (session_running, session_waiting) = self
                    .sessions
                    .get(self.active)
                    .map_or((false, false), |session| (session.running, session.waiting));
                if can_escape_cancel_turn(EscapeCancelGate {
                    page_is_chat: self.page == Page::Chat,
                    panel_covers_chat: self.panel_covers_chat(window),
                    focus,
                    side_panel_focused,
                    has_blocking_popup: self.has_blocking_non_overlay_popup(),
                    is_held: event.is_held,
                    session_running,
                    session_waiting,
                }) {
                    self.stop(window, cx);
                } else {
                    return;
                }
            }
        } else if self.overlay == Some(Overlay::Settings) && matches("Mod+W") {
            self.close_settings(window, cx);
        } else if self.overlay == Some(Overlay::Settings) && matches("Mod+F") && !focus.recording {
            if !self.focus_computer_files_filter(window, cx) {
                self.focus_settings_search(window, cx);
            }
        } else if self.overlay.is_none()
            && self.page == Page::Artifacts
            && matches("Mod+F")
            && !self.composer.is_composing(cx)
            && self.focus_artifacts_search(window, cx)
        {
            cx.notify();
        } else if self.overlay.is_none()
            && self.page == crate::Page::Marketplace
            && matches("Mod+F")
            && !self.composer.is_composing(cx)
        {
            self.focus_marketplace_search(window, cx);
        } else if matches("Mod+Q")
            && !self.composer.is_composing(cx)
            && handles_quit_shortcut(
                self.overlay,
                focus.recording,
                focus.in_terminal,
                cfg!(target_os = "macos"),
            )
        {
            if !event.is_held {
                self.request_quit_by_shortcut(window, cx);
            }
        } else if (self.overlay.is_none()
            || self.overlay == Some(Overlay::Settings) && !focus.recording)
            && !self.composer.is_composing(cx)
            && (matches("Mod+=")
                || matches("Mod+Shift+=")
                || matches("Mod+-")
                || matches("Mod+Shift+-")
                || matches("Mod+0"))
        {
            let step = if matches("Mod+0") {
                ZoomStep::Reset
            } else if matches("Mod+-") || matches("Mod+Shift+-") {
                ZoomStep::Out
            } else {
                ZoomStep::In
            };
            wheel_zoom::reset_wheel_turn();
            let _ = self.apply_zoom_step(step, window, cx);
        } else if self.overlay.is_some() || self.composer.is_composing(cx) || focus.recording {
            return;
        } else if self.terminal_shortcuts_active(window, cx)
            && ((matches("Mod+L") && self.ask_terminal_selection(window, cx))
                || (terminal_copy_key(
                    stroke,
                    cfg!(target_os = "macos"),
                    self.live.is_some(),
                    self.settings.terminal_ctrl_c_copy,
                ) && self.copy_terminal_selection(window, cx)))
        {
            cx.stop_propagation();
            window.prevent_default();
            return;
        } else if focus.in_terminal && !cfg!(target_os = "macos") {
            // Windows/Linux terminal focus isolation: only Ctrl+Shift+` and a
            // non-control toggleTerminal binding (such as Ctrl+`) may fire.
            // Every other chord (Ctrl+K/L/N/P/F/W/B/H/U, Alt+Left/Right/S, etc.)
            // passes through untouched to the PTY.
            if matches("Ctrl+Shift+`") {
                if self.page != Page::Chat {
                    self.navigate(Page::Chat, window, cx);
                }
                self.new_terminal_tab(cx);
                self.focus_terminal_pane(window, cx);
            } else if !self.dispatch_custom_shortcut(stroke, event.is_held, focus, true, window, cx)
            {
                return;
            }
        } else if history_open_allowed(focus, cfg!(target_os = "macos"))
            && matches(if cfg!(target_os = "macos") {
                "Mod+Y"
            } else {
                "Mod+H"
            })
        {
            self.open_history(window, cx);
        } else if split_keys_allowed(focus) && self.handle_split_shortcut(event, window, cx) {
            return;
        } else if self.page == Page::Chat
            && matches("Alt+Shift+S")
            && !focus.in_terminal
            && !focus.in_code_editor
            && !focus.in_text_input
            && self.composer.editor_focused(window, cx)
        {
            self.stash_shortcut(window, cx);
        } else if self.page == Page::Chat
            && !focus.in_code_editor
            && (matches("Mod+U") || matches("Mod+Shift+A"))
        {
            self.add_shortcut(matches("Mod+U"), cx);
        } else if matches("Mod+P") && !focus.in_terminal {
            if self.page != Page::Chat {
                self.navigate(Page::Chat, window, cx);
            }
            self.focus_file_search(window, cx);
        } else if matches("Ctrl+Shift+`") {
            if self.page != Page::Chat {
                self.navigate(Page::Chat, window, cx);
            }
            self.new_terminal_tab(cx);
            self.focus_terminal_pane(window, cx);
        } else if history_step_allowed(focus, cfg!(target_os = "macos"))
            && matches(if cfg!(target_os = "macos") {
                "Mod+["
            } else {
                "Alt+Left"
            })
        {
            self.back(window, cx);
        } else if history_step_allowed(focus, cfg!(target_os = "macos"))
            && matches(if cfg!(target_os = "macos") {
                "Mod+]"
            } else {
                "Alt+Right"
            })
        {
            self.forward(window, cx);
        } else if matches("Mod+F") && self.can_trigger_files_markdown_find(focus, window, cx) {
            self.open_files_markdown_find(window, cx);
        } else if matches("Mod+F")
            && !focus.in_terminal
            && !focus.in_code_editor
            && self.page == Page::Chat
            && !self.sessions[self.active].messages.is_empty()
        {
            self.open_thread_find(window, cx);
        } else if matches("Mod+W") {
            if self.page == Page::Chat && self.close_used_tab(window, cx) {
                window.prevent_default();
                cx.stop_propagation();
                return;
            } else if self.page == Page::Chat && self.split.is_split() {
                self.close_split(self.active, window, cx);
            } else if self.page == Page::Chat {
                self.leave_active_session(window, cx);
            }
        } else if !self.dispatch_custom_shortcut(stroke, event.is_held, focus, false, window, cx) {
            return;
        }
        cx.stop_propagation();
        window.prevent_default();
    }
}

fn split_keys_allowed(focus: FocusContext) -> bool {
    !focus.recording && !focus.in_code_editor && (!focus.in_terminal || cfg!(target_os = "macos"))
}

fn history_open_allowed(focus: FocusContext, is_macos: bool) -> bool {
    is_macos || !focus.in_code_editor
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_without_a_committed_character_stays_with_the_ime() {
        let mut stroke = Keystroke::parse("n").unwrap();
        stroke.key_char = None;
        assert!(is_ime_preedit(&stroke));
        stroke.key_char = Some("n".into());
        assert!(!is_ime_preedit(&stroke));
    }

    #[cfg(windows)]
    #[test]
    fn native_enter_and_tab_work_without_character_input() {
        for key in ["enter", "shift-enter", "tab", "shift-tab"] {
            let mut stroke = Keystroke::parse(key).unwrap();
            stroke.key_char = None;
            assert!(!is_ime_preedit(&stroke), "{key}");
        }
    }

    #[test]
    fn exact_modifiers_and_shifted_brackets() {
        assert!(matches_binding(
            &Keystroke::parse("alt-s").unwrap(),
            "Alt+S"
        ));
        assert!(!matches_binding(
            &Keystroke::parse("alt-shift-s").unwrap(),
            "Alt+S"
        ));
        let mut stroke = Keystroke::parse("ctrl-shift-[").unwrap();
        stroke.key = "{".into();
        assert!(matches_binding(&stroke, "Ctrl+Shift+["));
        assert!(!matches_binding(&stroke, "Ctrl+["));
    }

    #[test]
    fn shifted_punctuation_round_trips_the_settings_recording() {
        let mut stroke = Keystroke::parse("ctrl-shift-a").unwrap();
        for (key, base) in [("<", ","), (">", "."), (":", ";"), ("\"", "'"), ("|", "\\")] {
            stroke.key = key.into();
            assert!(matches_binding(&stroke, &format!("Ctrl+Shift+{base}")));
            assert!(!matches_binding(&stroke, &format!("Ctrl+{base}")));
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_shifted_printables_recover_shift_without_mutating_input() {
        let mut stroke = Keystroke::parse("ctrl-a").unwrap();
        for (glyph, base) in [
            ("!", "1"),
            ("@", "2"),
            ("#", "3"),
            ("$", "4"),
            ("%", "5"),
            ("^", "6"),
            ("&", "7"),
            ("*", "8"),
            ("(", "9"),
            (")", "0"),
            ("?", "/"),
            ("+", "="),
            ("{", "["),
            ("}", "]"),
            ("_", "-"),
        ] {
            stroke.key = glyph.into();
            stroke.key_char = Some(glyph.into());
            assert!(matches_binding(&stroke, &format!("Ctrl+Shift+{base}")));
            assert!(!matches_binding(&stroke, &format!("Ctrl+{base}")));
            assert_eq!(stroke.key_char.as_deref(), Some(glyph));
            assert!(!stroke.modifiers.shift);
        }
        stroke.key = "/".into();
        assert!(matches_binding(&stroke, "Ctrl+/"));
        assert!(!matches_binding(&stroke, "Ctrl+Shift+/"));
    }

    #[test]
    fn mouse_navigation_buttons_map_directions_and_respect_popup_blocks() {
        assert_eq!(
            mouse_nav_direction(MouseButton::Navigate(NavigationDirection::Back), false),
            Some(NavigationDirection::Back)
        );
        assert_eq!(
            mouse_nav_direction(MouseButton::Navigate(NavigationDirection::Forward), false),
            Some(NavigationDirection::Forward)
        );
        assert_eq!(
            mouse_nav_direction(MouseButton::Navigate(NavigationDirection::Back), true),
            None
        );
        assert_eq!(mouse_nav_direction(MouseButton::Left, false), None);
        assert_eq!(mouse_nav_direction(MouseButton::Right, false), None);
        assert_eq!(mouse_nav_direction(MouseButton::Middle, false), None);
    }

    #[test]
    fn registry_substitutes_command_only_for_the_platform_modifier() {
        let stroke = Keystroke::parse("ctrl-k").unwrap();
        assert_eq!(
            matches_binding(&stroke, "Mod+K"),
            !cfg!(target_os = "macos")
        );
        assert!(matches_binding(&stroke, "Ctrl+K"));
        assert!(!matches_binding(&stroke, "Alt+K"));
    }

    #[test]
    fn quit_shortcut_in_settings_respects_recording_and_terminal_focus() {
        assert!(handles_quit_shortcut(
            Some(Overlay::Settings),
            false,
            true,
            false
        ));
        assert!(!handles_quit_shortcut(
            Some(Overlay::Settings),
            true,
            false,
            false
        ));
        assert!(!handles_quit_shortcut(
            Some(Overlay::History),
            false,
            false,
            false
        ));
        assert!(!handles_quit_shortcut(None, false, true, false));
        assert!(handles_quit_shortcut(None, false, true, true));
        assert!(handles_quit_shortcut(None, false, false, false));
    }

    #[test]
    fn terminal_copy_key_respects_platform_and_ctrl_c_copy_preference() {
        let ctrl_c = Keystroke::parse("ctrl-c").unwrap();
        let ctrl_shift_c = Keystroke::parse("ctrl-shift-c").unwrap();
        let cmd_c = Keystroke::parse("cmd-c").unwrap();

        // macOS: Cmd+C copies, Ctrl+C always stays SIGINT, Ctrl+Shift+C is not used.
        assert!(terminal_copy_key(&cmd_c, true, true, false));
        assert!(!terminal_copy_key(&ctrl_c, true, true, false));
        assert!(!terminal_copy_key(&ctrl_c, true, true, true));
        assert!(!terminal_copy_key(&ctrl_shift_c, true, true, false));

        // Windows/Linux live: Ctrl+Shift+C always copies; Ctrl+C only copies when opted in.
        assert!(terminal_copy_key(&ctrl_shift_c, false, true, false));
        assert!(!terminal_copy_key(&ctrl_c, false, true, false));
        assert!(terminal_copy_key(&ctrl_c, false, true, true));

        // Demo mode has no live PTY to interrupt, so Ctrl+C keeps copying demo output.
        assert!(terminal_copy_key(&ctrl_c, false, false, false));
    }

    #[test]
    fn toggle_side_panel_is_registered_and_matches_default_chord() {
        let def = SHORTCUT_DEFS
            .iter()
            .find(|def| def.row_id == "toggleSidePanel")
            .expect("toggleSidePanel registered");
        assert_eq!(def.default_combo, "Mod+Shift+B");
        let stroke = Keystroke {
            key: "b".into(),
            modifiers: Modifiers {
                platform: cfg!(target_os = "macos"),
                control: !cfg!(target_os = "macos"),
                shift: true,
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(matches_binding(&stroke, def.default_combo));
    }

    #[test]
    fn pane_shortcuts_respect_recording_editor_and_terminal_focus() {
        assert!(split_keys_allowed(FocusContext::default()));
        assert!(!split_keys_allowed(FocusContext {
            recording: true,
            ..Default::default()
        }));
        assert!(!split_keys_allowed(FocusContext {
            in_code_editor: true,
            ..Default::default()
        }));
        assert_eq!(
            split_keys_allowed(FocusContext {
                in_terminal: true,
                ..Default::default()
            }),
            cfg!(target_os = "macos")
        );

        // On Windows/Linux, Ctrl+H yields to the embedded code editor's Replace bar.
        assert!(history_open_allowed(FocusContext::default(), false));
        assert!(!history_open_allowed(
            FocusContext {
                in_code_editor: true,
                ..Default::default()
            },
            false
        ));
        assert!(history_open_allowed(
            FocusContext {
                in_code_editor: true,
                ..Default::default()
            },
            true
        ));
    }
}
