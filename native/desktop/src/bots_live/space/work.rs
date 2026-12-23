//! Bridge exposing Bot Space delivery/task snapshots, pending memory proposals, and
//! targeted Work-tab loading/actions without scanning workspace files or full memory lists.

use gpui::{Context, Window};
use serde_json::json;

use super::model::{
    BotSpaceNeedsYouSummary, DeliveryInfo, HostTarget, MemoryProposal, PendingOp, RichBotRequest,
};
use crate::Workbench;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SpaceWorkDelivery {
    pub(crate) summary: String,
    pub(crate) pr_number: Option<u64>,
    pub(crate) outcome_kind: String,
    pub(crate) needs_choice: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SpaceWorkRequest {
    pub(crate) id: String,
    pub(crate) bot_id: String,
    pub(crate) title: String,
    pub(crate) status: String,
    pub(crate) source_kind: String,
    pub(crate) project_name: String,
    pub(crate) branch: Option<String>,
    pub(crate) workspace: bool,
    pub(crate) target_host_id: Option<String>,
    pub(crate) target_host_name: String,
    pub(crate) session_id: Option<String>,
    pub(crate) summary: Option<String>,
    pub(crate) waiting_title: Option<String>,
    pub(crate) error_kind: Option<String>,
    pub(crate) archived: bool,
    pub(crate) can_archive: bool,
    pub(crate) can_delete: bool,
    pub(crate) can_retry: bool,
    pub(crate) can_move_to_front: bool,
    pub(crate) can_move_host: bool,
    pub(crate) needs_cleanup_confirm: bool,
    pub(crate) has_undelivered_worktree: bool,
    pub(crate) delivery: Option<SpaceWorkDelivery>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SpaceWorkHostTarget {
    pub(crate) host_id: Option<String>,
    pub(crate) name: String,
    pub(crate) online: bool,
    pub(crate) self_host: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SpaceWorkMemoryProposal {
    pub(crate) session_id: String,
    pub(crate) entry_id: String,
    pub(crate) title: String,
    pub(crate) description: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SpaceWorkSnapshot {
    pub(crate) loaded: bool,
    pub(crate) busy: bool,
    pub(crate) error: Option<String>,
    pub(crate) needs_you: BotSpaceNeedsYouSummary,
    pub(crate) requests: Vec<SpaceWorkRequest>,
    pub(crate) targets: Vec<SpaceWorkHostTarget>,
    pub(crate) proposals: Vec<SpaceWorkMemoryProposal>,
}

fn project_delivery(d: &DeliveryInfo) -> SpaceWorkDelivery {
    SpaceWorkDelivery {
        summary: d.summary.clone(),
        pr_number: d.pr_number,
        outcome_kind: d.outcome_kind.clone(),
        needs_choice: d.needs_choice,
    }
}

fn project_request(r: &RichBotRequest) -> SpaceWorkRequest {
    SpaceWorkRequest {
        id: r.id.clone(),
        bot_id: r.bot_id.clone(),
        title: r.title.clone(),
        status: r.status.clone(),
        source_kind: r.source_kind.clone(),
        project_name: r.project_name.clone(),
        branch: r.branch.clone(),
        workspace: r.workspace,
        target_host_id: r.target_host_id.clone(),
        target_host_name: r.target_host_name.clone(),
        session_id: r.session_id.clone(),
        summary: r.summary.clone(),
        waiting_title: r.waiting_title.clone(),
        error_kind: r.error_kind.clone(),
        archived: r.archived,
        can_archive: r.can_archive,
        can_delete: r.can_delete,
        can_retry: r.can_retry,
        can_move_to_front: r.can_move_to_front,
        can_move_host: r.can_move_host,
        needs_cleanup_confirm: r.needs_cleanup_confirm,
        has_undelivered_worktree: r.has_undelivered_worktree,
        delivery: r.delivery.as_ref().map(project_delivery),
    }
}

fn project_target(t: &HostTarget) -> SpaceWorkHostTarget {
    SpaceWorkHostTarget {
        host_id: t.host_id.clone(),
        name: t.name.clone(),
        online: t.online,
        self_host: t.self_host,
    }
}

fn project_proposal(p: &MemoryProposal) -> SpaceWorkMemoryProposal {
    SpaceWorkMemoryProposal {
        session_id: p.session_id.clone(),
        entry_id: p.entry_id.clone(),
        title: p.title.clone(),
        description: p.description.clone(),
    }
}

pub(super) fn snapshot_for_bot(
    state: &super::model::State,
    bot_id: &str,
    needs_you: BotSpaceNeedsYouSummary,
) -> SpaceWorkSnapshot {
    if state.bot_id.as_deref() != Some(bot_id) {
        return SpaceWorkSnapshot::default();
    }
    let tasks = state.tasks.as_ref().filter(|snap| snap.bot_id == bot_id);
    SpaceWorkSnapshot {
        loaded: tasks.is_some(),
        busy: state.is_busy(),
        error: state.error.clone(),
        needs_you,
        requests: tasks
            .map(|snap| snap.requests.iter().map(project_request).collect())
            .unwrap_or_default(),
        targets: state
            .effective_targets()
            .iter()
            .map(project_target)
            .collect(),
        proposals: state.proposals.iter().map(project_proposal).collect(),
    }
}

impl Workbench {
    /// Lazily loads ONLY delivery/task metadata (`space.listTasks`) and pending memory proposals
    /// (`space.memoryProposals`) for `bot_id`, without triggering workspace file scans or full
    /// memory document reads. Safe to call on every Work-tab render/selection.
    pub(crate) fn ensure_bot_space_work_loaded(
        &mut self,
        bot_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || bot_id.trim().is_empty() {
            return;
        }
        if self.live_bots.space.bot_id.as_deref() != Some(bot_id) {
            self.live_bots.space.reset_for_bot(bot_id);
            if let Some(input) = self.live_bots.space.file_search_input.clone() {
                input.update(cx, |st, cx| st.set_value(String::new(), window, cx));
            }
            if let Some(input) = self.live_bots.space.memory_search_input.clone() {
                input.update(cx, |st, cx| st.set_value(String::new(), window, cx));
            }
            if let Some(input) = self.live_bots.space.handoff_input.clone() {
                input.update(cx, |st, cx| st.set_value(String::new(), window, cx));
            }
        }

        if self.live_bots.space.dirty_tasks
            && !self
                .live_bots
                .space
                .has_pending_op(|op| matches!(op, PendingOp::ListTasks { .. }))
        {
            self.live_bots.space.dirty_tasks = false;
            self.send_space_op(
                json!({ "action": "space.listTasks", "botId": bot_id }),
                PendingOp::ListTasks {
                    bot_id: bot_id.to_owned(),
                },
                cx,
            );
        }
        if self.live_bots.space.dirty_proposals
            && !self
                .live_bots
                .space
                .has_pending_op(|op| matches!(op, PendingOp::MemoryProposals { .. }))
        {
            self.live_bots.space.dirty_proposals = false;
            self.send_space_op(
                json!({ "action": "space.memoryProposals", "botId": bot_id }),
                PendingOp::MemoryProposals {
                    bot_id: bot_id.to_owned(),
                },
                cx,
            );
        }
    }

    /// Explicitly refreshes ONLY `space.listTasks` and `space.memoryProposals` for `bot_id`,
    /// deduplicated against already in-flight operations.
    pub(crate) fn refresh_bot_space_work(&mut self, bot_id: &str, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || bot_id.trim().is_empty() {
            return;
        }
        if self.live_bots.space.bot_id.as_deref() != Some(bot_id) {
            self.live_bots.space.reset_for_bot(bot_id);
        }
        self.live_bots.space.error = None;
        if !self
            .live_bots
            .space
            .has_pending_op(|op| matches!(op, PendingOp::ListTasks { .. }))
        {
            self.live_bots.space.dirty_tasks = false;
            self.send_space_op(
                json!({ "action": "space.listTasks", "botId": bot_id }),
                PendingOp::ListTasks {
                    bot_id: bot_id.to_owned(),
                },
                cx,
            );
        }
        if !self
            .live_bots
            .space
            .has_pending_op(|op| matches!(op, PendingOp::MemoryProposals { .. }))
        {
            self.live_bots.space.dirty_proposals = false;
            self.send_space_op(
                json!({ "action": "space.memoryProposals", "botId": bot_id }),
                PendingOp::MemoryProposals {
                    bot_id: bot_id.to_owned(),
                },
                cx,
            );
        }
    }

    /// Extracts the current Bot Space delivery/task/proposal snapshot for `bot_id`, reusing
    /// `bot_space_needs_you_summary` directly.
    pub(crate) fn bot_space_work_snapshot(&self, bot_id: &str) -> SpaceWorkSnapshot {
        let needs_you = self.bot_space_needs_you_summary(bot_id);
        snapshot_for_bot(&self.live_bots.space, bot_id, needs_you)
    }

    /// Approves or skips a pending Bot memory proposal via `bots_live::space`.
    pub(crate) fn answer_bot_space_memory_proposal(
        &mut self,
        bot_id: &str,
        session_id: String,
        entry_id: String,
        decision: &'static str,
        cx: &mut Context<Self>,
    ) {
        self.answer_memory_proposal(bot_id, session_id, entry_id, decision, cx);
    }

    /// Permanently deletes already-confirmed finished work records via `bots_live::space` so
    /// `receive_bot_space` updates the Space task list and displays the completion notice.
    pub(crate) fn delete_bot_space_requests_confirmed(
        &mut self,
        bot_id: String,
        ids: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        if ids.is_empty() {
            return;
        }
        self.send_space_op(
            json!({
                "action": "space.deleteRequests",
                "botId": bot_id,
                "requestIds": ids,
                "confirmed": true,
            }),
            PendingOp::DeleteRequests { bot_id },
            cx,
        );
    }

    /// Dismisses the current Bot Space error banner from the Work tab.
    pub(crate) fn clear_bot_space_work_error(&mut self, cx: &mut Context<Self>) {
        self.live_bots.space.error = None;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bots_live::space::model::{DeliveryCheck, DeliveryStep, State, TasksSnapshot};

    #[test]
    fn snapshot_for_bot_projects_deliveries_targets_and_proposals_without_cross_bot_leak() {
        let mut st = State::default();
        st.reset_for_bot("bot_a");
        st.proposals.push(MemoryProposal {
            session_id: "s_ext".into(),
            entry_id: "m_1".into(),
            title: "Use release branch".into(),
            description: "From Slack".into(),
        });
        st.tasks = Some(TasksSnapshot {
            bot_id: "bot_a".into(),
            requests: vec![RichBotRequest {
                id: "req_1".into(),
                bot_id: "bot_a".into(),
                title: "Ship patch".into(),
                status: "delivered".into(),
                source_kind: "main".into(),
                project_name: "Kettu".into(),
                branch: Some("bot/patch".into()),
                workspace: false,
                target_host_id: None,
                target_host_name: "This PC".into(),
                session_id: Some("s_1".into()),
                summary: Some("Done".into()),
                waiting_title: None,
                error_kind: None,
                archived: false,
                can_archive: false,
                can_delete: true,
                can_retry: false,
                can_move_to_front: false,
                can_move_host: false,
                needs_cleanup_confirm: true,
                has_undelivered_worktree: true,
                delivery: Some(DeliveryInfo {
                    summary: "1 file updated".into(),
                    checks: vec![DeliveryCheck {
                        name: "tests".into(),
                        ok: true,
                        count: Some(5),
                    }],
                    rule: None,
                    steps: vec![DeliveryStep {
                        kind: "pr".into(),
                        state: "done".into(),
                        pr: Some(42),
                        passed: None,
                        total: None,
                        into: None,
                    }],
                    base: Some("main".into()),
                    added: Some(10),
                    removed: Some(2),
                    files: Some(1),
                    held: false,
                    pr_number: Some(42),
                    outcome_kind: "choose".into(),
                    needs_choice: true,
                    can_hold: false,
                    can_continue: false,
                    stuck_step: None,
                    stuck_failed: false,
                }),
            }],
            handoffs: vec![],
            targets: vec![HostTarget {
                host_id: Some("h_2".into()),
                name: "Linux Box".into(),
                online: true,
                self_host: false,
            }],
            other_bots: vec![],
            busy_work: false,
        });

        let summary_a = st.needs_you_summary("bot_a");
        let snap_a = snapshot_for_bot(&st, "bot_a", summary_a);
        assert!(snap_a.loaded);
        assert_eq!(snap_a.needs_you.delivery_choices, 1);
        assert_eq!(snap_a.needs_you.memory_proposals, 1);
        assert_eq!(snap_a.needs_you.total, 2);
        assert_eq!(snap_a.requests.len(), 1);
        assert_eq!(
            snap_a.requests[0]
                .delivery
                .as_ref()
                .and_then(|d| d.pr_number),
            Some(42)
        );
        assert_eq!(snap_a.targets.len(), 1);
        assert_eq!(snap_a.proposals.len(), 1);

        let snap_other = snapshot_for_bot(&st, "bot_b", st.needs_you_summary("bot_b"));
        assert!(!snap_other.loaded);
        assert!(snap_other.requests.is_empty());
        assert!(snap_other.proposals.is_empty());
    }
}
