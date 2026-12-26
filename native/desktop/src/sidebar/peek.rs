//! Matches features/shell/sidebar-peek.ts. Peeking never changes the layout
//! columns, so the conversation stays anchored while the pointer is moving.
use crate::Workbench;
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
    over_toggle: bool,
    /// Suppresses hover-to-peek right after collapsing the sidebar while the
    /// pointer is still over the toggle button, until the pointer leaves it.
    suppress_toggle_peek: bool,
    timer: Option<Task<()>>,
}

impl Peek {
    pub(crate) fn visible(&self) -> bool {
        matches!(self.phase, Phase::Visible | Phase::Closing)
    }

    pub(crate) fn suppresses_toggle(&self) -> bool {
        self.suppress_toggle_peek
    }

    /// Dismisses any active or pending peek without discarding toggle pointer
    /// tracking (which survives across unmounted/remounted corner toggles).
    pub(crate) fn clear(&mut self) {
        self.phase = Phase::Hidden;
        self.over_panel = false;
        self.over_corner = false;
        self.timer = None;
    }

    /// Called when collapsing the desktop sidebar. If the pointer triggered
    /// the collapse or is resting on the toggle, suppress hover-to-peek until
    /// the pointer moves off the toggle button.
    pub(crate) fn on_collapse(&mut self, pointer_on_toggle: bool) {
        let suppress = self.over_toggle || pointer_on_toggle;
        self.clear();
        self.over_toggle = suppress;
        self.suppress_toggle_peek = suppress;
    }

    /// Called when expanding the desktop sidebar.
    pub(crate) fn on_expand(&mut self) {
        self.clear();
        self.suppress_toggle_peek = false;
    }

    pub(crate) fn clear_toggle_suppression(&mut self) {
        self.over_toggle = false;
        self.suppress_toggle_peek = false;
    }

    /// Pure state transition for toggle hover events, returning true when a
    /// new open-delay timer should be armed.
    fn handle_toggle_hover(&mut self, over: bool, can_peek: bool) -> bool {
        self.over_toggle = over;
        if !over {
            self.suppress_toggle_peek = false;
            if self.phase == Phase::Opening {
                self.timer = None;
                self.phase = Phase::Hidden;
            }
            return false;
        }
        if self.suppress_toggle_peek || !can_peek || self.phase != Phase::Hidden {
            return false;
        }
        self.phase = Phase::Opening;
        true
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
        let can_peek = self.can_peek();
        if !self.sidebar.peek.handle_toggle_hover(over, can_peek) {
            return;
        }
        self.sidebar.peek.timer = Some(cx.spawn(async move |this, cx| {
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
        if corner && !over {
            self.sidebar.peek.over_toggle = false;
            self.sidebar.peek.suppress_toggle_peek = false;
        }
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
            .when_some(self.layout.sidebar_focus.as_ref(), |d, focus| {
                d.track_focus(focus).tab_stop(false)
            })
            .absolute()
            .top_0()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapsing_by_click_suppresses_remount_hover_until_pointer_leaves() {
        let mut peek = Peek::default();
        // Pointer moves onto toggle while sidebar is expanded.
        assert!(!peek.handle_toggle_hover(true, false));
        // User clicks toggle to collapse sidebar.
        peek.on_collapse(true);
        assert!(peek.suppresses_toggle());
        // Clear during animation or state sync must preserve suppression.
        peek.clear();
        assert!(peek.suppresses_toggle());
        // Remounted toggle button immediately reports hover(true) under cursor.
        assert!(!peek.handle_toggle_hover(true, true));
        assert!(!peek.visible());
        assert!(peek.phase == Phase::Hidden);
        // Moving pointer off toggle clears suppression.
        assert!(!peek.handle_toggle_hover(false, true));
        assert!(!peek.suppresses_toggle());
        // Re-entering toggle later arms hover-to-peek normally.
        assert!(peek.handle_toggle_hover(true, true));
        assert!(peek.phase == Phase::Opening);
    }

    #[test]
    fn keyboard_collapse_without_hover_allows_immediate_hover_peek() {
        let mut peek = Peek::default();
        peek.on_collapse(false);
        assert!(!peek.suppresses_toggle());
        assert!(peek.handle_toggle_hover(true, true));
        assert!(peek.phase == Phase::Opening);
    }

    #[test]
    fn pointer_leaving_corner_clears_suppression_even_without_toggle_hover_cycle() {
        let mut peek = Peek::default();
        peek.on_collapse(true);
        assert!(peek.suppresses_toggle());
        peek.clear_toggle_suppression();
        assert!(!peek.suppresses_toggle());
        assert!(peek.handle_toggle_hover(true, true));
    }
}
