//! Live artifacts state, cached Markdown blocks, host responses, and strict token+row coordination.
use std::collections::HashMap;

use gpui::{
    App, AppContext as _, Context, Entity, FocusHandle, Hsla, ScrollHandle, Subscription, Window,
};
use gpui_component::input::{InputEvent, InputState};
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Page, Pane, Workbench, ui::Theme};

pub(crate) mod annotations;
pub(crate) mod capture;
pub(crate) mod comments_ops;
pub(crate) mod deck;
pub(crate) mod editing;
pub(crate) mod export;
pub(crate) mod frame;
pub(crate) mod frame_window;
pub(crate) mod images;
pub(crate) mod import;
pub(crate) mod office;
pub(crate) mod runtime;
pub(crate) mod sync;
pub(crate) mod thumbnails;
pub(crate) mod viewer;

pub(crate) const ARTIFACT_TITLE_MAX_CHARS: usize = 120;
pub(crate) const ARTIFACT_COMMENT_MAX_CHARS: usize = 4_000;
pub(crate) const ARTIFACT_KEEP_DELETED_MS: i64 = 30 * 24 * 60 * 60 * 1000;
pub(crate) const MAX_MARKDOWN_PARSE_BYTES: usize = 64 * 1024;
pub(crate) const MAX_MARKDOWN_BLOCKS: usize = 400;
pub(crate) const MARKDOWN_BATCH_SIZE: usize = 80;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum LiveKind {
    Document,
    Slides,
    Sheet,
    Diagram,
    Canvas,
    Web,
}

impl LiveKind {
    pub(crate) const ALL: [Self; 6] = [
        Self::Document,
        Self::Slides,
        Self::Sheet,
        Self::Diagram,
        Self::Web,
        Self::Canvas,
    ];

    pub(crate) fn idx(self) -> usize {
        match self {
            Self::Document => 0,
            Self::Slides => 1,
            Self::Sheet => 2,
            Self::Web => 3,
            Self::Canvas => 4,
            Self::Diagram => 5,
        }
    }

