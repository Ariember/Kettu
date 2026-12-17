//! Matches features/shell/sidebar-peek.ts. Peeking never changes the layout
//! columns, so the conversation stays anchored while the pointer is moving.
use crate::{Workbench, layout::BAND};
use gpui::{
    Animation, AnimationExt, AnyElement, BoxShadow, Context, Task, Window, div, prelude::*, px,
};
use std::time::Duration;

const OPEN: Duration = Duration::from_millis(120);
const LEAVE: Duration = Duration::from_millis(300);
const FADE: Duration = Duration::from_millis(160);

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Phase {
    #[default]
    Hidden,
    Opening,
    Visible,
    Closing,
}

#[derive(Default)]
pub(crate) struct Peek {
    phase: Phase,
    over_panel: bool,
    over_corner: bool,
    timer: Option<Task<()>>,
}

impl Peek {
    pub(crate) fn visible(&self) -> bool {
        matches!(self.phase, Phase::Visible | Phase::Closing)
    }

    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }
}

impl Workbench {
    pub(crate) fn can_peek(&self) -> bool {
        self.settings.hover_open_sidebar
            && self.layout.collapsed
            && !self.layout.narrow
            && (self.overlay.is_none()
                || self.sidebar.peek.visible()
                    && matches!(
                        self.overlay,
                        Some(
                            crate::actions::Overlay::Session(..)
                                | crate::actions::Overlay::Rename(_, false)
                        )
                    ))
            && self.onboarding.is_none()
    }

    pub(super) fn hover_sidebar_toggle(&mut self, over: bool, cx: &mut Context<Self>) {
        if !self.can_peek() {
            return;
        }
        let peek = &mut self.sidebar.peek;
        if !over {
            if peek.phase == Phase::Opening {
                peek.timer = None;
                peek.phase = Phase::Hidden;
            }
            return;
        }
        if peek.phase != Phase::Hidden {
            return;
        }
        peek.phase = Phase::Opening;
        peek.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(OPEN).await;
            let _ = this.update(cx, |this, cx| {
                if this.can_peek() && this.sidebar.peek.phase == Phase::Opening {
                    this.sidebar.peek.phase = Phase::Visible;
                    cx.notify();
                }
            });
        }));
    }

    pub(super) fn hover_sidebar_region(
        &mut self,
        corner: bool,
        over: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.can_peek() {
            return;
        }
        let peek = &mut self.sidebar.peek;
        if corner {
            peek.over_corner = over;
        } else {
            peek.over_panel = over;
        }
        if !peek.visible() {
            return;
        }
        if peek.over_panel || peek.over_corner {
            peek.timer = None;
            if peek.phase == Phase::Closing {
                peek.phase = Phase::Visible;
                cx.notify();
            }
            return;
        }
        peek.timer = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(LEAVE).await;
                match this.read_with(cx, |this, _| {
                    this.sidebar.popup.is_some() || this.overlay.is_some()
                }) {
                    Ok(true) => continue,
                    Ok(false) => break,
                    Err(_) => return,
                }
            }
            let Ok(animate) = this.update(cx, |this, cx| {
                let animate = !this.theme.reduce_motion;
                this.sidebar.peek.phase = if animate {
                    Phase::Closing
                } else {
                    Phase::Hidden
                };
                cx.notify();
                animate
            }) else {
                return;
            };
            if animate {
                cx.background_executor().timer(FADE).await;
                let _ = this.update(cx, |this, cx| {
                    this.sidebar.peek.phase = Phase::Hidden;
                    cx.notify();
                });
            }
        }));
    }

    pub(crate) fn floating_sidebar(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let closing = self.sidebar.peek.phase == Phase::Closing;
        let panel = div()
            .id("sidebar-peek")
            .absolute()
            .top(px(BAND))
            .left_0()
            .bottom_0()
            .occlude()
            .w(px(self.layout.sidebar))
            .rounded_r(px(16.))
            .overflow_hidden()
            .bg(t.c("bg-sidebar"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .shadow(vec![
                BoxShadow::new(
                    px(0.),
                    px(24.),
                    t.c("canvas-ink").opacity(if t.dark { 0.60 } else { 0.22 }),
                )
                .blur_radius(px(56.))
                .spread_radius(px(-16.)),
                BoxShadow::new(
                    px(0.),
                    px(1.),
                    t.c("canvas-ink").opacity(if t.dark { 0.40 } else { 0.05 }),
                )
                .blur_radius(px(2.)),
            ])
            .on_hover(cx.listener(|this, &over, _, cx| this.hover_sidebar_region(false, over, cx)))
            .child(self.render_sidebar(window, cx));
        if t.reduce_motion {
            return panel.into_any_element();
        }
        panel
            .with_animation(
                if closing {
                    "sidebar-leave"
                } else {
                    "sidebar-rise"
                },
                Animation::new(if closing {
                    FADE
                } else {
                    Duration::from_millis(200)
                })
                .with_easing(gpui::ease_out_quint()),
                move |el, delta| {
                    let opacity = if closing { 1. - delta } else { delta };
                    el.left(px(-8. * (1. - opacity))).opacity(opacity)
                },
            )
            .into_any_element()
    }
}
