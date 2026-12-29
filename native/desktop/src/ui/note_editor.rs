use super::Theme;
use crate::keys::matches_binding;
use gpui::{Div, Entity, MouseButton, div, prelude::*, px};
use gpui_component::input::{Input, InputState};

pub(crate) fn note_editor(
    input: &Entity<InputState>,
    label: &'static str,
    focused: bool,
    t: Theme,
) -> Div {
    div()
        .w_full()
        .min_w_0()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_key_down(|event, _, cx| {
            let key = &event.keystroke;
            if key.is_ime_in_progress() {
                return;
            }
            if matches!(key.key.as_str(), "pageup" | "pagedown" | "escape")
                || ["Mod+A", "Mod+C", "Mod+Home", "Mod+End"]
                    .iter()
                    .any(|binding| matches_binding(key, binding))
            {
                cx.stop_propagation();
            }
        })
        .child(
            Input::new(input)
                .aria_label(label.to_owned())
                .disabled(!focused)
                .w_full()
                .text_size(px(t.ui))
                .text_color(t.c("text-primary")),
        )
}
