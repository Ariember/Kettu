use super::{Failure, relative_path};
use gpui::{SharedString, Task, UniformListScrollHandle};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

pub(crate) const MAX_SEARCH_MATCHES: usize = 500;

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
    pub scroll: UniformListScrollHandle,
    pub debounce: Option<Task<()>>,
}

impl SearchState {
    pub(crate) fn clear(&mut self) {
        self.query.clear();
        self.status = SearchStatus::Idle;
        self.debounce = None;
    }

    pub(crate) fn begin(&mut self, query: String) {
        self.query = query;
        self.status = SearchStatus::Searching;
    }

    pub(crate) fn first_match(&self) -> Option<(SharedString, u32)> {
        let SearchStatus::Ready { rows, .. } = &self.status else {
            return None;
        };
        rows.iter().find_map(|row| match row {
            SearchRow::Line { path, line, .. } => Some((path.clone(), *line)),
            SearchRow::File { .. } => None,
        })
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
    }
}
