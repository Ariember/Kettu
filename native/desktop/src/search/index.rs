use std::ops::Range;

use gpui::{FontWeight, HighlightStyle, Hsla, IntoElement, SharedString, StyledText};

use crate::session::{Message, Session};

const MIN_CONVERSATION_CHARS: usize = 2;
pub(super) const MAX_SPANS_PER_ENTRY: usize = 2_000;
pub(super) const MAX_FIND_OCCURRENCES: usize = 5_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MsgRole {
    User,
    Assistant,
    Tool,
    Permission,
}

#[derive(Clone, Debug)]
pub(super) struct IndexedMessage {
    pub(super) msg_ix: usize,
    pub(super) role: MsgRole,
    pub(super) first_line: String,
    pub(super) plain: String,
    pub(super) folded: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct SessionStamp {
    pub(super) len: usize,
    history_revision: u64,
    tail_revision: u64,
}

impl SessionStamp {
    pub(super) fn of(session: &Session) -> Self {
        Self {
            len: session.messages.len(),
            history_revision: session.history_revision,
            tail_revision: session.tail_revision,
        }
    }
}

#[derive(Default)]
pub(super) struct SessionIndex {
    pub(super) stamp: SessionStamp,
    pub(super) entries: Vec<IndexedMessage>,
    pub(super) user_slots: Vec<usize>,
}

#[derive(Default)]
pub(super) struct IndexStore {
    sessions: Vec<Option<SessionIndex>>,
}

impl IndexStore {
    pub(super) fn session(&mut self, session_ix: usize, session: &Session) -> &SessionIndex {
        if self.sessions.len() <= session_ix {
            self.sessions.resize_with(session_ix + 1, || None);
        }
        let stamp = SessionStamp::of(session);
        let needs_rebuild = match &self.sessions[session_ix] {
            None => true,
            Some(existing) => existing.stamp != stamp,
        };
        if needs_rebuild {
            let prev = self.sessions[session_ix].take();
            self.sessions[session_ix] = Some(update_or_build_index(prev, session, stamp));
        }
        self.sessions[session_ix].as_ref().unwrap()
    }
}

fn update_or_build_index(
    prev: Option<SessionIndex>,
    session: &Session,
    stamp: SessionStamp,
) -> SessionIndex {
    if let Some(mut idx) = prev
        && idx.stamp.history_revision == stamp.history_revision
        && stamp.len >= idx.stamp.len
        && idx.stamp.len > 0
    {
        // Re-index only from the previous tail message onward during streaming or appends.
        let keep_msg_ix = idx.stamp.len - 1;
        while idx
            .entries
            .last()
            .is_some_and(|entry| entry.msg_ix >= keep_msg_ix)
        {
            idx.entries.pop();
        }
        while idx
            .user_slots
            .last()
            .is_some_and(|&slot| slot >= idx.entries.len())
        {
            idx.user_slots.pop();
        }
        for (msg_ix, msg) in session.messages.iter().enumerate().skip(keep_msg_ix) {
            if let Some(entry) = index_message(msg_ix, msg) {
                if entry.role == MsgRole::User {
                    idx.user_slots.push(idx.entries.len());
                }
                idx.entries.push(entry);
            }
        }
        idx.stamp = stamp;
        return idx;
    }

    let mut entries = Vec::with_capacity(session.messages.len());
    let mut user_slots = Vec::new();
    for (msg_ix, msg) in session.messages.iter().enumerate() {
        if let Some(entry) = index_message(msg_ix, msg) {
            if entry.role == MsgRole::User {
                user_slots.push(entries.len());
            }
            entries.push(entry);
        }
    }
    SessionIndex {
        stamp,
        entries,
        user_slots,
    }
}

pub(super) fn index_message(msg_ix: usize, msg: &Message) -> Option<IndexedMessage> {
    match msg {
        Message::User(text) => {
            let first_line = clean_first_line(text);
            let plain = collapse_whitespace(text);
            let folded = fold_str(&plain);
            Some(IndexedMessage {
                msg_ix,
                role: MsgRole::User,
                first_line,
                plain,
                folded,
            })
        }
        Message::Assistant(text) => {
            let first_line = clean_first_line(text);
            let plain = collapse_whitespace(text);
            if plain.is_empty() {
                return None;
            }
            let folded = fold_str(&plain);
            Some(IndexedMessage {
                msg_ix,
                role: MsgRole::Assistant,
                first_line,
                plain,
                folded,
            })
        }
        Message::Tool { title, body, .. } => {
            let combined = if body.trim().is_empty() {
                title.clone()
            } else {
                format!("{title} · {body}")
            };
            let first_line = collapse_whitespace(title);
            let plain = collapse_whitespace(&combined);
            if plain.is_empty() {
                return None;
            }
            let folded = fold_str(&plain);
            Some(IndexedMessage {
                msg_ix,
                role: MsgRole::Tool,
                first_line,
                plain,
                folded,
            })
        }
        Message::Permission { title, detail, .. } => {
            let combined = if detail.trim().is_empty() {
                title.clone()
            } else {
                format!("{title} · {detail}")
            };
            let first_line = collapse_whitespace(title);
            let plain = collapse_whitespace(&combined);
            if plain.is_empty() {
                return None;
            }
            let folded = fold_str(&plain);
            Some(IndexedMessage {
                msg_ix,
                role: MsgRole::Permission,
                first_line,
                plain,
                folded,
            })
        }
        Message::Marker { .. } | Message::Subagent { .. } | Message::Deck => None,
    }
}

fn clean_first_line(raw: &str) -> String {
    for line in raw.lines() {
        let trimmed = line.trim().trim_start_matches('#').trim();
        if !trimmed.is_empty() {
            return strip_inline_markdown(trimmed);
        }
    }
    String::new()
}

fn strip_inline_markdown(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if !matches!(ch, '*' | '`' | '~') {
            out.push(ch);
        }
    }
    collapse_whitespace(&out)
}

