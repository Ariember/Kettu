//! Upstream-aligned comment thread status, stable numbering, Open/Resolved ordering,
//! and visible-element anchor matching across documents, slides, canvases, and sheets.
use std::collections::HashMap;

use gpui::{Context, Hsla};

use crate::{
    Workbench,
    artifacts_live::{
        ArtifactContent, ArtifactDetail, CanvasPage, CommentThread, DetailTab, DiagramPage,
        MarkdownBlock, Sheet, Slide, VersionSummary,
    },
    ui::Theme,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CommentsTab {
    #[default]
    Open,
    Resolved,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ThreadState {
    NotSent,
    Sent,
    NeedsReply,
    Gone,
    Resolved { version: Option<u64> },
}

impl ThreadState {
    pub(crate) fn label(self, t: Theme) -> String {
        match self {
            Self::NotSent => t.tr("Not sent", "未发送").to_owned(),
            Self::Sent => t.tr("Sent", "已发送").to_owned(),
            Self::NeedsReply => t.tr("Needs your reply", "等你回复").to_owned(),
            Self::Gone => t.tr("Element removed", "元素已移除").to_owned(),
            Self::Resolved { version: Some(v) } => {
                if t.zh {
                    format!("解决于 v{v}")
                } else {
                    format!("Resolved in v{v}")
                }
            }
            Self::Resolved { version: None } => t.tr("Resolved", "已解决").to_owned(),
        }
    }

    pub(crate) fn colors(self, t: Theme) -> (Hsla, Hsla) {
        match self {
            Self::NotSent => (t.c("settings-warn-bg"), t.c("settings-warn-ink")),
            Self::NeedsReply => (t.c("kind-document-tint"), t.c("kind-document")),
            Self::Gone => (t.c("danger-tint"), t.c("danger")),
            Self::Resolved { .. } => (t.c("success-tint"), t.c("success")),
            Self::Sent => (t.c("bg-subtle"), t.c("text-secondary")),
        }
    }
}

/// Derives which version was latest when `at_ms` happened, matching upstream `versionAt`.
pub(crate) fn version_at(versions: &[VersionSummary], at_ms: i64) -> Option<u64> {
    if versions.is_empty() {
        return None;
    }
    versions
        .iter()
        .find(|v| v.created_at <= at_ms)
        .or_else(|| versions.last())
        .map(|v| v.version)
}

pub(crate) fn thread_state(thread: &CommentThread, versions: &[VersionSummary]) -> ThreadState {
    if thread.resolved {
        return ThreadState::Resolved {
            version: thread.resolved_at.and_then(|at| version_at(versions, at)),
        };
    }
    if thread.anchor_missing {
        return ThreadState::Gone;
    }
    if thread.sent_at.is_none() {
        return ThreadState::NotSent;
    }
    if thread.comments.last().is_some_and(|c| c.by_agent) {
        return ThreadState::NeedsReply;
    }
    ThreadState::Sent
}

/// Assigns stable 1-based pin numbers in thread order (oldest first).
pub(crate) fn thread_numbers(threads: &[CommentThread]) -> HashMap<String, usize> {
    threads
        .iter()
        .enumerate()
        .map(|(i, thread)| (thread.id.clone(), i + 1))
        .collect()
}

/// Open threads sorted with `NeedsReply` first, then newest activity descending.
pub(crate) fn open_order(threads: &[CommentThread]) -> Vec<&CommentThread> {
    let mut open: Vec<&CommentThread> = threads.iter().filter(|t| !t.resolved).collect();
    open.sort_by(|a, b| {
        let rank = |t: &CommentThread| {
            if matches!(thread_state(t, &[]), ThreadState::NeedsReply) {
                0_u8
            } else {
                1_u8
            }
        };
        let last_ts = |t: &CommentThread| t.comments.last().map(|c| c.created_at).unwrap_or(0);
        rank(a)
            .cmp(&rank(b))
            .then_with(|| last_ts(b).cmp(&last_ts(a)))
    });
    open
}

/// Resolved threads sorted newest-resolved first.
pub(crate) fn resolved_order(threads: &[CommentThread]) -> Vec<&CommentThread> {
    let mut resolved: Vec<&CommentThread> = threads.iter().filter(|t| t.resolved).collect();
    resolved.sort_by_key(|t| std::cmp::Reverse(t.resolved_at.unwrap_or(0)));
    resolved
}

fn fold_words(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Maps a document comment thread onto a visible Markdown block index.
pub(crate) fn match_doc_block_index(
    blocks: &[MarkdownBlock],
    thread: &CommentThread,
) -> Option<usize> {
    if thread.anchor_missing || thread.anchor_path != "document.md" {
        return None;
    }
    if let Some(offset) = thread.anchor_offset {
        let target = offset as usize;
        if let Some(idx) = blocks.iter().position(|b| b.offset() == target) {
            return Some(idx);
        }
        if let Some(idx) = blocks
            .iter()
            .position(|b| target >= b.offset() && target <= b.end_offset())
        {
            return Some(idx);
        }
    }
    let needle = fold_words(&thread.anchor_text);
    if needle.is_empty() {
        return None;
    }
    let lead: String = needle.chars().take(24).collect();
    if let Some(tag) = thread.anchor_tag.as_deref()
        && let Some(idx) = blocks.iter().position(|b| {
            b.tag() == tag && {
                let hay = fold_words(b.plain_text());
                hay.starts_with(&needle) || hay.starts_with(&lead) || hay.contains(&needle)
            }
        })
    {
        return Some(idx);
    }
    blocks.iter().position(|b| {
        let hay = fold_words(b.plain_text());
        hay.starts_with(&needle) || hay.starts_with(&lead) || hay.contains(&needle)
    })
}

pub(crate) fn match_slide_index(slides: &[Slide], thread: &CommentThread) -> Option<usize> {
    if thread.anchor_missing {
        return None;
    }
    let num = thread.anchor_page_number?;
    slides.iter().position(|s| s.index == num)
}

pub(crate) fn match_canvas_page_index(
    pages: &[CanvasPage],
    thread: &CommentThread,
) -> Option<usize> {
    if thread.anchor_missing {
        return None;
    }
    if let Some(num) = thread.anchor_page_number
        && num >= 1
        && num <= pages.len()
    {
        return Some(num - 1);
    }
    if !thread.anchor_path.is_empty()
        && let Some(idx) = pages.iter().position(|p| p.file == thread.anchor_path)
    {
        return Some(idx);
    }
    if let Some(name) = thread.anchor_page_name.as_deref()
        && let Some(idx) = pages.iter().position(|p| p.name == name)
    {
        return Some(idx);
    }
    None
}

pub(crate) fn match_sheet_index(sheets: &[Sheet], thread: &CommentThread) -> Option<usize> {
    if thread.anchor_missing {
        return None;
    }
    if let Some(name) = thread.anchor_page_name.as_deref()
        && let Some(idx) = sheets.iter().position(|s| s.name == name)
    {
        return Some(idx);
    }
    let num = thread.anchor_page_number?;
    (num >= 1 && num <= sheets.len()).then_some(num - 1)
}

pub(crate) fn match_diagram_page_index(
    pages: &[DiagramPage],
    thread: &CommentThread,
) -> Option<usize> {
    if thread.anchor_missing {
        return None;
    }
    if let Some(name) = thread.anchor_page_name.as_deref()
        && let Some(idx) = pages.iter().position(|p| p.name == name)
    {
        return Some(idx);
    }
    if let Some(num) = thread.anchor_page_number
        && num >= 1
        && num <= pages.len()
    {
        return Some(num - 1);
    }
    if let Some(page) = thread.anchor_page.as_deref()
        && let Some(idx) = pages.iter().position(|p| p.name == page)
    {
        return Some(idx);
    }
    None
}

pub(crate) fn can_locate_thread(
    detail: &ArtifactDetail,
    blocks: Option<&[MarkdownBlock]>,
    thread: &CommentThread,
) -> bool {
    if thread.anchor_missing {
        return false;
    }
    match &detail.content {
        ArtifactContent::Document { .. } => {
            blocks.is_some_and(|b| match_doc_block_index(b, thread).is_some())
        }
        ArtifactContent::Slides { slides, .. } => match_slide_index(slides, thread).is_some(),
        ArtifactContent::Web(web) => {
            thread.anchor_offset.is_some()
                && (thread.anchor_path == web.entry_path
                    || web.html_files.contains(&thread.anchor_path))
        }
        ArtifactContent::Canvas(ov) => match_canvas_page_index(&ov.pages, thread).is_some(),
        ArtifactContent::Sheet { sheets, .. } => match_sheet_index(sheets, thread).is_some(),
        ArtifactContent::Diagram { pages, .. } => match_diagram_page_index(pages, thread).is_some(),
        _ => false,
    }
}

pub(crate) fn thread_matches_current_page(
    detail: &ArtifactDetail,
    selected_slide: usize,
    selected_sheet: usize,
    selected_canvas_page_id: Option<&str>,
    thread: &CommentThread,
) -> bool {
    match &detail.content {
        ArtifactContent::Slides { slides, .. } => match_slide_index(slides, thread)
            .is_some_and(|idx| idx == selected_slide.min(slides.len().saturating_sub(1))),
        ArtifactContent::Canvas(ov) => match_canvas_page_index(&ov.pages, thread)
            .and_then(|idx| ov.pages.get(idx))
            .is_some_and(|page| selected_canvas_page_id == Some(page.id.as_str())),
        ArtifactContent::Sheet { sheets, .. } => match_sheet_index(sheets, thread)
            .is_some_and(|idx| idx == selected_sheet.min(sheets.len().saturating_sub(1))),
        ArtifactContent::Diagram { pages, .. } => match_diagram_page_index(pages, thread)
            .is_some_and(|idx| idx == selected_sheet.min(pages.len().saturating_sub(1))),
        _ => true,
    }
}

impl Workbench {
    /// Navigates the native reader directly to the target element/page of `thread_id`.
    pub(crate) fn locate_live_artifact_thread(&mut self, thread_id: &str, cx: &mut Context<Self>) {
        let Some(detail) = self.live_artifacts.detail.clone() else {
            return;
        };
        let Some(thread) = detail
            .comments
            .as_ref()
            .and_then(|list| list.iter().find(|t| t.id == thread_id))
            .cloned()
        else {
            return;
        };
        self.live_artifacts.focused_thread_id = Some(thread.id.clone());
        self.live_artifacts.side_tab = DetailTab::Comments;
        self.live_artifacts.viewer.inspector = true;
        self.live_artifacts.comments_tab = if thread.resolved {
            CommentsTab::Resolved
        } else {
            CommentsTab::Open
        };
        self.reveal_artifact_frame_thread(&thread, cx);

        match &detail.content {
            ArtifactContent::Document { .. } => {
                if let Some(cache) = &mut self.live_artifacts.markdown_cache
                    && let Some(idx) = match_doc_block_index(&cache.blocks, &thread)
                {
                    cache.ensure_visible(idx);
                    self.live_artifacts.focused_doc_block = Some(idx);
                    self.live_artifacts.doc_scroll.scroll_to_item(idx);
                }
            }
            ArtifactContent::Slides { slides, .. } => {
                if let Some(idx) = match_slide_index(slides, &thread) {
                    self.live_artifacts.selected_slide = idx;
                    self.live_artifacts.slides_grid = false;
                }
            }
            ArtifactContent::Canvas(ov) => {
                if let Some(idx) = match_canvas_page_index(&ov.pages, &thread)
                    && let Some(page) = ov.pages.get(idx)
                {
                    self.live_artifacts.selected_canvas_id = Some(page.canvas_id.clone());
                    self.live_artifacts.selected_canvas_page_id = Some(page.id.clone());
                    self.live_artifacts.selected_canvas_note_id = None;
                }
            }
            ArtifactContent::Sheet { sheets, .. } => {
                if let Some(idx) = match_sheet_index(sheets, &thread) {
                    self.live_artifacts.selected_sheet = idx;
                }
            }
            ArtifactContent::Diagram { pages, .. } => {
                if let Some(idx) = match_diagram_page_index(pages, &thread) {
                    self.live_artifacts.selected_sheet = idx;
                }
            }
            _ => {}
        }
        cx.notify();
    }

    pub(crate) fn jump_to_doc_block(&mut self, block_idx: usize, cx: &mut Context<Self>) {
        if let Some(cache) = &mut self.live_artifacts.markdown_cache
            && block_idx < cache.blocks.len()
        {
            cache.ensure_visible(block_idx);
            self.live_artifacts.focused_doc_block = Some(block_idx);
            self.live_artifacts.doc_scroll.scroll_to_item(block_idx);
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::artifacts_live::{CachedMarkdown, CommentMessage};

    fn thread(
        id: &str,
        resolved: bool,
        resolved_at: Option<i64>,
        sent_at: Option<i64>,
        missing: bool,
        last_by_agent: bool,
    ) -> CommentThread {
        CommentThread {
            id: id.into(),
            resolved,
            resolved_at,
            sent_at,
            sent_to: sent_at.map(|_| "sess-1".into()),
            anchor_text: "Overview".into(),
            anchor_path: "document.md".into(),
            anchor_version: 2,
            anchor_offset: Some(0),
            anchor_tag: Some("h1".into()),
            anchor_page: None,
            anchor_page_number: None,
            anchor_page_name: None,
            anchor_missing: missing,
            comments: vec![CommentMessage {
                n: 0,
                by_agent: last_by_agent,
                by_owner: !last_by_agent,
                created_at: 1000,
                sent_at,
                body: "Body".into(),
            }],
        }
    }

    #[test]
    fn thread_state_and_open_order_match_upstream_semantics() {
        let versions = vec![
            VersionSummary {
                version: 3,
                created_at: 3000,
                by_agent: true,
                note: None,
                size: 100,
            },
            VersionSummary {
                version: 2,
                created_at: 2000,
                by_agent: true,
                note: None,
                size: 90,
            },
            VersionSummary {
                version: 1,
                created_at: 1000,
                by_agent: false,
                note: None,
                size: 80,
            },
        ];

        let t_unsent = thread("thr_1", false, None, None, false, false);
        let t_sent = thread("thr_2", false, None, Some(1500), false, false);
        let t_reply = thread("thr_3", false, None, Some(1500), false, true);
        let t_gone = thread("thr_4", false, None, Some(1500), true, false);
        let t_done = thread("thr_5", true, Some(2500), Some(1500), false, true);

        assert_eq!(thread_state(&t_unsent, &versions), ThreadState::NotSent);
        assert_eq!(thread_state(&t_sent, &versions), ThreadState::Sent);
        assert_eq!(thread_state(&t_reply, &versions), ThreadState::NeedsReply);
        assert_eq!(thread_state(&t_gone, &versions), ThreadState::Gone);
        assert_eq!(
            thread_state(&t_done, &versions),
            ThreadState::Resolved { version: Some(2) }
        );

        let all = vec![t_unsent, t_sent, t_reply, t_gone, t_done];
        let nums = thread_numbers(&all);
        assert_eq!(nums.get("thr_1"), Some(&1));
        assert_eq!(nums.get("thr_5"), Some(&5));

        let ordered = open_order(&all);
        assert_eq!(ordered.len(), 4);
        assert_eq!(ordered[0].id, "thr_3");
    }

    #[test]
    fn doc_block_matching_uses_offset_then_text_fallback_and_ignores_missing() {
        let cache =
            CachedMarkdown::from_markdown("# Intro\n\nRetry semantics paragraph.\n\n## API");
        let mut t_exact = thread("thr_a", false, None, Some(1000), false, false);
        t_exact.anchor_offset = Some(cache.blocks[1].offset() as u64);
        t_exact.anchor_text = "Retry semantics".into();
        assert_eq!(match_doc_block_index(&cache.blocks, &t_exact), Some(1));

        let mut t_shifted = thread("thr_b", false, None, Some(1000), false, false);
        t_shifted.anchor_offset = Some(9999);
        t_shifted.anchor_tag = Some("h2".into());
        t_shifted.anchor_text = "API".into();
        assert_eq!(match_doc_block_index(&cache.blocks, &t_shifted), Some(2));

        let mut t_missing = t_exact.clone();
        t_missing.anchor_missing = true;
        assert_eq!(match_doc_block_index(&cache.blocks, &t_missing), None);
    }

    #[test]
    fn diagram_comment_matching_locating_and_page_filtering() {
        use crate::artifacts_live::{ArtifactSummary, LiveKind};
        use std::sync::Arc;

        let svg = Arc::new(gpui::Image::from_bytes(
            gpui::ImageFormat::Svg,
            b"<svg/>".to_vec(),
        ));
        let pages = vec![
            DiagramPage {
                name: "Overview".into(),
                width: 640,
                height: 360,
                light: svg.clone(),
                dark: svg.clone(),
            },
            DiagramPage {
                name: "Auth Flow".into(),
                width: 640,
                height: 360,
                light: svg.clone(),
                dark: svg,
            },
        ];
        let detail = ArtifactDetail {
            summary: ArtifactSummary {
                id: "art_diagram_1".into(),
                title: "System".into(),
                kind: LiveKind::Diagram,
                project: None,
                project_name: None,
                session_id: None,
                session_title: None,
                agent_id: None,
                version: 1,
                size: 128,
                updated_at: 1000,
                deleted_at: None,
                unseen: false,
                editing: false,
                supported: true,
            },
            version: 1,
            latest_version: 1,
            title: "System".into(),
            files: Vec::new(),
            files_truncated: false,
            content: ArtifactContent::Diagram {
                pages: pages.clone(),
                raw_json: None,
            },
            versions: Vec::new(),
            versions_truncated: false,
            changes: None,
            changes_error: None,
            comments: None,
            comments_truncated: false,
            comments_error: None,
            position: None,
        };

        // Match by page name takes priority over page number.
        let mut by_name = thread("thr_d1", false, None, Some(1000), false, false);
        by_name.anchor_path = "diagram.json".into();
        by_name.anchor_page_name = Some("Auth Flow".into());
        by_name.anchor_page_number = Some(1);
        assert_eq!(match_diagram_page_index(&pages, &by_name), Some(1));
        assert!(can_locate_thread(&detail, None, &by_name));
        assert!(!thread_matches_current_page(&detail, 0, 0, None, &by_name));
        assert!(thread_matches_current_page(&detail, 0, 1, None, &by_name));

        // Match by 1-based page number when page name is absent.
        let mut by_num = thread("thr_d2", false, None, Some(1000), false, false);
        by_num.anchor_path = "diagram.json".into();
        by_num.anchor_page_number = Some(1);
        assert_eq!(match_diagram_page_index(&pages, &by_num), Some(0));
        assert!(can_locate_thread(&detail, None, &by_num));
        assert!(thread_matches_current_page(&detail, 0, 0, None, &by_num));
        assert!(!thread_matches_current_page(&detail, 0, 1, None, &by_num));

        // Match by anchor_page fallback when name/number are absent.
        let mut by_page = thread("thr_d3", false, None, Some(1000), false, false);
        by_page.anchor_path = "diagram.json".into();
        by_page.anchor_page = Some("Auth Flow".into());
        assert_eq!(match_diagram_page_index(&pages, &by_page), Some(1));

        // Out-of-range page numbers and missing anchors are not locatable or matched.
        let mut out_of_range = thread("thr_d4", false, None, Some(1000), false, false);
        out_of_range.anchor_page_number = Some(9);
        assert_eq!(match_diagram_page_index(&pages, &out_of_range), None);
        assert!(!can_locate_thread(&detail, None, &out_of_range));
        assert!(!thread_matches_current_page(
            &detail,
            0,
            0,
            None,
            &out_of_range
        ));

        let mut missing = by_name.clone();
        missing.anchor_missing = true;
        assert_eq!(match_diagram_page_index(&pages, &missing), None);
        assert!(!can_locate_thread(&detail, None, &missing));
    }
}
