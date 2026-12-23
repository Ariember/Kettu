//! Data models, unified upstream-aligned `Needs you` aggregation, day-grouped historical work
//! record helpers, and per-Workbench UI state for the live Bot `Work` tab.

use std::collections::{BTreeMap, HashMap, HashSet};

use gpui::{EntityId, Global};

use crate::{
    Session,
    bots_live::{
        LiveBot, LiveBotGrantAsk, LiveBotRequest, ResourceHostTarget, WorkGroup, WorkSourceFilter,
        space::work::{
            SpaceWorkDelivery, SpaceWorkHostTarget, SpaceWorkMemoryProposal, SpaceWorkRequest,
        },
        work_group_of,
    },
    ui::Theme,
};

/// Maximum rows shown per day in the historical work record before folding.
pub(super) const RECORD_DAY_FOLD_LIMIT: usize = 8;

/// Top-level sub-view within the Bot `Work` tab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum WorkSubView {
    #[default]
    Tasks,
    Archived,
    Record,
}

/// Result filter for the historical `BotWorkRecord` view (mirrors upstream `BotRecordResult`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum WorkRecordResult {
    #[default]
    All,
    Done,
    NeedsYou,
    NotDone,
    Working,
}

impl WorkRecordResult {
    pub(super) const ALL: [Self; 5] = [
        Self::All,
        Self::Done,
        Self::NeedsYou,
        Self::NotDone,
        Self::Working,
    ];

    pub(super) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::All => t.tr("All results", "全部结果"),
            Self::Done => t.tr("Done", "已完成"),
            Self::NeedsYou => t.tr("Needs you", "待你处理"),
            Self::NotDone => t.tr("Not done", "未完成"),
            Self::Working => t.tr("Working", "进行中"),
        }
    }

    pub(super) fn matches(self, req: &WorkRichRequest) -> bool {
        match self {
            Self::All => true,
            Self::Done => req.status == "delivered" && !req.needs_delivery_choice(),
            Self::NeedsYou => req.status == "waiting_user" || req.needs_delivery_choice(),
            Self::NotDone => req.is_not_done(),
            Self::Working => matches!(
                req.status.as_str(),
                "received" | "queued" | "waiting_host" | "running"
            ),
        }
    }
}

/// Delivery metadata projected from `bots_live::space` for `Needs you` classification, search,
/// record pills, and `Open PR` links.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct WorkDeliveryInfo {
    pub(crate) summary: String,
    pub(crate) pr_number: Option<u64>,
    pub(crate) pr_url: Option<String>,
    pub(crate) outcome_kind: String,
    pub(crate) needs_choice: bool,
}

impl WorkDeliveryInfo {
    pub(crate) fn from_space_delivery(d: &SpaceWorkDelivery) -> Self {
        Self {
            summary: d.summary.clone(),
            pr_number: d.pr_number,
            pr_url: None,
            outcome_kind: d.outcome_kind.clone(),
            needs_choice: d.needs_choice,
        }
    }
}

/// Enriched Bot work request unifying `LiveBotRequest` and `bots_live::space` `SpaceWorkRequest`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkRichRequest {
    pub(crate) id: String,
    pub(crate) bot_id: String,
    pub(crate) title: String,
    pub(crate) status: String,
    pub(crate) source_kind: String,
    pub(crate) project_name: String,
    pub(crate) branch: Option<String>,
    pub(crate) workspace: bool,
    pub(crate) extra_folder: bool,
    pub(crate) remote_host: bool,
    pub(crate) target_host_id: Option<String>,
    pub(crate) target_host_name: String,
    pub(crate) agent_id: String,
    pub(crate) level: Option<String>,
    pub(crate) session_id: Option<String>,
    pub(crate) summary: Option<String>,
    pub(crate) waiting_title: Option<String>,
    pub(crate) error_kind: Option<String>,
    pub(crate) created_at: u64,
    pub(crate) updated_at: u64,
    pub(crate) ended_at: Option<u64>,
    pub(crate) archived: bool,
    pub(crate) can_archive: bool,
    pub(crate) can_delete: bool,
    pub(crate) can_retry: bool,
    pub(crate) can_move_to_front: bool,
    pub(crate) can_move_host: bool,
    pub(crate) needs_cleanup_confirm: bool,
    pub(crate) has_undelivered_worktree: bool,
    pub(crate) delivery: Option<WorkDeliveryInfo>,
}

impl WorkRichRequest {
    pub(crate) fn from_live_request(req: &LiveBotRequest) -> Self {
        let can_archive = !req.archived && req.can_delete();
        let can_retry = !req.archived
            && matches!(
                req.status.as_str(),
                "waiting_host" | "failed" | "cancelled" | "expired" | "approval_timeout"
            );
        let is_active = req.can_cancel();
        Self {
            id: req.id.clone(),
            bot_id: req.bot_id.clone(),
            title: req.title.clone(),
            status: req.status.clone(),
            source_kind: req.source_kind.clone(),
            project_name: req.project_name.clone(),
            branch: None,
            workspace: req.workspace,
            extra_folder: req.extra_folder,
            remote_host: req.remote_host,
            target_host_id: None,
            target_host_name: String::new(),
            agent_id: req.agent_id.clone(),
            level: req.level.clone(),
            session_id: req.session_id.clone(),
            summary: req.summary.clone(),
            waiting_title: None,
            error_kind: req.error_kind.clone(),
            created_at: 0,
            updated_at: 0,
            ended_at: None,
            archived: req.archived,
            can_archive,
            can_delete: req.can_delete(),
            can_retry,
            can_move_to_front: !req.archived && req.status == "queued",
            can_move_host: !req.archived && req.status == "waiting_host",
            needs_cleanup_confirm: is_active || req.status == "approval_timeout",
            has_undelivered_worktree: false,
            delivery: None,
        }
    }

