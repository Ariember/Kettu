use super::*;
use crate::settings::controls::danger_btn;

impl Workbench {
    pub(in crate::account_live) fn reset_vault_visible(&self) -> bool {
        self.live_sync_context().eligible_for_actions()
            && self.live_account.sync.snapshot().is_some_and(|s| s.has_key)
    }

    pub(super) fn reset_vault_group(&self, page: Div, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let sync = &self.live_account.sync;
        let Some(snapshot) = sync.snapshot() else {
            return page;
        };
        let revision = snapshot.revision;
        let enabled = self.services_ready()
            && sync.can_dispatch(SyncAction::ResetReview, self.live_sync_context());
        page.child(group_head(
            t,
            t.setting("sync.danger.group"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "reset-vault",
                    self.settings.row_state(),
                    true,
                    t.setting("sync.danger.resetName"),
                    Some(t.setting("sync.danger.resetDesc")),
                    danger_btn(
                        t,
                        "sync-reset-open",
                        t.setting("sync.danger.resetButton"),
                        false,
                        cx,
                        move |this, window, cx| {
                            if enabled {
                                this.request_vault_reset(revision, false, window, cx);
                            }
                        },
                    )
                    .when(!enabled, |button| {
                        button.tab_stop(false).opacity(0.45).cursor_default()
                    }),
                ))
                .children(action_error(t, sync, Target::Reset).map(|e| e.mx(px(16.)).mb(px(8.)))),
        )
    }
}
