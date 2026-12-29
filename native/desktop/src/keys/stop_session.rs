//! The first Escape is scoped to the current turn. A key repeat never
//! completes the pair or cancels another turn after a popup closes.
use super::{
    FocusContext,
    focus::{EscapeCancelGate, can_escape_cancel_turn, session_shortcut_surface},
    matches_binding,
};
use crate::{Page, Workbench, settings::combo_to_caps};
use gpui::{Context, KeyDownEvent, Keystroke, Task, Window};
use std::time::{Duration, Instant};

const DOUBLE_ESC: Duration = Duration::from_millis(800);

#[derive(Default)]
pub(crate) struct StopShortcut {
    armed: Option<(usize, Instant)>,
    timer: Option<Task<()>>,
    _keys: Option<gpui::Subscription>,
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Ignore,
    Consume,
    Arm,
    Stop,
}

impl StopShortcut {
    fn press(&mut self, event: &KeyDownEvent, setting: &str, id: usize, now: Instant) -> Outcome {
        let escape = matches_binding(&event.keystroke, "Esc");
        let matched = match setting {
            "off" => false,
            "esc" | "double-esc" => escape,
            binding => matches_binding(&event.keystroke, binding),
        };
        if !matched {
            *self = Self::default();
            return Outcome::Ignore;
        }
        if event.is_held {
            return Outcome::Consume;
        }
        let second = self.armed.is_some_and(|(first, at)| {
            first == id && now.saturating_duration_since(at) <= DOUBLE_ESC
        });
        *self = Self::default();
        if setting == "double-esc" && !second {
            self.armed = Some((id, now));
            Outcome::Arm
        } else {
            Outcome::Stop
        }
    }
}

impl Workbench {
    pub(crate) fn stop_session_armed(&self, id: usize) -> bool {
        self.stop_shortcut
            .armed
            .is_some_and(|(armed, _)| armed == id)
            && self.settings.shortcuts.stop_session() == "double-esc"
    }

    pub(crate) fn stop_session_hint(&self) -> Option<String> {
        match self.settings.shortcuts.stop_session() {
            "off" => None,
            "esc" => Some("Esc".into()),
            "double-esc" => Some(self.theme.tr("Esc ×2", "双击 Esc").into()),
            binding => {
                Some(combo_to_caps(binding).join(if cfg!(target_os = "macos") { "" } else { "+" }))
            }
        }
    }

    pub(crate) fn sync_stop_shortcut(&mut self) {
        if self.stop_shortcut.armed.is_some()
            && (!self.stop_session_armed(self.active)
                || self.page != Page::Chat
                || self.overlay.is_some()
                || self.layout.drawer
                || self.layout.tabs_menu
                || self.has_escape_popup()
                || self.has_blocking_non_overlay_popup()
                || self
                    .sessions
                    .get(self.active)
                    .is_none_or(|row| !row.running || row.waiting))
        {
            self.stop_shortcut = StopShortcut::default();
        }
    }

    pub(super) fn custom_stop_matches(&self, stroke: &Keystroke) -> bool {
        match self.settings.shortcuts.stop_session() {
            "off" | "esc" | "double-esc" => false,
            binding => matches_binding(stroke, binding),
        }
    }