    pub(crate) fn from_space_request(req: &SpaceWorkRequest) -> Self {
        Self {
            id: req.id.clone(),
            bot_id: req.bot_id.clone(),
            title: req.title.clone(),
            status: req.status.clone(),
            source_kind: req.source_kind.clone(),
            project_name: req.project_name.clone(),
            branch: req.branch.clone(),
            workspace: req.workspace,
            extra_folder: false,
            remote_host: req.target_host_id.is_some(),
            target_host_id: req.target_host_id.clone(),
            target_host_name: req.target_host_name.clone(),
            agent_id: String::new(),
            level: None,
            session_id: req.session_id.clone(),
            summary: req.summary.clone(),
            waiting_title: req.waiting_title.clone(),
            error_kind: req.error_kind.clone(),
            created_at: 0,
            updated_at: 0,
            ended_at: None,
            archived: req.archived,
            can_archive: req.can_archive,
            can_delete: req.can_delete,
            can_retry: req.can_retry,
            can_move_to_front: req.can_move_to_front,
            can_move_host: req.can_move_host,
            needs_cleanup_confirm: req.needs_cleanup_confirm,
            has_undelivered_worktree: req.has_undelivered_worktree,
            delivery: req
                .delivery
                .as_ref()
                .map(WorkDeliveryInfo::from_space_delivery),
        }
    }

    pub(crate) fn is_active(&self) -> bool {
        matches!(
            self.status.as_str(),
            "received" | "queued" | "waiting_host" | "running" | "waiting_user"
        )
    }

    pub(crate) fn can_cancel(&self) -> bool {
        self.is_active()
    }

    pub(crate) fn needs_delivery_choice(&self) -> bool {
        self.status == "delivered" && self.delivery.as_ref().is_some_and(|d| d.needs_choice)
    }

    pub(crate) fn is_not_done(&self) -> bool {
        matches!(
            self.status.as_str(),
            "failed" | "cancelled" | "expired" | "approval_timeout"
        )
    }

    pub(crate) fn can_cleanup(&self) -> bool {
        !self.archived
            && (self.is_active()
                || self.is_not_done()
                || self.needs_delivery_choice()
                || self.has_undelivered_worktree)
    }

    pub(crate) fn work_group(&self) -> WorkGroup {
        if self.needs_delivery_choice() {
            WorkGroup::NeedsYou
        } else if self.status == "approval_timeout" {
            // Upstream keeps historical approval_timeout in Not done rather than active Needs you.
            WorkGroup::NotDone
        } else {
            work_group_of(&self.status)
        }
    }

    pub(crate) fn sort_timestamp(&self) -> u64 {
        if self.updated_at > 0 {
            self.updated_at
        } else if let Some(ended) = self.ended_at {
            ended
        } else {
            self.created_at
        }
    }
}

/// Online/offline computer target eligible for `space.moveRequest`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkHostTarget {
    pub(crate) host_id: Option<String>,
    pub(crate) name: String,
    pub(crate) online: bool,
    pub(crate) self_host: bool,
}

impl WorkHostTarget {
    pub(crate) fn from_resource_target(target: &ResourceHostTarget) -> Self {
        Self {
            host_id: target.host_id.clone(),
            name: target.name.clone(),
            online: target.online,
            self_host: target.self_host,
        }
    }

    pub(crate) fn from_space_target(target: &SpaceWorkHostTarget) -> Self {
        Self {
            host_id: target.host_id.clone(),
            name: target.name.clone(),
            online: target.online,
            self_host: target.self_host,
        }
    }
}

/// Pending Bot memory proposal (from `bots_live::space`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkMemoryProposal {
    pub(crate) session_id: String,
    pub(crate) entry_id: String,
    pub(crate) title: String,
    pub(crate) description: String,
    pub(crate) created_at: u64,
}

impl WorkMemoryProposal {
    pub(crate) fn from_space_proposal(prop: &SpaceWorkMemoryProposal) -> Self {
        Self {
            session_id: prop.session_id.clone(),
            entry_id: prop.entry_id.clone(),
            title: prop.title.clone(),
            description: prop.description.clone(),
            created_at: 0,
        }
    }
}

/// Pending external channel group reply awaiting owner review (`ReplyRow`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkChannelReplyWait {
    pub(crate) channel_index: usize,
    pub(crate) item_index: usize,
    pub(crate) channel_title: String,
    pub(crate) chat_title: String,
    pub(crate) preview: String,
    pub(crate) error: Option<String>,
    pub(crate) can_open_chat: bool,
    pub(crate) created_at: u64,
}

/// Pending external channel group admission request (`GroupRow`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkChannelGroupAsk {
    pub(crate) channel_index: usize,
    pub(crate) item_index: usize,
    pub(crate) channel_title: String,
    pub(crate) group_name: String,
    pub(crate) ask_text: String,
    pub(crate) created_at: u64,
}

/// Running or waiting Workflow task owned by a Bot (`WorkflowRow`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkWorkflowTask {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) workflow_name: String,
    pub(crate) project_name: String,
    pub(crate) branch: Option<String>,
    pub(crate) active_step_name: Option<String>,
    pub(crate) step_done: usize,
    pub(crate) step_total: usize,
    pub(crate) running: bool,
    pub(crate) needs_you: bool,
    pub(crate) updated_at: u64,
}

/// Open non-archived Bot chat currently waiting on a permission or question card (`ChatWaitingRow`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkChatWaiting {
    pub(crate) chat_id: String,
    pub(crate) session_id: String,
    pub(crate) title: String,
    pub(crate) waiting_count: usize,
    pub(crate) updated_at: u64,
}

/// Live snapshot built by `Workbench::build_live_bot_work_extras` from `bots_live::space`,
/// `bots_live::channels`, and `tasks_live` so the `Work` tab reuses existing state without
/// duplicating caches or double-counting pending items.
#[derive(Clone, Debug, Default)]
pub(crate) struct WorkTabExtras {
    pub(crate) space_loaded: bool,
    pub(crate) space_busy: bool,
    pub(crate) space_error: Option<String>,
    pub(crate) rich_requests: Vec<WorkRichRequest>,
    pub(crate) targets: Vec<WorkHostTarget>,
    pub(crate) memory_proposals: Vec<WorkMemoryProposal>,
    pub(crate) channel_replies: Vec<WorkChannelReplyWait>,
    pub(crate) channel_groups: Vec<WorkChannelGroupAsk>,
    pub(crate) workflows: Vec<WorkWorkflowTask>,
}

