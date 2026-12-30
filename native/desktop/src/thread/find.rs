//! In-page conversation find bar and store (`Ctrl+F` / `Cmd+F`), aligned with
//! upstream `stores/find.ts` (`shown` / `revealed` / `asked`) and `FindInSession`.
//! Provides live match counting, Prev/Next/Close controls, exact occurrence scroll
//! positioning, automatic unfolding of hidden code/tool blocks, and real-time
//! text highlighting in the conversation body without closing on outside click.
use std::{borrow::Cow, cell::Cell, ops::Range, rc::Rc, sync::Arc};

use gpui::{
    AnyElement, Bounds, BoxShadow, Context, Entity, EntityInputHandler, Focusable as _,
    KeyDownEvent, MouseButton, Pixels, Subscription, Window, div, prelude::*, px,
};
use gpui_component::{
    input::{Enter, Escape, Input, InputEvent, InputState},
    tooltip::Tooltip,
};
use kettu_host_core::{count_match_byte_spans, find_match_byte_spans, is_fast_foldable};

use crate::{
    Message, Page, Workbench,
    keys::{is_ime_preedit, matches_binding},
    session::Session,
    ui::{Theme, col, icon, motion, row},
};

use super::selection::FindMarks;

const MIN_QUERY_CHARS: usize = 2;
const MAX_OCCURRENCES_PER_ENTRY: usize = 2_000;
const MAX_TOTAL_OCCURRENCES: usize = 5_000;
const PREFILL_MAX_CHARS: usize = 100;

/// One matching message in the active session and how many occurrences it holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FindEntryMatch {
    pub(super) msg_ix: usize,
    pub(super) occurrences: usize,
    preceding: usize,
}

/// Active occurrence cursor across `matches` (oldest first).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FindCursor {
    match_slot: usize,
    occurrence: usize,
}

/// Target entry asked to unfold and scroll into view (mirrors upstream `FindReveal`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FindReveal {
    pub(super) msg_ix: usize,
    pub(super) occurrence: usize,
    pub(super) nonce: u64,
    pub(super) words: Arc<[String]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SessionStamp {
    session_ix: usize,
    len: usize,
    history_revision: u64,
    tail_revision: u64,
}

impl SessionStamp {
    fn of(session_ix: usize, session: &Session) -> Self {
        Self {
            session_ix,
            len: session.messages.len(),
            history_revision: session.history_revision,
            tail_revision: session.tail_revision,
        }
    }
}

#[derive(Default)]
pub(crate) struct ThreadFind {
    open: bool,
    panel_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    session_ix: Option<usize>,
    input: Option<Entity<InputState>>,
    input_sub: Option<Subscription>,
    last_zh: Option<bool>,
    query: String,
    words: Arc<[String]>,
    ready: bool,
    matches: Vec<FindEntryMatch>,
    total_occurrences: usize,
    capped: bool,
    cursor: Option<FindCursor>,
    reveal: Option<FindReveal>,
    pending_scroll_nonce: u64,
    nonce_seq: u64,
    stamp: Option<SessionStamp>,
    dirty_from: Option<usize>,
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3040..=0x30ff | 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xac00..=0xd7a3 | 0xf900..=0xfaff
    )
}

/// Splits and case-folds query text into non-empty search terms.
pub(super) fn query_words(raw: &str) -> Vec<String> {
    raw.split_whitespace()
        .map(|part| part.to_lowercase())
        .filter(|part| !part.is_empty())
        .collect()
}

/// Mirrors upstream `@shared/search-fold#longEnough`: requires >=2 chars total
/// across terms, or >=1 CJK character so single-character Chinese/Japanese/Korean
/// searches work immediately.
pub(super) fn query_long_enough(words: &[String]) -> bool {
    if words.is_empty() {
        return false;
    }
    let mut chars = 0usize;
    for word in words {
        for ch in word.chars() {
            if is_cjk(ch) {
                return true;
            }
            chars += 1;
            if chars >= MIN_QUERY_CHARS {
                return true;
            }
        }
    }
    false
}

// Only skipped padding and length-changing case mappings shift byte offsets. Retain
// those boundaries instead of two machine words for every byte of a long message.
struct FoldChange {
    folded: Range<usize>,
    original: Range<usize>,
}

fn original_boundary(changes: &[FoldChange], at: usize, end: bool) -> usize {
    // At a skipped space, the preceding match ends before it and the next starts after it.
    let n = changes
        .partition_point(|change| change.folded.start < at || (!end && change.folded.start == at));
    let Some(change) = changes[..n].last() else {
        return at;
    };
    if at >= change.folded.end {
        change.original.end + (at - change.folded.end)
    } else if end {
        change.original.end
    } else {
        change.original.start
    }
}

fn lower_ascii(text: &str) -> Cow<'_, str> {
    if text.bytes().any(|b| b.is_ascii_uppercase()) {
        Cow::Owned(text.to_ascii_lowercase())
    } else {
        Cow::Borrowed(text)
    }
}

pub(super) fn find_match_ranges(
    raw: &str,
    words: &[String],
    pad_bytes: &[usize],
    limit: usize,
) -> Vec<Range<usize>> {
    if raw.is_empty() || limit == 0 || words.iter().all(String::is_empty) {
        return Vec::new();
    }
    let mut changes = Vec::new();
    let folded = if pad_bytes.is_empty() && is_fast_foldable(raw) {
        lower_ascii(raw)
    } else {
        let mut folded = String::with_capacity(raw.len());
        for (offset, ch) in raw.char_indices() {
            let start = folded.len();
            if pad_bytes.is_empty() || pad_bytes.binary_search(&offset).is_err() {
                let mut lower = ch.to_lowercase();
                let first = lower.next().expect("lowercase has at least one character");
                folded.push(first);
                if let Some(next) = lower.next() {
                    folded.push(next);
                    folded.extend(lower);
                } else if first.len_utf8() == ch.len_utf8() {
                    continue;
                }
            }
            changes.push(FoldChange {
                folded: start..folded.len(),
                original: offset..offset + ch.len_utf8(),
            });
        }
        Cow::Owned(folded)
    };
    let mut ranges = find_match_byte_spans(&folded, words, limit);
    if !changes.is_empty() {
        for span in &mut ranges {
            span.start = original_boundary(&changes, span.start, false);
            span.end = original_boundary(&changes, span.end, true);
        }
    }
    // Adjacent hits count separately, but draw as a single highlight.
    ranges.dedup_by(|next, prev| {
        if next.start > prev.end {
            return false;
        }
        prev.end = prev.end.max(next.end);
        true
    });
    ranges
}

