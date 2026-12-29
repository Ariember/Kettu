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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Delivery {
    Queue,
    Steer,
    QuickReply,
}

impl Delivery {
    fn choice(now: bool, quick: bool) -> Self {
        match (now, quick) {
            (false, _) => Self::Queue,
            (true, true) => Self::QuickReply,
            (true, false) => Self::Steer,
        }
    }

    fn menu(self, quick: bool, enter: bool) -> Vec<(Self, &'static str)> {
        use Delivery::*;
        let [(_, primary), (_, alternate)] = choices(self == Queue, enter);
        match (self, quick) {
            (Queue, true) => vec![(Queue, primary), (Steer, alternate), (QuickReply, "")],
            (Steer, true) => vec![(Steer, primary), (QuickReply, ""), (Queue, alternate)],
            (QuickReply, true) => vec![(QuickReply, primary), (Steer, ""), (Queue, alternate)],
            (Queue, false) => vec![(Queue, primary), (Steer, alternate)],
            (_, false) => vec![(Steer, primary), (Queue, alternate)],
        }
    }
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

    fn quick_reply_available(&self, index: usize) -> bool {
        self.can_steer_draft(index)
            && self.sessions[index].host_info.swarm.is_none()
            && self.live_queue_quick_reply(index)
    }

    pub(super) fn draft_delivery(&self, index: usize, alternate: bool) -> Delivery {
        Delivery::choice(
            self.draft_send_now(index, alternate),
            !alternate
                && self.settings.quick_reply_while_running
                && self.quick_reply_available(index),
        )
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
        let options = self.draft_delivery(index, false).menu(
            self.quick_reply_available(index),
            self.settings.send_with_enter,
        );
        let menu = col()
            .gap(px(2.))
            .children(options.into_iter().map(|(delivery, shortcut)| {
                let (id, glyph, name, hint) = match delivery {
                    Delivery::Steer => (
                        "send-now",
                        "ArrowUp02Icon",
                        t.tr("Send now", "立即发送"),
                        t.tr(
                            "Sends it into this turn straight away",
                            "立即插入当前这一轮",
                        ),
                    ),
                    Delivery::Queue => (
                        "send-queue",
                        "Clock01Icon",
                        t.tr("Queue it", "加入队列"),
                        t.tr("Sends when this turn ends", "本轮结束后发送"),
                    ),
                    Delivery::QuickReply => (
                        "send-quick-reply",
                        "FlashIcon",
                        t.tr("Quick reply", "先快速回复"),
                        t.tr(
                            "Replies briefly now, then the main task handles it next",
                            "先简短回复，主任务不打断并在下一步处理",
                        ),
                    ),
                };
                row()
                    .id(id)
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
                            if delivery == Delivery::QuickReply
                                && !this.quick_reply_available(index)
                            {
                                this.notice(
                                    t.tr(
                                        "Quick reply is no longer available.",
                                        "快速回复已不可用。",
                                    ),
                                    cx,
                                );
                            } else {
                                this.composer_submit_with(delivery, window, cx);
                            }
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
    fn quick_reply_keeps_the_alternate_queue_shortcut_and_a_separate_steer_action() {
        use Delivery::*;
        assert_eq!(
            QuickReply.menu(true, true),
            [(QuickReply, "Enter"), (Steer, ""), (Queue, "Ctrl+Enter")]
        );
        assert_eq!(
            Steer.menu(true, false),
            [
                (Steer, "Ctrl+Enter"),
                (QuickReply, ""),
                (Queue, "Ctrl+Shift+Enter")
            ]
        );
        assert_eq!(
            Queue.menu(true, true),
            [(Queue, "Enter"), (Steer, "Ctrl+Enter"), (QuickReply, "")]
        );
        assert_eq!(
            QuickReply.menu(false, true),
            [(Steer, "Enter"), (Queue, "Ctrl+Enter")]
        );
        assert_eq!(Delivery::choice(false, true), Queue);
        assert_eq!(Delivery::choice(true, true), QuickReply);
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