/// One unified item in the Bot `Needs you` queue, sorted oldest-first (matching upstream
/// `aggregateBotNeedsYou` plus pending memory proposals).
#[derive(Clone, Debug)]
pub(crate) enum BotNeedsYouItem {
    RequestWaitingUser {
        key: String,
        at: u64,
        request: Box<WorkRichRequest>,
    },
    RequestDelivery {
        key: String,
        at: u64,
        request: Box<WorkRichRequest>,
    },
    GrantAsk {
        key: String,
        at: u64,
        ask: Box<LiveBotGrantAsk>,
        request_title: Option<String>,
    },
    ChannelReply {
        key: String,
        at: u64,
        reply: WorkChannelReplyWait,
    },
    ChannelGroup {
        key: String,
        at: u64,
        group: WorkChannelGroupAsk,
    },
    MemoryProposal {
        key: String,
        at: u64,
        proposal: WorkMemoryProposal,
    },
    WorkflowNeedsYou {
        key: String,
        at: u64,
        workflow: WorkWorkflowTask,
    },
    ChatWaiting {
        key: String,
        at: u64,
        chat: WorkChatWaiting,
    },
}

impl BotNeedsYouItem {
    pub(crate) fn key(&self) -> &str {
        match self {
            Self::RequestWaitingUser { key, .. }
            | Self::RequestDelivery { key, .. }
            | Self::GrantAsk { key, .. }
            | Self::ChannelReply { key, .. }
            | Self::ChannelGroup { key, .. }
            | Self::MemoryProposal { key, .. }
            | Self::WorkflowNeedsYou { key, .. }
            | Self::ChatWaiting { key, .. } => key,
        }
    }

    pub(crate) fn at(&self) -> u64 {
        match self {
            Self::RequestWaitingUser { at, .. }
            | Self::RequestDelivery { at, .. }
            | Self::GrantAsk { at, .. }
            | Self::ChannelReply { at, .. }
            | Self::ChannelGroup { at, .. }
            | Self::MemoryProposal { at, .. }
            | Self::WorkflowNeedsYou { at, .. }
            | Self::ChatWaiting { at, .. } => *at,
        }
    }
}

/// Complete unified `Needs you` aggregation used in the Work tab
/// for tab badges, sidebar counts, and the `Work` tab's `Needs you` section.
#[derive(Clone, Debug, Default)]
pub(crate) struct BotNeedsYouSummary {
    pub(crate) items: Vec<BotNeedsYouItem>,
    pub(crate) request_waiting: usize,
    pub(crate) request_delivery: usize,
    pub(crate) grant_asks: usize,
    pub(crate) channel_replies: usize,
    pub(crate) channel_groups: usize,
    pub(crate) memory_proposals: usize,
    pub(crate) workflows: usize,
    pub(crate) chats_waiting: usize,
}

impl BotNeedsYouSummary {
    /// Total items matching upstream `aggregateBotNeedsYou().total` (excludes memory proposals).
    pub(crate) fn tasks_total(&self) -> usize {
        self.request_waiting
            + self.request_delivery
            + self.grant_asks
            + self.channel_replies
            + self.channel_groups
            + self.workflows
            + self.chats_waiting
    }

    /// Total items across all Needs-you sources including memory proposals (matches upstream
    /// `totalWaiting = waitingTasks + waitingMemory`).
    pub(crate) fn total(&self) -> usize {
        self.tasks_total() + self.memory_proposals
    }
}

pub(crate) fn running_handoffs(bot: &LiveBot) -> usize {
    bot.handoffs
        .iter()
        .filter(|h| h.to_bot_id != bot.id && h.status == "running")
        .count()
}

pub(crate) fn work_badge_count(
    bot: &LiveBot,
    requests: &[WorkRichRequest],
    extras: &WorkTabExtras,
    needs_you: &BotNeedsYouSummary,
) -> usize {
    needs_you.total()
        + requests
            .iter()
            .filter(|r| {
                !r.archived && r.bot_id == bot.id && r.work_group() == WorkGroup::WorkingQueued
            })
            .count()
        + running_handoffs(bot)
        + extras
            .workflows
            .iter()
            .filter(|w| w.running && !w.needs_you)
            .count()
}

/// Collects every known session ID owned by `bot` (main session, open & archived chats, and work
/// requests) for attributing running Workflow tasks via `fromSessionId`.
pub(crate) fn collect_bot_session_ids<'a>(
    bot: &'a LiveBot,
    live_requests: &'a [LiveBotRequest],
    rich_requests: &'a [WorkRichRequest],
) -> HashSet<&'a str> {
    let mut ids = HashSet::new();
    if let Some(sid) = bot
        .main_session_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        ids.insert(sid);
    }
    for chat in &bot.chats {
        if let Some(sid) = chat.session_id.as_deref().filter(|s| !s.trim().is_empty()) {
            ids.insert(sid);
        }
    }
    for req in live_requests {
        if req.bot_id == bot.id
            && let Some(sid) = req.session_id.as_deref().filter(|s| !s.trim().is_empty())
        {
            ids.insert(sid);
        }
    }
    for req in rich_requests {
        if req.bot_id == bot.id
            && let Some(sid) = req.session_id.as_deref().filter(|s| !s.trim().is_empty())
        {
            ids.insert(sid);
        }
    }
    ids
}

/// Merges base `LiveBotRequest` entries with enriched `space.listTasks` `WorkRichRequest` entries,
/// deduplicating by request ID so no item is rendered or counted twice.
pub(crate) fn merge_work_requests(
    bot_id: &str,
    base: &[LiveBotRequest],
    rich: &[WorkRichRequest],
) -> Vec<WorkRichRequest> {
    let base_by_id: HashMap<&str, &LiveBotRequest> = base
        .iter()
        .filter(|r| r.bot_id == bot_id)
        .map(|r| (r.id.as_str(), r))
        .collect();
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();

    for r in rich.iter().filter(|r| r.bot_id == bot_id) {
        if !seen.insert(r.id.clone()) {
            continue;
        }
        let mut merged = r.clone();
        if let Some(b) = base_by_id.get(r.id.as_str()) {
            if merged.agent_id.is_empty() {
                merged.agent_id = b.agent_id.clone();
            }
            if merged.level.is_none() {
                merged.level = b.level.clone();
            }
            merged.extra_folder = merged.extra_folder || b.extra_folder;
            merged.remote_host = merged.remote_host || b.remote_host;
        }
        out.push(merged);
    }

    for b in base.iter().filter(|r| r.bot_id == bot_id) {
        if seen.insert(b.id.clone()) {
            out.push(WorkRichRequest::from_live_request(b));
        }
    }

    out.sort_by(|a, b| {
        b.sort_timestamp()
            .cmp(&a.sort_timestamp())
            .then_with(|| a.id.cmp(&b.id))
    });
    out
}