fn message_match_count(msg: &Message, words: &[String], limit: usize) -> Option<usize> {
    if words.is_empty() || limit == 0 {
        return None;
    }
    let combined;
    let text: &str = match msg {
        Message::User(s) | Message::Assistant(s) => s.as_str(),
        Message::Tool { title, body, .. } => {
            if body.trim().is_empty() {
                title.as_str()
            } else {
                combined = format!("{title}\n{body}");
                combined.as_str()
            }
        }
        Message::Permission { title, detail, .. } => {
            if detail.trim().is_empty() {
                title.as_str()
            } else {
                combined = format!("{title}\n{detail}");
                combined.as_str()
            }
        }
        Message::Marker { .. } | Message::Subagent { .. } | Message::Deck => return None,
    };
    if text.is_empty() {
        return None;
    }
    let folded: Cow<'_, str> = if is_fast_foldable(text) {
        lower_ascii(text)
    } else {
        Cow::Owned(text.to_lowercase())
    };
    if !words.iter().all(|word| folded.contains(word.as_str())) {
        return None;
    }
    let count = count_match_byte_spans(&folded, words, limit);
    (count > 0).then_some(count)
}

fn prefill_from_selection(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\n') || trimmed.chars().count() > PREFILL_MAX_CHARS {
        return None;
    }
    Some(trimmed.to_owned())
}

fn find_bar_icon_btn(
    id: &'static str,
    glyph: &'static str,
    tip: &'static str,
    enabled: bool,
    t: Theme,
) -> gpui::Stateful<gpui::Div> {
    row()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(tip)
        .size(px(26.))
        .flex_shrink_0()
        .justify_center()
        .rounded(px(7.))
        .when(enabled, |s| {
            s.cursor_pointer()
                .hover(|h| h.bg(t.c("bg-hover")))
                .active(|a| a.bg(t.c("bg-selected")))
        })
        .when(!enabled, |s| s.opacity(0.36))
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .child(icon(glyph, 14., t.c("text-secondary")))
}

fn find_bar_shadow(t: Theme) -> Vec<BoxShadow> {
    let edge = t
        .c("border-default")
        .opacity(if t.dark { 0.85 } else { 0.65 });
    vec![
        BoxShadow::new(px(0.), px(1.), edge).blur_radius(px(2.)),
        BoxShadow::new(px(0.), px(10.), t.c("shell-scrim")).blur_radius(px(24.)),
    ]
}

impl ThreadFind {
    pub(crate) fn is_open_for(&self, session_ix: usize) -> bool {
        self.open && self.session_ix == Some(session_ix)
    }

    pub(crate) fn outline_hits(
        &self,
        session_ix: usize,
        range: Range<usize>,
    ) -> Option<(usize, bool)> {
        if !self.is_open_for(session_ix) || !self.ready || self.words.is_empty() {
            return None;
        }
        let count = self.count_before(range.end) - self.count_before(range.start);
        let active = self
            .active_target()
            .is_some_and(|(ix, _)| range.contains(&ix));
        Some((count, active))
    }

    fn count_before(&self, msg_ix: usize) -> usize {
        let slot = self.matches.partition_point(|hit| hit.msg_ix < msg_ix);
        self.matches
            .get(slot)
            .map_or(self.total_occurrences, |hit| hit.preceding)
    }

    fn outline_target(&self, range: Range<usize>) -> usize {
        let slot = self.matches.partition_point(|hit| hit.msg_ix < range.start);
        self.matches
            .get(slot)
            .filter(|hit| hit.msg_ix < range.end)
            .map_or(range.start, |hit| hit.msg_ix)
    }

    pub(super) fn input_value(&self, cx: &gpui::App) -> String {
        let Some(input) = self.input.as_ref().map(|input| input.read(cx)) else {
            return String::new();
        };
        // Repainting a streaming response also synchronizes Find. Keep the
        // previous query until the IME has committed its marked range.
        if input.is_composing() {
            return self.query.clone();
        }
        input.value().to_string()
    }

    pub(super) fn clear_if_not_session(&mut self, session_ix: usize) {
        if self.open && self.session_ix != Some(session_ix) {
            self.clear_state();
        }
    }

    pub(super) fn active_target(&self) -> Option<(usize, usize)> {
        let cur = self.cursor?;
        let entry = self.matches.get(cur.match_slot)?;
        let occ = cur.occurrence.min(entry.occurrences.saturating_sub(1));
        Some((entry.msg_ix, occ))
    }

    pub(super) fn resolved_global_index(&self) -> Option<usize> {
        let cur = self.cursor?;
        let entry = self.matches.get(cur.match_slot)?;
        let clamped = cur.occurrence.min(entry.occurrences.saturating_sub(1));
        Some(entry.preceding + clamped)
    }

    pub(super) fn build_find_marks(&self, session_ix: usize, t: Theme) -> Option<FindMarks> {
        if !self.is_open_for(session_ix) || !self.ready || self.words.is_empty() {
            return None;
        }
        let (active_msg_ix, active_occurrence) = self
            .active_target()
            .map_or((None, 0), |(m, o)| (Some(m), o));
        Some(FindMarks {
            words: self.words.clone(),
            active_msg_ix,
            active_occurrence,
            match_color: t.c("match"),
            active_color: t
                .c("attention-dot")
                .opacity(if t.dark { 0.48 } else { 0.36 }),
        })
    }

    /// Takes a newly armed reveal once per `nonce` so `render_thread` expands hidden
    /// blocks and scrolls to the exact occurrence without fighting user scrolling.
    pub(super) fn take_pending_scroll_reveal(&mut self, session_ix: usize) -> Option<FindReveal> {
        if !self.is_open_for(session_ix) {
            return None;
        }
        let reveal = self.reveal.as_ref()?;
        if reveal.nonce == self.pending_scroll_nonce {
            return None;
        }
        self.pending_scroll_nonce = reveal.nonce;
        Some(reveal.clone())
    }

