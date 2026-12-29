use super::*;

impl Workbench {
    pub(super) fn archived_session_tray(
        &self,
        index: usize,
        width: f32,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let session = self.sessions.get(index)?;
        if self.live.is_none() || !session.archived || !session.can_open_thread() {
            return None;
        }
        let t = self.theme;
        let restoring = session.live.restoring();
        let sending = self.host.as_ref().is_some_and(|host| host.sending(index));
        let blocked = self.session_change_blocker(index);
        let enabled = !sending && blocked.is_none();
        let status = if session.live.auto_archived {
            t.tr(
                "Summary sent to Inbox, session archived",
                "总结已发到收件箱，会话已归档",
            )
        } else if width < 360. {
            t.tr("Session archived", "会话已归档")
        } else {
            t.tr(
                "This session is archived. Reply to restore it.",
                "此会话已归档，回复时自动恢复。",
            )
        };
        let label = if restoring {
            t.tr("Restoring…", "恢复中…")
        } else {
            t.tr("Restore", "恢复")
        };
        let restore = test_target(row(), "archived-session-restore")
            .id(("archived-session-restore", index))
            .role(Role::Button)
            .aria_label(label)
            .flex_shrink_0()
            .justify_center()
            .rounded(px(7.))
            .h(px(27.))
            .px(px(10.))
            .border_1()
            .border_color(t.c("border-default"))
            .text_color(t.c("shell-ink"))
            .text_size(px(12. * t.ui_scale()))
            .font_weight(FontWeight::MEDIUM)
            .when(!enabled, |el| el.opacity(0.55).cursor_default())
            .when_some(blocked.filter(|_| !restoring), |el, reason| {
                el.tooltip(move |window, cx| Tooltip::new(reason).build(window, cx))
            })
            .when(enabled, |el| {
                el.focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.restore_live_session(index, cx)),
                    )
            })
            .child(label);
        let error = session
            .live
            .restore_error(t)
            .filter(|_| !restoring && !sending);
        Some(
            test_target(col(), "archived-session-bar")
                .w_full()
                .flex_shrink_0()
                .gap(px(6.))
                .pt(px(10.))
                .pb(px(8.))
                .px(px(6.))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .child(
                    row()
                        .w_full()
                        .gap(px(10.))
                        .child(icon("Archive03Icon", 16., t.c("shell-muted")))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .text_color(t.c("shell-muted"))
                                .text_size(px(12.5 * t.ui_scale()))
                                .child(status),
                        )
                        .child(restore),
                )
                .when_some(error, |el, message| {
                    el.child(
                        div()
                            .w_full()
                            .text_color(t.c("danger"))
                            .text_size(px(12. * t.ui_scale()))
                            .child(message),
                    )
                }),
        )
    }
}
