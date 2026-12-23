use super::{Failure, relative_path};
use gpui::{SharedString, Task, UniformListScrollHandle};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    rc::Rc,
};

pub(crate) const MAX_SEARCH_MATCHES: usize = 500;

/// Classifies why a content search ended truncated, matching upstream `FileSearchTruncationNotice`.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TruncationNotice {
    /// Reached the 500-match display cap.
    Limit,
    /// Scan stopped early (buffer/byte/file cap) even with fewer than 500 or zero matches.
    Incomplete,
}

#[allow(dead_code)]
pub(crate) fn truncation_notice(match_count: usize, truncated: bool) -> Option<TruncationNotice> {
    if !truncated {
        return None;
    }
    Some(if match_count >= MAX_SEARCH_MATCHES {
        TruncationNotice::Limit
    } else {
        TruncationNotice::Incomplete
    })
}

/// Returns all non-overlapping case-insensitive match byte ranges in `text`, UTF-8 safe.
#[allow(dead_code)]
pub(crate) fn split_all_highlights<'a>(text: &'a str, query: &str) -> Vec<(&'a str, bool)> {
    let needle = query.trim();
    if needle.is_empty() {
        return vec![(text, false)];
    }
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let Some((before, hit, after)) = split_highlight(rest, needle) else {
            out.push((rest, false));
            break;
        };
        if !before.is_empty() {
            out.push((before, false));
        }
        out.push((hit, true));
        rest = after;
    }
    out
}

