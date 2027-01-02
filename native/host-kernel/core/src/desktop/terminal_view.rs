//! Native viewport, scrollback search, and redacted screen projection for local PTY terminals.
//!
//! Mirrors `native/desktop/preview/live-terminal-screen.ts` and `live-terminal-native.ts`
//! synchronously on a dedicated non-UI host thread.

use crate::screen::{TerminalScreen, page};
use regex::{Regex, RegexBuilder};
use serde::Serialize;
use serde_json::Value;
use std::borrow::Cow;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const REDACTED: &str = "<redacted>";
const PAGE_SIZE: usize = 128;
const MAX_ROW_BYTES: usize = 4_096;
const MAX_SEARCH_QUERY: usize = 256;
const MAX_SEARCH_REGEX: usize = 128;
const MAX_SEARCH_MATCHES: usize = 1_500;
const MAX_SEARCH_HIGHLIGHTS: usize = 512;
const MAX_SEARCH_LINE_CHARS: usize = 8_192;
const MAX_COLLECT_EXTRA: usize = 512;
const SEARCH_BUDGET: Duration = Duration::from_millis(120);
const REGEX_BUDGET: Duration = Duration::from_millis(80);
const REGEX_SIZE_LIMIT: usize = 1 << 20;
const REGEX_DFA_SIZE_LIMIT: usize = 1 << 20;
const MAX_ARRAY_DEPTH: usize = 16;

