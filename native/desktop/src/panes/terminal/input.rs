//! Committed text goes through GPUI's native input handler. Only non-text
//! keystrokes are encoded here; the PTY, including its line editor, owns echo.
use crate::{
    Page, Pane, Workbench,
    keys::matches_binding,
    terminal_live::{Action, TextInput},
};
use gpui::{
    Bounds, Context, EntityInputHandler, KeyDownEvent, Keystroke, Pixels, Point, UTF16Selection,
    Window,
};
use serde_json::json;
use std::ops::Range;

fn sequence(stroke: &Keystroke, application: bool) -> Option<String> {
    let key = stroke.key.as_str();
    let mods = stroke.modifiers;
    if mods.platform || (mods.control && mods.alt) {
        return None;
    }
    let cursor = match key {
        "up" => "A",
        "down" => "B",
        "right" => "C",
        "left" => "D",
        "home" => "H",
        "end" => "F",
        _ => "",
    };
    if !cursor.is_empty() {
        let modifier =
            1 + u8::from(mods.shift) + 2 * u8::from(mods.alt) + 4 * u8::from(mods.control);
        let prefix = if modifier > 1 {
            format!("[1;{modifier}")
        } else if application {
            "O".into()
        } else {
            "[".into()
        };
        return Some(format!("\x1b{prefix}{cursor}"));
    }
    let text = match key {
        "enter" | "return" => "\r",
        "backspace" if mods.control => "\x17",
        "backspace" => "\x7f",
        "tab" if mods.shift => "\x1b[Z",
        "tab" => "\t",
        "escape" => "\x1b",
        "delete" => "\x1b[3~",
        "insert" => "\x1b[2~",
        "pageup" => "\x1b[5~",
        "pagedown" => "\x1b[6~",
        "f1" => "\x1bOP",
        "f2" => "\x1bOQ",
        "f3" => "\x1bOR",
        "f4" => "\x1bOS",
        "f5" => "\x1b[15~",
        "f6" => "\x1b[17~",
        "f7" => "\x1b[18~",
        "f8" => "\x1b[19~",
        "f9" => "\x1b[20~",
        "f10" => "\x1b[21~",
        "f11" => "\x1b[23~",
        "f12" => "\x1b[24~",
        _ if mods.control && !mods.shift && key.len() == 1 => {
            let byte = key.as_bytes()[0].to_ascii_uppercase();
            return (b'@'..=b'_')
                .contains(&byte)
                .then(|| char::from(byte & 31).to_string());
        }
        _ if mods.alt && key.len() == 1 => key,
        _ => return None,
    };
    Some(if mods.alt {
        format!("\x1b{text}")
    } else {
        text.to_owned()
    })
}

fn paste_text(text: &str, bracketed: bool) -> Option<String> {
    // Unbracketed newlines execute individual commands. Require explicit Enter.
    let text = text.trim_end_matches(['\r', '\n']);
    if text.is_empty()
        || text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t'))
    {
        return None;
    }
    if bracketed {
        Some(format!("\x1b[200~{}\x1b[201~", text.replace("\r\n", "\n")))
    } else if text.contains(['\r', '\n', '\t']) {
        None
    } else {
        Some(text.to_owned())
    }
}

impl Workbench {
    fn paste_terminal_text(
        &mut self,
        id: usize,
        tab: usize,
        item: gpui::ClipboardItem,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(text) = item.text() else { return };
        let Some(target) = self
            .live_terminal
            .panels
            .get(&id)
            .and_then(|panel| panel.tab(tab))
        else {
            return;
        };
        if let Some(text) = paste_text(&text, target.screen.bracketed_paste) {
            self.send_terminal_text(id, tab, &text, window, cx);
        } else {
            self.notice(
                self.theme.tr(
                    "Paste a single line without control characters.",
                    "请粘贴不含控制字符的单行文本。",
                ),
                cx,
            );
        }
    }

