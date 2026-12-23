//! Composer `#` GitHub issue and pull request reference picker mirroring upstream
//! `github-picker.ts`, `use-github-ref-picker.ts`, and `github-ref-popover.tsx`.
//!
//! Pure UTF-8 byte-safe `#query` detection (with Markdown heading, fenced code,
//! and inline code guards), multi-repo filtering/ranking with match highlights,
//! caret-preserving `#123` / `owner/repo#123` insertion, and live `git_live`
//! integration (`git_github_repositories`, `git_reference_search`,
//! `search_git_references`, `search_git_references_for`).

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use gpui::{
    App, ClipboardItem, Context, Div, FontWeight, Role, ScrollHandle, SharedString, Window, div,
    prelude::*, px,
};
use gpui_component::tooltip::Tooltip;

use super::{ComposerMenu, mentions::clamp_char_boundary};
use crate::{
    Workbench,
    git_live::{GitHubRepoRef, ReferenceItem, ReferenceKind, ReferenceUnavailableReason},
    ui::{Theme, col, icon, row, scrollbar},
};

/// Maximum rows shown in the `#` issue/PR picker popover.
pub(crate) const GITHUB_REF_LIMIT: usize = 30;
const MONO_FONT: &str = "JetBrains Mono";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HashSpan<'a> {
    /// Byte offset of the `#` trigger character.
    pub start: usize,
    /// Byte offset of the caret (exclusive end of the active query).
    pub end: usize,
    /// Text typed between `#` and the caret.
    pub query: &'a str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RankedReference {
    pub item: ReferenceItem,
    /// Matched UTF-8 byte range inside `#<number>` (byte 0 is `#`).
    pub number_match: Option<Range<usize>>,
    /// Matched UTF-8 byte range inside `item.title`.
    pub title_match: Option<Range<usize>>,
}

impl RankedReference {
    pub(crate) fn click_token(&self) -> String {
        format!(
            "gh:{}/{}#{}",
            self.item.owner.to_ascii_lowercase(),
            self.item.repo.to_ascii_lowercase(),
            self.item.number
        )
    }
}

#[derive(Default)]
pub(crate) struct HashPickerState {
    /// Byte offset of `#` dismissed via Esc or outside click, kept hidden until moving to another `#`.
    pub dismissed_at: Option<usize>,
    /// Active single-repository filter in multi-repo projects (`None` = all repos).
    pub repo_filter: Option<GitHubRepoRef>,
    /// Last queried `(session_index, repo_slug, query)` key to avoid redundant host RPCs.
    last_query_key: Option<String>,
    /// Last `(session_index, workspace)` for which `ensure_git_pane` was triggered.
    bound_key: Option<(usize, String)>,
    /// Currently highlighted row index for Up/Down keyboard navigation.
    highlight: usize,
    /// Scroll handle for the scrollable reference list.
    scroll: ScrollHandle,
    /// Monotonic revision to reject stale pointer clicks after query or filter changes.
    revision: u64,
}

impl HashPickerState {
    pub(crate) fn clear_dismissed(&mut self) {
        self.dismissed_at = None;
    }

    pub(crate) fn reset_highlight(&mut self) {
        self.highlight = 0;
        self.revision = self.revision.wrapping_add(1);
        self.scroll.scroll_to_top_of_item(0);
    }

    pub(crate) fn reset(&mut self) {
        self.dismissed_at = None;
        self.repo_filter = None;
        self.last_query_key = None;
        self.bound_key = None;
        self.reset_highlight();
    }

    pub(crate) fn step_highlight(&mut self, count: usize, down: bool) -> bool {
        if count == 0 {
            return false;
        }
        let index = if self.highlight < count {
            self.highlight
        } else {
            0
        };
        self.highlight = if down {
            (index + 1) % count
        } else if index == 0 {
            count - 1
        } else {
            index - 1
        };
        self.scroll.scroll_to_item(self.highlight);
        true
    }

    pub(crate) fn highlighted(&self, count: usize) -> usize {
        if self.highlight < count {
            self.highlight
        } else {
            0
        }
    }

    pub(crate) fn scroll(&self) -> &ScrollHandle {
        &self.scroll
    }

    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }
}

fn starts_word(text: &str, at: usize) -> bool {
    if at == 0 {
        return true;
    }
    let Some(prev) = text.get(..at).and_then(|prefix| prefix.chars().next_back()) else {
        return false;
    };
    prev.is_whitespace() || !prev.is_ascii()
}

fn is_invalid_hash_query_char(ch: char) -> bool {
    matches!(ch, '#' | '/' | ':' | '\\' | '`')
}

fn parse_fence_open(line: &str) -> Option<(char, usize)> {
    let bytes = line.as_bytes();
    let mut spaces = 0;
    while spaces < bytes.len() && spaces < 3 && bytes[spaces] == b' ' {
        spaces += 1;
    }
    let rest = &line[spaces..];
    let first = rest.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = rest.chars().take_while(|&c| c == first).count();
    if count < 3 {
        return None;
    }
    let info = rest[count..].trim();
    if first == '`' && info.contains('`') {
        return None;
    }
    Some((first, count))
}

fn is_fence_close(line: &str, fence_char: char, min_len: usize) -> bool {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() && i < 3 && bytes[i] == b' ' {
        i += 1;
    }
    let rest = &line[i..];
    let count = rest.chars().take_while(|&c| c == fence_char).count();
    if count < min_len {
        return false;
    }
    rest[count..].chars().all(|c| c == ' ' || c == '\t')
}