/// Pure extractor for open non-archived Bot chats waiting on user permission/question cards,
/// mirroring upstream `aggregateBotNeedsYou` deduplication against already-itemized grant asks
/// and waiting work requests.
pub(crate) fn collect_waiting_chats_from_summaries(
    bot: &LiveBot,
    sessions: &[(String, bool, bool, usize, String, u64)],
    itemized_chat_waits: &HashMap<String, usize>,
) -> Vec<WorkChatWaiting> {
    let by_sid: HashMap<&str, (bool, bool, usize, &str, u64)> = sessions
        .iter()
        .map(|(sid, archived, waiting, perms, title, updated_at)| {
            (
                sid.as_str(),
                (*archived, *waiting, *perms, title.as_str(), *updated_at),
            )
        })
        .collect();

    let mut seen_sessions = HashSet::new();
    let mut out = Vec::new();
    for chat in bot.active_chats() {
        let Some(sid) = chat.session_id.as_deref().filter(|s| !s.is_empty()) else {
            continue;
        };
        if !seen_sessions.insert(sid) {
            continue;
        }
        let Some(&(archived, waiting, perms, sess_title, sess_updated)) = by_sid.get(sid) else {
            continue;
        };
        if archived {
            continue;
        }
        if !waiting && perms == 0 {
            continue;
        }
        let effective_waits = if perms > 0 { perms } else { 1 };
        let already = itemized_chat_waits.get(sid).copied().unwrap_or(0);
        if already >= effective_waits {
            continue;
        }
        let title = if !chat.title.trim().is_empty() {
            chat.title.clone()
        } else if !sess_title.trim().is_empty() {
            sess_title.to_owned()
        } else if chat.kind == "main" || chat.is_default {
            "Main chat".to_owned()
        } else {
            "Bot chat".to_owned()
        };
        let updated_at = if sess_updated > 0 {
            sess_updated
        } else {
            chat.updated_at
        };
        out.push(WorkChatWaiting {
            chat_id: chat.id.clone(),
            session_id: sid.to_owned(),
            title,
            waiting_count: effective_waits - already,
            updated_at,
        });
    }
    out
}

/// Converts live `Workbench.sessions` into lightweight tuples for `collect_waiting_chats_from_summaries`.
pub(super) fn session_wait_snapshots(
    sessions: &[Session],
) -> Vec<(String, bool, bool, usize, String, u64)> {
    sessions
        .iter()
        .filter_map(|s| {
            let sid = s.live.session_key()?.to_owned();
            let updated_at = s
                .host_info
                .updated_at
                .and_then(|v| u64::try_from(v).ok())
                .unwrap_or(0);
            Some((
                sid,
                s.archived,
                s.waiting,
                s.live.permissions,
                s.title.clone(),
                updated_at,
            ))
        })
        .collect()
}

/// Pure unified Needs-you aggregator mirroring upstream `src/shared/bot-needs-you.ts`
/// (`aggregateBotNeedsYou`) plus pending Bot memory proposals, with strict per-key deduplication
/// so overlapping Space / Bot / Channel / Session feeds never double-count the same item.
pub(crate) fn aggregate_bot_needs_you(
    bot: &LiveBot,
    requests: &[WorkRichRequest],
    extras: &WorkTabExtras,
    session_waits: &[(String, bool, bool, usize, String, u64)],
) -> BotNeedsYouSummary {
    let mut summary = BotNeedsYouSummary::default();
    let mut seen_keys: HashSet<String> = HashSet::new();
    let mut itemized_chat_waits: HashMap<String, usize> = HashMap::new();
    let mut note_chat = |sid: Option<&str>| {
        if let Some(s) = sid.filter(|s| !s.is_empty()) {
            *itemized_chat_waits.entry(s.to_owned()).or_insert(0) += 1;
        }
    };

    let mut req_title_by_sid: HashMap<&str, &str> = HashMap::new();
    for req in requests {
        if req.bot_id != bot.id {
            continue;
        }
        if let Some(sid) = req.session_id.as_deref().filter(|s| !s.is_empty()) {
            req_title_by_sid.entry(sid).or_insert(req.title.as_str());
        }
        if req.archived {
            continue;
        }
        if req.status == "waiting_user" {
            let key = format!("req:waiting:{}", req.id);
            if !seen_keys.insert(key.clone()) {
                continue;
            }
            summary.request_waiting += 1;
            note_chat(req.session_id.as_deref());
            summary.items.push(BotNeedsYouItem::RequestWaitingUser {
                key,
                at: req.sort_timestamp(),
                request: Box::new(req.clone()),
            });
        } else if req.needs_delivery_choice() {
            let key = format!("req:delivery:{}", req.id);
            if !seen_keys.insert(key.clone()) {
                continue;
            }
            summary.request_delivery += 1;
            summary.items.push(BotNeedsYouItem::RequestDelivery {
                key,
                at: req.ended_at.unwrap_or(req.updated_at),
                request: Box::new(req.clone()),
            });
        }
    }

    for ask in &bot.grant_asks {
        let key = format!("grant:{}", ask.entry_id);
        if !seen_keys.insert(key.clone()) {
            continue;
        }
        summary.grant_asks += 1;
        note_chat(Some(ask.session_id.as_str()));
        let req_title = req_title_by_sid
            .get(ask.session_id.as_str())
            .map(|s| (*s).to_owned());
        summary.items.push(BotNeedsYouItem::GrantAsk {
            key,
            at: ask.expires_at,
            ask: Box::new(ask.clone()),
            request_title: req_title,
        });
    }

    for reply in &extras.channel_replies {
        let key = format!("channel-reply:{}:{}", reply.channel_index, reply.item_index);
        if !seen_keys.insert(key.clone()) {
            continue;
        }
        summary.channel_replies += 1;
        summary.items.push(BotNeedsYouItem::ChannelReply {
            key,
            at: reply.created_at,
            reply: reply.clone(),
        });
    }

    for group in &extras.channel_groups {
        let key = format!("channel-group:{}:{}", group.channel_index, group.item_index);
        if !seen_keys.insert(key.clone()) {
            continue;
        }
        summary.channel_groups += 1;
        summary.items.push(BotNeedsYouItem::ChannelGroup {
            key,
            at: group.created_at,
            group: group.clone(),
        });
    }

    for prop in &extras.memory_proposals {
        let key = format!("memory:{}", prop.entry_id);
        if !seen_keys.insert(key.clone()) {
            continue;
        }
        summary.memory_proposals += 1;
        summary.items.push(BotNeedsYouItem::MemoryProposal {
            key,
            at: prop.created_at,
            proposal: prop.clone(),
        });
    }

    for wf in &extras.workflows {
        if !wf.running || !wf.needs_you {
            continue;
        }
        let key = format!("workflow:{}", wf.id);
        if !seen_keys.insert(key.clone()) {
            continue;
        }
        summary.workflows += 1;
        summary.items.push(BotNeedsYouItem::WorkflowNeedsYou {
            key,
            at: wf.updated_at,
            workflow: wf.clone(),
        });
    }

    for chat in collect_waiting_chats_from_summaries(bot, session_waits, &itemized_chat_waits) {
        let key = format!("chat:{}", chat.chat_id);
        if !seen_keys.insert(key.clone()) {
            continue;
        }
        summary.chats_waiting += 1;
        summary.items.push(BotNeedsYouItem::ChatWaiting {
            key,
            at: chat.updated_at,
            chat,
        });
    }

    // Oldest first, matching upstream Waiting-for-you queue order.
    summary
        .items
        .sort_by(|a, b| a.at().cmp(&b.at()).then_with(|| a.key().cmp(b.key())));

    summary
}