type Run = (usize, usize, usize, i32, i32, bool);
type SearchHighlight = (usize, usize, usize, bool);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum TruncatedReason {
    Timeout,
    Matches,
    Line,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SearchDirection {
    Current,
    Next,
    Prev,
}

struct SearchParams {
    query: String,
    case_sensitive: bool,
    regex: bool,
    direction: SearchDirection,
}

struct BufferMatchSpan {
    row: usize,
    start: usize,
    end: usize,
}

struct BufferMatch {
    line: usize,
    col: usize,
    spans: Vec<BufferMatchSpan>,
}

#[derive(Clone, Copy)]
struct MatchAnchor {
    line: usize,
    col: usize,
    index: usize,
}

struct TabSearch {
    query: String,
    case_sensitive: bool,
    regex: bool,
    matches: Vec<BufferMatch>,
    current: Option<usize>,
    invalid_regex: bool,
    truncated: bool,
    truncated_reason: Option<TruncatedReason>,
    dirty: bool,
}

struct SearchOutcome {
    matches: Vec<BufferMatch>,
    invalid_regex: bool,
    truncated: bool,
    truncated_reason: Option<TruncatedReason>,
}

impl SearchOutcome {
    fn empty(invalid_regex: bool, truncated_reason: Option<TruncatedReason>) -> Self {
        Self {
            matches: Vec::new(),
            invalid_regex,
            truncated: truncated_reason.is_some(),
            truncated_reason,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SearchFrame {
    total: usize,
    current: usize,
    invalid_regex: bool,
    truncated: bool,
    truncated_reason: Option<TruncatedReason>,
    highlights: Vec<SearchHighlight>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SearchSummary {
    total: usize,
    current: usize,
    invalid_regex: bool,
    truncated: bool,
    truncated_reason: Option<TruncatedReason>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ScreenFrame {
    lines: Vec<String>,
    runs: Vec<Run>,
    top: usize,
    base: usize,
    cursor_x: usize,
    cursor_y: usize,
    application_cursor: bool,
    bracketed_paste: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    search: Option<SearchFrame>,
}

/// Stateful viewport and cached scrollback search controller for a local terminal screen.
#[derive(Default)]
pub struct View {
    viewport: Option<usize>,
    search: Option<TabSearch>,
}

impl View {
    /// Projects the visible viewport with secret redaction and optional search highlights.
    pub fn render(&mut self, screen: &TerminalScreen) -> Value {
        let base = screen.base();
        let top = self.viewport_y(screen);
        let page = page(screen, top, screen.rows(), true);
        let (lines, redacted_rows) = Self::redact_lines(screen, top, page.lines.into_iter());
        let runs = if redacted_rows.iter().any(|&r| r) {
            page.runs
                .into_iter()
                .filter(|r| !redacted_rows.get(r.0).copied().unwrap_or(true))
                .collect()
        } else {
            page.runs
        };
        let search = self
            .search
            .as_mut()
            .map(|active| project_search(screen, top, &lines, active));
        serde_json::to_value(ScreenFrame {
            lines,
            runs,
            top,
            base,
            cursor_x: page.cursor_x,
            cursor_y: base.saturating_sub(top).saturating_add(page.cursor_y),
            application_cursor: page.application_cursor,
            bracketed_paste: page.bracketed_paste,
            search,
        })
        .expect("screen frame serializes")
    }

    pub(super) fn agent_output(screen: &TerminalScreen, count: usize) -> String {
        let end = screen.base() + screen.rows();
        let start = end.saturating_sub(count + screen.rows());
        let rows = (start..end)
            .step_by(256)
            .flat_map(|top| page(screen, top, 256, false).lines);
        let (lines, _) = Self::redact_lines(screen, start, rows);
        let keep = lines
            .iter()
            .rposition(|line| !line.is_empty())
            .map_or(0, |i| i + 1);
        lines[keep.saturating_sub(count)..keep].join("\n")
    }

    fn redact_lines(
        screen: &TerminalScreen,
        top: usize,
        rows: impl Iterator<Item = (String, bool)>,
    ) -> (Vec<String>, Vec<bool>) {
        let mut lines = Vec::with_capacity(rows.size_hint().0);
        let mut wrapped = Vec::with_capacity(rows.size_hint().0);
        let mut redacted_rows = Vec::with_capacity(rows.size_hint().0);
        for (text, is_wrapped) in rows {
            wrapped.push(is_wrapped);
            redacted_rows.push(text.len() > MAX_ROW_BYTES);
            if text.len() > MAX_ROW_BYTES {
                lines.push(REDACTED.to_string());
            } else {
                lines.push(text.trim_end().to_string());
            }
        }

        // Mask each logical line as a unit so secrets spanning soft wraps or color runs cannot leak.
        let mut private_key = false;
        let mut i = 0;
        while i < lines.len() {
            let mut end = i + 1;
            while end < lines.len() && wrapped[end] {
                end += 1;
            }
            let mut prefix = String::new();
            if i == 0 && wrapped[0] {
                let mut reader = LineReader::new(screen);
                let mut start = top;
                let mut chunks = Vec::new();
                let mut prefix_units = 0usize;
                while start > 0
                    && top - start < PAGE_SIZE
                    && reader.get(start).is_some_and(|l| l.is_wrapped)
                    && prefix_units < MAX_ROW_BYTES
                {
                    start -= 1;
                    if let Some(prev) = reader.get(start) {
                        let trimmed = prev.joined.trim_end();
                        prefix_units += utf16_len(trimmed);
                        chunks.push(trimmed.to_string());
                    }
                }
                if reader.get(start).is_some_and(|l| l.is_wrapped) {
                    for r in i..end {
                        lines[r] = REDACTED.to_string();
                        redacted_rows[r] = true;
                    }
                    i = end;
                    continue;
                }
                for chunk in chunks.into_iter().rev() {
                    prefix.push_str(&chunk);
                }
            }

            let cap = prefix.len() + lines[i..end].iter().map(String::len).sum::<usize>();
            let mut original = String::with_capacity(cap);
            original.push_str(&prefix);
            for line in &lines[i..end] {
                original.push_str(line);
            }
            if has_private_key_begin(&original) {
                private_key = true;
            }
            let stripped;
            let safe = if private_key {
                Cow::Borrowed(REDACTED)
            } else {
                stripped = strip_password_prompt_suffix(&original);
                redact_cow(stripped.as_ref())
            };
            if has_private_key_end(&original) {
                private_key = false;
            }
            if safe.as_ref() != original.as_str() {
                lines[i] = if !prefix.is_empty() {
                    REDACTED.to_string()
                } else {
                    safe.into_owned()
                };
                for line in &mut lines[i + 1..end] {
                    line.clear();
                }
                for flag in &mut redacted_rows[i..end] {
                    *flag = true;
                }
            }
            i = end;
        }

        (lines, redacted_rows)
    }

    /// Re-pins to the bottom at or past `base`. Returns whether the visible rows moved.
    pub fn scroll(&mut self, screen: &TerminalScreen, lines: i32) -> bool {
        let top = self.viewport_y(screen);
        let target = (top as i64).saturating_add(i64::from(lines));
        self.scroll_to_line(screen, target);
        self.viewport_y(screen) != top
    }

    /// Validates and executes a scrollback search request, updating viewport and cached state.
    pub fn search(&mut self, screen: &TerminalScreen, data: &Value) -> Result<Value, &'static str> {
        let params = parse_search_params(data)?;
        if params.query.is_empty() {
            self.search = None;
            return Ok(serde_json::to_value(SearchSummary {
                total: 0,
                current: 0,
                invalid_regex: false,
                truncated: false,
                truncated_reason: None,
            })
            .expect("search summary serializes"));
        }

        let same_query = self.search.as_ref().is_some_and(|s| {
            s.query == params.query
                && s.case_sensitive == params.case_sensitive
                && s.regex == params.regex
        });
        if !same_query || self.search.as_ref().is_some_and(|s| s.dirty) {
            let anchor = if same_query {
                self.search.as_ref().and_then(|s| {
                    s.current.and_then(|idx| {
                        s.matches.get(idx).map(|m| MatchAnchor {
                            line: m.line,
                            col: m.col,
                            index: idx,
                        })
                    })
                })
            } else {
                None
            };
            let outcome = find_matches(screen, &params.query, params.case_sensitive, params.regex);
            let view_top = self.viewport_y(screen);
            let current = if outcome.invalid_regex || outcome.matches.is_empty() {
                None
            } else if same_query && params.direction != SearchDirection::Current {
                let base_idx =
                    preserve_match_index(view_top, screen.rows(), &outcome.matches, anchor);
                Some(step_index(
                    base_idx,
                    outcome.matches.len(),
                    params.direction,
                ))
            } else {
                Some(pick_viewport_match(
                    view_top,
                    screen.rows(),
                    &outcome.matches,
                ))
            };
            self.search = Some(TabSearch {
                query: params.query,
                case_sensitive: params.case_sensitive,
                regex: params.regex,
                matches: outcome.matches,
                current,
                invalid_regex: outcome.invalid_regex,
                truncated: outcome.truncated,
                truncated_reason: outcome.truncated_reason,
                dirty: false,
            });
        } else if let Some(active) = self.search.as_mut()
            && params.direction != SearchDirection::Current
            && !active.invalid_regex
            && !active.matches.is_empty()
        {
            let count = active.matches.len();
            active.current = Some(match active.current {
                None => 0,
                Some(idx) => step_index(idx, count, params.direction),
            });
        }

        if let Some(line) = self
            .search
            .as_ref()
            .and_then(|s| s.current.and_then(|idx| s.matches.get(idx)))
            .map(|m| m.line)
        {
            self.scroll_to_match(screen, line);
        }

        let active = self.search.as_ref().expect("active search present");
        Ok(serde_json::to_value(SearchSummary {
            total: active.matches.len(),
            current: active.current.map_or(0, |idx| idx + 1),
            invalid_regex: active.invalid_regex,
            truncated: active.truncated,
            truncated_reason: active.truncated_reason,
        })
        .expect("search summary serializes"))
    }

    /// Marks any cached search results dirty after terminal output, resize, or reset.
    pub fn changed(&mut self) {
        if let Some(search) = self.search.as_mut() {
            search.dirty = true;
        }
    }

    fn viewport_y(&self, screen: &TerminalScreen) -> usize {
        let base = screen.base();
        self.viewport.map_or(base, |v| v.min(base))
    }

    fn scroll_to_line(&mut self, screen: &TerminalScreen, line: i64) {
        let clamped = line.max(0) as usize;
        self.viewport = (clamped < screen.base()).then_some(clamped);
    }

    fn scroll_to_match(&mut self, screen: &TerminalScreen, line: usize) {
        let view_top = self.viewport_y(screen);
        let view_bottom = view_top.saturating_add(screen.rows());
        if line < view_top || line >= view_bottom {
            let target = line.saturating_sub(screen.rows() / 2).min(screen.base());
            self.scroll_to_line(screen, target as i64);
        }
    }
}

fn step_index(idx: usize, count: usize, direction: SearchDirection) -> usize {
    match direction {
        SearchDirection::Prev => (idx + count - 1) % count,
        SearchDirection::Next => (idx + 1) % count,
        SearchDirection::Current => idx,
    }
}

fn parse_search_params(data: &Value) -> Result<SearchParams, &'static str> {
    let obj = data.as_object().ok_or("invalid_request")?;
    if obj.keys().any(|k| {
        !matches!(
            k.as_str(),
            "action" | "project" | "terminal" | "query" | "caseSensitive" | "regex" | "direction"
        )
    }) {
        return Err("invalid_request");
    }
    if let Some(action) = obj.get("action")
        && action.as_str() != Some("search")
    {
        return Err("invalid_request");
    }
    let query = obj
        .get("query")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    let query_units = utf16_len(query);
    if query_units > MAX_SEARCH_QUERY {
        return Err("invalid_request");
    }
    let case_sensitive = match obj.get("caseSensitive") {
        None => false,
        Some(v) => v.as_bool().ok_or("invalid_request")?,
    };
    let regex = match obj.get("regex") {
        None => false,
        Some(v) => v.as_bool().ok_or("invalid_request")?,
    };
    if regex && query_units > MAX_SEARCH_REGEX {
        return Err("invalid_request");
    }
    let direction = match obj.get("direction") {
        None => SearchDirection::Current,
        Some(v) => match v.as_str() {
            Some("current") => SearchDirection::Current,
            Some("next") => SearchDirection::Next,
            Some("prev") => SearchDirection::Prev,
            _ => return Err("invalid_request"),
        },
    };
    Ok(SearchParams {
        query: query.to_string(),
        case_sensitive,
        regex,
        direction,
    })
}

struct ReadLine<'a> {
    joined: &'a str,
    displayed_bytes: usize,
    is_wrapped: bool,
}

struct LineReader<'a> {
    screen: &'a TerminalScreen,
    start: Option<usize>,
    lines: Vec<(String, bool)>,
}

impl<'a> LineReader<'a> {
    fn new(screen: &'a TerminalScreen) -> Self {
        Self {
            screen,
            start: None,
            lines: Vec::new(),
        }
    }

    fn get(&mut self, row: usize) -> Option<ReadLine<'_>> {
        if !self
            .start
            .is_some_and(|s| row >= s && row < s.saturating_add(self.lines.len()))
        {
            let page_start = (row / PAGE_SIZE) * PAGE_SIZE;
            self.lines = page(self.screen, page_start, PAGE_SIZE, false).lines;
            self.start = Some(page_start);
        }
        let (raw, is_wrapped) = self.lines.get(row.checked_sub(self.start?)?)?;
        if raw.len() > MAX_ROW_BYTES {
            Some(ReadLine {
                joined: REDACTED,
                displayed_bytes: REDACTED.len(),
                is_wrapped: *is_wrapped,
            })
        } else {
            Some(ReadLine {
                joined: raw.as_str(),
                displayed_bytes: raw.trim_end().len(),
                is_wrapped: *is_wrapped,
            })
        }
    }
}

struct RowSegment {
    row: usize,
    byte_start: usize,
    byte_end: usize,
    displayed_bytes: usize,
}

enum Matcher {
    Exact(String),
    Regex(Regex),
}

fn build_bounded_regex(pattern: &str, case_sensitive: bool) -> Result<Regex, regex::Error> {
    RegexBuilder::new(pattern)
        .case_insensitive(!case_sensitive)
        .size_limit(REGEX_SIZE_LIMIT)
        .dfa_size_limit(REGEX_DFA_SIZE_LIMIT)
        .build()
}

fn cap_prepared_segments(
    segments: Vec<RowSegment>,
    safe: &str,
    original: &str,
    start_row: usize,
) -> (String, Vec<RowSegment>, bool) {
    let (prefix, _, truncated) = prefix_by_utf16(safe, MAX_SEARCH_LINE_CHARS);
    let text = prefix.to_string();
    if safe != original {
        let len = text.len();
        return (
            text,
            vec![RowSegment {
                row: start_row,
                byte_start: 0,
                byte_end: len,
                displayed_bytes: len,
            }],
            truncated,
        );
    }
    if !truncated {
        return (text, segments, false);
    }
    let max_bytes = text.len();
    let mut capped = Vec::new();
    for seg in segments {
        if seg.byte_start >= max_bytes {
            break;
        }
        if seg.byte_end <= max_bytes {
            capped.push(seg);
        } else {
            let keep = max_bytes - seg.byte_start;
            capped.push(RowSegment {
                row: seg.row,
                byte_start: seg.byte_start,
                byte_end: max_bytes,
                displayed_bytes: seg.displayed_bytes.min(keep),
            });
            break;
        }
    }
    (text, capped, true)
}

fn spans_for_range(
    segments: &[RowSegment],
    start_byte: usize,
    end_byte: usize,
) -> Vec<BufferMatchSpan> {
    let mut spans = Vec::new();
    for seg in segments {
        if seg.byte_end <= start_byte {
            continue;
        }
        if seg.byte_start >= end_byte {
            break;
        }
        let start = start_byte
            .saturating_sub(seg.byte_start)
            .min(seg.displayed_bytes);
        let end = (end_byte.min(seg.byte_end) - seg.byte_start).min(seg.displayed_bytes);
        if end > start {
            spans.push(BufferMatchSpan {
                row: seg.row,
                start,
                end,
            });
        }
    }
    spans
}

// Search always runs on redacted logical lines so secrets masked by render() can never be
// matched or inferred through match counts or scroll positions.
fn find_matches(
    screen: &TerminalScreen,
    query: &str,
    case_sensitive: bool,
    is_regex: bool,
) -> SearchOutcome {
    if query.is_empty() {
        return SearchOutcome::empty(false, None);
    }
    let matcher = if is_regex {
        match build_bounded_regex(query, case_sensitive) {
            Ok(re) => Matcher::Regex(re),
            Err(regex::Error::CompiledTooBig(_)) => {
                return SearchOutcome::empty(false, Some(TruncatedReason::Timeout));
            }
            Err(_) => return SearchOutcome::empty(true, None),
        }
    } else if case_sensitive {
        Matcher::Exact(query.to_string())
    } else {
        match build_bounded_regex(&regex::escape(query), false) {
            Ok(re) => Matcher::Regex(re),
            Err(_) => return SearchOutcome::empty(false, Some(TruncatedReason::Timeout)),
        }
    };

    let total_lines = screen.base().saturating_add(screen.rows());
    let mut reader = LineReader::new(screen);
    let mut matches = Vec::new();
    let deadline = Instant::now() + SEARCH_BUDGET;
    let mut regex_elapsed = Duration::ZERO;
    let redacted_needle_match = match &matcher {
        Matcher::Exact(needle) => REDACTED.contains(needle.as_str()),
        Matcher::Regex(re) => is_regex || re.is_match(REDACTED),
    };

    let (mut private_key, mut line_truncated, mut matches_truncated, mut timed_out) =
        (false, false, false, false);
    let mut prev_raw: Option<String> = None;
    let mut prev_safe = String::new();
    let mut row = 0usize;

    while row < total_lines {
        if (row & 63) == 0 && Instant::now() > deadline {
            timed_out = true;
            break;
        }
        let start_row = row;
        let mut segments = Vec::new();
        let mut original = String::new();
        let mut original_units = 0usize;
        let (mut raw_overflow, mut line_has_begin, mut line_has_end) = (false, false, false);
        let max_collect = MAX_SEARCH_LINE_CHARS + MAX_COLLECT_EXTRA;

        while row < total_lines {
            let Some(line) = reader.get(row) else {
                line_truncated = true;
                row = total_lines;
                break;
            };
            if row > start_row && !line.is_wrapped {
                break;
            }
            if original_units < max_collect {
                let (piece, used_units, cut) =
                    prefix_by_utf16(line.joined, max_collect - original_units);
                if cut {
                    raw_overflow = true;
                }
                let byte_start = original.len();
                original.push_str(piece);
                original_units += used_units;
                segments.push(RowSegment {
                    row,
                    byte_start,
                    byte_end: original.len(),
                    displayed_bytes: line.displayed_bytes.min(piece.len()),
                });
            } else {
                raw_overflow = true;
            }
            if line.joined.contains("PRIVATE KEY-----") {
                line_has_begin |= has_private_key_begin(line.joined);
                line_has_end |= has_private_key_end(line.joined);
            }
            row += 1;
        }

        if raw_overflow {
            line_truncated = true;
        }
        if !original.is_empty() && original.contains("PRIVATE KEY-----") {
            line_has_begin |= has_private_key_begin(&original);
            line_has_end |= has_private_key_end(&original);
        }
        if line_has_begin {
            private_key = true;
        }
        let in_private_key = private_key;
        if line_has_end {
            private_key = false;
        }
        if original.is_empty() {
            continue;
        }

        let safe = if in_private_key {
            if !redacted_needle_match {
                continue;
            }
            REDACTED.to_string()
        } else {
            if !is_regex {
                if original_units > MAX_SEARCH_LINE_CHARS {
                    line_truncated = true;
                }
                let raw_hit = match &matcher {
                    Matcher::Exact(needle) => original.contains(needle.as_str()),
                    Matcher::Regex(re) => re.is_match(&original),
                };
                if !redacted_needle_match && !raw_hit {
                    continue;
                }
            }
            if prev_raw.as_deref() == Some(original.as_str()) {
                prev_safe.clone()
            } else {
                let stripped = strip_password_prompt_suffix(&original);
                let masked = redact_cow(stripped.as_ref()).into_owned();
                prev_raw = Some(original.clone());
                prev_safe = masked.clone();
                masked
            }
        };

        let (prepared_text, prepared_segments, cap_truncated) =
            cap_prepared_segments(segments, &safe, &original, start_row);
        if cap_truncated {
            line_truncated = true;
        }
        if prepared_text.is_empty() {
            continue;
        }

        let started = is_regex.then(Instant::now);
        let mut record_hit = |start: usize, end: usize| -> bool {
            if matches.len() >= MAX_SEARCH_MATCHES {
                matches_truncated = true;
                return false;
            }
            let spans = spans_for_range(&prepared_segments, start, end);
            if let Some((line, col)) = spans.first().map(|f| (f.row, f.start)) {
                matches.push(BufferMatch { line, col, spans });
            }
            true
        };
        match &matcher {
            Matcher::Exact(needle) => {
                for (start, matched) in prepared_text.match_indices(needle.as_str()) {
                    if !record_hit(start, start + matched.len()) {
                        break;
                    }
                }
            }
            Matcher::Regex(re) => {
                for m in re.find_iter(&prepared_text) {
                    if m.start() != m.end() && !record_hit(m.start(), m.end()) {
                        break;
                    }
                }
            }
        }
        if let Some(t0) = started {
            regex_elapsed += t0.elapsed();
            if regex_elapsed > REGEX_BUDGET {
                timed_out = true;
                break;
            }
        }
        if matches_truncated {
            break;
        }
    }

    let reason = if timed_out {
        Some(TruncatedReason::Timeout)
    } else if matches_truncated {
        Some(TruncatedReason::Matches)
    } else if line_truncated {
        Some(TruncatedReason::Line)
    } else {
        None
    };
    SearchOutcome {
        matches,
        invalid_regex: false,
        truncated: reason.is_some(),
        truncated_reason: reason,
    }
}

fn pick_viewport_match(view_top: usize, rows: usize, matches: &[BufferMatch]) -> usize {
    let view_bottom = view_top.saturating_add(rows);
    for (i, m) in matches.iter().enumerate().rev() {
        if m.line >= view_top && m.line < view_bottom {
            return i;
        }
    }
    matches.len() - 1
}

fn preserve_match_index(
    view_top: usize,
    rows: usize,
    matches: &[BufferMatch],
    anchor: Option<MatchAnchor>,
) -> usize {
    let Some(anchor) = anchor else {
        return pick_viewport_match(view_top, rows, matches);
    };
    if let Some(exact) = matches
        .iter()
        .position(|m| m.line == anchor.line && m.col == anchor.col)
    {
        return exact;
    }
    matches
        .iter()
        .enumerate()
        .filter(|(_, m)| m.line == anchor.line)
        .min_by_key(|(_, m)| m.col.abs_diff(anchor.col))
        .map(|(i, _)| i)
        .unwrap_or_else(|| anchor.index.min(matches.len() - 1))
}

fn project_search(
    screen: &TerminalScreen,
    top: usize,
    lines: &[String],
    search: &mut TabSearch,
) -> SearchFrame {
    if search.dirty {
        let anchor = search.current.and_then(|idx| {
            search.matches.get(idx).map(|m| MatchAnchor {
                line: m.line,
                col: m.col,
                index: idx,
            })
        });
        let outcome = find_matches(screen, &search.query, search.case_sensitive, search.regex);
        search.matches = outcome.matches;
        search.invalid_regex = outcome.invalid_regex;
        search.truncated = outcome.truncated;
        search.truncated_reason = outcome.truncated_reason;
        search.current = if search.invalid_regex || search.matches.is_empty() {
            None
        } else {
            Some(preserve_match_index(
                top,
                screen.rows(),
                &search.matches,
                anchor,
            ))
        };
        search.dirty = false;
    }

    let bottom = top.saturating_add(lines.len());
    let mut highlights = Vec::new();
    let push_match = |highlights: &mut Vec<_>, m: &BufferMatch, active: bool| {
        for span in &m.spans {
            if span.row < top || span.row >= bottom {
                continue;
            }
            let y = span.row - top;
            let start = clamp_char_boundary(&lines[y], span.start);
            let end = clamp_char_boundary(&lines[y], span.end);
            if end > start && highlights.len() < MAX_SEARCH_HIGHLIGHTS {
                highlights.push((y, start, end, active));
            }
        }
    };

    if let Some(active_idx) = search.current
        && let Some(active) = search.matches.get(active_idx)
    {
        push_match(&mut highlights, active, true);
    }
    for (i, m) in search.matches.iter().enumerate() {
        if highlights.len() >= MAX_SEARCH_HIGHLIGHTS {
            break;
        }
        if Some(i) != search.current {
            push_match(&mut highlights, m, false);
        }
    }
    highlights.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.3.cmp(&b.3)));

    SearchFrame {
        total: search.matches.len(),
        current: search.current.map_or(0, |idx| idx + 1),
        invalid_regex: search.invalid_regex,
        truncated: search.truncated,
        truncated_reason: search.truncated_reason,
        highlights,
    }
}

