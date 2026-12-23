//! Project-scoped state and pure folded matching for Files Markdown preview find (`Mod+F`),
//! aligned with upstream `@shared/markdown-find`.
use std::ops::Range;

use gpui::{Entity, Subscription};
use gpui_component::input::InputState;
use kettu_markdown::MarkdownScrollController;

/// Maximum matches indexed per Markdown preview document (mirrors `MAX_MATCH_SPANS`).
pub(crate) const MAX_MARKDOWN_FIND_MATCHES: usize = 500;
const SNIPPET_CONTEXT_CHARS: usize = 24;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MarkdownMatch {
    /// 1-based source line number passed to `MarkdownScrollController::scroll_to_line`.
    pub(crate) line: u32,
    /// Trimmed line context around the match for live match preview.
    pub(crate) snippet: String,
    /// Byte range of the matched substring inside `snippet`.
    pub(crate) match_range: Range<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct MarkdownFindResult {
    pub(crate) matches: Vec<MarkdownMatch>,
    pub(crate) capped: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MarkdownPreviewFindGate {
    pub(crate) shift_key: bool,
    pub(crate) in_code_editor: bool,
    pub(crate) in_terminal: bool,
    pub(crate) settings_open: bool,
    pub(crate) layer_open: bool,
    pub(crate) in_files_panel: bool,
    pub(crate) used_files_pane: bool,
    pub(crate) has_visible_markdown_reader: bool,
}

/// Mirrors upstream `@shared/markdown-find#canTriggerMarkdownPreviewFind`:
/// routes plain `Mod+F` to the Files pane Markdown preview when Files holds
/// focus or was used last, never hijacking editors, terminals, or modals.
pub(crate) fn can_trigger_markdown_preview_find(ctx: MarkdownPreviewFindGate) -> bool {
    if ctx.shift_key || ctx.in_code_editor || ctx.in_terminal || ctx.settings_open || ctx.layer_open
    {
        return false;
    }
    if !ctx.in_files_panel && !ctx.used_files_pane {
        return false;
    }
    ctx.has_visible_markdown_reader
}

#[derive(Default)]
pub(crate) struct MarkdownFindState {
    pub(crate) open: bool,
    pub(crate) path: Option<String>,
    pub(crate) input: Option<Entity<InputState>>,
    pub(crate) input_sub: Option<Subscription>,
    pub(crate) last_zh: Option<bool>,
    pub(crate) query: String,
    pub(crate) matches: Vec<MarkdownMatch>,
    pub(crate) capped: bool,
    pub(crate) active_index: Option<usize>,
    scroll: MarkdownScrollController,
}

impl MarkdownFindState {
    pub(crate) fn scroll_controller(&self) -> &MarkdownScrollController {
        &self.scroll
    }

    pub(crate) fn close_state(&mut self) {
        self.open = false;
        self.query.clear();
        self.matches.clear();
        self.capped = false;
        self.active_index = None;
    }

    pub(crate) fn sync_content(
        &mut self,
        path: &str,
        content: &str,
        query: &str,
        reset_cursor: bool,
    ) {
        let switched_path = self.path.as_deref() != Some(path);
        if switched_path {
            self.path = Some(path.to_owned());
            self.scroll.reset();
        }
        self.query = query.to_owned();
        if query.is_empty() {
            self.matches.clear();
            self.capped = false;
            self.active_index = None;
            return;
        }
        let result = find_markdown_matches(content, query, MAX_MARKDOWN_FIND_MATCHES);
        self.matches = result.matches;
        self.capped = result.capped;
        self.active_index = if reset_cursor || switched_path {
            (!self.matches.is_empty()).then_some(0)
        } else {
            clamp_markdown_match(self.active_index, self.matches.len())
        };
    }

    pub(crate) fn scroll_active_into_view(&self, defer: bool) {
        if let Some(m) = self.active_index.and_then(|idx| self.matches.get(idx)) {
            self.scroll.scroll_to_line(m.line, defer);
        }
    }
}

/// Finds folded case-insensitive substring matches across a Markdown document,
/// preserving exact 1-based source line numbers for preview scrolling.
pub(crate) fn find_markdown_matches(
    content: &str,
    query: &str,
    limit: usize,
) -> MarkdownFindResult {
    if content.is_empty() || query.is_empty() || limit == 0 {
        return MarkdownFindResult::default();
    }
    let needle = query.to_lowercase();
    if needle.is_empty() || needle.contains('\0') {
        return MarkdownFindResult::default();
    }

    let mut matches = Vec::new();
    let mut capped = false;

    for (line_idx, raw_line) in content.lines().enumerate() {
        let line_no = (line_idx + 1) as u32;
        for range in find_line_ranges(raw_line, &needle) {
            if matches.len() >= limit {
                capped = true;
                return MarkdownFindResult { matches, capped };
            }
            let (snippet, match_range) = build_match_snippet(raw_line, range);
            matches.push(MarkdownMatch {
                line: line_no,
                snippet,
                match_range,
            });
        }
    }

    MarkdownFindResult { matches, capped }
}

fn find_line_ranges(line: &str, needle: &str) -> Vec<Range<usize>> {
    if line.is_empty() || needle.is_empty() {
        return Vec::new();
    }
    let mut folded = String::with_capacity(line.len());
    let mut orig_starts: Vec<usize> = Vec::with_capacity(line.len() + 1);
    let mut orig_ends: Vec<usize> = Vec::with_capacity(line.len() + 1);
    for (orig_start, ch) in line.char_indices() {
        let orig_end = orig_start + ch.len_utf8();
        for lower in ch.to_lowercase() {
            let start = folded.len();
            folded.push(lower);
            for _ in start..folded.len() {
                orig_starts.push(orig_start);
                orig_ends.push(orig_end);
            }
        }
    }

    let mut out = Vec::new();
    let mut cursor = 0usize;
    while cursor <= folded.len() {
        let Some(rel) = folded[cursor..].find(needle) else {
            break;
        };
        let f_start = cursor + rel;
        let f_end = f_start + needle.len();
        if f_start < orig_starts.len() && f_end > 0 && f_end <= orig_ends.len() {
            let raw_start = orig_starts[f_start];
            let raw_end = orig_ends[f_end - 1];
            if raw_start < raw_end
                && line.is_char_boundary(raw_start)
                && line.is_char_boundary(raw_end)
            {
                out.push(raw_start..raw_end);
            }
        }
        cursor = f_end.max(f_start + 1);
        while cursor < folded.len() && !folded.is_char_boundary(cursor) {
            cursor += 1;
        }
    }
    out
}

fn build_match_snippet(line: &str, range: Range<usize>) -> (String, Range<usize>) {
    let prefix_start = line[..range.start]
        .char_indices()
        .rev()
        .nth(SNIPPET_CONTEXT_CHARS)
        .map_or(0, |(idx, _)| idx);
    let suffix_end = line[range.end..]
        .char_indices()
        .nth(SNIPPET_CONTEXT_CHARS)
        .map_or(line.len(), |(idx, _)| range.end + idx);

    let mut snippet = String::new();
    let left_trimmed = prefix_start > 0;
    let right_trimmed = suffix_end < line.len();
    if left_trimmed {
        snippet.push('…');
    }
    let slice = &line[prefix_start..suffix_end];
    let leading_ws = if !left_trimmed {
        slice.len() - slice.trim_start().len()
    } else {
        0
    };
    let effective_start = prefix_start + leading_ws.min(range.start - prefix_start);
    let body = line[effective_start..suffix_end].trim_end();
    let match_start = snippet.len() + (range.start - effective_start);
    snippet.push_str(body);
    let match_end = (match_start + (range.end - range.start)).min(snippet.len());
    if right_trimmed {
        snippet.push('…');
    }
    (snippet, match_start..match_end)
}

/// Cyclic wrap-around step through `total` matches.
pub(crate) fn step_markdown_match(
    current: Option<usize>,
    total: usize,
    direction: isize,
) -> Option<usize> {
    if total == 0 {
        return None;
    }
    let next = match current {
        Some(idx) if idx < total => {
            if direction >= 0 {
                (idx + 1) % total
            } else {
                (idx + total - 1) % total
            }
        }
        _ => {
            if direction >= 0 {
                0
            } else {
                total - 1
            }
        }
    };
    Some(next)
}

/// Keeps an active match index valid after content or query edits.
pub(crate) fn clamp_markdown_match(current: Option<usize>, total: usize) -> Option<usize> {
    if total == 0 {
        return None;
    }
    Some(current.map_or(0, |idx| idx.min(total - 1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_preview_find_routing_respects_focus_and_layers() {
        let base = MarkdownPreviewFindGate {
            shift_key: false,
            in_code_editor: false,
            in_terminal: false,
            settings_open: false,
            layer_open: false,
            in_files_panel: true,
            used_files_pane: false,
            has_visible_markdown_reader: true,
        };
        assert!(can_trigger_markdown_preview_find(base));
        assert!(can_trigger_markdown_preview_find(MarkdownPreviewFindGate {
            in_files_panel: false,
            used_files_pane: true,
            ..base
        }));
        assert!(!can_trigger_markdown_preview_find(
            MarkdownPreviewFindGate {
                in_files_panel: false,
                used_files_pane: false,
                ..base
            }
        ));
        assert!(!can_trigger_markdown_preview_find(
            MarkdownPreviewFindGate {
                has_visible_markdown_reader: false,
                ..base
            }
        ));
        assert!(!can_trigger_markdown_preview_find(
            MarkdownPreviewFindGate {
                in_code_editor: true,
                ..base
            }
        ));
        assert!(!can_trigger_markdown_preview_find(
            MarkdownPreviewFindGate {
                in_terminal: true,
                ..base
            }
        ));
        assert!(!can_trigger_markdown_preview_find(
            MarkdownPreviewFindGate {
                settings_open: true,
                ..base
            }
        ));
        assert!(!can_trigger_markdown_preview_find(
            MarkdownPreviewFindGate {
                layer_open: true,
                ..base
            }
        ));
        assert!(!can_trigger_markdown_preview_find(
            MarkdownPreviewFindGate {
                shift_key: true,
                ..base
            }
        ));
    }

    #[test]
    fn finds_case_insensitive_cjk_and_caps_results_with_accurate_lines() {
        let doc = "# Architecture\n\nKettu supports **中文** 搜索 and kettu preview.\nLine 4 kettu";
        let res = find_markdown_matches(doc, "KETTU", 10);
        assert!(!res.capped);
        assert_eq!(res.matches.len(), 3);
        assert_eq!(res.matches[0].line, 3);
        assert_eq!(res.matches[1].line, 3);
        assert_eq!(res.matches[2].line, 4);
        assert_eq!(
            &res.matches[0].snippet[res.matches[0].match_range.clone()],
            "Kettu"
        );
        assert_eq!(
            &res.matches[1].snippet[res.matches[1].match_range.clone()],
            "kettu"
        );

        let cjk = find_markdown_matches(doc, "中文", 10);
        assert_eq!(cjk.matches.len(), 1);
        assert_eq!(cjk.matches[0].line, 3);
        assert_eq!(
            &cjk.matches[0].snippet[cjk.matches[0].match_range.clone()],
            "中文"
        );

        let capped = find_markdown_matches(doc, "kettu", 2);
        assert!(capped.capped);
        assert_eq!(capped.matches.len(), 2);
    }

    #[test]
    fn step_and_clamp_wrap_around_match_indices() {
        assert_eq!(step_markdown_match(None, 0, 1), None);
        assert_eq!(step_markdown_match(None, 3, 1), Some(0));
        assert_eq!(step_markdown_match(None, 3, -1), Some(2));
        assert_eq!(step_markdown_match(Some(2), 3, 1), Some(0));
        assert_eq!(step_markdown_match(Some(0), 3, -1), Some(2));
        assert_eq!(clamp_markdown_match(Some(5), 2), Some(1));
        assert_eq!(clamp_markdown_match(Some(0), 0), None);
    }
}