/// Validates that an external PR URL uses an explicit `http://` or `https://` scheme.
pub(crate) fn safe_external_http_url(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        Some(trimmed)
    } else {
        None
    }
}

pub(super) fn delivery_outcome_label(outcome: &str, pr: Option<u64>, t: Theme) -> String {
    match outcome {
        "merged" => match pr {
            Some(n) if t.zh => format!("PR #{n} 已合并"),
            Some(n) => format!("PR #{n} merged"),
            None => t.tr("Merged", "已合并").to_owned(),
        },
        "waitsMerge" => match pr {
            Some(n) if t.zh => format!("PR #{n} 已开"),
            Some(n) => format!("PR #{n} open"),
            None => t.tr("Waiting to merge", "等你合并").to_owned(),
        },
        "choose" => t.tr("Choose how to deliver", "等你定怎么交付").to_owned(),
        "stuck" => t.tr("Delivery incomplete", "没交付完").to_owned(),
        "discarded" => t.tr("Discarded", "已丢弃").to_owned(),
        "empty" => t.tr("No changes to deliver", "没有改动可交付").to_owned(),
        "handled" => t.tr("Handled in chat", "已在对话中跟进").to_owned(),
        _ => t.tr("Delivering", "交付中").to_owned(),
    }
}

/// Day bucket for the historical `BotWorkRecord` view.
#[derive(Clone, Debug)]
pub(super) struct WorkRecordDay<'a> {
    pub(super) day_key: i64,
    pub(super) requests: Vec<&'a WorkRichRequest>,
}

/// Groups requests by UTC day key (newest day first, `0` for entries without timestamps).
pub(super) fn group_work_record_by_day<'a>(
    requests: &[&'a WorkRichRequest],
) -> Vec<WorkRecordDay<'a>> {
    let mut by_day: BTreeMap<i64, Vec<&'a WorkRichRequest>> = BTreeMap::new();
    for &req in requests {
        let ts = if req.created_at > 0 {
            req.created_at
        } else {
            req.sort_timestamp()
        };
        let day_key = if ts > 0 {
            ((ts / 1000) as i64).div_euclid(86_400)
        } else {
            0
        };
        by_day.entry(day_key).or_default().push(req);
    }
    by_day
        .into_iter()
        .rev()
        .map(|(day_key, mut list)| {
            list.sort_by(|a, b| b.sort_timestamp().cmp(&a.sort_timestamp()));
            WorkRecordDay {
                day_key,
                requests: list,
            }
        })
        .collect()
}

pub(super) fn format_day_heading(day_key: i64, now_day_key: i64, t: Theme) -> String {
    if day_key <= 0 {
        return t.tr("Recent work", "近期工作").to_owned();
    }
    if day_key == now_day_key {
        return t.tr("Today", "今天").to_owned();
    }
    if day_key == now_day_key - 1 {
        return t.tr("Yesterday", "昨天").to_owned();
    }
    let (year, month, day) = civil_from_days(day_key);
    if t.zh {
        format!("{year}/{month:02}/{day:02}")
    } else {
        format!("{year}-{month:02}-{day:02}")
    }
}

pub(super) fn current_utc_day_key() -> i64 {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    secs.div_euclid(86_400)
}

/// Howard Hinnant's civil-from-days algorithm (UTC).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}

/// Filters requests by search query and source kind.
pub(super) fn matches_work_search(
    req: &WorkRichRequest,
    source_filter: WorkSourceFilter,
    query: &str,
) -> bool {
    if !source_filter.matches(&req.source_kind) {
        return false;
    }
    if query.is_empty() {
        return true;
    }
    req.title.to_ascii_lowercase().contains(query)
        || req.project_name.to_ascii_lowercase().contains(query)
        || req
            .branch
            .as_deref()
            .is_some_and(|b| b.to_ascii_lowercase().contains(query))
        || req
            .summary
            .as_deref()
            .is_some_and(|s| s.to_ascii_lowercase().contains(query))
        || req
            .delivery
            .as_ref()
            .is_some_and(|d| d.summary.to_ascii_lowercase().contains(query))
}

