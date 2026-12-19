use gpui::{Context, KeyDownEvent, Keystroke, Modifiers, Window};

use crate::{Page, Pane, Workbench, actions::Overlay, search::Mode, settings::SHORTCUT_DEFS};

/// GPUI on Windows drops control characters from key_char. Its IME heuristic
/// then reports plain Enter and Tab as preedit. Text fields must also check
/// their own marked range before handling either key.
pub(crate) fn is_ime_preedit(stroke: &Keystroke) -> bool {
    if cfg!(windows) && matches!(stroke.key.as_str(), "enter" | "tab") {
        return false;
    }
    stroke.is_ime_in_progress()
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
    if stroke.modifiers != required {
        return false;
    }
    let actual = match stroke.key.as_str() {
        "<" if required.shift => ",",
        ">" if required.shift => ".",
        ":" if required.shift => ";",
        "\"" if required.shift => "'",
        "|" if required.shift => "\\",
        "{" if required.shift => "[",
        "}" if required.shift => "]",
        "?" if required.shift => "/",
        "+" if required.shift => "=",
        "~" if required.shift => "`",
        "_" if required.shift => "-",
        "escape" => "Esc",
        other => other,
    };
    actual.eq_ignore_ascii_case(key)
}

fn terminal_copy_key(stroke: &Keystroke, is_mac: bool, is_live: bool, ctrl_c_copy: bool) -> bool {
    if is_mac {
        return matches_binding(stroke, "Super+C");
    }
    matches_binding(stroke, "Ctrl+Shift+C")
        || ((!is_live || ctrl_c_copy) && matches_binding(stroke, "Ctrl+C"))
}

impl Workbench {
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

