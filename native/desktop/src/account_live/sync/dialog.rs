use gpui::{Context, FocusHandle, Window};

use super::{Decision, SyncAction, Workbench};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::account_live) enum DialogKind {
    Gate,
    Conflicts,
    Reset,
    Transfer,
    Receive,
    Confirm,
    Restore,
}

pub(in crate::account_live) struct Dialog {
    pub(in crate::account_live) kind: DialogKind,
    pub(in crate::account_live) revision: u64,
    pub(in crate::account_live) selected: u32,
    pub(in crate::account_live) focus: FocusHandle,
    pub(in crate::account_live) comparison: super::super::comparison::Comparison,
    previous: Option<FocusHandle>,
}

pub(super) fn mask(count: usize) -> u32 {
    (1u32.checked_shl(count.min(32) as u32).unwrap_or(0)).wrapping_sub(1)
}

impl Workbench {
    pub(super) fn open_sync_prompt(
        &mut self,
        kind: DialogKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sync = &mut self.live_account.sync;
        let Some(snapshot) = sync.snapshot.as_ref() else {
            return;
        };
        let revision = snapshot.revision;
        let selected = if kind == DialogKind::Gate {
            mask(snapshot.workspace.as_ref().map_or(0, |s| s.approvals.len()))
        } else {
            0
        };
        let previous = match sync.dialog.take() {
            Some(parent) => parent.previous,
            None => window.focused(cx),
        };
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        sync.dialog = Some(Dialog {
            kind,
            revision,
            selected,
            focus,
            comparison: Default::default(),
            previous,
        });
    }

    pub(in crate::account_live) fn open_sync_review(
        &mut self,
        kind: DialogKind,
        revision: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_remote_workspace()
            || self.live_account.sync.is_busy()
            || self.live_account.sync.dialog.is_some()
        {
            return;
        }
        let Some(snapshot) = self
            .live_account
            .sync
            .snapshot()
            .filter(|s| s.revision == revision)
        else {
            return;
        };
        let allowed = match kind {
            DialogKind::Gate => snapshot
                .workspace
                .as_ref()
                .is_some_and(|s| !s.approvals.is_empty()),
            DialogKind::Transfer => snapshot.has_key && snapshot.relay_available,
            DialogKind::Receive => {
                !snapshot.has_key
                    || matches!(
                        snapshot.problem,
                        Some(super::SyncProblem::Key | super::SyncProblem::Generation)
                    )
            }
            DialogKind::Conflicts => {
                snapshot.backup_count.is_some()
                    || snapshot
                        .workspace
                        .as_ref()
                        .is_some_and(|s| !s.conflicts.is_empty())
            }
            _ => false,
        };
        if allowed {
            self.open_sync_prompt(kind, window, cx);
            cx.notify();
        }
    }

    pub(in crate::account_live) fn open_key_peers(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(revision) = self.live_account.sync.snapshot().map(|s| s.revision) else {
            return;
        };
        self.release_sync_prompt(window, cx);
        if self.live_account.sync.restore_open() {
            self.clean_restore_input(Some(window), cx);
            self.live_account.sync.restore_open = false;
        }
        self.open_sync_review(DialogKind::Receive, revision, window, cx)
    }

    pub(in crate::account_live) fn choose_gate_item(
        &mut self,
        revision: u64,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        let sync = &mut self.live_account.sync;
        if !sync.snapshot().is_some_and(|s| {
            s.revision == revision
                && s.workspace
                    .as_ref()
                    .is_some_and(|w| index < w.approvals.len())
        }) {
            return;
        }
        if let Some(dialog) = sync
            .dialog
            .as_mut()
            .filter(|d| d.kind == DialogKind::Gate && d.revision == revision)
        {
            dialog.selected ^= 1u32 << index;
            cx.notify();
        }
    }

    pub(in crate::account_live) fn resolve_gate_items(
        &mut self,
        revision: u64,
        choice: Decision,
        selected: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sync = &self.live_account.sync;
        let action = SyncAction::Gate(choice, selected);
        if !self.services_ready()
            || !sync.snapshot().is_some_and(|s| s.revision == revision)
            || !sync.dialog.as_ref().is_some_and(|d| {
                d.kind == DialogKind::Gate && d.revision == revision && d.selected == selected
            })
            || !sync.can_dispatch(action, self.live_sync_context())
        {
            return;
        }
        self.release_sync_prompt(window, cx);
        self.dispatch_sync_action(action, None, cx);
    }

    pub(in crate::account_live) fn request_vault_reset(
        &mut self,
        revision: u64,
        submit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reconcile_live_sync_context(Some(window), cx);
        let sync = &self.live_account.sync;
        let action = if submit {
            SyncAction::ResetVault
        } else {
            SyncAction::ResetReview
        };
        if !self.services_ready()
            || self.overlay != Some(crate::actions::Overlay::Settings)
            || self.settings.subpage != Some(crate::settings::SubPage::CloudSync)
            || !sync.snapshot().is_some_and(|s| s.revision == revision)
            || !sync.can_dispatch(action, self.live_sync_context())
        {
            return;
        }
        match &sync.dialog {
            Some(dialog)
                if submit && dialog.kind == DialogKind::Reset && dialog.revision == revision =>
            {
                self.release_sync_prompt(window, cx);
            }
            None if !submit => {}
            _ => return,
        }
        self.dispatch_sync_action(action, None, cx);
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn sync_starter_for_capture(&self) -> Option<(bool, bool, bool)> {
        match self.live_account.sync.confirm() {
            Some(super::SyncConfirm::EnableFresh(s)) => {
                Some((s.settings, s.client_prefs, s.themes))
            }
            _ => None,
        }
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn restoring_key_for_capture(&self, cx: &gpui::App) -> bool {
        let sync = &self.live_account.sync;
        sync.dialog
            .as_ref()
            .is_some_and(|d| d.kind == DialogKind::Restore)
            && sync.restore_open()
            && sync
                .restore_input()
                .is_some_and(|field| field.read(cx).presentation().is_masked())
    }

    pub(crate) fn sync_dialog_focus(&self) -> Option<&FocusHandle> {
        self.live_account.sync.dialog.as_ref().map(|d| &d.focus)
    }

    pub(crate) fn sync_dialog_composing(&self, cx: &gpui::App) -> bool {
        self.live_account
            .sync
            .restore_input
            .as_ref()
            .is_some_and(|input| input.read(cx).is_composing())
    }

    pub(super) fn release_sync_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dialog) = self.live_account.sync.dialog.take()
            && let Some(previous) = dialog.previous
        {
            previous.focus(window, cx);
        }
    }

    pub(crate) fn close_sync_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.live_account.sync.dialog.is_none() {
            return false;
        }
        if !self.sync_dialog_composing(cx) {
            self.dismiss_live_sync_confirm(window, cx);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selection_mask_includes_only_the_displayed_rows() {
        assert_eq!(mask(0), 0);
        assert_eq!(mask(3), 0b111);
        assert_eq!(mask(32), u32::MAX);
    }
}