/// Returns whether byte offset `pos` in `text` falls inside an open or closed fenced
/// code block (3+ backticks or tildes at line start).
pub(crate) fn is_inside_code_fence(text: &str, pos: usize) -> bool {
    if !text.contains("```") && !text.contains("~~~") {
        return false;
    }
    let limit = clamp_char_boundary(text, pos);
    let mut open: Option<(char, usize)> = None;
    let mut line_start = 0;
    while line_start <= limit {
        let line_end = text[line_start..]
            .find('\n')
            .map_or(text.len(), |rel| line_start + rel);
        let content_end = if line_end > line_start && text.as_bytes()[line_end - 1] == b'\r' {
            line_end - 1
        } else {
            line_end
        };
        let content = &text[line_start..content_end];
        let on_this_line = limit <= line_end;
        if let Some((ch, min_len)) = open {
            if is_fence_close(content, ch, min_len) {
                if on_this_line {
                    return true;
                }
                open = None;
            } else if on_this_line {
                return true;
            }
        } else if let Some(opened) = parse_fence_open(content) {
            if on_this_line {
                return true;
            }
            open = Some(opened);
        } else if on_this_line {
            return false;
        }
        if line_end == text.len() {
            break;
        }
        line_start = line_end + 1;
    }
    open.is_some()
}

/// Returns whether `[at..caret]` falls inside an inline backtick code span.
pub(crate) fn is_inside_inline_code(text: &str, at: usize, caret: usize) -> bool {
    if !text.contains('`') {
        return false;
    }
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'`' {
            i += 1;
            continue;
        }
        let open_start = i;
        while i < bytes.len() && bytes[i] == b'`' {
            i += 1;
        }
        let ticks = i - open_start;
        let mut j = i;
        let mut close_end = None;
        while j < bytes.len() {
            if bytes[j] != b'`' {
                j += 1;
                continue;
            }
            let close_start = j;
            while j < bytes.len() && bytes[j] == b'`' {
                j += 1;
            }
            if j - close_start == ticks {
                close_end = Some(j);
                break;
            }
        }
        if let Some(end) = close_end {
            if at >= open_start && caret <= end {
                return true;
            }
            i = end;
        }
    }
    false
}

/// Finds the active `#query` GitHub reference directly preceding `caret`,
/// rejecting Markdown headings (`##`), mid-word `#`, code fences, and inline code.
pub(crate) fn hash_ref_at(text: &str, caret: usize) -> Option<HashSpan<'_>> {
    if caret == 0 || caret > text.len() || !text.is_char_boundary(caret) {
        return None;
    }
    for (idx, ch) in text[..caret].char_indices().rev() {
        if ch.is_whitespace() {
            return None;
        }
        if ch == '#' {
            if !starts_word(text, idx) {
                return None;
            }
            if idx > 0 && text.as_bytes()[idx - 1] == b'#' {
                return None;
            }
            let query = &text[idx + 1..caret];
            if query.chars().any(is_invalid_hash_query_char) {
                return None;
            }
            if is_inside_code_fence(text, idx) || is_inside_inline_code(text, idx, caret) {
                return None;
            }
            return Some(HashSpan {
                start: idx,
                end: caret,
                query,
            });
        }
    }
    None
}

/// Collapsed-selection `#` trigger detection.
pub(crate) fn active_hash_ref_in_selection(
    text: &str,
    selection: Range<usize>,
) -> Option<HashSpan<'_>> {
    if selection.start != selection.end {
        return None;
    }
    hash_ref_at(text, selection.start)
}

/// Whether the `#` picker should be shown for `span`, honoring Esc dismissal.
pub(crate) fn hash_picker_shown(
    span: Option<HashSpan<'_>>,
    dismissed_at: Option<usize>,
    composing: bool,
) -> bool {
    !composing && span.is_some_and(|s| dismissed_at != Some(s.start))
}

/// Replaces `#query` at `selection` with `replacement` (`#123` or `owner/repo#123`)
/// followed by a single space (reusing an existing space after the caret), preserving
/// all surrounding text.
pub(crate) fn replace_hash_ref_at(
    text: &str,
    selection: Range<usize>,
    replacement: &str,
) -> Option<(String, usize)> {
    let span = active_hash_ref_in_selection(text, selection)?;
    let prefix = &text[..span.start];
    let suffix = &text[span.end..];
    let updated = if suffix.starts_with(' ') {
        format!("{prefix}{replacement}{suffix}")
    } else {
        format!("{prefix}{replacement} {suffix}")
    };
    let caret = prefix.len() + replacement.len() + 1;
    Some((updated, caret))
}

/// Compact repository label for a picker row: `repo`, or `owner/repo` when multiple
/// repositories share the same name under different owners.
pub(crate) fn disambiguated_repo_label(owner: &str, repo: &str, repos: &[GitHubRepoRef]) -> String {
    let lower = repo.to_ascii_lowercase();
    let mut owners = HashSet::new();
    for entry in repos {
        if entry.repo.to_ascii_lowercase() == lower {
            owners.insert(entry.owner.to_ascii_lowercase());
        }
    }
    if owners.len() > 1 {
        format!("{owner}/{repo}")
    } else {
        repo.to_owned()
    }
}