    pub(super) fn on_messages_changed(&mut self, session_ix: usize, from: usize, prepended: usize) {
        if self.session_ix != Some(session_ix) {
            return;
        }
        if prepended > 0 {
            for entry in &mut self.matches {
                if entry.msg_ix >= from {
                    entry.msg_ix += prepended;
                }
            }
            if let Some(reveal) = &mut self.reveal
                && reveal.msg_ix >= from
            {
                reveal.msg_ix += prepended;
            }
        }
        self.dirty_from = Some(self.dirty_from.map_or(from, |start| start.min(from)));
    }

    pub(super) fn clear_state(&mut self) {
        self.open = false;
        self.panel_bounds.set(None);
        self.query.clear();
        self.words = Arc::from([]);
        self.ready = false;
        self.matches.clear();
        self.total_occurrences = 0;
        self.capped = false;
        self.cursor = None;
        self.reveal = None;
        self.pending_scroll_nonce = 0;
        self.stamp = None;
        self.dirty_from = None;
    }

    fn arm_reveal(&mut self, msg_ix: usize, occurrence: usize) {
        self.nonce_seq = self.nonce_seq.wrapping_add(1).max(1);
        self.reveal = Some(FindReveal {
            msg_ix,
            occurrence,
            nonce: self.nonce_seq,
            words: self.words.clone(),
        });
    }

    /// Synchronizes match list with `session` for `raw_query`. Returns `true` if a
    /// fresh query selected a new match that should be scrolled into view.
    pub(super) fn sync(&mut self, session_ix: usize, session: &Session, raw_query: &str) -> bool {
        let next_stamp = SessionStamp::of(session_ix, session);
        let trimmed = raw_query.trim();
        let same_query = self.session_ix == Some(session_ix) && self.query == trimmed;
        let dirty = self.dirty_from.take();
        if same_query && self.stamp == Some(next_stamp) && dirty.is_none() {
            return false;
        }

        let prev_target = if same_query {
            self.active_target()
        } else {
            None
        };
        // A streaming patch replaces a suffix. Reuse only the prefix covered by
        // both the prior stamp and all change notifications since the last frame.
        let start = match (self.stamp, dirty) {
            (Some(prev), Some(from)) if same_query && prev.session_ix == session_ix => {
                from.min(prev.len).min(next_stamp.len)
            }
            _ => 0,
        };
        if !same_query {
            self.query = trimmed.to_owned();
            let mut words = query_words(trimmed);
            self.ready = query_long_enough(&words);
            words.sort_unstable();
            words.dedup();
            self.words = words.into();
        }
        self.session_ix = Some(session_ix);
        self.stamp = Some(next_stamp);
        let keep = self.matches.partition_point(|hit| hit.msg_ix < start);
        self.matches.truncate(keep);
        self.total_occurrences = self
            .matches
            .last()
            .map_or(0, |hit| hit.preceding + hit.occurrences);
        self.capped = self.total_occurrences >= MAX_TOTAL_OCCURRENCES;

        if !self.ready {
            self.cursor = None;
            self.reveal = None;
            return false;
        }

        for (msg_ix, msg) in session.messages.iter().enumerate().skip(start) {
            let remaining = MAX_TOTAL_OCCURRENCES.saturating_sub(self.total_occurrences);
            if remaining == 0 {
                self.capped = true;
                break;
            }
            let Some(occ) =
                message_match_count(msg, &self.words, remaining.min(MAX_OCCURRENCES_PER_ENTRY))
            else {
                continue;
            };
            self.matches.push(FindEntryMatch {
                msg_ix,
                occurrences: occ,
                preceding: self.total_occurrences,
            });
            self.total_occurrences += occ;
            if self.total_occurrences >= MAX_TOTAL_OCCURRENCES {
                self.capped = true;
                break;
            }
        }

        if self.matches.is_empty() {
            self.cursor = None;
            self.reveal = None;
            return false;
        }

        if let Some((prev_msg, prev_occ)) = prev_target
            && let Ok(slot) = self.matches.binary_search_by_key(&prev_msg, |m| m.msg_ix)
        {
            let clamped = prev_occ.min(self.matches[slot].occurrences.saturating_sub(1));
            self.cursor = Some(FindCursor {
                match_slot: slot,
                occurrence: clamped,
            });
            return false;
        }

        // Fresh query: land on the newest matching message (first occurrence),
        // matching upstream `FindInSession`.
        let newest = self.matches.len() - 1;
        let msg_ix = self.matches[newest].msg_ix;
        self.cursor = Some(FindCursor {
            match_slot: newest,
            occurrence: 0,
        });
        self.arm_reveal(msg_ix, 0);
        true
    }

    /// Steps active cursor forward (`direction >= 0`) or backward (`direction < 0`)
    /// across occurrences and messages with wrap-around.
    pub(super) fn step(&mut self, direction: isize) -> Option<(usize, usize)> {
        if self.matches.is_empty() {
            return None;
        }
        let next = match self.cursor {
            None => {
                if direction >= 0 {
                    FindCursor {
                        match_slot: 0,
                        occurrence: 0,
                    }
                } else {
                    let last = self.matches.len() - 1;
                    FindCursor {
                        match_slot: last,
                        occurrence: self.matches[last].occurrences.saturating_sub(1),
                    }
                }
            }
            Some(cur) => {
                let slot = cur.match_slot.min(self.matches.len() - 1);
                let count = self.matches[slot].occurrences.max(1);
                let occ = cur.occurrence.min(count - 1);
                if direction >= 0 {
                    if occ + 1 < count {
                        FindCursor {
                            match_slot: slot,
                            occurrence: occ + 1,
                        }
                    } else {
                        FindCursor {
                            match_slot: (slot + 1) % self.matches.len(),
                            occurrence: 0,
                        }
                    }
                } else if occ > 0 {
                    FindCursor {
                        match_slot: slot,
                        occurrence: occ - 1,
                    }
                } else {
                    let prev_slot = (slot + self.matches.len() - 1) % self.matches.len();
                    FindCursor {
                        match_slot: prev_slot,
                        occurrence: self.matches[prev_slot].occurrences.saturating_sub(1),
                    }
                }
            }
        };
        self.cursor = Some(next);
        let msg_ix = self.matches[next.match_slot].msg_ix;
        self.arm_reveal(msg_ix, next.occurrence);
        Some((msg_ix, next.occurrence))
    }