/// Inline confirmation target for fallback `space.cleanupRequests` when `space.tasks` has not
/// loaded the request yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CleanupConfirmState {
    pub(super) bot_id: String,
    pub(super) request_id: String,
    pub(super) title: String,
    pub(super) branch: Option<String>,
    pub(super) has_undelivered_worktree: bool,
}

/// Inline confirmation target for permanent batch delete from Archived or Work Record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BulkDeleteConfirmState {
    pub(super) bot_id: String,
    pub(super) from_view: WorkSubView,
    pub(super) items: Vec<(String, String)>,
}

/// Pending RPC metadata for fallback `space.*` mutations initiated by `work/actions.rs` when
/// `bots_live::space` does not yet hold the target request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum WorkPendingOp {
    MoveRequest { bot_id: String },
    CleanupRequests { bot_id: String },
    DetachSession { bot_id: String },
}

/// Per-Workbench UI state stored inside GPUI's `App` global registry, keyed by `EntityId`,
/// so multiple windows stay isolated without modifying `Workbench` or `bots_live::State`.
#[derive(Clone, Debug, Default)]
pub(super) struct WorkUiState {
    pub(super) bot_id: Option<String>,
    pub(super) sub_view: WorkSubView,
    pub(super) record_result: WorkRecordResult,
    pub(super) record_selecting: bool,
    pub(super) selected_archived: HashSet<String>,
    pub(super) selected_record: HashSet<String>,
    pub(super) expanded_days: HashSet<i64>,
    pub(super) move_picker_req_id: Option<String>,
    pub(super) confirm_cleanup: Option<CleanupConfirmState>,
    pub(super) confirm_bulk_delete: Option<BulkDeleteConfirmState>,
    pub(super) pending_ops: HashMap<u32, (usize, WorkPendingOp)>,
    pub(super) work_error: Option<String>,
}

impl WorkUiState {
    pub(super) fn sync_bot(&mut self, bot_id: &str) {
        if self.bot_id.as_deref() != Some(bot_id) {
            self.bot_id = Some(bot_id.to_owned());
            self.record_selecting = false;
            self.selected_archived.clear();
            self.selected_record.clear();
            self.expanded_days.clear();
            self.move_picker_req_id = None;
            self.confirm_cleanup = None;
            self.confirm_bulk_delete = None;
            self.work_error = None;
        }
    }

    pub(super) fn is_busy_for(&self, bot_id: &str) -> bool {
        self.pending_ops.values().any(|(_, op)| match op {
            WorkPendingOp::MoveRequest { bot_id: b }
            | WorkPendingOp::CleanupRequests { bot_id: b }
            | WorkPendingOp::DetachSession { bot_id: b } => b == bot_id,
        })
    }
}

#[derive(Default)]
pub(super) struct WorkUiRegistry {
    pub(super) by_workbench: HashMap<EntityId, WorkUiState>,
}

impl Global for WorkUiRegistry {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bots_live::{LiveBotChat, LiveBotGrantAsk};