fn find_case_insensitive_byte_range(haystack: &str, needle_lower: &str) -> Option<(usize, usize)> {
    if needle_lower.is_empty() {
        return None;
    }
    if haystack.is_ascii() && needle_lower.is_ascii() {
        let lower = haystack.to_ascii_lowercase();
        let start = lower.find(needle_lower)?;
        return Some((start, start + needle_lower.len()));
    }
    // Unicode-safe byte-range search preserving exact UTF-8 boundaries in `haystack`.
    let char_starts: Vec<(usize, char)> = haystack.char_indices().collect();
    let needle_chars: Vec<char> = needle_lower.chars().collect();
    if needle_chars.len() > char_starts.len() {
        return None;
    }
    for i in 0..=char_starts.len() - needle_chars.len() {
        let mut matched = true;
        for (j, &want) in needle_chars.iter().enumerate() {
            let mut lower = char_starts[i + j].1.to_lowercase();
            if lower.next() != Some(want) || lower.next().is_some() {
                matched = false;
                break;
            }
        }
        if matched {
            let start = char_starts[i].0;
            let last = char_starts[i + needle_chars.len() - 1];
            let end = last.0 + last.1.len_utf8();
            return Some((start, end));
        }
    }
    None
}

fn match_title(title: &str, query_lower: &str) -> Option<(u32, Range<usize>)> {
    let (start, end) = find_case_insensitive_byte_range(title, query_lower)?;
    let at_boundary = start == 0
        || title[..start].chars().next_back().is_some_and(|ch| {
            ch.is_whitespace() || matches!(ch, '-' | '_' | '/' | ':' | '(' | '[')
        });
    let score = if at_boundary { 400 } else { 300 };
    Some((score, start..end))
}

/// Deduplicates, filters, and ranks GitHub issues and pull requests for `query`,
/// matching upstream `filterAndRankReferences`.
pub(crate) fn filter_and_rank_references(
    items: &[ReferenceItem],
    query: &str,
    limit: usize,
) -> Vec<RankedReference> {
    let mut seen: HashMap<(String, String, u64), &ReferenceItem> = HashMap::new();
    let mut unique: Vec<&ReferenceItem> = Vec::new();
    for item in items {
        let key = (
            item.owner.to_ascii_lowercase(),
            item.repo.to_ascii_lowercase(),
            item.number,
        );
        if seen.insert(key, item).is_none() {
            unique.push(item);
        }
    }

    let trimmed = query.trim();
    if trimmed.is_empty() {
        unique.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| b.number.cmp(&a.number))
        });
        return unique
            .into_iter()
            .take(limit)
            .map(|item| RankedReference {
                item: item.clone(),
                number_match: None,
                title_match: None,
            })
            .collect();
    }

    let query_lower = trimmed.to_lowercase();
    let numeric = trimmed.bytes().all(|b| b.is_ascii_digit());
    let mut ranked: Vec<(u32, RankedReference)> = Vec::new();
    for item in unique {
        let num_str = item.number.to_string();
        let mut score = 0u32;
        let mut number_match = None;
        let mut title_match = None;

        if numeric {
            if num_str == trimmed {
                score = 1000;
                number_match = Some(1..1 + num_str.len());
            } else if num_str.starts_with(trimmed) {
                score = 800;
                number_match = Some(1..1 + trimmed.len());
            } else if let Some(idx) = num_str.find(trimmed) {
                score = 600;
                number_match = Some(1 + idx..1 + idx + trimmed.len());
            }
        }

        if let Some((title_score, range)) = match_title(&item.title, &query_lower) {
            score = score.max(title_score);
            title_match = Some(range);
        }

        if score > 0 {
            ranked.push((
                score,
                RankedReference {
                    item: item.clone(),
                    number_match,
                    title_match,
                },
            ));
        }
    }

    ranked.sort_by(|(sa, a), (sb, b)| {
        sb.cmp(sa)
            .then_with(|| b.item.updated_at.cmp(&a.item.updated_at))
            .then_with(|| b.item.number.cmp(&a.item.number))
    });

    ranked.into_iter().take(limit).map(|(_, row)| row).collect()
}

pub(crate) fn reference_icon_and_tone(item: &ReferenceItem) -> (&'static str, &'static str) {
    match (item.kind, item.state.as_str()) {
        (ReferenceKind::Pull, "open") => ("GitPullRequestIcon", "success"),
        (ReferenceKind::Pull, "draft") => ("GitPullRequestIcon", "text-tertiary"),
        (ReferenceKind::Pull, "merged") => ("GitPullRequestIcon", "project-icon-purple"),
        (ReferenceKind::Pull, _) => ("GitPullRequestIcon", "danger"),
        (ReferenceKind::Issue, "open") => ("CheckmarkCircle02Icon", "success"),
        (ReferenceKind::Issue, "completed") => ("CheckmarkCircle02Icon", "project-icon-purple"),
        (ReferenceKind::Issue, _) => ("CancelCircleIcon", "text-tertiary"),
    }
}

