//! Line-level file review comments, draft preservation, and structured quote formatting.
//! Mirrors upstream `file-quote.ts`, `file-comment-pop.tsx`, `file-review-dock.tsx`, and
//! `stores/file-reviews.ts`.

use super::{inside, remap_moved_path, root_file_display_path, root_file_tab_id};
use std::collections::{BTreeSet, HashMap};

/// Character limit before an inline file quote switches to a structured summary excerpt.
pub(crate) const QUOTE_LIMIT: usize = 2_000;
const HEAD_PREVIEW_LINES: usize = 6;
const TAIL_PREVIEW_LINES: usize = 4;
const MAX_SYMBOLS: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileReviewItem {
    pub id: u64,
    pub project_path: String,
    pub root: Option<String>,
    pub path: String,
    pub start_line: u32,
    pub end_line: u32,
    pub text: String,
    pub comment: String,
}

impl FileReviewItem {
    pub(crate) fn tab_id(&self) -> String {
        match &self.root {
            Some(root) => root_file_tab_id(&self.project_path, root, &self.path),
            None => self.path.clone(),
        }
    }

    pub(crate) fn display_path(&self) -> String {
        let tab_id = self.tab_id();
        root_file_display_path(&self.project_path, &tab_id)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ReviewDraftKey {
    tab_id: String,
    start_line: u32,
    end_line: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReviewComposer {
    pub tab_id: String,
    pub root: Option<String>,
    pub path: String,
    pub start_line: u32,
    pub end_line: u32,
    pub text: String,
}

#[derive(Default)]
pub(crate) struct FileReviewState {
    pub items: Vec<FileReviewItem>,
    next_id: u64,
    drafts: HashMap<ReviewDraftKey, String>,
    pub composer: Option<ReviewComposer>,
    pub dock_expanded: bool,
    pub editing_id: Option<u64>,
}

impl FileReviewState {
    pub(crate) fn clear_transient(&mut self) {
        self.composer = None;
        self.editing_id = None;
        self.dock_expanded = false;
    }

    pub(crate) fn clear_all(&mut self) {
        self.items.clear();
        self.drafts.clear();
        self.clear_transient();
    }

    pub(crate) fn open_composer(&mut self, composer: ReviewComposer) -> String {
        let key = ReviewDraftKey {
            tab_id: composer.tab_id.clone(),
            start_line: composer.start_line,
            end_line: composer.end_line,
        };
        let draft = self.drafts.get(&key).cloned().unwrap_or_default();
        self.composer = Some(composer);
        draft
    }

    pub(crate) fn set_draft(&mut self, tab_id: &str, start_line: u32, end_line: u32, body: String) {
        let key = ReviewDraftKey {
            tab_id: tab_id.to_owned(),
            start_line,
            end_line,
        };
        if body.is_empty() {
            self.drafts.remove(&key);
        } else {
            self.drafts.insert(key, body);
        }
    }

    pub(crate) fn clear_draft(&mut self, tab_id: &str, start_line: u32, end_line: u32) {
        self.drafts.remove(&ReviewDraftKey {
            tab_id: tab_id.to_owned(),
            start_line,
            end_line,
        });
    }

    pub(crate) fn add_item(
        &mut self,
        project_path: String,
        target: ReviewComposer,
        comment: String,
    ) -> u64 {
        let trimmed = comment.trim().to_owned();
        self.next_id += 1;
        let id = self.next_id;
        let ReviewComposer {
            root,
            path,
            start_line,
            end_line,
            text,
            ..
        } = target;
        let tab_id = match &root {
            Some(r) => root_file_tab_id(&project_path, r, &path),
            None => path.clone(),
        };
        self.clear_draft(&tab_id, start_line, end_line);
        self.items.push(FileReviewItem {
            id,
            project_path,
            root,
            path,
            start_line,
            end_line: end_line.max(start_line),
            text,
            comment: trimmed,
        });
        id
    }

    pub(crate) fn edit_item(&mut self, id: u64, comment: String) -> bool {
        let trimmed = comment.trim();
        if trimmed.is_empty() {
            return false;
        }
        if let Some(item) = self.items.iter_mut().find(|item| item.id == id) {
            item.comment = trimmed.to_owned();
            return true;
        }
        false
    }

    pub(crate) fn remove_item(&mut self, id: u64) {
        self.items.retain(|item| item.id != id);
        if self.editing_id == Some(id) {
            self.editing_id = None;
        }
        if self.items.is_empty() {
            self.dock_expanded = false;
        }
    }

    pub(crate) fn count_for_tab(&self, tab_id: &str) -> usize {
        self.items
            .iter()
            .filter(|item| item.tab_id() == tab_id)
            .count()
    }

    pub(crate) fn file_count(&self) -> usize {
        let unique: BTreeSet<String> = self.items.iter().map(FileReviewItem::tab_id).collect();
        unique.len()
    }

    pub(crate) fn apply_moves(&mut self, pairs: &[(String, String)]) {
        if pairs.is_empty() {
            return;
        }
        for item in &mut self.items {
            if item.root.is_none() {
                item.path = remap_moved_path(&item.path, pairs);
            }
        }
        if let Some(comp) = &mut self.composer
            && comp.root.is_none()
        {
            comp.path = remap_moved_path(&comp.path, pairs);
            comp.tab_id = comp.path.clone();
        }
        let remapped: HashMap<ReviewDraftKey, String> = self
            .drafts
            .drain()
            .map(|(mut key, value)| {
                if !key.tab_id.contains('\0') {
                    key.tab_id = remap_moved_path(&key.tab_id, pairs);
                }
                (key, value)
            })
            .collect();
        self.drafts = remapped;
    }

    pub(crate) fn apply_removed(&mut self, removed: &[String]) {
        if removed.is_empty() {
            return;
        }
        self.items
            .retain(|item| item.root.is_some() || !removed.iter().any(|r| inside(&item.path, r)));
        if let Some(comp) = &self.composer
            && comp.root.is_none()
            && removed.iter().any(|r| inside(&comp.path, r))
        {
            self.composer = None;
        }
        self.drafts.retain(|key, _| {
            key.tab_id.contains('\0') || !removed.iter().any(|r| inside(&key.tab_id, r))
        });
        if self.items.is_empty() {
            self.dock_expanded = false;
            self.editing_id = None;
        }
    }
}

/// Formats `path#Lstart` or `path#Lstart-end`.
pub(crate) fn line_ref(path: &str, start: u32, end: u32) -> String {
    let hi = end.max(start);
    if hi > start {
        format!("{path}#L{start}-{hi}")
    } else {
        format!("{path}#L{start}")
    }
}

/// Extracts 1-based inclusive lines `[start_line..=end_line]` from `source`, clamped to line count.
pub(crate) fn extract_lines_text(
    source: &str,
    start_line: u32,
    end_line: u32,
) -> Option<(u32, u32, String)> {
    if source.is_empty() {
        return None;
    }
    let lines: Vec<&str> = source
        .split('\n')
        .map(|l| l.trim_end_matches('\r'))
        .collect();
    let total = lines.len() as u32;
    if total == 0 {
        return None;
    }
    let lo = start_line.min(end_line).clamp(1, total);
    let hi = start_line.max(end_line).clamp(lo, total);
    let joined = lines[(lo as usize - 1)..(hi as usize)].join("\n");
    Some((lo, hi, joined))
}

fn ticks(text: &str, least: usize) -> String {
    let mut longest = 0usize;
    let mut current = 0usize;
    for ch in text.chars() {
        if ch == '`' {
            current += 1;
            longest = longest.max(current);
        } else {
            current = 0;
        }
    }
    "`".repeat(least.max(longest + 1))
}

fn inline_code(text: &str) -> String {
    let mark = ticks(text, 1);
    let pad = if text.contains('`') { " " } else { "" };
    format!("{mark}{pad}{text}{pad}{mark}")
}

fn fence_language(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    let ext = match name.rsplit_once('.') {
        Some((_, e)) if !e.is_empty() => e,
        _ => return "text",
    };
    if ext.eq_ignore_ascii_case("svg") {
        return "xml";
    }
    if ext.eq_ignore_ascii_case("mermaid") || ext.eq_ignore_ascii_case("math") {
        return "text";
    }
    if ext
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'#' | b'-'))
    {
        ext
    } else {
        "text"
    }
}

fn extract_symbols(lines: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for line in lines {
        let trimmed = line.trim_start();
        let sym = extract_symbol_from_line(trimmed);
        if let Some(name) = sym
            && !out.iter().any(|existing| existing == &name)
        {
            out.push(name);
            if out.len() >= MAX_SYMBOLS {
                break;
            }
        }
    }
    out
}

fn extract_symbol_from_line(trimmed: &str) -> Option<String> {
    if let Some(rest) = trimmed.strip_prefix('#') {
        let heading = rest.trim_start_matches('#').trim();
        if !heading.is_empty() {
            return Some(heading.to_owned());
        }
    }
    let keywords = [
        "function ",
        "class ",
        "interface ",
        "type ",
        "enum ",
        "fn ",
        "struct ",
        "trait ",
        "impl ",
        "mod ",
        "func ",
        "def ",
    ];
    for kw in keywords {
        if let Some(pos) = trimmed.find(kw) {
            let prefix = &trimmed[..pos];
            if prefix.split_whitespace().all(|tok| {
                matches!(
                    tok,
                    "export"
                        | "default"
                        | "async"
                        | "abstract"
                        | "pub"
                        | "pub(crate)"
                        | "pub(super)"
                        | "const"
                        | "unsafe"
                )
            }) {
                let after = trimmed[pos + kw.len()..].trim_start();
                let name: String = after
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '$')
                    .collect();
                if !name.is_empty() {
                    return Some(name);
                }
            }
        }
    }
    None
}

