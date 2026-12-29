use crate::{delegate::Delegate, protocol::Command};
use servo::{
    Code, CompositionEvent, CompositionState, DevicePoint, ImeEvent, InputEvent, Key, KeyState,
    KeyboardEvent, Location, Modifiers, MouseButton, MouseButtonAction, MouseButtonEvent,
    MouseLeftViewportEvent, MouseMoveEvent, NamedKey, WebView, WheelDelta, WheelEvent, WheelMode,
};

fn modifiers(bits: u8) -> Modifiers {
    let mut flags = Modifiers::empty();
    for (bit, flag) in [
        (1, Modifiers::ALT),
        (2, Modifiers::CONTROL),
        (4, Modifiers::META),
        (8, Modifiers::SHIFT),
    ] {
        flags.set(flag, bits & bit != 0);
    }
    flags
}

fn key_event(
    down: bool,
    key: String,
    code: &str,
    repeat: bool,
    flags: u8,
    composing: bool,
) -> KeyboardEvent {
    let key = key.parse().unwrap_or(Key::Named(NamedKey::Unidentified));
    let location = if code.starts_with("Numpad") {
        Location::Numpad
    } else if matches!(code, "ShiftLeft" | "ControlLeft" | "AltLeft" | "MetaLeft") {
        Location::Left
    } else if matches!(
        code,
        "ShiftRight" | "ControlRight" | "AltRight" | "MetaRight"
    ) {
        Location::Right
    } else {
        Location::Standard
    };
    KeyboardEvent::new_without_event(
        if down { KeyState::Down } else { KeyState::Up },
        key,
        code.parse().unwrap_or(Code::Unidentified),
        location,
        modifiers(flags),
        repeat,
        composing,
    )
}

#[derive(Default)]
pub(crate) struct Input {
    composing: bool,
}

impl Input {
    fn composition(&mut self, kind: &str, text: String, mut send: impl FnMut(ImeEvent)) {
        let mut compose =
            |state, data| send(ImeEvent::Composition(CompositionEvent { state, data }));
        match kind {
            "update" => {
                if !self.composing {
                    compose(CompositionState::Start, String::new());
                    self.composing = true;
                }
                compose(CompositionState::Update, text);
            }
            "commit" | "cancel" if self.composing => {
                self.composing = false;
                compose(
                    CompositionState::End,
                    if kind == "commit" {
                        text
                    } else {
                        String::new()
                    },
                );
            }
            "commit" if !text.is_empty() => send(ImeEvent::Commit(text)),
            _ => {}
        }
    }

    pub(crate) fn dispatch(&mut self, page: &WebView, delegate: &Delegate, command: Command) {
        let scale = page.hidpi_scale_factor().get();
        let point = |x: f32, y: f32| DevicePoint::new(x * scale, y * scale).into();
        let ime = |event| {
            page.notify_input_event(InputEvent::Ime(event));
        };
        let event = match command {
            Command::Focus(focused) => {
                delegate.clear_clipboard();
                if !focused {
                    self.composition("cancel", String::new(), ime);
                }
                page.set_focused(focused);
                return;
            }
            Command::Ime { kind, text } => {
                self.composition(&kind, text, ime);
                return;
            }
            Command::Pointer {
                kind, x, y, button, ..
            } => match kind.as_str() {
                "down" | "up" => InputEvent::MouseButton(MouseButtonEvent::new(
                    if kind == "down" {
                        MouseButtonAction::Down
                    } else {
                        MouseButtonAction::Up
                    },
                    MouseButton::from(button),
                    point(x, y),
                )),
                "move" => InputEvent::MouseMove(MouseMoveEvent::new(point(x, y))),
                "leave" => InputEvent::MouseLeftViewport(MouseLeftViewportEvent::default()),
                _ => return,
            },
            Command::Wheel {
                x,
                y,
                dx,
                dy,
                modifiers: flags,
            } => {
                // Servo takes device pixels, positive toward the top left.
                InputEvent::Wheel(WheelEvent::new(
                    WheelDelta {
                        x: f64::from(-dx * scale),
                        y: f64::from(-dy * scale),
                        z: 0.0,
                        mode: WheelMode::DeltaPixel,
                    },
                    point(x, y),
                    modifiers(flags),
                ))
            }
            Command::Key {
                down,
                key,
                code,
                repeat,
                modifiers,
                clipboard,
            } => {
                let event = InputEvent::Keyboard(key_event(
                    down,
                    key,
                    &code,
                    repeat,
                    modifiers,
                    self.composing,
                ));
                let id = page.notify_input_event(event);
                if down {
                    delegate.key_clipboard(id, clipboard);
                }
                return;
            }
            _ => return,
        };
        page.notify_input_event(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composing_commits_exactly_once_and_plain_text_has_no_preedit() {
        let mut input = Input::default();
        let mut events = Vec::new();
        for (kind, text) in [
            ("update", "n"),
            ("update", "ni"),
            ("commit", "\u{4f60}"),
            ("cancel", ""),
            ("commit", "a"),
        ] {
            input.composition(kind, text.into(), |e| events.push(e));
        }
        assert_eq!(events.len(), 5);
        assert!(matches!(
            &events[0],
            ImeEvent::Composition(CompositionEvent {
                state: CompositionState::Start,
                ..
            })
        ));
        assert!(
            matches!(&events[3], ImeEvent::Composition(CompositionEvent {state: CompositionState::End, data}) if data == "\u{4f60}")
        );
        assert!(matches!(&events[4], ImeEvent::Commit(text) if text == "a"));
        assert!(!input.composing);
    }

    #[test]
    fn maps_physical_keys_and_shortcut_flags() {
        let k = key_event(true, "Enter".into(), "NumpadEnter", true, 10, false).event;
        assert_eq!(k.code, Code::NumpadEnter);
        assert_eq!(k.location, Location::Numpad);
        assert_eq!(k.key, Key::Named(NamedKey::Enter));
        assert_eq!(k.modifiers, Modifiers::CONTROL | Modifiers::SHIFT);
        assert!(k.repeat);
    }
}