    fn send_terminal_text(
        &mut self,
        id: usize,
        tab: usize,
        text: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if text.is_empty()
            || self.active != id
            || self.page != Page::Chat
            || self.pane != Some(Pane::Terminal)
            || self.overlay.is_some()
            || !self.services_ready()
        {
            return;
        }
        let Some(panel) = self.live_terminal.panels.get(&id) else {
            return;
        };
        if panel.focused() != Some(tab)
            || panel.confirm.is_some()
            || !panel.tab(tab).is_some_and(|tab| {
                tab.info.exit_code.is_none()
                    && tab
                        .focus
                        .as_ref()
                        .is_some_and(|focus| focus.is_focused(window))
            })
        {
            return;
        }
        if text.len() > 64 * 1024 {
            self.notice(
                self.theme
                    .tr("Terminal input exceeds 64 KiB.", "终端输入超过 64 KiB。"),
                cx,
            );
            return;
        }
        self.panes.terminal.selection = None;
        self.terminal_request(Action::Input, Some(tab), json!({"text": text}), cx);
    }

    pub(super) fn live_terminal_key(
        &mut self,
        id: usize,
        tab: usize,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self
            .live_terminal
            .panels
            .get(&id)
            .and_then(|panel| panel.tab(tab))
        else {
            return;
        };
        if target
            .input
            .as_ref()
            .is_some_and(|input| !input.read(cx).marked.is_empty())
        {
            return;
        }
        let key = &event.keystroke;
        let is_paste = matches_binding(key, "Ctrl+Shift+V")
            || matches_binding(key, "Shift+Insert")
            || ((cfg!(target_os = "macos") || self.settings.terminal_ctrl_c_copy)
                && matches_binding(key, "Mod+V"));
        if is_paste {
            if let Some(item) = cx.read_from_clipboard() {
                self.paste_terminal_text(id, tab, item, window, cx);
            }
        } else if let Some(text) = sequence(key, target.screen.application_cursor) {
            self.send_terminal_text(id, tab, &text, window, cx);
        } else {
            return;
        }
        window.prevent_default();
        cx.stop_propagation();
    }
}

impl TextInput {
    fn changed(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.notify_text_input_changed(&self.focus);
        if let Some(view) = self.workbench.upgrade() {
            view.update(cx, |_, cx| cx.notify());
        }
    }
}

impl EntityInputHandler for TextInput {
    fn paste(&mut self, item: gpui::ClipboardItem, window: &mut Window, cx: &mut Context<Self>) {
        if self.focus.is_focused(window)
            && let Some(view) = self.workbench.upgrade()
        {
            view.update(cx, |this, cx| {
                this.paste_terminal_text(self.row, self.tab, item, window, cx);
            });
        }
    }

    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let units: Vec<u16> = self.marked.encode_utf16().collect();
        let text = String::from_utf16(units.get(range.clone())?).ok()?;
        *adjusted = Some(range);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self.marked.encode_utf16().count();
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        (!self.marked.is_empty()).then(|| 0..self.marked.encode_utf16().count())
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked.clear();
        self.changed(window, cx);
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked.clear();
        if self.focus.is_focused(window)
            && let Some(view) = self.workbench.upgrade()
        {
            view.update(cx, |this, cx| {
                this.send_terminal_text(self.row, self.tab, text, window, cx)
            });
        }
        self.changed(window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = text.to_owned();
        self.changed(window, cx);
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(bounds)
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.marked.encode_utf16().count())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_keys_distinguish_ime_text_from_control_and_application_sequences() {
        let encode = |s: &'static str, app| sequence(&Keystroke::parse(s).unwrap(), app);
        assert_eq!(encode("a", false), None);
        assert_eq!(encode("ctrl-c", false).as_deref(), Some("\x03"));
        assert_eq!(encode("enter", false).as_deref(), Some("\r"));
        assert_eq!(encode("left", false).as_deref(), Some("\x1b[D"));
        assert_eq!(encode("left", true).as_deref(), Some("\x1bOD"));
        assert_eq!(encode("ctrl-left", true).as_deref(), Some("\x1b[1;5D"));
    }

    #[test]
    fn a_paste_does_not_press_enter_or_accept_embedded_control_sequences() {
        assert_eq!(
            paste_text("echo 你好\r\n", false).as_deref(),
            Some("echo 你好")
        );
        assert_eq!(paste_text("one\ntwo", false), None);
        assert_eq!(
            paste_text("one\r\ntwo", true).as_deref(),
            Some("\x1b[200~one\ntwo\x1b[201~")
        );
        assert_eq!(paste_text("one\x1b[201~\rcommand", true), None);
    }
}