fn clip_chars(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}

/// Formats a code passage quote with line number header and fenced code block, switching to a
/// structured summary excerpt when `text` exceeds `limit` characters.
fn file_quote(display_path: &str, start: u32, end: u32, text: &str, limit: usize) -> String {
    let hi = end.max(start);
    let target = line_ref(display_path, start, hi);
    let lang = fence_language(display_path);
    let char_len = text.chars().count();
    if char_len > limit {
        let rows: Vec<&str> = text.split('\n').collect();
        let line_count = rows.len().max((hi - start + 1) as usize);
        let symbols = extract_symbols(&rows);
        let mut meta = vec![
            format!("{line_count} lines"),
            format!("{char_len} chars (over {limit}-char inline limit)"),
        ];
        if !symbols.is_empty() {
            meta.push(format!("symbols: {}", symbols.join(", ")));
        }
        let max_excerpt = (limit * 6 / 10).clamp(240, 900);
        let excerpt = if rows.len() > HEAD_PREVIEW_LINES + TAIL_PREVIEW_LINES + 1 {
            let omitted = rows.len() - HEAD_PREVIEW_LINES - TAIL_PREVIEW_LINES;
            let mid = format!("// ... {omitted} lines omitted (read {target}) ...");
            let head = rows[..HEAD_PREVIEW_LINES].join("\n");
            let tail = rows[rows.len() - TAIL_PREVIEW_LINES..].join("\n");
            let space = max_excerpt.saturating_sub(mid.chars().count() + 2);
            let tail_len = tail.chars().count();
            let head_budget = space.saturating_sub(tail_len.min(space * 4 / 10));
            let head = clip_chars(&head, head_budget).trim_end();
            let tail_skip = tail_len.saturating_sub(space.saturating_sub(head.chars().count()));
            let tail = tail.chars().skip(tail_skip).collect::<String>();
            format!("{head}\n{mid}\n{tail}")
        } else {
            let max_head = 480.min(limit / 2).min(max_excerpt);
            format!("{}\n...", clip_chars(text, max_head).trim_end())
        };
        let fence = ticks(&excerpt, 3);
        return format!(
            "{}\nSummary ({}):\n{}{lang} startLine={start}\n{excerpt}\n{fence}",
            inline_code(&target),
            meta.join(" · "),
            fence,
        );
    }
    let fence = ticks(text, 3);
    format!(
        "{}\n{fence}{lang} startLine={start}\n{text}\n{fence}",
        inline_code(&target),
    )
}