fn utf16_len(text: &str) -> usize {
    if text.is_ascii() {
        text.len()
    } else {
        text.chars().map(char::len_utf16).sum()
    }
}

fn prefix_by_utf16(text: &str, max_units: usize) -> (&str, usize, bool) {
    let mut units = 0usize;
    for (idx, ch) in text.char_indices() {
        let w = ch.len_utf16();
        if units + w > max_units {
            return (&text[..idx], units, true);
        }
        units += w;
    }
    (text, units, false)
}

fn clamp_char_boundary(text: &str, byte_idx: usize) -> usize {
    let mut idx = byte_idx.min(text.len());
    while idx > 0 && !text.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

// ---------------------------------------------------------------------------
// Password prompt stripping and secret redaction matching TS terminal helpers
// ---------------------------------------------------------------------------

struct RedactPatterns {
    private_key: Regex,
    private_key_begin: Regex,
    private_key_end: Regex,
    password_prompt: Regex,
    bearer: Regex,
    bearer_prefix: Regex,
    auth_header: Regex,
    cookie_header: Regex,
    api_key: Regex,
    github_token: Regex,
    aws_key: Regex,
    jwt: Regex,
    url_password: Regex,
    named_secret: Regex,
    non_secret_suffix: Regex,
    bounded_auth: Regex,
    bounded_session: Regex,
    bounded_pass: Regex,
}

fn patterns() -> &'static RedactPatterns {
    static PATTERNS: OnceLock<RedactPatterns> = OnceLock::new();
    PATTERNS.get_or_init(|| RedactPatterns {
        private_key: Regex::new(
            r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?(?:-----END [A-Z0-9 ]*PRIVATE KEY-----|$)",
        )
        .expect("private_key regex"),
        private_key_begin: Regex::new(r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----")
            .expect("private_key_begin regex"),
        private_key_end: Regex::new(r"-----END [A-Z0-9 ]*PRIVATE KEY-----")
            .expect("private_key_end regex"),
        password_prompt: Regex::new(
            r#"^([^"\n]{0,120}?(?:(?-u:\b)(?i:password|passphrase|pass phrase|passcode)(?-u:\b)|密码|口令)[^:"\n]{0,80}[:：])[ \t]*\S.*$"#,
        )
        .expect("password_prompt regex"),
        bearer: Regex::new(r"(?-u:\b)(Bearer|Basic)\s+[A-Za-z0-9._~+/=-]{8,}")
            .expect("bearer regex"),
        bearer_prefix: Regex::new(r"(?is)^(Bearer|Basic)(\s+)(.+)$")
            .expect("bearer_prefix regex"),
        auth_header: Regex::new(
            r#"(?i)(?-u:\b)(?:proxy[_ -]?)?authorization(?-u:\b)(\\"|["'])?\s*[:=]\s*"#,
        )
        .expect("auth_header regex"),
        cookie_header: Regex::new(
            r#"(?i)(?:set[_ -]?cookie|cookies?)(?-u:\b)(\\"|["'])?\s*([:=])\s*"#,
        )
        .expect("cookie_header regex"),
        api_key: Regex::new(r"(?-u:\b)sk-[A-Za-z0-9_-]{16,}").expect("api_key regex"),
        github_token: Regex::new(
            r"(?-u:\b)(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})",
        )
        .expect("github_token regex"),
        aws_key: Regex::new(r"(?-u:\b)(?:AKIA|ASIA)[0-9A-Z]{16}(?-u:\b)")
            .expect("aws_key regex"),
        jwt: Regex::new(r"(?-u:\b)eyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}")
            .expect("jwt regex"),
        url_password: Regex::new(
            r#"(?i)(?-u:\b)([a-z][a-z0-9+.-]{0,31}://[^\s:/@"']+:)[^\s@/"']+@"#,
        )
        .expect("url_password regex"),
        named_secret: Regex::new(
            r"(?i)(?:api[_ -]?key|secret|token|passw(?:or)?d|pwd|pass[_ -]?(?:phrase|code)|credential|(?:private|access|session|signing|(?:en|de)cryption|master|ssh)[_ -]?key|cookie|bearer|auth[_ -]?(?:key|header))",
        )
        .expect("named_secret regex"),
        non_secret_suffix: Regex::new(
            r"(?i)^[_.-]?(?:(?:file[_.-]?)?paths?|files?|file[_.-]?names?|dirs?|directory|folders?|locations?|fingerprints?)$",
        )
        .expect("non_secret_suffix regex"),
        bounded_auth: Regex::new(
            r#"(?i)(\\"|["'])?(?:(?:x(?:-[A-Za-z0-9_]+)*|proxy|basic|http|api|client|user|custom)([_ -]))?auth(\\"|["'])?(\s*)([:=])(\s*)"#,
        )
        .expect("bounded_auth regex"),
        bounded_session: Regex::new(
            r#"(?i)(\\"|["'])?(?:(?:x(?:-[A-Za-z0-9_]+)*|user|auth|web|app|http)([_ -]))?session(\\"|["'])?(\s*)([:=])(\s*)"#,
        )
        .expect("bounded_session regex"),
        bounded_pass: Regex::new(r#"(?i)(\\"|["'])?()pass(\\"|["'])?(\s*)([:=])(\s*)"#)
            .expect("bounded_pass regex"),
    })
}

fn has_private_key_begin(text: &str) -> bool {
    text.contains("PRIVATE KEY-----") && patterns().private_key_begin.is_match(text)
}

fn has_private_key_end(text: &str) -> bool {
    text.contains("PRIVATE KEY-----") && patterns().private_key_end.is_match(text)
}

fn strip_password_prompt_suffix(line: &str) -> Cow<'_, str> {
    if !line.contains(':') && !line.contains('\u{ff1a}') {
        return Cow::Borrowed(line);
    }
    let trimmed = line.trim_start();
    if trimmed.starts_with('{') || trimmed.starts_with('"') {
        return Cow::Borrowed(line);
    }
    if let Some(caps) = patterns().password_prompt.captures(line)
        && let Some(prefix) = caps.get(1)
    {
        return Cow::Borrowed(prefix.as_str().trim_end());
    }
    Cow::Borrowed(line)
}

fn redact_cow(text: &str) -> Cow<'_, str> {
    let p = patterns();
    let mut out = Cow::Borrowed(text);
    if out.contains("PRIVATE KEY-----") {
        apply_cow(&mut out, |s| p.private_key.replace_all(s, REDACTED));
    }
    if out.contains("Bearer") || out.contains("Basic") {
        apply_cow(&mut out, |s| p.bearer.replace_all(s, "$1 <redacted>"));
    }
    if contains_ascii_ci(&out, b"authorization") {
        apply_cow(&mut out, |s| {
            redact_key_values(s, &p.auth_header, UnquotedMode::Auth, true)
        });
    }
    if contains_ascii_ci(&out, b"cookie") {
        apply_cow(&mut out, |s| redact_cookie_values(s, &p.cookie_header));
    }
    if out.contains("sk-") {
        apply_cow(&mut out, |s| p.api_key.replace_all(s, REDACTED));
    }
    if out.contains("gh") || out.contains("github_pat_") {
        apply_cow(&mut out, |s| p.github_token.replace_all(s, REDACTED));
    }
    if out.contains("AKIA") || out.contains("ASIA") {
        apply_cow(&mut out, |s| p.aws_key.replace_all(s, REDACTED));
    }
    if out.contains(".eyJ") {
        apply_cow(&mut out, |s| redact_jwt(s, &p.jwt));
    }
    if out.contains("://") && out.contains('@') {
        apply_cow(&mut out, |s| {
            p.url_password.replace_all(s, "${1}<redacted>@")
        });
    }
    if out.contains(':') || out.contains('=') {
        apply_cow(&mut out, |s| redact_named_secret_values(s, p));
        if contains_ascii_ci(&out, b"auth") {
            apply_cow(&mut out, |s| {
                redact_bounded_key(s, &p.bounded_auth, UnquotedMode::Auth, true)
            });
        }
        if contains_ascii_ci(&out, b"session") {
            apply_cow(&mut out, |s| {
                redact_bounded_key(s, &p.bounded_session, UnquotedMode::Secret, false)
            });
        }
        if contains_ascii_ci(&out, b"pass") {
            apply_cow(&mut out, |s| {
                redact_bounded_key(s, &p.bounded_pass, UnquotedMode::Secret, false)
            });
        }
    }
    out
}

