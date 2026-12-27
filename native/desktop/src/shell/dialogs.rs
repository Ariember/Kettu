mod history;
mod menu;
mod shortcuts;

use crate::{Session, Workbench, actions::Overlay, search::Mode, ui::row};
use gpui::{AnyElement, Context, Empty, KeyDownEvent, MouseButton, Window, div, prelude::*, px};
use gpui_component::input::Input;

impl Workbench {
    pub(super) fn render_overlay(
        &mut self,
        overlay: Overlay,
        w: f32,
        h: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let is_menu = matches!(
            overlay,
            Overlay::Session(..) | Overlay::SessionMore(..) | Overlay::HistoryMenu(..)
        );
        let content = match overlay {
            Overlay::Settings => self.render_settings(w, h, window, cx),
            Overlay::Session(id, at) | Overlay::SessionMore(id, at) => {
                self.render_session_menu(id, at, window, cx)
            }
            Overlay::Shortcuts => self.render_shortcuts(w, h, window, cx),
            Overlay::History | Overlay::HistoryMenu(..) => self.render_history(w, h, cx),
            Overlay::Find(mode) => self.render_finder(mode, w, h, window, cx),
            Overlay::Handoff => self.render_handoff(w, h, window, cx),
            Overlay::ImagePreview => return self.render_image_lightbox(w, h, window, cx),
            // The title field lives in its row, including when the sidebar is floating.
            Overlay::Rename(..) => return Empty.into_any_element(),
        };
        if matches!(overlay, Overlay::Find(Mode::Find | Mode::Outline)) {
            return content;
        }
        let shade = div()
            .absolute()
            .inset_0()
            .id("overlay-shade")
            .occlude()
            .when(!is_menu, |s| {
                s.bg(if overlay == Overlay::Settings {
                    t.c("scrim")
                } else {
                    t.c("shell-scrim")
                })
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.dismiss(window, cx);
                }),
            )
            .when(is_menu, |shade| {
                shade.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.dismiss(window, cx);
                    }),
                )
            });
        let shade = if overlay == Overlay::History {
            crate::ui::motion::enter(shade, "history-scrim", (0., 0.), 160, t)
        } else if matches!(overlay, Overlay::Find(Mode::Global)) {
            crate::ui::motion::enter(shade, "global-search-scrim", (0., 0.), 200, t)
        } else {
            shade.into_any_element()
        };
        row()
            .absolute()
            .inset_0()
            .justify_center()
            .child(shade)
            .child(content)
            .into_any_element()
    }

    pub(crate) fn rename_session(
        &mut self,
        id: usize,
        in_header: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_query(
            Overlay::Rename(id, in_header),
            self.sessions[id].title.clone(),
            window,
            cx,
        );
        self.query
            .update(cx, |input, cx| input.select_all(window, cx));
    }

    pub(crate) fn session_title_field(
        &self,
        in_header: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let value = self.query.read(cx).value();
        let invalid =
            !valid_title(&value) || (self.live.is_some() && value.chars().any(char::is_control));
        row()
            .id("rename-session")
            .min_w_0()
            .when(in_header, |r| {
                r.w_full().font_weight(crate::ui::text_medium(&value))
            })
            .when(!in_header, |r| r.flex_1())
            .h(px(26. * t.ui_scale()))
            .text_size(px(t.ui))
            .line_height(px(20. * t.ui_scale()))
            .px(px(3.))
            .rounded(px(7.))
            .border(px(1.5))
            .border_color(if invalid {
                t.c("danger")
            } else {
                t.c("edit-ring")
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|this, _, window, cx| {
                if !this.finish_rename(false, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "tab" && !this.query.read(cx).is_composing() {
                    this.accept_input(window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                }
            }))
            .child(
                Input::new(&self.query)
                    .id("session-title-input")
                    .aria_label(t.tr("Rename session", "重命名会话"))
                    .appearance(false)
                    .h(px(21. * t.ui_scale())),
            )
            .into_any_element()
    }

    pub(crate) fn accept_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay == Some(Overlay::History) {
            self.pick_history(window, cx);
        } else {
            self.finish_rename(true, window, cx);
        }
    }

    fn finish_rename(
        &mut self,
        restore_focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(Overlay::Rename(id, _)) = self.overlay else {
            return true;
        };
        let input = self.query.read(cx);
        if input.is_composing() {
            return false;
        }
        let value = input.value();
        if !valid_title(&value) {
            self.notice(
                self.theme.tr(
                    "Session titles can contain up to 200 characters.",
                    "会话标题最多可输入 200 个字符。",
                ),
                cx,
            );
            return false;
        }
        if self.live.is_some() {
            if value.chars().any(char::is_control) {
                self.notice(
                    self.theme.tr(
                        "Use a single line without control characters.",
                        "会话标题应为单行文本，不能包含控制字符。",
                    ),
                    cx,
                );
                return false;
            }
            if !self.rename_live_session(id, &value, cx) {
                return false;
            }
        } else {
            update_title(&mut self.sessions[id], &value);
        }
        if restore_focus {
            self.dismiss(window, cx);
        } else {
            self.overlay = None;
            cx.notify();
        }
        true
    }
}

// HTML maxlength counts UTF-16 code units. Keep invalid edits intact so IME text
// and pasted emoji can be corrected without cutting a character in half.
fn valid_title(value: &str) -> bool {
    value.encode_utf16().nth(200).is_none()
}

fn update_title(session: &mut Session, value: &str) -> bool {
    if !valid_title(value) {
        return false;
    }
    let title = value.trim();
    if title.is_empty() || session.generated_title.as_deref() == Some(title) {
        if let Some(original) = session.generated_title.take() {
            session.title = original;
        }
    } else if session.title != title {
        let previous = std::mem::replace(&mut session.title, title.to_owned());
        session.generated_title.get_or_insert(previous);
    }
    true
}

#[cfg(test)]
fn sample_theme(zh: bool) -> crate::ui::Theme {
    crate::ui::Theme {
        dark: false,
        zh,
        ui: 13.,
        prose: 14.,
        reduce_motion: false,
        reduce_transparency: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clearing_an_edit_restores_the_first_generated_title() {
        let mut s = Session::new(String::new(), "原始标题", "CodexMark", vec![]);
        assert!(update_title(&mut s, "  Work in progress  "));
        assert_eq!(s.title, "Work in progress");
        assert!(update_title(&mut s, "新标题"));
        assert!(update_title(&mut s, "   "));
        assert_eq!(s.title, "原始标题");
        assert_eq!(s.generated_title, None);
        assert!(update_title(&mut s, ""));
        assert_eq!(s.title, "原始标题");
    }

    #[test]
    fn overlong_edits_preserve_the_session_and_the_original_title() {
        let mut s = Session::new(String::new(), "Original", "CodexMark", vec![]);
        let full = format!("{}🦊", "长".repeat(198));
        assert!(update_title(&mut s, &full));
        assert!(!update_title(&mut s, &format!("{full}x")));
        assert_eq!(s.title, full);
        assert_eq!(s.generated_title.as_deref(), Some("Original"));
    }
}
