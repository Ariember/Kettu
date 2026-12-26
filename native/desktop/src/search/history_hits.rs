//! Session-scoped full-history find (`sessions.find`) and stored outline (`sessions.outline`)
//! state for GPUI `--live` mode. Read-only: never invokes `sessions.outlineTitles` or any
//! model/network generation, never guesses message indices, and never logs query text.
use std::{collections::HashSet, time::Duration};

use gpui::{Context, Task, UniformListScrollHandle, Window};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Mode,
    index::{long_enough, query_words},
    live::RevealTarget,
};
use crate::{Session, Theme, Workbench, actions::Overlay, session::Message};

const DEBOUNCE: Duration = Duration::from_millis(120);
const QUERY_UNITS: usize = 200;
const MAX_SESSION_FIND_MATCHES: usize = 500;
const MAX_OUTLINE_ENTRIES: usize = 1_000;
const MAX_OUTLINE_TEXT_UNITS: usize = 200;
const MAX_OUTLINE_TITLE_UNITS: usize = 160;
const MAX_OUTLINE_BODY_UNITS: usize = 600;

pub(super) fn is_valid_anchor(anchor: &str) -> bool {
    anchor.len() == 64 && anchor.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(super) fn bound_session_key(session: &Session) -> Option<&str> {
    if !session.session_available()
        || session.live.error.is_some()
        || session.agent == crate::session::FAKE_AGENT
    {
        return None;
    }
    session.live.session_key()
}

fn safe_text(text: &str, max_units: usize) -> bool {
    text.encode_utf16().take(max_units + 1).count() <= max_units
        && !text.chars().any(char::is_control)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum SessionFindRole {
    User,
    Agent,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SessionFindHit {
    pub(super) anchor: String,
    pub(super) role: SessionFindRole,
    pub(super) occurrences: Option<u32>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SessionFindResults {
    action: String,
    pub(super) matches: Vec<SessionFindHit>,
    pub(super) capped: bool,
    pub(super) indexing: bool,
}

impl SessionFindResults {
    fn decode(value: Value) -> Option<Self> {
        if value.get("matches")?.as_array()?.len() > MAX_SESSION_FIND_MATCHES {
            return None;
        }
        let mut results: Self = serde_json::from_value(value).ok()?;
        if results.action != "sessionFind" {
            return None;
        }
        let mut seen = HashSet::with_capacity(results.matches.len());
        let mut valid = true;
        results.matches.retain(|hit| {
            if !is_valid_anchor(&hit.anchor) || hit.occurrences == Some(0) {
                valid = false;
                return false;
            }
            seen.insert(hit.anchor.clone())
        });
        valid.then_some(results)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SessionOutlineEntry {
    pub(super) anchor: String,
    pub(super) text: String,
    pub(super) title: Option<String>,
    pub(super) body: Option<String>,
    pub(super) at: Option<u64>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SessionOutlineResults {
    action: String,
    pub(super) entries: Vec<SessionOutlineEntry>,
    pub(super) truncated: bool,
}

impl SessionOutlineResults {
    fn decode(value: Value) -> Option<Self> {
        if value.get("entries")?.as_array()?.len() > MAX_OUTLINE_ENTRIES {
            return None;
        }
        let mut results: Self = serde_json::from_value(value).ok()?;
        if results.action != "sessionOutline" {
            return None;
        }
        let mut seen = HashSet::with_capacity(results.entries.len());
        let mut valid = true;
        results.entries.retain(|entry| {
            let title_ok = entry
                .title
                .as_deref()
                .is_none_or(|t| !t.trim().is_empty() && safe_text(t, MAX_OUTLINE_TITLE_UNITS));
            let body_ok = entry
                .body
                .as_deref()
                .is_none_or(|b| safe_text(b, MAX_OUTLINE_BODY_UNITS));
            if !is_valid_anchor(&entry.anchor)
                || !safe_text(&entry.text, MAX_OUTLINE_TEXT_UNITS)
                || !title_ok
                || !body_ok
                || entry.at.is_some_and(|ms| ms > (1 << 53) - 1)
            {
                valid = false;
                return false;
            }
            seen.insert(entry.anchor.clone())
        });
        valid.then_some(results)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SessionNotice {
    TooLong,
    Invalid,
    Connecting,
    Offline,
    Loading,
    Unsupported,
    Restricted,
    Failed,
    BadReply,
}

impl SessionNotice {
    fn check_query(query: &str) -> Option<Self> {
        if query.encode_utf16().take(QUERY_UNITS + 1).count() > QUERY_UNITS {
            return Some(Self::TooLong);
        }
        if query.chars().any(char::is_control) {
            return Some(Self::Invalid);
        }
        None
    }

    fn from_error_code(code: &str) -> Self {
        match code {
            "text_too_long" => Self::TooLong,
            "invalid_request" => Self::Invalid,
            "unsupported_op" => Self::Unsupported,
            "operation_restricted" | "auth_required" => Self::Restricted,
            "disconnected" | "not_connected" => Self::Offline,
            _ => Self::Failed,
        }
    }

    pub(super) fn find_label_for(self, t: Theme, remote: bool) -> &'static str {
        match self {
            Self::TooLong => t.tr(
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
            Self::Offline => t.tr(
                "Disconnected. Showing loaded messages only.",
                "已断开连接，仅查找已加载消息。",
            ),
            Self::Loading => t.tr("Searching earlier history…", "正在查找更早历史…"),
            Self::Unsupported => t.tr(
                "Host does not support full-history find. Searching loaded messages.",
                "当前主机不支持全历史查找，仅查找已加载消息。",
            ),
            Self::Restricted => t.tr(
                "Full-history find is unavailable for this session.",
                "当前会话无法使用全历史查找。",
            ),
            Self::Failed => t.tr("Could not search earlier history.", "查找更早历史失败。"),
            Self::BadReply => t.tr("Invalid history search response.", "历史查找响应无效。"),
        }
    }

    pub(super) fn outline_label_for(self, t: Theme, remote: bool) -> &'static str {
        match self {
            Self::TooLong | Self::Invalid => t.tr("Check the filter text.", "请检查筛选内容。"),
            Self::Connecting => {
                if remote {
                    t.tr("Connecting to remote computer…", "正在连接远程电脑…")
                } else {
                    t.tr("Connecting to local services…", "正在连接本机服务…")
                }
            }
            Self::Offline => t.tr(
                "Disconnected. Showing loaded messages only.",
                "已断开连接，仅显示已加载消息的大纲。",
            ),
            Self::Loading => t.tr("Loading full outline…", "正在读取完整大纲…"),
            Self::Unsupported => t.tr(
                "Host does not support full outline. Showing loaded messages.",
                "当前主机不支持完整大纲，仅显示已加载消息。",
            ),
            Self::Restricted => t.tr(
                "Full outline is unavailable for this session.",
                "当前会话无法读取完整大纲。",
            ),
            Self::Failed => t.tr(
                "Could not load full outline. Showing loaded messages.",
                "读取完整大纲失败，仅显示已加载消息。",
            ),
            Self::BadReply => t.tr(
                "Invalid outline response. Showing loaded messages.",
                "大纲响应无效，仅显示已加载消息。",
            ),
        }
    }

    pub(super) fn retryable(self) -> bool {
        matches!(self, Self::Failed | Self::BadReply)
    }

    pub(super) fn is_error(self) -> bool {
        matches!(
            self,
            Self::TooLong | Self::Invalid | Self::Offline | Self::Failed | Self::BadReply
        )
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum LocatorStatus {
    #[default]
    Idle,
    Loading {
        anchor: String,
    },
    Paused {
        anchor: String,
        pages_loaded: usize,
    },
    Failed {
        anchor: String,
        code: Option<String>,
    },
    NotFound,
}

impl LocatorStatus {
    pub(super) fn is_idle(&self) -> bool {
        matches!(self, Self::Idle)
    }
}

#[derive(Default)]
enum FindStage {
    #[default]
    Idle,
    Debouncing {
        _timer: Task<()>,
    },
    Pending {
        id: usize,
        token: u32,
        session_key: String,
    },
    Ready {
        results: SessionFindResults,
    },
    Failed(SessionNotice),
}

#[derive(Default)]
pub(super) struct SessionFindState {
    row: Option<usize>,
    session_key: String,
    query: String,
    stage: FindStage,
    pub(super) locator: LocatorStatus,
    pub(super) scroll: UniformListScrollHandle,
}

impl SessionFindState {
    pub(super) fn reset(&mut self) {
        self.row = None;
        self.session_key.clear();
        self.query.clear();
        self.stage = FindStage::Idle;
        self.locator = LocatorStatus::Idle;
    }

    pub(super) fn clear_locator(&mut self) {
        self.locator = LocatorStatus::Idle;
    }

    pub(super) fn matches_pending(&self, id: usize, token: u32) -> bool {
        token != 0
            && matches!(
                self.stage,
                FindStage::Pending {
                    id: row,
                    token: request,
                    ..
                } if row == id && request == token
            )
    }

    pub(super) fn results(&self) -> Option<&SessionFindResults> {
        match &self.stage {
            FindStage::Ready { results } => Some(results),
            _ => None,
        }
    }

    pub(super) fn notice(&self) -> Option<SessionNotice> {
        match &self.stage {
            FindStage::Debouncing { .. } | FindStage::Pending { .. } => {
                Some(SessionNotice::Loading)
            }
            FindStage::Failed(err) => Some(*err),
            _ => None,
        }
    }

    fn receive(
        &mut self,
        id: usize,
        token: u32,
        current_key: Option<&str>,
        current_query: bool,
        result: Result<Value, String>,
    ) -> bool {
        let FindStage::Pending {
            id: row,
            token: request,
            session_key,
        } = &self.stage
        else {
            return false;
        };
        if token == 0 || (id, token) != (*row, *request) {
            return false;
        }
        if !current_query || current_key != Some(session_key.as_str()) {
            self.reset();
            return true;
        }
        self.stage = match result {
            Ok(data) => match SessionFindResults::decode(data) {
                Some(results) => FindStage::Ready { results },
                None => FindStage::Failed(SessionNotice::BadReply),
            },
            Err(code) if code == "conflict" || code == "session_closed" => {
                self.reset();
                return true;
            }
            Err(code) => FindStage::Failed(SessionNotice::from_error_code(&code)),
        };
        true
    }
}

#[derive(Default)]
enum OutlineStage {
    #[default]
    Idle,
    Pending {
        id: usize,
        token: u32,
        session_key: String,
    },
    Ready {
        results: SessionOutlineResults,
    },
    Failed(SessionNotice),
}

#[derive(Default)]
pub(super) struct SessionOutlineState {
    row: Option<usize>,
    session_key: String,
    stage: OutlineStage,
    prompts: Vec<(usize, Box<str>)>,
    stale: bool,
    revision: u64,
    pub(super) locator: LocatorStatus,
    pub(super) action: OutlineAction,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum OutlineAction {
    #[default]
    Jump,
    Copy,
}

impl SessionOutlineState {
    pub(super) fn reset(&mut self) {
        if self.row.is_some() {
            self.revision = self.revision.wrapping_add(1);
        }
        self.row = None;
        self.session_key.clear();
        self.stage = OutlineStage::Idle;
        self.prompts.clear();
        self.stale = false;
        self.clear_locator();
    }

    fn update_prompts<'a>(
        &mut self,
        from: usize,
        prepended: usize,
        prompts: impl Iterator<Item = (usize, &'a str)> + Clone,
    ) {
        let start = self.prompts.partition_point(|(ix, _)| *ix < from);
        let old = &self.prompts[start..];
        let mut prior = old.iter();
        if prompts.clone().all(|(ix, anchor)| {
            prior
                .next()
                .is_some_and(|(old_ix, old_anchor)| *old_ix == ix && old_anchor.as_ref() == anchor)
        }) && prior.next().is_none()
        {
            return;
        }
        // Loading an older page moves the existing prompts but does not edit the outline.
        let changed = !old.iter().map(|(_, anchor)| anchor.as_ref()).eq(prompts
            .clone()
            .filter(|(ix, _)| *ix >= prepended)
            .map(|(_, anchor)| anchor));
        self.prompts.truncate(start);
        self.prompts
            .extend(prompts.map(|(ix, anchor)| (ix, Box::from(anchor))));
        if changed
            && matches!(
                self.stage,
                OutlineStage::Pending { .. } | OutlineStage::Ready { .. }
            )
        {
            // A rewrite can leave the visible text unchanged. Drop both the old rows
            // and any in-flight reply before the next render requests the new snapshot.
            self.stage = OutlineStage::Idle;
            self.revision = self.revision.wrapping_add(1);
        }
    }

    pub(super) fn clear_locator(&mut self) {
        self.locator = LocatorStatus::Idle;
        self.action = OutlineAction::Jump;
    }

    pub(super) fn pending_action(
        &self,
        row: usize,
        key: &str,
        anchor: &str,
    ) -> Option<OutlineAction> {
        (self.row == Some(row)
            && self.session_key == key
            && matches!(&self.locator, LocatorStatus::Loading { anchor: target } if target == anchor))
            .then_some(self.action)
    }

    pub(super) fn mark_stale_for_open(&mut self, row: usize, key: Option<&str>) {
        self.clear_locator();
        if self.row != Some(row) || key.is_none_or(|k| self.session_key != k) {
            self.reset();
            return;
        }
        self.stale = true;
    }

    pub(super) fn matches_pending(&self, id: usize, token: u32) -> bool {
        token != 0
            && matches!(
                self.stage,
                OutlineStage::Pending {
                    id: row,
                    token: request,
                    ..
                } if row == id && request == token
            )
    }

    pub(super) fn entries_for(&self, row: usize, key: &str) -> Option<&[SessionOutlineEntry]> {
        if self.row != Some(row) || self.session_key != key {
            return None;
        }
        match &self.stage {
            OutlineStage::Ready { results } => Some(&results.entries),
            _ => None,
        }
    }

    pub(super) fn truncated_for(&self, row: usize, key: &str) -> bool {
        if self.row != Some(row) || self.session_key != key {
            return false;
        }
        matches!(
            &self.stage,
            OutlineStage::Ready { results } if results.truncated
        )
    }

    pub(super) fn revision(&self) -> u64 {
        self.revision
    }

    pub(super) fn notice(&self) -> Option<SessionNotice> {
        match &self.stage {
            OutlineStage::Pending { .. } => Some(SessionNotice::Loading),
            OutlineStage::Failed(err) => Some(*err),
            _ => None,
        }
    }

    fn receive(
        &mut self,
        id: usize,
        token: u32,
        current_key: Option<&str>,
        result: Result<Value, String>,
    ) -> bool {
        let OutlineStage::Pending {
            id: row,
            token: request,
            session_key,
        } = &self.stage
        else {
            return false;
        };
        if token == 0 || (id, token) != (*row, *request) {
            return false;
        }
        if current_key != Some(session_key.as_str()) {
            self.reset();
            return true;
        }
        self.stale = false;
        self.stage = match result {
            Ok(data) => match SessionOutlineResults::decode(data) {
                Some(results) => OutlineStage::Ready { results },
                None => OutlineStage::Failed(SessionNotice::BadReply),
            },
            Err(code) if code == "conflict" || code == "session_closed" => {
                self.reset();
                return true;
            }
            Err(code) => OutlineStage::Failed(SessionNotice::from_error_code(&code)),
        };
        self.revision = self.revision.wrapping_add(1);
        true
    }
}

impl Workbench {
    fn current_session_find_query(
        &self,
        row: usize,
        session_key: &str,
        cx: &Context<Self>,
    ) -> bool {
        self.overlay == Some(Overlay::Find(Mode::Find))
            && self.active == row
            && self.services_ready()
            && self
                .sessions
                .get(row)
                .and_then(bound_session_key)
                .is_some_and(|key| key == session_key)
            && self.finder.find_input.as_ref().is_some_and(|input| {
                let input = input.read(cx);
                !input.is_composing() && input.value().trim() == self.finder.session_find.query
            })
    }

    pub(super) fn sync_session_find(
        &mut self,
        trimmed: &str,
        composing: bool,
        cx: &mut Context<Self>,
    ) -> Option<SessionNotice> {
        let live_error = self.live.as_ref()?.error.is_some();
        let active = self.active;
        let Some(session) = self.sessions.get(active) else {
            self.finder.session_find.reset();
            return None;
        };
        let Some(key) = bound_session_key(session).map(str::to_owned) else {
            self.finder.session_find.reset();
            return None;
        };
        if !session.live.current() || !self.older_page_state(active).has_more {
            if self.finder.session_find.row.is_some() || !self.finder.session_find.locator.is_idle()
            {
                self.finder.session_find.reset();
            }
            return None;
        }
        let same_target = self.finder.session_find.row == Some(active)
            && self.finder.session_find.session_key == key
            && self.finder.session_find.query == trimmed;
        if !same_target || composing || !self.services_ready() {
            let keep_locator = same_target && !composing;
            let prev_locator = if keep_locator {
                std::mem::take(&mut self.finder.session_find.locator)
            } else {
                self.cancel_session_reveal_for(Mode::Find);
                LocatorStatus::Idle
            };
            self.finder.session_find.reset();
            self.finder.session_find.locator = prev_locator;
        }
        if trimmed.is_empty() || composing || !long_enough(&query_words(trimmed)) {
            return None;
        }
        if let Some(notice) = SessionNotice::check_query(trimmed) {
            return Some(notice);
        }
        if !self.services_ready() {
            return Some(if live_error {
                SessionNotice::Offline
            } else {
                SessionNotice::Connecting
            });
        }
        if self.finder.session_find.row == Some(active)
            && self.finder.session_find.session_key == key
            && self.finder.session_find.query == trimmed
            && !matches!(self.finder.session_find.stage, FindStage::Idle)
        {
            return self.finder.session_find.notice();
        }

        let key_for_timer = key.clone();
        let timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DEBOUNCE).await;
            let _ = this.update(cx, |this, cx| {
                if !this.current_session_find_query(active, &key_for_timer, cx)
                    || !this.older_page_state(active).has_more
                {
                    this.finder.session_find.reset();
                    cx.notify();
                    return;
                }
                let data = json!({
                    "action": "sessionFind",
                    "query": this.finder.session_find.query,
                });
                this.finder.session_find.stage = match this.send_service("search", active, data, cx)
                {
                    Some(token) => FindStage::Pending {
                        id: active,
                        token,
                        session_key: key_for_timer,
                    },
                    None => FindStage::Failed(SessionNotice::Failed),
                };
                cx.notify();
            });
        });
        self.finder.session_find.row = Some(active);
        self.finder.session_find.session_key = key;
        self.finder.session_find.query = trimmed.to_owned();
        self.finder.session_find.stage = FindStage::Debouncing { _timer: timer };
        self.finder.session_find.notice()
    }

    pub(super) fn retry_session_find(&mut self, cx: &mut Context<Self>) {
        self.finder.session_find.reset();
        self.cancel_session_reveal_for(Mode::Find);
        cx.notify();
    }

    pub(super) fn receive_session_find(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.finder.session_find.matches_pending(id, token) {
            return false;
        }
        let current_key = (self.active == id)
            .then(|| self.sessions.get(id).and_then(bound_session_key))
            .flatten()
            .map(str::to_owned);
        let current_query = current_key
            .as_deref()
            .is_some_and(|key| self.current_session_find_query(id, key, cx));
        if self.finder.session_find.receive(
            id,
            token,
            current_key.as_deref(),
            current_query,
            result,
        ) {
            cx.notify();
            return true;
        }
        false
    }

    pub(super) fn update_outline_prompts(&mut self, id: usize, from: usize, prepended: usize) {
        let (Some(session), Some(host)) = (self.sessions.get(id), self.host.as_ref()) else {
            return;
        };
        let outline = &mut self.finder.session_outline;
        if outline.row != Some(id)
            || bound_session_key(session) != Some(outline.session_key.as_str())
        {
            return;
        }
        let prompts = session
            .messages
            .iter()
            .enumerate()
            .skip(from)
            .filter_map(|(ix, msg)| {
                if !matches!(msg, Message::User(_)) {
                    return None;
                }
                host.message_anchor(id, ix).map(|anchor| (ix, anchor))
            });
        outline.update_prompts(from, prepended, prompts);
    }

    pub(super) fn sync_session_outline(&mut self, cx: &mut Context<Self>) -> Option<SessionNotice> {
        let live_error = self.live.as_ref()?.error.is_some();
        let active = self.active;
        let Some(session) = self.sessions.get(active) else {
            self.finder.session_outline.reset();
            return None;
        };
        let Some(key) = bound_session_key(session).map(str::to_owned) else {
            self.finder.session_outline.reset();
            return None;
        };
        if !self.services_ready() {
            if self.finder.session_outline.row != Some(active)
                || self.finder.session_outline.session_key != key
            {
                self.finder.session_outline.reset();
            }
            return Some(if live_error {
                SessionNotice::Offline
            } else {
                SessionNotice::Connecting
            });
        }
        let same_target = self.finder.session_outline.row == Some(active)
            && self.finder.session_outline.session_key == key;
        if same_target
            && !self.finder.session_outline.stale
            && !matches!(self.finder.session_outline.stage, OutlineStage::Idle)
        {
            return self.finder.session_outline.notice();
        }
        if !same_target {
            self.cancel_session_reveal_for(Mode::Outline);
            self.finder.session_outline.reset();
        }

        self.finder.session_outline.row = Some(active);
        self.finder.session_outline.session_key = key.clone();
        self.finder.session_outline.stale = false;
        self.update_outline_prompts(active, 0, 0);
        // An unchanged request may still be in flight when the outline is reopened.
        if matches!(
            self.finder.session_outline.stage,
            OutlineStage::Pending { .. }
        ) {
            return Some(SessionNotice::Loading);
        }
        let data = json!({ "action": "sessionOutline" });
        self.finder.session_outline.stage = match self.send_service("search", active, data, cx) {
            Some(token) => OutlineStage::Pending {
                id: active,
                token,
                session_key: key,
            },
            None => OutlineStage::Failed(SessionNotice::Failed),
        };
        self.finder.session_outline.notice()
    }

    pub(super) fn retry_session_outline(&mut self, cx: &mut Context<Self>) {
        self.finder.session_outline.reset();
        cx.notify();
    }

    pub(super) fn receive_session_outline(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.finder.session_outline.matches_pending(id, token) {
            return false;
        }
        let current_key = (self.active == id)
            .then(|| self.sessions.get(id).and_then(bound_session_key))
            .flatten()
            .map(str::to_owned);
        if self
            .finder
            .session_outline
            .receive(id, token, current_key.as_deref(), result)
        {
            cx.notify();
            return true;
        }
        false
    }

    pub(super) fn locate_session_find_anchor(
        &mut self,
        row: usize,
        anchor: String,
        keep_overlay: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if row != self.active || !is_valid_anchor(&anchor) {
            return;
        }
        if let Some(msg_ix) = self
            .host
            .as_ref()
            .and_then(|host| host.message_index(row, &anchor))
        {
            self.finder.session_find.clear_locator();
            self.cancel_session_reveal_for(Mode::Find);
            if let Some(input) = self.finder.find_input.clone()
                && let Some(session) = self.sessions.get(row)
            {
                let q = input.read(cx).value().to_string();
                self.finder
                    .find
                    .sync(row, session, &q, &mut self.finder.index);
            }
            let _ = self.finder.find.select_message_index(msg_ix);
            if keep_overlay {
                self.reveal_find_message(row, msg_ix, true, window, cx);
            } else {
                self.jump_to_message(row, msg_ix, window, cx);
            }
            return;
        }
        let Some(session_key) = self
            .sessions
            .get(row)
            .and_then(bound_session_key)
            .map(str::to_owned)
        else {
            return;
        };
        if !self.older_page_state(row).has_more {
            self.finder.session_find.locator = LocatorStatus::NotFound;
            cx.notify();
            return;
        }
        self.finder.session_find.locator = LocatorStatus::Loading {
            anchor: anchor.clone(),
        };
        self.start_session_reveal(
            row,
            session_key,
            anchor,
            RevealTarget::SessionFind { keep_overlay },
            window,
            cx,
        );
        if keep_overlay && let Some(inp) = self.finder.find_input.clone() {
            inp.update(cx, |state, cx| state.focus(window, cx));
        }
    }

    pub(super) fn locate_session_outline_anchor(
        &mut self,
        row: usize,
        anchor: String,
        action: OutlineAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if row != self.active
            || self.overlay != Some(Overlay::Find(Mode::Outline))
            || !is_valid_anchor(&anchor)
        {
            return;
        }
        self.cancel_outline_locator(cx);
        if let Some(msg_ix) = self
            .host
            .as_ref()
            .and_then(|host| host.message_index(row, &anchor))
        {
            match action {
                OutlineAction::Jump => self.jump_to_message(row, msg_ix, window, cx),
                OutlineAction::Copy => self.copy_outline_prompt(msg_ix, cx),
            }
            return;
        }
        let Some(session_key) = self
            .sessions
            .get(row)
            .and_then(bound_session_key)
            .map(str::to_owned)
        else {
            return;
        };
        if self.finder.session_outline.row != Some(row)
            || self.finder.session_outline.session_key != session_key
            || !self.older_page_state(row).has_more
        {
            self.finder.session_outline.locator = LocatorStatus::NotFound;
            cx.notify();
            return;
        }
        self.finder.session_outline.action = action;
        self.finder.session_outline.locator = LocatorStatus::Loading {
            anchor: anchor.clone(),
        };
        self.start_session_reveal(
            row,
            session_key,
            anchor,
            RevealTarget::SessionOutline,
            window,
            cx,
        );
    }

    pub(super) fn cancel_find_locator(&mut self, cx: &mut Context<Self>) {
        self.finder.session_find.clear_locator();
        self.cancel_session_reveal_for(Mode::Find);
        cx.notify();
    }

    pub(super) fn cancel_outline_locator(&mut self, cx: &mut Context<Self>) {
        self.finder.session_outline.clear_locator();
        self.cancel_session_reveal_for(Mode::Outline);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_find_decode_enforces_schema_bounds_and_deduplicates_anchors() {
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        let ok = json!({
            "action": "sessionFind",
            "matches": [
                { "anchor": a, "role": "user", "occurrences": 2 },
                { "anchor": a, "role": "user", "occurrences": 2 },
                { "anchor": b, "role": "agent" }
            ],
            "capped": false,
            "indexing": true
        });
        let parsed = SessionFindResults::decode(ok).unwrap();
        assert_eq!(parsed.matches.len(), 2);
        assert!(parsed.indexing);
        assert_eq!(parsed.matches[0].role, SessionFindRole::User);
        assert_eq!(parsed.matches[0].occurrences, Some(2));
        assert_eq!(parsed.matches[1].role, SessionFindRole::Agent);

        // Reject invalid anchor, zero occurrences, unknown fields, and wrong action.
        assert!(
            SessionFindResults::decode(json!({
                "action": "sessionFind",
                "matches": [{ "anchor": "short", "role": "user" }],
                "capped": false,
                "indexing": false
            }))
            .is_none()
        );
        assert!(
            SessionFindResults::decode(json!({
                "action": "sessionFind",
                "matches": [{ "anchor": b, "role": "user", "occurrences": 0 }],
                "capped": false,
                "indexing": false
            }))
            .is_none()
        );
        assert!(
            SessionFindResults::decode(json!({
                "action": "sessionFind",
                "matches": [{ "anchor": b, "role": "user", "entryId": "raw" }],
                "capped": false,
                "indexing": false
            }))
            .is_none()
        );
        assert!(
            SessionFindResults::decode(json!({
                "action": "other",
                "matches": [],
                "capped": false,
                "indexing": false
            }))
            .is_none()
        );
    }

    #[test]
    fn session_outline_decode_validates_fields_and_rejects_control_chars() {
        let a = "1".repeat(64);
        let ok = json!({
            "action": "sessionOutline",
            "entries": [
                { "anchor": a, "text": "Fix bug", "title": "Stored title", "body": "Fix bug details", "at": 1700000000000_u64 },
                { "anchor": a, "text": "Duplicate", "title": null }
            ],
            "truncated": true
        });
        let parsed = SessionOutlineResults::decode(ok).unwrap();
        assert_eq!(parsed.entries.len(), 1);
        assert!(parsed.truncated);
        assert_eq!(parsed.entries[0].title.as_deref(), Some("Stored title"));
        assert_eq!(parsed.entries[0].at, Some(1_700_000_000_000));
        for at in [json!(-1), json!(0.5), json!("123"), json!(1_u64 << 53)] {
            assert!(
                SessionOutlineResults::decode(json!({
                    "action": "sessionOutline",
                    "entries": [{ "anchor": a, "text": "Prompt", "title": null, "at": at }],
                    "truncated": false
                }))
                .is_none()
            );
        }

        // Reject control chars in title/text and empty string title.
        assert!(
            SessionOutlineResults::decode(json!({
                "action": "sessionOutline",
                "entries": [{ "anchor": a, "text": "line1\nline2", "title": null }],
                "truncated": false
            }))
            .is_none()
        );
        assert!(
            SessionOutlineResults::decode(json!({
                "action": "sessionOutline",
                "entries": [{ "anchor": a, "text": "ok", "title": "   " }],
                "truncated": false
            }))
            .is_none()
        );
    }

    #[test]
    fn outline_refreshes_after_a_prompt_rewrite_but_not_streaming_or_paging() {
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        let mut state = SessionOutlineState {
            row: Some(2),
            session_key: "thread".into(),
            ..Default::default()
        };
        state.update_prompts(0, 0, [(0, a.as_str()), (2, b.as_str())].into_iter());
        state.stage = OutlineStage::Pending {
            id: 2,
            token: 5,
            session_key: "thread".into(),
        };
        let response = json!({
            "action": "sessionOutline",
            "entries": [{"anchor": a, "text": "A"}, {"anchor": b, "text": "B"}],
            "truncated": false
        });
        assert!(state.receive(2, 5, Some("thread"), Ok(response)));
        let revision = state.revision();
        state.update_prompts(3, 0, std::iter::empty());
        state.update_prompts(0, 0, [(0, a.as_str()), (2, b.as_str())].into_iter());
        state.update_prompts(
            0,
            2,
            [(0, "earlier"), (2, a.as_str()), (4, b.as_str())].into_iter(),
        );
        assert_eq!(state.revision(), revision);
        assert_eq!(state.entries_for(2, "thread").unwrap().len(), 2);

        // Replacing the last prompt can leave both the message count and the text unchanged.
        state.update_prompts(4, 0, [(4, "replacement")].into_iter());
        assert_ne!(state.revision(), revision);
        assert!(state.entries_for(2, "thread").is_none());
        assert!(matches!(state.stage, OutlineStage::Idle));
    }

    #[test]
    fn an_outline_reply_cannot_restore_a_retracted_prompt() {
        let mut state = SessionOutlineState {
            row: Some(2),
            session_key: "thread".into(),
            ..Default::default()
        };
        state.update_prompts(0, 0, [(0, "first"), (2, "second")].into_iter());
        state.stage = OutlineStage::Pending {
            id: 2,
            token: 9,
            session_key: "thread".into(),
        };
        state.mark_stale_for_open(2, Some("thread"));
        state.update_prompts(0, 0, [(0, "first"), (2, "second")].into_iter());
        assert!(state.matches_pending(2, 9));
        state.update_prompts(2, 0, std::iter::empty());
        assert!(!state.matches_pending(2, 9));
        assert!(!state.receive(2, 9, Some("thread"), Err("unsupported_op".into())));
        assert!(matches!(state.stage, OutlineStage::Idle));
    }

    #[test]
    fn pending_outline_copy_is_bound_to_one_session_and_anchor() {
        let mut state = SessionOutlineState {
            row: Some(2),
            session_key: "session-a".into(),
            locator: LocatorStatus::Loading {
                anchor: "target".into(),
            },
            action: OutlineAction::Copy,
            ..Default::default()
        };
        assert_eq!(
            state.pending_action(2, "session-a", "target"),
            Some(OutlineAction::Copy)
        );
        assert_eq!(state.pending_action(3, "session-a", "target"), None);
        assert_eq!(state.pending_action(2, "session-b", "target"), None);
        assert_eq!(state.pending_action(2, "session-a", "other"), None);
        state.mark_stale_for_open(2, Some("session-a"));
        assert_eq!(state.pending_action(2, "session-a", "target"), None);
        assert_eq!(state.action, OutlineAction::Jump);
    }

    #[test]
    fn session_find_and_outline_ignore_stale_tokens_and_switched_sessions() {
        let anchor = "c".repeat(64);
        let mut find = SessionFindState {
            row: Some(1),
            session_key: "sess-a".into(),
            query: "needle".into(),
            stage: FindStage::Pending {
                id: 1,
                token: 7,
                session_key: "sess-a".into(),
            },
            ..Default::default()
        };
        let payload = json!({
            "action": "sessionFind",
            "matches": [{ "anchor": anchor, "role": "user" }],
            "capped": false,
            "indexing": false
        });
        // Wrong row, wrong token, or zero token must be ignored.
        assert!(!find.receive(2, 7, Some("sess-a"), true, Ok(payload.clone())));
        assert!(!find.receive(1, 6, Some("sess-a"), true, Ok(payload.clone())));
        assert!(!find.receive(1, 0, Some("sess-a"), true, Ok(payload.clone())));
        assert_eq!(find.notice(), Some(SessionNotice::Loading));

        // Switched session resets instead of adopting stale payload.
        assert!(find.receive(1, 7, Some("sess-b"), true, Ok(payload.clone())));
        assert!(find.results().is_none());
        assert_eq!(find.notice(), None);

        // Outline ignores stale tokens and maps unsupported_op cleanly.
        let mut outline = SessionOutlineState {
            row: Some(0),
            session_key: "sess-a".into(),
            stage: OutlineStage::Pending {
                id: 0,
                token: 3,
                session_key: "sess-a".into(),
            },
            ..Default::default()
        };
        assert!(!outline.receive(0, 2, Some("sess-a"), Err("unsupported_op".into())));
        assert!(outline.receive(0, 3, Some("sess-a"), Err("unsupported_op".into())));
        assert_eq!(outline.notice(), Some(SessionNotice::Unsupported));
        assert!(outline.entries_for(0, "sess-a").is_none());
    }
}