fn apply_cow<'a, F>(target: &mut Cow<'a, str>, f: F)
where
    F: for<'b> FnOnce(&'b str) -> Cow<'b, str>,
{
    if let Cow::Owned(updated) = f(target.as_ref()) {
        *target = Cow::Owned(updated);
    }
}

fn contains_ascii_ci(haystack: &str, needle_lower: &[u8]) -> bool {
    haystack
        .as_bytes()
        .windows(needle_lower.len())
        .any(|w| w.eq_ignore_ascii_case(needle_lower))
}

fn redact_jwt<'a>(text: &'a str, re: &Regex) -> Cow<'a, str> {
    let mut out = String::new();
    let mut cursor = 0usize;
    for m in re.find_iter(text) {
        // Match JS cap of 2048 chars after `eyJ` in the first JWT segment.
        if m.as_str().find('.').is_some_and(|dot| dot <= 2051) {
            out.push_str(&text[cursor..m.start()]);
            out.push_str(REDACTED);
            cursor = m.end();
        }
    }
    if cursor == 0 {
        return Cow::Borrowed(text);
    }
    out.push_str(&text[cursor..]);
    Cow::Owned(out)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UnquotedMode {
    Secret,
    Auth,
    CookieHeader,
}

struct ScannedValue<'a> {
    open: &'static str,
    inner: &'a str,
    close: &'static str,
    end: usize,
}

