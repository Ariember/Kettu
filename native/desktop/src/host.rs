//! Narrow client for the optional Node hosts. The host owns session
//! state. Rust keeps view state such as tool expansion and the scroll anchor.
pub(crate) mod live;
pub(crate) mod notifications;
pub(crate) mod remote;
pub(crate) mod review;
mod services;
mod stream;
mod transport;

pub(crate) use transport::Shutdown;

use gpui::{Context, Window};
use review::{Review, ReviewState};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use crate::{Message, Page, Session, Workbench, thread::images};

const VERSION: u8 = 1;
pub(crate) const MAX_PROMPT_UNITS: usize = 256 * 1024;
const AUTO_PAGE_COOLDOWN: std::time::Duration = std::time::Duration::from_millis(350);

fn live_target(launch_zh: Option<bool>) -> transport::Target {
    let system_zh = crate::Theme::system_zh();
    match launch_zh {
        Some(launch_zh) => transport::Target::LiveWithLanguage {
            system_zh,
            launch_zh,
        },
        None => transport::Target::Live { zh: system_zh },
    }
}

pub(crate) struct StartupHost(transport::Connection);

impl StartupHost {
    fn target(options: &crate::Options) -> Option<transport::Target> {
        (options.scene == crate::Scene::Live).then(|| live_target(options.zh))
    }

    pub(crate) fn launch(options: &crate::Options, shutdown: &Shutdown) -> Option<Self> {
        let connection = transport::connect(Self::target(options)?);
        // Even a failed font or window initialization must release the profile.
        shutdown.track(&connection);
        Some(Self(connection))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct OlderPageState {
    pub(crate) has_more: bool,
    pub(crate) loading: bool,
    pub(crate) error: Option<String>,
}

pub(crate) fn page_error_label(code: &str, t: crate::Theme) -> &'static str {
    match code {
        "session_closed"
        | "session_busy"
        | "not_found"
        | "Agent host disconnected"
        | "Agent host write failed"
        | "Agent host read failed" => live::label(code, t),
        _ => live::label("page_failed", t),
    }
}

pub(crate) fn draft_limit_notice(t: crate::Theme) -> &'static str {
    t.tr(
        "The combined message exceeds the host limit. Your draft is unchanged.",
        "合并后超过主机的消息长度限制，原草稿已保留。",
    )
}

#[derive(Serialize)]
pub(crate) struct CommandLine {
    v: u8,
    pub(crate) id: usize,
    #[serde(flatten)]
    pub(crate) request: Request,
}

#[derive(Serialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub(crate) enum Request {
    Visibility {
        visible: bool,
    },
    Service {
        service: &'static str,
        token: u32,
        data: serde_json::Value,
    },
    AddProject {
        path: String,
    },
    CheckAgent {
        token: u32,
        project: String,
        agent: String,
        preview: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        accept: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
    Open {
        epoch: u32,
        session: String,
    },
    Detach {
        epoch: u32,
    },
    Retry {
        epoch: u32,
    },
    Create {
        epoch: u32,
        project: String,
        agent: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        mode: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        worktree: Option<crate::composer::worktree::CreateWorktree>,
        #[serde(flatten)]
        text: crate::composer::Submission,
    },
    Watch,
    Context,
    ThreadMedia {
        token: u32,
        source: images::Source,
    },
    WorkingDiff {
        token: u32,
        path: String,
    },
    SideAsk {
        token: u32,
        question: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        quote: Option<String>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        images: Vec<crate::sidechat::SideImageInput>,
        #[serde(skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        fast: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        mode: Option<String>,
    },
    SideStop {
        token: u32,
    },
    SideClear {
        token: u32,
        undo: bool,
    },
    SideUnqueue {
        token: u32,
        entry: String,
    },
    Records {
        token: u32,
        turn: String,
    },
    Requests {
        token: u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        older: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        refresh: Option<u32>,
    },
    Prompt {
        #[serde(flatten)]
        text: crate::composer::Submission,
    },
    Queue {
        #[serde(flatten)]
        text: crate::composer::Submission,
        now: bool,
        token: u32,
    },
    Unqueue {
        entry: String,
    },
    SendNow {
        entry: String,
    },
    Resume,
    Choose {
        entry: String,
        request: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        binding: Option<String>,
        #[serde(flatten)]
        reply: review::Reply,
    },
    Cancel,
    Page,
}

