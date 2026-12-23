//! Focus-context shortcut isolation, finder shortcut resolution, and
//! non-composer Escape turn-cancellation guards aligned with
//! `src/shared/shortcuts.ts` and upstream `src/renderer/src/app/shortcuts.ts`.

use gpui::Keystroke;

use crate::{keys::matches_binding, search::Mode};

/// Snapshot of which interactive surface owns keyboard focus.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct FocusContext {
    pub(crate) recording: bool,
    pub(crate) in_terminal: bool,
    pub(crate) in_code_editor: bool,
    pub(crate) in_text_input: bool,
    pub(crate) in_composer: bool,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) struct ParsedShortcut<'a> {
    pub(crate) mod_: bool,
    pub(crate) ctrl: bool,
    pub(crate) alt: bool,
    pub(crate) shift: bool,
    pub(crate) key: &'a str,
}

/// Parses canonical persisted shortcuts (`Mod+Ctrl+Alt+Shift+<Key>`).
pub(crate) fn parse_shortcut(binding: &str) -> Option<ParsedShortcut<'_>> {
    let trimmed = binding.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    let bytes = trimmed.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'+' && i > start && i + 1 < bytes.len() {
            parts.push(&trimmed[start..i]);
            start = i + 1;
        }
        i += 1;
    }
    parts.push(&trimmed[start..]);
    let key = parts.pop()?;
    if key.is_empty() {
        return None;
    }
    let mut parsed = ParsedShortcut {
        mod_: false,
        ctrl: false,
        alt: false,
        shift: false,
        key,
    };
    for part in parts {
        match part {
            "Mod" | "Super" => parsed.mod_ = true,
            "Ctrl" => parsed.ctrl = true,
            "Alt" => parsed.alt = true,
            "Shift" => parsed.shift = true,
            _ => return None,
        }
    }
    Some(parsed)
}

/// Compares whether two canonical shortcuts resolve to the same physical chord
/// on `is_mac` (where `Mod` and `Ctrl` are distinct on macOS, equivalent elsewhere).
pub(crate) fn shortcuts_equivalent(a: &str, b: &str, is_mac: bool) -> bool {
    let (Some(pa), Some(pb)) = (parse_shortcut(a), parse_shortcut(b)) else {
        return false;
    };
    if !pa.key.eq_ignore_ascii_case(pb.key) || pa.alt != pb.alt || pa.shift != pb.shift {
        return false;
    }
    if is_mac {
        pa.mod_ == pb.mod_ && pa.ctrl == pb.ctrl
    } else {
        (pa.mod_ || pa.ctrl) == (pb.mod_ || pb.ctrl)
    }
}

/// Mirrors `isTerminalControlKey` in `src/shared/shortcuts.ts`:
/// single `Ctrl+<letter>` or `Alt+<letter>` chords carry core shell/readline/tmux
/// semantics and must never be hijacked while a terminal has focus.
pub(crate) fn is_terminal_control_key(binding: &str, is_mac: bool) -> bool {
    let Some(parsed) = parse_shortcut(binding) else {
        return false;
    };
    let is_letter = parsed.key.len() == 1 && parsed.key.as_bytes()[0].is_ascii_alphabetic();
    if !is_letter {
        return false;
    }
    if is_mac {
        if parsed.mod_ {
            return false;
        }
        return (parsed.ctrl && !parsed.alt && !parsed.shift)
            || (parsed.alt && !parsed.ctrl && !parsed.shift);
    }
    let has_ctrl = parsed.mod_ || parsed.ctrl;
    (has_ctrl && !parsed.alt && !parsed.shift) || (parsed.alt && !has_ctrl && !parsed.shift)
}

fn is_text_editing_key(key: &str) -> bool {
    matches!(
        key,
        "Space"
            | "Tab"
            | "Enter"
            | "Backspace"
            | "Delete"
            | "Up"
            | "Down"
            | "Left"
            | "Right"
            | "Home"
            | "End"
            | "PageUp"
            | "PageDown"
    )
}

