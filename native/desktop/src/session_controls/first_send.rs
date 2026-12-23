//! Standalone first-turn send & composer draft lifecycle adapter for `Workbench`.
//!
//! Designed so the coordinator can mount these narrow hooks into `composer.rs`,
//! `actions.rs`, and `host/live.rs` without conflicting edits to shared files:
//!
//! 1. New session screen entered / left (`actions.rs` / `pages`):
//!    - `self.on_new_session_entered(self.active, cx);`
//!    - `self.on_new_session_left(cx);`
//! 2. Composer text edited (`composer.rs` input on-change alongside `note_live_draft_edited`):
//!    - `self.on_composer_draft_changed(this.active, &text, cx);`
//! 3. First-turn `sessions.create` (`host/live.rs` or create dispatch):
//!    - `let claimed = self.claim_prepared_handle_for_first_send(id, worktree.is_some(), has_role, explicit_provider);`
//!    - After create settles: `self.settle_first_send_prepared(id, created_ok, claimed.as_deref(), cx);`
use gpui::Context;

use crate::Workbench;

use super::lifecycle::PreparedPhase;

impl Workbench {
    /// Marks New Session visible and immediately pre-warms a prepared session for `id`
    /// when a live agent + project/scratch target is ready.
    pub(crate) fn on_new_session_entered(&mut self, id: usize, cx: &mut Context<Self>) {
        self.session_controls.lifecycle.new_session_visible = true;
        if self.services_ready() {
            self.prepare_for_draft_row(id, false, cx);
        }
    }

    /// Marks New Session hidden and discards any unused prepared session so idle agent
    /// processes do not linger.
    pub(crate) fn on_new_session_left(&mut self, cx: &mut Context<Self>) {
        self.session_controls.lifecycle.new_session_visible = false;
        if matches!(
            self.session_controls.lifecycle.prepared,
            PreparedPhase::Ready(_) | PreparedPhase::Opening { .. }
        ) {
            self.discard_prepared_session(cx);
        }
    }

    /// Hook called whenever composer text changes on row `id`:
    /// - On draft rows: pre-warms `sessions.prepare` for the active agent + project.
    /// - On saved rows: triggers throttled `sessions.attachEarly` on empty -> non-empty
    ///   transitions while idle, tracks streaming-draft state when a turn is running,
    ///   and synchronizes `sessions.reportDrafts`.
    pub(crate) fn on_composer_draft_changed(
        &mut self,
        id: usize,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        self.note_session_draft_activity(id, text, cx);
    }

    /// Claims the active prepared session handle for a first-turn `sessions.create`
    /// without discarding it on the host. Mirrors upstream `actions.ts`: returns `None`
    /// when worktree, role, or an explicit provider override prevents adoption.
    pub(crate) fn claim_prepared_handle_for_first_send(
        &mut self,
        id: usize,
        has_worktree: bool,
        has_role: bool,
        explicit_provider: bool,
    ) -> Option<String> {
        if has_worktree || has_role || explicit_provider {
            return None;
        }
        let (agent_id, project_path) = self.draft_prepare_target(id)?;
        let matches = self
            .session_controls
            .lifecycle
            .prepared
            .matches_target(&agent_id, project_path.as_deref());
        if !matches {
            return None;
        }
        let prev = std::mem::take(&mut self.session_controls.lifecycle.prepared);
        match prev {
            PreparedPhase::Ready(prep) => Some(prep.prepared_handle),
            other => {
                self.session_controls.lifecycle.prepared = other;
                None
            }
        }
    }

    /// Reconciles prepared state after a first-turn `sessions.create` finishes or fails.
    /// If creation failed or did not adopt the claimed handle, triggers `sessions.discard`.
    pub(crate) fn settle_first_send_prepared(
        &mut self,
        id: usize,
        created_ok: bool,
        claimed_handle: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if !created_ok && claimed_handle.is_some() {
            self.discard_prepared_session(cx);
            return;
        }
        if let Some((agent_id, project_path)) = self.draft_prepare_target(id)
            && self
                .session_controls
                .lifecycle
                .prepared
                .matches_target(&agent_id, project_path.as_deref())
        {
            self.discard_prepared_session(cx);
        }
    }
}
