//! Ctrl+K reads the host's persisted index. Only the selected hit needs a replica.
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

use gpui::{Context, Task, Window};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Mode,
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Results {
    hits: Vec<Hit>,
    indexing: bool,
    limited: bool,
}

impl Results {
    fn decode<'a>(value: Value, keys: impl Iterator<Item = &'a str>) -> Option<Self> {
        if value.get("hits")?.as_array()?.len() > MAX_HITS {
            return None;
        }
        let mut results: Self = serde_json::from_value(value).ok()?;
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

    pub(super) fn label(self, t: Theme) -> &'static str {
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
            Self::Connecting => t.tr("Connecting to local services…", "正在连接本机服务…"),
            Self::Offline => t.tr(
                "Reconnect to search local conversations.",
                "请重新连接本机服务后再搜索对话。",
            ),
            Self::Searching => t.tr("Searching local conversations…", "正在搜索本机对话…"),
            Self::Indexing => t.tr(
                "Indexing local history. Some results may be missing.",
                "正在为本机历史建立索引，结果可能不完整。",
            ),
            Self::Limited => t.tr(
                "Showing the first 50 matching conversations.",
                "仅显示前 50 个匹配的对话。",
            ),
            Self::Failed => t.tr(
                "Could not search local conversations.",
                "搜索本机对话失败。",
            ),
            Self::BadReply => t.tr("Invalid search response.", "本机搜索响应无效。"),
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
    stage: Stage,
}

impl History {
    pub(super) fn hits(&self) -> Option<(u32, &[Hit])> {
        match &self.stage {
            Stage::Ready { token, results } => Some((*token, &results.hits)),
            _ => None,
        }
    }

    fn notice(&self) -> Option<Notice> {
        match &self.stage {
            Stage::Debouncing { .. } | Stage::Pending { .. } => Some(Notice::Searching),
            Stage::Failed(error) => Some(*error),
            Stage::Ready { results, .. } if results.indexing => Some(Notice::Indexing),
            Stage::Ready { results, .. } if results.limited => Some(Notice::Limited),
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
            Ok(data) => match Results::decode(data, sessions.iter().filter_map(listed_key)) {
                Some(results) => Stage::Ready { token, results },
                None => Stage::Failed(Notice::BadReply),
            },
            Err(code) => Stage::Failed(match code.as_str() {
                "text_too_long" => Notice::Long,
                "invalid_request" => Notice::Invalid,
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

    fn current_history_query(&self, cx: &Context<Self>) -> bool {
        self.overlay == Some(Overlay::Find(Mode::Global))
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
        if self.finder.history.query != query || composing || !self.services_ready() {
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
                let data = json!({"action":"search","query":this.finder.history.query});
                this.finder.history.stage = match this.send_service("search", id, data, cx) {
                    Some(token) => Stage::Pending { id, token },
                    None => Stage::Failed(Notice::Failed),
                };
                cx.notify();
            });
        });
        self.finder.history = History {
            query: query.to_owned(),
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
        self.finder.resources.disconnect();
        self.finder.reveal = None;
        self.finder.global.clear_results();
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
        self.finder.reveal = Some(Reveal {
            id,
            hit,
            started: Instant::now(),
            pages: 0,
            previous_len: None,
        });
        if self.sessions[id].live.current() {
            self.search_thread_loaded(id, 0, cx);
        }
    }

    pub(crate) fn search_reveal_active(&self, id: usize) -> bool {
        self.finder
            .reveal
            .as_ref()
            .is_some_and(|pending| pending.id == id)
    }

    pub(crate) fn clear_search_reveal(&mut self) {
        self.finder.reveal = None;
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
        self.finder.reveal = None;
        self.notice(
            self.theme.tr(
                "Could not load older messages to locate the match.",
                "无法加载更早的消息以定位匹配内容。",
            ),
            cx,
        );
        true
    }

    // Full snapshots and older pages start at zero. Ignore incremental updates
    // while a page is in flight so streaming cannot enqueue additional pages.
    pub(crate) fn search_thread_loaded(&mut self, id: usize, from: usize, cx: &mut Context<Self>) {
        let Some(mut pending) = self.finder.reveal.take() else {
            return;
        };
        if self.active != pending.id || self.page != Page::Chat || self.overlay.is_some() {
            return;
        }
        if id != pending.id || from != 0 {
            self.finder.reveal = Some(pending);
            return;
        }
        let session = &self.sessions[id];
        if !session.live.current() || listed_key(session) != Some(pending.hit.session_id.as_str()) {
            return;
        }
        let loaded = session.messages.len();
        if pending.started.elapsed() <= REVEAL_WINDOW {
            if let Some(index) = self
                .host
                .as_ref()
                .and_then(|host| host.message_index(id, &pending.hit.anchor))
            {
                self.thread.request_reveal(id, index);
                cx.notify();
                return;
            }
            if self.is_loading_older_page(id) {
                self.finder.reveal = Some(pending);
                return;
            }
            if self.has_older_page() && pending.next_page(loaded) && self.load_older_page(id, cx) {
                self.finder.reveal = Some(pending);
                return;
            }
        }
        self.notice(
            self.theme.tr(
                "Session opened. Could not locate the match in the loaded messages.",
                "会话已打开，未能在已加载的消息中定位匹配内容。",
            ),
            cx,
        );
    }
}

pub(super) struct Reveal {
    id: usize,
    hit: Hit,
    started: Instant,
    pages: usize,
    previous_len: Option<usize>,
}

impl Reveal {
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
    fn older_page_requests_stop_at_the_limit_or_on_no_progress() {
        let mut reveal = Reveal {
            id: 1,
            hit: hit("old"),
            started: Instant::now(),
            pages: 0,
            previous_len: None,
        };
        assert!(reveal.next_page(10));
        assert!(!reveal.next_page(10));
        for i in 1..MAX_PAGES {
            assert!(reveal.next_page(10 + i));
        }
        assert!(!reveal.next_page(10 + MAX_PAGES));
    }
}