/// Projects `rows` omitting line rows under collapsed file groups while keeping headers clickable.
#[allow(dead_code)]
pub(crate) fn visible_search_rows(
    rows: &[SearchRow],
    collapsed_files: &BTreeSet<String>,
) -> Vec<usize> {
    let mut out = Vec::with_capacity(rows.len());
    for (idx, row) in rows.iter().enumerate() {
        match row {
            SearchRow::File { .. } => out.push(idx),
            SearchRow::Line { path, .. } if !collapsed_files.contains(path.as_ref()) => {
                out.push(idx);
            }
            SearchRow::Line { .. } => {}
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SearchRow {
    File {
        path: SharedString,
        count: usize,
    },
    Line {
        path: SharedString,
        line: u32,
        text: SharedString,
    },
}

#[derive(Default)]
pub(crate) enum SearchStatus {
    #[default]
    Idle,
    Searching,
    Ready {
        rows: Rc<Vec<SearchRow>>,
        match_count: usize,
        truncated: bool,
    },
    Failed(Failure),
}

#[derive(Default)]
pub(crate) struct SearchState {
    pub query: String,
    pub status: SearchStatus,
    pub active_hit: Option<usize>,
    pub scroll: UniformListScrollHandle,
    pub debounce: Option<Task<()>>,
}

impl SearchState {
    pub(crate) fn clear(&mut self) {
        self.query.clear();
        self.status = SearchStatus::Idle;
        self.active_hit = None;
        self.debounce = None;
    }

    pub(crate) fn begin(&mut self, query: String) {
        self.query = query;
        self.status = SearchStatus::Searching;
        self.active_hit = None;
    }

    pub(crate) fn set_ready(
        &mut self,
        rows: Rc<Vec<SearchRow>>,
        match_count: usize,
        truncated: bool,
    ) {
        self.active_hit = rows
            .iter()
            .position(|row| matches!(row, SearchRow::Line { .. }));
        self.status = SearchStatus::Ready {
            rows,
            match_count,
            truncated,
        };
    }

    pub(crate) fn current_hit(&self) -> Option<(usize, SharedString, u32)> {
        let SearchStatus::Ready { rows, .. } = &self.status else {
            return None;
        };
        if let Some(idx) = self.active_hit
            && let Some(SearchRow::Line { path, line, .. }) = rows.get(idx)
        {
            return Some((idx, path.clone(), *line));
        }
        rows.iter().enumerate().find_map(|(idx, row)| match row {
            SearchRow::Line { path, line, .. } => Some((idx, path.clone(), *line)),
            SearchRow::File { .. } => None,
        })
    }

    pub(crate) fn step_hit(&mut self, forward: bool) -> Option<(usize, SharedString, u32)> {
        let SearchStatus::Ready { rows, .. } = &self.status else {
            return None;
        };
        let line_indices: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter_map(|(idx, row)| matches!(row, SearchRow::Line { .. }).then_some(idx))
            .collect();
        if line_indices.is_empty() {
            self.active_hit = None;
            return None;
        }
        let next_pos = match self
            .active_hit
            .and_then(|cur| line_indices.iter().position(|&idx| idx == cur))
        {
            Some(pos) if forward => (pos + 1) % line_indices.len(),
            Some(pos) => (pos + line_indices.len() - 1) % line_indices.len(),
            None if forward => 0,
            None => line_indices.len() - 1,
        };
        let row_idx = line_indices[next_pos];
        self.active_hit = Some(row_idx);
        match &rows[row_idx] {
            SearchRow::Line { path, line, .. } => Some((row_idx, path.clone(), *line)),
            SearchRow::File { .. } => None,
        }
    }

    pub(crate) fn hit_position(&self) -> Option<(usize, usize, bool)> {
        let SearchStatus::Ready {
            rows,
            match_count,
            truncated,
        } = &self.status
        else {
            return None;
        };
        if *match_count == 0 {
            return None;
        }
        let mut ordinal = 0usize;
        for (idx, row) in rows.iter().enumerate() {
            if matches!(row, SearchRow::Line { .. }) {
                ordinal += 1;
                if self.active_hit == Some(idx) {
                    return Some((ordinal, *match_count, *truncated));
                }
            }
        }
        Some((1, *match_count, *truncated))
    }
}

#[derive(Deserialize)]
struct SearchResponse {
    matches: Vec<RawMatch>,
    truncated: bool,
}

#[derive(Deserialize)]
struct RawMatch {
    path: String,
    line: u32,
    text: String,
}

pub(crate) struct ParsedSearch {
    pub rows: Vec<SearchRow>,
    pub match_count: usize,
    pub truncated: bool,
}

// Run off the UI thread. Groups matches by file while preserving host order.
pub(crate) fn parse_search(value: Value) -> Result<ParsedSearch, Failure> {
    let response: SearchResponse = serde_json::from_value(value).map_err(|_| Failure::Failed)?;
    let mut truncated = response.truncated;
    let mut seen = HashSet::new();
    let mut order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, Vec<(u32, SharedString)>> = HashMap::new();
    let mut match_count = 0usize;

    for item in response.matches {
        if item.line == 0 {
            return Err(Failure::Failed);
        }
        if relative_path("", &item.path).as_deref() != Some(item.path.as_str()) {
            continue;
        }
        if !seen.insert((item.path.clone(), item.line)) {
            continue;
        }
        if match_count >= MAX_SEARCH_MATCHES {
            truncated = true;
            break;
        }
        groups
            .entry(item.path.clone())
            .or_insert_with(|| {
                order.push(item.path);
                Vec::new()
            })
            .push((item.line, item.text.into()));
        match_count += 1;
    }

    let mut rows = Vec::with_capacity(order.len() + match_count);
    for path in order {
        let Some(lines) = groups.remove(&path) else {
            continue;
        };
        let shared: SharedString = path.into();
        rows.push(SearchRow::File {
            path: shared.clone(),
            count: lines.len(),
        });
        for (line, text) in lines {
            rows.push(SearchRow::Line {
                path: shared.clone(),
                line,
                text,
            });
        }
    }

    Ok(ParsedSearch {
        rows,
        match_count,
        truncated,
    })
}

/// Split `text` into `(before, matched, after)` on the first ASCII/Unicode case-insensitive
/// substring hit so search rows can highlight matches without panicking on UTF-8 boundaries.
pub(crate) fn split_highlight<'a>(
    text: &'a str,
    query: &str,
) -> Option<(&'a str, &'a str, &'a str)> {
    let needle = query.trim();
    if needle.is_empty() {
        return None;
    }
    let lower_needle = needle.to_lowercase();
    let needle_chars: Vec<char> = lower_needle.chars().collect();
    if needle_chars.is_empty() {
        return None;
    }
    let starts: Vec<(usize, char)> = text.char_indices().collect();
    let mut lower_chars: Vec<(usize, usize, char)> = Vec::with_capacity(starts.len());
    for (idx, &(byte_start, ch)) in starts.iter().enumerate() {
        let byte_end = starts.get(idx + 1).map_or(text.len(), |&(next, _)| next);
        for lc in ch.to_lowercase() {
            lower_chars.push((byte_start, byte_end, lc));
        }
    }
    if lower_chars.len() < needle_chars.len() {
        return None;
    }
    for window in lower_chars.windows(needle_chars.len()) {
        if window.iter().zip(&needle_chars).all(|(a, b)| a.2 == *b) {
            let start = window[0].0;
            let end = window[window.len() - 1].1;
            return Some((&text[..start], &text[start..end], &text[end..]));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn groups_deduplicates_and_filters_unsafe_search_matches() {
        let parsed = parse_search(json!({
            "matches": [
                {"path": "../escape.rs", "line": 1, "text": "bad"},
                {"path": "src/a.rs", "line": 10, "text": "fn alpha() {}"},
                {"path": "src/b.rs", "line": 4, "text": "let alpha = 1;"},
                {"path": "src/a.rs", "line": 10, "text": "duplicate"},
                {"path": "src/a.rs", "line": 22, "text": "alpha();"}
            ],
            "truncated": false
        }))
        .unwrap();
        assert_eq!(parsed.match_count, 3);
        assert!(!parsed.truncated);
        assert_eq!(
            parsed.rows,
            vec![
                SearchRow::File {
                    path: "src/a.rs".into(),
                    count: 2
                },
                SearchRow::Line {
                    path: "src/a.rs".into(),
                    line: 10,
                    text: "fn alpha() {}".into()
                },
                SearchRow::Line {
                    path: "src/a.rs".into(),
                    line: 22,
                    text: "alpha();".into()
                },
                SearchRow::File {
                    path: "src/b.rs".into(),
                    count: 1
                },
                SearchRow::Line {
                    path: "src/b.rs".into(),
                    line: 4,
                    text: "let alpha = 1;".into()
                },
            ]
        );

        let mut state = SearchState::default();
        state.set_ready(Rc::new(parsed.rows), parsed.match_count, parsed.truncated);
        assert_eq!(state.hit_position(), Some((1, 3, false)));
        let (idx1, path1, line1) = state.current_hit().unwrap();
        assert_eq!((idx1, path1.as_ref(), line1), (1, "src/a.rs", 10));

        let (idx2, path2, line2) = state.step_hit(true).unwrap();
        assert_eq!((idx2, path2.as_ref(), line2), (2, "src/a.rs", 22));
        assert_eq!(state.hit_position(), Some((2, 3, false)));

        // Skips SearchRow::File header at row 3 and lands on src/b.rs at row 4.
        let (idx3, path3, line3) = state.step_hit(true).unwrap();
        assert_eq!((idx3, path3.as_ref(), line3), (4, "src/b.rs", 4));
        assert_eq!(state.hit_position(), Some((3, 3, false)));

        // Wraps forward back to first hit, and backward back to last hit.
        assert_eq!(state.step_hit(true).unwrap().0, 1);
        assert_eq!(state.step_hit(false).unwrap().0, 4);
    }

    #[test]
    fn rejects_zero_line_and_caps_match_count() {
        assert!(
            parse_search(json!({
                "matches": [{"path": "src/a.rs", "line": 0, "text": "bad"}],
                "truncated": false
            }))
            .is_err()
        );
        let many: Vec<_> = (1..=(MAX_SEARCH_MATCHES as u32 + 5))
            .map(|line| json!({"path": "src/many.rs", "line": line, "text": "hit"}))
            .collect();
        let parsed = parse_search(json!({"matches": many, "truncated": false})).unwrap();
        assert_eq!(parsed.match_count, MAX_SEARCH_MATCHES);
        assert!(parsed.truncated);
    }

    #[test]
    fn highlights_unicode_case_insensitively_on_valid_boundaries() {
        assert_eq!(
            split_highlight("Hello, 世界 Orbit!", "世界"),
            Some(("Hello, ", "世界", " Orbit!"))
        );
        assert_eq!(
            split_highlight("let FooBar = 1;", "foobar"),
            Some(("let ", "FooBar", " = 1;"))
        );
        assert_eq!(split_highlight("plain text", "missing"), None);

        assert_eq!(
            split_all_highlights("foo + FOO = Foo", "foo"),
            vec![
                ("foo", true),
                (" + ", false),
                ("FOO", true),
                (" = ", false),
                ("Foo", true),
            ]
        );
        assert_eq!(truncation_notice(0, false), None);
        assert_eq!(
            truncation_notice(0, true),
            Some(TruncationNotice::Incomplete)
        );
        assert_eq!(
            truncation_notice(MAX_SEARCH_MATCHES, true),
            Some(TruncationNotice::Limit)
        );
        let rows = vec![
            SearchRow::File {
                path: "a.rs".into(),
                count: 1,
            },
            SearchRow::Line {
                path: "a.rs".into(),
                line: 1,
                text: "hit".into(),
            },
            SearchRow::File {
                path: "b.rs".into(),
                count: 1,
            },
            SearchRow::Line {
                path: "b.rs".into(),
                line: 2,
                text: "hit".into(),
            },
        ];
        let mut collapsed = BTreeSet::new();
        collapsed.insert("a.rs".to_owned());
        assert_eq!(visible_search_rows(&rows, &collapsed), vec![0, 2, 3]);
    }
}