    pub(super) fn handle_stop_session_key(
        &mut self,
        event: &KeyDownEvent,
        focus: FocusContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(session) = self.sessions.get(self.active) else {
            return false;
        };
        if (!session.running && !session.waiting)
            || self.overlay.is_some()
            || self.has_escape_popup()
            || focus.recording
            || super::is_ime_preedit(&event.keystroke)
            || self.composer.is_composing(cx)
            || self.composer.worktree.is_composing(cx)
        {
            return false;
        }
        if focus.in_composer {
            if self.page != Page::Chat
                || self.has_blocking_non_overlay_popup()
                || self.panel_covers_chat(window)
            {
                return false;
            }
        } else {
            // Other text controls keep their editing commands, including
            // message edits and fields embedded in an approval card.
            if window
                .context_stack()
                .iter()
                .any(|context| context.contains("Input"))
            {
                return false;
            }
            let gate = EscapeCancelGate {
                page_is_chat: self.page == Page::Chat,
                panel_covers_chat: self.panel_covers_chat(window),
                focus,
                side_panel_focused: self
                    .tab_strip
                    .focus
                    .as_ref()
                    .is_some_and(|handle| handle.contains_focused(window, cx))
                    || self.bottom_terminal_has_focus(window, cx),
                has_blocking_popup: self.has_blocking_non_overlay_popup(),
                is_held: event.is_held,
                session_running: session.running,
                session_waiting: session.waiting,
            };
            if session.waiting {
                if !session_shortcut_surface(gate) {
                    return false;
                }
            } else if !can_escape_cancel_turn(gate) {
                return false;
            }
        }
        if session.waiting && matches_binding(&event.keystroke, "Esc") {
            self.stop_shortcut = StopShortcut::default();
            // Composer Escape has already been offered to the waiting card.
            return !focus.in_composer && self.press_waiting_card(event, window, cx);
        }
        match self.stop_shortcut.press(
            event,
            self.settings.shortcuts.stop_session(),
            self.active,
            cx.background_executor().now(),
        ) {
            Outcome::Ignore => return false,
            Outcome::Consume => {}
            Outcome::Arm => {
                // A text action may consume a key before raw key-down handlers.
                // Observe only this window, and only while a pair is pending.
                let target = window.window_handle().window_id();
                let owner = cx.weak_entity();
                self.stop_shortcut._keys =
                    Some(cx.intercept_keystrokes(move |event, window, cx| {
                        if window.window_handle().window_id() == target
                            && !matches_binding(&event.keystroke, "Esc")
                        {
                            let _ = owner.update(cx, |app, cx| {
                                app.stop_shortcut = StopShortcut::default();
                                cx.notify();
                            });
                        }
                    }));
                let timer = cx.background_executor().timer(DOUBLE_ESC);
                self.stop_shortcut.timer = Some(cx.spawn(async move |view, cx| {
                    timer.await;
                    let _ = view.update(cx, |this, cx| {
                        this.stop_shortcut = StopShortcut::default();
                        cx.notify();
                    });
                }));
                cx.notify();
            }
            Outcome::Stop => self.stop(window, cx),
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key: &'static str, held: bool) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: Keystroke::parse(key).unwrap(),
            is_held: held,
            prefer_character_input: false,
        }
    }

    #[test]
    fn double_escape_requires_two_distinct_presses_in_one_session_within_800ms() {
        let mut gate = StopShortcut::default();
        let first = Instant::now();
        let press = key("escape", false);
        let second = first + DOUBLE_ESC;
        assert_eq!(gate.press(&press, "double-esc", 2, first), Outcome::Arm);
        assert_eq!(
            gate.press(&key("escape", true), "double-esc", 2, first),
            Outcome::Consume
        );
        assert_eq!(gate.press(&press, "double-esc", 2, second), Outcome::Stop);
        assert_eq!(gate.press(&press, "double-esc", 2, second), Outcome::Arm);
        assert_eq!(gate.press(&press, "double-esc", 3, second), Outcome::Arm);
        assert_eq!(
            gate.press(&press, "double-esc", 3, second + Duration::from_millis(801)),
            Outcome::Arm
        );
    }

    #[test]
    fn disabled_custom_and_intervening_keys_do_not_inherit_an_armed_escape() {
        let mut gate = StopShortcut::default();
        let time = Instant::now();
        let esc = key("escape", false);
        assert_eq!(gate.press(&esc, "double-esc", 0, time), Outcome::Arm);
        assert_eq!(
            gate.press(&key("x", false), "double-esc", 0, time),
            Outcome::Ignore
        );
        assert_eq!(gate.press(&esc, "double-esc", 0, time), Outcome::Arm);
        assert_eq!(gate.press(&esc, "off", 0, time), Outcome::Ignore);
        assert_eq!(gate.press(&esc, "F8", 0, time), Outcome::Ignore);
        assert_eq!(
            gate.press(&key("f8", true), "F8", 0, time),
            Outcome::Consume
        );
        assert_eq!(gate.press(&key("f8", false), "F8", 0, time), Outcome::Stop);
        assert_eq!(gate.press(&esc, "esc", 0, time), Outcome::Stop);
    }
}
