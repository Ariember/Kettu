use std::time::Duration;

use gpui::{
    Anchor, AnyElement, App, ClickEvent, Context, Div, MouseButton, MouseDownEvent, Role, Stateful,
    Task, div, prelude::*, px,
};

use super::{ComposerMenu, inset_ring};
use crate::{
    Page, Workbench,
    host::live::options::{Kind, Phase},
    ui::{col, icon, row},
};

#[derive(Default)]
pub(super) struct SendPress {
    pub(super) timer: Option<Task<()>>,
    // The release that opened the menu is never a request to send, even
    // if the running turn finishes or Escape closes the menu first.
    held: bool,
}

impl SendPress {
    pub(super) fn accepts_click(&mut self, pointer: bool) -> bool {
        self.timer = None;
        !pointer || !std::mem::take(&mut self.held)
    }
}

pub(super) fn choices(queue_default: bool, enter: bool) -> [(bool, &'static str); 2] {
    let keys = if enter {
        ["Enter", "Ctrl+Enter"]
    } else {
        ["Ctrl+Enter", "Ctrl+Shift+Enter"]
    };
    [(!queue_default, keys[0]), (queue_default, keys[1])]
}

impl Workbench {
    fn can_steer_draft(&self, index: usize) -> bool {
        let Some(session) = self.sessions.get(index) else {
            return false;
        };
        session.running
            && !session.waiting
            && !session.archived
            && self.live_queue_steering(index)
            && !session
                .option_state()
                .is_some_and(|state| match &state.phase {
                    Phase::Ready(menu) => menu.groups.iter().any(|group| {
                        group.kind == Kind::Model
                            && group.choices.iter().any(|choice| choice.pending)
                    }),
                    Phase::Saving(_) => true,
                    _ => false,
                })
    }

    pub(super) fn draft_send_now(&self, index: usize, alternate: bool) -> bool {
        let Some(session) = self.sessions.get(index) else {
            return false;
        };
        // The isolated test host and preview implement their own send-now behavior.
        super::send_immediately(
            session.waiting,
            self.settings.queue_while_running,
            alternate,
        ) && (self.live.is_none() || self.can_steer_draft(index))
    }

    pub(super) fn can_offer_send_choices(&self, index: usize, cx: &App) -> bool {
        self.active == index
            && self.page == Page::Chat
            && self.overlay.is_none()
            && !self.composer.is_composing(cx)
            && self.can_steer_draft(index)
    }

    pub(super) fn send_with_choices(
        &self,
        button: Stateful<Div>,
        index: usize,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.composer.open_menu == Some(ComposerMenu::Send);
        let button = button
            .aria_expanded(open)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    let dismissed = this.composer.dismissed_at.take()
                        == Some((ComposerMenu::Send, event.position));
                    this.composer.send_press.held = dismissed || open;
                    if this.composer.send_press.held || this.composer.open_menu.is_some() {
                        return;
                    }
                    this.composer.send_press.timer = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(Duration::from_millis(450))
                            .await;
                        let _ = this.update(cx, |this, cx| {
                            if this.can_offer_send_choices(index, cx)
                                && this.composer.open_menu.is_none()
                            {
                                this.composer.send_press.held = true;
                                this.composer.open_menu = Some(ComposerMenu::Send);
                                cx.notify();
                            }
                        });
                    }));
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.composer.send_press.timer = None;
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.composer.send_press.timer = None;
                }),
            );
        // GPUI suppresses hover on a pressed button. Observe the wrapper
        // instead so a tiny move inside the button does not cancel a hold.
        div()
            .id("composer-send-wrap")
            .relative()
            .flex_shrink_0()
            .on_hover(cx.listener(|this, &over: &bool, _, _| {
                if !over {
                    this.composer.send_press.timer = None;
                }
            }))
            .child(button)
            .when(open, |d| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .child(self.send_choices_menu(index, width, cx)),
                )
            })
            .into_any_element()
    }

    fn send_choices_menu(
        &self,
        index: usize,
        width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = self.theme;
        let options = choices(
            self.settings.queue_while_running,
            self.settings.send_with_enter,
        );
        let menu = col().gap(px(2.)).children(options.map(|(now, shortcut)| {
            let (glyph, name, hint) = if now {
                (
                    "ArrowUp02Icon",
                    t.tr("Send now", "立即发送"),
                    t.tr(
                        "Sends it into this turn straight away",
                        "立即插入当前这一轮",
                    ),
                )
            } else {
                (
                    "Clock01Icon",
                    t.tr("Queue it", "加入队列"),
                    t.tr("Sends when this turn ends", "本轮结束后发送"),
                )
            };
            row()
                .id(if now { "send-now" } else { "send-queue" })
                .role(Role::MenuItem)
                .aria_label(name)
                .aria_description(hint)
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                .px(px(8.))
                .py(px(6.))
                .gap(px(8.))
                .rounded(px(8.))
                .cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .active(|s| s.bg(t.c("bg-selected")))
                .child(icon(glyph, 16., t.c("text-secondary")))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_size(px(t.ui)).child(name))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("text-tertiary"))
                                .whitespace_normal()
                                .child(hint),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(11.5))
                        .text_color(t.c("text-tertiary"))
                        .child(shortcut),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    if this.composer.open_menu != Some(ComposerMenu::Send) {
                        return;
                    }
                    this.composer.open_menu = None;
                    if this.can_offer_send_choices(index, cx) {
                        let alternate = now == this.settings.queue_while_running;
                        this.composer_submit(alternate, window, cx);
                    }
                    cx.notify();
                }))
        }));
        self.render_popup_surface(
            ComposerMenu::Send,
            "composer-send-choices",
            Anchor::BottomRight,
            (width - 16.).clamp(225., 312.),
            menu,
            cx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hold_consumes_the_release_even_if_the_menu_has_closed() {
        let mut press = SendPress {
            held: true,
            ..Default::default()
        };
        assert!(!press.accepts_click(true));
        assert!(press.accepts_click(true));
        assert!(press.accepts_click(false));
    }

    #[test]
    fn menu_offers_default_then_alternate_with_the_matching_keys() {
        assert_eq!(
            choices(true, true),
            [(false, "Enter"), (true, "Ctrl+Enter")]
        );
        assert_eq!(
            choices(false, false),
            [(true, "Ctrl+Enter"), (false, "Ctrl+Shift+Enter")]
        );
        for queue_default in [false, true] {
            for (now, _) in choices(queue_default, true) {
                let alternate = now == queue_default;
                assert_eq!(
                    super::super::send_immediately(false, queue_default, alternate),
                    now
                );
                assert!(!super::super::send_immediately(
                    true,
                    queue_default,
                    alternate
                ));
            }
        }
    }
}