    /// Mirrors upstream `askFindMatch`: selects a specific matching message and arms reveal.
    pub(super) fn select_message(&mut self, msg_ix: usize) -> Option<(usize, usize)> {
        let slot = self
            .matches
            .binary_search_by_key(&msg_ix, |m| m.msg_ix)
            .ok()?;
        self.cursor = Some(FindCursor {
            match_slot: slot,
            occurrence: 0,
        });
        self.arm_reveal(msg_ix, 0);
        Some((msg_ix, 0))
    }
}

impl Workbench {
    pub(crate) fn reveal_outline_turn(
        &mut self,
        session_ix: usize,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut target = range.start;
        if self.thread.find.is_open_for(session_ix) {
            // A streaming reply can change between painting the rail and a click.
            let query = self.thread.find.input_value(cx);
            if let Some(session) = self.sessions.get(session_ix) {
                self.thread.find.sync(session_ix, session, &query);
            }
            target = self.thread.find.outline_target(range);
            if let Some(input) = self.thread.find.input.clone() {
                input.update(cx, |state, cx| state.focus(window, cx));
            }
        }
        self.thread.request_reveal(session_ix, target);
        cx.notify();
    }

    pub(crate) fn is_thread_find_open(&self) -> bool {
        self.page == Page::Chat && self.thread.find.is_open_for(self.active)
    }

    pub(crate) fn thread_find_bounds(&self) -> Option<Bounds<Pixels>> {
        self.thread
            .find
            .panel_bounds
            .get()
            .filter(|_| self.is_thread_find_open())
    }

    pub(crate) fn thread_find_input(&self) -> Option<&Entity<InputState>> {
        self.thread
            .find
            .input
            .as_ref()
            .filter(|_| self.is_thread_find_open())
    }

    pub(crate) fn thread_find_input_focused(&self, window: &Window, cx: &Context<Self>) -> bool {
        self.thread_find_input()
            .is_some_and(|inp| inp.read(cx).focus_handle(cx).is_focused(window))
    }

