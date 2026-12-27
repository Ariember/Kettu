//! Ctrl+K reads the host's persisted index. Only the selected hit needs a replica.
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

use gpui::{Context, ListOffset, ListState, Task, Window};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Mode,
    history_hits::{LocatorStatus, OutlineAction, bound_session_key},
    index::{long_enough, query_words},
};
use crate::{Page, Session, Theme, Workbench, actions::Overlay};

const DEBOUNCE: Duration = Duration::from_millis(120);
const QUERY_UNITS: usize = 200;
const SNIPPET_UNITS: usize = 200;
const MAX_HITS: usize = 50;
// Each older page replays the entire loaded thread. Bound both the work and how
// late a reply may move the reader after they opened the session.
const MAX_PAGES: usize = 4;
const REVEAL_WINDOW: Duration = Duration::from_secs(15);

pub(super) fn listed_key(session: &Session) -> Option<&str> {
    if !session.session_available()
        || session.live.error.is_some()
        || session.project.is_empty()
        || session.agent == crate::session::FAKE_AGENT
    {
        return None;
    }
    session.live.session_key()
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Hit {
    pub(super) session_id: String,
    pub(super) snippet: String,
    pub(super) matches: Option<u32>,
    anchor: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ArchiveHit {
    key: usize,
    pub(super) title: String,
    pub(super) project_name: String,
    pub(super) agent: String,
    pub(super) snippet: Option<String>,
    pub(super) matches: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ArchivedHits {
    revision: u64,
    items: Vec<ArchiveHit>,
    more: bool,
}

impl ArchivedHits {
    fn valid(&self) -> bool {
        let mut seen = HashSet::new();
        let valid_text =
            |s: &str| s.chars().take(257).count() <= 256 && !s.chars().any(char::is_control);
        self.revision > 0
            && self.items.len() <= 150
            && self.items.iter().all(|hit| {
                hit.key > 0
                    && seen.insert(hit.key)
                    && !hit.agent.is_empty()
                    && hit.agent != "fake-agent"
                    && hit.agent.len() <= 64
                    && hit
                        .agent
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                    && valid_text(&hit.title)
                    && valid_text(&hit.project_name)
                    && match (&hit.snippet, hit.matches) {
                        (None, None) => true,
                        (Some(snippet), Some(count)) => {
                            count > 0 && !snippet.trim().is_empty() && valid_text(snippet)
                        }
                        _ => false,
                    }
            })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Results {
    hits: Vec<Hit>,
    indexing: bool,
    limited: bool,
    archives: Option<ArchivedHits>,
}

impl Results {
    fn decode<'a>(value: Value, keys: impl Iterator<Item = &'a str>) -> Option<Self> {
        if value.get("hits")?.as_array()?.len() > MAX_HITS
            || value.get("archives").is_some_and(|archives| {
                archives
                    .get("items")
                    .and_then(Value::as_array)
                    .is_none_or(|items| items.len() > 150)
            })
        {
            return None;
        }
        let mut results: Self = serde_json::from_value(value).ok()?;
        if results.archives.as_ref().is_some_and(|set| !set.valid()) {
            return None;
        }
        let mut visible: HashSet<_> = keys.collect();
        results
            .hits
            .retain(|hit| visible.remove(hit.session_id.as_str()));
        if results.hits.iter().any(|hit| {
            hit.anchor.len() != 64
                || !hit.anchor.bytes().all(|b| b.is_ascii_hexdigit())
                || hit.matches == Some(0)
                || hit.snippet.trim().is_empty()
                || hit.snippet.encode_utf16().count() > SNIPPET_UNITS
                || hit.snippet.chars().any(char::is_control)
        }) {
            return None;
        }
        Some(results)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Notice {
    Short,
    Long,
    Invalid,
    Connecting,
    Offline,
    Searching,
    Indexing,
    Limited,
    ArchivedLimited,
    Unsupported,
    Restricted,
    Failed,
    BadReply,
}

impl Notice {
    fn check_query(query: &str) -> Option<Self> {
        if query.encode_utf16().take(QUERY_UNITS + 1).count() > QUERY_UNITS {
            return Some(Self::Long);
        }
        if query.chars().any(char::is_control) {
            return Some(Self::Invalid);
        }
        (!long_enough(&query_words(query))).then_some(Self::Short)
    }

    pub(super) fn label_for(self, t: Theme, remote: bool) -> &'static str {
        match self {
            Self::Short => t.tr(
                "Type at least 2 characters to search conversations.",
                "至少输入 2 个字符以搜索对话。",
            ),
            Self::Long => t.tr(
                "Shorten the search to 200 UTF-16 units or fewer.",
                "搜索内容过长，请缩短至 200 个 UTF-16 单元以内。",
            ),
            Self::Invalid => t.tr("Check the search text.", "请检查搜索内容。"),
            Self::Connecting => {
                if remote {
                    t.tr("Connecting to remote computer…", "正在连接远程电脑…")
                } else {
                    t.tr("Connecting to local services…", "正在连接本机服务…")
                }
            }
            Self::Offline => {
                if remote {
                    t.tr(
                        "Reconnect to search conversations on this computer.",
                        "请重新连接远程电脑后再搜索对话。",
                    )
                } else {
                    t.tr(
                        "Reconnect to search local conversations.",
                        "请重新连接本机服务后再搜索对话。",
                    )
                }
            }
            Self::Searching => {
                if remote {
                    t.tr("Searching conversations…", "正在搜索对话…")
                } else {
                    t.tr("Searching local conversations…", "正在搜索本机对话…")
                }
            }
            Self::Indexing => {
                if remote {
                    t.tr(
                        "Indexing conversation history. Some results may be missing.",
                        "正在为对话历史建立索引，结果可能不完整。",
                    )
                } else {
                    t.tr(
                        "Indexing local history. Some results may be missing.",
                        "正在为本机历史建立索引，结果可能不完整。",
                    )
                }
            }
            Self::Limited => t.tr(
                "Showing the first 50 matching conversations.",
                "仅显示前 50 个匹配的对话。",
            ),
            Self::ArchivedLimited => t.tr(
                "Showing the first 50 matching archived sessions.",
                "仅显示前 50 个匹配的归档会话。",
            ),
            Self::Unsupported => t.tr(
                "This host does not support conversation search.",
                "此主机暂不支持对话搜索。",
            ),
            Self::Restricted => t.tr(
                "Conversation search is unavailable on this host.",
                "当前主机无法搜索对话。",
            ),
            Self::Failed => {
                if remote {
                    t.tr("Could not search conversations.", "搜索对话失败。")
                } else {
                    t.tr(
                        "Could not search local conversations.",
                        "搜索本机对话失败。",
                    )
                }
            }
            Self::BadReply => {
                if remote {
                    t.tr("Invalid search response.", "搜索响应无效。")
                } else {
                    t.tr("Invalid search response.", "本机搜索响应无效。")
                }
            }
        }
    }

    pub(super) fn invalid_query(self) -> bool {
        matches!(self, Self::Long | Self::Invalid)
    }

    pub(super) fn retryable(self) -> bool {
        matches!(self, Self::Failed | Self::BadReply | Self::Indexing)
    }
}

#[derive(Default)]
enum Stage {
    #[default]
    Idle,
    Debouncing {
        _timer: Task<()>,
    },
    Pending {
        id: usize,
        token: u32,
    },
    Ready {
        token: u32,
        results: Results,
    },
    Failed(Notice),
}

#[derive(Default)]
pub(super) struct History {
    query: String,
    include_archived: bool,
    stage: Stage,
}

impl History {
    pub(super) fn hits(&self) -> Option<(u32, &[Hit])> {
        match &self.stage {
            Stage::Ready { token, results } => Some((*token, &results.hits)),
            _ => None,
        }
    }

    pub(super) fn archived_hits(&self) -> Option<(u32, u64, &[ArchiveHit])> {
        if !self.include_archived {
            return None;
        }
        let Stage::Ready { token, results } = &self.stage else {
            return None;
        };
        let archived = results.archives.as_ref()?;
        Some((*token, archived.revision, &archived.items))
    }

    fn notice(&self) -> Option<Notice> {
        match &self.stage {
            Stage::Debouncing { .. } | Stage::Pending { .. } => Some(Notice::Searching),
            Stage::Failed(error) => Some(*error),
            Stage::Ready { results, .. } if results.indexing => Some(Notice::Indexing),
            Stage::Ready { results, .. } if results.limited => Some(Notice::Limited),
            Stage::Ready { results, .. } if results.archives.as_ref().is_some_and(|a| a.more) => {
                Some(Notice::ArchivedLimited)
            }
            _ => None,
        }
    }

    fn matches_pending(&self, id: usize, token: u32) -> bool {
        token != 0
            && matches!(
                self.stage,
                Stage::Pending {
                    id: row,
                    token: request
                } if row == id && request == token
            )
    }

    fn receive(
        &mut self,
        id: usize,
        token: u32,
        current: bool,
        result: Result<Value, String>,
        sessions: &[Session],
    ) -> bool {
        let Stage::Pending {
            id: row,
            token: request,
        } = self.stage
        else {
            return false;
        };
        if token == 0 || (id, token) != (row, request) {
            return false;
        }
        // IME preedit need not emit Change. If composition is cancelled, the
        // same committed query can become visible again and must be retried.
        if !current {
            *self = Self::default();
            return true;
        }
        self.stage = match result {
            Ok(data) => match Results::decode(data, sessions.iter().filter_map(listed_key))
                .filter(|results| results.archives.is_some() == self.include_archived)
            {
                Some(results) => Stage::Ready { token, results },
                None => Stage::Failed(Notice::BadReply),
            },
            Err(code) => Stage::Failed(match code.as_str() {
                "text_too_long" => Notice::Long,
                "invalid_request" => Notice::Invalid,
                "unsupported_op" => Notice::Unsupported,
                "operation_restricted" | "auth_required" => Notice::Restricted,
                _ => Notice::Failed,
            }),
        };
        true
    }
}

impl Workbench {
    #[cfg(feature = "visual-tests")]
    pub(crate) fn has_history_results(&self) -> bool {
        self.finder
            .history
            .hits()
            .is_some_and(|(_, hits)| !hits.is_empty())
    }

    fn history_includes_archives(&self) -> bool {
        self.live.is_some()
            && !self.is_remote_workspace()
            && self.finder.global.include_archived
            && self.finder.global.scope.supports_archived()
    }

    pub(super) fn open_archive_hit(
        &mut self,
        token: u32,
        rank: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.history_includes_archives() || !self.current_history_query(cx) {
            return;
        }
        let Some((current, revision, hits)) = self.finder.history.archived_hits() else {
            return;
        };
        let Some(hit) = hits.get(rank).filter(|_| current == token) else {
            return;
        };
        let link = super::ArchivedSearchLink {
            revision,
            key: hit.key,
            title: hit.title.clone(),
            project_name: hit.project_name.clone(),
            query: self.finder.history.query.clone(),
            scope: self.finder.global.scope,
        };
        self.disconnect_search();
        self.open_read_only_archive(link, window, cx);
    }

    fn current_history_query(&self, cx: &Context<Self>) -> bool {
        self.overlay == Some(Overlay::Find(Mode::Global))
            && self.finder.history.include_archived == self.history_includes_archives()
            && self.services_ready()
            && self.finder.global_input.as_ref().is_some_and(|input| {
                let input = input.read(cx);
                !input.is_composing() && input.value().trim() == self.finder.history.query
            })
    }

    pub(super) fn sync_history_query(
        &mut self,
        query: &str,
        composing: bool,
        cx: &mut Context<Self>,
    ) -> Option<Notice> {
        let live = self.live.as_ref()?;
        let include_archived = self.history_includes_archives();
        if self.finder.history.query != query
            || self.finder.history.include_archived != include_archived
            || composing
            || !self.services_ready()
        {
            self.finder.history = History::default();
        }
        if query.is_empty() || composing {
            return None;
        }
        if self.finder.history.query == query {
            return self.finder.history.notice();
        }
        if let Some(notice) = Notice::check_query(query) {
            return Some(notice);
        }
        if !self.services_ready() {
            return Some(if live.error.is_some() {
                Notice::Offline
            } else {
                Notice::Connecting
            });
        }
        let timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DEBOUNCE).await;
            let _ = this.update(cx, |this, cx| {
                if !this.current_history_query(cx) {
                    this.finder.history = History::default();
                    cx.notify();
                    return;
                }
                let id = this.active;
                let mut data = json!({"action":"search","query":this.finder.history.query});
                if this.finder.history.include_archived {
                    data["includeArchived"] = json!(true);
                }
                this.finder.history.stage = match this.send_service("search", id, data, cx) {
                    Some(token) => Stage::Pending { id, token },
                    None => Stage::Failed(Notice::Failed),
                };
                cx.notify();
            });
        });
        self.finder.history = History {
            query: query.to_owned(),
            include_archived,
            stage: Stage::Debouncing { _timer: timer },
        };
        self.finder.history.notice()
    }

    pub(crate) fn receive_search(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if token == 0 {
            if self
                .finder
                .resources
                .receive(id, token, self.active, result)
            {
                self.finder.global.invalidate();
                cx.notify();
            }
            return;
        }
        if self.finder.history.matches_pending(id, token) {
            let current = self.current_history_query(cx);
            if self
                .finder
                .history
                .receive(id, token, current, result, &self.sessions)
            {
                self.finder.global.invalidate();
                cx.notify();
            }
            return;
        }
        if self.finder.session_find.matches_pending(id, token) {
            self.receive_session_find(id, token, result, cx);
            return;
        }
        if self.finder.session_outline.matches_pending(id, token) {
            self.receive_session_outline(id, token, result, cx);
            return;
        }
        if self
            .finder
            .resources
            .receive(id, token, self.active, result)
        {
            self.finder.global.invalidate();
            cx.notify();
        }
    }

    pub(crate) fn disconnect_search(&mut self) {
        self.finder.history = History::default();
        self.finder.session_find.reset();
        self.finder.session_outline.reset();
        self.finder.resources.disconnect();
        self.finder.reveal = None;
        self.finder.global.clear_results();
        self.finder.outline.invalidate();
    }

    pub(super) fn open_history_hit(
        &mut self,
        token: u32,
        rank: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((current, hits)) = self.finder.history.hits() else {
            return;
        };
        if current != token || !self.current_history_query(cx) {
            return;
        }
        let Some(hit) = hits.get(rank).cloned() else {
            return;
        };
        let Some(id) = self
            .sessions
            .iter()
            .position(|s| listed_key(s) == Some(hit.session_id.as_str()))
        else {
            self.finder.global.invalidate();
            self.notice(crate::host::live::label("not_found", self.theme), cx);
            return;
        };
        self.disconnect_search();
        self.open_session(id, window, cx);
        self.finder.reveal = Some(Reveal::for_global(id, hit));
        if self.sessions[id].live.current() {
            self.search_thread_loaded(id, 0, 0, window, cx);
        }
    }

    pub(crate) fn show_in_parent(
        &mut self,
        child: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(parent) = self.parent_session(child) else {
            self.dismiss(window, cx);
            self.notice(crate::host::live::label("not_found", self.theme), cx);
            return;
        };
        let Some(id) = self.sessions[child].live.session_key().map(str::to_owned) else {
            return;
        };
        self.close_header_popup(cx);
        self.open_session(parent, window, cx);
        self.locate_active_session(cx);
        if self.active != parent {
            return;
        }
        if let Some(key) = bound_session_key(&self.sessions[parent]) {
            self.start_session_reveal(
                parent,
                key.to_owned(),
                id,
                RevealTarget::Subagent,
                window,
                cx,
            );
        }
    }

    pub(super) fn start_session_reveal(
        &mut self,
        id: usize,
        session_id: String,
        anchor: String,
        target: RevealTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finder.reveal = Some(Reveal {
            id,
            session_id,
            anchor,
            target,
            started: Instant::now(),
            pages: 0,
            previous_len: None,
            copy_top: None,
        });
        if self.sessions.get(id).is_some_and(|s| s.live.current()) {
            self.search_thread_loaded(id, 0, 0, window, cx);
        }
        cx.notify();
    }

    pub(super) fn cancel_session_reveal_for(&mut self, mode: Mode) {
        let should_clear = self.finder.reveal.as_ref().is_some_and(|pending| {
            matches!(
                (mode, pending.target),
                (Mode::Find, RevealTarget::SessionFind { .. })
                    | (Mode::Outline, RevealTarget::SessionOutline)
            )
        });
        if should_clear {
            self.finder.reveal = None;
        }
    }

    pub(crate) fn search_reveal_active(&self, id: usize) -> bool {
        self.finder
            .reveal
            .as_ref()
            .is_some_and(|pending| pending.id == id)
    }

    pub(crate) fn clear_search_reveal(&mut self) {
        if let Some(pending) = self.finder.reveal.take() {
            match pending.target {
                RevealTarget::Global | RevealTarget::Subagent => {}
                RevealTarget::SessionFind { .. } => self.finder.session_find.clear_locator(),
                RevealTarget::SessionOutline => self.finder.session_outline.clear_locator(),
            }
        }
    }

    pub(crate) fn search_page_failed(&mut self, id: usize, cx: &mut Context<Self>) -> bool {
        let matches = self
            .finder
            .reveal
            .as_ref()
            .is_some_and(|pending| pending.id == id);
        if !matches {
            return false;
        }
        let Some(pending) = self.finder.reveal.take() else {
            return false;
        };
        let code = self.older_page_state(id).error;
        match pending.target {
            RevealTarget::Global | RevealTarget::Subagent => {
                self.notice(
                    self.theme.tr(
                        "Could not load older messages to locate the match.",
                        "无法加载更早的消息以定位匹配内容。",
                    ),
                    cx,
                );
            }
            RevealTarget::SessionFind { .. } => {
                self.finder.session_find.locator = LocatorStatus::Failed {
                    anchor: pending.anchor,
                    code,
                };
                cx.notify();
            }
            RevealTarget::SessionOutline => {
                self.finder.session_outline.locator = LocatorStatus::Failed {
                    anchor: pending.anchor,
                    code,
                };
                cx.notify();
            }
        }
        true
    }

    // Full snapshots and older pages start at zero. Ignore incremental updates
    // while a page is in flight so streaming cannot enqueue additional pages.
    pub(crate) fn search_thread_loaded(
        &mut self,
        id: usize,
        from: usize,
        prepended: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active == id && self.overlay == Some(Overlay::Find(Mode::Outline)) {
            self.update_outline_prompts(id, from, prepended);
        }
        let Some(mut pending) = self.finder.reveal.take() else {
            return;
        };
        let valid_view = self.active == pending.id
            && self.page == Page::Chat
            && match pending.target {
                RevealTarget::Global | RevealTarget::Subagent => self.overlay.is_none(),
                RevealTarget::SessionFind { .. } => self.overlay == Some(Overlay::Find(Mode::Find)),
                RevealTarget::SessionOutline => self.overlay == Some(Overlay::Find(Mode::Outline)),
            };
        if !valid_view {
            match pending.target {
                RevealTarget::Global | RevealTarget::Subagent => {}
                RevealTarget::SessionFind { .. } => self.finder.session_find.clear_locator(),
                RevealTarget::SessionOutline => self.finder.session_outline.clear_locator(),
            }
            return;
        }
        if id != pending.id || from != 0 {
            self.finder.reveal = Some(pending);
            return;
        }
        let Some(session) = self.sessions.get(id) else {
            return;
        };
        let key_matches = match pending.target {
            RevealTarget::Global => listed_key(session) == Some(pending.session_id.as_str()),
            RevealTarget::Subagent
            | RevealTarget::SessionFind { .. }
            | RevealTarget::SessionOutline => {
                bound_session_key(session) == Some(pending.session_id.as_str())
            }
        };
        if !session.live.current() || !key_matches {
            match pending.target {
                RevealTarget::Global | RevealTarget::Subagent => {}
                RevealTarget::SessionFind { .. } => self.finder.session_find.clear_locator(),
                RevealTarget::SessionOutline => self.finder.session_outline.clear_locator(),
            }
            return;
        }
        let outline_action = if pending.target == RevealTarget::SessionOutline {
            self.finder
                .session_outline
                .pending_action(id, &pending.session_id, &pending.anchor)
        } else {
            None
        };
        if outline_action == Some(OutlineAction::Copy)
            && let Some(host) = &self.host
        {
            pending.preserve_copy_top(
                &session.list,
                |ix| host.message_anchor(id, ix),
                |anchor| host.message_index(id, anchor),
            );
        }
        let loaded = session.messages.len();
        let index = if pending.target == RevealTarget::Subagent {
            if self.subagent_index(id, &pending.anchor).is_none() {
                self.notice(crate::host::live::label("not_found", self.theme), cx);
                return;
            }
            session.messages.iter().position(|message| matches!(
                message, crate::Message::Subagent { session_id } if session_id == &pending.anchor
            ))
        } else {
            self.host
                .as_ref()
                .and_then(|host| host.message_index(id, &pending.anchor))
        };
        if let Some(index) = index {
            match pending.target {
                RevealTarget::Global | RevealTarget::Subagent => {
                    self.thread.request_reveal(id, index);
                }
                RevealTarget::SessionFind { keep_overlay } => {
                    self.finder.session_find.clear_locator();
                    if let Some(input) = self.finder.find_input.clone()
                        && let Some(session) = self.sessions.get(id)
                    {
                        let query = input.read(cx).value().to_string();
                        self.finder
                            .find
                            .sync(id, session, &query, &mut self.finder.index);
                    }
                    let _ = self.finder.find.select_message_index(index);
                    self.thread.request_reveal(id, index);
                    if !keep_overlay {
                        self.dismiss(window, cx);
                    }
                }
                RevealTarget::SessionOutline => {
                    self.finder.session_outline.clear_locator();
                    match outline_action {
                        Some(OutlineAction::Copy) if pending.started.elapsed() <= REVEAL_WINDOW => {
                            self.copy_outline_prompt(index, cx);
                        }
                        Some(OutlineAction::Copy) => {
                            self.notice(
                                self.theme
                                    .tr("Copy timed out. Try again.", "复制超时，请重试。"),
                                cx,
                            );
                        }
                        Some(OutlineAction::Jump) => {
                            self.dismiss(window, cx);
                            self.thread.request_reveal(id, index);
                        }
                        None => {}
                    }
                }
            }
            cx.notify();
            return;
        }
        if self.is_loading_older_page(id) {
            self.finder.reveal = Some(pending);
            return;
        }
        let has_more = self.older_page_state(id).has_more;
        if pending.started.elapsed() <= REVEAL_WINDOW
            && has_more
            && pending.next_page(loaded)
            && self.load_older_page(id, cx)
        {
            self.finder.reveal = Some(pending);
            return;
        }
        match pending.target {
            RevealTarget::Global | RevealTarget::Subagent => {
                self.notice(
                    self.theme.tr(
                        "Session opened. Could not locate the match in the loaded messages.",
                        "会话已打开，未能在已加载的消息中定位匹配内容。",
                    ),
                    cx,
                );
            }
            RevealTarget::SessionFind { .. } => {
                let made_progress = pending.previous_len.is_none_or(|len| loaded > len);
                self.finder.session_find.locator = if has_more && made_progress {
                    LocatorStatus::Paused {
                        anchor: pending.anchor,
                        pages_loaded: pending.pages.max(1),
                    }
                } else {
                    LocatorStatus::NotFound
                };
                cx.notify();
            }
            RevealTarget::SessionOutline => {
                let made_progress = pending.previous_len.is_none_or(|len| loaded > len);
                self.finder.session_outline.locator = if has_more && made_progress {
                    LocatorStatus::Paused {
                        anchor: pending.anchor,
                        pages_loaded: pending.pages.max(1),
                    }
                } else {
                    LocatorStatus::NotFound
                };
                cx.notify();
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RevealTarget {
    Global,
    Subagent,
    SessionFind { keep_overlay: bool },
    SessionOutline,
}

pub(super) struct Reveal {
    id: usize,
    session_id: String,
    anchor: String,
    target: RevealTarget,
    started: Instant,
    pages: usize,
    previous_len: Option<usize>,
    copy_top: Option<(ListOffset, String)>,
}

impl Reveal {
    fn for_global(id: usize, hit: Hit) -> Self {
        Self {
            id,
            session_id: hit.session_id,
            anchor: hit.anchor,
            target: RevealTarget::Global,
            started: Instant::now(),
            pages: 0,
            previous_len: None,
            copy_top: None,
        }
    }

    // A changed streaming tail can prevent the host from recognizing a prefix insertion.
    // Respect both an automatic anchor shift and any scrolling while the page was loading.
    fn preserve_copy_top<'a>(
        &mut self,
        list: &ListState,
        anchor_at: impl Fn(usize) -> Option<&'a str>,
        locate: impl FnOnce(&str) -> Option<usize>,
    ) {
        if list.is_following_tail() {
            self.copy_top = None;
            return;
        }
        let mut top = list.logical_scroll_top();
        if let Some((before, anchor)) = self.copy_top.take()
            && before == top
            && anchor_at(top.item_ix) != Some(anchor.as_str())
            && let Some(moved) = locate(&anchor)
            && moved > top.item_ix
        {
            top.item_ix = moved;
            list.scroll_to(top);
        }
        self.copy_top = anchor_at(top.item_ix).map(|anchor| (top, anchor.to_owned()));
    }

    fn next_page(&mut self, loaded: usize) -> bool {
        if self.pages >= MAX_PAGES || self.previous_len.is_some_and(|len| loaded <= len) {
            return false;
        }
        self.pages += 1;
        self.previous_len = Some(loaded);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(snippet: &str) -> Hit {
        Hit {
            session_id: "saved".into(),
            anchor: "a".repeat(64),
            snippet: snippet.into(),
            matches: Some(1),
        }
    }

    fn reply(hits: Vec<Value>) -> Value {
        json!({"hits": hits, "indexing": false, "limited": false})
    }

    #[test]
    fn history_queries_count_characters_for_search_and_utf16_for_the_wire() {
        assert_eq!(Notice::check_query("🌍"), Some(Notice::Short));
        assert_eq!(Notice::check_query("一 二"), None);
        assert_eq!(Notice::check_query("ab\ncd"), Some(Notice::Invalid));
        assert_eq!(Notice::check_query(&"🌍".repeat(100)), None);
        assert_eq!(Notice::check_query(&"🌍".repeat(101)), Some(Notice::Long));
    }

    #[test]
    fn only_the_current_request_can_replace_results_or_show_an_error() {
        let mut history = History {
            query: "saved".into(),
            include_archived: false,
            stage: Stage::Pending { id: 2, token: 10 },
        };
        for (id, token) in [(1, 10), (2, 9), (2, 0)] {
            assert!(!history.receive(id, token, true, Err("request_failed".into()), &[]));
        }
        assert_eq!(history.notice(), Some(Notice::Searching));
        let mut data = reply(vec![]);
        data["indexing"] = json!(true);
        assert!(history.receive(2, 10, true, Ok(data), &[]));
        assert_eq!(history.notice(), Some(Notice::Indexing));
        assert!(!history.receive(2, 10, true, Err("request_failed".into()), &[]));
        assert_eq!(history.hits().unwrap().0, 10);
        history.stage = Stage::Pending { id: 2, token: 11 };
        assert!(!history.receive(2, 10, true, Ok(reply(vec![])), &[]));
        assert!(history.receive(2, 11, true, Err("private-host-error".into()), &[]));
        assert_eq!(history.notice(), Some(Notice::Failed));
        assert!(history.hits().is_none());
        history.stage = Stage::Pending { id: 2, token: 12 };
        assert!(history.receive(2, 12, false, Ok(reply(vec![])), &[]));
        assert!(history.query.is_empty());
        assert_eq!(history.notice(), None);
        assert!(!history.receive(2, 12, true, Ok(reply(vec![])), &[]));
    }

    #[test]
    fn archived_search_requires_opt_in_and_read_only_ephemeral_rows() {
        let mut data = reply(Vec::new());
        let message = json!({"key":35,"agent":"codex","title":"Report","projectName":"Docs","snippet":"Hello","matches":2});
        let title = json!({"key":36,"agent":"claude","title":"Hello title","projectName":""});
        data["archives"] =
            json!({"revision":4,"items":[message.clone(),title.clone()],"more":false});
        let pending = |include_archived| History {
            query: "Hello".into(),
            include_archived,
            stage: Stage::Pending { id: 0, token: 7 },
        };
        let mut normal = pending(false);
        assert!(normal.receive(0, 7, true, Ok(data.clone()), &[]));
        assert_eq!(normal.notice(), Some(Notice::BadReply));
        assert!(normal.archived_hits().is_none());
        let mut archived = pending(true);
        assert!(archived.receive(0, 7, true, Ok(data.clone()), &[]));
        let (token, revision, items) = archived.archived_hits().unwrap();
        assert_eq!((token, revision, items.len()), (7, 4, 2));
        assert_eq!(items[0].snippet.as_deref(), Some("Hello"));
        assert!(items[1].snippet.is_none());
        assert!(archived.hits().unwrap().1.is_empty());
        for (field, bad_value) in [
            ("key", json!(0)),
            ("key", json!(36)),
            ("agent", json!("fake-agent")),
            ("snippet", json!("")),
            ("matches", json!(0)),
            ("deletable", json!(true)),
            ("handle", json!("untrusted")),
            ("sessionId", json!("active-id")),
        ] {
            let mut malformed = data.clone();
            malformed["archives"]["items"][0][field] = bad_value;
            let mut search = pending(true);
            assert!(search.receive(0, 7, true, Ok(malformed), &[]));
            assert!(search.archived_hits().is_none());
            assert_eq!(search.notice(), Some(Notice::BadReply));
        }
        let mut expired = pending(true);
        assert!(expired.receive(0, 7, false, Ok(data), &[]));
        assert!(expired.archived_hits().is_none());
    }

    #[test]
    fn the_catalog_bounds_and_deduplicates_untrusted_history_hits() {
        let saved = json!({"sessionId":"saved","anchor":"a".repeat(64),"snippet":"saved text"});
        let hidden = json!({"sessionId":"gone","anchor":"b".repeat(64),"snippet":"other"});
        let visible = || ["saved"].into_iter();
        let data = reply(vec![hidden, saved.clone(), saved.clone()]);
        let results = Results::decode(data, visible()).unwrap();
        assert_eq!(results.hits.len(), 1);
        assert_eq!(results.hits[0].session_id, "saved");
        assert!(Results::decode(reply(vec![saved.clone(); MAX_HITS + 1]), visible()).is_none());
        for snippet in ["".to_owned(), "two\nlines".into(), "🌍".repeat(101)] {
            let mut invalid = saved.clone();
            invalid["snippet"] = json!(snippet);
            assert!(Results::decode(reply(vec![invalid]), visible()).is_none());
        }
        for anchor in ["a".repeat(63), "z".repeat(64)] {
            let mut invalid = saved.clone();
            invalid["anchor"] = json!(anchor);
            assert!(Results::decode(reply(vec![invalid]), visible()).is_none());
        }
        let mut invalid = saved;
        invalid["summary"] = json!({});
        assert!(Results::decode(reply(vec![invalid]), visible()).is_none());
    }

    #[test]
    fn outline_copy_preserves_the_visible_prompt_without_overriding_user_scroll() {
        use gpui::{ListAlignment, px};
        let list = ListState::new(6, ListAlignment::Top, px(540.));
        let mut reveal = Reveal::for_global(1, hit("old"));
        reveal.target = RevealTarget::SessionOutline;
        let mut top = ListOffset {
            item_ix: 1,
            offset_in_item: px(12.),
        };
        list.scroll_to(top);
        reveal.preserve_copy_top(&list, |_| Some("reading"), |_| unreachable!());
        reveal.preserve_copy_top(
            &list,
            |ix| (ix == 3).then_some("reading"),
            |anchor| {
                assert_eq!(anchor, "reading");
                Some(3)
            },
        );
        top.item_ix = 3;
        assert_eq!(list.logical_scroll_top(), top);

        top.offset_in_item = px(28.);
        list.scroll_to(top);
        reveal.preserve_copy_top(&list, |_| Some("moved"), |_| unreachable!());
        assert_eq!(list.logical_scroll_top(), top);
        list.splice(0..0, 2);
        reveal.preserve_copy_top(&list, |_| Some("moved"), |_| unreachable!());
        top.item_ix += 2;
        assert_eq!(list.logical_scroll_top(), top);
    }

    #[test]
    fn older_page_requests_stop_at_the_limit_or_on_no_progress() {
        let mut reveal = Reveal::for_global(1, hit("old"));
        assert!(reveal.next_page(10));
        assert!(!reveal.next_page(10));
        for i in 1..MAX_PAGES {
            assert!(reveal.next_page(10 + i));
        }
        assert!(!reveal.next_page(10 + MAX_PAGES));
    }

    #[test]
    fn unsupported_and_restricted_history_errors_map_without_retry() {
        let mut history = History {
            query: "saved".into(),
            include_archived: false,
            stage: Stage::Pending { id: 0, token: 4 },
        };
        assert!(history.receive(0, 4, true, Err("unsupported_op".into()), &[]));
        assert_eq!(history.notice(), Some(Notice::Unsupported));
        assert!(!Notice::Unsupported.retryable());

        history.stage = Stage::Pending { id: 0, token: 5 };
        assert!(history.receive(0, 5, true, Err("operation_restricted".into()), &[]));
        assert_eq!(history.notice(), Some(Notice::Restricted));
        assert!(!Notice::Restricted.retryable());

        let zh = Theme {
            dark: false,
            zh: true,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        assert!(!Notice::Searching.label_for(zh, true).contains("本机"));
        assert!(Notice::Searching.label_for(zh, false).contains("本机"));
    }
}
