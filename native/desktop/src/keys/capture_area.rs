//! In-app macOS `captureArea` shortcut matching, mirroring upstream
//! `src/renderer/src/app/shortcuts.ts`.
//!
//! Wiring in `native/desktop/src/keys.rs`:
//! 1. Declare `mod capture_area;` alongside `mod focus;`.
//! 2. Inside `Workbench::handle_key`, right after `focus` is collected and
//!    overlays/modals that own keyboard input have returned (or before
//!    in-app customizable shortcuts):
//!    ```rust
//!    if self.handle_capture_area_shortcut(event, focus.in_terminal, window, cx) {
//!        return;
//!    }
//!    ```

use gpui::{Context, KeyDownEvent, Keystroke, Window};

use crate::{
    Workbench,
    keys::{focus::is_terminal_control_key, matches_binding},
};

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum CaptureAreaMatch {
    NoMatch,
    SuppressRepeat,
    Trigger,
}

/// Evaluates whether `stroke` triggers the macOS in-app `captureArea` shortcut.
///
/// Matches upstream semantics:
/// - macOS desktop only (`is_mac == true`).
/// - Disabled while recording any shortcut.
/// - Works from any input field, except terminals keep their control keys
///   (`Ctrl+<letter>` / `Alt+<letter>`).
/// - Key repeats are consumed without opening a second picker.
pub(crate) fn should_trigger_capture_area(
    stroke: &Keystroke,
    binding: Option<&str>,
    in_terminal: bool,
    recording: bool,
    is_held: bool,
    is_mac: bool,
) -> CaptureAreaMatch {
    if !is_mac || recording {
        return CaptureAreaMatch::NoMatch;
    }
    let Some(binding) = binding.filter(|value| !value.trim().is_empty()) else {
        return CaptureAreaMatch::NoMatch;
    };
    if !matches_binding(stroke, binding) {
        return CaptureAreaMatch::NoMatch;
    }
    if in_terminal && is_terminal_control_key(binding, true) {
        return CaptureAreaMatch::NoMatch;
    }
    if is_held {
        CaptureAreaMatch::SuppressRepeat
    } else {
        CaptureAreaMatch::Trigger
    }
}

impl Workbench {
    pub(crate) fn handle_capture_area_shortcut(
        &mut self,
        event: &KeyDownEvent,
        in_terminal: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match should_trigger_capture_area(
            &event.keystroke,
            self.settings.shortcuts.capture_area(),
            in_terminal,
            self.settings.recording_shortcut(),
            event.is_held,
            cfg!(target_os = "macos"),
        ) {
            CaptureAreaMatch::NoMatch => false,
            CaptureAreaMatch::SuppressRepeat => {
                window.prevent_default();
                cx.stop_propagation();
                true
            }
            CaptureAreaMatch::Trigger => {
                window.prevent_default();
                cx.stop_propagation();
                self.start_area_capture(false, window, cx);
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Modifiers;

    fn mod_alt_4() -> Keystroke {
        Keystroke {
            key: "4".into(),
            modifiers: Modifiers {
                platform: cfg!(target_os = "macos"),
                control: !cfg!(target_os = "macos"),
                alt: true,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn macos_in_app_capture_area_matches_suppresses_repeat_and_respects_terminal_control_keys() {
        let chord = mod_alt_4();
        assert_eq!(
            should_trigger_capture_area(&chord, Some("Mod+Alt+4"), false, false, false, true),
            CaptureAreaMatch::Trigger
        );
        // Cmd+Alt+4 is not a macOS terminal control key, so it still triggers inside a terminal.
        assert_eq!(
            should_trigger_capture_area(&chord, Some("Mod+Alt+4"), true, false, false, true),
            CaptureAreaMatch::Trigger
        );
        // Key repeats are suppressed.
        assert_eq!(
            should_trigger_capture_area(&chord, Some("Mod+Alt+4"), false, false, true, true),
            CaptureAreaMatch::SuppressRepeat
        );
        // Disabled on non-macOS, during recording, or when unset.
        assert_eq!(
            should_trigger_capture_area(&chord, Some("Mod+Alt+4"), false, false, false, false),
            CaptureAreaMatch::NoMatch
        );
        assert_eq!(
            should_trigger_capture_area(&chord, Some("Mod+Alt+4"), false, true, false, true),
            CaptureAreaMatch::NoMatch
        );
        assert_eq!(
            should_trigger_capture_area(&chord, None, false, false, false, true),
            CaptureAreaMatch::NoMatch
        );

        // Single Ctrl+<letter> or Alt+<letter> stays with the terminal.
        let alt_x = Keystroke::parse("alt-x").unwrap();
        assert_eq!(
            should_trigger_capture_area(&alt_x, Some("Alt+X"), true, false, false, true),
            CaptureAreaMatch::NoMatch
        );
        assert_eq!(
            should_trigger_capture_area(&alt_x, Some("Alt+X"), false, false, false, true),
            CaptureAreaMatch::Trigger
        );
    }
}
