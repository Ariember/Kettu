//! The optional Requests tab follows the visible conversation. Its replies are
//! versioned separately from prompts and queue edits: a stale pane response must
//! never restore a draft or appear under a different conversation.
mod pane;

use crate::{Page, Pane, Workbench, host::Request};
use gpui::{AnyElement, Context, ScrollHandle, Task, Window};
use serde::Deserialize;
use std::time::Duration;

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Tokens {
    input: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
    output: Option<u64>,
    reasoning: Option<u64>,
}

#[derive(Deserialize)]
struct Part {
    label: String,
    preview: String,
    count: u64,
    error: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Row {
    id: String,
    pub(crate) prompt: String,
    sent_at: Option<i64>,
    elapsed: Option<u64>,
    pub(crate) tools: u64,
    pub(crate) records: u64,
    sent: Vec<Part>,
    received: Vec<Part>,
    stop: Option<String>,
    status: String,
    tokens: Tokens,
}

impl Row {
    pub(crate) fn token_total(&self) -> Option<u64> {
        // Match shared/model-requests.inputTotal. Reasoning is part of output.
        let t = &self.tokens;
        t.input.or(t.cache_read).or(t.cache_write)?;
        Some(
            [t.input, t.cache_read, t.cache_write, t.output]
                .into_iter()
                .flatten()
                .sum(),
        )
    }
}

#[derive(Deserialize)]
pub(crate) struct RequestPage {
    rows: Vec<Row>,
    more: bool,
}

#[derive(Default, PartialEq)]
struct Stamp {
    synced: bool,
    running: bool,
    waiting: bool,
    started: Option<i64>,
    at: Option<i64>,
    output: Option<u64>,
}

/// An on-demand outline of the selected turn, with message content and
/// identifiers removed by the adapter before it leaves the isolated host.
#[derive(Default)]
pub(crate) enum Raw {
    #[default]
    Loading,
    // The expanded turn changed. Its next read must wait until its page is
    // current and visible, even if the user switched tabs during the refresh.
    WaitingForPage,
    Failed,
    Ready {
        text: gpui::SharedString,
        omitted: usize,
    },
}

#[derive(Default)]
pub(crate) struct Requests {
    owner: Option<usize>,
    token: u32,
    stamp: Stamp,
    refresh: Option<Task<()>>,
    pub(crate) loading: bool,
    pub(crate) failed: bool,
    pub(crate) rows: Vec<Row>,
    more: bool,
    pub(crate) expanded: Option<String>,
    pub(crate) scroll: ScrollHandle,
    raw_token: u32,
    pub(crate) raw: Raw,
}

impl Requests {
    fn begin(&mut self, owner: usize, stamp: Stamp) -> u32 {
        if self.owner != Some(owner) {
            *self = Self {
                token: self.token,
                raw_token: self.raw_token,
                owner: Some(owner),
                ..Self::default()
            };
        } else if self.selected().is_some_and(|row| row.status == "running") {
            // Retire the old document (including any in-flight read) before
            // debouncing. Completed turns remain usable while a new turn runs.
            self.raw = Raw::WaitingForPage;
        }
        self.token = self.token.wrapping_add(1);
        self.stamp = stamp;
        self.loading = true;
        self.failed = false;
        self.token
    }

    // Whether the expanded turn needs a fresh read. A hidden pane cannot
    // issue it immediately, so keep this state until read_records starts.
    pub(crate) fn receive(&mut self, id: usize, token: u32, page: Option<RequestPage>) -> bool {
        if self.owner != Some(id) || self.token != token || !self.loading {
            return false;
        }
        self.loading = false;
        self.failed = page.is_none();
        if let Some(page) = page {
            let previous = self.selected().map(|row| row.records);
            self.rows = page.rows;
            self.more = page.more;
            if let Some(row) = self.selected() {
                if previous != Some(row.records) {
                    self.raw = Raw::WaitingForPage;
                }
                return matches!(self.raw, Raw::WaitingForPage);
            }
            self.collapse();
        } else if matches!(self.raw, Raw::WaitingForPage) {
            self.raw = Raw::Failed;
        }
        false
    }

    fn selected(&self) -> Option<&Row> {
        let id = self.expanded.as_ref()?;
        self.rows.iter().find(|row| &row.id == id)
    }

    fn collapse(&mut self) {
        self.expanded = None;
        self.raw = Raw::Loading;
    }

    fn read_records(&mut self) -> Option<Request> {
        let row = self.selected()?;
        if self.loading && row.status == "running" {
            self.raw = Raw::WaitingForPage;
            return None;
        }
        let turn = row.id.clone();
        self.raw = Raw::Loading;
        self.raw_token = self.raw_token.wrapping_add(1);
        Some(Request::Records {
            token: self.raw_token,
            turn,
        })
    }