pub(super) fn collapse_whitespace(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = true;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

pub(super) fn fold_str(s: &str) -> String {
    if s.is_ascii() {
        return s.to_ascii_lowercase();
    }
    s.to_lowercase()
}

pub(super) fn query_words(query: &str) -> Vec<String> {
    fold_str(query)
        .split_whitespace()
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

pub(super) fn long_enough(words: &[String]) -> bool {
    words.iter().map(|w| w.chars().count()).sum::<usize>() >= MIN_CONVERSATION_CHARS
}

pub(super) fn matches_all_words(folded_haystack: &str, words: &[String]) -> bool {
    words.iter().all(|w| folded_haystack.contains(w.as_str()))
}

fn dedup_words(words: &[String]) -> Vec<&str> {
    let mut unique: Vec<&str> = Vec::with_capacity(words.len());
    for w in words {
        let s = w.as_str();
        if !s.is_empty() && !unique.contains(&s) {
            unique.push(s);
        }
    }
    unique
}

/// Counts non-overlapping / merged spans matching any word in `words` within `folded_text`.
pub(super) fn count_folded_spans(folded_text: &str, words: &[String], limit: usize) -> usize {
    let unique = dedup_words(words);
    if unique.is_empty() || limit == 0 || folded_text.is_empty() {
        return 0;
    }
    if unique.len() == 1 {
        let needle = unique[0];
        let mut count = 0;
        let mut from = 0;
        while count < limit
            && let Some(rel) = folded_text[from..].find(needle)
        {
            count += 1;
            from += rel + needle.len();
        }
        return count;
    }

    let mut positions: Vec<Option<usize>> = unique.iter().map(|w| folded_text.find(w)).collect();
    let mut count = 0usize;
    let mut prev_end: Option<usize> = None;

    loop {
        let mut best_idx = None;
        let mut best_pos = usize::MAX;
        for (i, pos) in positions.iter().enumerate() {
            if let Some(p) = *pos
                && p < best_pos
            {
                best_pos = p;
                best_idx = Some(i);
            }
        }
        let Some(idx) = best_idx else {
            break;
        };
        let word = unique[idx];
        let end = best_pos + word.len();
        if let Some(pe) = prev_end
            && best_pos < pe
        {
            if end > pe {
                prev_end = Some(end);
            }
        } else {
            if count >= limit {
                break;
            }
            count += 1;
            prev_end = Some(end);
        }
        positions[idx] = folded_text
            .get(end..)
            .and_then(|rest| rest.find(word).map(|r| end + r));
    }
    count
}

/// Computes UTF-8 boundary-safe byte ranges in `original` matching any of `words` (folded).
/// Overlapping matches from distinct words merge into a single range in document order.
pub(super) fn highlight_ranges(
    original: &str,
    words: &[String],
    limit: usize,
) -> Vec<Range<usize>> {
    let unique = dedup_words(words);
    if unique.is_empty() || original.is_empty() || limit == 0 {
        return Vec::new();
    }

    if original.is_ascii() && unique.iter().all(|w| w.is_ascii()) {
        let lower = original.to_ascii_lowercase();
        return folded_spans(&lower, &unique, limit);
    }

    let mut folded = String::with_capacity(original.len());
    let mut start_map = Vec::with_capacity(original.len());
    let mut end_map = Vec::with_capacity(original.len());
    for (orig_ix, ch) in original.char_indices() {
        let orig_end = orig_ix + ch.len_utf8();
        for lc in ch.to_lowercase() {
            let mut buf = [0u8; 4];
            let enc = lc.encode_utf8(&mut buf);
            folded.push_str(enc);
            for _ in 0..enc.len() {
                start_map.push(orig_ix);
                end_map.push(orig_end);
            }
        }
    }

    let raw = folded_spans(&folded, &unique, limit);
    let mut mapped: Vec<Range<usize>> = Vec::with_capacity(raw.len());
    for span in raw {
        if span.start >= span.end || span.end > end_map.len() {
            continue;
        }
        let s = start_map[span.start];
        let e = end_map[span.end - 1];
        if s < e && original.is_char_boundary(s) && original.is_char_boundary(e) {
            if let Some(last) = mapped.last_mut()
                && s <= last.end
            {
                if e > last.end {
                    last.end = e;
                }
            } else {
                mapped.push(s..e);
            }
        }
    }
    mapped
}

fn folded_spans(folded: &str, unique: &[&str], limit: usize) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    if unique.len() == 1 {
        let needle = unique[0];
        let mut from = 0;
        while out.len() < limit
            && let Some(rel) = folded[from..].find(needle)
        {
            let s = from + rel;
            let e = s + needle.len();
            out.push(s..e);
            from = e;
        }
        return out;
    }

    let mut positions: Vec<Option<usize>> = unique.iter().map(|w| folded.find(w)).collect();
    loop {
        let mut best_idx = None;
        let mut best_pos = usize::MAX;
        for (i, pos) in positions.iter().enumerate() {
            if let Some(p) = *pos
                && p < best_pos
            {
                best_pos = p;
                best_idx = Some(i);
            }
        }
        let Some(idx) = best_idx else {
            break;
        };
        let word = unique[idx];
        let end = best_pos + word.len();
        if let Some(last) = out.last_mut()
            && best_pos < last.end
        {
            if end > last.end {
                last.end = end;
            }
        } else {
            if out.len() >= limit {
                break;
            }
            out.push(best_pos..end);
        }
        positions[idx] = folded
            .get(end..)
            .and_then(|rest| rest.find(word).map(|r| end + r));
    }
    out
}

/// Extracts a compact single-line snippet around the `target_occurrence`-th match in `plain`.
/// Returns `(snippet, optional_active_occurrence_index_within_snippet)`.
pub(super) fn snippet_around(
    plain: &str,
    words: &[String],
    target_occurrence: usize,
    max_chars: usize,
) -> (String, Option<usize>) {
    if plain.is_empty() {
        return (String::new(), None);
    }
    let spans = highlight_ranges(plain, words, target_occurrence.saturating_add(8).max(16));
    let Some(target) = spans
        .get(target_occurrence)
        .or_else(|| spans.first())
        .cloned()
    else {
        let clipped: String = plain.chars().take(max_chars).collect();
        let suffix = if plain.chars().count() > max_chars {
            "…"
        } else {
            ""
        };
        return (format!("{clipped}{suffix}"), None);
    };

    let char_offsets: Vec<(usize, char)> = plain.char_indices().collect();
    let total_chars = char_offsets.len();
    let match_char_ix = char_offsets
        .binary_search_by_key(&target.start, |&(b, _)| b)
        .unwrap_or(0);

    let before = 14usize;
    let mut from_char = match_char_ix.saturating_sub(before);
    if from_char > 0 {
        for (i, &(_, ch)) in char_offsets
            .iter()
            .enumerate()
            .take(match_char_ix)
            .skip(from_char)
        {
            if ch == ' ' {
                from_char = i + 1;
                break;
            }
        }
    }
    let to_char = (from_char + max_chars).min(total_chars);
    let byte_start = char_offsets.get(from_char).map_or(0, |&(b, _)| b);
    let byte_end = char_offsets.get(to_char).map_or(plain.len(), |&(b, _)| b);

    let slice = &plain[byte_start..byte_end];
    let prefix = if from_char > 0 { "…" } else { "" };
    let suffix = if to_char < total_chars { "…" } else { "" };
    let snippet = format!("{prefix}{slice}{suffix}");

    let target_in_snippet_byte = prefix.len() + target.start.saturating_sub(byte_start);
    let snippet_spans = highlight_ranges(&snippet, words, 32);
    let active_in_snippet = snippet_spans
        .iter()
        .position(|r| r.start <= target_in_snippet_byte && target_in_snippet_byte < r.end);

    (snippet, active_in_snippet)
}

pub(super) fn marked_text(
    text: &str,
    words: &[String],
    mark_bg: Hsla,
    active_ix: Option<usize>,
    active_bg: Option<Hsla>,
) -> gpui::AnyElement {
    if text.is_empty() || words.is_empty() {
        return SharedString::from(text.to_owned()).into_any_element();
    }
    let ranges = highlight_ranges(text, words, 64);
    if ranges.is_empty() {
        return SharedString::from(text.to_owned()).into_any_element();
    }
    let highlights = ranges.into_iter().enumerate().map(|(i, range)| {
        let is_active = active_ix == Some(i);
        let bg = if is_active {
            active_bg.unwrap_or(mark_bg)
        } else {
            mark_bg
        };
        let style = HighlightStyle {
            background_color: Some(bg),
            font_weight: is_active.then_some(FontWeight::MEDIUM),
            ..Default::default()
        };
        (range, style)
    });
    StyledText::new(SharedString::from(text.to_owned()))
        .with_highlights(highlights)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::Theme;

    fn sample_theme() -> Theme {
        Theme {
            dark: false,
            zh: false,
            ui: 13.0,
            prose: 14.0,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }

    #[test]
    fn highlight_ranges_respect_utf8_boundaries_and_merge_overlaps() {
        let text = "日历使用 UTC 日期，晚间打卡可能会算到次日。";
        let words = query_words("utc 打卡");
        let ranges = highlight_ranges(text, &words, 16);
        assert_eq!(ranges.len(), 2);
        assert_eq!(&text[ranges[0].clone()], "UTC");
        assert_eq!(&text[ranges[1].clone()], "打卡");

        let overlap_words = query_words("streak streaks");
        let merged = highlight_ranges("Check streaks now", &overlap_words, 16);
        assert_eq!(merged.len(), 1);
        assert_eq!(&"Check streaks now"[merged[0].clone()], "streaks");
    }

    #[test]
    fn prepends_and_same_length_corrections_invalidate_the_right_entries() {
        let mut session = Session::new(
            String::new(),
            "Search",
            "ClaudeMark",
            vec![
                Message::User("alpha".into()),
                Message::Assistant("first".into()),
            ],
        );
        let mut index = IndexStore::default();
        assert_eq!(index.session(0, &session).entries[1].plain, "first");
        session.invalidate_messages(1);
        session.messages[1] = Message::Assistant("other".into());
        assert_eq!(index.session(0, &session).entries[1].plain, "other");
        session.invalidate_messages(0);
        session.messages.insert(0, Message::User("older".into()));
        let updated = index.session(0, &session);
        assert_eq!(updated.entries[0].plain, "older");
        assert_eq!(updated.entries[1].plain, "alpha");
        assert_eq!(updated.entries[2].msg_ix, 2);
        assert_eq!(updated.user_slots, [0, 1]);
        session.invalidate_messages(1);
        session.messages[1] = Message::User("omega".into());
        assert_eq!(index.session(0, &session).entries[1].plain, "omega");
    }

    #[test]
    fn incremental_index_handles_5000_messages_without_full_rescan() {
        let t = sample_theme();
        let mut session = crate::session::large_history(t);
        let mut store = IndexStore::default();

        let first_stamp = {
            let idx = store.session(0, &session);
            assert_eq!(idx.entries.len(), 5000);
            assert_eq!(idx.user_slots.len(), 2500);
            idx.stamp
        };

        let generation = session.start("Follow-up report 2501".into());
        assert!(session.stream(generation, "Streaming chunk ", false));
        assert!(session.stream(generation, "completed.", true));

        let idx = store.session(0, &session);
        assert_ne!(idx.stamp, first_stamp);
        assert_eq!(idx.entries.len(), 5002);
        assert_eq!(idx.user_slots.len(), 2501);
        assert!(idx.entries.last().unwrap().folded.contains("completed"));
    }
}