fn is_ascii_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

fn is_key_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
}

fn next_char_len(text: &str, idx: usize) -> usize {
    text.get(idx..)
        .and_then(|s| s.chars().next())
        .map_or(0, char::len_utf8)
}

fn is_closing_delim(text: &str, mut idx: usize) -> bool {
    let bytes = text.as_bytes();
    while idx < bytes.len() && is_ascii_ws(bytes[idx]) {
        idx += 1;
    }
    idx >= bytes.len() || matches!(bytes[idx], b',' | b'}' | b']')
}

fn scan_value(
    text: &str,
    start: usize,
    key_quoted: bool,
    mode: UnquotedMode,
) -> Option<ScannedValue<'_>> {
    let bytes = text.as_bytes();
    if start >= bytes.len() {
        return None;
    }
    if text[start..].starts_with("\\\"") {
        if !key_quoted && is_closing_delim(text, start + 2) {
            return None;
        }
        let mut i = start + 2;
        while i < bytes.len() {
            match bytes[i] {
                b'\r' | b'\n' | b'"' => break,
                b'\\' => match bytes.get(i + 1).copied() {
                    Some(b'"') => {
                        return Some(ScannedValue {
                            open: "\\\"",
                            inner: &text[start + 2..i],
                            close: "\\\"",
                            end: i + 2,
                        });
                    }
                    Some(b'\\') => match bytes.get(i + 2).copied() {
                        Some(b'"') => break,
                        Some(b'\\') if matches!(bytes.get(i + 3), Some(b'"' | b'\\')) => i += 4,
                        Some(b) if !matches!(b, b'\\' | b'\r' | b'\n') => {
                            i += 2 + next_char_len(text, i + 2);
                        }
                        _ => i += 2,
                    },
                    Some(b) if !matches!(b, b'\r' | b'\n') => i += 1 + next_char_len(text, i + 1),
                    _ => break,
                },
                _ => i += next_char_len(text, i),
            }
        }
        return Some(ScannedValue {
            open: "\\\"",
            inner: &text[start + 2..i],
            close: "",
            end: i,
        });
    }
    if matches!(bytes[start], b'"' | b'\'') {
        let q = bytes[start];
        let open = if q == b'"' { "\"" } else { "'" };
        if !key_quoted && is_closing_delim(text, start + 1) {
            return None;
        }
        let mut i = start + 1;
        let mut first_dq = None;
        while i < bytes.len() {
            match bytes[i] {
                b'\r' | b'\n' => break,
                b'\\' => match bytes.get(i + 1).copied() {
                    Some(b) if !matches!(b, b'\r' | b'\n') => i += 1 + next_char_len(text, i + 1),
                    _ => break,
                },
                b if b == q => {
                    return Some(ScannedValue {
                        open,
                        inner: &text[start + 1..i],
                        close: open,
                        end: i + 1,
                    });
                }
                b'"' if q == b'\'' => {
                    first_dq.get_or_insert(i);
                    i += 1;
                }
                _ => i += next_char_len(text, i),
            }
        }
        let end = first_dq.unwrap_or(i);
        return Some(ScannedValue {
            open,
            inner: &text[start + 1..end],
            close: "",
            end,
        });
    }

    let mut i = start;
    match mode {
        UnquotedMode::CookieHeader => {
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    if matches!(bytes.get(i + 1), Some(b'\\' | b'"' | b'\'')) {
                        break;
                    }
                    i += 1;
                } else if matches!(
                    bytes[i],
                    b'\r' | b'\n' | b'"' | b'\'' | b'{' | b'}' | b'[' | b']'
                ) {
                    break;
                } else {
                    i += next_char_len(text, i);
                }
            }
        }
        UnquotedMode::Secret | UnquotedMode::Auth => {
            for (rel, ch) in text[start..].char_indices() {
                let stop = ch.is_whitespace()
                    || matches!(ch, '"' | '\'' | ',' | ';' | '{' | '}' | '[' | ']')
                    || (mode == UnquotedMode::Secret && ch == '&');
                if stop {
                    i = start + rel;
                    break;
                }
                i = start + rel + ch.len_utf8();
            }
        }
    }
    (i > start).then_some(ScannedValue {
        open: "",
        inner: &text[start..i],
        close: "",
        end: i,
    })
}

fn is_unsigned_number(s: &str) -> bool {
    let bytes = s.as_bytes();
    let i = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    i > 0
        && (i == bytes.len()
            || (bytes[i] == b'.'
                && i + 1 < bytes.len()
                && bytes[i + 1..].iter().all(u8::is_ascii_digit)))
}

fn is_plain_value(inner: &str, mask_numbers: bool) -> bool {
    inner.is_empty()
        || inner.eq_ignore_ascii_case("true")
        || inner.eq_ignore_ascii_case("false")
        || inner.eq_ignore_ascii_case("null")
        || inner.eq_ignore_ascii_case("undefined")
        || inner.eq_ignore_ascii_case("none")
        || inner.eq_ignore_ascii_case(REDACTED)
        || inner.bytes().all(|b| b == b'*')
        || (!mask_numbers && is_unsigned_number(inner))
}

fn format_redacted_value(
    scanned: &ScannedValue<'_>,
    preserve_bearer_scheme: bool,
    mask_numbers: bool,
) -> Option<String> {
    if scanned.inner.is_empty() {
        return None;
    }
    if preserve_bearer_scheme {
        if scanned.open.is_empty() {
            let inner_bytes = scanned.inner.as_bytes();
            let starts_scheme = [b"bearer".as_slice(), b"basic".as_slice()]
                .iter()
                .any(|scheme| {
                    inner_bytes
                        .get(..scheme.len())
                        .is_some_and(|head| head.eq_ignore_ascii_case(scheme))
                        && inner_bytes
                            .get(scheme.len())
                            .is_none_or(|b| !(b.is_ascii_alphanumeric() || *b == b'_'))
                });
            return (!starts_scheme && !is_plain_value(scanned.inner, mask_numbers))
                .then(|| REDACTED.to_string());
        }
        if let Some(caps) = patterns().bearer_prefix.captures(scanned.inner) {
            return Some(format!("{}{}{REDACTED}", &caps[1], &caps[2]));
        }
    }
    (!is_plain_value(scanned.inner, mask_numbers)).then(|| REDACTED.to_string())
}

