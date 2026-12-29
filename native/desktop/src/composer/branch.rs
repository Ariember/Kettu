use super::*;
use gpui::{AnyElement, ClickEvent, KeyDownEvent};
use std::{cell::Cell, rc::Rc};

fn counts(ahead: usize, behind: usize) -> Option<String> {
    match (ahead, behind) {
        (0, 0) => None,
        (_, 0) => Some(format!("↑{ahead}")),
        (0, _) => Some(format!("↓{behind}")),
        _ => Some(format!("↑{ahead} ↓{behind}")),
    }
}

impl Workbench {
    pub(super) fn branch_counts(&self, index: usize) -> Option<String> {
        let session = self.sessions.get(index)?;
        if self.live.is_none() {
            return session.branch.then(|| "↑1".to_owned());
        }
        if !self
            .live_git
            .matches_target(index, session.workspace_folder()?)
        {
            return None;
        }
        let repo = self.live_git.active_repo_view()?;
        let tracking = repo.upstream?;
        counts(tracking.ahead, tracking.behind)
    }

    pub(super) fn branch_tray_trigger(
        &self,
        trigger: Stateful<Div>,
        focused: bool,
        cx: &Context<Self>,
    ) -> Div {
        let origin = Rc::new(Cell::new(Point::<Pixels>::default()));
        let painted = origin.clone();
        let pointer = origin.clone();
        div()
            .min_w_0()
            .on_children_prepainted(move |bounds, _, _| {
                if let Some(rect) = bounds.first() {
                    painted.set(rect.origin);
                    #[cfg(feature = "visual-tests")]
                    crate::visual_tests::record_target("composer-tray-branch", *rect);
                }
            })
            .child(trigger.when(focused, |button| {
                button
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        this.open_branch_tray_at(
                            pointer.get(),
                            event.position(),
                            event.modifiers().alt,
                            window,
                            cx,
                        );
                    }))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        let key = &event.keystroke;
                        if key.modifiers.alt && matches!(key.key.as_str(), "enter" | "space") {
                            cx.stop_propagation();
                            window.prevent_default();
                            this.open_branch_tray_at(origin.get(), origin.get(), true, window, cx);
                        }
                    }))
            }))
    }

    pub(crate) fn open_branch_tray(
        &mut self,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_branch_tray_at(
            event.position(),
            event.position(),
            event.modifiers().alt,
            window,
            cx,
        );
    }

    fn open_branch_tray_at(
        &mut self,
        origin: Point<Pixels>,
        clicked: Point<Pixels>,
        switch: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() {
            self.show_pane(Some(Pane::Git), cx);
            return;
        }
        self.composer.branch_position = origin;
        self.toggle_composer_menu(ComposerMenu::Branch, clicked, cx);
        if self.composer.open_menu == Some(ComposerMenu::Branch) {
            self.live_git.refresh_repositories();
            if switch {
                self.open_live_branch_switcher(window, cx);
            } else {
                self.close_live_branch_switcher();
                self.ensure_git_pane(window, cx);
            }
        }
    }

    pub(crate) fn branch_tray_popup(
        &mut self,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.composer.open_menu != Some(ComposerMenu::Branch) || self.overlay.is_some() {
            return None;
        }
        let pos = self.composer.branch_position;
        let body = self.render_live_branch_popover_with_close(
            (width - 24.).min(396.),
            (height - 48.).min(752.),
            |app, _, cx| {
                app.composer.open_menu = None;
                cx.notify();
            },
            window,
            cx,
        );
        let popup = div()
            .id("git-branch-card")
            .rounded(px(12.))
            .occlude()
            .shadow(popover_shadow(self.theme))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|app, ev: &MouseDownEvent, _, cx| {
                if app.composer.open_menu == Some(ComposerMenu::Branch) {
                    app.close_live_branch_switcher();
                    app.composer.dismissed_at = Some((ComposerMenu::Branch, ev.position));
                    app.composer.open_menu = None;
                    cx.notify();
                }
            }))
            .child(body);
        Some(
            anchored()
                .position(pos)
                .anchor(Anchor::BottomLeft)
                .offset(point(px(0.), px(-8.)))
                .snap_to_window_with_margin(px(8.))
                .child(popup)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::counts;
    #[test]
    fn branch_badge_follows_upstream_divergence() {
        assert_eq!(counts(0, 0), None);
        assert_eq!(counts(4, 0).as_deref(), Some("↑4"));
        assert_eq!(counts(0, 6).as_deref(), Some("↓6"));
        assert_eq!(counts(1, 2).as_deref(), Some("↑1 ↓2"));
    }
}
