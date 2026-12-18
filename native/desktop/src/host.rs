//! Narrow client for the optional Node hosts. The host owns session
//! state. Rust keeps view state such as tool expansion and the scroll anchor.
pub(crate) mod live;
mod notifications;
pub(crate) mod review;
mod services;
mod transport;

pub(crate) use transport::Shutdown;

use gpui::{Context, Window};
use review::{Review, ReviewState};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use crate::{Message, Page, Session, Workbench};

const VERSION: u8 = 1;
pub(crate) const MAX_PROMPT_UNITS: usize = 256 * 1024;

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
    WorkingDiff {
        token: u32,
        path: String,
    },
    SideAsk {
        token: u32,
        question: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        quote: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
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
    Ready,
    Service(services::Frame),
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
    Failure(live::Failure),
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
        info: Option<Box<crate::session::HostInfo>>,
        running: bool,
        more: bool,
        queue: Vec<crate::queue::Item>,
        paused: bool,
    },
}

#[derive(Deserialize)]
struct WireRow {
    anchor: Option<Box<str>>,
    #[serde(flatten)]
    message: WireMessage,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum WireMessage {
    User {
        text: String,
    },
    Assistant {
        text: String,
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
    notifications: notifications::Tracker,
}

#[derive(Default)]
struct RemoteSession {
    anchors: Vec<Option<Box<str>>>,
    permissions: BTreeMap<usize, String>,
    reviews: BTreeMap<usize, Arc<Review>>,
    selections: HashMap<String, ReviewState>,
    answering: HashMap<String, String>,
    more: bool,
    prompt: Option<crate::composer::Submission>,
}

struct ThreadChange {
    from: usize,
    prepended: usize,
}

impl RemoteSession {
    fn map_rows(&mut self, from: usize, rows: Vec<WireRow>) -> Vec<WireMessage> {
        self.anchors.truncate(from);
        rows.into_iter()
            .map(|row| {
                self.anchors.push(row.anchor);
                row.message
            })
            .collect()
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
        let mut next: Vec<_> = messages
            .into_iter()
            .enumerate()
            .map(|(offset, message)| match message {
                WireMessage::User { text } => Message::User(text),
                WireMessage::Assistant { text } => Message::Assistant(text),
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
                && old == 0
            {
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
                })
                .count();
            changed_from = from + unchanged;
            session.invalidate_messages(changed_from);
            let count = from + next.len();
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
                notifications: notifications::Tracker::disabled(),
            },
            requests,
        )
    }

    pub(crate) fn has_more(&self, id: usize) -> bool {
        self.sessions.get(&id).is_some_and(|session| session.more)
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

    pub(crate) fn has_older_page(&self) -> bool {
        self.host.as_ref().is_some_and(|h| h.has_more(self.active))
    }

    pub(crate) fn connect_host(&mut self, window: &Window, cx: &mut Context<Self>) {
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
        let target = if self.live.is_some() {
            transport::Target::Live { zh: self.theme.zh }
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

    fn bind_host(
        &mut self,
        connection: transport::Connection,
        allow_notifications: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.shutdown.track(&connection);
        let events = connection.events.clone();
        self.host = Some(Host {
            connection,
            sessions: HashMap::new(),
            ready: false,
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
                                if let Some(host) = &mut this.host {
                                    host.ready = false;
                                    host.connection.close();
                                }
                                this.requests.disconnected();
                                this.working_diff_disconnected();
                                if this.live.is_some() {
                                    this.disconnect_services();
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
            Update::Ready if self.live.is_none() => host.ready = true,
            Update::Ready => return Err("unsupported_version"),
            Update::Service(frame) => self.receive_service(frame, window, cx)?,
            Update::Catalog { .. }
            | Update::Agents { .. }
            | Update::Project { .. }
            | Update::Created { .. }
            | Update::Agent { .. }
            | Update::Accepted { .. }
            | Update::Summary { .. }
            | Update::Failure(_) => {
                let notification_seed = match &update {
                    Update::Catalog { .. } => Some(None),
                    Update::Created { id, .. } => Some(Some(*id)),
                    _ => None,
                };
                let check_summary = matches!(&update, Update::Summary { .. });
                self.apply_live_update(update, window, cx)?;
                match notification_seed {
                    Some(None) => self.seed_live_notification_catalog(),
                    Some(Some(id)) => self.seed_live_notification_session(id),
                    None if check_summary => self.check_live_summary_notifications(window, cx),
                    None => {}
                }
            }
            Update::WorkingDiff { id, token, result } => {
                self.receive_working_diff(id, token, result);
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
                        session.stash.discard_interrupted();
                        self.restore_prompt(id, window, cx);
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
                info,
                running,
                more,
                queue,
                paused,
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
                let finished = session.running && !running;
                let messages = state.map_rows(from, messages);
                let change = state.replace(session, from, messages, running, more)?;
                let pending = self
                    .live
                    .is_some()
                    .then(|| notifications::pending_keys(state));
                session.live.permissions = state.permissions.len();
                if let Some(info) = info {
                    session.apply_host_info(*info);
                }
                session.queue.replace(queue, paused);
                self.thread.changed(id, change.from, change.prepended);
                if finished && (self.active != id || self.page != Page::Chat) {
                    session.unread = true;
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
                if self.live.is_some() {
                    self.search_thread_loaded(id, from, cx);
                }
                if self.live.is_some() && self.page == Page::Overview && !self.sessions[id].waiting
                {
                    self.sync_live_sessions(cx);
                }
            }
        }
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

    pub(crate) fn send_host(&mut self, request: Request, cx: &mut Context<Self>) -> bool {
        self.send_host_for(self.active, request, cx)
    }

    pub(crate) fn send_host_for(
        &mut self,
        id: usize,
        request: Request,
        cx: &mut Context<Self>,
    ) -> bool {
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
            Request::Create { epoch, .. } => Some(*epoch),
            _ => None,
        };
        let prompt = if let Request::Prompt { text } | Request::Create { text, .. } = &request {
            Some(text.clone())
        } else {
            None
        };
        let cancelling = matches!(&request, Request::Cancel);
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
        if let Some(epoch) = creating {
            self.sessions[id].live.begin_creation(epoch);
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
        if cancelling && let Some(key) = self.sessions[id].live.session_key() {
            host.notifications.mark_cancelled(key);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{ListOffset, px};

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
            agent: None,
        });
        assert_eq!(
            ask,
            serde_json::json!({"v":1, "id":2, "token":8, "op":"sideask", "question":"Why?"})
        );
        let ask_agent = wire(Request::SideAsk {
            token: 8,
            question: "Why?".into(),
            quote: None,
            agent: Some("claude-code".into()),
        });
        assert_eq!(
            ask_agent,
            serde_json::json!({"v":1, "id":2, "token":8, "op":"sideask", "question":"Why?", "agent":"claude-code"})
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
        let (mut state, _) = thread();
        let row = |key: &str| {
            serde_json::from_value(serde_json::json!({
                "kind": "assistant", "anchor": key, "text": "Same reply"
            }))
            .unwrap()
        };
        let _ = state.map_rows(0, vec![row("one"), row("two")]);
        let _ = state.map_rows(1, vec![row("three")]);
        assert_eq!(state.anchors[0].as_deref(), Some("one"));
        assert_eq!(state.anchors[1].as_deref(), Some("three"));
        let _ = state.map_rows(0, vec![row("earlier"), row("one"), row("three")]);
        assert_eq!(state.anchors[1].as_deref(), Some("one"));
        assert_eq!(state.anchors[2].as_deref(), Some("three"));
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
}