    pub(crate) fn records(&mut self, id: usize, token: u32, text: Option<String>, omitted: usize) {
        if self.owner != Some(id) || self.raw_token != token || !matches!(self.raw, Raw::Loading) {
            return;
        }
        let Some(row) = self.selected() else { return };
        // The adapter coalesces simultaneous reads of the same turn. A fresh
        // token can therefore carry an earlier snapshot. Count full records,
        // including any excluded by the preview's byte/line budget, only once.
        let text = text.filter(|body| {
            let Ok(records) = serde_json::from_str::<Vec<serde::de::IgnoredAny>>(body) else {
                return false;
            };
            let Some(total) = records.len().checked_add(omitted) else {
                return false;
            };
            let total = total as u64;
            // During streaming the log can grow between reading a page and
            // opening its detail. A finished turn's extent is fixed.
            total == row.records || (row.status == "running" && total > row.records)
        });
        self.raw = match text {
            Some(body) => Raw::Ready {
                text: body.into(),
                omitted,
            },
            None => Raw::Failed,
        };
    }

    fn copy_text(&self, active: usize, token: u32) -> Option<gpui::SharedString> {
        if self.owner == Some(active)
            && self.raw_token == token
            && self.expanded.is_some()
            && let Raw::Ready { text, .. } = &self.raw
        {
            Some(text.clone())
        } else {
            None
        }
    }

    pub(crate) fn disconnected(&mut self) {
        self.stamp.synced = false;
        self.refresh = None;
        self.loading = false;
        self.failed = self.owner.is_some();
        if self.expanded.is_some() && matches!(self.raw, Raw::Loading | Raw::WaitingForPage) {
            self.raw = Raw::Failed;
        }
    }

    pub(crate) fn watch_failed(&mut self, id: usize) {
        if self.owner == Some(id) {
            self.disconnected();
        }
    }
}

impl Workbench {
    pub(crate) fn open_request_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        self.show_pane(Some(Pane::Requests), cx);
    }

    fn toggle_request(&mut self, id: String, cx: &mut Context<Self>) {
        if self.pane != Some(Pane::Requests) || self.requests.owner != Some(self.active) {
            return;
        }
        if self.requests.expanded.as_ref() == Some(&id) {
            self.requests.collapse();
            cx.notify();
        } else if self.requests.rows.iter().any(|row| row.id == id) {
            self.requests.expanded = Some(id);
            self.reload_raw(cx);
        }
    }

    pub(crate) fn reload_raw(&mut self, cx: &mut Context<Self>) {
        if self.live.is_some() {
            // Only the isolated ACP fixture exposes redacted wire records.
            cx.notify();
            return;
        }
        if self.page == Page::Chat
            && self.pane == Some(Pane::Requests)
            && self.requests.owner == Some(self.active)
        {
            if let Some(request) = self.requests.read_records()
                && !self.send_host(request, cx)
            {
                self.requests.raw = Raw::Failed;
            }
            cx.notify();
        }
    }

    fn request_stamp(&self) -> Stamp {
        let session = &self.sessions[self.active];
        let last = session
            .host_info
            .usage
            .as_ref()
            .and_then(|u| u.last_request.as_ref());
        Stamp {
            synced: session.live.current(),
            running: session.running,
            waiting: session.waiting,
            started: session.host_info.turn_started_at,
            at: last.map(|r| r.at),
            output: last.and_then(|r| r.output),
        }
    }

    pub(crate) fn sync_request_panel(&mut self, cx: &mut Context<Self>) {
        self.requests.refresh = None;
        if self.pane == Some(Pane::Requests) && self.page == Page::Chat {
            self.refresh_requests(cx);
        }
    }

    fn refresh_requests(&mut self, cx: &mut Context<Self>) {
        let token = self.requests.begin(self.active, self.request_stamp());
        self.fetch_request_page(token, cx);
    }

    fn fetch_request_page(&mut self, token: u32, cx: &mut Context<Self>) {
        let row = &self.sessions[self.active];
        if self.live.is_some() && !row.live.current() {
            // Restoring a saved tab opens its panel before the snapshot arrives.
            // Keep it loading until Update::Thread or the watch failure.
            if row.live.error.is_some() || !self.services_ready() {
                self.requests.receive(self.active, token, None);
            }
        } else if self.host.is_none() || row.messages.is_empty() {
            self.requests.receive(
                self.active,
                token,
                Some(RequestPage {
                    rows: vec![],
                    more: false,
                }),
            );
        } else if !self.send_host(Request::Requests { token }, cx) {
            self.requests.receive(self.active, token, None);
        }
        cx.notify();
    }