fn render_highlighted_text(
    text: &str,
    range: Option<&Range<usize>>,
    text_color: gpui::Hsla,
    t: Theme,
) -> Div {
    let Some(r) = range.filter(|r| {
        r.start < r.end
            && r.end <= text.len()
            && text.is_char_boundary(r.start)
            && text.is_char_boundary(r.end)
    }) else {
        return div()
            .min_w_0()
            .truncate()
            .text_color(text_color)
            .child(SharedString::from(text.to_owned()));
    };

    let prefix = &text[..r.start];
    let hit = &text[r.start..r.end];
    let suffix = &text[r.end..];
    row()
        .min_w_0()
        .overflow_hidden()
        .when(!prefix.is_empty(), |d| {
            d.child(
                div()
                    .flex_shrink_0()
                    .text_color(text_color)
                    .child(SharedString::from(prefix.to_owned())),
            )
        })
        .child(
            div()
                .flex_shrink_0()
                .px(px(1.5))
                .rounded(px(3.))
                .bg(t.c("match"))
                .text_color(t.c("text-primary"))
                .child(SharedString::from(hit.to_owned())),
        )
        .when(!suffix.is_empty(), |d| {
            d.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(text_color)
                    .child(SharedString::from(suffix.to_owned())),
            )
        })
}

impl Workbench {
    pub(super) fn has_github_ref_targets(&self) -> bool {
        self.live.is_some() && !self.git_github_repositories().is_empty()
    }

    pub(super) fn active_hash_span_at_caret(&self, cx: &App) -> Option<(usize, String)> {
        let input = self.composer.input.read(cx);
        if input.is_composing() {
            return None;
        }
        let text = input.text().to_string();
        active_hash_ref_in_selection(&text, input.selected_range())
            .map(|span| (span.start, span.query.to_owned()))
    }

    pub(super) fn hash_ref_inline_open(&self, cx: &App) -> bool {
        if self.composer.open_menu != Some(ComposerMenu::GithubRef)
            || !self.has_github_ref_targets()
            || self.composer.is_composing(cx)
        {
            return false;
        }
        let text = self.composer.value(cx);
        let selection = self.composer.input.read(cx).selected_range();
        let span = active_hash_ref_in_selection(&text, selection);
        hash_picker_shown(span, self.composer.hash_picker.dismissed_at, false)
    }

    /// Queries the active GitHub repositories when the `#` reference picker opens or
    /// its query/filter changes. Returns `true` when the `#` trigger is active and eligible.
    pub(super) fn sync_hash_ref_menu(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let selection = self.composer.input.read(cx).selected_range();
        let span = active_hash_ref_in_selection(text, selection);
        if let Some(active_span) = span
            && self
                .composer
                .hash_picker
                .dismissed_at
                .is_some_and(|at| at != active_span.start)
        {
            self.composer.hash_picker.dismissed_at = None;
        }
        if self.live.is_none()
            || !hash_picker_shown(
                span,
                self.composer.hash_picker.dismissed_at,
                self.composer.is_composing(cx),
            )
        {
            if span.is_none() {
                self.composer.hash_picker.dismissed_at = None;
            }
            return false;
        }
        let query = span.expect("checked above").query.trim().to_owned();
        let workspace = self
            .sessions
            .get(self.active)
            .and_then(|s| s.workspace_folder())
            .unwrap_or("")
            .to_owned();
        let next_bound = (self.active, workspace);
        if self.composer.hash_picker.bound_key.as_ref() != Some(&next_bound) {
            if self.services_ready() {
                self.composer.hash_picker.bound_key = Some(next_bound);
            }
            self.ensure_git_pane(window, cx);
        }
        let repos = self.git_github_repositories();
        if repos.is_empty() {
            return false;
        }
        if let Some(filter) = &self.composer.hash_picker.repo_filter
            && !repos
                .iter()
                .any(|r| r.same_repo(&filter.owner, &filter.repo))
        {
            self.composer.hash_picker.repo_filter = None;
        }
        let scope_slug = self
            .composer
            .hash_picker
            .repo_filter
            .as_ref()
            .map(GitHubRepoRef::slug)
            .unwrap_or_else(|| "*".to_owned());
        let query_key = format!("{}:{scope_slug}:{query}", self.active);
        if self.composer.hash_picker.last_query_key.as_deref() != Some(query_key.as_str()) {
            self.composer.hash_picker.last_query_key = Some(query_key);
            self.composer.hash_picker.reset_highlight();
            if let Some(repo) = self.composer.hash_picker.repo_filter.clone() {
                self.search_git_references_for(&repo.owner, &repo.repo, &query, cx);
            } else {
                self.search_git_references(&query, cx);
            }
        }
        true
    }

    pub(super) fn dismiss_hash_ref_menu(&mut self, cx: &App) {
        if let Some((start, _)) = self.active_hash_span_at_caret(cx) {
            self.composer.hash_picker.dismissed_at = Some(start);
        }
        if self.composer.open_menu == Some(ComposerMenu::GithubRef) {
            self.composer.open_menu = None;
        }
        self.composer.hash_picker.reset_highlight();
    }

    pub(super) fn close_hash_ref_menu_quiet(&mut self) {
        if self.composer.open_menu == Some(ComposerMenu::GithubRef) {
            self.composer.open_menu = None;
            self.composer.hash_picker.reset_highlight();
        }
    }

    pub(super) fn set_hash_ref_repo_filter(
        &mut self,
        repo: Option<GitHubRepoRef>,
        cx: &mut Context<Self>,
    ) {
        self.composer.hash_picker.repo_filter = repo.clone();
        self.composer.hash_picker.last_query_key = None;
        self.composer.hash_picker.reset_highlight();
        let query = self
            .active_hash_span_at_caret(cx)
            .map(|(_, q)| q)
            .unwrap_or_default();
        let scope_slug = repo
            .as_ref()
            .map(GitHubRepoRef::slug)
            .unwrap_or_else(|| "*".to_owned());
        self.composer.hash_picker.last_query_key =
            Some(format!("{}:{scope_slug}:{}", self.active, query.trim()));
        if let Some(target) = repo {
            self.search_git_references_for(&target.owner, &target.repo, &query, cx);
        } else {
            self.search_git_references(&query, cx);
        }
        cx.notify();
    }