    pub(crate) fn handle_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.hosting_dialog_open() {
            if matches_binding(&event.keystroke, "Esc")
                || matches_binding(&event.keystroke, "Mod+W")
            {
                if !event.is_held {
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
        if self.overlay.is_none()
            && !self.layout.drawer
            && !self.layout.tabs_menu
            && !self.sidebar.has_popup()
            && !self.sidebar.peek.visible()
        {
            if self.page == Page::Chat && self.handle_message_edit_key(event, window, cx) {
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
            if self.page == Page::Overview
                && !(self.live.is_some() && self.live_tasks.visible)
                && self.overview_key(event, window, cx)
            {
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
        }
        let stroke = &event.keystroke;
        let matches = |key| matches_binding(stroke, key);
        // One physical press closes one surface. Holding the key must not
        // continue into another tab, a split or the navigation history.
        if event.is_held && matches("Mod+W") {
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
        if matches!(self.overlay, Some(Overlay::Find(_))) {
            if !self.finder_key(event, window, cx) {
                return;
            }
        } else if matches("Esc") {
            if self.query.read(cx).is_composing()
                || self.composer.is_composing(cx)
                || self.composer.worktree.is_composing(cx)
                || (self.overlay == Some(Overlay::Settings)
                    && self.settings.is_composing(window, cx))
            {
                return;
            }
            if self.overlay == Some(Overlay::Settings) && self.settings.consume_escape(window, cx) {
                cx.notify();
            } else if self.consume_worktree_escape(window, cx) {
                return;
            } else if self.overlay.is_some() || self.layout.drawer || self.layout.tabs_menu {
                self.dismiss(window, cx);
            } else if self.sidebar.close_popups() {
                cx.notify();
            } else if self.sidebar.peek.visible() {
                self.sidebar.peek.clear();
                cx.notify();
            } else if self.layout.maximized {
                self.layout.maximized = false;
                cx.notify();
            } else {
                return;
            }
        } else if self.overlay == Some(Overlay::Settings) && matches("Mod+W") {
            self.close_settings(window, cx);
        } else if self.overlay == Some(Overlay::Settings)
            && matches("Mod+F")
            && self.settings.shortcuts.recording.is_none()
        {
            self.focus_settings_search(window, cx);
        } else if (self.overlay.is_none()
            || self.overlay == Some(Overlay::Settings)
                && self.settings.shortcuts.recording.is_none())
            && !self.composer.is_composing(cx)
            && (matches("Mod+=")
                || matches("Mod+Shift+=")
                || matches("Mod+-")
                || matches("Mod+Shift+-")
                || matches("Mod+0"))
        {
            let pct = self.settings.zoom_pct;
            self.settings.zoom_pct = if matches("Mod+0") {
                100
            } else if matches("Mod+-") || matches("Mod+Shift+-") {
                crate::settings_live::step_zoom(pct, false)
            } else {
                crate::settings_live::step_zoom(pct, true)
            };
            self.settings.sync_typography_to_theme(&mut self.theme);
            self.apply_theme(window, cx);
            self.sync_live_settings(cx);
        } else if self.overlay.is_some() || self.composer.is_composing(cx) {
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
        } else if matches(if cfg!(target_os = "macos") {
            "Mod+Y"
        } else {
            "Mod+H"
        }) {
            self.open_history(window, cx);
        } else if self.page == Page::Chat
            && let Ok(number) = stroke.key.parse::<usize>()
            && (1..=9).contains(&number)
            && matches_binding(stroke, &format!("Mod+{number}"))
            && let Some(session) = self.split.numbered_pane(number)
        {
            self.focus_split(session, window, cx);
            self.reveal_composer(window, cx);
        } else if self.page == Page::Chat
            && matches("Alt+Shift+S")
            && self.composer.editor_focused(window, cx)
        {
            self.stash_shortcut(window, cx);
        } else if self.page == Page::Chat && (matches("Mod+U") || matches("Mod+Shift+A")) {
            self.add_shortcut(matches("Mod+U"), cx);
        } else if matches("Mod+P") {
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
        } else if matches(if cfg!(target_os = "macos") {
            "Mod+["
        } else {
            "Alt+Left"
        }) {
            self.back(window, cx);
        } else if matches(if cfg!(target_os = "macos") {
            "Mod+]"
        } else {
            "Alt+Right"
        }) {
            self.forward(window, cx);
        } else if matches("Mod+F")
            && self.page == Page::Chat
            && !self.sessions[self.active].messages.is_empty()
        {
            self.begin_search(Mode::Find, window, cx);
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
        } else if matches("Mod+Q") {
            if self.can_close_window(window, cx) {
                window.remove_window();
            }
        } else {
            let Some((definition, _)) = SHORTCUT_DEFS
                .iter()
                .zip(&self.settings.shortcuts.bindings)
                .find(|(def, combo)| {
                    (self.live.is_none() || crate::settings::live_shortcut(def.row_id))
                        && matches_binding(stroke, combo)
                })
            else {
                return;
            };
            let action = definition.row_id;
            if event.is_held && !matches!(action, "previousSession" | "nextSession") {
                cx.stop_propagation();
                window.prevent_default();
                return;
            }
            let in_session =
                self.page == Page::Chat && !self.sessions[self.active].messages.is_empty();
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
                "toggleAlwaysOnTop" => self.toggle_pin(window, cx),
                "showShortcuts" => self.open_shortcuts(window, cx),
                "previousSession" | "nextSession" => {
                    self.cycle_session(action == "nextSession", window, cx)
                }
                "jumpToMessage" if in_session => self.begin_search(Mode::Outline, window, cx),
                "focusComposer" => {
                    if self.page != Page::Chat {
                        self.navigate(Page::Chat, window, cx);
                    }
                    self.reveal_composer(window, cx);
                }
                "toggleSwarm" if in_session => self.toggle_tab(Pane::Swarm, window, cx),
                "sideChat" if in_session => self.toggle_tab(Pane::SideChat, window, cx),
                "toggleTerminal" => self.toggle_tab(Pane::Terminal, window, cx),
                _ => return,
            }
        }
        cx.stop_propagation();
        window.prevent_default();
    }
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
}
