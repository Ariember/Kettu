//! Live Overview inbox state, host service responses, and pure view-model helpers
//! for GPUI `--live` mode (`agentInbox.*`).
mod undo;

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{Context, Window};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::{OffsetDateTime, UtcOffset};

use crate::{Page, Workbench, ui::Theme};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum InboxKind {
    HandOff,
    DefaultChosen,
    Report,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum InboxRenderKind {
    Question,
    Pick,
    Approval,
    Decision,
    Report,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum InboxStatus {
    Open,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum InboxPreviewKind {
    Artifact,
    Image,
    Html,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InboxOption {
    pub(crate) id: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) summary: Option<String>,
    #[serde(default)]
    pub(crate) recommended: bool,
    #[serde(default)]
    pub(crate) pros: Vec<String>,
    #[serde(default)]
    pub(crate) cons: Vec<String>,
    #[serde(default)]
    pub(crate) preview_kind: Option<InboxPreviewKind>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InboxFact {
    pub(crate) label: String,
    pub(crate) value: String,
    #[serde(default)]
    pub(crate) mono: bool,
    pub(crate) url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InboxLink {
    pub(crate) label: String,
    pub(crate) url: String,
    #[serde(default)]
    pub(crate) subtitle: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InboxArtifact {
    pub(crate) id: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) kind: Option<String>,
    #[serde(default)]
    pub(crate) version: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(untagged)]
pub(crate) enum InboxAnswer {
    Action(InboxAnswerAction),
    Reply(InboxAnswerReply),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum InboxAnswerAction {
    Approve,
    Decline,
    Archive,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InboxAnswerReply {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) items: Vec<InboxDecisionAnswer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) option: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) text: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InboxDecisionAnswer {
    pub(crate) item_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) choice_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) text: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct InboxChoice {
    pub(crate) id: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) recommended: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct InboxAnswered {
    pub(crate) label: String,
    pub(crate) at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct InboxDecision {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) context: Option<String>,
    pub(crate) tag: Option<String>,
    pub(crate) choices: Vec<InboxChoice>,
    pub(crate) answered: Option<InboxAnswered>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct InboxPullRequest {
    pub(crate) repo: String,
    pub(crate) url: String,
    pub(crate) number: u64,
    pub(crate) state: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InboxFinished {
    pub(crate) steps: usize,
    pub(crate) duration_ms: i64,
    #[serde(default)]
    pub(crate) pull_requests: Vec<InboxPullRequest>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum SenderKind {
    Session,
    Routine,
    Bot,
    Task,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, Serialize)]
pub(crate) struct Sender {
    pub(crate) kind: SenderKind,
    pub(crate) id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct MessageDetails {
    pub(crate) sender: Option<Sender>,
    pub(crate) intro: Option<String>,
    pub(crate) items: Vec<InboxDecision>,
    pub(crate) finished: Option<InboxFinished>,
    pub(crate) times: Option<u64>,
    pub(crate) auto_archive_summary: bool,
    pub(crate) not_done: Option<String>,
    pub(crate) session_archived: Option<bool>,
    pub(crate) was_archived: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InboxDone {
    pub(crate) answer: InboxAnswer,
    pub(crate) at: i64,
    #[serde(default)]
    pub(crate) label: Option<String>,
    #[serde(default)]
    pub(crate) outcome: Option<String>,
    #[serde(default)]
    pub(crate) artifacts: Vec<InboxArtifact>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InboxItem {
    pub(crate) id: String,
    pub(crate) session_id: String,
    pub(crate) routine_id: Option<String>,
    #[serde(flatten)]
    pub(crate) details: MessageDetails,
    #[serde(default)]
    pub(crate) task_id: Option<String>,
    #[serde(default)]
    pub(crate) project_path: Option<String>,
    #[serde(default)]
    pub(crate) project_name: Option<String>,
    #[serde(default)]
    pub(crate) agent_id: Option<String>,
    #[serde(default)]
    pub(crate) agent_name: Option<String>,
    #[serde(default)]
    pub(crate) harness: Option<String>,
    #[serde(default)]
    pub(crate) bot_id: Option<String>,
    pub(crate) kind: InboxKind,
    pub(crate) render_kind: InboxRenderKind,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) context: Option<String>,
    #[serde(default)]
    pub(crate) task_title: String,
    pub(crate) created_at: i64,
    pub(crate) updated_at: i64,
    pub(crate) unread: bool,
    #[serde(default)]
    pub(crate) later_at: Option<i64>,
    pub(crate) status: InboxStatus,
    #[serde(default)]
    pub(crate) options: Vec<InboxOption>,
    #[serde(default)]
    pub(crate) facts: Vec<InboxFact>,
    #[serde(default)]
    pub(crate) suggestions: Vec<String>,
    #[serde(default)]
    pub(crate) link: Option<InboxLink>,
    #[serde(default)]
    pub(crate) artifacts: Vec<InboxArtifact>,
    #[serde(default)]
    pub(crate) done: Option<InboxDone>,
    #[serde(default)]
    pub(crate) auto_generated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MessageViewMode {
    Report,
    Approval,
    Question,
    Pick,
    Decision,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PrimaryActionKind {
    Archive,
    Approve,
    KeepDefault,
    Send,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PrimaryResolution {
    pub(crate) kind: PrimaryActionKind,
    pub(crate) answer: Option<InboxAnswer>,
}

impl InboxItem {
    pub(crate) fn is_deferred(&self, now_ms: i64) -> bool {
        self.status == InboxStatus::Open && self.later_at.is_some_and(|until| until > now_ms)
    }

    pub(crate) fn sender(&self) -> Sender {
        if let Some(sender) = &self.details.sender {
            return sender.clone();
        }
        let (kind, id) = if let Some(id) = &self.routine_id {
            (SenderKind::Routine, id)
        } else if let Some(id) = &self.task_id {
            (SenderKind::Task, id)
        } else if let Some(id) = &self.bot_id {
            (SenderKind::Bot, id)
        } else {
            (SenderKind::Session, &self.session_id)
        };
        Sender {
            kind,
            id: id.clone(),
        }
    }

    pub(crate) fn action_required(&self, now: i64) -> bool {
        self.status == InboxStatus::Open
            && !self.is_deferred(now)
            && (matches!(self.kind, InboxKind::HandOff | InboxKind::Failed)
                || self.details.items.iter().any(|sub| sub.answered.is_none()))
    }

    pub(crate) fn is_archived(&self) -> bool {
        self.status == InboxStatus::Done
            && self.done.as_ref().is_some_and(|done| {
                done.answer == InboxAnswer::Action(InboxAnswerAction::Archive)
                    && (done.label.as_deref() == Some("Archived")
                        || done.outcome.as_deref() == Some("Archived"))
            })
    }

    pub(crate) fn is_archivable_report(&self) -> bool {
        self.status == InboxStatus::Open
            && self.kind == InboxKind::Report
            && self.details.items.iter().all(|sub| sub.answered.is_some())
    }

    pub(crate) fn view_mode(&self) -> MessageViewMode {
        if !self.options.is_empty() {
            return if self.render_kind == InboxRenderKind::Pick {
                MessageViewMode::Pick
            } else {
                MessageViewMode::Decision
            };
        }
        if self.render_kind == InboxRenderKind::Report
            || (self.kind == InboxKind::Report && self.auto_generated)
        {
            return MessageViewMode::Report;
        }
        if self.render_kind == InboxRenderKind::Approval {
            return MessageViewMode::Approval;
        }
        if self.render_kind == InboxRenderKind::Question || self.kind == InboxKind::HandOff {
            return MessageViewMode::Question;
        }
        MessageViewMode::Decision
    }

    pub(crate) fn default_option_id(&self) -> Option<&str> {
        self.options
            .iter()
            .find(|opt| opt.recommended)
            .or_else(|| self.options.first())
            .map(|opt| opt.id.as_str())
    }

    pub(crate) fn effective_option_id<'a>(&'a self, drafted: Option<&'a str>) -> Option<&'a str> {
        if let Some(id) = drafted
            && self.options.iter().any(|opt| opt.id == id)
        {
            return Some(id);
        }
        self.default_option_id()
    }

    pub(crate) fn resolve_primary(
        &self,
        drafted_option: Option<&str>,
        drafted_text: &str,
    ) -> PrimaryResolution {
        let mode = self.view_mode();
        let text = drafted_text.trim();
        match mode {
            MessageViewMode::Report => {
                if !text.is_empty() {
                    PrimaryResolution {
                        kind: PrimaryActionKind::Send,
                        answer: Some(InboxAnswer::Reply(InboxAnswerReply {
                            items: vec![],
                            option: None,
                            text: Some(text.to_owned()),
                        })),
                    }
                } else {
                    PrimaryResolution {
                        kind: PrimaryActionKind::Archive,
                        answer: Some(InboxAnswer::Action(InboxAnswerAction::Archive)),
                    }
                }
            }
            MessageViewMode::Approval => {
                if !text.is_empty() {
                    PrimaryResolution {
                        kind: PrimaryActionKind::Send,
                        answer: Some(InboxAnswer::Reply(InboxAnswerReply {
                            items: vec![],
                            option: None,
                            text: Some(text.to_owned()),
                        })),
                    }
                } else {
                    PrimaryResolution {
                        kind: PrimaryActionKind::Approve,
                        answer: Some(InboxAnswer::Action(InboxAnswerAction::Approve)),
                    }
                }
            }
            MessageViewMode::Question => {
                if text.is_empty() {
                    PrimaryResolution {
                        kind: PrimaryActionKind::Send,
                        answer: None,
                    }
                } else {
                    PrimaryResolution {
                        kind: PrimaryActionKind::Send,
                        answer: Some(InboxAnswer::Reply(InboxAnswerReply {
                            items: vec![],
                            option: None,
                            text: Some(text.to_owned()),
                        })),
                    }
                }
            }
            MessageViewMode::Pick | MessageViewMode::Decision => {
                let option = self.effective_option_id(drafted_option);
                if option.is_none() && text.is_empty() {
                    return PrimaryResolution {
                        kind: PrimaryActionKind::Send,
                        answer: None,
                    };
                }
                let keeping_default = self.kind == InboxKind::DefaultChosen
                    && text.is_empty()
                    && option.is_some_and(|picked| {
                        self.options
                            .iter()
                            .any(|opt| opt.recommended && opt.id == picked)
                    });
                PrimaryResolution {
                    kind: if keeping_default {
                        PrimaryActionKind::KeepDefault
                    } else {
                        PrimaryActionKind::Send
                    },
                    answer: Some(InboxAnswer::Reply(InboxAnswerReply {
                        items: vec![],
                        option: option.map(str::to_owned),
                        text: (!text.is_empty()).then(|| text.to_owned()),
                    })),
                }
            }
        }
    }

    pub(crate) fn done_summary_label(&self, t: Theme) -> String {
        if let Some(done) = &self.done {
            if let Some(label) = done.label.as_deref().filter(|s| !s.trim().is_empty()) {
                return label.to_owned();
            }
            return match &done.answer {
                InboxAnswer::Action(InboxAnswerAction::Archive) => {
                    t.tr("Archived", "已归档").to_owned()
                }
                InboxAnswer::Action(InboxAnswerAction::Approve) => {
                    if self.kind == InboxKind::DefaultChosen {
                        t.tr("Kept default", "已保留默认").to_owned()
                    } else {
                        t.tr("Approved", "已批准").to_owned()
                    }
                }
                InboxAnswer::Action(InboxAnswerAction::Decline) => {
                    t.tr("Declined", "已拒绝").to_owned()
                }
                InboxAnswer::Reply(reply) => {
                    if let Some(opt_id) = reply.option.as_deref()
                        && let Some(opt) = self.options.iter().find(|o| o.id == opt_id)
                    {
                        return opt.title.clone();
                    }
                    reply
                        .text
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| t.tr("Replied", "已回复"))
                        .to_owned()
                }
            };
        }
        t.tr("Resolved", "已处理").to_owned()
    }

    pub(crate) fn done_note(&self) -> Option<&str> {
        let done = self.done.as_ref()?;
        match &done.answer {
            InboxAnswer::Reply(reply) => reply.text.as_deref().filter(|s| !s.trim().is_empty()),
            InboxAnswer::Action(_) => None,
        }
    }

    pub(crate) fn done_declined(&self) -> bool {
        self.done
            .as_ref()
            .is_some_and(|d| matches!(d.answer, InboxAnswer::Action(InboxAnswerAction::Decline)))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListResponse {
    revision: u64,
    items: Vec<InboxItem>,
    #[serde(default)]
    muted: BTreeSet<Sender>,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum SenderResponse {
    Mute {
        revision: u64,
        muted: BTreeSet<Sender>,
    },
    RemoveSender {
        revision: u64,
        removed_ids: Vec<String>,
        undo_until: i64,
    },
    RestoreSender {
        revision: u64,
        items: Vec<InboxItem>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SenderAction {
    Mute(bool),
    Remove,
    Restore,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ItemResponse {
    revision: u64,
    item: InboxItem,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CountResponse {
    revision: u64,
    count: usize,
}

#[derive(Deserialize)]
struct NoteResponse {
    id: String,
    queued: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PushChangedEvent {
    event: String,
    revision: u64,
    #[serde(default)]
    item: Option<InboxItem>,
    #[serde(default)]
    removed_id: Option<String>,
    #[serde(default)]
    all_read: bool,
    muted: Option<BTreeSet<Sender>>,
    #[serde(default)]
    invalid: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingList {
    id: usize,
    token: u32,
    manual: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ActionOp {
    Sender {
        sender: Sender,
        action: SenderAction,
    },
    Note {
        item_id: String,
    },
    Answer {
        item_id: String,
    },
    Later {
        item_id: String,
    },
    Reopen {
        item_id: String,
    },
    Archive {
        item_id: String,
    },
    MarkAllRead,
    ArchiveReports,
}

impl ActionOp {
    fn item_id(&self) -> Option<&str> {
        match self {
            Self::Answer { item_id }
            | Self::Note { item_id }
            | Self::Later { item_id }
            | Self::Reopen { item_id }
            | Self::Archive { item_id } => Some(item_id.as_str()),
            Self::Sender { .. } | Self::MarkAllRead | Self::ArchiveReports => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingAction {
    id: usize,
    token: u32,
    op: ActionOp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingMarkRead {
    id: usize,
    token: u32,
    item_id: String,
    unread: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum ReceiveOutcome {
    Ignored,
    Updated {
        reload: bool,
        cleared_draft_id: Option<String>,
        notice: Option<NoticeKind>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NoticeKind {
    Refreshed,
    Answered,
    Note(bool),
    Archived,
    Snoozed,
    Reopened,
    Muted(bool),
    Removed,
    Restored,
    MarkedAllRead(usize),
    ArchivedReports(usize),
    StaleItem,
    ActionFailed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum TaskNavigation {
    Task(String),
    FallbackSession(String),
    Stale,
}

#[derive(Default)]
pub(crate) struct State {
    items: BTreeMap<String, InboxItem>,
    muted: BTreeSet<Sender>,
    pub(crate) removed_sender: Option<(Sender, i64)>,
    next_cursor: Option<String>,
    page_ids: BTreeSet<String>,
    queued_reads: VecDeque<(String, bool)>,
    queued_changes: VecDeque<undo::Pending>,
    committing: Option<String>,
    revision: u64,
    loaded: bool,
    dirty: bool,
    list_in_flight: Option<PendingList>,
    action_in_flight: Option<PendingAction>,
    mark_read_in_flight: Option<PendingMarkRead>,
    error: Option<String>,
    /// Selected option id per open inbox item (falls back to recommended/first option).
    draft_options: BTreeMap<String, String>,
    /// Recently reopened item id waiting for the Overview page to focus/select it.
    pub(crate) focus_item_id: Option<String>,
    /// Item ids whose reply input draft should be cleared on the next Overview render.
    pub(crate) cleared_draft_ids: Vec<String>,
}

impl State {
    pub(crate) fn visible_items(&self) -> impl Iterator<Item = &InboxItem> {
        self.items.values().filter(|item| !item.is_archived())
    }

    // The reader and sidebar must agree on which message IDs can be opened,
    // including the interval between an optimistic answer and its host acknowledgement.
    pub(crate) fn visible_in_overview(
        &self,
        item: &InboxItem,
        session_archived: bool,
        session_task: Option<&str>,
        archived_tasks: &HashSet<&str>,
    ) -> bool {
        !self.pending_resolution(item)
            && (!session_archived || item.details.auto_archive_summary)
            && !item
                .task_id
                .as_deref()
                .or(session_task)
                .is_some_and(|id| archived_tasks.contains(id))
    }

    pub(crate) fn is_muted(&self, sender: &Sender) -> bool {
        self.muted.contains(sender)
    }

    pub(crate) fn loaded(&self) -> bool {
        self.loaded
    }

    pub(crate) fn loading(&self) -> bool {
        self.list_in_flight.is_some()
    }

    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub(crate) fn busy_item(&self, item_id: &str) -> bool {
        self.action_in_flight
            .as_ref()
            .and_then(|pending| pending.op.item_id())
            == Some(item_id)
            || self.has_pending_change(item_id)
    }

    pub(crate) fn bulk_busy(&self) -> bool {
        self.action_in_flight.is_some()
    }

    pub(crate) fn mark_read_busy(&self, item_id: &str) -> bool {
        self.mark_read_in_flight
            .as_ref()
            .is_some_and(|pending| pending.item_id == item_id)
            || self.queued_reads.iter().any(|(id, _)| id == item_id)
    }

    pub(crate) fn item(&self, id: &str) -> Option<&InboxItem> {
        self.items.get(id)
    }

    pub(crate) fn drafted_option(&self, id: &str) -> Option<&str> {
        self.draft_options.get(id).map(String::as_str)
    }

    pub(crate) fn set_draft_option(&mut self, item_id: String, option_id: String) {
        self.draft_options.insert(item_id, option_id);
    }

    pub(crate) fn clear_error(&mut self) {
        self.error = None;
    }

    pub(crate) fn open_items(&self, now_ms: i64) -> Vec<&InboxItem> {
        let mut open: Vec<&InboxItem> = self
            .items
            .values()
            .filter(|item| item.status == InboxStatus::Open)
            .collect();
        open.sort_by(|a, b| {
            let a_def = a.is_deferred(now_ms);
            let b_def = b.is_deferred(now_ms);
            a_def.cmp(&b_def).then_with(|| {
                if a_def {
                    a.later_at
                        .unwrap_or(0)
                        .cmp(&b.later_at.unwrap_or(0))
                        .then_with(|| a.updated_at.cmp(&b.updated_at))
                        .then_with(|| a.id.cmp(&b.id))
                } else {
                    b.created_at
                        .cmp(&a.created_at)
                        .then_with(|| b.updated_at.cmp(&a.updated_at))
                        .then_with(|| b.id.cmp(&a.id))
                }
            })
        });
        open
    }

    pub(crate) fn done_items(&self) -> Vec<&InboxItem> {
        let mut done: Vec<&InboxItem> = self
            .items
            .values()
            .filter(|item| item.status == InboxStatus::Done)
            .collect();
        done.sort_by(|a, b| {
            let a_at = a.done.as_ref().map_or(a.updated_at, |d| d.at);
            let b_at = b.done.as_ref().map_or(b.updated_at, |d| d.at);
            b_at.cmp(&a_at)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| b.id.cmp(&a.id))
        });
        done
    }

    pub(crate) fn unread_open_count(&self) -> usize {
        self.items
            .values()
            .filter(|item| item.status == InboxStatus::Open && item.unread)
            .count()
    }

    pub(crate) fn archivable_reports_count(&self) -> usize {
        self.items
            .values()
            .filter(|item| item.is_archivable_report())
            .count()
    }

    fn resolve_task_navigation(&self, task_id: &str, session_id: &str) -> TaskNavigation {
        let trimmed_task = task_id.trim();
        let trimmed_session = session_id.trim();
        if trimmed_task.is_empty() {
            return if trimmed_session.is_empty() {
                TaskNavigation::Stale
            } else {
                TaskNavigation::FallbackSession(trimmed_session.to_owned())
            };
        }
        let matches_current = self.items.values().any(|item| {
            item.task_id.as_deref().map(str::trim) == Some(trimmed_task)
                && (trimmed_session.is_empty() || item.session_id == trimmed_session)
        });
        if matches_current {
            TaskNavigation::Task(trimmed_task.to_owned())
        } else {
            TaskNavigation::Stale
        }
    }

    fn needs_initial_load(&self) -> bool {
        self.list_in_flight.is_none() && ((!self.loaded && self.error.is_none()) || self.dirty)
    }

    // A push or action can replace an item before its snapshot page arrives.
    fn upsert_item(&mut self, item: InboxItem) {
        if self.next_cursor.is_some() {
            self.page_ids.insert(item.id.clone());
        }
        self.items.insert(item.id.clone(), item);
    }

    fn prune_stale_drafts(&mut self) {
        self.draft_options.retain(|item_id, opt_id| {
            self.items.get(item_id).is_some_and(|item| {
                item.status == InboxStatus::Open && item.options.iter().any(|o| &o.id == opt_id)
            })
        });
    }

    fn apply_response(
        &mut self,
        id: usize,
        token: u32,
        active_row: usize,
        result: Result<Value, String>,
    ) -> ReceiveOutcome {
        if token == 0 {
            if id != 0
                || (!self.loaded && self.list_in_flight.is_none() && self.next_cursor.is_none())
            {
                return ReceiveOutcome::Ignored;
            }
            let Ok(value) = result else {
                return ReceiveOutcome::Ignored;
            };
            let Ok(push) = serde_json::from_value::<PushChangedEvent>(value) else {
                return ReceiveOutcome::Ignored;
            };
            if push.event != "changed" || push.revision <= self.revision {
                return ReceiveOutcome::Ignored;
            }
            self.revision = push.revision;
            if push.invalid {
                self.error = Some("invalid_response".to_owned());
            } else if let Some(muted) = push.muted {
                self.muted = muted;
            } else if push.all_read {
                for item in self.items.values_mut() {
                    item.unread = false;
                }
            } else if let Some(removed_id) = push.removed_id {
                self.items.remove(&removed_id);
                self.draft_options.remove(&removed_id);
            } else if let Some(item) = push.item {
                if item.status == InboxStatus::Done {
                    self.draft_options.remove(&item.id);
                }
                self.upsert_item(item);
                self.prune_stale_drafts();
            } else {
                return ReceiveOutcome::Ignored;
            }
            return ReceiveOutcome::Updated {
                reload: false,
                cleared_draft_id: None,
                notice: None,
            };
        }

        if let Some(pending) = self
            .list_in_flight
            .take_if(|p| p.token == token && p.id == id)
        {
            if id != active_row {
                self.dirty = true;
                return ReceiveOutcome::Updated {
                    reload: true,
                    cleared_draft_id: None,
                    notice: None,
                };
            }
            return match result {
                Ok(value) => match serde_json::from_value::<ListResponse>(value) {
                    Ok(resp) => {
                        if resp.revision >= self.revision {
                            self.revision = resp.revision;
                            self.next_cursor = resp.next_cursor;
                            self.muted = resp.muted;
                            for item in resp.items {
                                self.page_ids.insert(item.id.clone());
                                self.items.insert(item.id.clone(), item);
                            }
                            if self.next_cursor.is_none() {
                                self.items.retain(|id, _| self.page_ids.contains(id));
                                self.page_ids.clear();
                                self.prune_stale_drafts();
                            }
                        }
                        self.loaded = self.next_cursor.is_none();
                        self.dirty = false;
                        self.error = None;
                        ReceiveOutcome::Updated {
                            reload: false,
                            cleared_draft_id: None,
                            notice: (pending.manual && self.loaded)
                                .then_some(NoticeKind::Refreshed),
                        }
                    }
                    Err(_) => {
                        self.error = Some("invalid_response".to_owned());
                        ReceiveOutcome::Updated {
                            reload: false,
                            cleared_draft_id: None,
                            notice: None,
                        }
                    }
                },
                Err(code) => {
                    self.error = Some(code);
                    ReceiveOutcome::Updated {
                        reload: false,
                        cleared_draft_id: None,
                        notice: None,
                    }
                }
            };
        }

        if let Some(pending) = self
            .mark_read_in_flight
            .take_if(|p| p.token == token && p.id == id)
        {
            if id != active_row {
                self.dirty = true;
                return ReceiveOutcome::Updated {
                    reload: true,
                    cleared_draft_id: None,
                    notice: None,
                };
            }
            return match result {
                Ok(value) => match serde_json::from_value::<ItemResponse>(value) {
                    Ok(resp) if resp.item.id == pending.item_id => {
                        if resp.revision >= self.revision {
                            self.revision = resp.revision;
                            self.upsert_item(resp.item);
                        }
                        self.error = None;
                        ReceiveOutcome::Updated {
                            reload: false,
                            cleared_draft_id: None,
                            notice: None,
                        }
                    }
                    _ => {
                        self.error = Some("invalid_response".to_owned());
                        ReceiveOutcome::Updated {
                            reload: false,
                            cleared_draft_id: None,
                            notice: None,
                        }
                    }
                },
                Err(code) => {
                    let stale = is_stale_error(&code);
                    if stale {
                        self.dirty = true;
                    } else {
                        self.error = Some(code);
                    }
                    ReceiveOutcome::Updated {
                        reload: stale,
                        cleared_draft_id: None,
                        notice: stale.then_some(NoticeKind::StaleItem),
                    }
                }
            };
        }

        let Some(pending) = self
            .action_in_flight
            .take_if(|p| p.token == token && p.id == id)
        else {
            return ReceiveOutcome::Ignored;
        };
        self.committing = None;

        if id != active_row {
            // Never replay a write after switching rows; sync the real state instead.
            self.dirty = true;
            return ReceiveOutcome::Updated {
                reload: true,
                cleared_draft_id: None,
                notice: None,
            };
        }

        match (pending.op, result) {
            (ActionOp::Note { item_id }, Ok(value)) => {
                if let Ok(resp) = serde_json::from_value::<NoteResponse>(value)
                    && resp.id == item_id
                {
                    self.error = None;
                    ReceiveOutcome::Updated {
                        reload: false,
                        cleared_draft_id: Some(item_id),
                        notice: Some(NoticeKind::Note(resp.queued)),
                    }
                } else {
                    self.error = Some("invalid_response".to_owned());
                    ReceiveOutcome::Updated {
                        reload: false,
                        cleared_draft_id: None,
                        notice: Some(NoticeKind::ActionFailed),
                    }
                }
            }
            (ActionOp::Sender { sender, action }, Ok(value)) => {
                let notice = match (action, serde_json::from_value::<SenderResponse>(value)) {
                    (SenderAction::Mute(on), Ok(SenderResponse::Mute { revision, muted }))
                        if muted.contains(&sender) == on =>
                    {
                        if revision >= self.revision {
                            self.revision = revision;
                            self.muted = muted;
                        }
                        NoticeKind::Muted(on)
                    }
                    (
                        SenderAction::Remove,
                        Ok(SenderResponse::RemoveSender {
                            revision,
                            removed_ids,
                            undo_until,
                        }),
                    ) if removed_ids
                        .iter()
                        .all(|id| self.item(id).is_none_or(|i| i.sender() == sender)) =>
                    {
                        if revision >= self.revision {
                            self.revision = revision;
                            for id in removed_ids {
                                self.items.remove(&id);
                                self.draft_options.remove(&id);
                            }
                        }
                        self.removed_sender = Some((sender, undo_until));
                        NoticeKind::Removed
                    }
                    (
                        SenderAction::Restore,
                        Ok(SenderResponse::RestoreSender { revision, items }),
                    ) if items.iter().all(|i| i.sender() == sender) => {
                        if revision >= self.revision {
                            self.revision = revision;
                            for item in items {
                                self.upsert_item(item);
                            }
                        }
                        self.removed_sender = None;
                        NoticeKind::Restored
                    }
                    _ => {
                        self.error = Some("invalid_response".to_owned());
                        return ReceiveOutcome::Updated {
                            reload: false,
                            cleared_draft_id: None,
                            notice: Some(NoticeKind::ActionFailed),
                        };
                    }
                };
                self.error = None;
                ReceiveOutcome::Updated {
                    reload: false,
                    cleared_draft_id: None,
                    notice: Some(notice),
                }
            }
            (ActionOp::MarkAllRead, Ok(value)) => {
                match serde_json::from_value::<CountResponse>(value) {
                    Ok(resp) => {
                        if resp.revision >= self.revision {
                            self.revision = resp.revision;
                            for item in self.items.values_mut() {
                                item.unread = false;
                            }
                        }
                        self.error = None;
                        ReceiveOutcome::Updated {
                            reload: false,
                            cleared_draft_id: None,
                            notice: Some(NoticeKind::MarkedAllRead(resp.count)),
                        }
                    }
                    Err(_) => {
                        self.error = Some("invalid_response".to_owned());
                        ReceiveOutcome::Updated {
                            reload: false,
                            cleared_draft_id: None,
                            notice: Some(NoticeKind::ActionFailed),
                        }
                    }
                }
            }
            (ActionOp::ArchiveReports, Ok(value)) => {
                match serde_json::from_value::<CountResponse>(value) {
                    Ok(resp) => {
                        if resp.revision >= self.revision {
                            self.revision = resp.revision;
                        }
                        self.error = None;
                        let reload = resp.count > 0;
                        if reload {
                            self.dirty = true;
                        }
                        ReceiveOutcome::Updated {
                            reload,
                            cleared_draft_id: None,
                            notice: Some(NoticeKind::ArchivedReports(resp.count)),
                        }
                    }
                    Err(_) => {
                        self.error = Some("invalid_response".to_owned());
                        ReceiveOutcome::Updated {
                            reload: false,
                            cleared_draft_id: None,
                            notice: Some(NoticeKind::ActionFailed),
                        }
                    }
                }
            }
            (op, Ok(value)) => match serde_json::from_value::<ItemResponse>(value) {
                Ok(resp) if op.item_id() == Some(resp.item.id.as_str()) => {
                    let item_id = resp.item.id.clone();
                    if resp.revision >= self.revision {
                        self.revision = resp.revision;
                        self.upsert_item(resp.item);
                    }
                    self.error = None;
                    let (cleared_draft_id, notice) = match op {
                        ActionOp::Answer { .. } => {
                            self.draft_options.remove(&item_id);
                            (Some(item_id), Some(NoticeKind::Answered))
                        }
                        ActionOp::Archive { .. } => {
                            self.draft_options.remove(&item_id);
                            (Some(item_id), Some(NoticeKind::Archived))
                        }
                        ActionOp::Later { .. } => (None, Some(NoticeKind::Snoozed)),
                        ActionOp::Reopen { .. } => {
                            self.draft_options.remove(&item_id);
                            self.focus_item_id = Some(item_id.clone());
                            (Some(item_id), Some(NoticeKind::Reopened))
                        }
                        ActionOp::Sender { .. }
                        | ActionOp::Note { .. }
                        | ActionOp::MarkAllRead
                        | ActionOp::ArchiveReports => (None, None),
                    };
                    self.prune_stale_drafts();
                    ReceiveOutcome::Updated {
                        reload: false,
                        cleared_draft_id,
                        notice,
                    }
                }
                _ => {
                    self.error = Some("invalid_response".to_owned());
                    ReceiveOutcome::Updated {
                        reload: false,
                        cleared_draft_id: None,
                        notice: Some(NoticeKind::ActionFailed),
                    }
                }
            },
            (_, Err(code)) => {
                let stale = is_stale_error(&code);
                self.error = Some(code);
                if stale {
                    self.dirty = true;
                }
                ReceiveOutcome::Updated {
                    reload: stale,
                    cleared_draft_id: None,
                    notice: Some(if stale {
                        NoticeKind::StaleItem
                    } else {
                        NoticeKind::ActionFailed
                    }),
                }
            }
        }
    }
}

fn is_stale_error(code: &str) -> bool {
    matches!(
        code,
        "permission_already_answered" | "permission_option_missing" | "conflict" | "not_found"
    )
}

pub(crate) fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(i64::MAX as u128) as i64)
}

pub(crate) fn format_inbox_timestamp(ms: i64, zh: bool) -> String {
    let Ok(utc) = OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000) else {
        return String::new();
    };
    let local = UtcOffset::current_local_offset()
        .map(|offset| utc.to_offset(offset))
        .unwrap_or(utc);
    let now = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
    if local.date() == now.date() {
        format!("{:02}:{:02}", local.hour(), local.minute())
    } else if zh {
        format!(
            "{}月{}日 {:02}:{:02}",
            local.month() as u8,
            local.day(),
            local.hour(),
            local.minute()
        )
    } else {
        format!(
            "{:02}-{:02} {:02}:{:02}",
            local.month() as u8,
            local.day(),
            local.hour(),
            local.minute()
        )
    }
}

pub(crate) fn error_label(code: &str, t: Theme) -> &'static str {
    match code {
        "permission_already_answered" => t.tr(
            "This inbox item was already answered. Synced with latest state.",
            "该收件条目已被作答，已重新同步最新状态。",
        ),
        "permission_option_missing" => t.tr(
            "Selected option is no longer available on this item.",
            "所选方案在该条目上已失效，请刷新后重试。",
        ),
        "conflict" => t.tr(
            "This inbox item changed on the host. Refreshed to latest state.",
            "该收件条目已在主机端更新，已刷新最新状态。",
        ),
        "not_found" => t.tr("This inbox item no longer exists.", "该收件条目已不存在。"),
        "session_busy" => t.tr(
            "The backing session is currently busy. Try again shortly.",
            "所属会话当前正忙，请稍后再试。",
        ),
        "auth_required" => t.tr(
            "Agent sign-in is required before delivering a follow-up.",
            "需要先完成智能体登录，才能发送后续回复。",
        ),
        "agent_unavailable" => t.tr(
            "The backing agent is unavailable on this computer.",
            "该条目所属智能体在当前电脑上不可用。",
        ),
        "operation_restricted" => t.tr(
            "This inbox operation is not permitted.",
            "当前不允许执行此收件箱操作。",
        ),
        "invalid_request" => t.tr(
            "The inbox request was rejected as invalid.",
            "收件箱请求参数无效。",
        ),
        _ => t.tr(
            "Couldn’t sync the inbox with the local host. Try again.",
            "未能与本机主机同步收件箱，请重试。",
        ),
    }
}

impl Workbench {
    pub(crate) fn ensure_live_inbox_loaded(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || !self.live_inbox.needs_initial_load() {
            return;
        }
        self.request_live_inbox_list(false, cx);
    }

    pub(crate) fn refresh_live_inbox(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            self.notice(
                self.theme.tr(
                    "Local host is disconnected. Cannot refresh inbox.",
                    "本机主机已断开，无法刷新收件箱。",
                ),
                cx,
            );
            return;
        }
        self.live_inbox.error = None;
        self.request_live_inbox_list(true, cx);
    }

    fn request_live_inbox_list(&mut self, manual: bool, cx: &mut Context<Self>) {
        self.live_inbox.next_cursor = None;
        self.live_inbox.page_ids.clear();
        self.request_live_inbox_page(manual, cx);
    }

    fn request_live_inbox_page(&mut self, manual: bool, cx: &mut Context<Self>) {
        let id = self.active;
        let mut payload = json!({ "action": "list", "status": "all" });
        if let Some(cursor) = &self.live_inbox.next_cursor {
            payload["cursor"] = json!(cursor);
        }
        if let Some(token) = self.send_service("inbox", id, payload, cx) {
            self.live_inbox.list_in_flight = Some(PendingList { id, token, manual });
            self.live_inbox.dirty = false;
        } else {
            self.live_inbox.dirty = false;
            self.live_inbox.error = Some("request_failed".to_owned());
        }
        cx.notify();
    }

    pub(crate) fn answer_live_inbox(
        &mut self,
        item_id: String,
        answer: InboxAnswer,
        cx: &mut Context<Self>,
    ) {
        if self.live_inbox.has_pending_change(&item_id) || !self.services_ready() {
            return;
        }
        if self.inbox_undo_enabled()
            && let Some(item) = self
                .live_inbox
                .item(&item_id)
                .filter(|item| item.action_required(now_millis()))
        {
            self.queue_inbox_change(item.clone(), undo::Change::Answer(answer), cx);
        } else {
            self.send_inbox_answer(item_id, answer, cx);
        }
    }

    fn send_inbox_answer(&mut self, item_id: String, answer: InboxAnswer, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_inbox.bulk_busy() {
            return;
        }
        let Some(item) = self.live_inbox.item(&item_id) else {
            return;
        };
        if item.status != InboxStatus::Open {
            self.notice(error_label("permission_already_answered", self.theme), cx);
            self.request_live_inbox_list(false, cx);
            return;
        }
        let expected_updated_at = item.updated_at;
        let done = item.kind == InboxKind::HandOff
            && item.view_mode() == MessageViewMode::Question
            && item.details.items.is_empty()
            && answer == InboxAnswer::Action(InboxAnswerAction::Approve);
        let id = self.active;
        let mut payload = json!({
            "action": "answer",
            "id": item_id,
            "answer": answer,
            "expectedUpdatedAt": expected_updated_at,
        });
        if done {
            payload["label"] = json!(self.theme.tr("Done", "完成"));
        }
        if let Some(token) = self.send_service("inbox", id, payload, cx) {
            self.live_inbox.error = None;
            self.live_inbox.action_in_flight = Some(PendingAction {
                id,
                token,
                op: ActionOp::Answer { item_id },
            });
            cx.notify();
        } else {
            self.notice(error_label("request_failed", self.theme), cx);
        }
    }

    pub(crate) fn send_completed_inbox_note(
        &mut self,
        item_id: String,
        text: String,
        unarchive: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_inbox.bulk_busy()
            || !self
                .live_inbox
                .item(&item_id)
                .is_some_and(|i| i.status == InboxStatus::Done && !i.is_archived())
        {
            return;
        }
        if text.trim().is_empty() {
            self.notice(
                self.theme
                    .tr("Write a reply before sending.", "发送前请先输入回复内容。"),
                cx,
            );
            return;
        }
        let id = self.active;
        let payload = json!({"action":"note","id":item_id,"text":text,"unarchive":unarchive});
        if let Some(token) = self.send_service("inbox", id, payload, cx) {
            self.live_inbox.action_in_flight = Some(PendingAction {
                id,
                token,
                op: ActionOp::Note { item_id },
            });
            self.live_inbox.error = None;
            cx.notify();
        } else {
            self.notice(error_label("request_failed", self.theme), cx);
        }
    }

    pub(crate) fn mark_live_inbox_read(
        &mut self,
        item_id: String,
        unread: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        if self.live_inbox.mark_read_in_flight.is_some() {
            let queue = &mut self.live_inbox.queued_reads;
            if let Some((_, flag)) = queue.iter_mut().find(|(key, _)| key == &item_id) {
                *flag = unread;
            } else {
                queue.push_back((item_id, unread));
            }
            return;
        }
        let Some(item) = self.live_inbox.item(&item_id) else {
            return;
        };
        if item.unread == unread {
            return;
        }
        let id = self.active;
        let payload = json!({
            "action": "markRead",
            "id": item_id,
            "unread": unread,
        });
        if let Some(token) = self.send_service("inbox", id, payload, cx) {
            self.live_inbox.mark_read_in_flight = Some(PendingMarkRead {
                id,
                token,
                item_id,
                unread,
            });
            cx.notify();
        } else {
            self.live_inbox.error = Some("request_failed".to_owned());
            self.live_inbox.queued_reads.clear();
        }
    }

    pub(crate) fn update_inbox_sender(
        &mut self,
        sender: Sender,
        action: SenderAction,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_inbox.bulk_busy() {
            return;
        }
        let payload = match action {
            SenderAction::Mute(muted) => {
                json!({"action": "mute", "sender": sender, "muted": muted})
            }
            SenderAction::Remove => json!({"action": "removeSender", "sender": sender}),
            SenderAction::Restore => {
                if !self
                    .live_inbox
                    .removed_sender
                    .as_ref()
                    .is_some_and(|(s, deadline)| s == &sender && *deadline > now_millis())
                {
                    self.notice(error_label("not_found", self.theme), cx);
                    return;
                }
                json!({"action": "restoreSender", "sender": sender})
            }
        };
        let id = self.active;
        if let Some(token) = self.send_service("inbox", id, payload, cx) {
            self.live_inbox.error = None;
            self.live_inbox.action_in_flight = Some(PendingAction {
                id,
                token,
                op: ActionOp::Sender { sender, action },
            });
        } else {
            self.live_inbox.error = Some("request_failed".to_owned());
        }
        cx.notify();
    }

    pub(crate) fn mark_all_live_inbox_read(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_inbox.bulk_busy()
            || !self.live_inbox.visible_items().any(|item| item.unread)
        {
            return;
        }
        let id = self.active;
        let payload = json!({ "action": "markAllRead" });
        if let Some(token) = self.send_service("inbox", id, payload, cx) {
            self.live_inbox.error = None;
            self.live_inbox.action_in_flight = Some(PendingAction {
                id,
                token,
                op: ActionOp::MarkAllRead,
            });
            cx.notify();
        }
    }

    pub(crate) fn later_live_inbox(&mut self, item_id: String, cx: &mut Context<Self>) {
        let until = self.inbox_undo_enabled().then(|| now_millis() + 3_600_000);
        self.snooze_live_inbox(item_id, until, cx);
    }

    pub(crate) fn snooze_live_inbox(
        &mut self,
        item_id: String,
        until: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        if self.live_inbox.has_pending_change(&item_id) || !self.services_ready() {
            return;
        }
        if let Some(at) = until
            && self.inbox_undo_enabled()
            && let Some(item) = self
                .live_inbox
                .item(&item_id)
                .filter(|item| item.status == InboxStatus::Open)
        {
            self.queue_inbox_change(item.clone(), undo::Change::Later(at), cx);
        } else {
            self.send_inbox_later(item_id, until, cx);
        }
    }

    fn send_inbox_later(&mut self, item_id: String, until: Option<i64>, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_inbox.bulk_busy() {
            return;
        }
        let Some(item) = self.live_inbox.item(&item_id) else {
            return;
        };
        if item.status != InboxStatus::Open {
            return;
        }
        let id = self.active;
        let mut payload = json!({ "action": "later", "id": item_id });
        if let Some(at) = until {
            payload["until"] = json!(at);
        }
        if let Some(token) = self.send_service("inbox", id, payload, cx) {
            self.live_inbox.error = None;
            self.live_inbox.action_in_flight = Some(PendingAction {
                id,
                token,
                op: ActionOp::Later { item_id },
            });
            cx.notify();
        } else {
            self.notice(error_label("request_failed", self.theme), cx);
        }
    }

    pub(crate) fn reopen_live_inbox(&mut self, item_id: String, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_inbox.bulk_busy() {
            return;
        }
        if self.live_inbox.item(&item_id).is_none() {
            return;
        }
        let id = self.active;
        let payload = json!({ "action": "reopen", "id": item_id });
        if let Some(token) = self.send_service("inbox", id, payload, cx) {
            self.live_inbox.error = None;
            self.live_inbox.action_in_flight = Some(PendingAction {
                id,
                token,
                op: ActionOp::Reopen { item_id },
            });
            cx.notify();
        }
    }

    pub(crate) fn archive_live_inbox(&mut self, item_id: String, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_inbox.bulk_busy() {
            return;
        }
        if self.live_inbox.item(&item_id).is_none() {
            return;
        }
        let id = self.active;
        let payload = json!({ "action": "archive", "id": item_id });
        if let Some(token) = self.send_service("inbox", id, payload, cx) {
            self.live_inbox.error = None;
            self.live_inbox.action_in_flight = Some(PendingAction {
                id,
                token,
                op: ActionOp::Archive { item_id },
            });
            cx.notify();
        }
    }

    pub(crate) fn archive_live_inbox_reports(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_inbox.bulk_busy()
            || self.live_inbox.archivable_reports_count() == 0
        {
            return;
        }
        let id = self.active;
        let payload = json!({ "action": "archiveReports", "autoGeneratedOnly": false });
        if let Some(token) = self.send_service("inbox", id, payload, cx) {
            self.live_inbox.error = None;
            self.live_inbox.action_in_flight = Some(PendingAction {
                id,
                token,
                op: ActionOp::ArchiveReports,
            });
            cx.notify();
        }
    }

    pub(crate) fn open_inbox_session(
        &mut self,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self
            .sessions
            .iter()
            .position(|s| s.can_open_thread() && s.live.session_key() == Some(session_id))
        {
            self.open_session(index, window, cx);
            return;
        }
        self.notice(
            self.theme.tr(
                "This session is archived or not loaded in the sidebar.",
                "该会话已归档或当前未加载到侧栏中。",
            ),
            cx,
        );
    }

    pub(crate) fn open_inbox_task(
        &mut self,
        task_id: &str,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() {
            return;
        }
        match self.live_inbox.resolve_task_navigation(task_id, session_id) {
            TaskNavigation::Task(task_id) => {
                self.open_live_tasks(Some(task_id), window, cx);
            }
            TaskNavigation::FallbackSession(session_id) => {
                self.open_inbox_session(&session_id, window, cx);
            }
            TaskNavigation::Stale => {
                self.notice(
                    self.theme.tr(
                        "This inbox task is no longer available.",
                        "该收件条目关联的任务已失效。",
                    ),
                    cx,
                );
            }
        }
    }

    pub(crate) fn receive_inbox(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.receive_overview_layout(id, token, &result, cx)
            || self.receive_overview_inspector(false, id, token, &result, cx)
        {
            return;
        }
        let page = self
            .live_inbox
            .list_in_flight
            .as_ref()
            .filter(|p| p.token == token && p.id == id)
            .map(|p| p.manual);
        let outcome = self
            .live_inbox
            .apply_response(id, token, self.active, result);
        let ReceiveOutcome::Updated {
            reload,
            cleared_draft_id,
            notice,
        } = outcome
        else {
            return;
        };

        if let Some(draft_id) = cleared_draft_id {
            self.live_inbox.cleared_draft_ids.push(draft_id);
        }

        if let Some(kind) = notice {
            let t = self.theme;
            let text = match kind {
                NoticeKind::Refreshed => t.tr("Inbox refreshed.", "收件箱已刷新。").to_owned(),
                NoticeKind::Answered => t.tr("Response recorded.", "回复已提交。").to_owned(),
                NoticeKind::Note(true) => t
                    .tr("Reply queued in the session.", "回复已放入会话队列。")
                    .to_owned(),
                NoticeKind::Note(false) => t
                    .tr("Reply sent to the session.", "回复已发送到会话。")
                    .to_owned(),
                NoticeKind::Archived => t.tr("Item archived.", "条目已归档。").to_owned(),
                NoticeKind::Snoozed => t.tr("Moved to later.", "已移至稍后处理。").to_owned(),
                NoticeKind::Reopened => t
                    .tr("Reopened in Inbox.", "已在收件箱重新打开。")
                    .to_owned(),
                NoticeKind::Muted(true) => {
                    t.tr("Sender muted.", "已关闭该发件人的提醒。").to_owned()
                }
                NoticeKind::Muted(false) => {
                    t.tr("Sender unmuted.", "已恢复该发件人的提醒。").to_owned()
                }
                NoticeKind::Removed => t.tr("Removed from Inbox.", "已从收件箱移除。").to_owned(),
                NoticeKind::Restored => t.tr("Restored to Inbox.", "已恢复到收件箱。").to_owned(),
                NoticeKind::MarkedAllRead(count) => {
                    if t.zh {
                        format!("已将 {count} 条消息标为已读。")
                    } else {
                        format!("Marked {count} item(s) read.")
                    }
                }
                NoticeKind::ArchivedReports(count) => {
                    if t.zh {
                        format!("已归档 {count} 条汇报。")
                    } else {
                        format!("Archived {count} report(s).")
                    }
                }
                NoticeKind::StaleItem => {
                    let code = self.live_inbox.error().unwrap_or("conflict");
                    error_label(code, t).to_owned()
                }
                NoticeKind::ActionFailed => {
                    let code = self.live_inbox.error().unwrap_or("request_failed");
                    error_label(code, t).to_owned()
                }
            };
            self.notice(text, cx);
        }

        if reload && self.page == Page::Overview && self.services_ready() {
            self.request_live_inbox_list(false, cx);
        } else if let Some(manual) = page
            && !reload
            && self.services_ready()
            && self.live_inbox.error.is_none()
            && self.live_inbox.next_cursor.is_some()
        {
            self.request_live_inbox_page(manual, cx);
        }
        if id != self.active && token != 0 {
            self.live_inbox.queued_reads.clear();
        }
        while self.live_inbox.mark_read_in_flight.is_none()
            && let Some((item, unread)) = self.live_inbox.queued_reads.pop_front()
        {
            self.mark_live_inbox_read(item, unread, cx);
        }
        self.flush_inbox_changes(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overview_links_hide_pending_answers_and_archived_work_but_keep_auto_summaries() {
        let mut state = State::default();
        let mut item: InboxItem = serde_json::from_value(sample_item("entry", "open", 2)).unwrap();
        let archived = HashSet::from(["task-7"]);
        let active = HashSet::new();
        assert!(state.visible_in_overview(&item, false, None, &active));
        assert!(!state.visible_in_overview(&item, false, None, &archived));
        item.task_id = None;
        assert!(!state.visible_in_overview(&item, false, Some("task-7"), &archived));
        assert!(!state.visible_in_overview(&item, true, None, &active));
        item.details.auto_archive_summary = true;
        assert!(state.visible_in_overview(&item, true, None, &active));
        state.committing = Some(item.id.clone());
        assert!(!state.visible_in_overview(&item, false, None, &active));
        state.committing = None;
        assert!(state.visible_in_overview(&item, false, None, &active));
    }

    fn sample_item(id: &str, status: &str, updated_at: i64) -> Value {
        let mut obj = json!({
            "id": id,
            "sessionId": "sess-1",
            "taskId": "task-7",
            "projectPath": "/repo/app",
            "projectName": "app",
            "agentId": "codex",
            "agentName": "Codex",
            "kind": "default_chosen",
            "renderKind": "pick",
            "title": "Pick cache",
            "context": "Used LRU by default.",
            "taskTitle": "Cache refactor",
            "createdAt": 1000,
            "updatedAt": updated_at,
            "unread": status == "open",
            "status": status,
            "options": [
                {"id": "lru", "title": "LRU", "recommended": true},
                {"id": "redis", "title": "Redis"}
            ]
        });
        if status == "done" {
            obj["done"] = json!({
                "answer": "archive",
                "at": updated_at,
                "label": "Archived"
            });
        }
        obj
    }

    #[test]
    fn routine_sender_and_completed_reports_survive_paging_and_pushes() {
        let mut state = State::default();
        let mut first = sample_item("first", "open", 2);
        first["routineId"] = json!("rt");
        first["kind"] = json!("report");
        first["items"] =
            json!([{"id":"q","title":"Continue?","choices":[{"id":"y","title":"Yes"}]}]);
        let sender = Sender {
            kind: SenderKind::Routine,
            id: "rt".to_owned(),
        };
        state.list_in_flight = Some(PendingList {
            id: 1,
            token: 1,
            manual: false,
        });
        state.apply_response(
            1,
            1,
            1,
            Ok(json!({
                "revision":1,"items":[first],"nextCursor":"2","muted":[sender]
            })),
        );
        assert!(!state.loaded());
        let item = state.item("first").unwrap();
        assert_eq!(item.routine_id.as_deref(), Some("rt"));
        assert_eq!(item.sender(), sender);
        assert!(state.is_muted(&sender));
        assert!(item.action_required(5));
        assert!(!item.is_archivable_report());
        state.list_in_flight = Some(PendingList {
            id: 1,
            token: 2,
            manual: false,
        });
        let mut report = sample_item("completed", "done", 3);
        report["done"]["label"] = json!("Reported");
        report["finished"] = json!({"steps":7,"durationMs":12500});
        state.apply_response(
            0,
            0,
            1,
            Ok(json!({"event":"changed","revision":2,"item":report})),
        );
        state.apply_response(
            1,
            2,
            1,
            Ok(json!({
                "revision":3,"items":[sample_item("hidden","done",4)],"muted":[sender]
            })),
        );
        assert!(state.loaded());
        assert_eq!(state.visible_items().count(), 2);
        assert_eq!(
            state
                .item("completed")
                .unwrap()
                .details
                .finished
                .as_ref()
                .unwrap()
                .steps,
            7
        );
        state.apply_response(
            0,
            0,
            1,
            Ok(json!({"event":"changed","revision":4,"muted":[]})),
        );
        assert!(!state.is_muted(&sender));
    }

    #[test]
    fn incorrect_mutation_target_never_clears_the_original_draft() {
        let mut state = State::default();
        state.action_in_flight = Some(PendingAction {
            id: 0,
            token: 4,
            op: ActionOp::Answer {
                item_id: "one".into(),
            },
        });
        let outcome = state.apply_response(
            0,
            4,
            0,
            Ok(json!({"revision":8,"item":sample_item("other","done",8)})),
        );
        assert!(matches!(
            outcome,
            ReceiveOutcome::Updated {
                cleared_draft_id: None,
                notice: Some(NoticeKind::ActionFailed),
                ..
            }
        ));
        assert_eq!(state.error(), Some("invalid_response"));
        assert!(state.item("other").is_none());
    }

    #[test]
    fn validates_token_and_row_and_ignores_stale_row_writes() {
        let mut state = State {
            list_in_flight: Some(PendingList {
                id: 2,
                token: 10,
                manual: false,
            }),
            ..State::default()
        };

        // Wrong token is ignored.
        assert_eq!(
            state.apply_response(2, 99, 2, Ok(json!({"revision": 1, "items": []}))),
            ReceiveOutcome::Ignored
        );
        assert!(state.list_in_flight.is_some());

        // Row switched before list returned -> marks dirty and asks for reload without trusting old row.
        assert_eq!(
            state.apply_response(
                2,
                10,
                3,
                Ok(json!({"revision": 1, "items": [sample_item("ibx-1", "open", 2000)]}))
            ),
            ReceiveOutcome::Updated {
                reload: true,
                cleared_draft_id: None,
                notice: None,
            }
        );
        assert!(!state.loaded());
        assert!(state.items.is_empty());

        // Matching row & token loads cleanly.
        state.list_in_flight = Some(PendingList {
            id: 3,
            token: 11,
            manual: false,
        });
        let outcome = state.apply_response(
            3,
            11,
            3,
            Ok(json!({"revision": 2, "items": [sample_item("ibx-1", "open", 2000)]})),
        );
        assert!(matches!(
            outcome,
            ReceiveOutcome::Updated { reload: false, .. }
        ));
        assert!(state.loaded());
        assert_eq!(state.open_items(3000).len(), 1);

        // Older push revision is ignored; newer push updates item.
        assert_eq!(
            state.apply_response(
                0,
                0,
                3,
                Ok(json!({"event": "changed", "revision": 1, "removedId": "ibx-1"}))
            ),
            ReceiveOutcome::Ignored
        );
        assert!(state.item("ibx-1").is_some());

        assert!(matches!(
            state.apply_response(
                0,
                0,
                3,
                Ok(json!({"event": "changed", "revision": 3, "removedId": "ibx-1"}))
            ),
            ReceiveOutcome::Updated { .. }
        ));
        assert!(state.item("ibx-1").is_none());
    }

    #[test]
    fn stale_answer_error_triggers_reload_and_primary_resolution_tracks_options() {
        let mut state = State {
            list_in_flight: Some(PendingList {
                id: 0,
                token: 1,
                manual: false,
            }),
            ..State::default()
        };
        state.apply_response(
            0,
            1,
            0,
            Ok(json!({"revision": 1, "items": [sample_item("ibx-1", "open", 2000)]})),
        );

        let item = state.item("ibx-1").unwrap();
        // Recommended default with no text -> KeepDefault.
        let primary = item.resolve_primary(None, "");
        assert_eq!(primary.kind, PrimaryActionKind::KeepDefault);
        assert_eq!(
            primary.answer,
            Some(InboxAnswer::Reply(InboxAnswerReply {
                items: vec![],
                option: Some("lru".into()),
                text: None,
            }))
        );
        // Unknown drafted option falls back safely to recommended default.
        assert_eq!(item.effective_option_id(Some("deleted-opt")), Some("lru"));
        // Picking non-default switches to Send.
        let alt = item.resolve_primary(Some("redis"), "with TTL");
        assert_eq!(alt.kind, PrimaryActionKind::Send);
        assert_eq!(
            alt.answer,
            Some(InboxAnswer::Reply(InboxAnswerReply {
                items: vec![],
                option: Some("redis".into()),
                text: Some("with TTL".into()),
            }))
        );

        // Stale conflict triggers reload and StaleItem notice.
        state.action_in_flight = Some(PendingAction {
            id: 0,
            token: 2,
            op: ActionOp::Answer {
                item_id: "ibx-1".into(),
            },
        });
        assert_eq!(
            state.apply_response(0, 2, 0, Err("permission_already_answered".into())),
            ReceiveOutcome::Updated {
                reload: true,
                cleared_draft_id: None,
                notice: Some(NoticeKind::StaleItem),
            }
        );
        assert!(state.dirty);
    }

    #[test]
    fn open_items_order_deferred_last_and_resolve_task_navigation_guards_stale_targets() {
        let mut state = State {
            list_in_flight: Some(PendingList {
                id: 0,
                token: 1,
                manual: false,
            }),
            ..State::default()
        };
        let mut deferred = sample_item("ibx-later", "open", 5000);
        deferred["createdAt"] = json!(9000);
        deferred["laterAt"] = json!(50_000);
        let mut fresh = sample_item("ibx-fresh", "open", 4000);
        fresh["createdAt"] = json!(4000);
        fresh["sessionId"] = json!("sess-2");
        fresh["taskId"] = json!("task-other");

        state.apply_response(
            0,
            1,
            0,
            Ok(json!({"revision": 1, "items": [deferred, fresh]})),
        );
        let ordered: Vec<&str> = state
            .open_items(10_000)
            .into_iter()
            .map(|i| i.id.as_str())
            .collect();
        assert_eq!(ordered, vec!["ibx-fresh", "ibx-later"]);

        // Current non-empty task_id matching its session navigates to Tasks.
        assert_eq!(
            state.resolve_task_navigation("task-7", "sess-1"),
            TaskNavigation::Task("task-7".into())
        );
        assert_eq!(
            state.resolve_task_navigation(" task-other ", "sess-2"),
            TaskNavigation::Task("task-other".into())
        );

        // Wrong session or unknown task_id must not open Tasks or fall back to session.
        assert_eq!(
            state.resolve_task_navigation("task-7", "sess-2"),
            TaskNavigation::Stale
        );
        assert_eq!(
            state.resolve_task_navigation("task-missing", "sess-1"),
            TaskNavigation::Stale
        );

        // Only empty/missing task_id falls back to the backing session.
        assert_eq!(
            state.resolve_task_navigation("", "sess-1"),
            TaskNavigation::FallbackSession("sess-1".into())
        );
        assert_eq!(
            state.resolve_task_navigation("   ", "sess-2"),
            TaskNavigation::FallbackSession("sess-2".into())
        );
        assert_eq!(
            state.resolve_task_navigation("", "   "),
            TaskNavigation::Stale
        );

        // Once the item is removed from the inbox, its task_id becomes stale.
        state.apply_response(
            0,
            0,
            0,
            Ok(json!({"event": "changed", "revision": 2, "removedId": "ibx-later"})),
        );
        assert_eq!(
            state.resolve_task_navigation("task-7", "sess-1"),
            TaskNavigation::Stale
        );
    }
}