/// Mirrors `shouldAllowShortcutInFocus` in `src/shared/shortcuts.ts`.
pub(crate) fn should_allow_shortcut_in_focus(
    id: &str,
    binding: &str,
    focus: FocusContext,
    is_mac: bool,
    is_customized: bool,
) -> bool {
    if focus.recording {
        return false;
    }
    let Some(parsed) = parse_shortcut(binding) else {
        return false;
    };

    if focus.in_terminal {
        if id == "toggleTerminal" {
            return !is_terminal_control_key(binding, is_mac);
        }
        if is_customized {
            return false;
        }
        if !is_mac {
            return false;
        }
        if !parsed.mod_ || parsed.ctrl || parsed.alt {
            return false;
        }
        if matches!(id, "jumpToMessage" | "toggleSwarm" | "focusComposer") {
            return false;
        }
        return true;
    }

    if focus.in_code_editor {
        if id == "toggleTerminal" {
            return !is_terminal_control_key(binding, is_mac);
        }
        if is_customized {
            return false;
        }
        if !parsed.mod_ || parsed.ctrl || parsed.alt {
            return false;
        }
        if is_text_editing_key(parsed.key) {
            return false;
        }
        if matches!(
            id,
            "showShortcuts" | "previousSession" | "nextSession" | "jumpToMessage" | "toggleSwarm"
        ) {
            return false;
        }
        return true;
    }

    if focus.in_text_input {
        if id == "toggleTerminal" {
            return !is_terminal_control_key(binding, is_mac);
        }
        if is_customized {
            return false;
        }
        if !parsed.mod_ || parsed.ctrl || parsed.alt {
            return false;
        }
        if is_text_editing_key(parsed.key) {
            return false;
        }
        return true;
    }

    if focus.in_composer {
        if id == "toggleTerminal" {
            return !is_terminal_control_key(binding, is_mac);
        }
        if is_text_editing_key(parsed.key) {
            return false;
        }
        if !parsed.mod_ {
            return !is_customized && id == "toggleSwarm";
        }
        if is_mac && parsed.ctrl {
            return false;
        }
        return true;
    }

    true
}

/// Mirrors `historyStep` in upstream `src/renderer/src/app/shortcuts.ts`:
/// code editors keep navigation chords everywhere, and non-macOS terminals
/// keep `Alt+Left`/`Alt+Right` for shell word movement.
pub(crate) fn history_step_allowed(focus: FocusContext, is_mac: bool) -> bool {
    if focus.in_code_editor {
        return false;
    }
    if !is_mac && focus.in_terminal {
        return false;
    }
    true
}

/// Mirrors `useEscapeToCancel` in upstream `session-view.tsx`:
/// non-composer `Esc` stops an actively running (non-waiting) turn only when
/// focus is outside editable controls, terminals, side panels, and blocking popups.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) struct EscapeCancelGate {
    pub(crate) page_is_chat: bool,
    pub(crate) panel_covers_chat: bool,
    pub(crate) focus: FocusContext,
    pub(crate) side_panel_focused: bool,
    pub(crate) has_blocking_popup: bool,
    pub(crate) is_held: bool,
    pub(crate) session_running: bool,
    pub(crate) session_waiting: bool,
}

pub(crate) fn can_escape_cancel_turn(gate: EscapeCancelGate) -> bool {
    gate.page_is_chat
        && !gate.panel_covers_chat
        && !gate.is_held
        && !gate.focus.recording
        && !gate.focus.in_composer
        && !gate.focus.in_terminal
        && !gate.focus.in_code_editor
        && !gate.focus.in_text_input
        && !gate.side_panel_focused
        && !gate.has_blocking_popup
        && gate.session_running
        && !gate.session_waiting
}

/// Outcome of matching customizable finder shortcuts while `Overlay::Find` is open.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum FinderShortcutDecision {
    /// Not a customized finder shortcut; delegate to `Workbench::finder_key`.
    PassThrough,
    /// Open or switch the overlay to the requested finder mode.
    Open(Mode),
    /// Toggle the currently open finder overlay closed.
    Dismiss,
    /// Swallow a key repeat or a stale default (`Mod+K` / `Mod+Shift+J`) that
    /// the user rebound to a different shortcut so `finder_key` cannot misfire.
    Suppress,
}