/// Formats pending file review items into a single structured prompt for the session composer.
pub(crate) fn format_file_reviews_prompt(items: &[FileReviewItem]) -> String {
    items
        .iter()
        .map(|item| {
            let display = item.display_path();
            let quoted = file_quote(
                &display,
                item.start_line,
                item.end_line,
                &item.text,
                QUOTE_LIMIT,
            );
            format!("{quoted}\n\n{}", item.comment.trim())
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_short_and_summary_file_quotes() {
        let short = file_quote("src/app.rs", 10, 12, "fn main() {}\n```", QUOTE_LIMIT);
        assert!(short.starts_with("`src/app.rs#L10-12`\n````rs startLine=10\n"));
        assert!(short.ends_with("\n````"));

        let mut big = String::from("pub fn render_stage() {\n");
        for i in 0..30 {
            big.push_str(&format!("    let line_{i} = \"{}\";\n", "x".repeat(90)));
        }
        big.push('}');
        let summary = file_quote("src/view.rs", 1, 32, &big, 400);
        assert!(summary.contains("Summary ("));
        assert!(summary.contains("symbols: render_stage"));
        assert!(summary.contains("22 lines omitted (read src/view.rs#L1-32)"));
        assert!(summary.contains("pub fn render_stage()"));
        assert!(summary.ends_with("}\n```"));
    }

    #[test]
    fn preserves_drafts_remaps_moves_and_prunes_deletes() {
        let mut state = FileReviewState::default();
        state.set_draft("src/a.rs", 4, 6, "draft text".into());
        let loaded = state.open_composer(ReviewComposer {
            tab_id: "src/a.rs".into(),
            root: None,
            path: "src/a.rs".into(),
            start_line: 4,
            end_line: 6,
            text: "let x = 1;".into(),
        });
        assert_eq!(loaded, "draft text");

        let id = state.add_item(
            "/repo".into(),
            ReviewComposer {
                tab_id: "src/a.rs".into(),
                root: None,
                path: "src/a.rs".into(),
                start_line: 4,
                end_line: 6,
                text: "let x = 1;".into(),
            },
            "Rename x".into(),
        );
        assert_eq!(state.count_for_tab("src/a.rs"), 1);
        assert_eq!(state.file_count(), 1);
        assert!(state.edit_item(id, "Rename x to count".into()));

        state.apply_moves(&[("src/a.rs".into(), "src/b.rs".into())]);
        assert_eq!(state.items[0].path, "src/b.rs");

        let prompt = format_file_reviews_prompt(&state.items);
        assert!(prompt.contains("`src/b.rs#L4-6`"));
        assert!(prompt.contains("Rename x to count"));

        state.apply_removed(&["src".into()]);
        assert!(state.items.is_empty());
    }
}