    pub(crate) fn icon_name(self) -> &'static str {
        match self {
            Self::Document => "File01Icon",
            Self::Slides => "Presentation01Icon",
            Self::Sheet => "GridTableIcon",
            Self::Web => "BrowserIcon",
            Self::Canvas => "PaintBoardIcon",
            Self::Diagram => "Flowchart01Icon",
        }
    }

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Document => t.tr("Document", "文档"),
            Self::Slides => t.tr("Slides", "幻灯片"),
            Self::Sheet => t.tr("Sheet", "表格"),
            Self::Web => t.tr("Page", "页面"),
            Self::Canvas => t.tr("Canvas", "画布"),
            Self::Diagram => t.tr("Diagram", "图"),
        }
    }

    pub(crate) fn tab_label(self, t: Theme) -> &'static str {
        match self {
            Self::Document => t.tr("Documents", "文档"),
            Self::Slides => t.tr("Slides", "幻灯片"),
            Self::Sheet => t.tr("Sheets", "表格"),
            Self::Web => t.tr("Pages", "页面"),
            Self::Canvas => t.tr("Canvases", "画布"),
            Self::Diagram => t.tr("Diagrams", "图"),
        }
    }

    pub(crate) fn colors(self, t: Theme) -> (Hsla, Hsla) {
        match self {
            Self::Document => (t.c("kind-document"), t.c("kind-document-tint")),
            Self::Slides => (t.c("kind-slides"), t.c("kind-slides-tint")),
            Self::Sheet => (t.c("kind-sheet"), t.c("kind-sheet-tint")),
            Self::Web => (t.c("kind-web"), t.c("kind-web-tint")),
            Self::Diagram => (t.c("kind-diagram"), t.c("kind-diagram-tint")),
            Self::Canvas => (t.c("kind-canvas"), t.c("kind-canvas-tint")),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum LiveArrange {
    #[default]
    Recent,
    ByProject,
    BySession,
    Name,
}

impl LiveArrange {
    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Recent => t.tr("Recent", "最近"),
            Self::ByProject => t.tr("By project", "按项目"),
            Self::BySession => t.tr("By session", "按会话"),
            Self::Name => t.tr("Name", "名称"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum DetailTab {
    #[default]
    Versions,
    Comments,
    Files,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ArtifactSummary {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) kind: LiveKind,
    pub(crate) project: Option<String>,
    pub(crate) project_name: Option<String>,
    pub(crate) session_id: Option<String>,
    pub(crate) session_title: Option<String>,
    pub(crate) agent_id: Option<String>,
    pub(crate) version: u64,
    pub(crate) size: u64,
    pub(crate) updated_at: i64,
    pub(crate) deleted_at: Option<i64>,
    pub(crate) unseen: bool,
    pub(crate) editing: bool,
    pub(crate) supported: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ArtifactFile {
    pub(crate) path: String,
    pub(crate) size: u64,
    #[serde(rename = "type")]
    pub(crate) mime_type: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct VersionSummary {
    pub(crate) version: u64,
    pub(crate) created_at: i64,
    pub(crate) by_agent: bool,
    pub(crate) note: Option<String>,
    pub(crate) size: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DocumentAnchor {
    pub(crate) offset: u64,
    pub(crate) tag: String,
    pub(crate) text: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SlideStat {
    pub(crate) value: String,
    pub(crate) label: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SlideImage {
    pub(crate) path: String,
    #[serde(default)]
    pub(crate) alt: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SlideColumn {
    #[serde(default)]
    pub(crate) heading: Option<String>,
    #[serde(default)]
    pub(crate) text: Option<String>,
    #[serde(default)]
    pub(crate) bullets: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Slide {
    pub(crate) index: usize,
    pub(crate) layout: String,
    pub(crate) title: Option<String>,
    pub(crate) subtitle: Option<String>,
    #[serde(default)]
    pub(crate) bullets: Vec<String>,
    pub(crate) quote: Option<String>,
    pub(crate) attribution: Option<String>,
    #[serde(default)]
    pub(crate) stats: Vec<SlideStat>,
    #[serde(default)]
    pub(crate) columns: Vec<String>,
    #[serde(default)]
    pub(crate) rows: Vec<Vec<String>>,
    #[serde(default)]
    pub(crate) image: Option<String>,
    #[serde(default)]
    pub(crate) image_alt: Option<String>,
    #[serde(default)]
    pub(crate) images: Vec<SlideImage>,
    #[serde(default)]
    pub(crate) left_column: Option<SlideColumn>,
    #[serde(default)]
    pub(crate) right_column: Option<SlideColumn>,
    pub(crate) notes: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Sheet {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) headers: Vec<String>,
    #[serde(default)]
    pub(crate) rows: Vec<Vec<String>>,
    pub(crate) total_rows: usize,
    pub(crate) total_cols: usize,
    pub(crate) truncated: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CanvasSheet {
    pub(crate) id: String,
    pub(crate) name: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CanvasPage {
    pub(crate) id: String,
    pub(crate) canvas_id: String,
    pub(crate) canvas_name: String,
    pub(crate) name: String,
    pub(crate) file: String,
    pub(crate) x: i64,
    pub(crate) y: i64,
    pub(crate) width: u64,
    pub(crate) height: u64,
    pub(crate) locked: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CanvasNote {
    #[serde(default)]
    pub(crate) id: String,
    pub(crate) canvas_id: String,
    pub(crate) kind: String,
    pub(crate) color: String,
    pub(crate) text: String,
    pub(crate) done: bool,
    #[serde(default)]
    pub(crate) locked: bool,
    pub(crate) by_agent: bool,
    pub(crate) x: i64,
    pub(crate) y: i64,
    pub(crate) width: u64,
    pub(crate) height: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CanvasOverview {
    pub(crate) source: String,
    pub(crate) legacy: bool,
    #[serde(default)]
    pub(crate) seq: u64,
    #[serde(default)]
    pub(crate) canvases: Vec<CanvasSheet>,
    #[serde(default)]
    pub(crate) pages: Vec<CanvasPage>,
    #[serde(default)]
    pub(crate) notes: Vec<CanvasNote>,
    pub(crate) total_canvases: usize,
    pub(crate) total_pages: usize,
    pub(crate) total_notes: usize,
    pub(crate) truncated: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WebOverview {
    pub(crate) entry_path: String,
    pub(crate) page_title: Option<String>,
    #[serde(default)]
    pub(crate) headings: Vec<String>,
    #[serde(default)]
    pub(crate) text_blocks: Vec<String>,
    #[serde(default)]
    pub(crate) params: Vec<editing::PageParam>,
    #[serde(default)]
    pub(crate) elements: Vec<editing::HtmlElement>,
    #[serde(default)]
    pub(crate) html_files: Vec<String>,
    pub(crate) file_count: usize,
    pub(crate) total_bytes: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ChangeTarget {
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) slide_number: Option<usize>,
    #[serde(default)]
    pub(crate) frame_file: Option<String>,
    #[serde(default)]
    pub(crate) frame_name: Option<String>,
    #[serde(default)]
    pub(crate) heading: Option<String>,
    #[serde(default)]
    pub(crate) sheet_name: Option<String>,
    #[serde(default)]
    pub(crate) page_name: Option<String>,
    #[serde(default)]
    pub(crate) page_number: Option<usize>,
}

pub(crate) fn match_diagram_change_target(
    pages: &[DiagramPage],
    target: &ChangeTarget,
) -> Option<usize> {
    if pages.is_empty() {
        return None;
    }
    for candidate in [
        target.page_name.as_deref(),
        target.frame_name.as_deref(),
        target.sheet_name.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        let trimmed = candidate.trim();
        if !trimmed.is_empty()
            && let Some(idx) = pages
                .iter()
                .position(|p| p.name.eq_ignore_ascii_case(trimmed))
        {
            return Some(idx);
        }
    }
    if let Some(num) = target.page_number.or(target.slide_number)
        && num >= 1
        && num <= pages.len()
    {
        return Some(num - 1);
    }
    let label = target.label.trim();
    if !label.is_empty() {
        if let Some(idx) = pages
            .iter()
            .position(|p| p.name.eq_ignore_ascii_case(label))
        {
            return Some(idx);
        }
        if let Some(idx) = pages.iter().position(|p| {
            let name = p.name.trim();
            !name.is_empty()
                && label.len() > name.len()
                && label
                    .get(..name.len())
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case(name))
                && label[name.len()..]
                    .trim_start()
                    .starts_with(['·', ':', '/', '—', '-'])
        }) {
            return Some(idx);
        }
    }
    None
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct VersionChanges {
    pub(crate) from: u64,
    pub(crate) to: u64,
    pub(crate) kind: String,
    pub(crate) count: usize,
    #[serde(default)]
    pub(crate) items: Vec<String>,
    #[serde(default)]
    pub(crate) targets: Vec<ChangeTarget>,
    pub(crate) truncated: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct DiagramPage {
    pub(crate) name: String,
    pub(crate) width: u32,
    pub(crate) height: u32,
    #[serde(deserialize_with = "diagram_image")]
    pub(crate) light: std::sync::Arc<gpui::Image>,
    #[serde(deserialize_with = "diagram_image")]
    pub(crate) dark: std::sync::Arc<gpui::Image>,
}

fn diagram_image<'de, D: serde::Deserializer<'de>>(
    de: D,
) -> Result<std::sync::Arc<gpui::Image>, D::Error> {
    let svg = String::deserialize(de)?;
    Ok(std::sync::Arc::new(gpui::Image::from_bytes(
        gpui::ImageFormat::Svg,
        svg.into_bytes(),
    )))
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum ArtifactContent {
    Diagram {
        pages: Vec<DiagramPage>,
        #[serde(default, rename = "rawJson")]
        raw_json: Option<String>,
    },
    Document {
        markdown: String,
        truncated: bool,
        #[serde(rename = "imageCount")]
        image_count: usize,
        #[serde(default)]
        images: Vec<String>,
        #[serde(default)]
        anchors: Vec<DocumentAnchor>,
        #[serde(default, rename = "suggestedSavePath")]
        suggested_save_path: Option<String>,
    },
    Slides {
        #[serde(rename = "deckTitle")]
        deck_title: Option<String>,
        #[serde(default)]
        aspect: Option<String>,
        #[serde(rename = "totalSlides")]
        total_slides: usize,
        truncated: bool,
        slides: Vec<Slide>,
        #[serde(default, rename = "rawJson")]
        raw_json: Option<String>,
    },
    Sheet {
        #[serde(rename = "totalSheets")]
        total_sheets: usize,
        truncated: bool,
        sheets: Vec<Sheet>,
        #[serde(default, rename = "rawJson")]
        raw_json: Option<String>,
    },
    Canvas(Box<CanvasOverview>),
    Web(Box<WebOverview>),
    TooLarge {
        size: u64,
        #[serde(rename = "maxBytes")]
        max_bytes: u64,
    },
    Empty {},
    Unsupported {},
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CommentMessage {
    #[serde(default)]
    pub(crate) n: usize,
    pub(crate) by_agent: bool,
    #[serde(default)]
    pub(crate) by_owner: bool,
    pub(crate) created_at: i64,
    #[serde(default)]
    pub(crate) sent_at: Option<i64>,
    pub(crate) body: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CommentThread {
    pub(crate) id: String,
    pub(crate) resolved: bool,
    #[serde(default)]
    pub(crate) resolved_at: Option<i64>,
    #[serde(default)]
    pub(crate) sent_at: Option<i64>,
    #[serde(default)]
    pub(crate) sent_to: Option<String>,
    pub(crate) anchor_text: String,
    pub(crate) anchor_path: String,
    pub(crate) anchor_version: u64,
    #[serde(default)]
    pub(crate) anchor_offset: Option<u64>,
    #[serde(default)]
    pub(crate) anchor_tag: Option<String>,
    #[serde(default)]
    pub(crate) anchor_page: Option<String>,
    #[serde(default)]
    pub(crate) anchor_page_number: Option<usize>,
    #[serde(default)]
    pub(crate) anchor_page_name: Option<String>,
    #[serde(default)]
    pub(crate) anchor_missing: bool,
    #[serde(default)]
    pub(crate) comments: Vec<CommentMessage>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ArtifactDetail {
    pub(crate) summary: ArtifactSummary,
    pub(crate) version: u64,
    pub(crate) latest_version: u64,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) files: Vec<ArtifactFile>,
    #[serde(default)]
    pub(crate) files_truncated: bool,
    pub(crate) content: ArtifactContent,
    #[serde(default)]
    pub(crate) versions: Vec<VersionSummary>,
    #[serde(default)]
    pub(crate) versions_truncated: bool,
    #[serde(default)]
    pub(crate) changes: Option<VersionChanges>,
    #[serde(default)]
    pub(crate) changes_error: Option<String>,
    pub(crate) comments: Option<Vec<CommentThread>>,
    #[serde(default)]
    pub(crate) comments_truncated: bool,
    pub(crate) comments_error: Option<String>,
    #[serde(default)]
    pub(crate) position: Option<Value>,
}

/// Pre-parsed Markdown block cached off the render path so GPUI never re-parses per frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MarkdownBlock {
    Heading {
        offset: usize,
        end_offset: usize,
        level: u8,
        text: String,
    },
    Paragraph {
        offset: usize,
        end_offset: usize,
        text: String,
    },
    Quote {
        offset: usize,
        end_offset: usize,
        text: String,
    },
    Code {
        offset: usize,
        end_offset: usize,
        lang: Option<String>,
        text: String,
    },
    ListItem {
        offset: usize,
        end_offset: usize,
        depth: usize,
        text: String,
    },
    Image {
        offset: usize,
        end_offset: usize,
        alt: String,
        path: String,
    },
    Rule {
        offset: usize,
        end_offset: usize,
    },
}

impl MarkdownBlock {
    pub(crate) fn offset(&self) -> usize {
        match self {
            Self::Heading { offset, .. }
            | Self::Paragraph { offset, .. }
            | Self::Quote { offset, .. }
            | Self::Code { offset, .. }
            | Self::ListItem { offset, .. }
            | Self::Image { offset, .. }
            | Self::Rule { offset, .. } => *offset,
        }
    }

    pub(crate) fn end_offset(&self) -> usize {
        match self {
            Self::Heading { end_offset, .. }
            | Self::Paragraph { end_offset, .. }
            | Self::Quote { end_offset, .. }
            | Self::Code { end_offset, .. }
            | Self::ListItem { end_offset, .. }
            | Self::Image { end_offset, .. }
            | Self::Rule { end_offset, .. } => *end_offset,
        }
    }

    pub(crate) fn tag(&self) -> &'static str {
        match self {
            Self::Heading { level: 1, .. } => "h1",
            Self::Heading { level: 2, .. } => "h2",
            Self::Heading { level: 3, .. } => "h3",
            Self::Heading { .. } => "h4",
            Self::Paragraph { .. } | Self::Image { .. } => "p",
            Self::Quote { .. } => "blockquote",
            Self::Code { .. } => "pre",
            Self::ListItem { .. } => "ul",
            Self::Rule { .. } => "hr",
        }
    }

    pub(crate) fn plain_text(&self) -> &str {
        match self {
            Self::Heading { text, .. }
            | Self::Paragraph { text, .. }
            | Self::Quote { text, .. }
            | Self::Code { text, .. }
            | Self::ListItem { text, .. } => text.as_str(),
            Self::Image { alt, path, .. } => {
                if alt.is_empty() {
                    path.as_str()
                } else {
                    alt.as_str()
                }
            }
            Self::Rule { .. } => "",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CachedMarkdown {
    pub(crate) blocks: Vec<MarkdownBlock>,
    pub(crate) truncated_blocks: bool,
    pub(crate) truncated_bytes: bool,
    pub(crate) visible_limit: usize,
}

impl CachedMarkdown {
    pub(crate) fn from_markdown(markdown: &str) -> Self {
        let (slice, truncated_bytes) = cap_utf8_bytes(markdown, MAX_MARKDOWN_PARSE_BYTES);
        let (blocks, truncated_blocks) = parse_markdown_blocks(slice, MAX_MARKDOWN_BLOCKS);
        Self {
            blocks,
            truncated_blocks,
            truncated_bytes,
            visible_limit: MARKDOWN_BATCH_SIZE,
        }
    }

    pub(crate) fn show_more(&mut self) {
        self.visible_limit = self
            .visible_limit
            .saturating_add(MARKDOWN_BATCH_SIZE)
            .min(self.blocks.len());
    }

    pub(crate) fn ensure_visible(&mut self, block_idx: usize) {
        if block_idx >= self.visible_limit {
            let needed = block_idx + 1;
            let rounded = needed.div_ceil(MARKDOWN_BATCH_SIZE) * MARKDOWN_BATCH_SIZE;
            self.visible_limit = rounded.min(self.blocks.len());
        }
    }

    pub(crate) fn headings(&self) -> Vec<(usize, u8, &str)> {
        self.blocks
            .iter()
            .enumerate()
            .filter_map(|(i, b)| match b {
                MarkdownBlock::Heading { level, text, .. } => Some((i, *level, text.as_str())),
                _ => None,
            })
            .collect()
    }
}

fn normalize_inline_image_path(dest: &str) -> Option<String> {
    let trimmed = dest.trim().split(['?', '#']).next().unwrap_or("");
    let cleaned = trimmed.trim_start_matches("./");
    images::is_artifact_image_path(cleaned).then(|| cleaned.to_owned())
}

fn cap_utf8_bytes(input: &str, max_bytes: usize) -> (&str, bool) {
    if input.len() <= max_bytes {
        return (input, false);
    }
    let mut end = 0;
    for (idx, ch) in input.char_indices() {
        let next = idx + ch.len_utf8();
        if next > max_bytes {
            break;
        }
        end = next;
    }
    (&input[..end], true)
}

pub(crate) fn parse_markdown_blocks(
    markdown: &str,
    max_blocks: usize,
) -> (Vec<MarkdownBlock>, bool) {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TASKLISTS);
    opts.insert(Options::ENABLE_TABLES);

    let mut blocks: Vec<MarkdownBlock> = Vec::new();
    let mut truncated = false;
    let mut buf = String::new();
    let mut buf_start: Option<usize> = None;
    let mut buf_end: usize = 0;
    let mut heading: Option<(HeadingLevel, usize)> = None;
    let mut in_code: Option<(usize, Option<String>)> = None;
    let mut in_quote = false;
    let mut list_depth: usize = 0;
    let mut item_start: Option<usize> = None;
    let mut active_image: Option<(usize, String, String)> = None;

    let push_block =
        |blocks: &mut Vec<MarkdownBlock>, truncated: &mut bool, block: MarkdownBlock| {
            if blocks.len() >= max_blocks {
                *truncated = true;
            } else {
                blocks.push(block);
            }
        };

    let flush_text = |buf: &mut String,
                      buf_start: &mut Option<usize>,
                      buf_end: usize,
                      quote: bool,
                      blocks: &mut Vec<MarkdownBlock>,
                      truncated: &mut bool| {
        let text = buf.trim();
        if !text.is_empty() {
            let offset = buf_start.unwrap_or(0);
            let end_offset = buf_end.max(offset);
            let block = if quote {
                MarkdownBlock::Quote {
                    offset,
                    end_offset,
                    text: text.to_owned(),
                }
            } else {
                MarkdownBlock::Paragraph {
                    offset,
                    end_offset,
                    text: text.to_owned(),
                }
            };
            push_block(blocks, truncated, block);
        }
        buf.clear();
        *buf_start = None;
    };

    for (event, range) in Parser::new_ext(markdown, opts).into_offset_iter() {
        if truncated {
            break;
        }
        match event {
            Event::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    flush_text(
                        &mut buf,
                        &mut buf_start,
                        buf_end,
                        in_quote,
                        &mut blocks,
                        &mut truncated,
                    );
                    heading = Some((level, range.start));
                }
                Tag::CodeBlock(kind) => {
                    flush_text(
                        &mut buf,
                        &mut buf_start,
                        buf_end,
                        in_quote,
                        &mut blocks,
                        &mut truncated,
                    );
                    let lang = match kind {
                        CodeBlockKind::Fenced(info) => info
                            .split_whitespace()
                            .next()
                            .map(|s| s.trim().to_ascii_lowercase())
                            .filter(|s| !s.is_empty()),
                        CodeBlockKind::Indented => None,
                    };
                    in_code = Some((range.start, lang));
                }
                Tag::BlockQuote(_) => {
                    flush_text(
                        &mut buf,
                        &mut buf_start,
                        buf_end,
                        in_quote,
                        &mut blocks,
                        &mut truncated,
                    );
                    in_quote = true;
                }
                Tag::List(_) => {
                    flush_text(
                        &mut buf,
                        &mut buf_start,
                        buf_end,
                        in_quote,
                        &mut blocks,
                        &mut truncated,
                    );
                    list_depth += 1;
                }
                Tag::Item => {
                    flush_text(
                        &mut buf,
                        &mut buf_start,
                        buf_end,
                        in_quote,
                        &mut blocks,
                        &mut truncated,
                    );
                    item_start = Some(range.start);
                }
                Tag::Paragraph | Tag::TableRow => {
                    if buf_start.is_none() {
                        buf_start = Some(range.start);
                    }
                }
                Tag::Image { dest_url, .. } => {
                    if let Some(path) = normalize_inline_image_path(&dest_url) {
                        flush_text(
                            &mut buf,
                            &mut buf_start,
                            buf_end,
                            in_quote,
                            &mut blocks,
                            &mut truncated,
                        );
                        active_image = Some((range.start, path, String::new()));
                    }
                }
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Heading(_) => {
                    let (lvl, start) = heading.take().unwrap_or((HeadingLevel::H2, range.start));
                    let level = match lvl {
                        HeadingLevel::H1 => 1,
                        HeadingLevel::H2 => 2,
                        HeadingLevel::H3 => 3,
                        _ => 4,
                    };
                    let text = buf.trim().to_owned();
                    buf.clear();
                    buf_start = None;
                    if !text.is_empty() {
                        push_block(
                            &mut blocks,
                            &mut truncated,
                            MarkdownBlock::Heading {
                                offset: start,
                                end_offset: range.end,
                                level,
                                text,
                            },
                        );
                    }
                }
                TagEnd::CodeBlock => {
                    let (start, lang) = in_code.take().unwrap_or((range.start, None));
                    let text = buf.trim_end().to_owned();
                    buf.clear();
                    buf_start = None;
                    push_block(
                        &mut blocks,
                        &mut truncated,
                        MarkdownBlock::Code {
                            offset: start,
                            end_offset: range.end,
                            lang,
                            text,
                        },
                    );
                }
                TagEnd::BlockQuote(_) => {
                    flush_text(
                        &mut buf,
                        &mut buf_start,
                        range.end,
                        true,
                        &mut blocks,
                        &mut truncated,
                    );
                    in_quote = false;
                }
                TagEnd::List(_) => {
                    list_depth = list_depth.saturating_sub(1);
                }
                TagEnd::Item => {
                    let start = item_start
                        .take()
                        .unwrap_or_else(|| buf_start.unwrap_or(range.start));
                    let text = buf.trim().to_owned();
                    buf.clear();
                    buf_start = None;
                    if !text.is_empty() {
                        push_block(
                            &mut blocks,
                            &mut truncated,
                            MarkdownBlock::ListItem {
                                offset: start,
                                end_offset: range.end,
                                depth: list_depth.saturating_sub(1),
                                text,
                            },
                        );
                    }
                }
                TagEnd::Image => {
                    if let Some((start, path, alt)) = active_image.take() {
                        push_block(
                            &mut blocks,
                            &mut truncated,
                            MarkdownBlock::Image {
                                offset: start,
                                end_offset: range.end,
                                alt: alt.trim().to_owned(),
                                path,
                            },
                        );
                    }
                }
                TagEnd::Paragraph | TagEnd::TableRow => {
                    flush_text(
                        &mut buf,
                        &mut buf_start,
                        range.end,
                        in_quote,
                        &mut blocks,
                        &mut truncated,
                    );
                }
                TagEnd::TableCell | TagEnd::TableHead if !buf.is_empty() => {
                    buf.push_str("  |  ");
                    buf_end = range.end;
                }
                _ => {}
            },
            Event::Text(text) | Event::Code(text) => {
                if let Some((_, _, alt)) = &mut active_image {
                    alt.push_str(&text);
                } else {
                    if buf_start.is_none() {
                        buf_start = Some(range.start);
                    }
                    buf.push_str(&text);
                    buf_end = range.end;
                }
            }
            Event::SoftBreak => {
                if let Some((_, _, alt)) = &mut active_image {
                    alt.push(' ');
                } else {
                    buf.push(if in_code.is_some() { '\n' } else { ' ' });
                    buf_end = range.end;
                }
            }
            Event::HardBreak => {
                if active_image.is_none() {
                    buf.push('\n');
                    buf_end = range.end;
                }
            }
            Event::TaskListMarker(done) => {
                if buf_start.is_none() {
                    buf_start = Some(range.start);
                }
                buf.push_str(if done { "[x] " } else { "[ ] " });
                buf_end = range.end;
            }
            Event::Rule => {
                flush_text(
                    &mut buf,
                    &mut buf_start,
                    buf_end,
                    in_quote,
                    &mut blocks,
                    &mut truncated,
                );
                push_block(
                    &mut blocks,
                    &mut truncated,
                    MarkdownBlock::Rule {
                        offset: range.start,
                        end_offset: range.end,
                    },
                );
            }
            _ => {}
        }
    }
    if !truncated {
        flush_text(
            &mut buf,
            &mut buf_start,
            buf_end,
            in_quote,
            &mut blocks,
            &mut truncated,
        );
    }
    (blocks, truncated)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ListPayload {
    pub(crate) items: Vec<ArtifactSummary>,
    pub(crate) deleted: Vec<ArtifactSummary>,
    #[serde(default)]
    pub(crate) hidden_ids: Vec<String>,
    #[serde(default)]
    pub(crate) hidden_count: usize,
    #[serde(default)]
    pub(crate) items_truncated: bool,
    #[serde(default)]
    pub(crate) deleted_truncated: bool,
}

#[derive(Deserialize)]
struct ReadPayload {
    detail: ArtifactDetail,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DetailListPayload {
    detail: ArtifactDetail,
    items: Vec<ArtifactSummary>,
    deleted: Vec<ArtifactSummary>,
    #[serde(default)]
    hidden_ids: Vec<String>,
    #[serde(default)]
    hidden_count: usize,
    #[serde(default)]
    items_truncated: bool,
    #[serde(default)]
    deleted_truncated: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommentsPayload {
    id: String,
    threads: Vec<CommentThread>,
    #[serde(default)]
    truncated: bool,
}

#[derive(Deserialize)]
struct ThreadPayload {
    id: String,
    thread: CommentThread,
}

#[derive(Deserialize)]
struct DeleteCommentMessagePayload {
    id: String,
    #[serde(rename = "threadId")]
    thread_id: String,
    thread: Option<CommentThread>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveToProjectPayload {
    id: String,
    path: String,
    #[serde(default)]
    sync: bool,
    #[serde(default)]
    items: Vec<ArtifactSummary>,
    #[serde(default)]
    deleted: Vec<ArtifactSummary>,
    #[serde(default)]
    hidden_ids: Vec<String>,
    #[serde(default)]
    hidden_count: usize,
    #[serde(default)]
    items_truncated: bool,
    #[serde(default)]
    deleted_truncated: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenOfficePayload {
    id: String,
    items: Vec<ArtifactSummary>,
    deleted: Vec<ArtifactSummary>,
    #[serde(default)]
    hidden_ids: Vec<String>,
    #[serde(default)]
    hidden_count: usize,
    #[serde(default)]
    items_truncated: bool,
    #[serde(default)]
    deleted_truncated: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveBackPayload {
    id: String,
    path: String,
    items: Vec<ArtifactSummary>,
    deleted: Vec<ArtifactSummary>,
    #[serde(default)]
    hidden_ids: Vec<String>,
    #[serde(default)]
    hidden_count: usize,
    #[serde(default)]
    items_truncated: bool,
    #[serde(default)]
    deleted_truncated: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RevokeConsentPayload {
    rows: Vec<runtime::ConsentRow>,
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "camelCase")]
enum PushEvent {
    Changed,
    Version {
        id: String,
        version: u64,
    },
    Seen {
        id: String,
        version: u64,
    },
    Comments {
        id: String,
    },
    #[serde(rename_all = "camelCase")]
    SyncStopped {
        id: String,
        path: String,
    },
    Writing {
        id: String,
        #[serde(default)]
        writing: Option<runtime::WritingPlace>,
    },
    Activity {
        id: String,
        #[serde(default)]
        viewers: usize,
        #[serde(default)]
        sessions: Vec<runtime::ActivitySession>,
        #[serde(default)]
        clients: Vec<runtime::ActivityClient>,
    },
    #[serde(rename_all = "camelCase")]
    Canvas {
        id: String,
        #[serde(default)]
        seq: u64,
        #[serde(default)]
        overview: Option<CanvasOverview>,
    },
    #[serde(rename_all = "camelCase")]
    ConsentAsked {
        ask: runtime::ConsentAsk,
    },
    #[serde(rename_all = "camelCase")]
    ConsentSettled {
        request_id: String,
    },
    ConsentsChanged,
    Runtime {},
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PendingRequest {
    pub(crate) token: u32,
    pub(crate) row_id: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingRead {
    pub(crate) token: u32,
    pub(crate) row_id: usize,
    pub(crate) artifact_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ActionKind {
    Rename,
    Trash {
        id: String,
        title: String,
    },
    Erase {
        id: String,
    },
    Restore,
    RestoreVersion {
        id: String,
    },
    Comment {
        id: String,
    },
    Reply {
        id: String,
        thread_id: String,
    },
    Resolve {
        id: String,
        thread_id: String,
    },
    DeleteComment {
        id: String,
        thread_id: String,
    },
    DeleteCommentMessage {
        id: String,
        thread_id: String,
    },
    Repin {
        id: String,
        thread_id: String,
    },
    MarkSent {
        id: String,
    },
    SaveToProject {
        id: String,
        path: String,
    },
    OpenOfficeFile,
    SaveBack {
        id: String,
        version: u64,
        file: office::OfficeFileLink,
        sync: bool,
    },
    SetParams {
        id: String,
    },
    EditElement {
        id: String,
    },
    CanvasConvert {
        id: String,
    },
    WriteContent {
        id: String,
    },
    Consent {
        request_id: String,
    },
    RevokeConsent,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingAction {
    pub(crate) token: u32,
    pub(crate) row_id: usize,
    pub(crate) kind: ActionKind,
}

#[derive(Clone, Debug)]
pub(crate) struct RenameDraft {
    pub(crate) id: String,
    pub(crate) original: String,
    pub(crate) input: Entity<InputState>,
}

/// Confirmed permanent erase from Recently deleted (matches upstream `EraseDialog`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ConfirmErase {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) versions: u64,
}

/// Notice after immediate soft-delete to Recently deleted, offering one-click Undo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TrashedNotice {
    pub(crate) id: String,
    pub(crate) title: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CanvasNoteFilter {
    #[default]
    All,
    Open,
    Done,
    Agent,
}

impl CanvasNoteFilter {
    pub(crate) const ALL: [Self; 4] = [Self::All, Self::Open, Self::Done, Self::Agent];

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::All => t.tr("All", "全部"),
            Self::Open => t.tr("Open", "未完成"),
            Self::Done => t.tr("Done", "已完成"),
            Self::Agent => t.tr("Agent", "智能体"),
        }
    }

    pub(crate) fn matches(self, note: &CanvasNote) -> bool {
        match self {
            Self::All => true,
            Self::Open => !note.done,
            Self::Done => note.done,
            Self::Agent => note.by_agent,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CommentTarget {
    Whole,
    HtmlElement {
        page_file: String,
        offset: Option<u64>,
        tag: String,
        text: String,
    },
    DocumentSection {
        offset: u64,
        tag: String,
        text: String,
    },
    Page {
        number: usize,
        name: Option<String>,
        text: String,
        page_file: Option<String>,
    },
}

impl CommentTarget {
    pub(crate) fn label(&self, t: Theme) -> String {
        match self {
            Self::Whole => t.tr("Whole artifact", "整个产物").to_owned(),
            Self::DocumentSection { tag, text, .. } | Self::HtmlElement { tag, text, .. } => {
                format!("<{tag}> “{text}”")
            }
            Self::Page { number, name, .. } => match name {
                Some(n) if !n.is_empty() => format!("#{number} · {n}"),
                _ => {
                    if t.zh {
                        format!("第 {number} 页")
                    } else {
                        format!("Page {number}")
                    }
                }
            },
        }
    }

    fn to_wire_json(&self) -> Option<Value> {
        match self {
            Self::Whole => None,
            Self::HtmlElement {
                page_file,
                offset,
                tag,
                text,
            } => Some(json!({
                "pageFile": page_file,
                "offset": offset,
                "tag": tag,
                "text": text,
            })),
            Self::DocumentSection { offset, tag, text } => Some(json!({
                "offset": offset,
                "tag": tag,
                "text": text,
            })),
            Self::Page {
                number,
                name,
                text,
                page_file,
            } => {
                let mut map = serde_json::Map::new();
                map.insert("pageNumber".into(), json!(number));
                map.insert("pageName".into(), json!(name));
                map.insert("text".into(), json!(text));
                if let Some(file) = page_file
                    && !file.is_empty()
                {
                    map.insert("pageFile".into(), json!(file));
                }
                Some(Value::Object(map))
            }
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct NewCommentDraft {
    pub(crate) input: Entity<InputState>,
    pub(crate) target: CommentTarget,
}

#[derive(Clone, Debug)]
pub(crate) struct SaveToProjectDraft {
    pub(crate) id: String,
    pub(crate) version: u64,
    pub(crate) project_name: String,
    pub(crate) input: Entity<InputState>,
    pub(crate) sync: bool,
    pub(crate) conflict_path: Option<String>,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) gallery: crate::pages::artifacts::GalleryState,
    pub(crate) thumbnails: thumbnails::Thumbnails,
    pub(crate) viewer: viewer::Viewer,
    pub(crate) loaded: bool,
    pub(crate) dirty: bool,
    pub(crate) items: Vec<ArtifactSummary>,
    pub(crate) deleted: Vec<ArtifactSummary>,
    pub(crate) hidden_ids: Vec<String>,
    pub(crate) thread_index: HashMap<String, usize>,
    pub(crate) hidden_count: usize,
    pub(crate) synced_files: HashMap<String, String>,
    pub(crate) office_files: HashMap<String, office::OfficeFileLink>,
    pub(crate) items_truncated: bool,
    pub(crate) deleted_truncated: bool,
    pub(crate) list_error: Option<String>,
    pub(crate) list_in_flight: Option<PendingRequest>,

    pub(crate) kind_filter: Option<LiveKind>,
    pub(crate) project_filter: Option<String>,
    pub(crate) arrange: LiveArrange,
    pub(crate) trash_open: bool,
    pub(crate) search_input: Option<Entity<InputState>>,

    pub(crate) selected_id: Option<String>,
    pub(crate) watched_artifact_id: Option<String>,
    pub(crate) last_kept_position_key: Option<String>,
    pub(crate) detail: Option<ArtifactDetail>,
    pub(crate) markdown_cache: Option<CachedMarkdown>,
    pub(crate) doc_scroll: ScrollHandle,
    pub(crate) inspector_scroll: ScrollHandle,
    pub(crate) focused_comment_anchor: Option<gpui::ScrollAnchor>,
    pub(crate) doc_outline_open: bool,
    pub(crate) focused_doc_block: Option<usize>,
    pub(crate) focused_thread_id: Option<String>,
    pub(crate) comments_tab: annotations::CommentsTab,
    pub(crate) comments_only_current_page: bool,
    pub(crate) detail_error: Option<String>,
    pub(crate) requested_version: Option<u64>,
    pub(crate) read_in_flight: Option<PendingRead>,
    pub(crate) comments_in_flight: Option<PendingRequest>,
    pub(crate) selected_slide: usize,
    pub(crate) slides_presenting: bool,
    pub(crate) slides_grid: bool,
    pub(crate) slides_notes_hidden: bool,
    pub(crate) slides_focus: Option<FocusHandle>,
    pub(crate) selected_sheet: usize,
    pub(crate) selected_canvas_id: Option<String>,
    pub(crate) selected_canvas_page_id: Option<String>,
    pub(crate) selected_canvas_note_id: Option<String>,
    pub(crate) canvas_focus_selected: bool,
    pub(crate) canvas_note_filter: CanvasNoteFilter,
    pub(crate) canvas_zoom_pct: u16,
    pub(crate) canvas_focus: Option<FocusHandle>,
    pub(crate) canvas_filter_input: Option<Entity<InputState>>,
    pub(crate) canvas_client_id: String,
    pub(crate) canvas_client_seq: u64,
    pub(crate) canvas_ops_in_flight: Option<PendingRequest>,
    pub(crate) canvas_undo: Vec<editing::CanvasUndoStep>,
    pub(crate) canvas_redo: Vec<editing::CanvasUndoStep>,
    pub(crate) canvas_note_draft: Option<editing::CanvasNoteDraft>,
    pub(crate) canvas_rename_draft: Option<editing::CanvasRenameDraft>,
    pub(crate) side_tab: DetailTab,
    pub(crate) images: images::ImageCache,
    pub(crate) deck: deck::DeckState,
    pub(crate) frame: frame::ArtifactFrameState,
    pub(crate) plugin_menu_open: bool,
    pub(crate) opened_from_session_idx: Option<usize>,
    pub(crate) mark_seen_on_restore: bool,

    // HTML / Params / Element / Typed-content direct editing
    pub(crate) inspected_html: Option<editing::HtmlInspection>,
    pub(crate) inspect_html_in_flight: Option<PendingRequest>,
    pub(crate) inspect_html_error: Option<String>,
    pub(crate) element_edit: Option<editing::ElementEditDraft>,
    pub(crate) param_drafts: editing::ParamDrafts,
    pub(crate) doc_edit: Option<editing::DocumentEditDraft>,
    pub(crate) slide_edit: Option<editing::SlideEditDraft>,
    pub(crate) sheet_cell_edit: Option<editing::SheetCellEditDraft>,

    // Office file round-trip
    pub(crate) open_office: Option<office::OpenOfficeDraft>,
    pub(crate) office_summary_in_flight: Option<PendingRequest>,
    pub(crate) confirm_save_back: Option<office::ConfirmSaveBack>,
    pub(crate) sync_stopped_notice: Option<String>,

    // Presence & runtime consents
    pub(crate) writing_by_id: HashMap<String, runtime::WritingPlace>,
    pub(crate) activity_by_id: HashMap<String, runtime::ArtifactActivity>,
    pub(crate) consent_asks: Vec<runtime::ConsentAsk>,
    pub(crate) consents: Vec<runtime::ConsentRow>,
    pub(crate) consents_open: bool,
    pub(crate) consents_loaded: bool,
    pub(crate) consents_in_flight: Option<PendingRequest>,
    pub(crate) consents_error: Option<String>,

    // Mutations & confirmations
    pub(crate) renaming: Option<RenameDraft>,
    pub(crate) confirm_erase: Option<ConfirmErase>,
    pub(crate) trashed_notice: Option<TrashedNotice>,
    pub(crate) saving_to_project: Option<SaveToProjectDraft>,
    pub(crate) saved_notice: Option<String>,
    pub(crate) export_in_flight: Option<export::PendingExport>,
    pub(crate) export_generation: u64,
    pub(crate) export_notice: Option<String>,
    pub(crate) export_error: Option<String>,
    pub(crate) import_in_flight: Option<import::PendingImport>,
    pub(crate) capture_in_flight: Option<capture::PendingCapture>,
    pub(crate) capture_generation: u64,
    pub(crate) last_captured_image: Option<capture::CapturedPageImage>,
    pub(crate) stop_sync_in_flight: Option<sync::PendingStopSync>,
    pub(crate) stop_sync_notice: Option<String>,
    pub(crate) stop_sync_error: Option<String>,
    pub(crate) new_comment: Option<NewCommentDraft>,
    pub(crate) confirm_delete_comment: Option<comments_ops::ConfirmDeleteComment>,
    pub(crate) repinning_thread_id: Option<String>,
    pub(crate) action_in_flight: Option<PendingAction>,
    pub(crate) action_error: Option<String>,
    pub(crate) reply_thread_id: Option<String>,
    pub(crate) reply_input: Option<Entity<InputState>>,
    pub(crate) subscriptions: Vec<Subscription>,
}

impl State {
    pub(crate) fn clear_comment_editor(&mut self) {
        self.new_comment = None;
        self.reply_input = None;
        self.reply_thread_id = None;
        self.repinning_thread_id = None;
    }

    pub(crate) fn is_list_loading(&self) -> bool {
        self.list_in_flight.is_some()
    }

    pub(crate) fn is_detail_loading(&self) -> bool {
        self.read_in_flight.is_some()
    }

    pub(crate) fn is_action_busy(&self) -> bool {
        self.action_in_flight.is_some()
    }

    pub(crate) fn needs_list_load(&self) -> bool {
        self.list_in_flight.is_none() && ((!self.loaded && self.list_error.is_none()) || self.dirty)
    }

    pub(crate) fn canvas_zoom(&self) -> u16 {
        if self.canvas_zoom_pct == 0 {
            100
        } else {
            self.canvas_zoom_pct.clamp(50, 200)
        }
    }

    pub(crate) fn invalidate_export(&mut self) {
        self.export_generation = self.export_generation.wrapping_add(1);
        self.export_in_flight = None;
        self.export_notice = None;
        self.export_error = None;
        self.capture_generation = self.capture_generation.wrapping_add(1);
        self.capture_in_flight = None;
    }

    pub(crate) fn matches_import_token(&self, token: u32) -> bool {
        token != 0
            && self
                .import_in_flight
                .as_ref()
                .is_some_and(|p| p.token == token)
    }

    pub(crate) fn finish_import_response(
        &mut self,
        id: usize,
        token: u32,
        active_row: usize,
        result: Result<Value, String>,
    ) -> import::ImportOutcome {
        let Some(pending) = self.import_in_flight.take() else {
            return import::ImportOutcome::Stale;
        };
        if pending.token != token {
            self.import_in_flight = Some(pending);
            return import::ImportOutcome::Stale;
        }
        if id != pending.row_id || active_row != pending.row_id {
            return import::ImportOutcome::Stale;
        }
        import::parse_import_response(&pending, result)
    }

    pub(crate) fn matches_export_token(&self, token: u32) -> bool {
        token != 0
            && self
                .export_in_flight
                .as_ref()
                .is_some_and(|p| p.token == token)
    }

    pub(crate) fn finish_export_response(
        &mut self,
        id: usize,
        token: u32,
        active_row: usize,
        on_artifacts_page: bool,
        result: Result<Value, String>,
    ) -> export::ExportOutcome {
        let Some(pending) = self.export_in_flight.take() else {
            return export::ExportOutcome::Stale;
        };
        if pending.token != token {
            self.export_in_flight = Some(pending);
            return export::ExportOutcome::Stale;
        }
        let target_still_matches = id == pending.row_id
            && active_row == pending.row_id
            && on_artifacts_page
            && self.selected_id.as_deref() == Some(pending.artifact_id.as_str())
            && self.detail.as_ref().is_some_and(|d| {
                d.summary.id == pending.artifact_id
                    && d.version == pending.version
                    && d.summary.deleted_at.is_none()
            });
        if !target_still_matches {
            return export::ExportOutcome::Stale;
        }
        export::parse_export_response(&pending, result)
    }

    fn set_detail(&mut self, detail: ArtifactDetail) {
        let same_item = self
            .detail
            .as_ref()
            .is_some_and(|prev| prev.summary.id == detail.summary.id);
        let target_changed = self.detail.as_ref().is_none_or(|prev| {
            prev.summary.id != detail.summary.id || prev.version != detail.version
        });
        if target_changed {
            if !detail.can_comment()
                || (self.viewer.mode == frame::InlineMode::Edit
                    && !matches!(
                        detail.content,
                        ArtifactContent::Web(_) | ArtifactContent::Canvas(_)
                    ))
            {
                self.viewer.mode = frame::InlineMode::View;
            }
            self.clear_comment_editor();
            self.focused_comment_anchor = None;
            self.invalidate_export();
            self.invalidate_stop_sync();
            self.images.reset_for(&detail.summary.id, detail.version);
            self.slides_presenting = false;
            self.slides_grid = false;
            self.focused_doc_block = None;
            self.focused_thread_id = None;
            self.selected_canvas_note_id = None;
            self.canvas_focus_selected = false;
            self.comments_only_current_page = false;
            self.inspected_html = None;
            self.inspect_html_error = None;
            self.element_edit = None;
            self.param_drafts = Default::default();
            self.doc_edit = None;
            self.slide_edit = None;
            self.sheet_cell_edit = None;
            self.canvas_note_draft = None;
            self.canvas_rename_draft = None;
            self.confirm_delete_comment = None;
            self.confirm_save_back = None;
        }
        let saved_position = detail.position.clone();
        if !matches!(&detail.content, ArtifactContent::Slides { .. }) {
            self.slides_presenting = false;
            self.slides_grid = false;
        }
        self.markdown_cache = match &detail.content {
            ArtifactContent::Document { markdown, .. } => {
                Some(CachedMarkdown::from_markdown(markdown))
            }
            _ => None,
        };
        if let ArtifactContent::Canvas(ov) = &detail.content {
            let keep_canvas = self
                .selected_canvas_id
                .as_ref()
                .is_some_and(|id| ov.canvases.iter().any(|c| &c.id == id));
            if !keep_canvas {
                self.selected_canvas_id = ov.canvases.first().map(|c| c.id.clone());
            }
            let keep_page = self
                .selected_canvas_page_id
                .as_ref()
                .is_some_and(|id| ov.pages.iter().any(|p| &p.id == id));
            if !keep_page {
                let active_c = self.selected_canvas_id.as_deref();
                self.selected_canvas_page_id = ov
                    .pages
                    .iter()
                    .find(|p| active_c.is_none_or(|cid| p.canvas_id == cid))
                    .or_else(|| ov.pages.first())
                    .map(|p| p.id.clone());
            }
            if !self
                .selected_canvas_note_id
                .as_ref()
                .is_some_and(|id| ov.notes.iter().any(|n| &n.id == id))
            {
                self.selected_canvas_note_id = None;
            }
        } else {
            self.selected_canvas_id = None;
            self.selected_canvas_page_id = None;
            self.selected_canvas_note_id = None;
            self.canvas_focus_selected = false;
            self.canvas_note_filter = CanvasNoteFilter::All;
            self.canvas_zoom_pct = 100;
            self.canvas_undo.clear();
            self.canvas_redo.clear();
        }
        if let Some(item) = self
            .items
            .iter_mut()
            .find(|item| item.id == detail.summary.id)
        {
            *item = detail.summary.clone();
        }
        if same_item {
            match &detail.content {
                ArtifactContent::Slides { slides, .. } => {
                    self.selected_slide = self.selected_slide.min(slides.len().saturating_sub(1));
                }
                ArtifactContent::Sheet { sheets, .. } => {
                    self.selected_sheet = self.selected_sheet.min(sheets.len().saturating_sub(1));
                }
                ArtifactContent::Diagram { pages, .. } => {
                    self.selected_sheet = self.selected_sheet.min(pages.len().saturating_sub(1));
                }
                _ => {}
            }
        } else {
            self.selected_slide = 0;
            self.selected_sheet = 0;
        }
        self.detail = Some(detail);
        self.detail_error = None;
        if !same_item && let Some(pos) = saved_position.as_ref() {
            self.apply_saved_position(pos);
        }
    }

    fn apply_saved_position(&mut self, pos: &Value) {
        let Some(place) = pos.get("place") else {
            return;
        };
        let kind = place.get("kind").and_then(Value::as_str).unwrap_or("");
        let Some(detail) = self.detail.as_ref() else {
            return;
        };
        match (kind, &detail.content) {
            ("slide", ArtifactContent::Slides { slides, .. }) => {
                if let Some(num) = place.get("number").and_then(Value::as_u64) {
                    let idx = (num as usize).saturating_sub(1);
                    if idx < slides.len() {
                        self.selected_slide = idx;
                    }
                }
            }
            ("page", ArtifactContent::Canvas(ov)) => {
                if let Some(cid) = place.get("id").and_then(Value::as_str)
                    && ov.canvases.iter().any(|c| c.id == cid)
                {
                    self.selected_canvas_id = Some(cid.to_owned());
                    self.selected_canvas_page_id = ov
                        .pages
                        .iter()
                        .find(|p| p.canvas_id == cid)
                        .map(|p| p.id.clone());
                }
                if let Some(z) = pos
                    .get("camera")
                    .and_then(|c| c.get("z"))
                    .and_then(Value::as_f64)
                {
                    self.canvas_zoom_pct = ((z * 100.0).round() as i64).clamp(50, 200) as u16;
                }
            }
            ("frame", ArtifactContent::Canvas(ov)) => {
                if let Some(pid) = place.get("id").and_then(Value::as_str)
                    && let Some(page) = ov.pages.iter().find(|p| p.id == pid)
                {
                    self.selected_canvas_id = Some(page.canvas_id.clone());
                    self.selected_canvas_page_id = Some(page.id.clone());
                }
            }
            ("range", ArtifactContent::Sheet { sheets, .. }) => {
                if let Some(name) = place.get("sheet").and_then(Value::as_str)
                    && let Some(idx) = sheets.iter().position(|s| s.name == name)
                {
                    self.selected_sheet = idx;
                }
            }
            ("page" | "node", ArtifactContent::Diagram { pages, .. }) => {
                let candidate = place
                    .get("page")
                    .or_else(|| place.get("name"))
                    .or_else(|| place.get("id"))
                    .and_then(Value::as_str);
                if let Some(name) = candidate
                    && let Some(idx) = pages.iter().position(|p| p.name.eq_ignore_ascii_case(name))
                {
                    self.selected_sheet = idx;
                } else if let Some(num) = place.get("number").and_then(Value::as_u64) {
                    let idx = (num as usize).saturating_sub(1);
                    if idx < pages.len() {
                        self.selected_sheet = idx;
                    }
                }
            }
            ("section", ArtifactContent::Document { .. }) => {
                if let Some(slug) = place.get("slug").and_then(Value::as_str)
                    && let Some(cache) = self.markdown_cache.as_mut()
                {
                    let needle = slug.replace('-', " ").to_lowercase();
                    if let Some((idx, _, _)) = cache
                        .headings()
                        .into_iter()
                        .find(|(_, _, text)| text.to_lowercase().contains(&needle))
                    {
                        cache.ensure_visible(idx);
                        self.focused_doc_block = Some(idx);
                        self.doc_scroll.scroll_to_item(idx);
                    }
                }
            }
            _ => {}
        }
    }

    pub(crate) fn thread_item(&self, key: &str) -> Option<&ArtifactSummary> {
        let &index = self.thread_index.get(key)?;
        self.items.iter().chain(&self.deleted).nth(index)
    }

    pub(crate) fn apply_list_payload(&mut self, payload: ListPayload) {
        use sha2::{Digest, Sha256};

        self.items = payload.items;
        self.deleted = payload.deleted;
        self.thread_index = self
            .items
            .iter()
            .chain(&self.deleted)
            .enumerate()
            .map(|(index, item)| (format!("{:x}", Sha256::digest(item.id.as_bytes())), index))
            .collect();
        self.hidden_ids = payload.hidden_ids;
        self.hidden_count = payload.hidden_count.max(self.hidden_ids.len());
        self.items_truncated = payload.items_truncated;
        self.deleted_truncated = payload.deleted_truncated;
        self.loaded = true;
        self.dirty = false;
        self.list_error = None;
        if let Some(ref pf) = self.project_filter
            && !self
                .items
                .iter()
                .any(|item| item.project.as_deref() == Some(pf.as_str()))
        {
            self.project_filter = None;
        }
        if let Some(detail) = &mut self.detail
            && let Some(updated) = self
                .items
                .iter()
                .chain(self.deleted.iter())
                .find(|item| item.id == detail.summary.id)
        {
            detail.summary = updated.clone();
            detail.title = updated.title.clone();
            detail.latest_version = detail.latest_version.max(updated.version);
        }
        self.deck.note_list_updated(&self.items);
    }

    pub(crate) fn apply_response(
        &mut self,
        id: usize,
        token: u32,
        active: usize,
        result: Result<Value, String>,
    ) -> bool {
        if token == 0 {
            if id != 0 || (!self.loaded && self.list_in_flight.is_none()) {
                return false;
            }
            let Ok(value) = result else {
                return false;
            };
            return self.apply_push_event(value);
        }

        if let Some(pending) = self.list_in_flight
            && pending.token == token
            && pending.row_id == id
        {
            self.list_in_flight = None;
            if id != active {
                self.dirty = true;
                return false;
            }
            match result {
                Ok(value) => {
                    let synced = sync::extract_synced_files_from_list(&value);
                    let office = office::extract_office_files_from_list(&value);
                    match serde_json::from_value::<ListPayload>(value) {
                        Ok(payload) => {
                            self.synced_files = synced;
                            self.office_files = office;
                            self.apply_list_payload(payload);
                        }
                        Err(_) => self.list_error = Some("invalid_response".into()),
                    }
                }
                Err(code) => self.list_error = Some(code),
            }
            return true;
        }

        if let Some(pending) = &self.read_in_flight
            && pending.token == token
            && pending.row_id == id
        {
            let pending = self.read_in_flight.take().unwrap();
            if id != active || self.selected_id.as_deref() != Some(pending.artifact_id.as_str()) {
                return false;
            }
            match result {
                Ok(value) => {
                    let detail_synced = sync::extract_detail_synced_file(&value);
                    let detail_office = office::extract_detail_office_file(&value);
                    match serde_json::from_value::<ReadPayload>(value) {
                        Ok(payload) => {
                            if payload.detail.summary.id != pending.artifact_id
                                || self
                                    .requested_version
                                    .is_some_and(|v| v != payload.detail.version)
                            {
                                self.detail_error = Some("invalid_response".into());
                                return true;
                            }
                            if let Some((sid, pf)) = detail_synced {
                                match pf {
                                    Some(path) => {
                                        self.synced_files.insert(sid, path);
                                    }
                                    None => {
                                        self.synced_files.remove(&sid);
                                    }
                                }
                            }
                            if let Some((sid, of)) = detail_office {
                                match of {
                                    Some(link) => {
                                        self.office_files.insert(sid, link);
                                    }
                                    None => {
                                        self.office_files.remove(&sid);
                                    }
                                }
                            }
                            self.set_detail(payload.detail);
                        }
                        Err(_) => self.detail_error = Some("invalid_response".into()),
                    }
                }
                Err(code) => self.detail_error = Some(code),
            }
            return true;
        }

        if let Some(pending) = self.comments_in_flight
            && pending.token == token
            && pending.row_id == id
        {
            self.comments_in_flight = None;
            if id != active {
                return false;
            }
            if let Some(detail) = &mut self.detail {
                match result {
                    Ok(value) => match serde_json::from_value::<CommentsPayload>(value) {
                        Ok(payload) if payload.id == detail.summary.id => {
                            detail.comments = Some(payload.threads);
                            detail.comments_truncated = payload.truncated;
                            detail.comments_error = None;
                        }
                        _ => {
                            detail.comments_error = Some("invalid_response".into());
                        }
                    },
                    Err(code) => {
                        detail.comments_error = Some(code);
                    }
                }
                return true;
            }
            return false;
        }

        if let Some(pending) = &self.action_in_flight
            && pending.token == token
            && pending.row_id == id
        {
            let pending = self.action_in_flight.take().unwrap();
            if id != active {
                self.dirty = true;
                return false;
            }
            let is_reply = matches!(pending.kind, ActionKind::Reply { .. });
            let is_write = matches!(pending.kind, ActionKind::WriteContent { .. });
            match pending.kind {
                ActionKind::Rename => match result {
                    Ok(value) => {
                        let synced = sync::extract_synced_files_from_list(&value);
                        let office = office::extract_office_files_from_list(&value);
                        match serde_json::from_value::<ListPayload>(value) {
                            Ok(payload) => {
                                self.synced_files = synced;
                                self.office_files = office;
                                self.apply_list_payload(payload);
                                self.action_error = None;
                                self.renaming = None;
                            }
                            Err(_) => self.action_error = Some("invalid_response".into()),
                        }
                    }
                    Err(code) => self.action_error = Some(code),
                },
                ActionKind::Trash { id: art_id, title } => match result {
                    Ok(value) => {
                        let synced = sync::extract_synced_files_from_list(&value);
                        let office = office::extract_office_files_from_list(&value);
                        match serde_json::from_value::<ListPayload>(value) {
                            Ok(payload) => {
                                self.synced_files = synced;
                                self.office_files = office;
                                self.apply_list_payload(payload);
                                self.action_error = None;
                                self.trashed_notice = Some(TrashedNotice { id: art_id, title });
                            }
                            Err(_) => self.action_error = Some("invalid_response".into()),
                        }
                    }
                    Err(code) => self.action_error = Some(code),
                },
                ActionKind::Erase { id: art_id } => match result {
                    Ok(value) => {
                        let synced = sync::extract_synced_files_from_list(&value);
                        let office = office::extract_office_files_from_list(&value);
                        match serde_json::from_value::<ListPayload>(value) {
                            Ok(payload) => {
                                self.synced_files = synced;
                                self.office_files = office;
                                self.apply_list_payload(payload);
                                self.confirm_erase = None;
                                self.action_error = None;
                                if self.selected_id.as_deref() == Some(art_id.as_str()) {
                                    self.selected_id = None;
                                    self.detail = None;
                                    self.frame.close();
                                    self.viewer = Default::default();
                                }
                            }
                            Err(_) => self.action_error = Some("invalid_response".into()),
                        }
                    }
                    Err(code) => self.action_error = Some(code),
                },
                ActionKind::Restore => match result {
                    Ok(value) => {
                        let synced = sync::extract_synced_files_from_list(&value);
                        let office = office::extract_office_files_from_list(&value);
                        match serde_json::from_value::<ListPayload>(value) {
                            Ok(payload) => {
                                self.synced_files = synced;
                                self.office_files = office;
                                self.apply_list_payload(payload);
                                self.trashed_notice = None;
                                self.action_error = None;
                            }
                            Err(_) => self.action_error = Some("invalid_response".into()),
                        }
                    }
                    Err(code) => self.action_error = Some(code),
                },
                ActionKind::RestoreVersion { id: art_id }
                | ActionKind::SetParams { id: art_id }
                | ActionKind::EditElement { id: art_id }
                | ActionKind::CanvasConvert { id: art_id }
                | ActionKind::WriteContent { id: art_id } => match result {
                    Ok(value) => {
                        let synced = sync::extract_synced_files_from_list(&value);
                        let office = office::extract_office_files_from_list(&value);
                        match serde_json::from_value::<DetailListPayload>(value) {
                            Ok(payload) if payload.detail.summary.id == art_id => {
                                self.synced_files = synced;
                                self.office_files = office;
                                self.apply_list_payload(ListPayload {
                                    items: payload.items,
                                    deleted: payload.deleted,
                                    hidden_ids: payload.hidden_ids,
                                    hidden_count: payload.hidden_count,
                                    items_truncated: payload.items_truncated,
                                    deleted_truncated: payload.deleted_truncated,
                                });
                                if self.selected_id.as_deref() == Some(art_id.as_str()) {
                                    if is_write {
                                        self.apply_slide_selection_after_write(
                                            payload.detail.version,
                                        );
                                    }
                                    self.set_detail(payload.detail);
                                    self.requested_version = None;
                                }
                                self.action_error = None;
                            }
                            _ => self.action_error = Some("invalid_response".into()),
                        }
                    }
                    Err(code) => self.action_error = Some(code),
                },
                ActionKind::Comment { id: art_id } => match result {
                    Ok(value) => match serde_json::from_value::<ThreadPayload>(value) {
                        Ok(payload) if payload.id == art_id => {
                            self.action_error = None;
                            if let Some(detail) = &mut self.detail
                                && detail.summary.id == art_id
                            {
                                let threads = detail.comments.get_or_insert_with(Vec::new);
                                if let Some(thread) =
                                    threads.iter_mut().find(|t| t.id == payload.thread.id)
                                {
                                    *thread = payload.thread;
                                } else {
                                    threads.push(payload.thread);
                                }
                                if !self.frame.owns_mutation(id, token) {
                                    self.new_comment = None;
                                    self.side_tab = DetailTab::Comments;
                                    self.comments_tab = annotations::CommentsTab::Open;
                                }
                            }
                        }
                        _ => self.action_error = Some("invalid_response".into()),
                    },
                    Err(code) => self.action_error = Some(code),
                },
                ActionKind::Reply {
                    id: art_id,
                    thread_id,
                }
                | ActionKind::Resolve {
                    id: art_id,
                    thread_id,
                }
                | ActionKind::Repin {
                    id: art_id,
                    thread_id,
                } => match result {
                    Ok(value) => match serde_json::from_value::<ThreadPayload>(value) {
                        Ok(payload) if payload.id == art_id && payload.thread.id == thread_id => {
                            self.action_error = None;
                            if let Some(detail) = &mut self.detail
                                && detail.summary.id == art_id
                            {
                                let threads = detail.comments.get_or_insert_with(Vec::new);
                                if let Some(slot) = threads.iter_mut().find(|t| t.id == thread_id) {
                                    *slot = payload.thread;
                                } else {
                                    threads.push(payload.thread);
                                }
                                if is_reply && !self.frame.owns_mutation(id, token) {
                                    self.reply_thread_id = None;
                                    self.reply_input = None;
                                }
                                self.repinning_thread_id = None;
                            }
                        }
                        _ => self.action_error = Some("invalid_response".into()),
                    },
                    Err(code) => self.action_error = Some(code),
                },
                ActionKind::DeleteComment {
                    id: art_id,
                    thread_id,
                } => match result {
                    Ok(_) => {
                        self.action_error = None;
                        self.confirm_delete_comment = None;
                        if let Some(detail) = &mut self.detail
                            && detail.summary.id == art_id
                            && let Some(threads) = &mut detail.comments
                        {
                            threads.retain(|t| t.id != thread_id);
                        }
                    }
                    Err(code) => self.action_error = Some(code),
                },
                ActionKind::DeleteCommentMessage {
                    id: art_id,
                    thread_id,
                } => match result {
                    Ok(value) => {
                        match serde_json::from_value::<DeleteCommentMessagePayload>(value) {
                            Ok(payload) if payload.id == art_id => {
                                self.action_error = None;
                                if let Some(detail) = &mut self.detail
                                    && detail.summary.id == art_id
                                    && let Some(threads) = &mut detail.comments
                                {
                                    if let Some(updated) = payload.thread {
                                        if let Some(slot) =
                                            threads.iter_mut().find(|t| t.id == payload.thread_id)
                                        {
                                            *slot = updated;
                                        }
                                    } else {
                                        threads.retain(|t| t.id != thread_id);
                                    }
                                }
                            }
                            Ok(_) => return false,
                            Err(_) => self.action_error = Some("invalid_response".into()),
                        }
                    }
                    Err(code) => self.action_error = Some(code),
                },
                ActionKind::MarkSent { id: art_id } => match result {
                    Ok(_) => {
                        self.action_error = None;
                        if self.detail.as_ref().is_some_and(|d| d.summary.id == art_id) {
                            self.dirty = true;
                        }
                    }
                    Err(code) => self.action_error = Some(code),
                },
                ActionKind::SaveToProject { id: art_id, path } => match result {
                    Ok(value) => {
                        let synced = sync::extract_synced_files_from_list(&value);
                        let office = office::extract_office_files_from_list(&value);
                        match serde_json::from_value::<SaveToProjectPayload>(value) {
                            Ok(payload) if payload.id == art_id => {
                                if !payload.items.is_empty() || !synced.is_empty() {
                                    self.synced_files = synced;
                                    self.office_files = office;
                                    self.apply_list_payload(ListPayload {
                                        items: payload.items,
                                        deleted: payload.deleted,
                                        hidden_ids: payload.hidden_ids,
                                        hidden_count: payload.hidden_count,
                                        items_truncated: payload.items_truncated,
                                        deleted_truncated: payload.deleted_truncated,
                                    });
                                }
                                self.saving_to_project = None;
                                self.action_error = None;
                                self.saved_notice = Some(if payload.sync {
                                    format!("{} (syncing)", payload.path)
                                } else {
                                    payload.path
                                });
                            }
                            Ok(_) => return false,
                            Err(_) => self.action_error = Some("invalid_response".into()),
                        }
                    }
                    Err(code) if code == "conflict" => {
                        if let Some(draft) = &mut self.saving_to_project
                            && draft.id == art_id
                        {
                            draft.conflict_path = Some(path);
                        }
                        self.action_error = None;
                    }
                    Err(code) => self.action_error = Some(code),
                },
                ActionKind::OpenOfficeFile => match result {
                    Ok(value) => {
                        let synced = sync::extract_synced_files_from_list(&value);
                        let office = office::extract_office_files_from_list(&value);
                        match serde_json::from_value::<OpenOfficePayload>(value) {
                            Ok(payload) => {
                                self.synced_files = synced;
                                self.office_files = office;
                                self.apply_list_payload(ListPayload {
                                    items: payload.items,
                                    deleted: payload.deleted,
                                    hidden_ids: payload.hidden_ids,
                                    hidden_count: payload.hidden_count,
                                    items_truncated: payload.items_truncated,
                                    deleted_truncated: payload.deleted_truncated,
                                });
                                self.open_office = None;
                                self.action_error = None;
                                self.selected_id = Some(payload.id);
                                self.detail = None;
                            }
                            Err(_) => self.action_error = Some("invalid_response".into()),
                        }
                    }
                    Err(code) => self.action_error = Some(code),
                },
                ActionKind::SaveBack {
                    id: art_id,
                    version,
                    file,
                    sync,
                } => match result {
                    Ok(value) => {
                        let synced = sync::extract_synced_files_from_list(&value);
                        let office = office::extract_office_files_from_list(&value);
                        match serde_json::from_value::<SaveBackPayload>(value) {
                            Ok(payload) if payload.id == art_id => {
                                self.synced_files = synced;
                                self.office_files = office;
                                self.apply_list_payload(ListPayload {
                                    items: payload.items,
                                    deleted: payload.deleted,
                                    hidden_ids: payload.hidden_ids,
                                    hidden_count: payload.hidden_count,
                                    items_truncated: payload.items_truncated,
                                    deleted_truncated: payload.deleted_truncated,
                                });
                                self.confirm_save_back = None;
                                self.sync_stopped_notice = None;
                                self.action_error = None;
                                self.saved_notice = Some(payload.path);
                            }
                            Ok(_) => return false,
                            Err(_) => self.action_error = Some("invalid_response".into()),
                        }
                    }
                    Err(code) if code == "conflict" => {
                        self.confirm_save_back = Some(office::ConfirmSaveBack {
                            id: art_id,
                            version,
                            file,
                            sync,
                            changed: true,
                            dont_ask: false,
                        });
                        self.action_error = None;
                    }
                    Err(code) => self.action_error = Some(code),
                },
                ActionKind::Consent { request_id } => match result {
                    Ok(_) => {
                        self.settle_consent_ask(&request_id);
                        self.action_error = None;
                    }
                    Err(code) => {
                        self.settle_consent_ask(&request_id);
                        if code != "not_found" {
                            self.action_error = Some(code);
                        }
                    }
                },
                ActionKind::RevokeConsent => match result {
                    Ok(value) => match serde_json::from_value::<RevokeConsentPayload>(value) {
                        Ok(payload) => {
                            self.consents = payload.rows;
                            self.consents_loaded = true;
                            self.action_error = None;
                        }
                        Err(_) => self.action_error = Some("invalid_response".into()),
                    },
                    Err(code) => self.action_error = Some(code),
                },
            }
            return true;
        }

        false
    }

    fn apply_push_event(&mut self, value: Value) -> bool {
        let Ok(event) = serde_json::from_value::<PushEvent>(value) else {
            return false;
        };
        match event {
            PushEvent::Changed => {
                self.dirty = true;
                true
            }
            PushEvent::Version { id, version } => {
                self.dirty = true;
                if let Some(item) = self.items.iter_mut().find(|item| item.id == id) {
                    item.version = item.version.max(version);
                }
                if let Some(detail) = &mut self.detail
                    && detail.summary.id == id
                {
                    detail.latest_version = detail.latest_version.max(version);
                    detail.summary.version = detail.summary.version.max(version);
                }
                self.deck.note_push_version(&id, version);
                true
            }
            PushEvent::Seen { id, version } => {
                if let Some(item) = self.items.iter_mut().find(|item| item.id == id) {
                    item.unseen = version < item.version;
                    return true;
                }
                false
            }
            PushEvent::Comments { id } => self
                .detail
                .as_ref()
                .is_some_and(|detail| detail.summary.id == id),
            PushEvent::SyncStopped { id, path } => {
                if let Some(link) = self.office_files.get_mut(&id) {
                    link.sync = false;
                    link.stopped = Some("changed".into());
                }
                if self.selected_id.as_deref() == Some(id.as_str()) {
                    self.sync_stopped_notice = Some(path);
                }
                self.dirty = true;
                true
            }
            PushEvent::Writing { id, writing } => {
                match writing {
                    Some(place) => {
                        self.writing_by_id.insert(id, place);
                    }
                    None => {
                        self.writing_by_id.remove(&id);
                    }
                }
                true
            }
            PushEvent::Activity {
                id,
                viewers,
                sessions,
                clients,
            } => {
                self.activity_by_id.insert(
                    id,
                    runtime::ArtifactActivity {
                        viewers,
                        sessions,
                        clients,
                    },
                );
                true
            }
            PushEvent::Canvas { id, seq, overview } => {
                if let Some(detail) = &mut self.detail
                    && detail.summary.id == id
                {
                    if let Some(ov) = overview {
                        detail.content = ArtifactContent::Canvas(Box::new(ov));
                        return true;
                    } else if let ArtifactContent::Canvas(ov) = &mut detail.content {
                        ov.seq = ov.seq.max(seq);
                        return true;
                    }
                }
                false
            }
            PushEvent::ConsentAsked { ask } => {
                self.push_consent_ask(ask);
                true
            }
            PushEvent::ConsentSettled { request_id } => {
                self.settle_consent_ask(&request_id);
                true
            }
            PushEvent::ConsentsChanged => {
                self.consents_loaded = false;
                true
            }
            PushEvent::Runtime {} => false,
        }
    }
}

pub(crate) fn artifact_error_label(code: &str, t: Theme) -> &'static str {
    match code {
        "not_found" => t.tr(
            "This artifact or version could not be found.",
            "找不到这个产物或对应版本。",
        ),
        "conflict" => t.tr(
            "This artifact changed in the meantime. Refresh and try again.",
            "该产物状态或版本已变化，请刷新后重试。",
        ),
        "invalid_path" => t.tr(
            "Enter a valid relative project path (no .. or .git).",
            "请输入项目内的有效相对路径（不可包含 .. 或 .git）。",
        ),
        "text_too_long" => t.tr(
            "The content exceeds the allowed size limit.",
            "内容超出了允许的大小上限。",
        ),
        "session_not_started" => t.tr(
            "No active session is available for this artifact.",
            "当前没有可用于该产物的活跃会话。",
        ),
        "project_unavailable" => t.tr(
            "This artifact’s project is not authorized or unavailable.",
            "该产物所属项目未授权或不可用。",
        ),
        "invalid_request" | "unexpected_field" | "unsupported_op" => t.tr(
            "The request was rejected because its parameters are invalid.",
            "请求参数无效，已被拒绝。",
        ),
        "operation_restricted" => t.tr(
            "This action is not allowed in the current state.",
            "当前状态下不允许执行该操作。",
        ),
        "invalid_response" => t.tr(
            "Received an unexpected response from the local host.",
            "收到本机服务的异常响应。",
        ),
        _ => t.tr(
            "Could not complete the artifact request. Try again.",
            "产物请求失败，请稍后重试。",
        ),
    }
}

pub(crate) fn format_bytes_short(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    for unit in ["KB", "MB", "GB"] {
        if value < 1024.0 || unit == "GB" {
            return format!("{:.1} {unit}", value);
        }
        value /= 1024.0;
    }
    format!("{bytes} B")
}

pub(crate) fn format_relative_time(at_ms: i64, now_ms: i64, t: Theme) -> String {
    let diff = (now_ms - at_ms).max(0) / 1000;
    if diff < 60 {
        return t.tr("just now", "刚刚").to_owned();
    }
    let mins = diff / 60;
    if mins < 60 {
        return if t.zh {
            format!("{mins} 分钟前")
        } else {
            format!("{mins}m ago")
        };
    }
    let hours = mins / 60;
    if hours < 24 {
        return if t.zh {
            format!("{hours} 小时前")
        } else {
            format!("{hours}h ago")
        };
    }
    let days = hours / 24;
    if t.zh {
        format!("{days} 天前")
    } else {
        format!("{days}d ago")
    }
}

pub(crate) fn days_left_in_trash(deleted_at: i64, now_ms: i64) -> i64 {
    let remain = ARTIFACT_KEEP_DELETED_MS - (now_ms - deleted_at).max(0);
    (remain / 86_400_000).max(1)
}

impl Workbench {
    pub(crate) fn live_artifacts_history_detail_id(&self) -> Option<&str> {
        self.live_artifacts
            .selected_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
    }

    pub(crate) fn live_artifacts_history_title(&self, artifact_id: &str) -> Option<&str> {
        self.live_artifacts
            .items
            .iter()
            .find(|item| item.id == artifact_id)
            .map(|item| item.title.as_str())
            .or_else(|| {
                self.live_artifacts
                    .detail
                    .as_ref()
                    .filter(|d| d.summary.id == artifact_id)
                    .map(|d| d.title.as_str())
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    pub(crate) fn live_artifacts_history_status(
        &self,
        artifact_id: &str,
    ) -> crate::actions::DetailStatus {
        if self.live_artifacts.loaded {
            if self
                .live_artifacts
                .items
                .iter()
                .any(|item| item.id == artifact_id && item.deleted_at.is_none())
            {
                crate::actions::DetailStatus::Available
            } else {
                crate::actions::DetailStatus::Missing
            }
        } else if self
            .live_artifacts
            .detail
            .as_ref()
            .is_some_and(|d| d.summary.id == artifact_id && d.summary.deleted_at.is_none())
        {
            crate::actions::DetailStatus::Available
        } else {
            crate::actions::DetailStatus::Unloaded
        }
    }

    pub(crate) fn live_artifacts_has_unsaved_draft(
        &self,
        target_id: Option<&str>,
        cx: &App,
    ) -> bool {
        if target_id.is_some() && self.live_artifacts.selected_id.as_deref() == target_id {
            return false;
        }
        let renaming_dirty = self.live_artifacts.renaming.as_ref().is_some_and(|r| {
            r.input.read(cx).is_composing() || r.input.read(cx).value().trim() != r.original.trim()
        });
        let comment_dirty = self.live_artifacts.new_comment.as_ref().is_some_and(|c| {
            c.input.read(cx).is_composing() || !c.input.read(cx).value().trim().is_empty()
        });
        let reply_dirty = self.live_artifacts.reply_input.as_ref().is_some_and(|inp| {
            inp.read(cx).is_composing() || !inp.read(cx).value().trim().is_empty()
        });
        let elem_edit_dirty = self.live_artifacts.element_edit.is_some();
        renaming_dirty
            || comment_dirty
            || reply_dirty
            || self.live_artifacts.typed_edits_dirty(cx)
            || elem_edit_dirty
            || !self.live_artifacts.param_drafts.values.is_empty()
            || !self.live_artifacts.param_drafts.text_inputs.is_empty()
            || self.live_artifacts.canvas_note_draft.is_some()
            || self.live_artifacts.canvas_rename_draft.is_some()
            || self.live_artifacts.frame.has_unsaved_draft()
    }

    pub(crate) fn restore_live_artifact_detail(
        &mut self,
        target_id: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        self.ensure_live_artifacts_loaded(cx);
        let mark_seen = std::mem::take(&mut self.live_artifacts.mark_seen_on_restore);
        match target_id.map(str::trim).filter(|id| !id.is_empty()) {
            Some(artifact_id) => {
                if self.live_artifacts.selected_id.as_deref() == Some(artifact_id) {
                    let needs_read = self
                        .live_artifacts
                        .detail
                        .as_ref()
                        .is_none_or(|d| d.summary.id != artifact_id);
                    if (needs_read || mark_seen) && self.services_ready() {
                        self.request_live_artifact_read(
                            artifact_id.to_owned(),
                            None,
                            mark_seen,
                            cx,
                        );
                    }
                    return;
                }
                self.reset_live_artifact_detail_transient();
                self.watch_live_artifact(artifact_id.to_owned(), cx);
                self.live_artifacts.selected_id = Some(artifact_id.to_owned());
                if self
                    .live_artifacts
                    .detail
                    .as_ref()
                    .is_some_and(|d| d.summary.id != artifact_id)
                {
                    self.live_artifacts.detail = None;
                    self.live_artifacts.markdown_cache = None;
                    self.live_artifacts.images.clear();
                    self.live_artifacts.selected_canvas_id = None;
                    self.live_artifacts.selected_canvas_page_id = None;
                    self.live_artifacts.selected_canvas_note_id = None;
                    self.live_artifacts.canvas_focus_selected = false;
                    self.live_artifacts.canvas_zoom_pct = 100;
                    self.live_artifacts.canvas_filter_input = None;
                }
                if self.services_ready() {
                    self.request_live_artifact_read(artifact_id.to_owned(), None, mark_seen, cx);
                } else if self
                    .live_artifacts
                    .detail
                    .as_ref()
                    .is_none_or(|d| d.summary.id != artifact_id)
                {
                    self.live_artifacts.detail_error = Some("disconnected".into());
                    self.notice(
                        self.theme
                            .tr("Local host is disconnected.", "本机主机已断开连接。"),
                        cx,
                    );
                }
            }
            None => {
                if self.live_artifacts.selected_id.is_some() {
                    self.unwatch_live_artifact(cx);
                    self.reset_live_artifact_detail_transient();
                    self.live_artifacts.selected_id = None;
                    self.live_artifacts.detail = None;
                    self.live_artifacts.markdown_cache = None;
                    self.live_artifacts.images.clear();
                    self.live_artifacts.requested_version = None;
                    self.live_artifacts.read_in_flight = None;
                    self.live_artifacts.comments_in_flight = None;
                    self.live_artifacts.selected_canvas_id = None;
                    self.live_artifacts.selected_canvas_page_id = None;
                    self.live_artifacts.selected_canvas_note_id = None;
                    self.live_artifacts.canvas_focus_selected = false;
                    self.live_artifacts.canvas_zoom_pct = 100;
                    self.live_artifacts.canvas_filter_input = None;
                    self.live_artifacts.opened_from_session_idx = None;
                }
            }
        }
    }

    pub(crate) fn open_live_artifact_from_panel(
        &mut self,
        artifact_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let artifact_id = artifact_id.trim().to_owned();
        if artifact_id.is_empty() || self.live.is_none() {
            return;
        }
        if self.live_artifacts_has_unsaved_draft(Some(&artifact_id), cx) {
            self.navigate(Page::Artifacts, window, cx);
            self.artifact_navigation_blocked(cx);
            return;
        }
        self.live_artifacts.opened_from_session_idx = Some(self.active);
        self.live_artifacts.mark_seen_on_restore = true;
        self.navigate_subpage_detail(
            Page::Artifacts,
            crate::actions::SubPage::Root,
            Some(crate::actions::DetailTarget::Artifact(artifact_id)),
            window,
            cx,
        );
    }

    pub(crate) fn close_live_artifact_detail(&mut self, cx: &mut Context<Self>) {
        if self.artifact_navigation_blocked(cx) {
            return;
        }
        self.record_live_detail_transition(Page::Artifacts, crate::actions::SubPage::Root, None);
        self.restore_live_artifact_detail(None, cx);
        cx.notify();
    }

    pub(crate) fn resolve_live_artifact_session_idx(
        &self,
        detail: &ArtifactDetail,
    ) -> Option<usize> {
        if let Some(sid) = detail.summary.session_id.as_deref()
            && let Some(idx) = self.sessions.iter().position(|s| {
                !s.archived && s.session_available() && s.live.session_key() == Some(sid)
            })
        {
            return Some(idx);
        }
        self.live_artifacts.opened_from_session_idx.filter(|&idx| {
            self.sessions
                .get(idx)
                .is_some_and(|s| !s.archived && s.session_available())
        })
    }

    pub(crate) fn open_live_artifact_session(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(detail) = self.live_artifacts.detail.as_ref() else {
            return;
        };
        let Some(idx) = self.resolve_live_artifact_session_idx(detail) else {
            return;
        };
        self.open_session(idx, window, cx);
    }

    pub(crate) fn jump_to_change_target(&mut self, target: &ChangeTarget, cx: &mut Context<Self>) {
        let Some(detail) = self.live_artifacts.detail.clone() else {
            return;
        };
        match &detail.content {
            ArtifactContent::Document { .. } => {
                if let Some(heading) = target.heading.as_deref()
                    && let Some(cache) = &mut self.live_artifacts.markdown_cache
                {
                    let needle = heading.trim().to_lowercase();
                    if let Some((idx, _, _)) = cache
                        .headings()
                        .into_iter()
                        .find(|(_, _, text)| text.trim().to_lowercase() == needle)
                        .or_else(|| {
                            cache
                                .headings()
                                .into_iter()
                                .find(|(_, _, text)| text.to_lowercase().contains(&needle))
                        })
                    {
                        cache.ensure_visible(idx);
                        self.live_artifacts.focused_doc_block = Some(idx);
                        self.live_artifacts.doc_scroll.scroll_to_item(idx);
                        cx.notify();
                    }
                }
            }
            ArtifactContent::Slides { slides, .. } => {
                if let Some(num) = target.slide_number
                    && let Some(idx) = slides.iter().position(|s| s.index == num)
                {
                    self.live_artifacts.selected_slide = idx;
                    self.live_artifacts.slides_grid = false;
                    cx.notify();
                }
            }
            ArtifactContent::Canvas(ov) => {
                let found = target
                    .frame_file
                    .as_deref()
                    .and_then(|f| ov.pages.iter().find(|p| p.file == f))
                    .or_else(|| {
                        target
                            .frame_name
                            .as_deref()
                            .and_then(|n| ov.pages.iter().find(|p| p.name == n))
                    });
                if let Some(page) = found {
                    self.live_artifacts.selected_canvas_id = Some(page.canvas_id.clone());
                    self.live_artifacts.selected_canvas_page_id = Some(page.id.clone());
                    self.live_artifacts.selected_canvas_note_id = None;
                    cx.notify();
                }
            }
            ArtifactContent::Sheet { sheets, .. } => {
                if let Some(name) = target.sheet_name.as_deref()
                    && let Some(idx) = sheets.iter().position(|s| s.name == name)
                {
                    self.live_artifacts.selected_sheet = idx;
                    cx.notify();
                }
            }
            ArtifactContent::Diagram { pages, .. } => {
                if let Some(idx) = match_diagram_change_target(pages, target) {
                    self.live_artifacts.selected_sheet = idx;
                    cx.notify();
                }
            }
            _ => {}
        }
    }

    fn reset_live_artifact_detail_transient(&mut self) {
        self.live_artifacts.viewer = Default::default();
        self.live_artifacts.side_tab = DetailTab::Versions;
        self.live_artifacts.comments_in_flight = None;
        self.live_artifacts.inspect_html_in_flight = None;
        self.live_artifacts.detail_error = None;
        self.live_artifacts.action_error = None;
        self.live_artifacts.renaming = None;
        self.live_artifacts.confirm_erase = None;
        self.live_artifacts.saving_to_project = None;
        self.live_artifacts.saved_notice = None;
        self.live_artifacts.focused_doc_block = None;
        self.live_artifacts.focused_thread_id = None;
        self.live_artifacts.plugin_menu_open = false;
        self.live_artifacts.invalidate_export();
        self.live_artifacts.invalidate_stop_sync();
        self.live_artifacts.slides_presenting = false;
        self.live_artifacts.slides_grid = false;
        self.live_artifacts.clear_comment_editor();
        self.live_artifacts.focused_comment_anchor = None;
        self.live_artifacts.inspector_scroll = ScrollHandle::new();
        self.live_artifacts.confirm_delete_comment = None;
        self.live_artifacts.inspected_html = None;
        self.live_artifacts.inspect_html_error = None;
        self.live_artifacts.element_edit = None;
        self.live_artifacts.param_drafts = Default::default();
        self.live_artifacts.doc_edit = None;
        self.live_artifacts.slide_edit = None;
        self.live_artifacts.sheet_cell_edit = None;
        self.live_artifacts.canvas_note_draft = None;
        self.live_artifacts.canvas_rename_draft = None;
        self.live_artifacts.confirm_save_back = None;
        self.live_artifacts.sync_stopped_notice = None;
        self.live_artifacts.last_kept_position_key = None;
        self.live_artifacts.frame.close();
    }

    pub(crate) fn watch_live_artifact(&mut self, artifact_id: String, cx: &mut Context<Self>) {
        if self.live_artifacts.watched_artifact_id.as_deref() == Some(artifact_id.as_str()) {
            return;
        }
        self.unwatch_live_artifact(cx);
        if self.live.is_none() || !self.services_ready() || artifact_id.is_empty() {
            return;
        }
        let row_id = self.active;
        let _ = self.send_service(
            "artifacts",
            row_id,
            json!({ "action": "watch", "id": artifact_id }),
            cx,
        );
        self.live_artifacts.watched_artifact_id = Some(artifact_id);
    }

    pub(crate) fn unwatch_live_artifact(&mut self, cx: &mut Context<Self>) {
        let Some(prev) = self.live_artifacts.watched_artifact_id.take() else {
            return;
        };
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let row_id = self.active;
        let _ = self.send_service(
            "artifacts",
            row_id,
            json!({ "action": "unwatch", "id": prev }),
            cx,
        );
    }

    pub(crate) fn report_live_canvas_view(
        &mut self,
        page_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let Some(art_id) = self.live_artifacts.selected_id.clone() else {
            return;
        };
        let row_id = self.active;
        let _ = self.send_service(
            "artifacts",
            row_id,
            json!({ "action": "view", "id": art_id, "page": page_id }),
            cx,
        );
    }

    pub(crate) fn keep_live_artifact_position(
        &mut self,
        place: Value,
        camera: Option<Value>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let Some(art_id) = self
            .live_artifacts
            .detail
            .as_ref()
            .filter(|d| d.summary.deleted_at.is_none())
            .map(|d| d.summary.id.clone())
        else {
            return;
        };
        let position = json!({
            "place": place,
            "camera": camera.unwrap_or(Value::Null),
        });
        let key = format!("{art_id}:{position}");
        if self.live_artifacts.last_kept_position_key.as_deref() == Some(key.as_str()) {
            return;
        }
        self.live_artifacts.last_kept_position_key = Some(key);
        let row_id = self.active;
        let _ = self.send_service(
            "artifacts",
            row_id,
            json!({ "action": "keepPosition", "id": art_id, "position": position }),
            cx,
        );
    }

    pub(crate) fn ensure_live_artifacts_loaded(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || !self.live_artifacts.needs_list_load() {
            return;
        }
        self.request_live_artifacts_list(cx);
    }

    pub(crate) fn request_live_artifacts_list(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service("artifacts", id, json!({ "action": "list" }), cx) {
            self.live_artifacts.list_in_flight = Some(PendingRequest { token, row_id: id });
            self.live_artifacts.list_error = None;
            self.live_artifacts.dirty = false;
            cx.notify();
        }
    }

    pub(crate) fn open_live_artifact(&mut self, artifact_id: String, cx: &mut Context<Self>) {
        let artifact_id = artifact_id.trim().to_owned();
        if artifact_id.is_empty() || self.live.is_none() || self.artifact_navigation_blocked(cx) {
            return;
        }
        self.record_live_detail_transition(
            Page::Artifacts,
            crate::actions::SubPage::Root,
            Some(crate::actions::DetailTarget::Artifact(artifact_id.clone())),
        );
        self.live_artifacts.opened_from_session_idx = None;
        self.live_artifacts.mark_seen_on_restore = true;
        self.restore_live_artifact_detail(Some(&artifact_id), cx);
        cx.notify();
    }

    pub(crate) fn request_live_artifact_read(
        &mut self,
        artifact_id: String,
        version: Option<u64>,
        mark_seen: bool,
        cx: &mut Context<Self>,
    ) {
        if self.artifact_navigation_blocked(cx) {
            return;
        }
        if self.live.is_none() || !self.services_ready() {
            self.live_artifacts.detail_error = Some("disconnected".into());
            cx.notify();
            return;
        }
        let id = self.active;
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("read"));
        payload.insert("id".into(), json!(artifact_id));
        if let Some(ver) = version {
            payload.insert("version".into(), json!(ver));
        }
        if mark_seen {
            payload.insert("markSeen".into(), json!(true));
        }
        if let Some(token) = self.send_service("artifacts", id, Value::Object(payload), cx) {
            self.live_artifacts.invalidate_export();
            self.live_artifacts.invalidate_stop_sync();
            self.live_artifacts.requested_version = version;
            self.live_artifacts.read_in_flight = Some(PendingRead {
                token,
                row_id: id,
                artifact_id,
            });
            self.live_artifacts.detail_error = None;
            cx.notify();
        }
    }

    pub(crate) fn retry_live_artifact_comments(&mut self, cx: &mut Context<Self>) {
        let Some(artifact_id) = self
            .live_artifacts
            .detail
            .as_ref()
            .map(|d| d.summary.id.clone())
        else {
            return;
        };
        if self.live.is_none()
            || !self.services_ready()
            || self.live_artifacts.comments_in_flight.is_some()
        {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            id,
            json!({ "action": "comments", "id": artifact_id }),
            cx,
        ) {
            self.live_artifacts.comments_in_flight = Some(PendingRequest { token, row_id: id });
            cx.notify();
        }
    }

    pub(crate) fn start_live_artifact_rename(
        &mut self,
        artifact_id: String,
        current_title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_artifacts.is_action_busy() || self.artifact_navigation_blocked(cx) {
            return;
        }
        let ph = self.theme.tr("Artifact title", "产物标题");
        let initial = current_title.clone();
        let entity = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder(ph);
            input.set_value(initial, window, cx);
            input
        });
        let sub = cx.subscribe_in(
            &entity,
            window,
            |this, state, event: &InputEvent, _window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                    this.submit_live_artifact_rename(cx);
                }
                _ => {}
            },
        );
        self.live_artifacts.subscriptions.push(sub);
        entity.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        self.live_artifacts.renaming = Some(RenameDraft {
            id: artifact_id,
            original: current_title,
            input: entity,
        });
        self.live_artifacts.action_error = None;
        self.live_artifacts.confirm_erase = None;
        self.live_artifacts.saving_to_project = None;
        cx.notify();
    }

    pub(crate) fn submit_live_artifact_rename(&mut self, cx: &mut Context<Self>) {
        if self.live_artifacts.is_action_busy() || !self.services_ready() {
            return;
        }
        let Some(draft) = self.live_artifacts.renaming.as_ref() else {
            return;
        };
        if draft.input.read(cx).is_composing() {
            return;
        }
        let next = draft.input.read(cx).value().trim().to_owned();
        if next.is_empty() || next.chars().count() > ARTIFACT_TITLE_MAX_CHARS {
            self.live_artifacts.action_error = Some("invalid_request".into());
            cx.notify();
            return;
        }
        if next == draft.original {
            self.live_artifacts.renaming = None;
            self.live_artifacts.action_error = None;
            cx.notify();
            return;
        }
        let art_id = draft.id.clone();
        let row_id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            row_id,
            json!({ "action": "rename", "id": art_id, "title": next }),
            cx,
        ) {
            self.live_artifacts.action_in_flight = Some(PendingAction {
                token,
                row_id,
                kind: ActionKind::Rename,
            });
            self.live_artifacts.action_error = None;
            cx.notify();
        }
    }

    /// Moves an active artifact to Recently deleted immediately (reversible for 30 days, with Undo),
    /// matching upstream behavior for unpublished artifacts.
    pub(crate) fn trash_live_artifact(
        &mut self,
        artifact_id: String,
        title: String,
        cx: &mut Context<Self>,
    ) {
        if self.live_artifacts.is_action_busy() || !self.services_ready() {
            return;
        }
        let row_id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            row_id,
            json!({ "action": "trash", "id": artifact_id }),
            cx,
        ) {
            self.live_artifacts.action_in_flight = Some(PendingAction {
                token,
                row_id,
                kind: ActionKind::Trash {
                    id: artifact_id,
                    title,
                },
            });
            self.live_artifacts.action_error = None;
            cx.notify();
        }
    }

    /// Asks confirmation before permanently erasing an artifact from Recently deleted
    /// (matches upstream `EraseDialog`).
    pub(crate) fn ask_live_artifact_erase(
        &mut self,
        artifact_id: String,
        title: String,
        versions: u64,
        cx: &mut Context<Self>,
    ) {
        self.live_artifacts.renaming = None;
        self.live_artifacts.saving_to_project = None;
        self.live_artifacts.action_error = None;
        self.live_artifacts.confirm_erase = Some(ConfirmErase {
            id: artifact_id,
            title,
            versions,
        });
        cx.notify();
    }

    pub(crate) fn confirm_live_artifact_erase(&mut self, cx: &mut Context<Self>) {
        if self.live_artifacts.is_action_busy() || !self.services_ready() {
            return;
        }
        let Some(confirm) = self.live_artifacts.confirm_erase.clone() else {
            return;
        };
        let row_id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            row_id,
            json!({ "action": "erase", "id": confirm.id, "confirm": true }),
            cx,
        ) {
            self.live_artifacts.action_in_flight = Some(PendingAction {
                token,
                row_id,
                kind: ActionKind::Erase { id: confirm.id },
            });
            self.live_artifacts.action_error = None;
            cx.notify();
        }
    }

    pub(crate) fn restore_live_artifact(&mut self, artifact_id: String, cx: &mut Context<Self>) {
        if self.live_artifacts.is_action_busy() || !self.services_ready() {
            return;
        }
        let row_id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            row_id,
            json!({ "action": "restore", "id": artifact_id }),
            cx,
        ) {
            self.live_artifacts.action_in_flight = Some(PendingAction {
                token,
                row_id,
                kind: ActionKind::Restore,
            });
            self.live_artifacts.action_error = None;
            cx.notify();
        }
    }

    /// Restores an earlier version directly as a new latest version (non-destructive, matches upstream).
    pub(crate) fn restore_live_artifact_version(
        &mut self,
        target_version: u64,
        cx: &mut Context<Self>,
    ) {
        if self.live_artifacts.is_action_busy() || !self.services_ready() {
            return;
        }
        let Some(detail) = self.live_artifacts.detail.as_ref() else {
            return;
        };
        if detail.summary.deleted_at.is_some() || target_version >= detail.latest_version {
            return;
        }
        let art_id = detail.summary.id.clone();
        let base_version = detail.latest_version;
        let row_id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            row_id,
            json!({
                "action": "restoreVersion",
                "id": art_id,
                "version": target_version,
                "baseVersion": base_version,
            }),
            cx,
        ) {
            self.live_artifacts.action_in_flight = Some(PendingAction {
                token,
                row_id,
                kind: ActionKind::RestoreVersion { id: art_id },
            });
            self.live_artifacts.action_error = None;
            cx.notify();
        }
    }

    pub(crate) fn start_live_artifact_comment(
        &mut self,
        target: CommentTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self
            .live_artifacts
            .detail
            .as_ref()
            .is_some_and(ArtifactDetail::can_comment)
            || self.live_artifacts.is_action_busy()
            || self.live_artifacts.is_detail_loading()
            || self.artifact_navigation_blocked(cx)
        {
            return;
        }
        self.artifact_mode(frame::InlineMode::Comment, window, cx);
        self.live_artifacts.clear_comment_editor();
        self.live_artifacts
            .inspector_scroll
            .set_offset(Default::default());
        let ph = self.theme.tr("Write a comment…", "写下评论…");
        let entity = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
        let sub = cx.subscribe_in(
            &entity,
            window,
            |this, state, event: &InputEvent, _window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                    this.submit_live_artifact_comment(cx);
                }
                _ => {}
            },
        );
        self.live_artifacts.subscriptions.push(sub);
        entity.update(cx, |input, cx| input.focus(window, cx));
        self.live_artifacts.new_comment = Some(NewCommentDraft {
            input: entity,
            target,
        });
        self.live_artifacts.action_error = None;
        cx.notify();
    }

    pub(crate) fn submit_live_artifact_comment(&mut self, cx: &mut Context<Self>) {
        if self.live_artifacts.is_action_busy() || !self.services_ready() {
            return;
        }
        let (Some(detail), Some(draft)) = (
            self.live_artifacts.detail.as_ref(),
            self.live_artifacts.new_comment.as_ref(),
        ) else {
            return;
        };
        if !detail.can_comment() || draft.input.read(cx).is_composing() {
            return;
        }
        let body = draft.input.read(cx).value().trim().to_owned();
        if body.is_empty() || body.chars().count() > ARTIFACT_COMMENT_MAX_CHARS {
            self.live_artifacts.action_error = Some("invalid_request".into());
            cx.notify();
            return;
        }
        let art_id = detail.summary.id.clone();
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("comment"));
        payload.insert("id".into(), json!(art_id));
        payload.insert("body".into(), json!(body));
        if let Some(anchor) = draft.target.to_wire_json() {
            payload.insert("anchor".into(), anchor);
        }
        let row_id = self.active;
        if let Some(token) = self.send_service("artifacts", row_id, Value::Object(payload), cx) {
            self.live_artifacts.action_in_flight = Some(PendingAction {
                token,
                row_id,
                kind: ActionKind::Comment { id: art_id },
            });
            self.live_artifacts.action_error = None;
            cx.notify();
        }
    }

    pub(crate) fn start_live_artifact_save_to_project(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(detail) = self.live_artifacts.detail.as_ref() else {
            return;
        };
        let ArtifactContent::Document {
            suggested_save_path: Some(suggested),
            ..
        } = &detail.content
        else {
            return;
        };
        let Some(project_name) = detail.summary.project_name.clone() else {
            return;
        };
        let art_id = detail.summary.id.clone();
        let version = detail.version;
        let initial = suggested.clone();
        let ph = self.theme.tr("docs/notes.md", "docs/notes.md");
        let entity = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder(ph);
            input.set_value(initial, window, cx);
            input
        });
        let sub = cx.subscribe_in(
            &entity,
            window,
            |this, state, event: &InputEvent, _window, cx| match event {
                InputEvent::Change => {
                    if let Some(draft) = &mut this.live_artifacts.saving_to_project {
                        draft.conflict_path = None;
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                    this.submit_live_artifact_save_to_project(false, cx);
                }
                _ => {}
            },
        );
        self.live_artifacts.subscriptions.push(sub);
        self.live_artifacts.renaming = None;
        self.live_artifacts.confirm_erase = None;
        self.live_artifacts.saved_notice = None;
        self.live_artifacts.action_error = None;
        self.live_artifacts.saving_to_project = Some(SaveToProjectDraft {
            id: art_id,
            version,
            project_name,
            input: entity,
            sync: true,
            conflict_path: None,
        });
        cx.notify();
    }

    pub(crate) fn submit_live_artifact_save_to_project(
        &mut self,
        replace: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live_artifacts.is_action_busy() || !self.services_ready() {
            return;
        }
        let Some(draft) = self.live_artifacts.saving_to_project.as_ref() else {
            return;
        };
        let path = draft.input.read(cx).value().trim().to_owned();
        if path.is_empty() {
            self.live_artifacts.action_error = Some("invalid_path".into());
            cx.notify();
            return;
        }
        let art_id = draft.id.clone();
        let version = draft.version;
        let sync = draft.sync;
        let already_synced =
            self.live_artifacts.synced_project_file(&art_id) == Some(path.as_str());
        let row_id = self.active;
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("saveToProject"));
        payload.insert("id".into(), json!(art_id));
        payload.insert("version".into(), json!(version));
        payload.insert("path".into(), json!(path));
        payload.insert("sync".into(), json!(sync));
        if replace || already_synced {
            payload.insert("replace".into(), json!(true));
        }
        if let Some(token) = self.send_service("artifacts", row_id, Value::Object(payload), cx) {
            self.live_artifacts.action_in_flight = Some(PendingAction {
                token,
                row_id,
                kind: ActionKind::SaveToProject { id: art_id, path },
            });
            self.live_artifacts.action_error = None;
            cx.notify();
        }
    }

    pub(crate) fn start_live_artifact_reply(
        &mut self,
        thread_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_artifacts.is_action_busy()
            || self.live_artifacts.is_detail_loading()
            || !self
                .live_artifacts
                .detail
                .as_ref()
                .is_some_and(ArtifactDetail::can_comment)
            || self.artifact_navigation_blocked(cx)
        {
            return;
        }
        self.live_artifacts.new_comment = None;
        let ph = self.theme.tr("Write a reply…", "写下回复…");
        let entity = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
        let sub = cx.subscribe_in(
            &entity,
            window,
            |this, state, event: &InputEvent, _window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                    this.submit_live_artifact_reply(cx);
                }
                _ => {}
            },
        );
        self.live_artifacts.subscriptions.push(sub);
        entity.update(cx, |input, cx| input.focus(window, cx));
        self.live_artifacts.reply_thread_id = Some(thread_id);
        self.live_artifacts.reply_input = Some(entity);
        self.live_artifacts.action_error = None;
        cx.notify();
    }

    pub(crate) fn submit_live_artifact_reply(&mut self, cx: &mut Context<Self>) {
        if self.live_artifacts.is_action_busy() || !self.services_ready() {
            return;
        }
        let (Some(art_id), Some(thread_id), Some(input)) = (
            self.live_artifacts
                .detail
                .as_ref()
                .map(|d| d.summary.id.clone()),
            self.live_artifacts.reply_thread_id.clone(),
            self.live_artifacts.reply_input.clone(),
        ) else {
            return;
        };
        if !self
            .live_artifacts
            .detail
            .as_ref()
            .is_some_and(ArtifactDetail::can_comment)
            || input.read(cx).is_composing()
        {
            return;
        }
        let body = input.read(cx).value().trim().to_owned();
        if body.is_empty() || body.chars().count() > ARTIFACT_COMMENT_MAX_CHARS {
            self.live_artifacts.action_error = Some("invalid_request".into());
            cx.notify();
            return;
        }
        let row_id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            row_id,
            json!({ "action": "reply", "id": art_id, "threadId": thread_id, "body": body }),
            cx,
        ) {
            self.live_artifacts.action_in_flight = Some(PendingAction {
                token,
                row_id,
                kind: ActionKind::Reply {
                    id: art_id,
                    thread_id,
                },
            });
            self.live_artifacts.action_error = None;
            cx.notify();
        }
    }

    pub(crate) fn toggle_live_artifact_resolve(
        &mut self,
        thread_id: String,
        resolved: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live_artifacts.is_action_busy() || !self.services_ready() {
            return;
        }
        let Some(art_id) = self
            .live_artifacts
            .detail
            .as_ref()
            .map(|d| d.summary.id.clone())
        else {
            return;
        };
        let row_id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            row_id,
            json!({ "action": "resolve", "id": art_id, "threadId": thread_id, "resolved": resolved }),
            cx,
        ) {
            self.live_artifacts.action_in_flight = Some(PendingAction {
                token,
                row_id,
                kind: ActionKind::Resolve {
                    id: art_id,
                    thread_id,
                },
            });
            self.live_artifacts.action_error = None;
            cx.notify();
        }
    }

    pub(crate) fn receive_artifacts(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_artifacts.thumbnails.matches_token(token) {
            self.handle_live_artifact_thumbnail_response(id, token, result, cx);
            return;
        }
        if self.receive_artifact_plugin_export_source(id, token, &result, cx) {
            return;
        }
        if self.live_artifacts.matches_export_token(token) {
            let outcome = self.live_artifacts.finish_export_response(
                id,
                token,
                self.active,
                self.page == Page::Artifacts,
                result,
            );
            self.handle_live_export_outcome(outcome, cx);
            cx.notify();
            return;
        }
        if self.live_artifacts.matches_import_token(token) {
            let outcome =
                self.live_artifacts
                    .finish_import_response(id, token, self.active, result);
            self.handle_live_import_outcome(outcome, cx);
            cx.notify();
            return;
        }
        if self.handle_live_artifact_capture_response(id, token, result.clone(), cx) {
            return;
        }
        if self.live_artifacts.matches_stop_sync_token(token) {
            let outcome = self.live_artifacts.finish_stop_sync_response(
                id,
                token,
                self.active,
                self.page == Page::Artifacts,
                result,
            );
            self.handle_live_stop_sync_outcome(outcome, cx);
            return;
        }
        if self.live_artifacts.images.matches_token(token) {
            self.handle_live_image_response(id, token, result, cx);
            return;
        }
        if self.live_artifacts.deck.images.matches_token(token) {
            self.handle_live_deck_image_response(id, token, result, cx);
            return;
        }
        if self.live_artifacts.deck.matches_read_token(token) {
            let current_session_key = self.current_local_live_session_key().map(str::to_owned);
            let remote = self.is_remote_workspace();
            if self.live_artifacts.deck.apply_read_response(
                id,
                token,
                self.active,
                current_session_key.as_deref(),
                remote,
                result,
            ) {
                cx.notify();
            }
            return;
        }
        if self.handle_live_artifact_frame_response(id, token, result.clone(), _window, cx) {
            return;
        }
        if self
            .live_artifacts
            .apply_office_summary_response(id, token, self.active, result.clone())
        {
            cx.notify();
            return;
        }
        if self
            .live_artifacts
            .apply_inspect_html_response(id, token, self.active, result.clone())
        {
            cx.notify();
            return;
        }
        if self
            .live_artifacts
            .apply_canvas_ops_response(id, token, self.active, result.clone())
        {
            cx.notify();
            return;
        }
        if self
            .live_artifacts
            .apply_consents_response(id, token, self.active, result.clone())
        {
            cx.notify();
            return;
        }
        let restoring_from_thread = self.page == Page::Chat
            && self
                .live_artifacts
                .action_in_flight
                .as_ref()
                .is_some_and(|p| p.token == token && matches!(p.kind, ActionKind::Restore));
        let was_open_office = self
            .live_artifacts
            .action_in_flight
            .as_ref()
            .is_some_and(|p| p.token == token && matches!(p.kind, ActionKind::OpenOfficeFile));
        let was_mark_sent = self
            .live_artifacts
            .action_in_flight
            .as_ref()
            .is_some_and(|p| p.token == token && matches!(p.kind, ActionKind::MarkSent { .. }));
        let was_version_edit = self
            .live_artifacts
            .action_in_flight
            .as_ref()
            .is_some_and(|p| {
                p.token == token
                    && matches!(
                        p.kind,
                        ActionKind::EditElement { .. }
                            | ActionKind::SetParams { .. }
                            | ActionKind::WriteContent { .. }
                            | ActionKind::RestoreVersion { .. }
                            | ActionKind::CanvasConvert { .. }
                    )
            });
        let was_comment_change = self
            .live_artifacts
            .comments_in_flight
            .is_some_and(|p| p.token == token)
            || self
                .live_artifacts
                .action_in_flight
                .as_ref()
                .is_some_and(|p| {
                    p.token == token
                        && matches!(
                            p.kind,
                            ActionKind::Comment { .. }
                                | ActionKind::Reply { .. }
                                | ActionKind::Resolve { .. }
                                | ActionKind::DeleteComment { .. }
                                | ActionKind::DeleteCommentMessage { .. }
                                | ActionKind::Repin { .. }
                        )
                });
        let is_comments_push = token == 0
            && result
                .as_ref()
                .ok()
                .and_then(|v| v.get("event"))
                .and_then(Value::as_str)
                == Some("comments");
        let is_consents_changed_push = token == 0
            && result
                .as_ref()
                .ok()
                .and_then(|v| v.get("event"))
                .and_then(Value::as_str)
                == Some("consentsChanged");
        let changed = self
            .live_artifacts
            .apply_response(id, token, self.active, result);
        self.finish_live_artifact_frame_action(id, token, changed, cx);
        if !changed {
            return;
        }
        self.advance_gallery_batch(token, cx);
        if restoring_from_thread && let Some(code) = self.live_artifacts.action_error.as_deref() {
            self.notice(artifact_error_label(code, self.theme), cx);
        }
        if was_comment_change {
            self.sync_live_artifact_frame_threads();
        }
        if was_version_edit
            && self.live_artifacts.action_error.is_none()
            && let Some(art_id) = self
                .live_artifacts
                .detail
                .as_ref()
                .map(|d| d.summary.id.clone())
            && self.live_artifacts.frame.is_open_for(&art_id)
        {
            self.reload_live_artifact_frame(cx);
        }
        if was_open_office
            && let Some(new_id) = self.live_artifacts.selected_id.clone()
            && self.live_artifacts.detail.is_none()
        {
            self.open_live_artifact(new_id, cx);
        } else if (is_comments_push || was_mark_sent) && self.page == Page::Artifacts {
            self.retry_live_artifact_comments(cx);
        } else if is_consents_changed_push && self.live_artifacts.consents_open {
            self.request_live_artifact_consents(cx);
        } else if self.live_artifacts.dirty
            && (self.page == Page::Artifacts
                || matches!(self.pane, Some(Pane::Artifacts | Pane::Deck)))
        {
            self.ensure_live_artifacts_loaded(cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_summary(id: &str, title: &str, version: u64, deleted_at: Option<i64>) -> Value {
        json!({
            "id": id,
            "title": title,
            "kind": "document",
            "project": "/repo/kettu",
            "projectName": "kettu",
            "sessionId": "sess-1",
            "sessionTitle": "Design",
            "version": version,
            "size": 512,
            "updatedAt": 2000,
            "deletedAt": deleted_at,
            "unseen": deleted_at.is_none(),
            "editing": false,
            "supported": true,
        })
    }

    #[test]
    fn diagram_preview_and_page_exports_are_available_together() {
        let content: ArtifactContent = serde_json::from_value(json!({
          "kind":"diagram", "pages":[
             {"name":"Start","width":600,"height":280,"light":"<svg/>","dark":"<svg/>"}
          ]
        }))
        .unwrap();
        let ArtifactContent::Diagram { pages, raw_json } = content else {
            panic!("expected a diagram")
        };
        assert!(raw_json.is_none());
        assert_eq!(pages[0].name, "Start");
        assert_eq!(
            export::ExportFormat::for_kind(LiveKind::Diagram),
            &[export::ExportFormat::Svg, export::ExportFormat::Mmd]
        );
    }

    #[test]
    fn diagram_change_target_matching_resolves_pages_by_name_number_and_label() {
        let content: ArtifactContent = serde_json::from_value(json!({
            "kind": "diagram",
            "pages": [
                { "name": "Overview", "width": 600, "height": 280, "light": "<svg/>", "dark": "<svg/>" },
                { "name": "Data Flow", "width": 600, "height": 280, "light": "<svg/>", "dark": "<svg/>" }
            ]
        }))
        .unwrap();
        let ArtifactContent::Diagram { pages, .. } = content else {
            panic!("expected diagram");
        };

        let target = |raw: Value| serde_json::from_value::<ChangeTarget>(raw).unwrap();
        assert_eq!(
            match_diagram_change_target(
                &pages,
                &target(json!({ "label": "Node A", "pageName": "Data Flow" }))
            ),
            Some(1)
        );
        assert_eq!(
            match_diagram_change_target(
                &pages,
                &target(json!({ "label": "Page 2", "pageNumber": 2 }))
            ),
            Some(1)
        );
        assert_eq!(
            match_diagram_change_target(
                &pages,
                &target(json!({ "label": "Node B", "frameName": "overview" }))
            ),
            Some(0)
        );
        assert_eq!(
            match_diagram_change_target(&pages, &target(json!({ "label": "Data Flow · Worker" }))),
            Some(1)
        );
        assert_eq!(
            match_diagram_change_target(&pages, &target(json!({ "label": "Overview" }))),
            Some(0)
        );
        assert_eq!(
            match_diagram_change_target(
                &pages,
                &target(json!({ "label": "Missing", "pageNumber": 5 }))
            ),
            None
        );
        assert_eq!(
            match_diagram_change_target(&[], &target(json!({ "label": "Overview" }))),
            None
        );
    }

    #[test]
    fn list_validates_token_and_row_and_preserves_truncation() {
        let mut state = State {
            list_in_flight: Some(PendingRequest {
                token: 7,
                row_id: 2,
            }),
            ..Default::default()
        };
        let payload = json!({
            "items": [sample_summary("art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3", "Spec", 2, None)],
            "deleted": [],
            "itemsTruncated": true,
            "deletedTruncated": false,
        });

        assert!(!state.apply_response(2, 8, 2, Ok(payload.clone())));
        assert!(state.list_in_flight.is_some());

        assert!(!state.apply_response(2, 7, 3, Ok(payload.clone())));
        assert!(state.list_in_flight.is_none());
        assert!(state.dirty);
        assert!(state.items.is_empty());

        state.list_in_flight = Some(PendingRequest {
            token: 9,
            row_id: 3,
        });
        assert!(state.apply_response(3, 9, 3, Ok(payload)));
        assert!(state.loaded);
        assert!(!state.dirty);
        assert!(state.items_truncated);
        assert_eq!(state.items.len(), 1);
    }

    #[test]
    fn markdown_cache_caps_blocks_and_paginates_in_batches() {
        let mut md = String::new();
        for i in 0..450 {
            md.push_str(&format!("Paragraph {i}\n\n"));
        }
        let mut cache = CachedMarkdown::from_markdown(&md);
        assert_eq!(cache.blocks.len(), MAX_MARKDOWN_BLOCKS);
        assert!(cache.truncated_blocks);
        assert_eq!(cache.visible_limit, MARKDOWN_BATCH_SIZE);
        cache.show_more();
        assert_eq!(cache.visible_limit, MARKDOWN_BATCH_SIZE * 2);
    }

    #[test]
    fn restore_version_and_comment_and_save_update_state_cleanly() {
        let id = "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3";
        let mut state = State {
            selected_id: Some(id.into()),
            read_in_flight: Some(PendingRead {
                token: 1,
                row_id: 0,
                artifact_id: id.into(),
            }),
            ..Default::default()
        };
        assert!(state.apply_response(
            0,
            1,
            0,
            Ok(json!({
                "detail": {
                    "summary": sample_summary(id, "Spec", 2, None),
                    "version": 1,
                    "latestVersion": 2,
                    "title": "Spec",
                    "files": [],
                    "content": {
                        "kind": "document",
                        "markdown": "# Old v1\n\nBody",
                        "truncated": false,
                        "imageCount": 0,
                        "anchors": [{ "offset": 0, "tag": "h1", "text": "Old v1" }],
                        "suggestedSavePath": "Spec.md"
                    },
                    "versions": [],
                    "comments": [],
                    "commentsError": null
                }
            }))
        ));
        assert!(state.markdown_cache.is_some());
        assert_eq!(state.markdown_cache.as_ref().unwrap().blocks.len(), 2);

        // Restore historical version updates detail + list + cached markdown.
        state.action_in_flight = Some(PendingAction {
            token: 2,
            row_id: 0,
            kind: ActionKind::RestoreVersion { id: id.into() },
        });
        assert!(state.apply_response(
            0,
            2,
            0,
            Ok(json!({
                "items": [sample_summary(id, "Spec", 3, None)],
                "deleted": [],
                "detail": {
                    "summary": sample_summary(id, "Spec", 3, None),
                    "version": 3,
                    "latestVersion": 3,
                    "title": "Spec",
                    "files": [],
                    "content": {
                        "kind": "document",
                        "markdown": "# Restored v3\n\nBody\n\nExtra",
                        "truncated": false,
                        "imageCount": 0,
                        "anchors": [],
                        "suggestedSavePath": "Spec.md"
                    },
                    "versions": [],
                    "comments": [],
                    "commentsError": null
                }
            }))
        ));
        assert_eq!(state.detail.as_ref().unwrap().version, 3);
        assert_eq!(state.markdown_cache.as_ref().unwrap().blocks.len(), 3);

        // Creating a new comment appends to thread list.
        state.action_in_flight = Some(PendingAction {
            token: 3,
            row_id: 0,
            kind: ActionKind::Comment { id: id.into() },
        });
        assert!(state.apply_response(
            0,
            3,
            0,
            Ok(json!({
                "id": id,
                "thread": {
                    "id": "thr_01J9Z3K4V5W6X7Y8Z9A0B1C2D3",
                    "resolved": false,
                    "anchorText": "Restored v3",
                    "anchorPath": "document.md",
                    "anchorVersion": 3,
                    "anchorPage": null,
                    "comments": [{ "byAgent": false, "createdAt": 3000, "body": "Looks right" }]
                }
            }))
        ));
        assert_eq!(
            state
                .detail
                .as_ref()
                .unwrap()
                .comments
                .as_ref()
                .unwrap()
                .len(),
            1
        );

        // SaveToProject success records saved_notice.
        state.action_in_flight = Some(PendingAction {
            token: 4,
            row_id: 0,
            kind: ActionKind::SaveToProject {
                id: id.into(),
                path: "docs/Spec.md".into(),
            },
        });
        assert!(state.apply_response(0, 4, 0, Ok(json!({ "id": id, "path": "docs/Spec.md" }))));
        assert_eq!(state.saved_notice.as_deref(), Some("docs/Spec.md"));
    }

    #[test]
    fn detail_read_comments_failure_never_pretends_empty_and_recovers() {
        let id = "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3";
        let mut state = State {
            selected_id: Some(id.into()),
            read_in_flight: Some(PendingRead {
                token: 11,
                row_id: 0,
                artifact_id: id.into(),
            }),
            ..Default::default()
        };
        let read_payload = json!({
            "detail": {
                "summary": sample_summary(id, "Spec", 2, None),
                "version": 2,
                "latestVersion": 2,
                "title": "Spec",
                "files": [{ "path": "document.md", "size": 20, "type": "text/markdown" }],
                "filesTruncated": false,
                "content": { "kind": "document", "markdown": "# Spec", "truncated": false, "imageCount": 0 },
                "versions": [{ "version": 2, "createdAt": 2000, "byAgent": true, "note": "v2", "size": 20 }],
                "versionsTruncated": false,
                "comments": null,
                "commentsTruncated": false,
                "commentsError": "request_failed"
            }
        });
        assert!(state.apply_response(0, 11, 0, Ok(read_payload)));
        let detail = state.detail.as_ref().unwrap();
        assert!(detail.comments.is_none());
        assert_eq!(detail.comments_error.as_deref(), Some("request_failed"));

        state.comments_in_flight = Some(PendingRequest {
            token: 12,
            row_id: 0,
        });
        assert!(state.apply_response(
            0,
            12,
            0,
            Ok(json!({
                "id": id,
                "threads": [{
                    "id": "thr_01J9Z3K4V5W6X7Y8Z9A0B1C2D3",
                    "resolved": false,
                    "anchorText": "Spec",
                    "anchorPath": "document.md",
                    "anchorVersion": 2,
                    "comments": [{ "byAgent": false, "createdAt": 2100, "body": "Check edge case" }]
                }],
                "truncated": false
            }))
        ));
        let detail = state.detail.as_ref().unwrap();
        assert_eq!(detail.comments.as_ref().unwrap().len(), 1);
        assert!(detail.comments_error.is_none());
    }

    #[test]
    fn push_events_ignored_before_load_and_mark_dirty_after() {
        let mut state = State::default();
        assert!(!state.apply_response(0, 0, 0, Ok(json!({ "event": "changed" }))));
        state.loaded = true;
        assert!(state.apply_response(0, 0, 0, Ok(json!({ "event": "changed" }))));
        assert!(state.dirty);
    }

    #[test]
    fn canvas_web_and_changes_deserialize_and_select_initial_page() {
        let id = "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D7";
        let mut state = State {
            selected_id: Some(id.into()),
            read_in_flight: Some(PendingRead {
                token: 21,
                row_id: 0,
                artifact_id: id.into(),
            }),
            ..Default::default()
        };
        assert!(state.apply_response(
            0,
            21,
            0,
            Ok(json!({
                "detail": {
                    "summary": sample_summary(id, "Flow Canvas", 2, None),
                    "version": 2,
                    "latestVersion": 2,
                    "title": "Flow Canvas",
                    "files": [],
                    "content": {
                        "kind": "canvas",
                        "source": "live",
                        "legacy": false,
                        "canvases": [{ "id": "c1", "name": "Main Flow" }],
                        "pages": [{
                            "id": "p1",
                            "canvasId": "c1",
                            "canvasName": "Main Flow",
                            "name": "Landing",
                            "file": "home.html",
                            "x": 0,
                            "y": 0,
                            "width": 1280,
                            "height": 800,
                            "locked": true
                        }],
                        "notes": [{
                            "id": "n1",
                            "canvasId": "c1",
                            "kind": "sticky",
                            "color": "yellow",
                            "text": "Hero copy",
                            "done": false,
                            "byAgent": false,
                            "x": 1300,
                            "y": 40,
                            "width": 200,
                            "height": 140
                        }],
                        "totalCanvases": 1,
                        "totalPages": 1,
                        "totalNotes": 1,
                        "truncated": false
                    },
                    "versions": [],
                    "changes": {
                        "from": 1,
                        "to": 2,
                        "kind": "frames",
                        "count": 1,
                        "items": ["Landing"],
                        "truncated": false
                    },
                    "changesError": null,
                    "comments": [],
                    "commentsError": null
                }
            }))
        ));
        assert_eq!(state.selected_canvas_id.as_deref(), Some("c1"));
        assert_eq!(state.selected_canvas_page_id.as_deref(), Some("p1"));
        assert_eq!(state.canvas_zoom(), 100);
        let detail = state.detail.as_ref().unwrap();
        assert_eq!(detail.changes.as_ref().unwrap().kind, "frames");
        assert!(detail.changes_error.is_none());
        assert!(matches!(detail.content, ArtifactContent::Canvas(_)));

        let web: ArtifactContent = serde_json::from_value(json!({
            "kind": "web",
            "entryPath": "index.html",
            "pageTitle": "Demo",
            "headings": ["Overview"],
            "fileCount": 2,
            "totalBytes": 3072
        }))
        .unwrap();
        assert!(matches!(web, ArtifactContent::Web(_)));

        let failed_changes_detail: ArtifactDetail = serde_json::from_value(json!({
            "summary": sample_summary(id, "Flow Canvas", 2, None),
            "version": 2,
            "latestVersion": 2,
            "title": "Flow Canvas",
            "files": [],
            "content": { "kind": "web", "entryPath": "index.html", "pageTitle": null, "headings": [], "fileCount": 1, "totalBytes": 128 },
            "versions": [],
            "changes": null,
            "changesError": "request_failed",
            "comments": [],
            "commentsError": null
        }))
        .unwrap();
        assert!(failed_changes_detail.changes.is_none());
        assert_eq!(
            failed_changes_detail.changes_error.as_deref(),
            Some("request_failed")
        );
    }

    #[test]
    fn export_response_drops_stale_targets_and_slides_preserves_aspect() {
        let id = "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D4";
        let detail: ArtifactDetail = serde_json::from_value(json!({
            "summary": {
                "id": id,
                "title": "Q4 Deck",
                "kind": "slides",
                "project": "/repo/kettu",
                "projectName": "kettu",
                "sessionId": "sess-1",
                "sessionTitle": "Deck",
                "version": 2,
                "size": 1024,
                "updatedAt": 2000,
                "deletedAt": null,
                "unseen": false,
                "editing": false,
                "supported": true
            },
            "version": 2,
            "latestVersion": 2,
            "title": "Q4 Deck",
            "files": [],
            "content": {
                "kind": "slides",
                "deckTitle": "Q4 Deck",
                "aspect": "4:3",
                "totalSlides": 1,
                "truncated": false,
                "slides": [{
                    "index": 1,
                    "layout": "title",
                    "title": "Intro",
                    "subtitle": null,
                    "notes": null
                }]
            },
            "versions": [],
            "comments": [],
            "commentsError": null
        }))
        .unwrap();
        assert!(matches!(
            &detail.content,
            ArtifactContent::Slides {
                aspect: Some(asp),
                ..
            } if asp == "4:3"
        ));

        let mut state = State {
            selected_id: Some(id.into()),
            detail: Some(detail),
            export_in_flight: Some(export::PendingExport {
                token: 41,
                row_id: 1,
                artifact_id: id.into(),
                version: 2,
                format: export::ExportFormat::Pptx,
            }),
            ..Default::default()
        };
        let ready_json = json!({
            "action": "export",
            "status": "ready",
            "id": id,
            "version": 2,
            "format": "pptx",
            "suggestedName": "Q4 Deck.pptx",
            "extension": "pptx",
            "size": 5,
            "base64": "SGVsbG8="
        });

        // Navigating away from Artifacts page drops export cleanly as Stale.
        assert_eq!(
            state.finish_export_response(1, 41, 1, false, Ok(ready_json.clone())),
            export::ExportOutcome::Stale
        );

        // Matching row, page, artifact, and version yields Ready.
        state.export_in_flight = Some(export::PendingExport {
            token: 42,
            row_id: 1,
            artifact_id: id.into(),
            version: 2,
            format: export::ExportFormat::Pptx,
        });
        assert!(matches!(
            state.finish_export_response(1, 42, 1, true, Ok(ready_json)),
            export::ExportOutcome::Ready(_)
        ));
    }

    #[test]
    fn markdown_blocks_preserve_offsets_headings_and_inline_images() {
        let md = "# Intro\n\nSome body.\n\n![System diagram](images/diagram.png)\n\n## Details\n";
        let mut cache = CachedMarkdown::from_markdown(md);
        assert_eq!(cache.blocks.len(), 4);
        assert_eq!(cache.blocks[0].offset(), 0);
        assert_eq!(cache.blocks[0].tag(), "h1");
        assert!(matches!(
            &cache.blocks[2],
            MarkdownBlock::Image { alt, path, .. }
                if alt == "System diagram" && path == "images/diagram.png"
        ));
        let headings = cache.headings();
        assert_eq!(headings, vec![(0, 1, "Intro"), (3, 2, "Details")]);

        // Unsafe or external image URLs are not turned into artifact image blocks.
        let ext = CachedMarkdown::from_markdown(
            "![ext](https://example.com/a.png)\n![svg](images/a.svg)",
        );
        assert!(
            !ext.blocks
                .iter()
                .any(|b| matches!(b, MarkdownBlock::Image { .. }))
        );

        cache.visible_limit = 1;
        cache.ensure_visible(3);
        assert!(cache.visible_limit >= 4);

        let with_mermaid = CachedMarkdown::from_markdown(
            "```Mermaid\nflowchart TD\n  A --> B\n```\n\n    indented code\n",
        );
        assert!(matches!(
            &with_mermaid.blocks[0],
            MarkdownBlock::Code { lang: Some(lang), text, .. }
                if lang == "mermaid" && text.contains("A --> B")
        ));
        assert!(matches!(
            &with_mermaid.blocks[1],
            MarkdownBlock::Code { lang: None, .. }
        ));
    }

    #[test]
    fn hidden_ids_office_file_and_save_back_conflict_transitions() {
        let id = "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D8";
        let mut summary = sample_summary(id, "Quarterly Report", 2, None);
        summary["officeFile"] = json!({
            "path": "reports/q4.docx",
            "format": "docx",
            "sync": true,
            "ask": true,
            "stopped": null,
        });
        let mut state = State {
            list_in_flight: Some(PendingRequest {
                token: 51,
                row_id: 0,
            }),
            ..Default::default()
        };
        assert!(state.apply_response(
            0,
            51,
            0,
            Ok(json!({
                "items": [summary],
                "deleted": [],
                "hiddenIds": ["art_hidden_1", "art_hidden_2"],
                "hiddenCount": 2,
                "itemsTruncated": false,
                "deletedTruncated": false,
            }))
        ));
        assert_eq!(state.hidden_count, 2);
        assert_eq!(state.hidden_ids.len(), 2);
        let office = state.office_file(id).expect("office link extracted");
        assert_eq!(office.path, "reports/q4.docx");
        assert!(office.sync);

        // External conflict during saveBack opens confirmed conflict prompt.
        let link = office.clone();
        state.action_in_flight = Some(PendingAction {
            token: 52,
            row_id: 0,
            kind: ActionKind::SaveBack {
                id: id.into(),
                version: 2,
                file: link,
                sync: true,
            },
        });
        assert!(state.apply_response(0, 52, 0, Err("conflict".into())));
        let confirm = state
            .confirm_save_back
            .as_ref()
            .expect("conflict triggers SaveBack confirmation");
        assert!(confirm.changed);
        assert_eq!(confirm.version, 2);

        // Push event syncStopped clears sync flag and shows notice when selected.
        state.selected_id = Some(id.into());
        assert!(state.apply_response(
            0,
            0,
            0,
            Ok(json!({
                "event": "syncStopped",
                "id": id,
                "path": "reports/q4.docx",
            }))
        ));
        assert!(!state.office_file(id).unwrap().sync);
        assert_eq!(
            state.office_file(id).unwrap().stopped.as_deref(),
            Some("changed")
        );
        assert_eq!(
            state.sync_stopped_notice.as_deref(),
            Some("reports/q4.docx")
        );
    }

    #[test]
    fn push_events_handle_presence_consents_and_runtime() {
        let id = "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D9";
        let mut state = State {
            loaded: true,
            ..Default::default()
        };

        assert!(state.apply_response(
            0,
            0,
            0,
            Ok(json!({
                "event": "writing",
                "id": id,
                "writing": { "placeKind": "section", "name": "Summary" },
            }))
        ));
        assert_eq!(
            state.writing_by_id.get(id).and_then(|w| w.name.as_deref()),
            Some("Summary")
        );
        assert!(state.apply_response(
            0,
            0,
            0,
            Ok(json!({ "event": "writing", "id": id, "writing": null }))
        ));
        assert!(!state.writing_by_id.contains_key(id));

        assert!(state.apply_response(
            0,
            0,
            0,
            Ok(json!({
                "event": "activity",
                "id": id,
                "viewers": 2,
                "sessions": [{ "sessionId": "s1", "agentId": "claude", "editing": true, "doing": "write", "page": "p1" }],
                "clients": [{ "kind": "phone", "label": "iPhone", "page": "Overview" }],
            }))
        ));
        let act = state.activity_by_id.get(id).expect("activity stored");
        assert_eq!(act.viewers, 2);
        assert_eq!(act.sessions.len(), 1);
        assert_eq!(act.clients.len(), 1);

        assert!(state.apply_response(
            0,
            0,
            0,
            Ok(json!({
                "event": "consentAsked",
                "ask": {
                    "requestId": "req-1",
                    "artifactId": id,
                    "title": "Dashboard",
                    "project": "/repo/app",
                    "projectName": "app",
                    "capability": "files",
                }
            }))
        ));
        assert_eq!(state.consent_asks.len(), 1);
        assert!(state.apply_response(
            0,
            0,
            0,
            Ok(json!({
                "event": "consentSettled",
                "requestId": "req-1",
                "artifactId": id,
                "reload": true,
            }))
        ));
        assert!(state.consent_asks.is_empty());

        // Runtime stream event deserializes cleanly and does not force a redraw.
        assert!(!state.apply_response(
            0,
            0,
            0,
            Ok(json!({ "event": "runtime", "stream": "s1", "answer": { "ok": true } }))
        ));
    }

    #[test]
    fn saved_position_restores_slide_and_canvas_state() {
        let id = "art_01J9Z3K4V5W6X7Y8Z9A0B1C2DA";
        let mut state = State {
            selected_id: Some(id.into()),
            read_in_flight: Some(PendingRead {
                token: 61,
                row_id: 0,
                artifact_id: id.into(),
            }),
            ..Default::default()
        };
        assert!(state.apply_response(
            0,
            61,
            0,
            Ok(json!({
                "detail": {
                    "summary": sample_summary(id, "Deck", 2, None),
                    "version": 2,
                    "latestVersion": 2,
                    "title": "Deck",
                    "files": [],
                    "position": { "place": { "kind": "slide", "number": 2, "slug": null }, "camera": null },
                    "content": {
                        "kind": "slides",
                        "deckTitle": "Deck",
                        "totalSlides": 2,
                        "truncated": false,
                        "slides": [
                            { "index": 1, "layout": "title", "title": "One", "subtitle": null, "notes": null },
                            { "index": 2, "layout": "bullets", "title": "Two", "subtitle": null, "notes": null }
                        ]
                    },
                    "versions": [],
                    "comments": [],
                    "commentsError": null
                }
            }))
        ));
        assert_eq!(state.selected_slide, 1);
    }

    #[test]
    fn comments_history_and_typed_json_patch_helpers_work() {
        let fresh_thread = CommentThread {
            id: "thr_1".into(),
            resolved: false,
            anchor_text: "Heading".into(),
            anchor_path: "document.md".into(),
            anchor_version: 1,
            anchor_offset: Some(0),
            anchor_page: None,
            anchor_tag: None,
            anchor_page_name: None,
            anchor_page_number: None,
            anchor_missing: false,
            resolved_at: None,
            sent_to: None,
            sent_at: None,
            comments: vec![CommentMessage {
                n: 0,
                by_agent: false,
                by_owner: true,
                created_at: 100,
                body: "Tighten copy".into(),
                sent_at: None,
            }],
        };
        assert!(!comments_ops::thread_has_history(&fresh_thread));
        assert!(comments_ops::thread_has_unsent_owner_comment(&fresh_thread));
        let formatted =
            comments_ops::format_comments_for_session("art_1", "Spec", &[&fresh_thread]);
        assert!(formatted.contains("Tighten copy"));

        let legacy_sent = CommentThread {
            sent_at: Some(200),
            ..fresh_thread.clone()
        };
        assert!(comments_ops::thread_has_history(&legacy_sent));
        assert!(!comments_ops::thread_has_unsent_owner_comment(&legacy_sent));

        // Slide JSON patching and slide structure mutations.
        let deck = r#"{"slides":[{"layout":"bullets","title":"Old","bullets":["A"]}]}"#;
        let patched = editing::patch_slide_json(deck, 0, "New", "Sub", "One\nTwo", "Note")
            .expect("slide patched");
        let parsed: Value = serde_json::from_str(&patched).unwrap();
        assert_eq!(parsed["slides"][0]["title"], "New");
        assert_eq!(parsed["slides"][0]["bullets"].as_array().unwrap().len(), 2);
        let (added, idx) = editing::mutate_deck_slides_json(&patched, "add", 0).unwrap();
        assert_eq!(idx, 1);
        let added_val: Value = serde_json::from_str(&added).unwrap();
        assert_eq!(added_val["slides"].as_array().unwrap().len(), 2);

        // Sheet cell patching handles formulas, numbers, and deletions.
        let wb = r#"{"sheets":[{"name":"S1","cells":{"A1":10}}]}"#;
        let wb2 = editing::patch_sheet_cell_json(wb, 0, "B2", "=SUM(A1:A1)").unwrap();
        let wb2_val: Value = serde_json::from_str(&wb2).unwrap();
        assert_eq!(wb2_val["sheets"][0]["cells"]["B2"]["f"], "=SUM(A1:A1)");
        let wb3 = editing::patch_sheet_cell_json(&wb2, 0, "A1", "").unwrap();
        let wb3_val: Value = serde_json::from_str(&wb3).unwrap();
        assert!(wb3_val["sheets"][0]["cells"].get("A1").is_none());
    }
}