    pub(super) fn retry_hash_ref_search(&mut self, cx: &mut Context<Self>) {
        let filter = self.composer.hash_picker.repo_filter.clone();
        self.set_hash_ref_repo_filter(filter, cx);
    }

    pub(super) fn hash_ref_rows(&self, cx: &App) -> Vec<RankedReference> {
        let query = self
            .active_hash_span_at_caret(cx)
            .map(|(_, q)| q)
            .unwrap_or_default();
        let refs = self.git_reference_search();
        let items: Vec<ReferenceItem> = if let Some(filter) = &self.composer.hash_picker.repo_filter
        {
            refs.items
                .iter()
                .filter(|item| filter.same_repo(&item.owner, &item.repo))
                .cloned()
                .collect()
        } else {
            refs.items.clone()
        };
        filter_and_rank_references(&items, &query, GITHUB_REF_LIMIT)
    }

    pub(super) fn step_hash_ref_inline(
        &mut self,
        down: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.composer.editor_focused(window, cx) && self.hash_ref_inline_open(cx) {
            let count = self.hash_ref_rows(cx).len();
            if self.composer.hash_picker.step_highlight(count, down) {
                cx.stop_propagation();
                cx.notify();
                return true;
            }
        }
        false
    }

    pub(super) fn accept_hash_ref_inline(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.composer.editor_focused(window, cx) || !self.hash_ref_inline_open(cx) {
            return false;
        }
        let rows = self.hash_ref_rows(cx);
        if rows.is_empty() {
            return false;
        }
        let idx = self.composer.hash_picker.highlighted(rows.len());
        let row = rows[idx].clone();
        self.accept_hash_ref_row(&row, window, cx)
    }

    pub(super) fn accept_hash_ref_click(
        &mut self,
        active: usize,
        revision: u64,
        click_token: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.active != active
            || self.composer.open_menu != Some(ComposerMenu::GithubRef)
            || self.composer.hash_picker.revision() != revision
            || !self.hash_ref_inline_open(cx)
        {
            return false;
        }
        let rows = self.hash_ref_rows(cx);
        let Some(row) = rows.into_iter().find(|r| r.click_token() == click_token) else {
            return false;
        };
        self.accept_hash_ref_row(&row, window, cx)
    }

    fn accept_hash_ref_row(
        &mut self,
        row: &RankedReference,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.composer.is_composing(cx) {
            return false;
        }
        let text = self.composer.value(cx);
        let selection = self.composer.input.read(cx).selected_range();
        let current_repo = self.live_git.active_github_repo();
        let token = row.item.insertion_text(current_repo.as_ref());
        let Some((updated, caret)) = replace_hash_ref_at(&text, selection, &token) else {
            return false;
        };
        self.composer.hash_picker.clear_dismissed();
        self.composer
            .set_value_with_selection(updated, caret..caret, window, cx);
        self.composer.open_menu = None;
        self.composer.focus(window, cx);
        cx.notify();
        true
    }

