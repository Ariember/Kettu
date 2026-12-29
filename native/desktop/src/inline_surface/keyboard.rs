use super::{Clipboard, Command, MAX_MESSAGE, view::View};
use gpui::{App, InputPreference, KeyUpEvent, Keystroke, KeystrokeEvent, Modifiers, Window};
use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
};

pub(super) fn modifiers(m: Modifiers) -> u8 {
    u8::from(m.alt)
        | (u8::from(m.control) << 1)
        | (u8::from(m.platform) << 2)
        | (u8::from(m.shift) << 3)
}

pub(super) fn dom_key(stroke: &Keystroke) -> (String, String, u8) {
    let (mods, base) = crate::keys::shortcut_parts(stroke);
    let flags = modifiers(mods);
    let named = match base {
        "space" => Some((" ", "Space")),
        "enter" => Some(("Enter", "Enter")),
        "tab" => Some(("Tab", "Tab")),
        "backspace" => Some(("Backspace", "Backspace")),
        "delete" => Some(("Delete", "Delete")),
        "insert" => Some(("Insert", "Insert")),
        "escape" => Some(("Escape", "Escape")),
        "left" => Some(("ArrowLeft", "ArrowLeft")),
        "right" => Some(("ArrowRight", "ArrowRight")),
        "up" => Some(("ArrowUp", "ArrowUp")),
        "down" => Some(("ArrowDown", "ArrowDown")),
        "home" => Some(("Home", "Home")),
        "end" => Some(("End", "End")),
        "pageup" => Some(("PageUp", "PageUp")),
        "pagedown" => Some(("PageDown", "PageDown")),
        "menu" => Some(("ContextMenu", "ContextMenu")),
        "back" => Some(("BrowserBack", "BrowserBack")),
        "forward" => Some(("BrowserForward", "BrowserForward")),
        _ => None,
    };
    if let Some((key, code)) = named {
        return (key.into(), code.into(), flags);
    }
    if let Some(n) = base.strip_prefix('f').and_then(|s| s.parse::<u8>().ok())
        && (1..=24).contains(&n)
    {
        let key = format!("F{n}");
        return (key.clone(), key, flags);
    }
    let code = match base {
        ";" => "Semicolon",
        "=" => "Equal",
        "," => "Comma",
        "-" => "Minus",
        "." => "Period",
        "/" => "Slash",
        "\u{60}" => "Backquote",
        "[" => "BracketLeft",
        "\\" => "Backslash",
        "]" => "BracketRight",
        "'" => "Quote",
        _ => "Unidentified",
    };
    let code = match base.as_bytes() {
        [b'a'..=b'z' | b'A'..=b'Z'] => format!("Key{}", base.to_ascii_uppercase()),
        [b'0'..=b'9'] => format!("Digit{base}"),
        _ => code.to_owned(),
    };
    let key = stroke.key_char.clone().unwrap_or_else(|| {
        if mods.shift {
            stroke.key.to_uppercase()
        } else {
            stroke.key.clone()
        }
    });
    (key, code, flags)
}

#[derive(Default)]
pub(super) struct Keyboard {
    held: RefCell<HashSet<String>>,
    modifiers: Cell<u8>,
    entering: Cell<bool>,
}

impl Keyboard {
    pub(super) fn reset(&self) {
        self.held.borrow_mut().clear();
        self.modifiers.set(0);
        self.entering.set(false);
    }
}

impl View {
    // Interceptors precede the workbench keymap (notably Tab and Ctrl+C).
    // GPUI omits the repeat bit here, so pair each physical code with its up.
    pub(super) fn key_down(&self, event: &KeystrokeEvent, window: &mut Window, cx: &mut App) {
        let stroke = &event.keystroke;
        if !self.has_focus(window) {
            if self.interactive()
                && stroke.key == "enter"
                && stroke.modifiers == Modifiers::default()
            {
                self.enter(window, cx);
                self.keyboard.entering.set(true);
                window.prevent_default();
                cx.stop_propagation();
            }
            return;
        }
        window.prevent_default();
        if stroke.key == "f6" {
            self.exit();
            window.refresh();
        } else if let Some(picker) = self.picker.borrow().as_ref() {
            picker.key(stroke, window);
        } else if stroke.is_modifier_key() {
            // GPUI recognizes a standalone modifier on release, before the
            // ModifiersChanged listener. Do not emit an extra key down.
            self.modifiers_changed(window.modifiers(), window, cx);
        } else if self.ime.accepts_text()
            && (event.input_preference == InputPreference::CharacterInput
                || crate::keys::is_ime_preedit(stroke))
        {
            // Let Windows translate dead keys, AltGr and preedit into text.
            return;
        } else if !self.ime.composing() && !(stroke.key == "enter" && self.keyboard.entering.get())
        {
            let (key, code, modifiers) = dom_key(stroke);
            let repeat = !self.keyboard.held.borrow_mut().insert(code.clone());
            let shortcut = if cfg!(target_os = "macos") { 4 } else { 2 };
            let clipboard = match (modifiers == shortcut, code.as_str()) {
                (true, "KeyC" | "KeyX") => Some(Clipboard::Copy(fastrand::u64(..))),
                (true, "KeyV") => cx
                    .read_from_clipboard()
                    .and_then(|item| item.text())
                    .filter(|text| text.len() <= MAX_MESSAGE)
                    .map(Clipboard::Paste),
                _ => None,
            };
            self.send(Command::Key {
                down: true,
                clipboard,
                key,
                code,
                repeat,
                modifiers,
            });
        }
        cx.stop_propagation();
    }

    pub(super) fn key_up(&self, event: &KeyUpEvent, window: &mut Window, cx: &mut App) {
        if !self.has_focus(window) {
            return;
        }
        let (key, code, modifiers) = dom_key(&event.keystroke);
        if key == "Enter" {
            self.keyboard.entering.set(false);
        }
        if self.keyboard.held.borrow_mut().remove(&code) && self.picker.borrow().is_none() {
            self.send(Command::Key {
                down: false,
                key,
                code,
                repeat: false,
                clipboard: None,
                modifiers,
            });
        }
        window.prevent_default();
        cx.stop_propagation();
    }

    pub(super) fn modifiers_changed(&self, mods: Modifiers, window: &mut Window, cx: &mut App) {
        if !self.has_focus(window) {
            return;
        }
        let bits = modifiers(mods);
        let changed = self.keyboard.modifiers.replace(bits) ^ bits;
        if self.picker.borrow().is_none() {
            for (mask, key, code) in [
                (1, "Alt", "AltLeft"),
                (2, "Control", "ControlLeft"),
                (4, "Meta", "MetaLeft"),
                (8, "Shift", "ShiftLeft"),
            ] {
                if changed & mask != 0 {
                    self.send(Command::Key {
                        down: bits & mask != 0,
                        key: key.into(),
                        code: code.into(),
                        repeat: false,
                        clipboard: None,
                        modifiers: bits,
                    });
                }
            }
        }
        window.prevent_default();
        cx.stop_propagation();
    }
}