fn match_json_primitive(text: &str, start: usize) -> Option<&str> {
    let rem = &text[start..];
    let len = if rem.starts_with("true") || rem.starts_with("null") {
        4
    } else if rem.starts_with("false") {
        5
    } else if rem.starts_with("undefined") {
        9
    } else {
        let b = rem.as_bytes();
        let mut i = usize::from(b.first() == Some(&b'-'));
        let digits_start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == digits_start {
            return None;
        }
        if b.get(i) == Some(&b'.') {
            let f = b[i + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
            if f == 0 {
                return None;
            }
            i += 1 + f;
        }
        if matches!(b.get(i), Some(b'e' | b'E')) {
            let mut j = i + 1;
            if matches!(b.get(j), Some(b'+' | b'-')) {
                j += 1;
            }
            let e = b[j..].iter().take_while(|c| c.is_ascii_digit()).count();
            if e == 0 {
                return None;
            }
            i = j + e;
        }
        i
    };
    let rest = &rem.as_bytes()[len..];
    let ok = rest.is_empty()
        || is_ascii_ws(rest[0])
        || matches!(rest[0], b',' | b']')
        || (rest[0] == b'\\' && matches!(rest.get(1), Some(b'n' | b'r' | b't')));
    ok.then_some(&rem[..len])
}

struct ArrayRedaction {
    replacement: String,
    end: usize,
    changed: bool,
    closed: bool,
}

fn redact_array(
    text: &str,
    start: usize,
    escaped: bool,
    preserve_bearer_scheme: bool,
    depth: usize,
    mask_numbers: bool,
) -> Option<ArrayRedaction> {
    let bytes = text.as_bytes();
    if bytes.get(start) != Some(&b'[') || depth >= MAX_ARRAY_DEPTH {
        return None;
    }
    let mut i = start + 1;
    let mut out = String::from("[");
    let mut changed = false;
    let skip_ws = |i: &mut usize, out: &mut String| {
        let s = *i;
        while *i < bytes.len() {
            if matches!(bytes[*i], b' ' | b'\t' | b'\r' | b'\n') {
                *i += 1;
            } else if escaped
                && bytes[*i] == b'\\'
                && matches!(bytes.get(*i + 1), Some(b'n' | b'r' | b't'))
            {
                *i += 2;
            } else {
                break;
            }
        }
        if *i > s {
            out.push_str(&text[s..*i]);
        }
    };

    skip_ws(&mut i, &mut out);
    if bytes.get(i) == Some(&b']') {
        return Some(ArrayRedaction {
            replacement: String::new(),
            end: i + 1,
            changed: false,
            closed: true,
        });
    }
    let mut closed = false;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            let Some(nested) = redact_array(
                text,
                i,
                escaped,
                preserve_bearer_scheme,
                depth + 1,
                mask_numbers,
            ) else {
                break;
            };
            if nested.changed {
                out.push_str(&nested.replacement);
                changed = true;
            } else {
                out.push_str(&text[i..nested.end]);
            }
            i = nested.end;
            if !nested.closed {
                break;
            }
        } else if text[i..].starts_with("\\\"") || matches!(bytes[i], b'"' | b'\'') {
            let Some(scanned) = scan_value(text, i, true, UnquotedMode::Secret) else {
                break;
            };
            if let Some(masked) =
                format_redacted_value(&scanned, preserve_bearer_scheme, mask_numbers)
                && masked != scanned.inner
            {
                out.push_str(scanned.open);
                out.push_str(&masked);
                out.push_str(scanned.close);
                changed = true;
            } else {
                out.push_str(&text[i..scanned.end]);
            }
            i = scanned.end;
            if scanned.close.is_empty() {
                break;
            }
        } else {
            let Some(prim) = match_json_primitive(text, i) else {
                break;
            };
            if mask_numbers && is_unsigned_number(prim.strip_prefix('-').unwrap_or(prim)) {
                let q = if escaped { "\\\"" } else { "\"" };
                out.push_str(q);
                out.push_str(REDACTED);
                out.push_str(q);
                changed = true;
            } else {
                out.push_str(prim);
            }
            i += prim.len();
        }
        skip_ws(&mut i, &mut out);
        match bytes.get(i).copied() {
            Some(b',') => {
                out.push(',');
                i += 1;
                skip_ws(&mut i, &mut out);
                if bytes.get(i) == Some(&b']') {
                    out.push(']');
                    i += 1;
                    closed = true;
                    break;
                }
            }
            Some(b']') => {
                out.push(']');
                i += 1;
                closed = true;
                break;
            }
            _ => break,
        }
    }
    Some(ArrayRedaction {
        replacement: if changed { out } else { String::new() },
        end: i,
        changed,
        closed,
    })
}

fn apply_key_redaction(
    text: &str,
    key_end: usize,
    closing_quote: Option<&str>,
    mode: UnquotedMode,
    preserve_bearer_scheme: bool,
    mask_numbers: bool,
) -> Option<(Option<String>, usize)> {
    if text.as_bytes().get(key_end) == Some(&b'[') {
        let Some(arr) = redact_array(
            text,
            key_end,
            closing_quote == Some("\\\""),
            preserve_bearer_scheme,
            0,
            mask_numbers,
        ) else {
            return Some((None, key_end + 1));
        };
        return Some((arr.changed.then_some(arr.replacement), arr.end));
    }
    let scanned = scan_value(text, key_end, closing_quote.is_some(), mode)?;
    let Some(masked) = format_redacted_value(&scanned, preserve_bearer_scheme, mask_numbers) else {
        return Some((None, scanned.end));
    };
    if masked == scanned.inner {
        return Some((None, scanned.end));
    }
    if mask_numbers
        && scanned.open.is_empty()
        && let Some(q) = closing_quote
    {
        return Some((Some(format!("{q}{masked}{q}")), scanned.end));
    }
    Some((
        Some(format!("{}{masked}{}", scanned.open, scanned.close)),
        scanned.end,
    ))
}

fn redact_key_values<'a>(
    text: &'a str,
    re: &Regex,
    mode: UnquotedMode,
    preserve_bearer_scheme: bool,
) -> Cow<'a, str> {
    let mut out = String::new();
    let (mut cursor, mut pos) = (0usize, 0usize);
    while pos < text.len() {
        let Some(caps) = re.captures_at(text, pos) else {
            break;
        };
        let key_end = caps.get(0).expect("match 0").end();
        let quote = caps.get(1).map(|m| m.as_str());
        if let Some((rep, end)) =
            apply_key_redaction(text, key_end, quote, mode, preserve_bearer_scheme, false)
        {
            if let Some(r) = rep {
                out.push_str(&text[cursor..key_end]);
                out.push_str(&r);
                cursor = end;
            }
            pos = end.max(key_end);
        } else {
            pos = key_end;
        }
    }
    if cursor == 0 {
        return Cow::Borrowed(text);
    }
    out.push_str(&text[cursor..]);
    Cow::Owned(out)
}

fn redact_cookie_values<'a>(text: &'a str, re: &Regex) -> Cow<'a, str> {
    let mut out = String::new();
    let (mut cursor, mut pos) = (0usize, 0usize);
    while pos < text.len() {
        let Some(caps) = re.captures_at(text, pos) else {
            break;
        };
        let key_end = caps.get(0).expect("match 0").end();
        let quote = caps.get(1).map(|m| m.as_str());
        let sep = caps.get(2).expect("sep").as_str();
        if text.as_bytes().get(key_end) == Some(&b'[') {
            if let Some(arr) = redact_array(text, key_end, quote == Some("\\\""), false, 0, false) {
                if arr.changed {
                    out.push_str(&text[cursor..key_end]);
                    out.push_str(&arr.replacement);
                    cursor = arr.end;
                }
                pos = arr.end.max(key_end);
            } else {
                pos = key_end + 1;
            }
            continue;
        }
        if quote.is_none()
            && text[key_end..].starts_with(REDACTED)
            && text
                .as_bytes()
                .get(key_end + REDACTED.len())
                .is_none_or(|b| {
                    is_ascii_ws(*b) || matches!(b, b',' | b';' | b')' | b'}' | b']' | b'"' | b'\'')
                })
        {
            pos = key_end + REDACTED.len();
            continue;
        }
        let mode = if sep == ":" {
            UnquotedMode::CookieHeader
        } else {
            UnquotedMode::Secret
        };
        if let Some(scanned) = scan_value(text, key_end, quote.is_some(), mode) {
            if !scanned.inner.is_empty() && !is_plain_value(scanned.inner, false) {
                out.push_str(&text[cursor..key_end]);
                out.push_str(scanned.open);
                out.push_str(REDACTED);
                out.push_str(scanned.close);
                cursor = scanned.end;
            }
            pos = scanned.end.max(key_end);
        } else {
            pos = key_end;
        }
    }
    if cursor == 0 {
        return Cow::Borrowed(text);
    }
    out.push_str(&text[cursor..]);
    Cow::Owned(out)
}

fn is_word_or_camel_boundary(bytes: &[u8], idx: usize) -> bool {
    if idx == 0 {
        return true;
    }
    let prev = bytes[idx - 1];
    if !prev.is_ascii_alphabetic() {
        return true;
    }
    let first_upper = bytes[idx].is_ascii_uppercase();
    (prev.is_ascii_lowercase() && first_upper)
        || (prev.is_ascii_uppercase()
            && first_upper
            && bytes.get(idx + 1).is_some_and(u8::is_ascii_lowercase))
}

fn redact_named_secret_values<'a>(text: &'a str, p: &RedactPatterns) -> Cow<'a, str> {
    let bytes = text.as_bytes();
    let mut out = String::new();
    let (mut cursor, mut pos) = (0usize, 0usize);
    while pos < bytes.len() {
        let Some(m) = p.named_secret.find_at(text, pos) else {
            break;
        };
        let matched = m.as_str();
        if matched.len() >= 7
            && matched.as_bytes()[..7].eq_ignore_ascii_case(b"signing")
            && !is_word_or_camel_boundary(bytes, m.start())
        {
            pos = m.end();
            continue;
        }
        let mut i = m.end();
        while i < bytes.len() && is_key_byte(bytes[i]) {
            i += 1;
        }
        let ident_end = i;
        let closing_quote = if text[i..].starts_with("\\\"") {
            i += 2;
            Some("\\\"")
        } else if bytes.get(i) == Some(&b'"') {
            i += 1;
            Some("\"")
        } else if bytes.get(i) == Some(&b'\'') {
            i += 1;
            Some("'")
        } else {
            None
        };
        while i < bytes.len() && is_ascii_ws(bytes[i]) {
            i += 1;
        }
        if !matches!(bytes.get(i), Some(b':' | b'=')) {
            pos = if i - ident_end > 1 {
                i
            } else {
                m.end().max(ident_end.saturating_sub(10))
            };
            continue;
        }
        i += 1;
        while i < bytes.len() && is_ascii_ws(bytes[i]) {
            i += 1;
        }
        let key_end = i;
        let suffix = &text[m.end()..ident_end];
        if !suffix.is_empty() && suffix.len() <= 20 && p.non_secret_suffix.is_match(suffix) {
            pos = key_end;
            continue;
        }
        let matched_bytes = matched.as_bytes();
        let mask_numbers = suffix.is_empty()
            && matched_bytes.len() >= 8
            && matched_bytes[..4].eq_ignore_ascii_case(b"pass")
            && (matched_bytes[matched_bytes.len() - 4..].eq_ignore_ascii_case(b"code")
                || (matched_bytes.len() >= 10
                    && matched_bytes[matched_bytes.len() - 6..].eq_ignore_ascii_case(b"phrase")));
        if let Some((rep, end)) = apply_key_redaction(
            text,
            key_end,
            closing_quote,
            UnquotedMode::Secret,
            false,
            mask_numbers,
        ) {
            if let Some(r) = rep {
                out.push_str(&text[cursor..key_end]);
                out.push_str(&r);
                cursor = end;
            }
            pos = end.max(key_end);
        } else {
            pos = key_end;
        }
    }
    if cursor == 0 {
        return Cow::Borrowed(text);
    }
    out.push_str(&text[cursor..]);
    Cow::Owned(out)
}