    // Mirror the renderer's 400 ms debounce on status / usage changes. A new
    // message fragment alone never reads a history page.
    pub(crate) fn update_request_panel(&mut self, id: usize, cx: &mut Context<Self>) {
        if self.active != id || self.page != Page::Chat || self.pane != Some(Pane::Requests) {
            return;
        }
        let stamp = self.request_stamp();
        if stamp != self.requests.stamp {
            // Mark the revision now, not after the timer. Late page replies
            // and a click on the previous copy button must both be rejected.
            let token = self.requests.begin(id, stamp);
            self.requests.refresh = Some(cx.spawn(async move |view, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
                let _ = view.update(cx, |app, cx| {
                    if app.active == id
                        && app.pane == Some(Pane::Requests)
                        && app.page == Page::Chat
                        && app.requests.token == token
                    {
                        app.fetch_request_page(token, cx);
                    }
                });
            }));
        }
    }

    pub(crate) fn render_requests(
        &mut self,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        pane::content(self, width, height, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example() -> RequestPage {
        serde_json::from_str(r#"{
            "rows":[{"id":"turn-7","prompt":"show the changes","records":20,"tools":2,
                "sent":[],"received":[],"status":"done",
                "tokens":{"cacheRead":1200,"cacheWrite":200,"input":900,"output":420,"reasoning":80}}],
            "more":false
        }"#).unwrap()
    }

    fn outline(count: usize) -> String {
        format!("[{}]", vec![r#"{"jsonrpc":"2.0"}"#; count].join(","))
    }

    fn read(panel: &mut Requests) -> u32 {
        let Request::Records { token, .. } = panel.read_records().unwrap() else {
            panic!("wrong operation");
        };
        token
    }

    #[test]
    fn cached_input_and_output_are_counted_once() {
        let mut row = example().rows.remove(0);
        assert_eq!(row.token_total(), Some(2720));
        row.tokens = Tokens {
            output: Some(100),
            ..Default::default()
        };
        assert_eq!(row.token_total(), None);
        row.tokens.cache_read = Some(0);
        assert_eq!(row.token_total(), Some(100));
    }

    #[test]
    fn records_cannot_reappear_after_collapse_or_move_between_turns() {
        let mut panel = Requests::default();
        let token = panel.begin(4, Stamp::default());
        assert!(!panel.receive(4, token, Some(example())));
        panel.expanded = Some("turn-7".into());
        let Request::Records { token: first, .. } = panel.read_records().unwrap() else {
            panic!("wrong operation")
        };
        panel.collapse();
        panel.records(4, first, Some("[]".into()), 0);
        assert!(matches!(panel.raw, Raw::Loading));
        panel.expanded = Some("turn-7".into());
        let Request::Records { token: second, .. } = panel.read_records().unwrap() else {
            panic!("wrong operation")
        };
        panel.records(4, first, None, 0);
        panel.records(3, second, None, 0);
        assert!(matches!(panel.raw, Raw::Loading));
        panel.records(4, second, Some(outline(8)), 12);
        assert!(matches!(panel.raw, Raw::Ready { omitted: 12, .. }));
        let mut changed = example();
        changed.rows[0].records += 1;
        let token = panel.begin(4, Stamp::default());
        assert!(panel.receive(4, token, Some(changed)));
        let token = panel.begin(4, Stamp::default());
        assert!(!panel.receive(
            4,
            token,
            Some(RequestPage {
                rows: vec![],
                more: false
            })
        ));
        assert!(panel.expanded.is_none());
    }

    #[test]
    fn page_received_while_hidden_invalidates_copy_and_reloads_on_return() {
        let mut panel = Requests::default();
        let token = panel.begin(4, Stamp::default());
        panel.receive(4, token, Some(example()));
        panel.expanded = Some("turn-7".into());
        let old = read(&mut panel);
        let original = outline(8);
        panel.records(4, old, Some(original.clone()), 12);
        assert_eq!(panel.copy_text(4, old).as_deref(), Some(original.as_str()));
        assert!(panel.copy_text(3, old).is_none());

        let changed = || {
            let mut page = example();
            page.rows[0].records += 1;
            page
        };
        let token = panel.begin(4, Stamp::default());
        assert!(panel.receive(4, token, Some(changed())));
        // No read is dispatched because another tab or conversation is visible.
        assert!(matches!(panel.raw, Raw::WaitingForPage));
        assert!(panel.copy_text(4, old).is_none());
        let token = panel.begin(4, Stamp::default());
        assert!(panel.receive(4, token, Some(changed())));
        let new = read(&mut panel);
        panel.records(4, old, Some(original), 12);
        assert!(matches!(panel.raw, Raw::Loading));
        let updated = outline(9);
        panel.records(4, new, Some(updated.clone()), 12);
        assert!(panel.copy_text(4, old).is_none());
        assert_eq!(panel.copy_text(4, new).as_deref(), Some(updated.as_str()));
        let token = panel.begin(4, Stamp::default());
        assert!(!panel.receive(4, token, Some(changed())));
        assert!(panel.copy_text(4, new).is_some());
    }

    #[test]
    fn streaming_revisions_reject_stale_pages_records_and_copy_callbacks() {
        let mut panel = Requests::default();
        let live = || {
            let mut page = example();
            page.rows[0].status = "running".into();
            page
        };
        let token = panel.begin(
            0,
            Stamp {
                running: true,
                ..Default::default()
            },
        );
        panel.receive(0, token, Some(live()));
        panel.expanded = Some("turn-7".into());
        let old = read(&mut panel);
        // The live log can gain a frame between the page and the detail read.
        panel.records(0, old, Some(outline(21)), 0);
        assert!(panel.copy_text(0, old).is_some());

        let waiting = panel.begin(
            0,
            Stamp {
                running: true,
                waiting: true,
                ..Default::default()
            },
        );
        assert!(panel.copy_text(0, old).is_none());
        assert!(panel.read_records().is_none());
        let done = panel.begin(0, Stamp::default());
        assert!(!panel.receive(0, waiting, Some(live())));
        assert!(panel.loading);
        let mut page = example();
        page.rows[0].records = 23;
        assert!(panel.receive(0, done, Some(page)));
        let fresh = read(&mut panel);
        // A coalesced read can carry the old, shorter extent under a new token.
        panel.records(0, fresh, Some(outline(21)), 0);
        assert!(matches!(panel.raw, Raw::Failed));
        assert!(panel.copy_text(0, fresh).is_none());
        let retry = read(&mut panel);
        panel.records(0, retry, Some(outline(22)), 1);
        assert!(panel.copy_text(0, retry).is_some());
        assert!(panel.copy_text(0, old).is_none());
    }

    #[test]
    fn reconnect_refreshes_an_unchanged_request_summary() {
        let mut panel = Requests::default();
        let stamp = || Stamp {
            synced: true,
            ..Stamp::default()
        };
        let token = panel.begin(1, stamp());
        panel.watch_failed(0);
        assert!(panel.loading && !panel.failed && panel.stamp.synced);
        panel.watch_failed(1);
        assert!(!panel.loading && panel.failed && panel.stamp != stamp());
        panel.receive(1, token, Some(example()));
        assert!(panel.rows.is_empty());
        let next = panel.begin(1, stamp());
        panel.receive(1, next, Some(example()));
        assert_eq!(panel.rows.len(), 1);
        assert!(!panel.loading && !panel.failed);
    }

    #[test]
    fn failure_while_waiting_for_a_live_page_exits_loading() {
        let mut panel = Requests::default();
        let token = panel.begin(0, Stamp::default());
        let mut page = example();
        page.rows[0].status = "running".into();
        panel.receive(0, token, Some(page));
        panel.expanded = Some("turn-7".into());
        let old = read(&mut panel);
        let token = panel.begin(0, Stamp::default());
        panel.records(0, old, Some(outline(20)), 0);
        assert!(matches!(panel.raw, Raw::WaitingForPage));
        assert!(!panel.receive(0, token, None));
        assert!(panel.failed && matches!(panel.raw, Raw::Failed));
        assert!(panel.copy_text(0, old).is_none());
    }

    #[test]
    fn reads_are_scoped_to_the_session_and_the_latest_open() {
        let mut panel = Requests::default();
        let first = panel.begin(1, Stamp::default());
        panel.receive(1, first, Some(example()));
        panel.expanded = Some("turn-7".into());
        let second = panel.begin(1, Stamp::default());
        let third = panel.begin(1, Stamp::default());
        panel.receive(1, second, None);
        assert!(panel.loading && !panel.failed);
        panel.receive(1, third, Some(example()));
        assert_eq!(panel.expanded.as_deref(), Some("turn-7"));
        let next = panel.begin(2, Stamp::default());
        panel.receive(1, third, Some(example()));
        assert!(panel.rows.is_empty() && panel.expanded.is_none() && panel.loading);
        panel.receive(2, next, None);
        assert!(panel.failed && !panel.loading);
        let _retry = panel.begin(2, Stamp::default());
        panel.disconnected();
        assert!(panel.failed && !panel.loading);
    }
}