    /// Renders the `#` GitHub issue/PR picker popover matching upstream
    /// `GitHubRefHeading` + `GitHubRefItem` + `GitHubRefFooter`.
    pub(super) fn render_hash_ref_popover(
        &self,
        width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = self.theme;
        let state = &self.composer.hash_picker;
        let repos = self.git_github_repositories();
        let current_repo = self.live_git.active_github_repo();
        let search = self.git_reference_search();
        let rows = self.hash_ref_rows(cx);
        let highlighted = state.highlighted(rows.len());
        let scroll = state.scroll();
        let revision = state.revision();
        let active = self.active;
        let multi_repo = repos.len() > 1;
        let has_query = self
            .active_hash_span_at_caret(cx)
            .is_some_and(|(_, q)| !q.trim().is_empty());

        let repo_meta = if let Some(filter) = &state.repo_filter {
            filter.slug()
        } else if multi_repo {
            if t.zh {
                format!("{} 个仓库", repos.len())
            } else {
                format!("{} repositories", repos.len())
            }
        } else {
            repos.first().map(GitHubRepoRef::slug).unwrap_or_default()
        };

        let header = row()
            .w_full()
            .h(px(26.))
            .px(px(8.))
            .gap(px(8.))
            .justify_between()
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Issues & pull requests", "Issue 与拉取请求")),
            )
            .child(
                row()
                    .min_w_0()
                    .gap(px(6.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(MONO_FONT)
                            .text_size(px(11.))
                            .text_color(t.c("text-tertiary"))
                            .child(SharedString::from(repo_meta)),
                    )
                    .when(search.loading && !rows.is_empty(), |el| {
                        el.child(icon("RefreshIcon", 11., t.c("text-tertiary")))
                    }),
            );

        let mut panel = col().gap(px(2.)).child(header);

        // Multi-repo quick filter chips (All / individual repo via search_git_references_for).
        if multi_repo {
            let mut chips = row().w_full().flex_wrap().px(px(6.)).pb(px(4.)).gap(px(4.));
            let all_selected = state.repo_filter.is_none();
            chips = chips.child(
                div()
                    .id("composer-gh-ref-repo-all")
                    .role(Role::Button)
                    .px(px(7.))
                    .py(px(2.))
                    .rounded(px(999.))
                    .cursor_pointer()
                    .text_size(px(11.))
                    .bg(t.c(if all_selected {
                        "control-on-tint"
                    } else {
                        "bg-subtle"
                    }))
                    .text_color(t.c(if all_selected {
                        "control-on"
                    } else {
                        "text-tertiary"
                    }))
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_mouse_down(gpui::MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_hash_ref_repo_filter(None, cx);
                    }))
                    .child(t.tr("All", "全部")),
            );
            for (idx, repo) in repos.iter().enumerate() {
                let label = disambiguated_repo_label(&repo.owner, &repo.repo, &repos);
                let selected = state
                    .repo_filter
                    .as_ref()
                    .is_some_and(|f| f.same_repo(&repo.owner, &repo.repo));
                let repo_target = repo.clone();
                chips = chips.child(
                    div()
                        .id(("composer-gh-ref-repo", idx))
                        .role(Role::Button)
                        .max_w(px(140.))
                        .px(px(7.))
                        .py(px(2.))
                        .rounded(px(999.))
                        .cursor_pointer()
                        .truncate()
                        .text_size(px(11.))
                        .bg(t.c(if selected {
                            "control-on-tint"
                        } else {
                            "bg-subtle"
                        }))
                        .text_color(t.c(if selected {
                            "control-on"
                        } else {
                            "text-tertiary"
                        }))
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_mouse_down(gpui::MouseButton::Left, |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_hash_ref_repo_filter(Some(repo_target.clone()), cx);
                        }))
                        .child(SharedString::from(label)),
                );
            }
            panel = panel.child(chips);
        }

        if !rows.is_empty() {
            let mut list = col().w_full().gap(px(1.));
            for (idx, entry) in rows.iter().enumerate() {
                let is_highlighted = idx == highlighted;
                let (glyph, tone) = reference_icon_and_tone(&entry.item);
                let num_text = entry.item.short_label();
                let repo_label = multi_repo
                    .then(|| disambiguated_repo_label(&entry.item.owner, &entry.item.repo, &repos));
                let is_current = multi_repo
                    && current_repo
                        .as_ref()
                        .is_some_and(|c| c.same_repo(&entry.item.owner, &entry.item.repo));
                let click_token = entry.click_token();
                let copy_url = entry.item.url.clone();
                let full_tip = SharedString::from(if multi_repo {
                    format!(
                        "{}{} {}",
                        entry.item.repo_slug(),
                        num_text,
                        entry.item.title
                    )
                } else {
                    format!("{num_text} {}", entry.item.title)
                });
                list = list.child(
                    row()
                        .id(("composer-gh-ref-item", idx))
                        .role(Role::ListBoxOption)
                        .aria_label(full_tip.clone())
                        .aria_selected(is_highlighted)
                        .w_full()
                        .min_h(px(30.))
                        .px(px(8.))
                        .py(px(3.))
                        .gap(px(7.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .when(is_highlighted, |d| {
                            d.bg(t.c("bg-hover")).aria_active_descendant()
                        })
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .tooltip(move |window, cx| Tooltip::new(full_tip.clone()).build(window, cx))
                        .on_mouse_down(gpui::MouseButton::Left, |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.accept_hash_ref_click(active, revision, &click_token, window, cx);
                        }))
                        .child(icon(glyph, 14., t.c(tone)))
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_family(MONO_FONT)
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .child(render_highlighted_text(
                                    &num_text,
                                    entry.number_match.as_ref(),
                                    t.c("text-secondary"),
                                    t,
                                )),
                        )
                        .child(div().min_w_0().flex_1().text_size(px(12.5)).child(
                            render_highlighted_text(
                                &entry.item.title,
                                entry.title_match.as_ref(),
                                t.c("text-primary"),
                                t,
                            ),
                        ))
                        .when_some(repo_label, |el, label| {
                            el.child(
                                row()
                                    .max_w(px(128.))
                                    .flex_shrink_0()
                                    .gap(px(4.))
                                    .child(icon("GitBranchIcon", 11., t.c("text-tertiary")))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(11.))
                                            .font_weight(if is_current {
                                                FontWeight::MEDIUM
                                            } else {
                                                FontWeight::NORMAL
                                            })
                                            .text_color(t.c(if is_current {
                                                "text-secondary"
                                            } else {
                                                "text-tertiary"
                                            }))
                                            .child(SharedString::from(label)),
                                    ),
                            )
                        })
                        .child(
                            div()
                                .id(("composer-gh-ref-copy", idx))
                                .role(Role::Button)
                                .aria_label(t.tr("Copy link", "复制链接"))
                                .size(px(20.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .flex_shrink_0()
                                .rounded(px(4.))
                                .hover(|s| s.bg(t.c("shell-chip")))
                                .on_mouse_down(gpui::MouseButton::Left, |_, window, cx| {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        copy_url.clone(),
                                    ));
                                    this.notice(this.theme.tr("Copied link", "已复制链接"), cx);
                                }))
                                .child(icon("Copy01Icon", 12., t.c("text-tertiary"))),
                        ),
                );
            }

            panel = panel.child(
                div()
                    .relative()
                    .w_full()
                    .max_h(px(240.))
                    .child(
                        div()
                            .id("composer-gh-ref-list")
                            .role(Role::ListBox)
                            .aria_label(t.tr("Issues & pull requests", "Issue 与拉取请求"))
                            .track_scroll(scroll)
                            .max_h(px(240.))
                            .overflow_y_scroll()
                            .child(list),
                    )
                    .child(scrollbar("composer-gh-ref-scroll", scroll, t)),
            );
        }

        // Footer: keyboard hints when rows exist, else loading / unavailable / empty guidance.
        let footer =
            if !rows.is_empty() {
                row()
                    .w_full()
                    .mx(px(4.))
                    .px(px(6.))
                    .pt(px(6.))
                    .pb(px(4.))
                    .gap(px(8.))
                    .justify_between()
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .text_size(px(11.))
                    .text_color(t.c("text-tertiary"))
                    .child(
                        row()
                            .flex_shrink_0()
                            .gap(px(10.))
                            .child(t.tr("↑↓ Move", "↑↓ 移动"))
                            .child(t.tr("↵ Insert", "↵ 插入"))
                            .child(t.tr("Esc Close", "Esc 关闭")),
                    )
                    .when(search.partial_failure, |el| {
                        el.child(div().min_w_0().truncate().text_color(t.c("warning")).child(
                            t.tr("Some repositories could not be loaded", "部分仓库未能加载"),
                        ))
                    })
                    .when(!search.partial_failure && multi_repo, |el| {
                        el.child(div().min_w_0().truncate().child(
                            t.tr("Cross-repo inserts owner/repo#N", "跨仓库插入 owner/repo#N"),
                        ))
                    })
            } else if search.loading {
                row()
                    .px(px(10.))
                    .py(px(8.))
                    .gap(px(6.))
                    .text_size(px(12.))
                    .text_color(t.c("text-tertiary"))
                    .child(icon("RefreshIcon", 13., t.c("text-tertiary")))
                    .child(if has_query {
                        t.tr(
                            "Searching issues & pull requests…",
                            "正在搜索 Issue 与拉取请求…",
                        )
                    } else {
                        t.tr(
                            "Loading recent issues & pull requests…",
                            "正在加载近期 Issue 与拉取请求…",
                        )
                    })
            } else if let Some(reason) = search.unavailable {
                let (msg, color, retryable) = match reason {
                    ReferenceUnavailableReason::GhMissing => (
                        t.tr(
                            "Install GitHub CLI (gh) to search issues and PRs.",
                            "请先安装 GitHub CLI (gh) 以搜索 Issue 与 PR。",
                        ),
                        t.c("text-tertiary"),
                        false,
                    ),
                    ReferenceUnavailableReason::GhSignedOut => (
                        t.tr(
                            "Sign in with `gh auth login` to search issues and PRs.",
                            "请先运行 `gh auth login` 登录 GitHub CLI。",
                        ),
                        t.c("text-tertiary"),
                        false,
                    ),
                    ReferenceUnavailableReason::Timeout => (
                        t.tr("Search timed out. Try again.", "搜索超时，请重试。"),
                        t.c("danger"),
                        true,
                    ),
                    ReferenceUnavailableReason::Failed => (
                        t.tr("Could not load issues and PRs.", "无法加载 Issue 与 PR。"),
                        t.c("danger"),
                        true,
                    ),
                };
                row()
                    .w_full()
                    .px(px(10.))
                    .py(px(8.))
                    .gap(px(8.))
                    .justify_between()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .text_size(px(12.))
                            .text_color(color)
                            .child(msg),
                    )
                    .when(retryable, |el| {
                        el.child(
                            div()
                                .id("composer-gh-ref-retry")
                                .role(Role::Button)
                                .px(px(8.))
                                .py(px(3.))
                                .rounded(px(5.))
                                .cursor_pointer()
                                .bg(t.c("bg-subtle"))
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .text_size(px(11.5))
                                .text_color(t.c("text-primary"))
                                .on_mouse_down(gpui::MouseButton::Left, |_, window, cx| {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.retry_hash_ref_search(cx);
                                }))
                                .child(t.tr("Retry", "重试")),
                        )
                    })
            } else {
                row()
                    .px(px(10.))
                    .py(px(8.))
                    .text_size(px(12.))
                    .text_color(t.c("text-tertiary"))
                    .child(if has_query {
                        t.tr(
                            "No matching issues or pull requests",
                            "没有匹配的 Issue 或拉取请求",
                        )
                    } else {
                        t.tr(
                            "No recent issues or pull requests",
                            "暂无近期 Issue 或拉取请求",
                        )
                    })
            };

        panel = panel.child(footer);

        self.render_popup_surface(
            ComposerMenu::GithubRef,
            "composer-menu-github-ref",
            gpui::Anchor::BottomLeft,
            (width - 20.).clamp(300., 560.),
            panel,
            cx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_item(
        kind: ReferenceKind,
        owner: &str,
        repo: &str,
        number: u64,
        title: &str,
        updated_at: u64,
    ) -> ReferenceItem {
        let seg = match kind {
            ReferenceKind::Pull => "pull",
            ReferenceKind::Issue => "issues",
        };
        ReferenceItem {
            kind,
            owner: owner.to_owned(),
            repo: repo.to_owned(),
            number,
            title: title.to_owned(),
            url: format!("https://github.com/{owner}/{repo}/{seg}/{number}"),
            state: "open".to_owned(),
            updated_at,
        }
    }

    #[test]
    fn hash_trigger_guards_headings_midword_code_fences_and_inline_code() {
        assert_eq!(
            hash_ref_at("#42", 3),
            Some(HashSpan {
                start: 0,
                end: 3,
                query: "42",
            })
        );
        assert_eq!(
            hash_ref_at("fix #pr", 7),
            Some(HashSpan {
                start: 4,
                end: 7,
                query: "pr",
            })
        );
        // CJK prefix starts a new word cleanly.
        let cjk = "修复#12";
        assert_eq!(
            hash_ref_at(cjk, cjk.len()),
            Some(HashSpan {
                start: "修复".len(),
                end: cjk.len(),
                query: "12",
            })
        );
        // Markdown headings and mid-word '#' are rejected.
        assert_eq!(hash_ref_at("## Heading", 2), None);
        assert_eq!(hash_ref_at("# Heading", 9), None);
        assert_eq!(hash_ref_at("foo#12", 6), None);
        assert_eq!(hash_ref_at("#foo/bar", 8), None);
        // Inline code and fenced code suppress '#' triggers.
        assert_eq!(hash_ref_at("see `#42`", 8), None);
        let fenced = "```md\n#42";
        assert_eq!(hash_ref_at(fenced, fenced.len()), None);
        let after_fence = "```md\ncode\n```\n#42";
        assert_eq!(
            hash_ref_at(after_fence, after_fence.len()),
            Some(HashSpan {
                start: after_fence.len() - 3,
                end: after_fence.len(),
                query: "42",
            })
        );
    }

    #[test]
    fn replace_hash_ref_preserves_surrounding_text_and_single_trailing_space() {
        let text = "Please review #4 before release";
        let caret = "Please review #4".len();
        let (next, new_caret) = replace_hash_ref_at(text, caret..caret, "#42").unwrap();
        assert_eq!(next, "Please review #42 before release");
        assert_eq!(new_caret, "Please review #42 ".len());

        let at_end = "check #aut";
        let (next2, caret2) =
            replace_hash_ref_at(at_end, at_end.len()..at_end.len(), "octo/kettu#99").unwrap();
        assert_eq!(next2, "check octo/kettu#99 ");
        assert_eq!(caret2, next2.len());
    }

    #[test]
    fn ranks_exact_prefix_substring_number_and_title_matches_with_dedup_and_disambiguation() {
        let items = vec![
            sample_item(
                ReferenceKind::Pull,
                "octo",
                "kettu",
                120,
                "Refactor auth",
                100,
            ),
            sample_item(ReferenceKind::Issue, "octo", "kettu", 12, "Auth crash", 200),
            sample_item(ReferenceKind::Issue, "octo", "kettu", 12, "Duplicate", 999),
            sample_item(
                ReferenceKind::Pull,
                "acme",
                "kettu",
                512,
                "Sidebar badge",
                300,
            ),
            sample_item(ReferenceKind::Pull, "octo", "docs", 8, "Fix 12 typo", 400),
        ];

        let ranked = filter_and_rank_references(&items, "12", 10);
        let nums: Vec<u64> = ranked.iter().map(|r| r.item.number).collect();
        assert_eq!(nums, vec![12, 120, 512, 8]);
        assert_eq!(ranked[0].number_match, Some(1..3));
        assert_eq!(ranked[1].number_match, Some(1..3));
        assert_eq!(ranked[2].number_match, Some(2..4));
        assert_eq!(ranked[3].title_match, Some(4..6));

        let repos = vec![
            GitHubRepoRef {
                owner: "octo".into(),
                repo: "kettu".into(),
            },
            GitHubRepoRef {
                owner: "acme".into(),
                repo: "kettu".into(),
            },
            GitHubRepoRef {
                owner: "octo".into(),
                repo: "docs".into(),
            },
        ];
        assert_eq!(
            disambiguated_repo_label("octo", "kettu", &repos),
            "octo/kettu"
        );
        assert_eq!(disambiguated_repo_label("octo", "docs", &repos), "docs");
    }

    #[test]
    fn hash_picker_state_steps_wraps_resets_revision_and_honors_dismiss_lifecycle() {
        let mut state = HashPickerState::default();
        assert!(!state.step_highlight(0, true));
        assert_eq!(state.highlighted(3), 0);

        assert!(state.step_highlight(3, true));
        assert_eq!(state.highlighted(3), 1);
        assert!(state.step_highlight(3, true));
        assert_eq!(state.highlighted(3), 2);
        assert!(state.step_highlight(3, true));
        assert_eq!(state.highlighted(3), 0);
        assert!(state.step_highlight(3, false));
        assert_eq!(state.highlighted(3), 2);

        let rev_before = state.revision();
        state.reset_highlight();
        assert_eq!(state.highlighted(3), 0);
        assert_ne!(state.revision(), rev_before);

        // Dismissed `#` stays hidden at the same start offset, re-opens at a different `#`.
        let span_a = active_hash_ref_in_selection("fix #4", 6..6);
        assert!(hash_picker_shown(span_a, None, false));
        assert!(!hash_picker_shown(span_a, Some(4), false));
        assert!(!hash_picker_shown(span_a, None, true));
        let span_b = active_hash_ref_in_selection("fix #4 and #9", 13..13);
        assert!(hash_picker_shown(span_b, Some(4), false));

        state.dismissed_at = Some(4);
        state.repo_filter = Some(GitHubRepoRef {
            owner: "octo".into(),
            repo: "kettu".into(),
        });
        state.reset();
        assert_eq!(state.dismissed_at, None);
        assert_eq!(state.repo_filter, None);
    }
}