    fn ensure_thread_find_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if self.thread.find.input.is_none() {
            let entity = cx.new(|cx| InputState::new(window, cx));
            let sub = cx.subscribe_in(&entity, window, |this, input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change)
                    && this.is_thread_find_open()
                    && !input.read(cx).is_composing()
                {
                    let raw = input.read(cx).value().to_string();
                    let active = this.active;
                    if let Some(session) = this.sessions.get(active) {
                        this.thread.find.sync(active, session, &raw);
                    }
                    cx.notify();
                }
            });
            self.thread.find.input_sub = Some(sub);
            self.thread.find.input = Some(entity);
            self.thread.find.last_zh = None;
        }
        let zh = self.theme.zh;
        let input = self.thread.find.input.clone().unwrap();
        if self.thread.find.last_zh != Some(zh) {
            self.thread.find.last_zh = Some(zh);
            let placeholder = self.theme.tr("Find in conversation", "在会话中查找");
            input.update(cx, |s, cx| s.set_placeholder(placeholder, window, cx));
        }
        input
    }

    fn selected_thread_prefill(&self, session_ix: usize) -> Option<String> {
        let (start, end) = self.thread.selection.borrow().ordered_range()?;
        let catalog = self.build_range_catalog(session_ix, start.node.msg_ix..=end.node.msg_ix);
        let selected = self
            .thread
            .selection
            .borrow()
            .extract_selected_text(&catalog);
        prefill_from_selection(&selected)
    }

    /// Opens or refocuses the in-page conversation Find bar (`Ctrl+F` / `Cmd+F`).
    pub(crate) fn open_thread_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page != Page::Chat || self.active >= self.sessions.len() {
            return;
        }
        let active = self.active;
        let switched_session = self.thread.find.session_ix != Some(active);
        let prefill = self.selected_thread_prefill(active);
        let input = self.ensure_thread_find_input(window, cx);

        self.thread.find.open = true;
        self.thread.find.session_ix = Some(active);
        if switched_session {
            self.thread.find.panel_bounds.set(None);
            self.thread.find.cursor = None;
            self.thread.find.reveal = None;
            self.thread.find.stamp = None;
        }

        if let Some(prefill_text) = prefill {
            input.update(cx, |state, cx| {
                state.set_value(prefill_text, window, cx);
                state.focus(window, cx);
                state.select_all(window, cx);
            });
        } else if switched_session {
            input.update(cx, |state, cx| {
                state.set_value(String::new(), window, cx);
                state.focus(window, cx);
            });
        } else {
            input.update(cx, |state, cx| {
                state.focus(window, cx);
                state.select_all(window, cx);
            });
        }

        let raw = self.thread.find.input_value(cx);
        if let Some(session) = self.sessions.get(active) {
            self.thread.find.sync(active, session, &raw);
        }
        cx.notify();
    }

    /// Closes the in-page conversation Find bar and clears highlights/reveals.
    pub(crate) fn close_thread_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.thread.find.open {
            return;
        }
        self.thread.find.clear_state();
        self.thread.selection.borrow_mut().find_marks = None;
        if let Some(input) = self.thread.find.input.clone() {
            input.update(cx, |state, cx| state.set_value(String::new(), window, cx));
        }
        if !self.composer.editor_focused(window, cx)
            && let Some(handle) = self.thread.focus_handle.clone()
        {
            handle.focus(window, cx);
        }
        cx.notify();
    }

    /// Steps to the next (`1`) or previous (`-1`) match in the active conversation.
    pub(crate) fn step_thread_find(
        &mut self,
        direction: isize,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_thread_find_open() {
            return;
        }
        let active = self.active;
        let raw = self.thread.find.input_value(cx);
        if let Some(session) = self.sessions.get(active) {
            self.thread.find.sync(active, session, &raw);
        }
        self.thread.find.step(direction);
        cx.notify();
    }

    /// Handles in-page Find shortcuts (`Esc`, `Enter`/`Shift+Enter`, `F3`/`Shift+F3`,
    /// `Mod+G`/`Mod+Shift+G`, `Mod+F`) while preserving Global Search (`Mod+K`),
    /// Outline (`Mod+Shift+J`), and terminal/editor focus isolation.
    pub(crate) fn handle_thread_find_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.is_thread_find_open() {
            return false;
        }
        // Keep terminal and code editor shortcuts completely isolated.
        if self.terminal_inner_focused(window, cx)
            || self.live_files.projects.values().any(|ws| {
                ws.documents.values().any(|doc| match doc {
                    crate::files_live::Document::Text(text) => {
                        text.editor.read(cx).focus_handle(cx).is_focused(window)
                    }
                    _ => false,
                })
            })
        {
            return false;
        }
        if let Some(input) = &self.thread.find.input
            && input.read(cx).is_composing()
        {
            return false;
        }
        let stroke = &event.keystroke;
        if is_ime_preedit(stroke) {
            return false;
        }

        let input_focused = self.thread_find_input_focused(window, cx);
        if matches_binding(stroke, "Esc") {
            if !event.is_held {
                self.close_thread_find(window, cx);
            }
            window.prevent_default();
            cx.stop_propagation();
            return true;
        }
        if matches_binding(stroke, "Mod+F") {
            if !event.is_held {
                self.open_thread_find(window, cx);
            }
            window.prevent_default();
            cx.stop_propagation();
            return true;
        }
        if matches_binding(stroke, "Mod+G") || matches_binding(stroke, "F3") {
            self.step_thread_find(1, window, cx);
            window.prevent_default();
            cx.stop_propagation();
            return true;
        }
        if matches_binding(stroke, "Mod+Shift+G") || matches_binding(stroke, "Shift+F3") {
            self.step_thread_find(-1, window, cx);
            window.prevent_default();
            cx.stop_propagation();
            return true;
        }
        if input_focused && stroke.key.as_str() == "enter" {
            let m = stroke.modifiers;
            if !m.control && !m.platform && !m.alt {
                self.step_thread_find(if m.shift { -1 } else { 1 }, window, cx);
                window.prevent_default();
                cx.stop_propagation();
                return true;
            }
        }
        false
    }

    fn thread_find_action(
        &mut self,
        direction: Option<isize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(input) = self.thread_find_input() else {
            return;
        };
        if input.read(cx).is_composing() {
            // Match the composer and the input's own Escape behavior. Let the
            // marked text settle without advancing the cursor or closing Find.
            cx.stop_propagation();
            input.update(cx, |state, cx| state.unmark_text(window, cx));
            cx.notify();
        } else if let Some(step) = direction {
            cx.stop_propagation();
            window.prevent_default();
            self.step_thread_find(step, window, cx);
        } else {
            // The window dispatcher owns Escape priority and key repeats.
            cx.propagate();
        }
    }

    /// Renders the floating top-right in-page Find bar over the focused thread pane.
    pub(crate) fn render_thread_find_bar(
        &mut self,
        session_ix: usize,
        available_width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.thread.find.is_open_for(session_ix) {
            return None;
        }
        let input = self.ensure_thread_find_input(window, cx);
        let raw_query = input.read(cx).value().to_string();
        let composing = input.read(cx).is_composing();
        if !composing && let Some(session) = self.sessions.get(session_ix) {
            self.thread.find.sync(session_ix, session, &raw_query);
        }

        let t = self.theme;
        let scale = t.ui_scale();
        let ready = self.thread.find.ready;
        let total = self.thread.find.total_occurrences;
        let capped = self.thread.find.capped;
        let current_num = self
            .thread
            .find
            .resolved_global_index()
            .map_or(0, |ix| ix + 1);
        let trimmed_non_empty = !raw_query.trim().is_empty();

        let (count_label, is_no_match) = if !ready || composing {
            (String::new(), false)
        } else if total > 0 {
            let plus = if capped { "+" } else { "" };
            (format!("{current_num} / {total}{plus}"), false)
        } else {
            (t.tr("No matches", "无匹配").to_owned(), true)
        };

        let bar_w = (200. * scale + 56. * scale + 127.).min((available_width - 36.).max(1.));
        let field = Input::new(&input)
            .appearance(false)
            .aria_label(t.tr("Find in conversation", "在会话中查找"));
        let clear_input = input.clone();
        let can_step = ready && total > 0 && !composing;
        // An input action precedes the raw key event. Consume it once so a
        // single Enter moves by exactly one match, including after wrapping.
        let editor = div()
            .flex_1()
            .min_w_0()
            .capture_action(cx.listener(move |this, action: &Enter, window, cx| {
                if !action.secondary && this.thread.find.is_open_for(session_ix) {
                    this.thread_find_action(Some(if action.shift { -1 } else { 1 }), window, cx);
                }
            }))
            .capture_action(cx.listener(move |this, _: &Escape, window, cx| {
                if this.thread.find.is_open_for(session_ix) {
                    this.thread_find_action(None, window, cx);
                }
            }))
            .child(field);

        let bar = row()
            .id("thread-inpage-find-bar")
            .w(px(bar_w))
            .h(px(36.))
            .pl(px(11.))
            .pr(px(6.))
            .gap(px(2.))
            .rounded(px(12.))
            .bg(t.c("popover"))
            .text_color(t.c("popover-foreground"))
            .text_size(px(t.ui))
            .border_1()
            .border_color(t.c("border-default"))
            .shadow(find_bar_shadow(t))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().mr(px(6.)).flex_shrink_0().child(icon(
                "Search01Icon",
                14.,
                t.c("text-tertiary"),
            )))
            .child(editor)
            .when(!raw_query.is_empty(), |el| {
                let clear_tip = t.tr("Clear", "清空");
                el.child(
                    row()
                        .id("thread-find-clear")
                        .role(gpui::Role::Button)
                        .aria_label(clear_tip)
                        .size(px(22.))
                        .flex_shrink_0()
                        .justify_center()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .tooltip(move |window, cx| Tooltip::new(clear_tip).build(window, cx))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            clear_input.update(cx, |state, cx| {
                                state.set_value(String::new(), window, cx);
                                state.focus(window, cx);
                            });
                            this.thread.find.query.clear();
                            this.thread.find.words = Arc::from([]);
                            this.thread.find.ready = false;
                            this.thread.find.matches.clear();
                            this.thread.find.total_occurrences = 0;
                            this.thread.find.capped = false;
                            this.thread.find.cursor = None;
                            this.thread.find.reveal = None;
                            this.thread.find.pending_scroll_nonce = 0;
                            this.thread.find.stamp = None;
                            this.thread.find.dirty_from = None;
                            this.thread.selection.borrow_mut().find_marks = None;
                            cx.notify();
                        }))
                        .child(icon("CancelCircleIcon", 13., t.c("text-disabled"))),
                )
            })
            .when(bar_w >= 320. || !count_label.is_empty(), |el| {
                el.child(
                    div()
                        .min_w(px(56. * scale))
                        .pr(px(4.))
                        .flex_shrink_0()
                        .text_right()
                        .text_size(px(12. * scale))
                        .text_color(if is_no_match {
                            t.c("danger")
                        } else {
                            t.c("text-tertiary")
                        })
                        .child(count_label),
                )
            })
            .child(
                find_bar_icon_btn(
                    "thread-find-prev",
                    "ArrowUp01Icon",
                    t.tr("Previous match (Shift+Enter)", "上一个（Shift+Enter）"),
                    can_step,
                    t,
                )
                .when(can_step, |b| {
                    b.on_click(cx.listener(|this, _, window, cx| {
                        this.step_thread_find(-1, window, cx);
                    }))
                }),
            )
            .child(
                find_bar_icon_btn(
                    "thread-find-next",
                    "ArrowDown01Icon",
                    t.tr("Next match (Enter)", "下一个（Enter）"),
                    can_step,
                    t,
                )
                .when(can_step, |b| {
                    b.on_click(cx.listener(|this, _, window, cx| {
                        this.step_thread_find(1, window, cx);
                    }))
                }),
            )
            .child(
                find_bar_icon_btn(
                    "thread-find-close",
                    "Cancel01Icon",
                    t.tr("Close (Esc)", "关闭（Esc）"),
                    true,
                    t,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_thread_find(window, cx);
                })),
            );

        // Include the query hint and the actual pane origin in split conversations.
        let bounds = self.thread.find.panel_bounds.clone();
        let panel = col()
            .on_children_prepainted(move |rects, window, _| {
                let area = rects.iter().copied().reduce(|a, b| a.union(&b));
                if bounds.replace(area) != area {
                    window.request_animation_frame();
                }
                #[cfg(feature = "visual-tests")]
                if let Some(rect) = rects.first() {
                    crate::visual_tests::record_target("thread-inpage-find-bar", *rect);
                }
            })
            .absolute()
            .top(px(12.))
            .right(px(24.))
            .items_end()
            .gap(px(6.))
            .child(bar)
            .when(trimmed_non_empty && !ready && !composing, |panel| {
                panel.child(
                    div()
                        .px(px(4.))
                        .max_w(px(bar_w.min(280. * scale)))
                        .text_size(px(12. * scale))
                        .line_height(px(16. * scale))
                        .text_color(t.c("text-tertiary"))
                        .text_right()
                        .child(t.tr("Type at least 2 characters", "至少输入 2 个字")),
                )
            });
        Some(motion::enter(
            panel,
            ("thread-find-enter", session_ix),
            (0., -4.),
            150,
            t,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_session(messages: Vec<Message>) -> Session {
        let mut session = Session::new("~/proj".to_owned(), "Find test", "Claude Code", messages);
        session.history_revision = 1;
        session.tail_revision = 1;
        session
    }

    #[test]
    fn outline_jump_targets_the_first_match_in_each_turn() {
        let session = mk_session(vec![
            Message::User("question".into()),
            Message::Assistant("token token".into()),
            Message::User("second".into()),
            Message::Tool {
                title: "Read".into(),
                body: "token".into(),
                info: None,
                expanded: false,
            },
            Message::User("third".into()),
        ]);
        let mut find = ThreadFind {
            open: true,
            ..Default::default()
        };
        find.sync(1, &session, "token");
        assert_eq!(find.outline_hits(0, 0..5), None);
        assert_eq!(find.outline_hits(1, 0..5), Some((3, true)));
        assert_eq!(find.outline_hits(1, 0..2), Some((2, false)));
        assert_eq!(find.outline_hits(1, 2..4), Some((1, true)));
        assert_eq!(find.outline_target(0..2), 1);
        assert_eq!(find.outline_target(2..4), 3);
        assert_eq!(find.outline_target(4..5), 4);
        assert_eq!(find.select_message(1), Some((1, 0)));
        assert_eq!(find.outline_hits(1, 0..2), Some((2, true)));
        assert_eq!(find.resolved_global_index(), Some(0));
    }

    #[test]
    fn changed_suffix_matches_a_rescan_after_merged_updates_and_capped_results() {
        let mut session = mk_session(vec![
            Message::User("token".into()),
            Message::Assistant("token ".repeat(2_100)),
            Message::Assistant("token ".repeat(2_100)),
            Message::Assistant("token ".repeat(2_100)),
        ]);
        let mut find = ThreadFind {
            open: true,
            ..Default::default()
        };
        find.sync(0, &session, "token");
        assert!(find.capped);
        let words = find.words.clone();
        session.messages[1] = Message::Assistant("gone".into());
        session.messages[3] = Message::Assistant("token token".into());
        find.on_messages_changed(0, 1, 0);
        find.on_messages_changed(0, 3, 0);
        find.sync(0, &session, "token");
        assert!(Arc::ptr_eq(&words, &find.words));
        assert!(!find.capped);
        assert_eq!(find.outline_hits(0, 0..4), Some((2_003, true)));
        let mut fresh = ThreadFind {
            open: true,
            ..Default::default()
        };
        fresh.sync(0, &session, "token");
        assert_eq!(find.matches, fresh.matches);
        assert_eq!(find.active_target(), fresh.active_target());
        session.messages.truncate(2);
        find.on_messages_changed(0, 2, 0);
        find.sync(0, &session, "token");
        assert_eq!(find.active_target(), Some((0, 0)));
        assert_eq!(find.total_occurrences, 1);
        find.sync(0, &session, "gone");
        assert_eq!(find.active_target(), Some((1, 0)));
        assert_eq!(find.total_occurrences, 1);
    }

    #[test]
    fn query_words_and_long_enough_handle_ascii_and_cjk() {
        assert!(!query_long_enough(&query_words("")));
        assert!(!query_long_enough(&query_words("   ")));
        assert!(!query_long_enough(&query_words("a")));
        assert!(query_long_enough(&query_words("ab")));
        assert!(query_long_enough(&query_words("a b")));
        assert!(query_long_enough(&query_words("错")));
        assert_eq!(query_words("  Foo   BAR "), vec!["foo", "bar"]);
    }

    #[test]
    fn find_match_ranges_handles_unicode_case_folding_multiword_and_pad_bytes() {
        let text = "İstanbul error and ERROR in 代码";
        let words = query_words("error");
        let ranges = find_match_ranges(text, &words, &[], 32);
        assert_eq!(ranges.len(), 2);
        assert_eq!(&text[ranges[0].clone()], "error");
        assert_eq!(&text[ranges[1].clone()], "ERROR");

        // Inline code pill pad bytes inside raw_text are skipped cleanly.
        let padded = "use  foo  now";
        let pad_bytes = vec![4, 8];
        let padded_ranges = find_match_ranges(padded, &query_words("foo"), &pad_bytes, 16);
        assert_eq!(padded_ranges.len(), 1);
        assert_eq!(&padded[padded_ranges[0].clone()], "foo");

        // Multi-word matching highlights every word in sorted order.
        let multi = find_match_ranges("alpha beta alpha", &query_words("beta alpha"), &[], 16);
        assert_eq!(
            multi
                .iter()
                .map(|r| &("alpha beta alpha")[r.clone()])
                .collect::<Vec<_>>(),
            vec!["alpha", "beta", "alpha"]
        );
    }

    #[test]
    fn find_match_ranges_preserves_fast_path_adjacent_limit_padding_and_variable_unicode() {
        // Fast path (ASCII + common CJK) merges adjacent matches after enforcing limit.
        let adjacent_ascii = "foofoofoo";
        let capped = find_match_ranges(adjacent_ascii, &query_words("foo"), &[], 2);
        assert_eq!(capped, vec![0..6]);
        assert_eq!(
            find_match_ranges("FooBar", &query_words("foo bar foo"), &[], 16),
            vec![0..6]
        );
        let cjk = "代码代码 Error 代码";
        assert_eq!(
            find_match_ranges(cjk, &query_words("代码"), &[], 16)
                .iter()
                .map(|r| &cjk[r.clone()])
                .collect::<Vec<_>>(),
            vec!["代码代码", "代码"]
        );

        // Overlapping extension still applies when limit == 1.
        assert_eq!(
            find_match_ranges("FooBar foo", &query_words("foo foobar"), &[], 1),
            vec![0..6]
        );
        assert!(find_match_ranges("foo", &query_words("foo"), &[], 0).is_empty());

        // Non-ASCII 1:1 byte-length text (CJK punctuation, accented Latin, emoji).
        let mixed = "你好，CAFÉ 🦊 foo！";
        let mixed_ranges = find_match_ranges(mixed, &query_words("café foo"), &[], 16);
        assert_eq!(
            mixed_ranges
                .iter()
                .map(|r| &mixed[r.clone()])
                .collect::<Vec<_>>(),
            vec!["CAFÉ", "foo"]
        );

        // Variable-length lowercase expansion (U+0130 2B -> i + U+0307 3B) and contractions
        // (U+1E9E 3B -> U+00DF 2B, U+212A 3B -> k 1B) stay on valid UTF-8 boundaries.
        let expanded = "你好İerror";
        let i_ranges = find_match_ranges(expanded, &["i".to_owned()], &[], 16);
        assert_eq!(i_ranges.len(), 1);
        assert_eq!(&expanded[i_ranges[0].clone()], "İ");
        let after_expanded = find_match_ranges(expanded, &query_words("error"), &[], 16);
        assert_eq!(after_expanded.len(), 1);
        assert_eq!(&expanded[after_expanded[0].clone()], "error");

        let contracted = "AẞB 10K end";
        let ss_ranges = find_match_ranges(contracted, &["ß".to_owned()], &[], 16);
        assert_eq!(ss_ranges.len(), 1);
        assert_eq!(&contracted[ss_ranges[0].clone()], "ẞ");
        let kelvin_ranges =
            find_match_ranges(contracted, &["k".to_owned(), "end".to_owned()], &[], 16);
        assert_eq!(
            kelvin_ranges
                .iter()
                .map(|r| &contracted[r.clone()])
                .collect::<Vec<_>>(),
            vec!["K", "end"]
        );

        // Padding separates adjacent matches when a pad byte sits between them,
        // spans across a pad byte when a single match crosses it, and handles index 0.
        let sep = "foo bar";
        assert_eq!(
            find_match_ranges(sep, &query_words("foo bar"), &[3], 16),
            vec![0..3, 4..7]
        );
        let bridged = " f o";
        assert_eq!(
            find_match_ranges(bridged, &query_words("fo"), &[0, 2], 16),
            vec![1..4]
        );
        assert!(find_match_ranges("  ", &query_words("a"), &[0, 1], 16).is_empty());

        // message_match_count preserves separate counts for adjacent matches.
        let msg = Message::Assistant("foofoo 代码代码".to_owned());
        assert_eq!(
            message_match_count(&msg, &query_words("foo foo"), 16),
            Some(2)
        );
        assert_eq!(message_match_count(&msg, &query_words("代码"), 16), Some(2));
    }

    #[test]
    fn step_cursor_walks_multiple_occurrences_and_wraps_forward_and_backward() {
        let session = mk_session(vec![
            Message::User("error once and error twice".to_owned()),
            Message::Assistant("no hit here".to_owned()),
            Message::Assistant("final error here".to_owned()),
        ]);
        let mut find = ThreadFind {
            open: true,
            ..Default::default()
        };
        assert!(find.sync(0, &session, "error"));
        assert_eq!(find.total_occurrences, 3);
        // Fresh query starts on the newest matching message (msg 2, occ 0).
        assert_eq!(find.active_target(), Some((2, 0)));
        assert_eq!(find.resolved_global_index(), Some(2));
        assert_eq!(find.matches.len(), 2);

        // Step forward wraps to oldest msg 0 occ 0 -> msg 0 occ 1 -> msg 2 occ 0.
        assert_eq!(find.step(1), Some((0, 0)));
        assert_eq!(find.resolved_global_index(), Some(0));
        assert_eq!(find.step(1), Some((0, 1)));
        assert_eq!(find.resolved_global_index(), Some(1));
        assert_eq!(find.step(1), Some((2, 0)));

        // Step backward moves to msg 0 occ 1 -> msg 0 occ 0 -> wraps to msg 2 occ 0.
        assert_eq!(find.step(-1), Some((0, 1)));
        assert_eq!(find.step(-1), Some((0, 0)));
        assert_eq!(find.step(-1), Some((2, 0)));
    }

    #[test]
    fn prepend_shift_and_same_query_sync_preserve_cursor_and_close_clears_state() {
        let mut session = mk_session(vec![
            Message::User("first token".to_owned()),
            Message::Assistant("second token".to_owned()),
        ]);
        let mut find = ThreadFind {
            open: true,
            ..Default::default()
        };
        assert!(find.sync(0, &session, "token"));
        assert_eq!(find.active_target(), Some((1, 0)));
        assert_eq!(find.step(-1), Some((0, 0)));
        assert_eq!(find.reveal.as_ref().map(|r| r.msg_ix), Some(0));

        // Prepend 3 older messages and verify cursor/reveal shift seamlessly.
        find.on_messages_changed(0, 0, 3);
        assert_eq!(find.active_target(), Some((3, 0)));
        assert_eq!(find.reveal.as_ref().map(|r| r.msg_ix), Some(3));

        // Append a streaming reply and re-sync same query: cursor stays on msg 0.
        session
            .messages
            .push(Message::Assistant("third token".to_owned()));
        session.tail_revision += 1;
        find.on_messages_changed(0, 2, 0);
        // Reset matches to align with 3-message session after synthetic prepend test.
        find.cursor = Some(FindCursor {
            match_slot: 0,
            occurrence: 0,
        });
        find.matches = vec![
            FindEntryMatch {
                msg_ix: 0,
                occurrences: 1,
                preceding: 0,
            },
            FindEntryMatch {
                msg_ix: 1,
                occurrences: 1,
                preceding: 1,
            },
        ];
        assert!(!find.sync(0, &session, "token"));
        assert_eq!(find.active_target(), Some((0, 0)));
        assert_eq!(find.total_occurrences, 3);

        // ask_find_match-style direct selection arms a new reveal nonce.
        let prev_nonce = find.reveal.as_ref().map_or(0, |r| r.nonce);
        assert_eq!(find.select_message(2), Some((2, 0)));
        assert!(find.reveal.as_ref().unwrap().nonce > prev_nonce);

        // Closing clears shown & reveal state completely.
        find.clear_state();
        assert!(find.matches.is_empty());
        assert!(find.reveal.is_none());
        assert_eq!(find.active_target(), None);
    }

    #[test]
    fn prefill_rejects_multiline_or_overlong_selection() {
        assert_eq!(
            prefill_from_selection("  hello world "),
            Some("hello world".to_owned())
        );
        assert_eq!(prefill_from_selection("   "), None);
        assert_eq!(prefill_from_selection("line1\nline2"), None);
        assert_eq!(
            prefill_from_selection(&"x".repeat(PREFILL_MAX_CHARS + 1)),
            None
        );
    }

    #[test]
    fn folded_code_indices_matching_locates_long_code_blocks_only() {
        let long_lines: String = (0..28)
            .map(|i| {
                if i == 22 {
                    "  let needle_target = 42;\n".to_owned()
                } else {
                    format!("  let line_{i} = {i};\n")
                }
            })
            .collect();
        let md = format!(
            "```rs\nlet needle_target = 1;\n```\n\n- nested:\n\n  ```rs\n{long_lines}  ```\n"
        );
        let mut doc = super::super::markdown::CachedMarkdown::default();
        doc.sync(&md);
        assert_eq!(
            doc.folded_code_indices_matching(&query_words("needle_target")),
            vec![1]
        );
        assert!(
            doc.folded_code_indices_matching(&query_words("absent"))
                .is_empty()
        );
    }

    #[test]
    fn selection_find_marks_and_thread_state_reveal_stay_in_sync() {
        let mut sel = super::super::selection::SelectionState {
            find_marks: Some(FindMarks {
                words: Arc::from(query_words("needle")),
                active_msg_ix: Some(2),
                active_occurrence: 1,
                match_color: gpui::transparent_black(),
                active_color: gpui::transparent_black(),
            }),
            ..Default::default()
        };
        sel.shift_from(1, 3);
        assert_eq!(
            sel.find_marks.as_ref().and_then(|m| m.active_msg_ix),
            Some(5)
        );
        sel.clamp_len(4);
        assert_eq!(sel.find_marks.as_ref().and_then(|m| m.active_msg_ix), None);

        let session = mk_session(vec![
            Message::User("needle zero".to_owned()),
            Message::Assistant("no hit".to_owned()),
            Message::Assistant("needle two".to_owned()),
        ]);
        let mut thread = super::super::ThreadState::default();
        thread.find.open = true;
        assert!(thread.find.sync(0, &session, "needle"));
        assert_eq!(thread.find.active_target(), Some((2, 0)));

        thread.request_reveal(0, 0);
        assert_eq!(thread.find.active_target(), Some((0, 0)));

        thread.changed(0, 0, 2);
        assert_eq!(thread.find.active_target(), Some((2, 0)));
    }
}