fn is_line_start_with_ws(bytes: &[u8], mut idx: usize) -> bool {
    while idx > 0 && matches!(bytes[idx - 1], b' ' | b'\t') {
        idx -= 1;
    }
    idx == 0 || matches!(bytes[idx - 1], b'\n' | b'\r')
}

fn redact_bounded_key<'a>(
    text: &'a str,
    re: &Regex,
    mode: UnquotedMode,
    preserve_bearer_scheme: bool,
) -> Cow<'a, str> {
    let bytes = text.as_bytes();
    let mut out = String::new();
    let (mut cursor, mut pos) = (0usize, 0usize);
    while pos < bytes.len() {
        let Some(caps) = re.captures_at(text, pos) else {
            break;
        };
        let whole = caps.get(0).expect("match 0");
        let open_q = caps.get(1).map(|m| m.as_str());
        let prefix_sep = caps.get(2).map(|m| m.as_str());
        let close_q = caps.get(3).map(|m| m.as_str());
        let ws_before = caps.get(4).expect("ws_before").as_str();
        let sep = caps.get(5).expect("sep").as_str();
        let ws_after = caps.get(6).expect("ws_after");

        let valid = if let Some(oq) = open_q {
            close_q == Some(oq)
        } else {
            let before_ok = whole.start() == 0
                || !(bytes[whole.start() - 1].is_ascii_alphanumeric()
                    || matches!(bytes[whole.start() - 1], b'_' | b'.' | b'/' | b'-'));
            let ws_ok = ws_before.bytes().all(|b| matches!(b, b' ' | b'\t'));
            let sep_ok = sep == "=" || is_line_start_with_ws(bytes, whole.start());
            close_q.is_none() && prefix_sep != Some(" ") && before_ok && ws_ok && sep_ok
        };
        if !valid {
            pos = whole.start() + next_char_len(text, whole.start()).max(1);
            continue;
        }
        let key_end = if open_q.is_some() {
            whole.end()
        } else {
            ws_after.start()
                + ws_after
                    .as_str()
                    .bytes()
                    .take_while(|b| matches!(b, b' ' | b'\t'))
                    .count()
        };
        if let Some((rep, end)) =
            apply_key_redaction(text, key_end, open_q, mode, preserve_bearer_scheme, false)
        {
            if let Some(r) = rep {
                out.push_str(&text[cursor..key_end]);
                out.push_str(&r);
                cursor = end;
            }
            pos = end.max(key_end);
        } else {
            pos = key_end.max(whole.start() + next_char_len(text, whole.start()).max(1));
        }
    }
    if cursor == 0 {
        return Cow::Borrowed(text);
    }
    out.push_str(&text[cursor..]);
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::TerminalSize;
    use serde_json::json;

    fn make_screen(cols: u16, rows: u16, data: &str) -> TerminalScreen {
        let mut screen = TerminalScreen::new(TerminalSize::new(cols, rows), 10_000);
        screen.process_bytes(data.as_bytes());
        screen
    }

    #[test]
    fn renders_utf8_colors_runs_and_cursor_without_search() {
        let screen = make_screen(
            60,
            8,
            "\x1b[31m你好\x1b[0m\r\nprogress 1\rprogress 2\r\n\x1b[38;2;12;34;56mRGB\x1b[0m",
        );
        let mut view = View::default();
        let frame = view.render(&screen);
        assert_eq!(frame["lines"][0], "你好");
        assert_eq!(frame["lines"][1], "progress 2");
        assert_eq!(frame["lines"][2], "RGB");
        assert_eq!(frame["top"], 0);
        assert_eq!(frame["base"], 0);
        assert_eq!(frame["cursorX"], 3);
        assert_eq!(frame["cursorY"], 2);
        assert_eq!(frame["applicationCursor"], false);
        assert_eq!(frame["bracketedPaste"], false);
        assert!(frame.get("search").is_none());
        let runs = frame["runs"].as_array().expect("runs array");
        assert_eq!(runs[0], json!([0, 0, 6, 1, -1, false]));
        assert!(runs.iter().any(|r| r[3] == json!(0x0c2238 + 256)));
    }

    #[test]
    fn scroll_anchors_history_and_repins_to_bottom() {
        let mut screen = TerminalScreen::new(TerminalSize::new(24, 4), 100);
        for i in 0..20 {
            screen.process_bytes(format!("line-{i}\r\n").as_bytes());
        }
        let mut view = View::default();
        let bottom = view.render(&screen);
        let base = bottom["base"].as_u64().expect("base") as usize;
        assert!(base > 0);
        assert_eq!(bottom["top"], base);

        assert!(!view.scroll(&screen, i32::MAX));
        assert!(!view.scroll(&screen, 1));
        assert!(view.scroll(&screen, -3));
        assert!(!view.scroll(&screen, 0));
        let scrolled = view.render(&screen);
        assert_eq!(scrolled["top"], base - 3);
        assert_eq!(scrolled["cursorY"], 3 + screen.cursor().row);

        // New output grows base while keeping the scrolled viewport anchored.
        screen.process_bytes(b"extra-1\r\nextra-2\r\n");
        let after_output = view.render(&screen);
        assert_eq!(after_output["top"], base - 3);
        assert!(after_output["base"].as_u64().expect("base") as usize > base);

        // Scrolling down past base re-pins to bottom and follows subsequent output.
        assert!(view.scroll(&screen, 10_000));
        let pinned = view.render(&screen);
        assert_eq!(pinned["top"], pinned["base"]);
        screen.process_bytes(b"tail\r\n");
        let followed = view.render(&screen);
        assert_eq!(followed["top"], followed["base"]);

        // Scrolling up past 0 clamps to 0.
        assert!(view.scroll(&screen, -10_000));
        assert!(!view.scroll(&screen, -1));
        assert_eq!(view.render(&screen)["top"], 0);
    }

    #[test]
    fn redacts_private_keys_wrapped_secrets_and_password_prompts() {
        let screen = make_screen(
            48,
            10,
            "\x1b[32m-----BEGIN PRIVATE KEY-----\r\nmasked-body\r\n-----END PRIVATE KEY-----\x1b[0m\r\n\
             Enter password for alice: supersecret99\r\n\
             sshKeyPath=/tmp/id_ed25519\r\n\
             inputTokens=42\r\n\
             ok",
        );
        let mut view = View::default();
        let frame = view.render(&screen);
        let serialized = frame.to_string();
        assert!(!serialized.contains("masked-body"));
        assert!(!serialized.contains("supersecret99"));
        assert!(serialized.contains("Enter password for alice:"));
        assert!(serialized.contains("sshKeyPath=/tmp/id_ed25519"));
        assert!(serialized.contains("inputTokens=42"));
        // Redacted rows must not keep stale style runs.
        assert!(frame["runs"].as_array().expect("runs").is_empty());

        // Soft-wrapped secret across narrow columns redacts the full logical line and runs.
        let wrapped_screen = make_screen(
            16,
            4,
            "\x1b[31mtoken=secret-fragment-secret-fragment\x1b[0m\r\nok",
        );
        let mut narrow_view = View::default();
        let narrow_frame = narrow_view.render(&wrapped_screen);
        assert!(!narrow_frame.to_string().contains("secret-fragment"));
        assert_eq!(narrow_frame["lines"][0], "token=<redacted>");
        assert_eq!(narrow_frame["lines"][1], "");
        assert!(narrow_frame["runs"].as_array().expect("runs").is_empty());

        // Scroll so the viewport starts on a soft-wrapped continuation row of a secret.
        let prefix_screen = make_screen(
            16,
            3,
            "hdr\r\ntoken=alpha-beta-gamma-delta\r\nafter1\r\nafter2",
        );
        let mut wrapped_view = View::default();
        wrapped_view.scroll(&prefix_screen, -100);
        wrapped_view.scroll(&prefix_screen, 2);
        let mid = wrapped_view.render(&prefix_screen);
        assert!(!mid.to_string().contains("gamma"));
        assert_eq!(mid["lines"][0], REDACTED);
    }

    #[test]
    fn search_validates_requests_and_rejects_extra_fields() {
        let screen = make_screen(40, 6, "hello world");
        let mut view = View::default();
        let long_plain = "x".repeat(257);
        let long_regex = "x".repeat(129);
        for bad in [
            json!("not-an-object"),
            json!({ "query": 123 }),
            json!({ "action": "scroll", "query": "a" }),
            json!({ "action": "search", "terminal": "t1", "query": long_plain }),
            json!({ "action": "search", "terminal": "t1", "query": long_regex, "regex": true }),
            json!({ "action": "search", "terminal": "t1", "query": "a", "caseSensitive": "yes" }),
            json!({ "action": "search", "terminal": "t1", "query": "a", "regex": 1 }),
            json!({ "action": "search", "terminal": "t1", "query": "a", "direction": "sideways" }),
            json!({ "action": "search", "terminal": "t1", "query": "a", "extra": true }),
        ] {
            assert_eq!(view.search(&screen, &bad), Err("invalid_request"));
        }
    }

    #[test]
    fn search_steps_scrolls_highlights_and_refreshes_on_changed() {
        let mut data = String::from("needle-alpha\r\n");
        for _ in 0..20 {
            data.push_str("filler\r\n");
        }
        data.push_str("Needle-BETA\r\n");
        let mut screen = make_screen(40, 5, &data);
        let mut view = View::default();

        let found = view
            .search(
                &screen,
                &json!({ "action": "search", "project": "/repo", "terminal": "t1", "query": "needle" }),
            )
            .expect("search ok");
        assert_eq!(
            found,
            json!({
                "total": 2,
                "current": 2,
                "invalidRegex": false,
                "truncated": false,
                "truncatedReason": null
            })
        );
        let frame = view.render(&screen);
        assert_eq!(frame["search"]["total"], 2);
        assert_eq!(frame["search"]["current"], 2);
        assert!(
            frame["search"]["highlights"]
                .as_array()
                .expect("highlights")
                .iter()
                .any(|h| h[3] == json!(true))
        );

        let prev = view
            .search(&screen, &json!({ "query": "needle", "direction": "prev" }))
            .expect("prev ok");
        assert_eq!(prev["current"], 1);
        let prev_frame = view.render(&screen);
        assert!(prev_frame["top"].as_u64() < prev_frame["base"].as_u64());
        assert!(
            prev_frame["lines"]
                .as_array()
                .expect("lines")
                .iter()
                .any(|l| l.as_str().is_some_and(|s| s.contains("needle-alpha")))
        );

        let next = view
            .search(&screen, &json!({ "query": "needle", "direction": "next" }))
            .expect("next ok");
        assert_eq!(next["current"], 2);

        screen.process_bytes(b"needle-gamma\r\n");
        view.changed();
        let refreshed = view.render(&screen);
        assert_eq!(refreshed["search"]["total"], 3);

        let cased = view
            .search(
                &screen,
                &json!({ "query": "needle", "caseSensitive": true }),
            )
            .expect("cased ok");
        assert_eq!(cased["total"], 2);

        let cleared = view
            .search(&screen, &json!({ "query": "" }))
            .expect("clear ok");
        assert_eq!(cleared["total"], 0);
        assert_eq!(cleared["current"], 0);
        assert!(view.render(&screen).get("search").is_none());
    }

    #[test]
    fn search_never_leaks_redacted_secrets_and_handles_regex_bounds() {
        let mut data = String::from(
            "-----BEGIN PRIVATE KEY-----\r\nmasked-body\r\n-----END PRIVATE KEY-----\r\n\
             token=secret-fragment-value\r\n\
             needle-alpha\r\nneedle-gamma\r\n",
        );
        data.push_str(&"a".repeat(38));
        data.push_str("!\r\n");
        let screen = make_screen(60, 8, &data);
        let mut view = View::default();

        assert_eq!(
            view.search(&screen, &json!({ "query": "masked-body" }))
                .expect("plain secret")["total"],
            0
        );
        assert_eq!(
            view.search(&screen, &json!({ "query": "secret-fragment" }))
                .expect("token secret")["total"],
            0
        );
        assert_eq!(
            view.search(
                &screen,
                &json!({ "query": "masked-body|secret-fragment", "regex": true })
            )
            .expect("regex secret")["total"],
            0
        );

        let bad_re = view
            .search(&screen, &json!({ "query": "[unclosed", "regex": true }))
            .expect("invalid regex ok");
        assert_eq!(bad_re["invalidRegex"], true);
        assert_eq!(bad_re["total"], 0);
        assert_eq!(view.render(&screen)["search"]["invalidRegex"], true);

        let ok_re = view
            .search(
                &screen,
                &json!({ "query": "needle-(alpha|gamma)", "regex": true }),
            )
            .expect("valid regex");
        assert_eq!(ok_re["total"], 2);
        assert_eq!(ok_re["invalidRegex"], false);

        // Linear-time engine handles backtracking-prone pattern without hanging.
        let redos = view
            .search(&screen, &json!({ "query": "(a+)+$", "regex": true }))
            .expect("redos ok");
        assert_eq!(redos["invalidRegex"], false);
        // Both needle-alpha and needle-gamma end in a matching suffix.
        assert_eq!(redos["total"], 2);
        let anchored = view
            .search(&screen, &json!({ "query": "^(a+)+$", "regex": true }))
            .expect("long near-match");
        assert_eq!(anchored["invalidRegex"], false);
        assert_eq!(anchored["total"], 0);

        // Overly large compiled regex is rejected by size_limit as bounded timeout.
        let huge = view
            .search(
                &screen,
                &json!({ "query": "(.{1000}){1000}", "regex": true }),
            )
            .expect("huge regex bounded");
        assert_eq!(huge["invalidRegex"], false);
        assert_eq!(huge["truncated"], true);
        assert_eq!(huge["truncatedReason"], "timeout");
    }

    #[test]
    fn search_reports_match_cap_long_line_and_wrapped_utf8_spans() {
        let mut many = String::new();
        for _ in 0..1_600 {
            many.push_str("test\r\n");
        }
        let screen_many = make_screen(20, 4, &many);
        let mut view = View::default();
        let capped = view
            .search(&screen_many, &json!({ "query": "test" }))
            .expect("capped plain");
        assert_eq!(capped["total"], 1_500);
        assert_eq!(capped["truncated"], true);
        assert_eq!(capped["truncatedReason"], "matches");

        let capped_re = view
            .search(&screen_many, &json!({ "query": "test", "regex": true }))
            .expect("capped regex");
        assert_eq!(capped_re["total"], 1_500);
        assert_eq!(capped_re["truncated"], true);
        assert_eq!(capped_re["truncatedReason"], "matches");

        let long_line = format!("{}TAIL_AFTER_CAP\r\nAFTER_LONG\r\n", "q".repeat(9_000));
        let screen_long = make_screen(60, 4, &long_line);
        let mut view_long = View::default();
        let long_miss = view_long
            .search(&screen_long, &json!({ "query": "TAIL_AFTER_CAP" }))
            .expect("long plain");
        assert_eq!(long_miss["total"], 0);
        assert_eq!(long_miss["truncated"], true);
        assert_eq!(long_miss["truncatedReason"], "line");

        let long_re = view_long
            .search(
                &screen_long,
                &json!({ "query": "TAIL_AFTER_CAP", "regex": true }),
            )
            .expect("long regex");
        assert_eq!(long_re["total"], 0);
        assert_eq!(long_re["truncated"], true);
        assert_eq!(long_re["truncatedReason"], "line");

        // Soft-wrapped multi-byte UTF-8 match emits valid byte spans across both rows.
        let wrapped_utf8 = make_screen(6, 3, "你好abcd");
        let mut utf8_view = View::default();
        let res = utf8_view
            .search(&wrapped_utf8, &json!({ "query": "abc" }))
            .expect("utf8 search");
        assert_eq!(res["total"], 1);
        let frame = utf8_view.render(&wrapped_utf8);
        assert_eq!(
            frame["search"]["highlights"],
            json!([[0, 6, 8, true], [1, 0, 1, true]])
        );
    }

    #[test]
    fn redact_cow_handles_common_secret_shapes_without_overredacting() {
        assert_eq!(
            redact_cow("Authorization: Bearer abcdefgh12345678"),
            "Authorization: Bearer <redacted>"
        );
        assert_eq!(redact_cow("sk-0123456789abcdef"), "<redacted>");
        assert_eq!(
            redact_cow("https://alice:hunter2@example.com/repo"),
            "https://alice:<redacted>@example.com/repo"
        );
        assert_eq!(
            redact_cow(r#"{"passcode":482910}"#),
            r#"{"passcode":"<redacted>"}"#
        );
        assert_eq!(redact_cow("Cookie: a=1; b=2"), "Cookie: <redacted>");
        assert_eq!(redact_cow("codex session: ENOENT"), "codex session: ENOENT");
        assert_eq!(redact_cow("  session: secret123"), "  session: <redacted>");
        assert_eq!(
            redact_cow("Authorization: 你好世界"),
            "Authorization: <redacted>"
        );
    }
}