#[derive(Deserialize)]
struct Response {
    v: u8,
    #[serde(flatten)]
    update: Update,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
enum Update {
    #[serde(skip)]
    Native,
    Quiescent {
        seen: u64,
        resume: serde_json::Value,
    },
    Ready,
    ShowWindow,
    Service(services::Frame),
    #[serde(skip)]
    ServiceBinary(services::BinaryFrame),
    Catalog {
        projects: Vec<live::Project>,
        sessions: Vec<live::Summary>,
    },
    Agents {
        agents: Vec<live::Agent>,
        #[serde(default)]
        discovering: bool,
        #[serde(rename = "defaultAgent")]
        default_agent: Option<String>,
    },
    Project {
        id: usize,
        project: live::Project,
    },
    Agent {
        id: usize,
        token: u32,
        agent: Box<live::Agent>,
    },
    Created {
        id: usize,
        session: live::Summary,
    },
    Accepted {
        id: usize,
    },
    Summary {
        session: live::Summary,
    },
    #[serde(skip)]
    SessionTitle {
        session: String,
        handle: String,
        title: String,
    },
    Failure(live::Failure),
    ThreadMedia {
        id: usize,
        epoch: Option<u32>,
        token: u32,
        result: images::MediaResult,
    },
    WorkingDiff {
        id: usize,
        token: u32,
        result: crate::thread::WorkingDiff,
    },
    Side {
        id: usize,
        epoch: Option<u32>,
        chat: crate::sidechat::Chat,
    },
    SideAck {
        id: usize,
        epoch: Option<u32>,
        token: u32,
        ok: bool,
    },
    Records {
        id: usize,
        token: u32,
        text: Option<String>,
        omitted: usize,
    },
    Context {
        id: usize,
        epoch: Option<u32>,
        failed: bool,
    },
    Requests {
        id: usize,
        epoch: Option<u32>,
        token: u32,
        page: Option<crate::requests::RequestPage>,
    },
    Error {
        id: Option<usize>,
        error: String,
        token: Option<u32>,
        entry: Option<String>,
    },
    Queued {
        id: usize,
        token: u32,
        entry: Option<String>,
    },
    Removed {
        id: usize,
        entry: String,
    },
    Thread {
        id: usize,
        epoch: Option<u32>,
        from: usize,
        messages: Vec<WireRow>,
        #[serde(default)]
        append: Option<stream::ThreadAppend>,
        #[serde(default)]
        info: Option<Box<crate::session::HostInfo>>,
        running: bool,
        more: bool,
        queue: Vec<crate::queue::Item>,
        paused: bool,
        #[serde(default, rename = "pendingInterSession")]
        pending_inter_session: Vec<crate::composer::inter_session_queue::PendingInterSessionItem>,
    },
}

#[derive(Deserialize)]
struct WireRow {
    anchor: Option<Box<str>>,
    #[serde(flatten)]
    message: WireMessage,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TurnModelUsage {
    pub model: String,
    pub input: u64,
    pub output: u64,
    #[serde(default)]
    pub reasoning: Option<u64>,
    pub cache_read: u64,
    pub cache_write: u64,
    pub cost_usd: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TurnUsage {
    pub models: Vec<TurnModelUsage>,
    pub cost_usd: Option<f64>,
    #[serde(default)]
    pub partial_cost: bool,
    #[serde(default)]
    pub subscription: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TurnEnd {
    pub stop_reason: String,
    pub duration_ms: f64,
    #[serde(default)]
    pub usage: Option<TurnUsage>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct SentMessage {
    pub device_name: Option<String>,
    pub steered: bool,
    pub no_edit: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct MessageTurnMeta {
    pub at: Option<i64>,
    pub sent: SentMessage,
    pub turn_end: Option<TurnEnd>,
    pub images: Arc<[images::Picture]>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum WireMessage {
    User {
        text: String,
        #[serde(default)]
        at: Option<i64>,
        #[serde(flatten)]
        sent: SentMessage,
        #[serde(default)]
        images: Vec<images::Picture>,
        #[serde(default, rename = "turnEnd")]
        turn_end: Option<Box<TurnEnd>>,
    },
    Assistant {
        text: String,
        #[serde(default)]
        at: Option<i64>,
        #[serde(default, rename = "turnEnd")]
        turn_end: Option<Box<TurnEnd>>,
    },
    Marker {
        text: String,
        #[serde(default, rename = "roundBreak")]
        round_break: bool,
    },
    Subagent {
        #[serde(rename = "sessionId")]
        session_id: String,
    },
    Tool {
        title: String,
        body: String,
        info: Option<Box<crate::session::ToolInfo>>,
    },
    Permission {
        title: String,
        detail: String,
        approved: Option<bool>,
        #[serde(flatten)]
        review: Box<Review>,
    },
}

pub(crate) struct Host {
    connection: transport::Connection,
    sessions: HashMap<usize, RemoteSession>,
    pub(crate) ready: bool,
    native: bool,
    notifications: notifications::Tracker,
}

impl Host {
    pub(crate) fn browser_replies(&self) -> async_channel::WeakSender<CommandLine> {
        self.connection.commands.downgrade()
    }
}

impl CommandLine {
    pub(crate) fn browser_reply(id: usize, data: serde_json::Value) -> Self {
        Self {
            v: VERSION,
            id,
            // One-way callbacks are consumed before the settings request queue.
            request: Request::Service {
                service: "settings",
                token: 1,
                data,
            },
        }
    }
}

#[derive(Default)]
struct RemoteSession {
    anchors: Vec<Option<Box<str>>>,
    saw_snapshot: bool,
    permissions: BTreeMap<usize, String>,
    reviews: BTreeMap<usize, Arc<Review>>,
    turn_meta: BTreeMap<usize, Arc<MessageTurnMeta>>,
    selections: HashMap<String, ReviewState>,
    answering: HashMap<String, String>,
    more: bool,
    page_loading: bool,
    page_error: Option<String>,
    page_auto_loaded_at: Option<usize>,
    page_auto_cooldown: Option<std::time::Instant>,
    prompt: Option<crate::composer::Submission>,
}

struct ThreadFrame {
    from: usize,
    rows: Vec<WireRow>,
    append: Option<stream::ThreadAppend>,
    running: bool,
    more: bool,
}

struct ThreadChange {
    from: usize,
    prepended: usize,
}

impl RemoteSession {
    fn page_state(&self) -> OlderPageState {
        OlderPageState {
            has_more: self.more,
            loading: self.page_loading,
            error: self.page_error.clone(),
        }
    }

    fn finish_page(&mut self, from: usize, now: std::time::Instant) {
        if from == 0 {
            if self.page_loading {
                self.page_auto_cooldown = Some(now + AUTO_PAGE_COOLDOWN);
            }
            self.page_loading = false;
            self.page_error = None;
        }
    }

    fn fail_page(&mut self, error: &str) -> bool {
        if !self.page_loading {
            return false;
        }
        self.page_loading = false;
        self.page_error = Some(error.to_owned());
        true
    }

    fn clear_page(&mut self) {
        self.page_loading = false;
        self.page_error = None;
        self.page_auto_loaded_at = None;
        self.page_auto_cooldown = None;
    }

    fn can_auto_load(&self, msg_count: usize, now: std::time::Instant) -> bool {
        self.more
            && !self.page_loading
            && self.page_error.is_none()
            && self.page_auto_loaded_at != Some(msg_count)
            && self.page_auto_cooldown.is_none_or(|until| now >= until)
    }

    fn apply_thread(
        &mut self,
        session: &mut Session,
        frame: ThreadFrame,
        live: bool,
    ) -> Result<ThreadChange, &'static str> {
        let ThreadFrame {
            from,
            rows,
            append,
            running,
            more,
        } = frame;
        let old = session.messages.len();
        if from > old {
            return Err(if live {
                "snapshot_failed"
            } else {
                "Unexpected gap in test host thread"
            });
        }
        if let Some(append) = append {
            stream::validate_append(&append, session, &self.anchors, from, live)?;
            if from == old && rows.is_empty() {
                let changed_from = stream::apply_append_validated(&append, session);
                session.running = running;
                session.waiting = !self.permissions.is_empty();
                self.more = more;
                return Ok(ThreadChange {
                    from: changed_from,
                    prepended: 0,
                });
            }
            let append_index = stream::apply_append_validated(&append, session);
            let messages = self.map_rows(session, from, rows);
            let mut change = self.replace(session, from, messages, running, more)?;
            change.from = change.from.min(append_index);
            return Ok(change);
        }
        let messages = self.map_rows(session, from, rows);
        self.replace(session, from, messages, running, more)
    }

    fn map_rows(
        &mut self,
        session: &Session,
        from: usize,
        mut rows: Vec<WireRow>,
    ) -> Vec<WireMessage> {
        // Tool entries have no clock. Only time calls whose start this window observed.
        if self.saw_snapshot
            && rows
                .iter()
                .any(|r| matches!(r.message, WireMessage::Tool { info: Some(_), .. }))
        {
            let now = (time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as u64;
            self.observe_tool_times(session, from, &mut rows, now);
        }
        self.saw_snapshot = true;
        self.anchors.truncate(from);
        rows.into_iter()
            .map(|row| {
                self.anchors.push(row.anchor);
                row.message
            })
            .collect()
    }

    fn observe_tool_times(&self, session: &Session, from: usize, rows: &mut [WireRow], now: u64) {
        // Replacements can prepend history or reorder calls. Titles and indexes are not identities.
        let prior: HashMap<_, _> = self
            .anchors
            .iter()
            .zip(&session.messages)
            .skip(from)
            .filter_map(|(key, message)| match message {
                Message::Tool {
                    info: Some(info), ..
                } => Some((key.as_deref()?, info)),
                _ => None,
            })
            .collect();
        for row in rows {
            let Some(key) = row.anchor.as_deref().filter(|s| !s.is_empty()) else {
                continue;
            };
            let WireMessage::Tool {
                info: Some(info), ..
            } = &mut row.message
            else {
                continue;
            };
            let running = matches!(info.status.as_str(), "pending" | "in_progress");
            if let Some(old) = prior.get(key) {
                info.started_at = old.started_at;
                if !running && let Some(start) = old.started_at {
                    info.ended_at = old.ended_at.or_else(|| (now >= start).then_some(now));
                }
            } else if running && info.review.is_none() {
                info.started_at = Some(now);
            }
        }
    }

    fn replace(
        &mut self,
        session: &mut Session,
        from: usize,
        messages: Vec<WireMessage>,
        running: bool,
        more: bool,
    ) -> Result<ThreadChange, &'static str> {
        let old = session.messages.len();
        if from > old {
            return Err("Unexpected gap in test host thread");
        }
        let _ = self.permissions.split_off(&from);
        let prior_reviews = self.reviews.split_off(&from);
        let prior_turn_meta = self.turn_meta.split_off(&from);
        let mut next: Vec<_> = messages
            .into_iter()
            .enumerate()
            .map(|(offset, message)| match message {
                WireMessage::User {
                    text,
                    at,
                    sent,
                    images,
                    turn_end,
                } => {
                    if at.is_some()
                        || sent != SentMessage::default()
                        || turn_end.is_some()
                        || !images.is_empty()
                    {
                        let index = from + offset;
                        let meta = MessageTurnMeta {
                            at,
                            sent,
                            turn_end: turn_end.map(|end| *end),
                            images: images.into(),
                        };
                        let stored = prior_turn_meta
                            .get(&index)
                            .filter(|old| old.as_ref() == &meta)
                            .cloned()
                            .unwrap_or_else(|| Arc::new(meta));
                        self.turn_meta.insert(index, stored);
                    }
                    Message::User(text)
                }
                WireMessage::Assistant { text, at, turn_end } => {
                    if at.is_some() || turn_end.is_some() {
                        let index = from + offset;
                        let meta = MessageTurnMeta {
                            at,
                            turn_end: turn_end.map(|b| *b),
                            ..Default::default()
                        };
                        let stored = prior_turn_meta
                            .get(&index)
                            .filter(|old| old.as_ref() == &meta)
                            .cloned()
                            .unwrap_or_else(|| Arc::new(meta));
                        self.turn_meta.insert(index, stored);
                    }
                    Message::Assistant(text)
                }
                WireMessage::Marker { text, round_break } => Message::Marker { text, round_break },
                WireMessage::Subagent { session_id } => Message::Subagent { session_id },
                WireMessage::Tool { title, body, info } => Message::Tool {
                    title,
                    body,
                    info: info.map(Arc::from),
                    expanded: false,
                },
                WireMessage::Permission {
                    review,
                    title,
                    detail,
                    approved,
                } => {
                    if approved.is_none() {
                        self.permissions.insert(from + offset, review.entry.clone());
                    }
                    let index = from + offset;
                    let prior = prior_reviews.get(&index).filter(|old| {
                        old.as_ref() == review.as_ref()
                            && matches!(session.messages.get(index),
                                Some(Message::Permission { title: t, detail: d, approved: a })
                                if *t == title && *d == detail && *a == approved)
                    });
                    self.reviews
                        .insert(index, prior.cloned().unwrap_or_else(|| Arc::from(review)));
                    Message::Permission {
                        title,
                        detail,
                        approved,
                    }
                }
            })
            .collect();
        // A page prepends older messages. Inserting before the old list
        // lets GPUI shift the scroll anchor instead of jumping to the top.
        let extra = next.len().saturating_sub(old);
        let prepended = if self.more
            && from == 0
            && extra > 0
            && old > 0
            && session
                .messages
                .iter()
                .zip(&next[extra..])
                .all(|(a, b)| match (a, b) {
                    (
                        Message::Tool {
                            title: x,
                            body: y,
                            info: p,
                            ..
                        },
                        Message::Tool {
                            title: u,
                            body: v,
                            info: q,
                            ..
                        },
                    ) => x == u && y == v && p == q,
                    _ => a == b,
                }) {
            extra
        } else {
            0
        };
        let changed_from;
        if prepended > 0 {
            changed_from = from;
            session.invalidate_messages(from);
            next.truncate(prepended);
            session.messages.splice(0..0, next);
            session.list.splice(0..0, prepended);
        } else {
            for (old_row, new_row) in session.messages[from..].iter().zip(&mut next) {
                if let (
                    Message::Tool {
                        title: a,
                        expanded: open,
                        ..
                    },
                    Message::Tool {
                        title: b, expanded, ..
                    },
                ) = (old_row, new_row)
                    && a == b
                {
                    *expanded = *open;
                }
            }
            // Live prompts have explicit receipts. A page or an older user
            // entry arriving before that receipt cannot acknowledge a send.
            if session.live.session_key().is_none()
                && next.iter().any(|msg| matches!(msg, Message::User(_)))
                && let Some(prompt) = self.prompt.take()
            {
                if let Some(key) = prompt.reply_card {
                    session.reply_cards.settle(key, true);
                }
                if old == 0 {
                    session.started_at = Some(time::OffsetDateTime::now_utc());
                    session.title = prompt
                        .text
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .chars()
                        .take(64)
                        .collect();
                }
            }
            // Watch sends a complete snapshot, including the rows that were
            // just expanded by search. Keep the unchanged prefix and its UI
            // state. A new review can have the same human-readable text.
            let unchanged = session.messages[from..]
                .iter()
                .zip(&next)
                .enumerate()
                .take_while(|(offset, (before, after))| {
                    before == after
                        && (!matches!(before, Message::Permission { .. })
                            || prior_reviews.get(&(from + offset))
                                == self.reviews.get(&(from + offset)))
                        && prior_turn_meta.get(&(from + offset))
                            == self.turn_meta.get(&(from + offset))
                })
                .count();
            changed_from = from + unchanged;
            let count = from + next.len();
            if count < old {
                // The new tail can be rewritten before indexes see the shorter list.
                session.invalidate_message_history();
            } else {
                session.invalidate_messages(changed_from);
            }
            session.messages.truncate(changed_from);
            session.messages.extend(next.into_iter().skip(unchanged));
            if old != count {
                session
                    .list
                    .splice(old.min(count)..old, count.saturating_sub(old));
            }
            if changed_from < old.min(count) {
                session.list.remeasure_items(changed_from..old.min(count));
            }
        }
        session
            .reply_cards
            .reconcile(&session.messages, &self.anchors, from, prepended);
        session.running = running;
        session.waiting = !self.permissions.is_empty();
        self.selections.retain(|_, state| {
            self.permissions
                .keys()
                .any(|i| self.reviews.get(i).is_some_and(|r| state.matches(r)))
        });
        self.answering.retain(|entry, request| {
            self.permissions.iter().any(|(i, key)| {
                key == entry
                    && self.reviews.get(i).and_then(|r| r.request.as_ref()) == Some(request)
            })
        });
        self.more = more;
        Ok(ThreadChange {
            from: changed_from,
            prepended,
        })
    }
}

impl Host {
    /// A capture fixture has no Node child, credential store or project on disk.
    #[cfg(feature = "visual-tests")]
    pub(crate) fn fixture() -> (Self, async_channel::Receiver<CommandLine>) {
        let (commands, requests) = async_channel::bounded(32);
        let (_, events) = async_channel::bounded(1);
        let (_, exited) = async_channel::bounded(1);
        (
            Self {
                connection: transport::Connection {
                    commands,
                    events,
                    exited,
                },
                sessions: HashMap::new(),
                ready: false,
                native: false,
                notifications: notifications::Tracker::disabled(),
            },
            requests,
        )
    }

    pub(crate) fn has_more(&self, id: usize) -> bool {
        self.sessions.get(&id).is_some_and(|session| session.more)
    }

    pub(crate) fn page_state(&self, id: usize) -> OlderPageState {
        self.sessions
            .get(&id)
            .map(RemoteSession::page_state)
            .unwrap_or_default()
    }

    pub(crate) fn is_loading_page(&self, id: usize) -> bool {
        self.sessions
            .get(&id)
            .is_some_and(|session| session.page_loading)
    }

    pub(crate) fn message_index(&self, id: usize, anchor: &str) -> Option<usize> {
        self.sessions
            .get(&id)?
            .anchors
            .iter()
            .position(|key| key.as_deref() == Some(anchor))
    }

    pub(crate) fn message_anchor(&self, id: usize, index: usize) -> Option<&str> {
        self.sessions.get(&id)?.anchors.get(index)?.as_deref()
    }

    pub(crate) fn live_thoughts<'a>(
        &'a self,
        id: usize,
        session: &'a Session,
        start: usize,
    ) -> Option<impl Iterator<Item = (&'a str, &'a str, bool)>> {
        let state = self.sessions.get(&id)?;
        Some(live_thoughts_since(session, &state.anchors, start))
    }

    pub(crate) fn message_turn_meta(&self, id: usize, index: usize) -> Option<&MessageTurnMeta> {
        self.sessions
            .get(&id)?
            .turn_meta
            .get(&index)
            .map(Arc::as_ref)
    }
    pub(crate) fn pending_prompt(&self, id: usize) -> Option<String> {
        Some(self.sessions.get(&id)?.prompt.as_ref()?.displayed())
    }

    pub(crate) fn sending(&self, id: usize) -> bool {
        self.sessions
            .get(&id)
            .is_some_and(|state| state.prompt.is_some())
    }

    pub(crate) fn disconnected(&self) -> bool {
        self.connection.commands.is_closed()
    }
    pub(crate) fn permission(&self, id: usize, index: usize) -> Option<String> {
        let session = self.sessions.get(&id)?;
        session
            .permissions
            .get(&index)
            .filter(|entry| !session.answering.contains_key(*entry))
            .cloned()
    }
}

impl Workbench {
    #[cfg(all(test, feature = "visual-tests"))]
    pub(crate) fn fixture_native_host(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_update(Update::Native, window, cx).unwrap();
    }

    #[cfg(all(test, feature = "visual-tests"))]
    pub(crate) fn fixture_session_title(
        &mut self,
        session: &str,
        handle: &str,
        title: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_update(
            Update::SessionTitle {
                session: session.into(),
                handle: handle.into(),
                title: title.into(),
            },
            window,
            cx,
        )
        .unwrap();
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn fixture_update(
        &mut self,
        data: serde_json::Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let host = self.host.as_ref().unwrap();
        assert!(host.connection.exited.is_closed() && !host.disconnected());
        let update = serde_json::from_value(data).expect("invalid visual fixture");
        self.apply_update(update, window, cx)
            .expect("unhandled visual fixture");
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn has_older_page(&self) -> bool {
        self.host.as_ref().is_some_and(|h| h.has_more(self.active))
    }

    pub(crate) fn is_loading_older_page(&self, id: usize) -> bool {
        self.host.as_ref().is_some_and(|h| h.is_loading_page(id))
    }

    pub(crate) fn older_page_state(&self, id: usize) -> OlderPageState {
        self.host
            .as_ref()
            .map(|h| h.page_state(id))
            .unwrap_or_default()
    }

    pub(crate) fn load_older_page(&mut self, id: usize, cx: &mut Context<Self>) -> bool {
        let can_request = self.host.as_ref().is_some_and(|h| {
            let state = h.page_state(id);
            (state.has_more || state.error.is_some()) && !state.loading
        });
        if !can_request {
            return false;
        }
        if let Some(state) = self
            .host
            .as_mut()
            .and_then(|host| host.sessions.get_mut(&id))
        {
            state.page_auto_loaded_at = None;
            state.page_auto_cooldown = None;
        }
        self.send_host_for(id, Request::Page, cx)
    }

    pub(crate) fn maybe_auto_load_older_page(&mut self, id: usize, cx: &mut Context<Self>) -> bool {
        if self.active != id || self.page != Page::Chat || self.search_reveal_active(id) {
            return false;
        }
        let Some(session) = self.sessions.get(id) else {
            return false;
        };
        if session.is_draft()
            || session.messages.is_empty()
            || (self.live.is_some() && !session.live.current())
        {
            return false;
        }
        let msg_count = session.messages.len();
        let list = &session.list;
        let max_y = list.max_offset_for_scrollbar().y;
        let near_top = if max_y > gpui::px(2.0) {
            if list.is_following_tail() {
                return false;
            }
            let cur_y = -list.scroll_px_offset_for_scrollbar().y;
            cur_y <= gpui::px(160.0) || list.logical_scroll_top().item_ix <= 1
        } else {
            // Short non-scrollable thread: allow one older page on explicit upward scroll.
            true
        };
        if !near_top {
            return false;
        }
        let now = std::time::Instant::now();
        let can_auto = self.host.as_ref().is_some_and(|host| {
            host.sessions
                .get(&id)
                .is_some_and(|state| state.can_auto_load(msg_count, now))
        });
        if !can_auto {
            return false;
        }
        if self.send_host_for(id, Request::Page, cx) {
            if let Some(state) = self
                .host
                .as_mut()
                .and_then(|host| host.sessions.get_mut(&id))
            {
                state.page_auto_loaded_at = Some(msg_count);
            }
            return true;
        }
        false
    }

    pub(super) fn clear_page_state(&mut self, id: usize) {
        if let Some(state) = self
            .host
            .as_mut()
            .and_then(|host| host.sessions.get_mut(&id))
        {
            state.clear_page();
        }
    }

    pub(super) fn page_failed(&mut self, id: usize, error: &str, cx: &mut Context<Self>) {
        let live_current = self.live.is_none()
            || self
                .sessions
                .get(id)
                .is_some_and(|session| session.live.current());
        if !live_current {
            return;
        }
        let Some(state) = self
            .host
            .as_mut()
            .and_then(|host| host.sessions.get_mut(&id))
        else {
            return;
        };
        if !state.fail_page(error) {
            return;
        }
        let reveal_handled = self.search_page_failed(id, cx);
        if !reveal_handled && (self.active != id || self.page != Page::Chat) {
            self.notice(page_error_label(error, self.theme), cx);
        }
    }

    pub(crate) fn connect_host(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.connect_host_with(None, window, cx);
    }

    pub(crate) fn connect_host_with(
        &mut self,
        startup: Option<StartupHost>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_remote_workspace() {
            self.reconnect_remote_workspace(window, cx);
            return;
        }
        if self.host.is_none() && self.live.is_some() {
            self.begin_startup(window, cx);
        }
        if let Some(live) = &mut self.live {
            live.error = None;
            live.agents = None;
            live.discovering = true;
            live.default_agent = None;
            if self.sessions[self.active].is_draft() {
                self.sessions[self.active].agent = live::mark("");
            }
            #[cfg(feature = "visual-tests")]
            if let Some(profile) = &live.isolated_profile {
                let connection = transport::isolated(profile, self.theme.zh);
                self.bind_host(connection, false, window, cx);
                return;
            }
        } else {
            self.sessions[self.active].agent = crate::session::FAKE_AGENT;
        }
        let allow_notifications = self.live.is_some() && !self.demo && cfg!(not(test));
        if let Some(StartupHost(connection)) = startup {
            self.bind_host_inner(connection, allow_notifications, false, window, cx);
            return;
        }
        let target = if self.live.is_some() {
            live_target(self.live_settings.launch_language())
        } else {
            transport::Target::Test
        };
        self.bind_host(transport::connect(target), allow_notifications, window, cx);
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn prepare_isolated_host(
        &mut self,
        profile: &tempfile::TempDir,
        cx: &mut Context<Self>,
    ) {
        assert!(self.host.is_none() && self.live.is_none() && !self.demo);
        self.live.get_or_insert_default().isolated_profile = Some(profile.path().to_owned());
        self.sessions[self.active].agent = live::mark("");
        self.onboarding = Some(Default::default());
        cx.notify();
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn stop_isolated_host(&self) -> async_channel::Receiver<Result<(), &'static str>> {
        self.shutdown
            .stop_isolated(&self.host.as_ref().unwrap().connection)
    }

    fn bind_remote_host(
        &mut self,
        connection: transport::Connection,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.bind_host_inner(connection, false, false, window, cx);
    }

    fn bind_host(
        &mut self,
        connection: transport::Connection,
        allow_notifications: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.bind_host_inner(connection, allow_notifications, true, window, cx);
    }

    fn bind_host_inner(
        &mut self,
        connection: transport::Connection,
        allow_notifications: bool,
        track_shutdown: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if track_shutdown {
            self.shutdown.track(&connection);
        }
        let events = connection.events.clone();
        self.stream_paint = Default::default();
        self.host = Some(Host {
            connection,
            sessions: HashMap::new(),
            ready: false,
            native: false,
            notifications: if allow_notifications {
                notifications::Tracker::enabled()
            } else {
                notifications::Tracker::disabled()
            },
        });
        if allow_notifications {
            let weak = cx.weak_entity();
            let handle = window.window_handle();
            cx.on_system_notification_response(move |response, cx| {
                let tag = response.tag;
                let _ = handle.update(cx, |_, window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.handle_system_notification_response(tag.as_ref(), window, cx);
                    });
                });
            });
        }
        cx.spawn_in(window, async move |weak, cx| {
            while let Ok(event) = events.recv().await {
                let Some(view) = weak.upgrade() else { break };
                let mut closed = event.is_err();
                if cx
                    .update(|window, cx| {
                        view.update(cx, |this, cx| {
                            if !this
                                .host
                                .as_ref()
                                .is_some_and(|h| events.same_channel(&h.connection.events))
                            {
                                closed = true;
                                return;
                            }
                            if let Err(reason) = event
                                .and_then(|response| this.apply_update(response.update, window, cx))
                            {
                                closed = true;
                                this.stream_paint = Default::default();
                                if let Some(host) = &mut this.host {
                                    host.ready = false;
                                    host.connection.close();
                                    for state in host.sessions.values_mut() {
                                        state.clear_page();
                                    }
                                }
                                this.clear_search_reveal();
                                this.requests.disconnected();
                                this.working_diff_disconnected();
                                if this.live.is_some() {
                                    this.disconnect_services();
                                    if this.is_remote_workspace() {
                                        this.live_review.set_remote_workspace(true);
                                    }
                                }
                                if let Some(live) = &mut this.live {
                                    live.error.get_or_insert_with(|| reason.to_owned());
                                }
                                for id in 0..this.sessions.len() {
                                    let recovering = this.sessions[id].queue.interrupted();
                                    for message in recovering.into_iter().rev() {
                                        this.return_submission(id, message, window, cx);
                                    }
                                    this.sessions[id].stash.discard_interrupted();
                                    this.restore_prompt(id, window, cx);
                                    this.sessions[id].running = false;
                                    this.sessions[id].finish_context_read(true);
                                    this.sessions[id].side_chat.disconnected();
                                    this.sessions[id].live.disconnect();
                                }
                                let message = this.live.as_ref().map_or(reason, |live| {
                                    live::label(live.error.as_deref().unwrap_or(reason), this.theme)
                                });
                                this.notice(message, cx);
                            }
                        })
                    })
                    .is_err()
                    || closed
                {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn restore_prompt(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self
            .host
            .as_mut()
            .and_then(|host| host.sessions.get_mut(&id))
            .and_then(|state| state.prompt.take())
        else {
            return;
        };
        self.sessions[id].running = false;
        self.return_submission(id, draft, window, cx);
    }

    fn apply_update(
        &mut self,
        update: Update,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        if self.live.is_some() {
            match &update {
                Update::Side { id, epoch, .. }
                | Update::ThreadMedia { id, epoch, .. }
                | Update::SideAck { id, epoch, .. }
                | Update::Context { id, epoch, .. }
                | Update::Requests { id, epoch, .. } => {
                    let row = self.sessions.get(*id).ok_or("invalid_session_id")?;
                    if !row.live.accepts_panel(*epoch) {
                        return Ok(());
                    }
                }
                Update::Records { .. } | Update::WorkingDiff { .. } => {
                    return Err("unsupported_version");
                }
                _ => {}
            }
        }
        let Some(host) = &mut self.host else {
            return Err("Unexpected test host response");
        };
        match update {
            Update::Native => host.native = true,
            Update::Quiescent { .. } => return Err("unsupported_version"),
            Update::ShowWindow => notifications::activate_notification_window(window, cx),
            Update::Ready if self.live.is_none() => host.ready = true,
            Update::Ready => return Err("unsupported_version"),
            Update::Service(frame) => self.receive_service(frame, window, cx)?,
            Update::ServiceBinary(frame) => self.receive_service_binary(frame, cx)?,
            Update::Catalog { .. }
            | Update::Agents { .. }
            | Update::Project { .. }
            | Update::Created { .. }
            | Update::Agent { .. }
            | Update::Accepted { .. }
            | Update::Summary { .. }
            | Update::SessionTitle { .. }
            | Update::Failure(_) => {
                let notification_seed = match &update {
                    Update::Catalog { .. } => Some(None),
                    Update::Created { id, .. } => Some(Some(*id)),
                    _ => None,
                };
                let check_summary = matches!(&update, Update::Summary { .. });
                let streaming = self.settings.power_saving
                    && matches!(&update, Update::Summary { session } if session.is_streaming(self));
                let is_catalog = matches!(&update, Update::Catalog { .. });
                self.apply_live_update(update, window, cx)?;
                if is_catalog {
                    self.clear_remote_settings_failure();
                }
                match notification_seed {
                    Some(None) => self.seed_live_notification_catalog(),
                    Some(Some(id)) => self.seed_live_notification_session(id),
                    None if check_summary => self.check_live_summary_notifications(window, cx),
                    None => {}
                }
                if streaming {
                    if window.is_visible() {
                        self.redraw_stream(true, cx);
                    }
                    return Ok(());
                }
            }
            Update::WorkingDiff { id, token, result } => {
                self.receive_working_diff(id, token, result);
            }
            Update::ThreadMedia {
                id, token, result, ..
            } => {
                self.receive_thread_image(id, token, result, cx);
            }
            Update::Side { id, chat, .. } => {
                let session = self
                    .sessions
                    .get_mut(id)
                    .ok_or("Unknown side chat session")?;
                session.side_chat.chat = chat;
            }
            Update::SideAck { id, token, ok, .. } => {
                if !host.sessions.contains_key(&id) || id >= self.sessions.len() {
                    return Err("Unknown side chat operation");
                }
                self.side_ack(id, token, ok, window, cx);
            }
            Update::Context { id, failed, .. } => {
                self.sessions
                    .get_mut(id)
                    .ok_or("Unknown test host session")?
                    .finish_context_read(failed);
            }
            Update::Requests {
                id, token, page, ..
            } => {
                if self.requests.receive(id, token, page) {
                    self.reload_raw(cx);
                }
            }
            Update::Records {
                id,
                token,
                text,
                omitted,
            } => self.requests.records(id, token, text, omitted),
            Update::Error {
                id,
                error,
                token,
                entry,
            } => {
                if let Some(live) = &mut self.live {
                    live.error = Some(error);
                    return Err("host_start_failed");
                }
                if let Some(id) = id {
                    let session = self
                        .sessions
                        .get_mut(id)
                        .ok_or("Unknown test host session")?;
                    if let Some(token) = token {
                        if let Some(message) = session.queue.pending.remove(&token) {
                            self.return_submission(id, message, window, cx);
                        }
                    } else if let Some(entry) = entry {
                        session.queue.editing.remove(&entry);
                        if let Some(state) = host.sessions.get_mut(&id) {
                            state.review_failed(&entry, session);
                        }
                    } else {
                        let page_failed = host
                            .sessions
                            .get_mut(&id)
                            .is_some_and(|state| state.fail_page(&error));
                        session.stash.discard_interrupted();
                        self.restore_prompt(id, window, cx);
                        if page_failed {
                            let _ = self.search_page_failed(id, cx);
                        }
                    }
                }
                self.notice(
                    review::error_label(&error, self.theme)
                        .unwrap_or(&error)
                        .to_owned(),
                    cx,
                );
            }
            Update::Queued { id, token, entry } => {
                let session = self
                    .sessions
                    .get_mut(id)
                    .ok_or("Unknown test host session")?;
                if let Some(message) = session.queue.pending.get_mut(&token)
                    && let Some(key) = message.reply_card.take()
                {
                    session.reply_cards.settle(key, true);
                }
                session.queue.accept(token, entry);
            }
            Update::Removed { id, entry } => {
                let session = self
                    .sessions
                    .get_mut(id)
                    .ok_or("Unknown test host session")?;
                if let Some(message) = session.queue.editing.remove(&entry) {
                    self.return_submission(id, message, window, cx);
                }
            }
            Update::Thread {
                id,
                epoch,
                from,
                messages,
                append,
                info,
                running,
                more,
                queue,
                paused,
                pending_inter_session,
            } => {
                let session = self
                    .sessions
                    .get_mut(id)
                    .ok_or("Unknown test host session")?;
                let was_synced = self.live.is_some() && session.live.current();
                if self.live.is_some() {
                    if !session.live.accept(epoch, from)? {
                        return Ok(());
                    }
                    if info.as_ref().is_none_or(|info| info.status.is_none()) {
                        return Err("unsupported_version");
                    }
                }
                let state = host
                    .sessions
                    .get_mut(&id)
                    .ok_or("Unwatched test host session")?;
                let was_in_turn = session.running || session.waiting;
                let finished = session.running && !running;
                let streaming = running
                    && session.running
                    && !session.waiting
                    && state.permissions.is_empty()
                    && (self.live.is_none() || was_synced)
                    && info.as_ref().is_none_or(|i| {
                        i.status
                            .is_none_or(|status| status == live::Status::Running)
                    });
                let text_only = streaming
                    && append.is_some()
                    && messages.is_empty()
                    && from == session.messages.len()
                    && info
                        .as_ref()
                        .is_none_or(|info| session.same_sidebar_info(info));
                let change = state.apply_thread(
                    session,
                    ThreadFrame {
                        from,
                        rows: messages,
                        append,
                        running,
                        more,
                    },
                    self.live.is_some(),
                )?;
                state.finish_page(from, std::time::Instant::now());
                let pending = self
                    .live
                    .is_some()
                    .then(|| notifications::pending_keys(state));
                let thought_start = self.live.is_some().then(|| {
                    let previous = self
                        .thread_insights
                        .rows
                        .get(&id)
                        .filter(|_| was_synced && change.prepended == 0);
                    live_thought_start(session, from, previous)
                });
                session.live.permissions = state.permissions.len();
                let now_in_turn = running
                    || info.as_ref().is_some_and(|i| {
                        matches!(
                            i.status,
                            Some(live::Status::Running | live::Status::AwaitingPermission)
                        )
                    });
                if let Some(info) = info {
                    session.apply_host_info(*info);
                }
                session.queue.replace(queue, paused);
                session.inter_session_queue.replace(pending_inter_session);
                self.thread.changed(id, change.from, change.prepended);
                if finished && (self.active != id || self.page != Page::Chat) {
                    session.unread = true;
                }
                if change.prepended > 0 {
                    self.find_messages_prepended(id, change.prepended);
                }
                if finished {
                    self.finish_interruption(id, window, cx);
                }
                self.update_request_panel(id, cx);
                if let Some(pending) = pending.as_deref() {
                    self.handle_live_thread_notification(
                        id,
                        was_synced,
                        change.prepended > 0,
                        pending,
                        window,
                        cx,
                    );
                }
                if let Some(start) = thought_start {
                    self.on_live_thread_thoughts_updated(
                        id,
                        was_synced,
                        was_in_turn || now_in_turn,
                        change.prepended > 0,
                        start,
                        cx,
                    );
                }
                if self.live.is_some() {
                    self.search_thread_loaded(id, from, change.prepended, window, cx);
                    self.reconcile_live_review_html(cx);
                }
                if self.live.is_some() && self.page == Page::Overview && !self.sessions[id].waiting
                {
                    self.sync_live_sessions(cx);
                }
                if streaming
                    && self.settings.power_saving
                    && change.prepended == 0
                    && !self.sessions[id].waiting
                    && self.sessions[id].live.permissions == 0
                {
                    if window.is_visible() {
                        self.redraw_stream(!text_only, cx);
                    }
                    return Ok(());
                }
                if text_only {
                    self.redraw_chat(cx);
                    return Ok(());
                }
            }
        }
        self.stream_paint.clear_pending();
        cx.notify();
        Ok(())
    }

    pub(crate) fn load_context(&mut self, cx: &mut Context<Self>) {
        // The host owns the freshness window and pushes categories as patches.
        let session = &self.sessions[self.active];
        if self.host.is_none()
            || (self.live.is_some()
                && (!session.live.current()
                    || session.host_info.status != Some(live::Status::Ready)))
            || session.running
            || session.reading_context
            || session.host_info.context_size.is_none()
            || session
                .host_info
                .context
                .as_ref()
                .is_some_and(|r| r.loading)
        {
            return;
        }
        if self.send_host(Request::Context, cx) {
            self.sessions[self.active].begin_context_read();
        }
    }

    pub(crate) fn native_host(&self) -> bool {
        self.host.as_ref().is_some_and(|host| host.native)
    }

    pub(crate) fn sync_host_visibility(&mut self, visible: bool, cx: &mut Context<Self>) {
        if !self.services_ready() {
            return;
        }
        let (Some(host), Some(live)) = (&self.host, &mut self.live) else {
            return;
        };
        // Keep only the latest transition if the command queue is full. A lost
        // restore would leave the foreground replica on the hidden cadence.
        let commands = host.connection.commands.clone();
        live.visibility = Some(cx.spawn(async move |_, _| {
            // A disconnected host no longer owns a replica to update.
            let _ = commands
                .send(CommandLine {
                    v: VERSION,
                    id: 0,
                    request: Request::Visibility { visible },
                })
                .await;
        }));
    }

    pub(crate) fn send_host(&mut self, request: Request, cx: &mut Context<Self>) -> bool {
        self.send_host_for(self.active, request, cx)
    }

    pub(crate) fn send_host_for(
        &mut self,
        id: usize,
        request: Request,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_remote_workspace() {
            match self.check_remote_request(&request) {
                remote::RemoteGate::Allow => {}
                remote::RemoteGate::IgnoreSilently => return false,
                remote::RemoteGate::Deny(message) => {
                    self.notice(message, cx);
                    return false;
                }
            }
        }
        let request = match self.live_request(id, request) {
            Ok(request) => request,
            Err(code) => {
                self.notice(live::label(&code, self.theme), cx);
                return false;
            }
        };
        let Some(host) = &mut self.host else {
            return false;
        };
        let t = self.theme;
        if host.disconnected() {
            self.notice(
                if self.live.is_some() {
                    live::label("Agent host disconnected", t)
                } else {
                    t.tr(
                        "Test host disconnected. Restart the preview.",
                        "测试主机已断开，请重新启动预览。",
                    )
                },
                cx,
            );
            return false;
        }
        if let Request::Prompt { text: message }
        | Request::Queue { text: message, .. }
        | Request::Create { text: message, .. } = &request
            && message.text.encode_utf16().count() > MAX_PROMPT_UNITS
        {
            self.notice(
                t.tr("Message exceeds the host limit.", "消息超过主机长度限制。"),
                cx,
            );
            return false;
        }
        let creating = match &request {
            Request::Create {
                epoch, worktree, ..
            } => Some((*epoch, worktree.is_some())),
            _ => None,
        };
        let prompt = if let Request::Prompt { text } | Request::Create { text, .. } = &request {
            Some(text.clone())
        } else {
            None
        };
        let cancelling = matches!(&request, Request::Cancel);
        let paging = matches!(&request, Request::Page);
        if paging && host.is_loading_page(id) {
            return false;
        }
        let answering = match &request {
            Request::Choose { entry, request, .. } => Some((entry.clone(), request.clone())),
            _ => None,
        };
        if host
            .connection
            .commands
            .try_send(CommandLine {
                v: VERSION,
                id,
                request,
            })
            .is_err()
        {
            self.notice(
                t.tr(
                    "Host unavailable. Request was not sent.",
                    "主机暂时不可用，请求未发送。",
                ),
                cx,
            );
            return false;
        }
        let state = host.sessions.entry(id).or_default();
        if let Some((epoch, creating_worktree)) = creating {
            self.sessions[id].live.begin_creation(epoch);
            self.sessions[id]
                .live
                .set_launching_worktree(creating_worktree);
        }
        if let Some((entry, request)) = answering {
            state.answering.insert(entry, request);
        }
        if let Some(text) = prompt {
            state.prompt = Some(text);
            self.sessions[id]
                .list
                .set_follow_mode(self.settings.follow_mode());
        }
        if paging {
            state.page_loading = true;
            state.page_error = None;
            cx.notify();
        }
        if cancelling && let Some(key) = self.sessions[id].live.session_key() {
            host.notifications.mark_cancelled(key);
        }
        true
    }
}

fn live_thought_start(
    session: &Session,
    from: usize,
    previous: Option<&crate::thread_insights::SessionInsights>,
) -> usize {
    // The wire boundary also covers anchor-only changes that message equality misses.
    // Its predecessor may just have finished when another row arrived or the turn ended.
    if previous.is_some_and(|row| {
        row.thread_thoughts_seeded
            && session
                .live
                .live_handle()
                .is_none_or(|handle| row.handle == handle)
    }) {
        from.saturating_sub(1)
    } else {
        0
    }
}

fn live_thoughts_since<'a>(
    session: &'a Session,
    anchors: &'a [Option<Box<str>>],
    start: usize,
) -> impl Iterator<Item = (&'a str, &'a str, bool)> {
    session
        .messages
        .iter()
        .enumerate()
        .skip(start)
        .filter_map(move |(idx, msg)| {
            let Message::Tool {
                title,
                body,
                info: None,
                ..
            } = msg
            else {
                return None;
            };
            let anchor = anchors.get(idx)?.as_deref()?;
            (title == "Thinking" && !anchor.is_empty()).then_some((
                anchor,
                body.as_str(),
                !session.running || idx + 1 < session.messages.len(),
            ))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::thread_insights::{SessionInsights, model::detect_newly_finished_thought};
    use gpui::{ListOffset, px};

    #[test]
    fn startup_host_requires_a_live_launch_and_keeps_the_language_override() {
        let target = |args: &str| {
            let options =
                crate::Options::parse(args.split_whitespace().map(str::to_owned)).unwrap();
            StartupHost::target(&options)
        };
        for args in [
            "--local",
            "--demo",
            "--welcome",
            "--empty",
            "--history",
            "--permissions",
        ] {
            assert!(target(args).is_none(), "{args}");
        }
        #[cfg(not(feature = "bundled-host"))]
        assert!(target("--test-host").is_none());
        assert!(matches!(
            target("--live"),
            Some(transport::Target::Live { .. })
        ));
        for (args, zh) in [("--live --zh", true), ("--live --en", false)] {
            assert!(matches!(
                target(args),
                Some(transport::Target::LiveWithLanguage { launch_zh, .. }) if launch_zh == zh
            ));
        }
    }

    fn thread() -> (RemoteSession, Session) {
        (
            RemoteSession::default(),
            Session::new("test".into(), "New session", "ClaudeMark", vec![]),
        )
    }

    #[test]
    fn working_file_comparison_round_trips_separately_from_thread_changes() {
        let command = CommandLine {
            v: VERSION,
            id: 7,
            request: Request::WorkingDiff {
                token: 3,
                path: "src/clock.ts".into(),
            },
        };
        assert_eq!(
            serde_json::to_value(command).unwrap(),
            serde_json::json!({
                "op": "workingdiff", "v": 1, "id": 7, "token": 3, "path": "src/clock.ts"
            })
        );
        let response: Response = serde_json::from_str(
            r#"{"v":1,"op":"workingdiff","id":7,"token":3,"result":{"kind":"same"}}"#,
        )
        .unwrap();
        assert!(matches!(
            response.update,
            Update::WorkingDiff {
                id: 7,
                token: 3,
                result: crate::thread::WorkingDiff::Same
            }
        ));
    }

    #[test]
    fn thread_images_request_only_a_reference_on_the_bound_row() {
        let wire = serde_json::to_value(CommandLine {
            v: VERSION,
            id: 7,
            request: Request::ThreadMedia {
                token: 25,
                source: images::Source::Entry {
                    entry: "call".into(),
                    index: 2,
                },
            },
        })
        .unwrap();
        assert_eq!(
            wire,
            serde_json::json!({
                "v": 1, "op":"threadmedia", "id":7, "token":25,
                "source":{"kind":"entry","entry":"call","index":2}
            })
        );
        let response: Response = serde_json::from_value(serde_json::json!({
            "v":1, "op":"threadmedia", "id":7, "epoch":3, "token":25,
            "result":{"status":"too_large","size":11000000}
        }))
        .unwrap();
        assert!(matches!(
            response.update,
            Update::ThreadMedia {
                id: 7,
                epoch: Some(3),
                token: 25,
                result: images::MediaResult::TooLarge
            }
        ));
    }

    #[test]
    fn side_commands_are_distinct_from_main_turns() {
        let wire = |request| {
            serde_json::to_value(CommandLine {
                v: VERSION,
                id: 2,
                request,
            })
            .unwrap()
        };
        let ask = wire(Request::SideAsk {
            token: 8,
            question: "Why?".into(),
            quote: None,
            images: Vec::new(),
            agent: None,
            model: None,
            effort: None,
            fast: None,
            mode: None,
        });
        assert_eq!(
            ask,
            serde_json::json!({"v":1, "id":2, "token":8, "op":"sideask", "question":"Why?"})
        );
        let ask_agent = wire(Request::SideAsk {
            token: 8,
            question: "Why?".into(),
            quote: None,
            images: Vec::new(),
            agent: Some("claude-code".into()),
            model: Some("claude-sonnet-4-6".into()),
            effort: Some("high".into()),
            fast: Some(true),
            mode: Some("steer".into()),
        });
        assert_eq!(
            ask_agent,
            serde_json::json!({
                "v":1,
                "id":2,
                "token":8,
                "op":"sideask",
                "question":"Why?",
                "agent":"claude-code",
                "model":"claude-sonnet-4-6",
                "effort":"high",
                "fast":true,
                "mode":"steer"
            })
        );
        let ask_images = wire(Request::SideAsk {
            token: 8,
            question: String::new(),
            quote: None,
            images: vec![crate::sidechat::SideImageInput {
                mime_type: "image/png".into(),
                data: Some("AAAA".into()),
                blob: None,
                name: Some("bug.png".into()),
                thumb: None,
            }],
            agent: None,
            model: None,
            effort: None,
            fast: None,
            mode: None,
        });
        assert_eq!(
            ask_images,
            serde_json::json!({
                "v":1,
                "id":2,
                "token":8,
                "op":"sideask",
                "question":"",
                "images":[{"mimeType":"image/png","data":"AAAA","name":"bug.png"}]
            })
        );
        assert_eq!(
            wire(Request::SideClear {
                token: 9,
                undo: true
            })["op"],
            "sideclear"
        );
        assert_eq!(
            wire(Request::SideUnqueue {
                token: 10,
                entry: "queued".into()
            })["op"],
            "sideunqueue"
        );
        assert_eq!(wire(Request::SideStop { token: 11 })["op"], "sidestop");
        let response: Response = serde_json::from_value(serde_json::json!({
            "v":1, "op":"sideack", "id":2, "token":8, "ok":false
        }))
        .unwrap();
        assert!(matches!(
            response.update,
            Update::SideAck {
                id: 2,
                token: 8,
                ok: false,
                epoch: None,
            }
        ));
    }

    fn question(id: &str, approved: Option<bool>) -> WireMessage {
        WireMessage::Permission {
            review: Box::new(Review {
                entry: id.into(),
                ..Default::default()
            }),
            title: "Allow edit?".into(),
            detail: "test.rs".into(),
            approved,
        }
    }

    #[test]
    fn history_anchors_distinguish_duplicates_and_follow_suffix_replacements() {
        let (mut state, session) = thread();
        let row = |key: &str| {
            serde_json::from_value(serde_json::json!({
                "kind": "assistant", "anchor": key, "text": "Same reply"
            }))
            .unwrap()
        };
        let _ = state.map_rows(&session, 0, vec![row("one"), row("two")]);
        let _ = state.map_rows(&session, 1, vec![row("three")]);
        assert_eq!(state.anchors[0].as_deref(), Some("one"));
        assert_eq!(state.anchors[1].as_deref(), Some("three"));
        let _ = state.map_rows(&session, 0, vec![row("earlier"), row("one"), row("three")]);
        assert_eq!(state.anchors[1].as_deref(), Some("one"));
        assert_eq!(state.anchors[2].as_deref(), Some("three"));
    }

    #[test]
    fn subagent_entries_survive_streaming_replacement_and_history_prepend() {
        let (mut state, mut session) = thread();
        let row = |id: &str| {
            serde_json::from_value(serde_json::json!({
                "kind": "subagent", "sessionId": id, "anchor": id
            }))
            .unwrap()
        };
        let frame = |from, rows, more| ThreadFrame {
            from,
            rows,
            append: None,
            running: true,
            more,
        };
        state
            .apply_thread(&mut session, frame(0, vec![row("first")], true), true)
            .unwrap();
        state
            .apply_thread(&mut session, frame(1, vec![row("pending")], true), true)
            .unwrap();
        state
            .apply_thread(&mut session, frame(1, vec![row("second")], true), true)
            .unwrap();
        let page = state
            .apply_thread(
                &mut session,
                frame(0, vec![row("old"), row("first"), row("second")], false),
                true,
            )
            .unwrap();
        assert_eq!(page.prepended, 1);
        assert_eq!(session.list.item_count(), 3);
        for (ix, id) in ["old", "first", "second"].iter().enumerate() {
            assert_eq!(state.anchors[ix].as_deref(), Some(*id));
            assert!(
                matches!(&session.messages[ix], Message::Subagent { session_id } if session_id == id)
            );
        }
    }

    #[test]
    fn tool_times_follow_observed_calls_across_thread_rewrites() {
        let (mut state, mut session) = thread();
        let row = |anchor: Option<&str>, status| {
            serde_json::from_value(serde_json::json!({
                "kind": "tool", "anchor": anchor, "title": "Same", "body": "",
                "info": {
                    "kind": "execute", "mcpDisplay": {}, "status": status,
                    "changes": [], "startedAt": 1, "endedAt": 2
                }
            }))
            .unwrap()
        };
        let frame = |from, rows| ThreadFrame {
            from,
            rows,
            append: None,
            running: true,
            more: false,
        };
        let times = |session: &Session, ix: usize| {
            let Message::Tool {
                info: Some(info), ..
            } = &session.messages[ix]
            else {
                panic!("expected tool");
            };
            assert_eq!(info.kind, "execute");
            assert_eq!(info.display_kind(), "other");
            (info.started_at, info.ended_at)
        };
        let initial = frame(0, vec![row(Some("old"), "in_progress")]);
        state.apply_thread(&mut session, initial, true).unwrap();
        assert_eq!(times(&session, 0), (None, None));
        let pending = frame(
            1,
            vec![row(Some("new"), "pending"), row(None, "in_progress")],
        );
        state.apply_thread(&mut session, pending, true).unwrap();
        let (Some(start), None) = times(&session, 1) else {
            panic!("missing start");
        };
        assert_eq!(times(&session, 2), (None, None));
        let rewritten = || {
            frame(
                0,
                vec![
                    row(Some("new"), "failed"),
                    row(Some("other"), "completed"),
                    row(Some("old"), "completed"),
                ],
            )
        };
        state.apply_thread(&mut session, rewritten(), true).unwrap();
        let elapsed = times(&session, 0);
        assert_eq!(elapsed.0, Some(start));
        assert!(elapsed.1.is_some_and(|end| end >= start));
        assert_eq!(times(&session, 1), (None, None));
        assert_eq!(times(&session, 2), (None, None));
        let replay = state.apply_thread(&mut session, rewritten(), true).unwrap();
        assert_eq!(replay.from, 3);
        assert_eq!(times(&session, 0), elapsed);
    }

    #[test]
    fn incremental_answers_retain_the_other_pending_entry() {
        let (mut state, mut session) = thread();
        state
            .replace(
                &mut session,
                0,
                vec![question("a", None), question("b", None)],
                true,
                false,
            )
            .unwrap();
        state
            .replace(
                &mut session,
                1,
                vec![question("b", Some(false))],
                true,
                false,
            )
            .unwrap();
        assert!(session.waiting);
        assert_eq!(state.permissions, BTreeMap::from([(0, "a".into())]));
        state
            .replace(
                &mut session,
                0,
                vec![question("a", Some(true)), question("b", Some(false))],
                false,
                false,
            )
            .unwrap();
        assert!(!session.waiting);
        assert!(!session.running);
        assert_eq!(session.list.item_count(), 2);
        assert!(state.permissions.is_empty());
    }

    #[test]
    fn history_pages_move_the_anchor_and_pending_entry_together() {
        let (mut state, mut session) = thread();
        let tool = || WireMessage::Tool {
            info: None,
            title: "Read".into(),
            body: "test.rs".into(),
        };
        state
            .replace(
                &mut session,
                0,
                vec![tool(), question("a", None)],
                true,
                true,
            )
            .unwrap();
        if let Message::Tool { expanded, .. } = &mut session.messages[0] {
            *expanded = true;
        }
        session.list.scroll_to(ListOffset {
            item_ix: 1,
            offset_in_item: px(8.),
        });
        let n = state
            .replace(
                &mut session,
                0,
                vec![
                    WireMessage::User {
                        text: "earlier".into(),
                        at: None,
                        sent: SentMessage::default(),
                        images: Vec::new(),
                        turn_end: None,
                    },
                    tool(),
                    question("a", None),
                ],
                true,
                false,
            )
            .unwrap();
        assert_eq!(n.prepended, 1);
        assert_eq!(n.from, 0);
        let anchor = session.list.logical_scroll_top();
        assert_eq!(anchor.item_ix, 2);
        assert_eq!(anchor.offset_in_item, px(8.));
        assert_eq!(state.permissions, BTreeMap::from([(2, "a".into())]));
        assert!(matches!(
            session.messages[1],
            Message::Tool { expanded: true, .. }
        ));
        assert!(!state.more);
        assert!(!session.list.is_following_tail());
    }

    #[test]
    fn watching_again_keeps_open_steps_but_replaces_a_changed_review() {
        let (mut state, mut session) = thread();
        let snapshot = |id| {
            vec![
                WireMessage::Tool {
                    title: "Read".into(),
                    body: "file.rs".into(),
                    info: None,
                },
                WireMessage::Tool {
                    title: "Edit".into(),
                    body: "new contents".into(),
                    info: None,
                },
                question(id, None),
            ]
        };
        state
            .replace(&mut session, 0, snapshot("first"), true, false)
            .unwrap();
        if let Message::Tool { expanded, .. } = &mut session.messages[1] {
            *expanded = true;
        }
        let same = state
            .replace(&mut session, 0, snapshot("first"), true, false)
            .unwrap();
        assert_eq!(same.from, 3);
        assert!(matches!(
            session.messages[1],
            Message::Tool { expanded: true, .. }
        ));
        let changed = state
            .replace(&mut session, 0, snapshot("second"), true, false)
            .unwrap();
        assert_eq!(changed.from, 2);
        assert_eq!(
            state.permissions.get(&2).map(String::as_str),
            Some("second")
        );
        let mut next = snapshot("second");
        if let WireMessage::Tool { body, .. } = &mut next[1] {
            *body = "changed output".into();
        }
        let change = state.replace(&mut session, 0, next, true, false).unwrap();
        assert_eq!(change.from, 1);
        assert!(
            matches!(&session.messages[1], Message::Tool { body, .. } if body == "changed output")
        );
    }

    #[test]
    fn invalid_suffix_cannot_replace_a_live_turn() {
        let (mut state, mut session) = thread();
        state
            .replace(&mut session, 0, vec![question("a", None)], true, false)
            .unwrap();
        assert!(
            state
                .replace(&mut session, 2, vec![], false, false)
                .is_err()
        );
        assert!(session.running && session.waiting);
        assert_eq!(state.permissions, BTreeMap::from([(0, "a".into())]));
        assert_eq!(session.messages.len(), 1);
    }

    #[test]
    fn page_state_deduplicates_fails_recovers_and_guards_auto_load() {
        let (mut state, _) = thread();
        let start = std::time::Instant::now();
        state.more = true;
        assert!(state.can_auto_load(10, start));

        // Stale failures are ignored when no page request is in flight.
        assert!(!state.fail_page("page_failed"));
        assert_eq!(state.page_error, None);

        // In-flight page blocks auto-load and ignores incremental tail patches (from > 0).
        state.page_loading = true;
        state.page_auto_loaded_at = Some(10);
        assert!(!state.can_auto_load(10, start));
        state.finish_page(3, start);
        assert!(state.page_loading);

        // Failure transitions cleanly to retryable error and disables auto-load until retry.
        assert!(state.fail_page("page_failed"));
        assert!(!state.page_loading);
        assert_eq!(state.page_error.as_deref(), Some("page_failed"));
        assert!(!state.can_auto_load(10, start));

        // Manual retry succeeds on full snapshot/prepended page (from == 0) and arms cooldown.
        state.page_loading = true;
        state.page_error = None;
        state.finish_page(0, start);
        assert!(!state.page_loading);
        assert_eq!(state.page_error, None);
        // Zero-growth page or active cooldown prevents chained auto-loading.
        assert!(!state.can_auto_load(10, start + AUTO_PAGE_COOLDOWN));
        assert!(!state.can_auto_load(25, start));
        assert!(state.can_auto_load(25, start + AUTO_PAGE_COOLDOWN));

        // Disconnect/snapshot reset clears all pagination latches.
        state.page_loading = true;
        state.page_error = Some("page_failed".into());
        state.clear_page();
        assert!(!state.page_loading);
        assert_eq!(state.page_error, None);
        assert!(state.can_auto_load(10, start));
    }

    fn apply_thoughts(
        row: &mut SessionInsights,
        session: &Session,
        anchors: &[Option<Box<str>>],
        from: usize,
        was_synced: bool,
        prepended: bool,
    ) -> Option<(String, String)> {
        let previous = (was_synced && !prepended).then_some(&*row);
        let start = live_thought_start(session, from, previous);
        detect_newly_finished_thought(
            &mut row.seen_finished_thought_anchors,
            &mut row.thread_thoughts_seeded,
            was_synced,
            true,
            prepended,
            live_thoughts_since(session, anchors, start),
        )
    }

    #[test]
    fn thread_truncation_invalidates_cached_prefix_before_tail_rewrite() {
        let (mut state, mut session) = thread();
        let row = |kind: &str, key: &str| {
            serde_json::from_value(serde_json::json!({
                "kind": kind, "anchor": key, "text": key
            }))
            .unwrap()
        };
        let frame = |from, rows| ThreadFrame {
            from,
            rows,
            append: None,
            running: true,
            more: false,
        };
        let initial = frame(
            0,
            vec![
                row("user", "u1"),
                row("assistant", "a1"),
                row("user", "u2"),
                row("assistant", "a2"),
            ],
        );
        state.apply_thread(&mut session, initial, true).unwrap();
        let history = session.history_revision;

        let cut = frame(2, vec![row("user", "u2")]);
        let change = state.apply_thread(&mut session, cut, true).unwrap();
        assert_eq!(change.from, 3);
        assert_eq!(session.messages.len(), 3);
        assert_ne!(session.history_revision, history);

        let after_cut = session.history_revision;
        let tail = session.tail_revision;
        let rewrite = frame(
            2,
            vec![
                row("assistant", "continued"),
                row("user", "u3"),
                row("assistant", "a3"),
            ],
        );
        let change = state.apply_thread(&mut session, rewrite, true).unwrap();
        assert_eq!(change.from, 2);
        assert_eq!(session.history_revision, after_cut);
        assert_ne!(session.tail_revision, tail);
        assert_eq!(session.messages[2], Message::Assistant("continued".into()));
        assert_eq!(session.messages[3], Message::User("u3".into()));
    }

    #[test]
    fn thread_append_merges_tail_and_trailing_rows_safely() {
        let (mut state, mut session) = thread();
        let mut baseline = SessionInsights::default();
        let initial: Response = serde_json::from_value(serde_json::json!({
            "v": 1,
            "op": "thread",
            "id": 0,
            "epoch": 3,
            "from": 0,
            "messages": [
                { "kind": "user", "anchor": "u1", "text": "hello" },
                { "kind": "tool", "anchor": "t1", "title": "Thinking", "body": "step 1" }
            ],
            "running": true,
            "more": false,
            "queue": [],
            "paused": false
        }))
        .unwrap();
        let Update::Thread {
            from,
            messages,
            append,
            running,
            more,
            ..
        } = initial.update
        else {
            panic!("expected thread update");
        };
        assert!(append.is_none());
        state
            .apply_thread(
                &mut session,
                ThreadFrame {
                    from,
                    rows: messages,
                    append,
                    running,
                    more,
                },
                true,
            )
            .unwrap();
        if let Message::Tool { expanded, .. } = &mut session.messages[1] {
            *expanded = true;
        }

        assert_eq!(
            apply_thoughts(&mut baseline, &session, &state.anchors, 0, false, false),
            None
        );
        assert!(baseline.thread_thoughts_seeded);
        assert!(baseline.seen_finished_thought_anchors.is_empty());

        // Fast-path streaming append onto Thinking block preserves expanded state and anchor.
        let history = session.history_revision;
        let tail = session.tail_revision;
        let stream_frame: Response = serde_json::from_value(serde_json::json!({
            "v": 1,
            "op": "thread",
            "id": 0,
            "epoch": 3,
            "from": 2,
            "messages": [],
            "append": {
                "index": 1,
                "kind": "thinking",
                "anchor": "t1",
                "baseBytes": 6,
                "text": " -> 完成"
            },
            "running": true,
            "more": false,
            "queue": [],
            "paused": false
        }))
        .unwrap();
        let Update::Thread {
            from,
            messages,
            append,
            running,
            more,
            ..
        } = stream_frame.update
        else {
            panic!("expected thread update");
        };
        let change = state
            .apply_thread(
                &mut session,
                ThreadFrame {
                    from,
                    rows: messages,
                    append,
                    running,
                    more,
                },
                true,
            )
            .unwrap();
        assert_eq!(change.from, 1);
        assert_eq!(change.prepended, 0);
        assert_eq!(session.history_revision, history);
        assert_ne!(session.tail_revision, tail);
        assert_eq!(state.anchors[1].as_deref(), Some("t1"));
        assert_eq!(
            apply_thoughts(&mut baseline, &session, &state.anchors, from, true, false),
            None
        );
        assert!(baseline.seen_finished_thought_anchors.is_empty());
        assert!(matches!(
            &session.messages[1],
            Message::Tool { body, expanded: true, info: None, .. } if body == "step 1 -> 完成"
        ));

        // Combined append on Thinking + new trailing Assistant message in one frame.
        let combined: Response = serde_json::from_value(serde_json::json!({
            "v": 1,
            "op": "thread",
            "id": 0,
            "epoch": 3,
            "from": 2,
            "messages": [
                { "kind": "assistant", "anchor": "a1", "text": "Reply" }
            ],
            "append": {
                "index": 1,
                "kind": "thinking",
                "anchor": "t1",
                "baseBytes": "step 1 -> 完成".len(),
                "text": "!"
            },
            "running": true,
            "more": false,
            "queue": [],
            "paused": false
        }))
        .unwrap();
        let Update::Thread {
            from,
            messages,
            append,
            running,
            more,
            ..
        } = combined.update
        else {
            panic!("expected thread update");
        };
        let change = state
            .apply_thread(
                &mut session,
                ThreadFrame {
                    from,
                    rows: messages,
                    append,
                    running,
                    more,
                },
                true,
            )
            .unwrap();
        assert_eq!(change.from, 1);
        assert_eq!(session.messages.len(), 3);
        assert_eq!(session.history_revision, history);
        assert_eq!(state.anchors[2].as_deref(), Some("a1"));
        assert_eq!(session.messages[2], Message::Assistant("Reply".into()));
        assert_eq!(
            apply_thoughts(&mut baseline, &session, &state.anchors, from, true, false),
            Some(("t1".into(), "step 1 -> 完成!".into()))
        );

        // Invalid append leaves messages and anchors untouched.
        let bad_append = stream::ThreadAppend {
            index: 2,
            kind: stream::AppendKind::Assistant,
            anchor: Some("a1".into()),
            base_bytes: 999,
            text: "!".into(),
        };
        assert_eq!(
            state
                .apply_thread(
                    &mut session,
                    ThreadFrame {
                        from: 3,
                        rows: vec![],
                        append: Some(bad_append),
                        running: false,
                        more: false,
                    },
                    true,
                )
                .err(),
            Some("snapshot_failed")
        );
        assert_eq!(session.messages[2], Message::Assistant("Reply".into()));
        assert!(session.running);
    }

    #[test]
    fn cross_row_append_selects_only_the_latest_finished_thought_once() {
        let (mut state, mut session) = thread();
        let mut baseline = SessionInsights::default();
        let thought = |anchor: &str, body: &str| WireRow {
            anchor: Some(anchor.into()),
            message: WireMessage::Tool {
                title: "Thinking".into(),
                body: body.into(),
                info: None,
            },
        };
        let frame = |from, rows, append| ThreadFrame {
            from,
            rows,
            append,
            running: true,
            more: false,
        };
        let initial = frame(
            0,
            vec![thought("old", "First"), thought("tail", "Second")],
            None,
        );
        state.apply_thread(&mut session, initial, true).unwrap();
        assert_eq!(
            apply_thoughts(&mut baseline, &session, &state.anchors, 0, false, false),
            None
        );
        assert!(baseline.seen_finished_thought_anchors.contains("old"));
        assert!(!baseline.seen_finished_thought_anchors.contains("tail"));

        // The append skips over the unchanged tail, which finishes alongside a new thought.
        let append = stream::ThreadAppend {
            index: 0,
            kind: stream::AppendKind::Thinking,
            anchor: Some("old".into()),
            base_bytes: "First".len(),
            text: "!".into(),
        };
        let suffix = || vec![thought("new", "Third"), thought("live", "Fourth")];
        let from = session.messages.len();
        assert!(append.index < from - 1);
        let change = state
            .apply_thread(&mut session, frame(from, suffix(), Some(append)), true)
            .unwrap();
        assert_eq!(change.from, 0);
        assert_eq!(
            apply_thoughts(&mut baseline, &session, &state.anchors, from, true, false),
            Some(("new".into(), "Third".into()))
        );
        assert!(baseline.seen_finished_thought_anchors.contains("tail"));
        assert!(!baseline.seen_finished_thought_anchors.contains("live"));

        // The append's base length is single-use, so replay the merged snapshot.
        let mut replay = vec![thought("old", "First!"), thought("tail", "Second")];
        replay.extend(suffix());
        let change = state
            .apply_thread(&mut session, frame(0, replay, None), true)
            .unwrap();
        assert_eq!(change.from, 4);
        assert_eq!(
            apply_thoughts(&mut baseline, &session, &state.anchors, 0, true, false),
            None
        );
    }

    #[test]
    fn collect_live_thoughts_distinguishes_streaming_finished_and_tools() {
        let tool_info = Arc::new(crate::session::ToolInfo {
            kind: "other".into(),
            status: "completed".into(),
            path: None,
            changes: vec![],
            ..Default::default()
        });
        let mut session = Session::new(
            "test".into(),
            "Live",
            "ClaudeMark",
            vec![
                Message::User("hi".into()),
                Message::Tool {
                    title: "Thinking".into(),
                    body: "First thought body".into(),
                    info: None,
                    expanded: false,
                },
                Message::Tool {
                    title: "Thinking".into(),
                    body: "Tool pretending to be thinking".into(),
                    info: Some(tool_info),
                    expanded: false,
                },
                Message::Tool {
                    title: "Thinking".into(),
                    body: "Trailing thought".into(),
                    info: None,
                    expanded: true,
                },
            ],
        );
        let anchors = vec![
            Some("u1".into()),
            Some("th1".into()),
            Some("tool1".into()),
            Some("th2".into()),
        ];

        // While running, an earlier thought followed by later entries is finished,
        // while the trailing thought is still streaming.
        session.running = true;
        assert_eq!(
            live_thoughts_since(&session, &anchors, 0).collect::<Vec<_>>(),
            vec![
                ("th1", "First thought body", true),
                ("th2", "Trailing thought", false),
            ]
        );
        // Once the turn finishes (running == false), the trailing thought is finished too.
        session.running = false;
        assert_eq!(
            live_thoughts_since(&session, &anchors, 0).collect::<Vec<_>>(),
            vec![
                ("th1", "First thought body", true),
                ("th2", "Trailing thought", true),
            ]
        );
    }

    #[test]
    fn live_thought_deltas_seed_history_and_finish_the_previous_tail_once() {
        let thought = |body: &str| Message::Tool {
            title: "Thinking".into(),
            body: body.into(),
            info: None,
            expanded: false,
        };
        let mut session = Session::new(
            "test".into(),
            "Live",
            "ClaudeMark",
            vec![
                thought("Historical"),
                Message::Assistant("Answer".into()),
                thought("Streaming"),
            ],
        );
        let mut anchors = vec![Some("old".into()), None, Some("tail".into())];
        let mut row = SessionInsights::default();
        session.running = true;
        // A cleared insights row needs a fresh baseline even on a tail append.
        assert_eq!(live_thought_start(&session, 3, Some(&row)), 0);
        assert_eq!(
            apply_thoughts(&mut row, &session, &anchors, 3, true, false),
            None
        );
        assert!(row.seen_finished_thought_anchors.contains("old"));
        assert!(!row.seen_finished_thought_anchors.contains("tail"));
        assert_eq!(live_thought_start(&session, 3, Some(&row)), 2);
        assert_eq!(
            apply_thoughts(&mut row, &session, &anchors, 3, true, false),
            None
        );

        // A status-only completion has no new rows.
        session.running = false;
        assert_eq!(
            apply_thoughts(&mut row, &session, &anchors, 3, true, false),
            Some(("tail".into(), "Streaming".into()))
        );
        assert_eq!(
            apply_thoughts(&mut row, &session, &anchors, 0, true, false),
            None
        );

        // Replayed text can have a different wire anchor in a full snapshot.
        anchors[0] = Some("earlier".into());
        assert_eq!(
            apply_thoughts(&mut row, &session, &anchors, 0, true, true),
            None
        );
        assert!(row.seen_finished_thought_anchors.contains("earlier"));
        anchors[0] = Some("reconnected".into());
        assert_eq!(
            apply_thoughts(&mut row, &session, &anchors, 0, false, false),
            None
        );
        assert!(row.seen_finished_thought_anchors.contains("reconnected"));
        assert_eq!(
            apply_thoughts(&mut row, &session, &anchors, 0, true, false),
            None
        );
    }

    #[test]
    fn sent_message_footer_tracks_live_updates_and_history_pages() {
        let mut session = Session::new("test".into(), "Live", "ClaudeMark", vec![]);
        let mut state = RemoteSession::default();
        let bare = serde_json::json!({ "kind": "user", "text": "Continue" });
        let marked = serde_json::json!({
            "kind": "user", "text": "Continue", "at": 1_700_000_000_000_i64,
            "deviceName": "iPad", "steered": true, "noEdit": true
        });
        let wire = |value| serde_json::from_value(value).unwrap();
        state
            .replace(&mut session, 0, vec![wire(bare.clone())], false, true)
            .unwrap();
        let updated = state
            .replace(&mut session, 0, vec![wire(marked.clone())], false, true)
            .unwrap();
        assert_eq!(updated.from, 0);
        let older = state
            .replace(
                &mut session,
                0,
                vec![wire(bare.clone()), wire(marked)],
                false,
                false,
            )
            .unwrap();
        assert_eq!(older.prepended, 1);
        assert!(!state.turn_meta.contains_key(&0));
        let meta = &state.turn_meta[&1];
        assert_eq!(meta.at, Some(1_700_000_000_000));
        assert_eq!(meta.sent.device_name.as_deref(), Some("iPad"));
        assert!(meta.sent.steered && meta.sent.no_edit);
        let restored = state
            .replace(&mut session, 1, vec![wire(bare)], false, false)
            .unwrap();
        assert_eq!(restored.from, 1);
        assert!(state.turn_meta.is_empty());
    }

    #[test]
    fn turn_end_and_timestamp_deserialize_and_trigger_remeasure() {
        let mut session = Session::new("test".into(), "Live", "ClaudeMark", vec![]);
        let mut state = RemoteSession::default();
        let streaming: Vec<WireMessage> = serde_json::from_value(serde_json::json!([
            { "kind": "user", "text": "Explain caching" },
            { "kind": "assistant", "text": "Done.", "at": 1_700_000_000_000_i64 }
        ]))
        .unwrap();
        let first = state
            .replace(&mut session, 0, streaming, true, false)
            .unwrap();
        assert_eq!(first.from, 0);
        assert_eq!(
            state.turn_meta.get(&1).and_then(|m| m.at),
            Some(1_700_000_000_000)
        );
        assert!(
            state
                .turn_meta
                .get(&1)
                .and_then(|m| m.turn_end.as_ref())
                .is_none()
        );

        let finished: Vec<WireMessage> = serde_json::from_value(serde_json::json!([
            { "kind": "user", "text": "Explain caching" },
            {
                "kind": "assistant",
                "text": "Done.",
                "at": 1_700_000_000_000_i64,
                "turnEnd": {
                    "stopReason": "end_turn",
                    "durationMs": 4200,
                    "usage": {
                        "models": [{
                            "model": "claude-sonnet-4-6",
                            "input": 1200,
                            "output": 450,
                            "reasoning": 120,
                            "cacheRead": 8800,
                            "cacheWrite": 0,
                            "costUsd": 0.042
                        }],
                        "costUsd": 0.042,
                        "subscription": true
                    }
                }
            }
        ]))
        .unwrap();
        let second = state
            .replace(&mut session, 0, finished, false, false)
            .unwrap();
        assert_eq!(second.from, 1);
        let meta = state.turn_meta.get(&1).expect("turn meta stored");
        let end = meta.turn_end.as_ref().expect("turn end stored");
        assert_eq!(end.stop_reason, "end_turn");
        assert_eq!(end.duration_ms, 4200.0);
        let usage = end.usage.as_ref().expect("usage stored");
        assert_eq!(usage.models.len(), 1);
        assert_eq!(usage.models[0].reasoning, Some(120));
        assert_eq!(usage.subscription, Some(true));
    }
}
