//! Bounded code/folder hover preview model and LRU cache.
//! Mirrors upstream `file-hover-model.ts` and `file-hover-cache.ts`.

use super::Failure;
use std::collections::{HashMap, VecDeque};

pub(crate) const FILE_HOVER_OPEN_DELAY_MS: u64 = 400;
pub(crate) const FILE_HOVER_CLOSE_DELAY_MS: u64 = 180;
const FILE_HOVER_MAX_LINES: usize = 400;
const FILE_HOVER_MAX_CHARS: usize = 40_000;
const FILE_HOVER_MAX_LINE_CHARS: usize = 2_000;
const FILE_HOVER_CONTEXT_BEFORE: usize = 120;
pub(crate) const FILE_HOVER_MAX_FOLDER_ITEMS: usize = 100;
const HOVER_CACHE_CAPACITY: usize = 48;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PreviewLine {
    pub number: u32,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PreviewTextSlice {
    pub lines: Vec<PreviewLine>,
    pub start_line: u32,
    pub end_line: u32,
    pub total_lines: u32,
    pub highlight: Option<(u32, u32)>,
    pub truncated_before: bool,
    pub truncated_after: bool,
    pub truncated: bool,
    pub empty: bool,
}

fn clip_line(line: &str, max_chars: usize) -> (String, bool) {
    match line.char_indices().nth(max_chars) {
        Some((idx, _)) => (format!("{}…", &line[..idx]), true),
        None => (line.to_owned(), false),
    }
}

/// Slices file text into a bounded window suitable for the hover preview popover.
pub(crate) fn slice_preview_text(text: &str, range: Option<(u32, u32)>) -> PreviewTextSlice {
    slice_preview_text_with_limits(
        text,
        range,
        FILE_HOVER_MAX_LINES,
        FILE_HOVER_MAX_CHARS,
        FILE_HOVER_MAX_LINE_CHARS,
        FILE_HOVER_CONTEXT_BEFORE,
    )
}

fn slice_preview_text_with_limits(
    text: &str,
    range: Option<(u32, u32)>,
    max_lines: usize,
    max_chars: usize,
    max_line_chars: usize,
    context_before: usize,
) -> PreviewTextSlice {
    let max_lines = max_lines.max(1);
    let max_chars = max_chars.max(1);
    let max_line_chars = max_line_chars.max(16);

    if text.is_empty() {
        return PreviewTextSlice {
            lines: Vec::new(),
            start_line: 0,
            end_line: 0,
            total_lines: 0,
            highlight: None,
            truncated_before: false,
            truncated_after: false,
            truncated: false,
            empty: true,
        };
    }

    let mut all: Vec<&str> = text.split('\n').map(|l| l.trim_end_matches('\r')).collect();
    if all.len() > 1 && all.last() == Some(&"") {
        all.pop();
    }
    let total_lines = all.len() as u32;
    let highlight = range.map(|(s, e)| {
        let lo = s.clamp(1, total_lines);
        let hi = e.max(lo).clamp(lo, total_lines);
        (lo, hi)
    });

    let mut window_start: usize = 1;
    if let Some((hi_start, hi_end)) = highlight
        && all.len() > max_lines
        && (hi_end as usize) > max_lines
    {
        window_start = (hi_start as usize)
            .saturating_sub(context_before)
            .min(all.len().saturating_sub(max_lines) + 1)
            .max(1);
    }

    let build_window = |from: usize, to: usize| -> (Vec<PreviewLine>, bool, bool) {
        let mut out = Vec::new();
        let mut chars = 0usize;
        let mut hit_char_limit = false;
        let mut any_line_truncated = false;
        for number in from..=to {
            let raw = all.get(number - 1).copied().unwrap_or("");
            let (clipped, line_truncated) = clip_line(raw, max_line_chars);
            let next_chars = chars + clipped.chars().count() + 1;
            if !out.is_empty() && next_chars > max_chars {
                hit_char_limit = true;
                break;
            }
            if line_truncated {
                any_line_truncated = true;
            }
            chars = next_chars;
            out.push(PreviewLine {
                number: number as u32,
                text: clipped,
            });
        }
        (out, hit_char_limit, any_line_truncated)
    };

    let window_end = all.len().min(window_start + max_lines - 1);
    let (mut lines, mut hit_char_limit, mut any_line_truncated) =
        build_window(window_start, window_end);

    if let Some((hi_start, _)) = highlight
        && let Some(last) = lines.last()
        && last.number < hi_start
        && window_start < (hi_start as usize)
    {
        let recentered = (hi_start as usize)
            .saturating_sub(context_before.min(8))
            .max(1);
        let end = all.len().min(recentered + max_lines - 1);
        let built = build_window(recentered, end);
        lines = built.0;
        hit_char_limit = built.1;
        any_line_truncated = built.2;
        if let Some(last2) = lines.last()
            && last2.number < hi_start
        {
            let start = hi_start as usize;
            let end2 = all.len().min(start + max_lines - 1);
            let built2 = build_window(start, end2);
            lines = built2.0;
            hit_char_limit = built2.1;
            any_line_truncated = built2.2;
        }
    }

    let start_line = lines.first().map_or(0, |l| l.number);
    let end_line = lines.last().map_or(0, |l| l.number);
    let truncated_before = start_line > 1;
    let truncated_after = end_line < total_lines || hit_char_limit;
    PreviewTextSlice {
        lines,
        start_line,
        end_line,
        total_lines,
        highlight,
        truncated_before,
        truncated_after,
        truncated: truncated_before || truncated_after || any_line_truncated,
        empty: false,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HoverTarget {
    pub root: Option<String>,
    pub path: String,
    pub is_folder: bool,
    pub range: Option<(u32, u32)>,
}

impl HoverTarget {
    pub(crate) fn cache_key(&self) -> String {
        let kind = if self.is_folder { "dir" } else { "file" };
        match &self.root {
            Some(root) => format!("{kind}:{root}\0{}", self.path),
            None => format!("{kind}:{}", self.path),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum HoverEntry {
    Loading,
    Text {
        slice: PreviewTextSlice,
        size: u64,
        redacted: bool,
    },
    Folder {
        entries: Vec<(String, bool)>,
        truncated: bool,
    },
    Binary {
        size: u64,
    },
    TooLarge {
        size: u64,
        limit: Option<u64>,
    },
    Failed(Failure),
}

#[derive(Default)]
pub(crate) struct HoverState {
    pub active: Option<HoverTarget>,
    pub pending: Option<HoverTarget>,
    pub generation: u64,
    pub pointer_in_card: bool,
    cache: HashMap<String, HoverEntry>,
    order: VecDeque<String>,
}

impl HoverState {
    pub(crate) fn clear(&mut self) {
        self.active = None;
        self.pending = None;
        self.pointer_in_card = false;
        self.generation = self.generation.wrapping_add(1);
        self.cache.clear();
        self.order.clear();
    }

    pub(crate) fn dismiss(&mut self) {
        self.active = None;
        self.pending = None;
        self.pointer_in_card = false;
        self.generation = self.generation.wrapping_add(1);
    }

    pub(crate) fn invalidate_cache(&mut self) {
        self.cache.clear();
        self.order.clear();
    }

    pub(crate) fn bump_generation(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    pub(crate) fn get(&self, key: &str) -> Option<&HoverEntry> {
        self.cache.get(key)
    }

    pub(crate) fn insert(&mut self, key: String, entry: HoverEntry) {
        if let Some(pos) = self.order.iter().position(|k| k == &key) {
            self.order.remove(pos);
        }
        self.order.push_back(key.clone());
        self.cache.insert(key, entry);
        while self.order.len() > HOVER_CACHE_CAPACITY {
            if let Some(oldest) = self.order.pop_front() {
                self.cache.remove(&oldest);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slices_code_around_target_line_and_clips_utf8_safely() {
        let mut text = String::new();
        for i in 1..=25 {
            text.push_str(&format!("line {i} 中文内容\n"));
        }
        let slice = slice_preview_text_with_limits(&text, Some((20, 22)), 8, 4_000, 16, 3);
        assert!(!slice.empty);
        assert_eq!(slice.total_lines, 25);
        assert_eq!(slice.highlight, Some((20, 22)));
        assert!(slice.start_line <= 20 && slice.end_line >= 22);
        assert!(slice.truncated_before);
        assert!(slice.truncated);
    }

    #[test]
    fn hover_cache_evicts_oldest_entries() {
        let mut state = HoverState::default();
        for i in 0..(HOVER_CACHE_CAPACITY + 5) {
            state.insert(
                format!("file:f{i}.rs"),
                HoverEntry::Binary { size: i as u64 },
            );
        }
        assert!(state.get("file:f0.rs").is_none());
        assert!(
            state
                .get(&format!("file:f{}.rs", HOVER_CACHE_CAPACITY + 4))
                .is_some()
        );
    }
}