    fn test_theme(zh: bool) -> Theme {
        Theme {
            dark: false,
            zh,
            ui: 13.0,
            prose: 14.0,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }

    fn sample_bot(id: &str) -> LiveBot {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "name": "Fox Bot",
            "handle": "fox",
            "agentId": "claude",
            "mainSessionId": "sess_main",
            "chats": [
                {
                    "id": "chat_main",
                    "kind": "main",
                    "sessionId": "sess_main",
                    "title": "Main",
                    "isDefault": true,
                    "archived": false,
                    "level": null,
                    "createdAt": 1000,
                    "updatedAt": 2000
                },
                {
                    "id": "chat_2",
                    "kind": "chat",
                    "sessionId": "sess_chat2",
                    "title": "Release review",
                    "isDefault": false,
                    "archived": false,
                    "level": null,
                    "createdAt": 1500,
                    "updatedAt": 3000
                }
            ]
        }))
        .expect("sample bot")
    }

    fn sample_rich_request(id: &str, status: &str) -> WorkRichRequest {
        WorkRichRequest {
            id: id.into(),
            bot_id: "bot_1".into(),
            title: format!("Task {id}"),
            status: status.into(),
            source_kind: "main".into(),
            project_name: "Kettu".into(),
            branch: Some("bot/fix-1".into()),
            workspace: false,
            extra_folder: false,
            remote_host: false,
            target_host_id: None,
            target_host_name: "This PC".into(),
            agent_id: "claude".into(),
            level: Some("write".into()),
            session_id: Some(format!("sess_{id}")),
            summary: Some("Updated handler".into()),
            waiting_title: None,
            error_kind: None,
            created_at: 1_700_000_000_000,
            updated_at: 1_700_000_100_000,
            ended_at: None,
            archived: false,
            can_archive: false,
            can_delete: false,
            can_retry: false,
            can_move_to_front: false,
            can_move_host: false,
            needs_cleanup_confirm: false,
            has_undelivered_worktree: false,
            delivery: None,
        }
    }

    #[test]
    fn work_badge_counts_waiting_once_and_includes_only_outgoing_running_handoffs() {
        let mut bot = sample_bot("bot_1");
        bot.handoffs = serde_json::from_value(serde_json::json!([
            {"id":"a","toBotId":"other","status":"running"},
            {"id":"b","toBotId":"bot_1","status":"running"},
            {"id":"c","toBotId":"other","status":"completed"}
        ]))
        .unwrap();
        let mut archived = sample_rich_request("archived", "running");
        archived.archived = true;
        let requests = [
            sample_rich_request("q", "queued"),
            sample_rich_request("w", "waiting_user"),
            sample_rich_request("t", "approval_timeout"),
            archived,
        ];
        let extras = WorkTabExtras::default();
        let needs = aggregate_bot_needs_you(&bot, &requests, &extras, &[]);
        assert_eq!(needs.total(), 1);
        assert_eq!(work_badge_count(&bot, &requests, &extras, &needs), 3);
    }

    #[test]
    fn aggregate_bot_needs_you_combines_all_sources_and_dedupes_overlapping_items() {
        let mut bot = sample_bot("bot_1");
        let ask = LiveBotGrantAsk {
            session_id: "sess_main".into(),
            entry_id: "ask_1".into(),
            kind: "target".into(),
            project_name: Some("Kettu".into()),
            host_id: None,
            host_name: "This PC".into(),
            level: "write".into(),
            expires_at: 500,
            register_project_only: false,
            unregister_project_only: false,
            unregister_project_count: None,
            existing_folder_grant_level: None,
            handoff_handle: None,
            ssh_alias: None,
            ssh_level: None,
        };
        bot.grant_asks.push(ask.clone());
        bot.grant_asks.push(ask);

        let mut req_wait = sample_rich_request("r_wait", "waiting_user");
        req_wait.updated_at = 200;

        let mut req_deliv = sample_rich_request("r_deliv", "delivered");
        req_deliv.ended_at = Some(300);
        req_deliv.delivery = Some(WorkDeliveryInfo {
            summary: "Ready to merge".into(),
            needs_choice: true,
            outcome_kind: "choose".into(),
            pr_number: Some(12),
            pr_url: None,
        });

        // Historical approval_timeout should NOT enter NeedsYou (stays in Not done).
        let req_timeout = sample_rich_request("r_timeout", "approval_timeout");

        let extras = WorkTabExtras {
            space_loaded: true,
            memory_proposals: vec![
                WorkMemoryProposal {
                    session_id: "sess_ext".into(),
                    entry_id: "mem_1".into(),
                    title: "Remember release branch".into(),
                    description: "Use release/v2".into(),
                    created_at: 400,
                },
                WorkMemoryProposal {
                    session_id: "sess_ext".into(),
                    entry_id: "mem_1".into(),
                    title: "Duplicate proposal".into(),
                    description: String::new(),
                    created_at: 401,
                },
            ],
            channel_replies: vec![
                WorkChannelReplyWait {
                    channel_index: 0,
                    item_index: 0,
                    channel_title: "Slack".into(),
                    chat_title: "#eng-ops".into(),
                    preview: "Deploying hotfix".into(),
                    error: None,
                    can_open_chat: true,
                    created_at: 100,
                },
                WorkChannelReplyWait {
                    channel_index: 0,
                    item_index: 0,
                    channel_title: "Slack".into(),
                    chat_title: "#eng-ops".into(),
                    preview: "Duplicate".into(),
                    error: None,
                    can_open_chat: true,
                    created_at: 100,
                },
            ],
            channel_groups: vec![WorkChannelGroupAsk {
                channel_index: 0,
                item_index: 1,
                channel_title: "Slack".into(),
                group_name: "#qa-team".into(),
                ask_text: "Allow bot in #qa-team?".into(),
                created_at: 150,
            }],
            workflows: vec![
                WorkWorkflowTask {
                    id: "wf_1".into(),
                    title: "Nightly QA".into(),
                    workflow_name: "QA".into(),
                    project_name: "Kettu".into(),
                    branch: Some("main".into()),
                    active_step_name: Some("Review".into()),
                    step_done: 1,
                    step_total: 3,
                    running: true,
                    needs_you: true,
                    updated_at: 250,
                },
                WorkWorkflowTask {
                    id: "wf_2".into(),
                    title: "Background lint".into(),
                    workflow_name: "Lint".into(),
                    project_name: "Kettu".into(),
                    branch: None,
                    active_step_name: None,
                    step_done: 0,
                    step_total: 2,
                    running: true,
                    needs_you: false,
                    updated_at: 260,
                },
            ],
            ..Default::default()
        };

        // sess_main has 1 permission wait -> fully covered by grant_ask (deduped out!).
        // sess_chat2 has 2 permission waits -> not covered, included with waiting_count = 2.
        let sessions = vec![
            ("sess_main".into(), false, true, 1, "Main".into(), 600),
            (
                "sess_chat2".into(),
                false,
                true,
                2,
                "Release review".into(),
                700,
            ),
        ];

        // Pass duplicate req_deliv to prove delivery requests are never double-counted.
        let agg = aggregate_bot_needs_you(
            &bot,
            &[req_wait, req_deliv.clone(), req_deliv, req_timeout],
            &extras,
            &sessions,
        );

        assert_eq!(agg.request_waiting, 1);
        assert_eq!(agg.request_delivery, 1);
        assert_eq!(agg.grant_asks, 1);
        assert_eq!(agg.channel_replies, 1);
        assert_eq!(agg.channel_groups, 1);
        assert_eq!(agg.memory_proposals, 1);
        assert_eq!(agg.workflows, 1);
        assert_eq!(agg.chats_waiting, 1);
        assert_eq!(agg.tasks_total(), 7);
        assert_eq!(agg.total(), 8);

        let keys: Vec<&str> = agg.items.iter().map(BotNeedsYouItem::key).collect();
        assert_eq!(
            keys,
            vec![
                "channel-reply:0:0",
                "channel-group:0:1",
                "req:waiting:r_wait",
                "workflow:wf_1",
                "req:delivery:r_deliv",
                "memory:mem_1",
                "grant:ask_1",
                "chat:chat_2",
            ]
        );
    }

    #[test]
    fn collect_bot_session_ids_gathers_chats_and_bot_requests_only() {
        let bot = sample_bot("bot_1");
        let live_reqs = vec![
            LiveBotRequest {
                id: "r1".into(),
                bot_id: "bot_1".into(),
                title: "Mine".into(),
                status: "running".into(),
                source_kind: "main".into(),
                project_name: "Kettu".into(),
                workspace: false,
                extra_folder: false,
                remote_host: false,
                agent_id: "claude".into(),
                level: None,
                session_id: Some("sess_work_1".into()),
                summary: None,
                error_kind: None,
                archived: false,
            },
            LiveBotRequest {
                id: "r2".into(),
                bot_id: "bot_other".into(),
                title: "Other".into(),
                status: "running".into(),
                source_kind: "main".into(),
                project_name: "Kettu".into(),
                workspace: false,
                extra_folder: false,
                remote_host: false,
                agent_id: "claude".into(),
                level: None,
                session_id: Some("sess_other_bot".into()),
                summary: None,
                error_kind: None,
                archived: false,
            },
        ];
        let mut rich = sample_rich_request("r3", "delivered");
        rich.session_id = Some("sess_space_3".into());

        let rich_reqs = [rich];
        let sids = collect_bot_session_ids(&bot, &live_reqs, &rich_reqs);
        assert!(sids.contains("sess_main"));
        assert!(sids.contains("sess_chat2"));
        assert!(sids.contains("sess_work_1"));
        assert!(sids.contains("sess_space_3"));
        assert!(!sids.contains("sess_other_bot"));
    }

    #[test]
    fn merge_work_requests_prefers_rich_delivery_and_keeps_base_fields() {
        let base = vec![LiveBotRequest {
            id: "r1".into(),
            bot_id: "bot_1".into(),
            title: "Fix build".into(),
            status: "delivered".into(),
            source_kind: "main".into(),
            project_name: "Kettu".into(),
            workspace: false,
            extra_folder: true,
            remote_host: false,
            agent_id: "codex".into(),
            level: Some("commands".into()),
            session_id: Some("s1".into()),
            summary: Some("Done".into()),
            error_kind: None,
            archived: false,
        }];
        let mut rich_r1 = sample_rich_request("r1", "delivered");
        rich_r1.agent_id = String::new();
        rich_r1.level = None;
        rich_r1.delivery = Some(WorkDeliveryInfo {
            summary: "2 files changed".into(),
            needs_choice: true,
            outcome_kind: "choose".into(),
            ..Default::default()
        });
        let mut rich_arch = sample_rich_request("r2", "delivered");
        rich_arch.archived = true;

        let merged = merge_work_requests("bot_1", &base, &[rich_r1, rich_arch]);
        assert_eq!(merged.len(), 2);
        let first = merged.iter().find(|r| r.id == "r1").expect("r1 present");
        assert_eq!(first.agent_id, "codex");
        assert_eq!(first.level.as_deref(), Some("commands"));
        assert!(first.extra_folder);
        assert!(first.needs_delivery_choice());
        assert_eq!(first.work_group(), WorkGroup::NeedsYou);
        assert!(merged.iter().any(|r| r.id == "r2" && r.archived));
    }

    #[test]
    fn safe_external_http_url_rejects_non_http_schemes() {
        assert_eq!(
            safe_external_http_url("https://github.com/org/repo/pull/42"),
            Some("https://github.com/org/repo/pull/42")
        );
        assert_eq!(safe_external_http_url("javascript:alert(1)"), None);
        assert_eq!(safe_external_http_url("file:///etc/passwd"), None);
        assert_eq!(safe_external_http_url("https://example.com\nfoo"), None);
    }

    #[test]
    fn group_work_record_by_day_orders_newest_day_first() {
        let mut older = sample_rich_request("r_old", "delivered");
        older.created_at = 19_000 * 86_400 * 1000 + 1000;
        let mut newer = sample_rich_request("r_new", "delivered");
        newer.created_at = 19_001 * 86_400 * 1000 + 2000;

        let days = group_work_record_by_day(&[&older, &newer]);
        assert_eq!(days.len(), 2);
        assert_eq!(days[0].day_key, 19_001);
        assert_eq!(days[0].requests[0].id, "r_new");
        assert_eq!(days[1].day_key, 19_000);
        assert_eq!(days[1].requests[0].id, "r_old");
    }

    #[test]
    fn waiting_chats_skip_archived_chats_and_archived_sessions() {
        let mut bot = sample_bot("bot_1");
        bot.chats.push(
            serde_json::from_value::<LiveBotChat>(serde_json::json!({
                "id": "chat_arch",
                "kind": "chat",
                "sessionId": "sess_arch",
                "title": "Archived chat",
                "isDefault": false,
                "archived": true,
                "level": null,
                "createdAt": 100,
                "updatedAt": 200,
                "channelTitle": null,
                "channelDirect": false,
                "ceiling": null
            }))
            .expect("archived chat"),
        );
        let sessions = vec![
            ("sess_main".into(), true, true, 1, "Main".into(), 100),
            ("sess_arch".into(), false, true, 1, "Arch".into(), 200),
            ("sess_chat2".into(), false, true, 1, "Chat 2".into(), 300),
        ];
        let waits = collect_waiting_chats_from_summaries(&bot, &sessions, &HashMap::new());
        assert_eq!(waits.len(), 1);
        assert_eq!(waits[0].chat_id, "chat_2");
    }

    #[test]
    fn record_result_and_search_match_delivery_and_branch() {
        let mut req = sample_rich_request("r_del", "delivered");
        req.source_kind = "channel".into();
        req.branch = Some("bot/pr-99".into());
        req.delivery = Some(WorkDeliveryInfo {
            summary: "Refactor sidebar layout".into(),
            needs_choice: true,
            outcome_kind: "choose".into(),
            ..Default::default()
        });
        assert!(WorkRecordResult::NeedsYou.matches(&req));
        assert!(!WorkRecordResult::Done.matches(&req));
        assert!(req.can_cleanup());
        assert!(matches_work_search(
            &req,
            WorkSourceFilter::Channel,
            "pr-99"
        ));
        assert!(matches_work_search(
            &req,
            WorkSourceFilter::All,
            "sidebar layout"
        ));
        assert!(!matches_work_search(
            &req,
            WorkSourceFilter::Routine,
            "pr-99"
        ));

        let timeout = sample_rich_request("r_to", "approval_timeout");
        assert_eq!(timeout.work_group(), WorkGroup::NotDone);
        assert!(WorkRecordResult::NotDone.matches(&timeout));
        assert!(!WorkRecordResult::NeedsYou.matches(&timeout));
    }

    #[test]
    fn delivery_outcome_labels_cover_en_and_zh() {
        let en = test_theme(false);
        let zh = test_theme(true);
        assert_eq!(
            delivery_outcome_label("merged", Some(42), en),
            "PR #42 merged"
        );
        assert_eq!(
            delivery_outcome_label("merged", Some(42), zh),
            "PR #42 已合并"
        );
        assert_eq!(
            delivery_outcome_label("waitsMerge", Some(7), en),
            "PR #7 open"
        );
        assert_eq!(delivery_outcome_label("choose", None, zh), "等你定怎么交付");
    }
}