#[derive(Copy, Clone, Debug)]
pub(crate) struct FinderShortcutInput<'a> {
    pub(crate) mode: Mode,
    pub(crate) is_held: bool,
    pub(crate) in_session: bool,
    pub(crate) is_mac: bool,
    pub(crate) search_allowed: bool,
    pub(crate) search_binding: &'a str,
    pub(crate) jump_allowed: bool,
    pub(crate) jump_binding: &'a str,
}

pub(crate) fn resolve_finder_shortcut(
    stroke: &Keystroke,
    input: FinderShortcutInput<'_>,
) -> FinderShortcutDecision {
    if input.search_allowed && matches_binding(stroke, input.search_binding) {
        if input.is_held {
            return FinderShortcutDecision::Suppress;
        }
        return if input.mode == Mode::Global {
            FinderShortcutDecision::Dismiss
        } else {
            FinderShortcutDecision::Open(Mode::Global)
        };
    }

    if input.jump_allowed && matches_binding(stroke, input.jump_binding) {
        if input.is_held {
            return FinderShortcutDecision::Suppress;
        }
        return if input.mode == Mode::Outline {
            FinderShortcutDecision::Dismiss
        } else if input.in_session {
            FinderShortcutDecision::Open(Mode::Outline)
        } else {
            FinderShortcutDecision::Suppress
        };
    }

    let search_is_default = shortcuts_equivalent(input.search_binding, "Mod+K", input.is_mac);
    let jump_is_default = shortcuts_equivalent(input.jump_binding, "Mod+Shift+J", input.is_mac);
    if (!search_is_default && matches_binding(stroke, "Mod+K"))
        || (!jump_is_default && matches_binding(stroke, "Mod+Shift+J"))
    {
        return FinderShortcutDecision::Suppress;
    }

    FinderShortcutDecision::PassThrough
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mod_key(key: &str) -> Keystroke {
        Keystroke {
            key: key.to_owned(),
            modifiers: gpui::Modifiers {
                platform: cfg!(target_os = "macos"),
                control: !cfg!(target_os = "macos"),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn mod_shift_key(key: &str) -> Keystroke {
        Keystroke {
            key: key.to_owned(),
            modifiers: gpui::Modifiers {
                platform: cfg!(target_os = "macos"),
                control: !cfg!(target_os = "macos"),
                shift: true,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn terminal_control_keys_are_identified_per_platform() {
        for combo in [
            "Mod+K", "Mod+L", "Mod+N", "Mod+P", "Mod+F", "Mod+W", "Mod+B", "Alt+S",
        ] {
            assert!(
                is_terminal_control_key(combo, false),
                "Windows/Linux terminal must keep {combo}"
            );
        }
        assert!(!is_terminal_control_key("Ctrl+`", false));
        assert!(!is_terminal_control_key("Ctrl+Shift+`", false));
        assert!(!is_terminal_control_key("Mod+Shift+B", false));
        assert!(!is_terminal_control_key("Mod+1", false));

        // On macOS, Cmd+<letter> is not a PTY control chord, while Ctrl/Alt+<letter> is.
        assert!(!is_terminal_control_key("Mod+K", true));
        assert!(is_terminal_control_key("Ctrl+K", true));
        assert!(is_terminal_control_key("Alt+B", true));
        assert!(!is_terminal_control_key("Ctrl+`", true));
    }

    #[test]
    fn terminal_focus_isolates_app_shortcuts_on_windows_and_macos() {
        let term = FocusContext {
            in_terminal: true,
            ..Default::default()
        };

        // Windows/Linux: only non-control toggleTerminal (e.g. Ctrl+`) passes through.
        assert!(should_allow_shortcut_in_focus(
            "toggleTerminal",
            "Ctrl+`",
            term,
            false,
            false
        ));
        assert!(!should_allow_shortcut_in_focus(
            "toggleTerminal",
            "Mod+T",
            term,
            false,
            true
        ));
        for (id, binding) in [
            ("searchSessions", "Mod+K"),
            ("focusComposer", "Mod+L"),
            ("newSession", "Mod+N"),
            ("toggleSidebar", "Mod+B"),
            ("toggleSidePanel", "Mod+Shift+B"),
            ("toggleSwarm", "Alt+S"),
        ] {
            assert!(
                !should_allow_shortcut_in_focus(id, binding, term, false, false),
                "Windows terminal should block {id} ({binding})"
            );
        }

        // macOS: default Cmd shortcuts allowed except jumpToMessage/toggleSwarm/focusComposer;
        // custom overrides are always blocked inside terminal.
        assert!(should_allow_shortcut_in_focus(
            "searchSessions",
            "Mod+K",
            term,
            true,
            false
        ));
        assert!(should_allow_shortcut_in_focus(
            "toggleSidePanel",
            "Mod+Shift+B",
            term,
            true,
            false
        ));
        assert!(!should_allow_shortcut_in_focus(
            "focusComposer",
            "Mod+L",
            term,
            true,
            false
        ));
        assert!(!should_allow_shortcut_in_focus(
            "jumpToMessage",
            "Mod+Shift+J",
            term,
            true,
            false
        ));
        assert!(!should_allow_shortcut_in_focus(
            "toggleSwarm",
            "Alt+S",
            term,
            true,
            false
        ));
        assert!(!should_allow_shortcut_in_focus(
            "searchSessions",
            "Mod+Shift+K",
            term,
            true,
            true
        ));
    }

    #[test]
    fn code_editor_text_input_and_composer_focus_match_upstream_rules() {
        let editor = FocusContext {
            in_code_editor: true,
            ..Default::default()
        };
        assert!(!should_allow_shortcut_in_focus(
            "showShortcuts",
            "Mod+/",
            editor,
            false,
            false
        ));
        assert!(!should_allow_shortcut_in_focus(
            "previousSession",
            "Mod+Shift+[",
            editor,
            false,
            false
        ));
        assert!(!should_allow_shortcut_in_focus(
            "searchSessions",
            "Alt+K",
            editor,
            false,
            true
        ));
        assert!(should_allow_shortcut_in_focus(
            "toggleSidePanel",
            "Mod+Shift+B",
            editor,
            false,
            false
        ));
        assert!(should_allow_shortcut_in_focus(
            "toggleTerminal",
            "Ctrl+`",
            editor,
            false,
            false
        ));

        let composer = FocusContext {
            in_composer: true,
            ..Default::default()
        };
        assert!(should_allow_shortcut_in_focus(
            "toggleSwarm",
            "Alt+S",
            composer,
            false,
            false
        ));
        assert!(!should_allow_shortcut_in_focus(
            "searchSessions",
            "Alt+K",
            composer,
            false,
            true
        ));
        assert!(!should_allow_shortcut_in_focus(
            "searchSessions",
            "Mod+Enter",
            composer,
            false,
            true
        ));
        assert!(!should_allow_shortcut_in_focus(
            "searchSessions",
            "Mod+Ctrl+K",
            composer,
            true,
            true
        ));
        assert!(should_allow_shortcut_in_focus(
            "toggleSidePanel",
            "Mod+Shift+B",
            composer,
            false,
            false
        ));
    }

    #[test]
    fn history_step_respects_code_editor_and_non_mac_terminal() {
        let term = FocusContext {
            in_terminal: true,
            ..Default::default()
        };
        let editor = FocusContext {
            in_code_editor: true,
            ..Default::default()
        };
        let composer = FocusContext {
            in_composer: true,
            ..Default::default()
        };
        assert!(!history_step_allowed(term, false));
        assert!(history_step_allowed(term, true));
        assert!(!history_step_allowed(editor, false));
        assert!(!history_step_allowed(editor, true));
        assert!(history_step_allowed(composer, false));
        assert!(history_step_allowed(composer, true));
    }

    #[test]
    fn escape_cancel_gate_stops_only_unblocked_non_editable_running_chat() {
        let base = EscapeCancelGate {
            page_is_chat: true,
            panel_covers_chat: false,
            focus: FocusContext::default(),
            side_panel_focused: false,
            has_blocking_popup: false,
            is_held: false,
            session_running: true,
            session_waiting: false,
        };
        assert!(can_escape_cancel_turn(base));
        assert!(!can_escape_cancel_turn(EscapeCancelGate {
            page_is_chat: false,
            ..base
        }));
        assert!(!can_escape_cancel_turn(EscapeCancelGate {
            panel_covers_chat: true,
            ..base
        }));
        assert!(!can_escape_cancel_turn(EscapeCancelGate {
            is_held: true,
            ..base
        }));
        assert!(!can_escape_cancel_turn(EscapeCancelGate {
            session_running: false,
            ..base
        }));
        assert!(!can_escape_cancel_turn(EscapeCancelGate {
            session_waiting: true,
            ..base
        }));
        assert!(!can_escape_cancel_turn(EscapeCancelGate {
            side_panel_focused: true,
            ..base
        }));
        assert!(!can_escape_cancel_turn(EscapeCancelGate {
            has_blocking_popup: true,
            ..base
        }));
        for focus in [
            FocusContext {
                in_composer: true,
                ..Default::default()
            },
            FocusContext {
                in_terminal: true,
                ..Default::default()
            },
            FocusContext {
                in_code_editor: true,
                ..Default::default()
            },
            FocusContext {
                in_text_input: true,
                ..Default::default()
            },
            FocusContext {
                recording: true,
                ..Default::default()
            },
        ] {
            assert!(!can_escape_cancel_turn(EscapeCancelGate { focus, ..base }));
        }
    }

    #[test]
    fn finder_shortcut_follows_custom_bindings_and_suppresses_stale_defaults() {
        let is_mac = cfg!(target_os = "macos");
        let custom = FinderShortcutInput {
            mode: Mode::Find,
            is_held: false,
            in_session: true,
            is_mac,
            search_allowed: true,
            search_binding: "Alt+Shift+K",
            jump_allowed: true,
            jump_binding: "Alt+Shift+O",
        };
        assert_eq!(
            resolve_finder_shortcut(&Keystroke::parse("alt-shift-k").unwrap(), custom),
            FinderShortcutDecision::Open(Mode::Global)
        );
        assert_eq!(
            resolve_finder_shortcut(&Keystroke::parse("alt-shift-o").unwrap(), custom),
            FinderShortcutDecision::Open(Mode::Outline)
        );
        // Rebound away from Mod+K / Mod+Shift+J: stale hardcoded keys must not misfire.
        assert_eq!(
            resolve_finder_shortcut(&mod_key("k"), custom),
            FinderShortcutDecision::Suppress
        );
        assert_eq!(
            resolve_finder_shortcut(&mod_shift_key("j"), custom),
            FinderShortcutDecision::Suppress
        );

        // Pressing custom search binding inside Global dismisses; pressing custom jump inside Outline dismisses.
        assert_eq!(
            resolve_finder_shortcut(
                &Keystroke::parse("alt-shift-k").unwrap(),
                FinderShortcutInput {
                    mode: Mode::Global,
                    ..custom
                }
            ),
            FinderShortcutDecision::Dismiss
        );
        assert_eq!(
            resolve_finder_shortcut(
                &Keystroke::parse("alt-shift-o").unwrap(),
                FinderShortcutInput {
                    mode: Mode::Outline,
                    ..custom
                }
            ),
            FinderShortcutDecision::Dismiss
        );

        // Held key suppresses repeat toggles.
        assert_eq!(
            resolve_finder_shortcut(
                &Keystroke::parse("alt-shift-k").unwrap(),
                FinderShortcutInput {
                    is_held: true,
                    ..custom
                }
            ),
            FinderShortcutDecision::Suppress
        );

        // Default Mod+F / arrows pass through to finder_key.
        assert_eq!(
            resolve_finder_shortcut(&mod_key("f"), custom),
            FinderShortcutDecision::PassThrough
        );
    }
}
