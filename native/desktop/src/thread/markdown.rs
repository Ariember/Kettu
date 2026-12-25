use std::{cell::RefCell, ops::Range, rc::Rc, sync::Arc, time::Duration};

use gpui::{
    Animation, AnimationExt as _, AnyElement, ClipboardItem, Context, Div, FontStyle, FontWeight,
    HighlightStyle, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, StrikethroughStyle, Styled as _, TextAlign,
    WhiteSpace, div, prelude::FluentBuilder as _, px,
};
use pulldown_cmark::{
    Alignment, BlockQuoteKind, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd,
};

use crate::{
    Workbench,
    ui::{Theme, col, icon, row},
};

use super::{
    CopiedTarget,
    selection::{
        InlinePill, LinkIcon, LinkSpan, SelectableId, SelectableText, SelectionState,
        SourceSegment, link_icon_for_url, push_link_icon_pad,
    },
};

pub(crate) mod command;
pub(crate) mod plugin_slot;
mod tail;

pub(super) use plugin_slot::CodeFenceSlots;

const CODE_FOLD_THRESHOLD: usize = 20;
const CODE_FOLD_HEAD_LINES: usize = 16;

const INLINE_CODE_PAD: char = '\u{00A0}';

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SynKind {
    Keyword,
    StringLit,
    Number,
    Function,
    TypeName,
    Comment,
    DiffAdd,
    DiffDel,
    DiffHunk,
}

impl SynKind {
    pub fn style(self, t: Theme) -> HighlightStyle {
        let role = match self {
            Self::Keyword => Some("keyword"),
            Self::StringLit => Some("string"),
            Self::Number => Some("number"),
            Self::Function => Some("function"),
            Self::TypeName => Some("type"),
            Self::Comment => Some("comment"),
            _ => None,
        };
        if let Some(style) = role.and_then(|key| crate::settings::themes::syntax_style(t, key)) {
            return style;
        }
        match self {
            Self::Keyword => HighlightStyle {
                color: Some(t.c("syntax-keyword")),
                ..Default::default()
            },
            Self::StringLit => HighlightStyle {
                color: Some(t.c("syntax-string")),
                ..Default::default()
            },
            Self::Number => HighlightStyle {
                color: Some(t.c("syntax-number")),
                ..Default::default()
            },
            Self::Function => HighlightStyle {
                color: Some(t.c("syntax-function")),
                ..Default::default()
            },
            Self::TypeName => HighlightStyle {
                color: Some(t.c("syntax-type")),
                ..Default::default()
            },
            Self::Comment => HighlightStyle {
                color: Some(t.c("syntax-comment")),
                font_style: Some(FontStyle::Italic),
                ..Default::default()
            },
            Self::DiffAdd => HighlightStyle {
                color: Some(t.c("code-success")),
                ..Default::default()
            },
            Self::DiffDel => HighlightStyle {
                color: Some(t.c("code-danger")),
                ..Default::default()
            },
            Self::DiffHunk => HighlightStyle {
                color: Some(t.c("syntax-function")),
                ..Default::default()
            },
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct InlineSpan {
    pub range: Range<usize>,
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub link: bool,
}

#[derive(Clone, Default)]
pub(super) struct RichTextData {
    pub raw_text: SharedString,
    pub spans: Arc<[InlineSpan]>,
    pub pad_bytes: Arc<[usize]>,
    pub code_pills: Arc<[Range<usize>]>,
    pub links: Arc<[LinkSpan]>,
}

impl RichTextData {
    pub fn is_empty(&self) -> bool {
        self.raw_text.is_empty()
    }

    pub fn render(
        &self,
        id_prefix: &'static str,
        node: SelectableId,
        rctx: &MarkdownRenderCtx<'_>,
        base_bold: Option<FontWeight>,
    ) -> SelectableText {
        let t = rctx.theme;
        let mut highlights = Vec::with_capacity(self.spans.len());
        let mut mono_ranges = Vec::new();
        let mono_name: SharedString = rctx.settings.code_family().into();

        for span in self.spans.iter() {
            if span.range.start >= span.range.end {
                continue;
            }
            let mut hs = HighlightStyle::default();
            if span.code {
                hs.color = Some(t.c("code-inline"));
                mono_ranges.push((span.range.clone(), mono_name.clone()));
            } else if span.link {
                hs.color = Some(t.c("link"));
            } else if span.bold {
                hs.color = Some(t.c("thread-ink"));
            }

            if span.bold {
                hs.font_weight = Some(FontWeight::SEMIBOLD);
            } else if let Some(w) = base_bold {
                hs.font_weight = Some(w);
            }

            if span.italic {
                hs.font_style = Some(FontStyle::Italic);
            }
            if span.strike {
                hs.strikethrough = Some(StrikethroughStyle {
                    thickness: px(1.0),
                    color: Some(t.c("thread-muted")),
                });
            }

            if hs != HighlightStyle::default() {
                highlights.push((span.range.clone(), hs));
            }
        }

        let pill_bg = t.c("bg-code-inline");
        let pills: Arc<[InlinePill]> = self
            .code_pills
            .iter()
            .cloned()
            .map(|range| InlinePill { range, bg: pill_bg })
            .collect::<Vec<_>>()
            .into();

        SelectableText::new(
            (
                id_prefix,
                ((node.msg_ix as u64) << 24) | (node.seg_ix as u64),
            ),
            node,
            self.raw_text.clone(),
            highlights,
            mono_ranges,
            t.c("selection"),
            rctx.selection.clone(),
        )
        .with_inline_meta(
            self.pad_bytes.clone(),
            pills,
            self.links.clone(),
            t.c("border-strong"),
            t.c("link-hover"),
            t.c("text-tertiary"),
            t.c("thread-fox"),
        )
    }
}

type FoldedCode = (SharedString, usize, Arc<[(Range<usize>, SynKind)]>);

#[derive(Clone)]
pub(super) struct CodeBlockData {
    pub lang: SharedString,
    pub raw_lang: SharedString,
    pub is_fenced: bool,
    pub filename: Option<SharedString>,
    pub code: SharedString,
    pub line_count: usize,
    pub spans: Arc<[(Range<usize>, SynKind)]>,
    pub folded_code: Option<FoldedCode>,
}

#[derive(Clone)]
pub(super) struct ListItemData {
    pub marker: SharedString,
    pub checked: Option<bool>,
    pub blocks: Vec<MdBlockKind>,
}

#[derive(Clone)]
pub(super) struct TableBlockData {
    pub alignments: Vec<Alignment>,
    pub headers: Vec<RichTextData>,
    pub rows: Vec<Vec<RichTextData>>,
}

#[derive(Clone)]
pub(super) enum MdBlockKind {
    Paragraph(RichTextData),
    Heading {
        level: u8,
        text: RichTextData,
    },
    Code(CodeBlockData),
    BlockQuote {
        kind: Option<BlockQuoteKind>,
        blocks: Vec<MdBlockKind>,
    },
    List {
        items: Vec<ListItemData>,
    },
    Table(TableBlockData),
    Rule,
}

#[derive(Clone)]
pub(super) struct MdBlock {
    pub source_range: Range<usize>,
    pub kind: MdBlockKind,
}

#[derive(Clone, Default)]
pub(super) struct CachedMarkdown {
    tail: tail::Measurements,
    pub source: String,
    pub blocks: Vec<MdBlock>,
    pub unclosed_fence: bool,
}

impl CachedMarkdown {
    #[cfg(feature = "visual-tests")]
    pub(super) fn skipped_blocks(&self) -> usize {
        self.tail.skipped()
    }

    pub fn sync(&mut self, text: &str) {
        if self.source == text {
            return;
        }

        // Reference definitions apply across the whole document. A shortcut
        // link like [docs] can precede its definition by many batches, and
        // even the delimiter in "[docs]:" can straddle a chunk boundary.
        if !self.source.is_empty()
            && text.starts_with(&self.source)
            && !text.contains("]:")
            && self.blocks.len() >= 2
        {
            // Keep finalized earlier blocks intact; re-parse only the last 2 blocks + delta.
            let keep = self.blocks.len() - 2;
            let reparse_from = self.blocks[keep].source_range.start;
            if reparse_from <= text.len() && text.is_char_boundary(reparse_from) {
                let tail_blocks = parse_markdown_slice(&text[reparse_from..], reparse_from);
                self.tail.retain_prefix(keep);
                self.blocks.truncate(keep);
                self.blocks.extend(tail_blocks);
                self.source.push_str(&text[self.source.len()..]);
                self.unclosed_fence = has_unclosed_code_fence(&text[reparse_from..]);
                return;
            }
        }

        self.tail.retain_prefix(0);
        self.blocks = parse_markdown_slice(text, 0);
        self.source.clear();
        self.source.push_str(text);
        self.unclosed_fence = has_unclosed_code_fence(text);
    }

    pub fn collect_segments(&self, msg_ix: usize, out: &mut Vec<SourceSegment>) {
        let mut seg_ix = 0;
        for block in &self.blocks {
            collect_block_segments(&block.kind, msg_ix, &mut seg_ix, out);
        }
    }

    /// Returns `code_ix` indices of folded code blocks containing at least one match for `words`,
    /// so in-page Find can unfold them automatically when navigating to a match.
    pub(super) fn folded_code_indices_matching(&self, words: &[String]) -> Vec<usize> {
        let mut code_ix = 0;
        let mut out = Vec::new();
        for block in &self.blocks {
            collect_matching_folded_code(&block.kind, words, &mut code_ix, &mut out);
        }
        out
    }
}

fn collect_matching_folded_code(
    kind: &MdBlockKind,
    words: &[String],
    code_ix: &mut usize,
    out: &mut Vec<usize>,
) {
    match kind {
        MdBlockKind::Code(code) => {
            let cur = *code_ix;
            *code_ix += 1;
            if code.folded_code.is_some()
                && !super::find::find_match_ranges(&code.code, words, &[], 1).is_empty()
            {
                out.push(cur);
            }
        }
        MdBlockKind::BlockQuote { blocks, .. } => {
            for sub in blocks {
                collect_matching_folded_code(sub, words, code_ix, out);
            }
        }
        MdBlockKind::List { items } => {
            for item in items {
                for sub in &item.blocks {
                    collect_matching_folded_code(sub, words, code_ix, out);
                }
            }
        }
        _ => {}
    }
}

fn collect_block_segments(
    kind: &MdBlockKind,
    msg_ix: usize,
    seg_ix: &mut usize,
    out: &mut Vec<SourceSegment>,
) {
    match kind {
        MdBlockKind::Paragraph(rich) | MdBlockKind::Heading { text: rich, .. } => {
            if !rich.is_empty() {
                out.push(SourceSegment {
                    node: SelectableId {
                        msg_ix,
                        seg_ix: *seg_ix,
                    },
                    raw_text: rich.raw_text.clone(),
                    pad_bytes: rich.pad_bytes.clone(),
                });
                *seg_ix += 1;
            }
        }
        MdBlockKind::Code(code) => {
            out.push(SourceSegment {
                node: SelectableId {
                    msg_ix,
                    seg_ix: *seg_ix,
                },
                raw_text: code.code.clone(),
                pad_bytes: Arc::from([]),
            });
            *seg_ix += 1;
        }
        MdBlockKind::BlockQuote { blocks, .. } => {
            for b in blocks {
                collect_block_segments(b, msg_ix, seg_ix, out);
            }
        }
        MdBlockKind::List { items } => {
            for item in items {
                for b in &item.blocks {
                    collect_block_segments(b, msg_ix, seg_ix, out);
                }
            }
        }
        MdBlockKind::Table(table) => {
            for cell in &table.headers {
                out.push(SourceSegment {
                    node: SelectableId {
                        msg_ix,
                        seg_ix: *seg_ix,
                    },
                    raw_text: cell.raw_text.clone(),
                    pad_bytes: cell.pad_bytes.clone(),
                });
                *seg_ix += 1;
            }
            for row_cells in &table.rows {
                for cell in row_cells {
                    out.push(SourceSegment {
                        node: SelectableId {
                            msg_ix,
                            seg_ix: *seg_ix,
                        },
                        raw_text: cell.raw_text.clone(),
                        pad_bytes: cell.pad_bytes.clone(),
                    });
                    *seg_ix += 1;
                }
            }
        }
        MdBlockKind::Rule => {}
    }
}

fn has_unclosed_code_fence(text: &str) -> bool {
    let mut active: Option<(char, usize)> = None;
    for line in text.lines() {
        let trimmed = line.trim_start();
        let fence_ch = if trimmed.starts_with("```") {
            Some('`')
        } else if trimmed.starts_with("~~~") {
            Some('~')
        } else {
            None
        };
        let Some(ch) = fence_ch else {
            continue;
        };
        let count = trimmed.chars().take_while(|c| *c == ch).count();
        match active {
            None => active = Some((ch, count)),
            Some((open_ch, open_len)) => {
                if ch == open_ch && count >= open_len && trimmed[count..].trim().is_empty() {
                    active = None;
                }
            }
        }
    }
    active.is_some()
}

fn md_options() -> Options {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TASKLISTS);
    opts.insert(Options::ENABLE_GFM);
    opts.insert(Options::ENABLE_MATH);
    opts.insert(Options::ENABLE_FOOTNOTES);
    opts
}

#[derive(Default)]
struct InlineAcc {
    buf: String,
    spans: Vec<InlineSpan>,
    pad_bytes: Vec<usize>,
    code_pills: Vec<Range<usize>>,
    links: Vec<LinkSpan>,
    bold_depth: usize,
    italic_depth: usize,
    strike_depth: usize,
    link_stack: Vec<(SharedString, bool)>,
    image_stack: Vec<(usize, SharedString)>,
}

impl InlineAcc {
    fn push_span(&mut self, range: Range<usize>, is_code: bool) {
        if range.start >= range.end {
            return;
        }
        let bold = self.bold_depth > 0;
        let italic = self.italic_depth > 0;
        let strike = self.strike_depth > 0;
        let link = !self.link_stack.is_empty();
        if let Some(prev) = self.spans.last_mut()
            && prev.range.end == range.start
            && prev.bold == bold
            && prev.italic == italic
            && prev.strike == strike
            && prev.code == is_code
            && prev.link == link
        {
            prev.range.end = range.end;
        } else {
            self.spans.push(InlineSpan {
                range,
                bold,
                italic,
                strike,
                code: is_code,
                link,
            });
        }
    }

    fn push_styled(&mut self, s: &str, is_code: bool) {
        if s.is_empty() {
            return;
        }
        let (active_link_url, icon_kind, icon_range) =
            if let Some((url, icon_emitted)) = self.link_stack.last_mut() {
                let kind = link_icon_for_url(url.as_ref());
                let range = if !*icon_emitted && kind != LinkIcon::None {
                    *icon_emitted = true;
                    Some(push_link_icon_pad(&mut self.buf, &mut self.pad_bytes))
                } else {
                    None
                };
                (Some(url.clone()), kind, range)
            } else {
                (None, LinkIcon::None, None)
            };

        let link_start = icon_range.as_ref().map_or(self.buf.len(), |r| r.start);
        let start = self.buf.len();
        let (code_start, code_end) = if is_code {
            let pad_left = self.buf.len();
            self.buf.push(INLINE_CODE_PAD);
            self.pad_bytes.push(pad_left);
            let inner_start = self.buf.len();
            self.buf.push_str(s);
            let inner_end = self.buf.len();
            self.buf.push(INLINE_CODE_PAD);
            self.pad_bytes.push(inner_end);
            (inner_start, inner_end)
        } else {
            self.buf.push_str(s);
            (start, self.buf.len())
        };
        let end = self.buf.len();
        if is_code {
            self.code_pills.push(start..end);
        }
        if let Some(url) = active_link_url {
            if icon_range.is_none()
                && let Some(last_link) = self.links.last_mut()
                && last_link.range.end == start
                && last_link.url == url
            {
                last_link.range.end = end;
            } else {
                self.links.push(LinkSpan {
                    range: link_start..end,
                    url,
                    icon_range,
                    icon: icon_kind,
                });
            }
        }
        if is_code {
            // Keep pad spaces in proportional font so DirectWrite shapes exact ~0.3em pill rims.
            self.push_span(start..code_start, false);
            self.push_span(code_start..code_end, true);
            self.push_span(code_end..end, false);
        } else {
            self.push_span(start..end, false);
        }
    }

    fn push_text_with_autolinks(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        if !self.link_stack.is_empty() {
            self.push_styled(s, false);
            return;
        }
        let found = crate::links::autolink::find_autolinks(s);
        if found.is_empty() {
            self.push_styled(s, false);
            return;
        }
        let mut cursor = 0;
        for link in found {
            if link.range.start > cursor {
                self.push_styled(&s[cursor..link.range.start], false);
            }
            self.push_autolink(&s[link.range.clone()], link.url);
            cursor = link.range.end;
        }
        if cursor < s.len() {
            self.push_styled(&s[cursor..], false);
        }
    }

    fn push_autolink(&mut self, label: &str, url: String) {
        if label.is_empty() {
            return;
        }
        self.link_stack.push((url.into(), false));
        self.push_styled(label, false);
        self.link_stack.pop();
    }

    fn finish(&mut self) -> RichTextData {
        let trimmed_len = self.buf.trim_end_matches('\n').len();
        if trimmed_len < self.buf.len() {
            self.buf.truncate(trimmed_len);
            self.spans.retain_mut(|s| {
                s.range.end = s.range.end.min(trimmed_len);
                s.range.start < s.range.end
            });
            self.code_pills.retain_mut(|r| {
                r.end = r.end.min(trimmed_len);
                r.start < r.end
            });
            self.links.retain_mut(|l| {
                l.range.end = l.range.end.min(trimmed_len);
                if l.icon_range.as_ref().is_some_and(|ir| ir.end > trimmed_len) {
                    l.icon_range = None;
                }
                l.range.start < l.range.end
            });
            self.pad_bytes.retain(|ix| *ix < trimmed_len);
        }
        RichTextData {
            raw_text: std::mem::take(&mut self.buf).into(),
            spans: std::mem::take(&mut self.spans).into(),
            pad_bytes: std::mem::take(&mut self.pad_bytes).into(),
            code_pills: std::mem::take(&mut self.code_pills).into(),
            links: std::mem::take(&mut self.links).into(),
        }
    }
}

enum ContainerFrame {
    Quote {
        kind: Option<BlockQuoteKind>,
        blocks: Vec<MdBlockKind>,
    },
    List {
        next_num: Option<u64>,
        items: Vec<ListItemData>,
    },
    Item {
        marker: SharedString,
        checked: Option<bool>,
        blocks: Vec<MdBlockKind>,
        inline: InlineAcc,
    },
    Heading {
        level: u8,
        inline: InlineAcc,
    },
    Paragraph {
        inline: InlineAcc,
    },
    CodeBlock {
        info: String,
        is_fenced: bool,
        buf: String,
    },
    Table {
        alignments: Vec<Alignment>,
        in_head: bool,
        headers: Vec<RichTextData>,
        rows: Vec<Vec<RichTextData>>,
        cur_row: Vec<RichTextData>,
        cur_cell: Option<InlineAcc>,
    },
}

fn parse_markdown_slice(slice: &str, base_offset: usize) -> Vec<MdBlock> {
    let parser = Parser::new_ext(slice, md_options()).into_offset_iter();
    let mut top_blocks: Vec<MdBlock> = Vec::new();
    let mut stack: Vec<(usize, ContainerFrame)> = Vec::new();

    let push_kind = |stack: &mut Vec<(usize, ContainerFrame)>,
                     top_blocks: &mut Vec<MdBlock>,
                     range: Range<usize>,
                     kind: MdBlockKind| {
        for (_, frame) in stack.iter_mut().rev() {
            match frame {
                ContainerFrame::Quote { blocks, .. } => {
                    blocks.push(kind);
                    return;
                }
                ContainerFrame::Item { blocks, inline, .. } => {
                    if !inline.buf.trim().is_empty() {
                        blocks.push(MdBlockKind::Paragraph(inline.finish()));
                    }
                    blocks.push(kind);
                    return;
                }
                _ => {}
            }
        }
        top_blocks.push(MdBlock {
            source_range: (base_offset + range.start)..(base_offset + range.end),
            kind,
        });
    };

    for (event, range) in parser {
        match event {
            Event::Start(tag) => match tag {
                Tag::Paragraph => {
                    stack.push((
                        range.start,
                        ContainerFrame::Paragraph {
                            inline: InlineAcc::default(),
                        },
                    ));
                }
                Tag::Heading { level, .. } => {
                    let lvl = match level {
                        HeadingLevel::H1 => 1,
                        HeadingLevel::H2 => 2,
                        HeadingLevel::H3 => 3,
                        HeadingLevel::H4 => 4,
                        HeadingLevel::H5 => 5,
                        HeadingLevel::H6 => 6,
                    };
                    stack.push((
                        range.start,
                        ContainerFrame::Heading {
                            level: lvl,
                            inline: InlineAcc::default(),
                        },
                    ));
                }
                Tag::CodeBlock(kind) => {
                    let (info, is_fenced) = match kind {
                        CodeBlockKind::Indented => (String::new(), false),
                        CodeBlockKind::Fenced(s) => (s.to_string(), true),
                    };
                    stack.push((
                        range.start,
                        ContainerFrame::CodeBlock {
                            info,
                            is_fenced,
                            buf: String::new(),
                        },
                    ));
                }
                Tag::BlockQuote(kind) => {
                    stack.push((
                        range.start,
                        ContainerFrame::Quote {
                            kind,
                            blocks: Vec::new(),
                        },
                    ));
                }
                Tag::List(start_num) => {
                    // Flush tight parent item inline text before nested sublist
                    if let Some((_, ContainerFrame::Item { blocks, inline, .. })) = stack.last_mut()
                        && !inline.buf.trim().is_empty()
                    {
                        blocks.push(MdBlockKind::Paragraph(inline.finish()));
                    }
                    stack.push((
                        range.start,
                        ContainerFrame::List {
                            next_num: start_num,
                            items: Vec::new(),
                        },
                    ));
                }
                Tag::Item => {
                    let marker: SharedString = if let Some((
                        _,
                        ContainerFrame::List {
                            next_num: Some(n), ..
                        },
                    )) = stack.last_mut()
                    {
                        let m = format!("{n}.");
                        *n += 1;
                        m.into()
                    } else {
                        "•".into()
                    };
                    stack.push((
                        range.start,
                        ContainerFrame::Item {
                            marker,
                            checked: None,
                            blocks: Vec::new(),
                            inline: InlineAcc::default(),
                        },
                    ));
                }
                Tag::Table(alignments) => {
                    stack.push((
                        range.start,
                        ContainerFrame::Table {
                            alignments,
                            in_head: false,
                            headers: Vec::new(),
                            rows: Vec::new(),
                            cur_row: Vec::new(),
                            cur_cell: None,
                        },
                    ));
                }
                Tag::TableHead => {
                    if let Some((
                        _,
                        ContainerFrame::Table {
                            in_head, cur_row, ..
                        },
                    )) = stack.last_mut()
                    {
                        *in_head = true;
                        cur_row.clear();
                    }
                }
                Tag::TableRow => {
                    if let Some((_, ContainerFrame::Table { cur_row, .. })) = stack.last_mut() {
                        cur_row.clear();
                    }
                }
                Tag::TableCell => {
                    if let Some((_, ContainerFrame::Table { cur_cell, .. })) = stack.last_mut() {
                        *cur_cell = Some(InlineAcc::default());
                    }
                }
                Tag::Strong => {
                    if let Some(inline) = active_inline(&mut stack) {
                        inline.bold_depth += 1;
                    }
                }
                Tag::Emphasis => {
                    if let Some(inline) = active_inline(&mut stack) {
                        inline.italic_depth += 1;
                    }
                }
                Tag::Strikethrough => {
                    if let Some(inline) = active_inline(&mut stack) {
                        inline.strike_depth += 1;
                    }
                }
                Tag::Link { dest_url, .. } => {
                    if let Some(inline) = active_inline(&mut stack) {
                        let normalized =
                            crate::links::autolink::normalize_markdown_link_url(&dest_url);
                        inline.link_stack.push((normalized.into(), false));
                    }
                }
                Tag::Image {
                    dest_url, title, ..
                } => {
                    if let Some(inline) = active_inline(&mut stack) {
                        let url: SharedString =
                            crate::links::autolink::normalize_markdown_link_url(&dest_url).into();
                        let start = inline.buf.len();
                        inline.link_stack.push((url.clone(), false));
                        inline.image_stack.push((start, url));
                        if !title.is_empty() {
                            inline.push_styled(&format!("[Image: {title}]"), false);
                        }
                    }
                }
                _ => {}
            },
            Event::End(tag_end) => match tag_end {
                TagEnd::Paragraph => {
                    if let Some((start, ContainerFrame::Paragraph { mut inline })) = stack.pop() {
                        let rich = inline.finish();
                        if !rich.is_empty() {
                            push_kind(
                                &mut stack,
                                &mut top_blocks,
                                start..range.end,
                                MdBlockKind::Paragraph(rich),
                            );
                        }
                    }
                }
                TagEnd::Heading(_) => {
                    if let Some((start, ContainerFrame::Heading { level, mut inline })) =
                        stack.pop()
                    {
                        let rich = inline.finish();
                        if !rich.is_empty() {
                            push_kind(
                                &mut stack,
                                &mut top_blocks,
                                start..range.end,
                                MdBlockKind::Heading { level, text: rich },
                            );
                        }
                    }
                }
                TagEnd::CodeBlock => {
                    if let Some((
                        start,
                        ContainerFrame::CodeBlock {
                            info,
                            is_fenced,
                            buf,
                        },
                    )) = stack.pop()
                    {
                        let data = build_code_block_data_with_fence(&info, &buf, is_fenced);
                        push_kind(
                            &mut stack,
                            &mut top_blocks,
                            start..range.end,
                            MdBlockKind::Code(data),
                        );
                    }
                }
                TagEnd::BlockQuote(_) => {
                    if let Some((start, ContainerFrame::Quote { kind, blocks })) = stack.pop()
                        && !blocks.is_empty()
                    {
                        push_kind(
                            &mut stack,
                            &mut top_blocks,
                            start..range.end,
                            MdBlockKind::BlockQuote { kind, blocks },
                        );
                    }
                }
                TagEnd::Item => {
                    if let Some((
                        _,
                        ContainerFrame::Item {
                            marker,
                            checked,
                            mut blocks,
                            mut inline,
                        },
                    )) = stack.pop()
                    {
                        if !inline.buf.trim().is_empty() {
                            blocks.push(MdBlockKind::Paragraph(inline.finish()));
                        }
                        if let Some((_, ContainerFrame::List { items, .. })) = stack.last_mut() {
                            items.push(ListItemData {
                                marker,
                                checked,
                                blocks,
                            });
                        }
                    }
                }
                TagEnd::List(_) => {
                    if let Some((start, ContainerFrame::List { items, .. })) = stack.pop()
                        && !items.is_empty()
                    {
                        push_kind(
                            &mut stack,
                            &mut top_blocks,
                            start..range.end,
                            MdBlockKind::List { items },
                        );
                    }
                }
                TagEnd::TableCell => {
                    if let Some((
                        _,
                        ContainerFrame::Table {
                            cur_row, cur_cell, ..
                        },
                    )) = stack.last_mut()
                        && let Some(mut cell) = cur_cell.take()
                    {
                        cur_row.push(cell.finish());
                    }
                }
                TagEnd::TableHead => {
                    if let Some((
                        _,
                        ContainerFrame::Table {
                            in_head,
                            headers,
                            cur_row,
                            ..
                        },
                    )) = stack.last_mut()
                    {
                        *in_head = false;
                        *headers = std::mem::take(cur_row);
                    }
                }
                TagEnd::TableRow => {
                    if let Some((
                        _,
                        ContainerFrame::Table {
                            in_head,
                            headers,
                            rows,
                            cur_row,
                            ..
                        },
                    )) = stack.last_mut()
                    {
                        let finished_row = std::mem::take(cur_row);
                        if *in_head {
                            *headers = finished_row;
                        } else if !finished_row.is_empty() {
                            rows.push(finished_row);
                        }
                    }
                }
                TagEnd::Table => {
                    if let Some((
                        start,
                        ContainerFrame::Table {
                            alignments,
                            headers,
                            rows,
                            ..
                        },
                    )) = stack.pop()
                        && (!headers.is_empty() || !rows.is_empty())
                    {
                        push_kind(
                            &mut stack,
                            &mut top_blocks,
                            start..range.end,
                            MdBlockKind::Table(TableBlockData {
                                alignments,
                                headers,
                                rows,
                            }),
                        );
                    }
                }
                TagEnd::Strong => {
                    if let Some(inline) = active_inline(&mut stack) {
                        inline.bold_depth = inline.bold_depth.saturating_sub(1);
                    }
                }
                TagEnd::Emphasis => {
                    if let Some(inline) = active_inline(&mut stack) {
                        inline.italic_depth = inline.italic_depth.saturating_sub(1);
                    }
                }
                TagEnd::Strikethrough => {
                    if let Some(inline) = active_inline(&mut stack) {
                        inline.strike_depth = inline.strike_depth.saturating_sub(1);
                    }
                }
                TagEnd::Link => {
                    if let Some(inline) = active_inline(&mut stack) {
                        inline.link_stack.pop();
                    }
                }
                TagEnd::Image => {
                    if let Some(inline) = active_inline(&mut stack) {
                        if let Some((start, url)) = inline.image_stack.pop()
                            && inline.buf.len() == start
                        {
                            let fallback = image_fallback_label(url.as_ref());
                            inline.push_styled(&fallback, false);
                        }
                        inline.link_stack.pop();
                    }
                }
                _ => {}
            },
            Event::Text(txt) => {
                if let Some((_, ContainerFrame::CodeBlock { buf, .. })) = stack.last_mut() {
                    buf.push_str(&txt);
                } else if let Some(inline) = active_inline(&mut stack) {
                    inline.push_text_with_autolinks(&txt);
                }
            }
            Event::Code(code) => {
                if let Some(inline) = active_inline(&mut stack) {
                    if inline.link_stack.is_empty()
                        && let Some(web_url) =
                            crate::links::autolink::parse_inline_code_web_url(&code)
                    {
                        inline.push_autolink(code.trim(), web_url);
                    } else {
                        inline.push_styled(&code, true);
                    }
                }
            }
            Event::InlineMath(math) => {
                if let Some(inline) = active_inline(&mut stack) {
                    inline.push_styled(&math, true);
                }
            }
            Event::DisplayMath(math) => {
                let data = build_code_block_data_with_fence("math", &math, false);
                push_kind(&mut stack, &mut top_blocks, range, MdBlockKind::Code(data));
            }
            Event::SoftBreak => {
                if let Some(inline) = active_inline(&mut stack) {
                    inline.push_styled(" ", false);
                }
            }
            Event::HardBreak => {
                if let Some(inline) = active_inline(&mut stack) {
                    inline.push_styled("\n", false);
                }
            }
            Event::TaskListMarker(done) => {
                for (_, frame) in stack.iter_mut().rev() {
                    if let ContainerFrame::Item { checked, .. } = frame {
                        *checked = Some(done);
                        break;
                    }
                }
            }
            Event::Rule => {
                push_kind(&mut stack, &mut top_blocks, range, MdBlockKind::Rule);
            }
            Event::FootnoteReference(label) => {
                if let Some(inline) = active_inline(&mut stack) {
                    inline.push_styled(&format!("[^{label}]"), false);
                }
            }
            Event::Html(html) | Event::InlineHtml(html) => {
                let trimmed = html.trim();
                if matches!(trimmed, "<br>" | "<br/>" | "<br />")
                    && let Some(inline) = active_inline(&mut stack)
                {
                    inline.push_styled("\n", false);
                }
            }
        }
    }

    top_blocks
}

fn active_inline(stack: &mut [(usize, ContainerFrame)]) -> Option<&mut InlineAcc> {
    for (_, frame) in stack.iter_mut().rev() {
        match frame {
            ContainerFrame::Paragraph { inline } | ContainerFrame::Heading { inline, .. } => {
                return Some(inline);
            }
            ContainerFrame::Item { inline, .. } => return Some(inline),
            ContainerFrame::Table {
                cur_cell: Some(inline),
                ..
            } => return Some(inline),
            ContainerFrame::CodeBlock { .. } => return None,
            _ => {}
        }
    }
    None
}

#[cfg(test)]
pub(super) fn build_code_block_data(info: &str, raw: &str) -> CodeBlockData {
    build_code_block_data_with_fence(info, raw, true)
}

fn build_code_block_data_with_fence(info: &str, raw: &str, is_fenced: bool) -> CodeBlockData {
    let (lang, raw_lang, filename) = parse_fence_info(info);
    let cleaned_owned = command::normalize_code_newlines(raw);
    let cleaned = cleaned_owned.as_str();
    let line_count = cleaned.lines().count().max(1);
    let spans: Arc<[(Range<usize>, SynKind)]> = highlight_code_tokens(&lang, cleaned).into();

    let folded_code = if line_count > CODE_FOLD_THRESHOLD {
        let mut cut_byte = cleaned.len();
        let mut seen_lines = 0;
        for (idx, ch) in cleaned.char_indices() {
            if ch == '\n' {
                seen_lines += 1;
                if seen_lines == CODE_FOLD_HEAD_LINES {
                    cut_byte = idx;
                    break;
                }
            }
        }
        let head_str: SharedString = cleaned[..cut_byte].to_string().into();
        let head_spans: Arc<[(Range<usize>, SynKind)]> = spans
            .iter()
            .filter_map(|(r, k)| {
                if r.start >= cut_byte {
                    None
                } else {
                    Some((r.start..r.end.min(cut_byte), *k))
                }
            })
            .collect::<Vec<_>>()
            .into();
        Some((head_str, line_count - CODE_FOLD_HEAD_LINES, head_spans))
    } else {
        None
    };

    CodeBlockData {
        lang: lang.into(),
        raw_lang: raw_lang.into(),
        is_fenced,
        filename: filename.map(Into::into),
        code: cleaned_owned.into(),
        line_count,
        spans,
        folded_code,
    }
}

fn parse_fence_info(info: &str) -> (String, String, Option<String>) {
    let trimmed = info.trim();
    if trimmed.is_empty() {
        return (String::new(), String::new(), None);
    }
    let mut parts = trimmed.split_whitespace();
    let first = parts.next().unwrap_or("");
    let (raw_lang, cmd_lang, inline_file) = if let Some((l, f)) = first.split_once(':')
        && !f.is_empty()
    {
        let cmd = if l.contains('/') || l.contains('.') {
            String::new()
        } else {
            l.to_ascii_lowercase()
        };
        (l, cmd, Some(f.to_string()))
    } else if first.contains('/') || (first.contains('.') && !first.starts_with('.')) {
        let ext = first.rsplit('.').next().unwrap_or("");
        (ext, String::new(), Some(first.to_string()))
    } else {
        (first, first.to_ascii_lowercase(), None)
    };

    let mut meta_file = inline_file;
    if meta_file.is_none() {
        for token in parts {
            if let Some(val) = token
                .strip_prefix("title=")
                .or_else(|| token.strip_prefix("file="))
                .or_else(|| token.strip_prefix("path="))
            {
                let unquoted = val.trim_matches(|c| c == '"' || c == '\'');
                if !unquoted.is_empty() {
                    meta_file = Some(unquoted.to_string());
                    break;
                }
            } else if token.contains('/') || token.contains('.') {
                meta_file = Some(token.trim_matches(|c| c == '"' || c == '\'').to_string());
                break;
            }
        }
    }

    (normalize_lang(raw_lang), cmd_lang, meta_file)
}

fn normalize_lang(lang: &str) -> String {
    match lang.to_ascii_lowercase().as_str() {
        "rs" => "rust".to_string(),
        "ts" | "tsx" => "typescript".to_string(),
        "js" | "jsx" | "mjs" | "cjs" => "javascript".to_string(),
        "py" => "python".to_string(),
        "sh" | "zsh" | "shell" | "console" => "bash".to_string(),
        "yml" => "yaml".to_string(),
        "md" => "markdown".to_string(),
        "c++" | "hpp" | "cc" | "cxx" => "cpp".to_string(),
        other => other.to_string(),
    }
}

pub(super) fn highlight_code_tokens(lang: &str, code: &str) -> Vec<(Range<usize>, SynKind)> {
    let mut out = Vec::new();
    if code.is_empty() {
        return out;
    }

    if matches!(lang, "diff" | "patch") {
        let mut line_start = 0;
        for line in code.split('\n') {
            let line_end = line_start + line.len();
            if line_end > line_start {
                if line.starts_with("@@") {
                    out.push((line_start..line_end, SynKind::DiffHunk));
                } else if line.starts_with('+') && !line.starts_with("+++") {
                    out.push((line_start..line_end, SynKind::DiffAdd));
                } else if line.starts_with('-') && !line.starts_with("---") {
                    out.push((line_start..line_end, SynKind::DiffDel));
                } else if line.starts_with("diff ") || line.starts_with("index ") {
                    out.push((line_start..line_end, SynKind::Comment));
                }
            }
            line_start = line_end + 1;
        }
        return out;
    }

    let hash_comments = matches!(
        lang,
        "python" | "bash" | "pwsh" | "powershell" | "yaml" | "toml" | "ruby" | "dockerfile" | "sh"
    );
    let slash_comments = !matches!(lang, "python" | "yaml" | "toml");
    let sql_comments = matches!(lang, "sql" | "lua");

    let bytes = code.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        let b = bytes[i];

        // Line comments
        if slash_comments && b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            let start = i;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            out.push((start..i, SynKind::Comment));
            continue;
        }
        // Block comments
        if slash_comments && b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            out.push((start..i, SynKind::Comment));
            continue;
        }
        if hash_comments && b == b'#' {
            let start = i;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            out.push((start..i, SynKind::Comment));
            continue;
        }
        if sql_comments && b == b'-' && i + 1 < len && bytes[i + 1] == b'-' {
            let start = i;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            out.push((start..i, SynKind::Comment));
            continue;
        }

        // Strings (avoid treating Rust lifetimes `'a` as char literals)
        if b == b'"' || b == b'`' || (b == b'\'' && !looks_like_lifetime(bytes, i)) {
            let quote = b;
            let start = i;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(len);
                    continue;
                }
                if quote != b'`' && bytes[i] == b'\n' {
                    break;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push((start..i, SynKind::StringLit));
            continue;
        }

        // Numbers
        if b.is_ascii_digit() && (i == 0 || !is_ident_continue(bytes[i - 1])) {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'.' | b'_')) {
                i += 1;
            }
            out.push((start..i, SynKind::Number));
            continue;
        }

        // Identifiers / Keywords / Types / Functions
        if is_ident_start(b) {
            let start = i;
            i += 1;
            while i < len && is_ident_continue(bytes[i]) {
                i += 1;
            }
            let word = &code[start..i];
            let mut look = i;
            while look < len && bytes[look] == b' ' {
                look += 1;
            }

            if matches!(word, "true" | "false" | "null" | "None" | "nil" | "NaN") {
                out.push((start..i, SynKind::Number));
            } else if is_keyword(word) {
                out.push((start..i, SynKind::Keyword));
            } else if look < len
                && ((lang == "json" && bytes[look] == b':')
                    || bytes[look] == b'('
                    || (bytes[look] == b'!' && look + 1 < len && bytes[look + 1] == b'('))
            {
                out.push((start..i, SynKind::Function));
            } else if word.as_bytes()[0].is_ascii_uppercase()
                && word.bytes().any(|c| c.is_ascii_lowercase())
            {
                out.push((start..i, SynKind::TypeName));
            }
            continue;
        }

        // Advance cleanly over UTF-8 char boundary
        let ch_len = code[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }

    out
}

fn looks_like_lifetime(bytes: &[u8], i: usize) -> bool {
    if i + 1 >= bytes.len() || !is_ident_start(bytes[i + 1]) {
        return false;
    }
    let mut j = i + 2;
    while j < bytes.len() && is_ident_continue(bytes[j]) {
        j += 1;
    }
    j >= bytes.len() || bytes[j] != b'\''
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'@'
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_keyword(w: &str) -> bool {
    matches!(
        w,
        "as" | "async"
            | "await"
            | "break"
            | "case"
            | "catch"
            | "class"
            | "const"
            | "continue"
            | "crate"
            | "def"
            | "default"
            | "defer"
            | "delete"
            | "do"
            | "dyn"
            | "elif"
            | "else"
            | "enum"
            | "export"
            | "extends"
            | "extern"
            | "final"
            | "finally"
            | "fn"
            | "for"
            | "from"
            | "func"
            | "function"
            | "go"
            | "if"
            | "impl"
            | "implements"
            | "import"
            | "in"
            | "interface"
            | "let"
            | "loop"
            | "match"
            | "mod"
            | "move"
            | "mut"
            | "namespace"
            | "new"
            | "package"
            | "priv"
            | "private"
            | "protected"
            | "pub"
            | "public"
            | " raise"
            | "readonly"
            | "ref"
            | "return"
            | "self"
            | "Self"
            | "static"
            | "struct"
            | "super"
            | "switch"
            | "then"
            | "this"
            | "throw"
            | "trait"
            | "try"
            | "type"
            | "typeof"
            | "unsafe"
            | "use"
            | "var"
            | "void"
            | "where"
            | "while"
            | "with"
            | "yield"
    )
}

pub(super) struct MarkdownRenderCtx<'a> {
    pub session_ix: usize,
    pub msg_ix: usize,
    pub theme: Theme,
    pub settings: &'a crate::settings::Settings,
    pub is_streaming_tail: bool,
    pub started_live: bool,
    pub tail_layout: Option<(gpui::Pixels, gpui::Pixels)>,
    pub unclosed_fence: bool,
    pub selection: Rc<RefCell<SelectionState>>,
    pub code_wrap: &'a std::collections::HashSet<(usize, usize, usize)>,
    pub code_fold_overrides: &'a std::collections::HashMap<(usize, usize, usize), bool>,
    pub copied: Option<CopiedTarget>,
}

pub(super) fn code_block_is_folded(
    is_incomplete: bool,
    has_folded_code: bool,
    default_expand: bool,
    started_live: bool,
    manual_folded: Option<bool>,
) -> bool {
    if is_incomplete || !has_folded_code {
        return false;
    }
    match manual_folded {
        Some(folded) => folded,
        None => !started_live && !default_expand,
    }
}

#[derive(Clone, Copy)]
struct MarkdownExtras<'a> {
    reply_commands: Option<&'a command::ReplyCommandContext>,
    fence_slots: Option<&'a CodeFenceSlots>,
}

pub(super) fn render_markdown_doc_with_slots(
    doc: &CachedMarkdown,
    rctx: &MarkdownRenderCtx<'_>,
    reply_commands: Option<&command::ReplyCommandContext>,
    fence_slots: Option<&CodeFenceSlots>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = rctx.theme;
    let extras = MarkdownExtras {
        reply_commands,
        fence_slots,
    };
    let block_count = doc.blocks.len();
    let mut tail = doc.tail.prepare(rctx, block_count);
    let prefix = tail.prefix;
    let mut seg_ix = prefix.segments;
    let mut code_ix = prefix.code;

    let mut container = col()
        .w_full()
        .min_w_0()
        .gap(px(10.0))
        .font(rctx.settings.prose_font())
        .text_size(px(t.prose))
        .line_height(px((t.prose * 1.65).round()))
        .text_color(t.c("shell-row"));

    if doc.blocks.is_empty() && rctx.is_streaming_tail {
        return container.child(streaming_caret(rctx.msg_ix, t));
    }

    if prefix.blocks > 0 {
        container = container.child(div().flex_none().h(prefix.height));
    }
    for (b_idx, block) in doc.blocks.iter().enumerate().skip(prefix.blocks) {
        let is_last_block = b_idx + 1 == block_count;
        let el = render_block_kind(
            &block.kind,
            rctx,
            extras,
            &mut seg_ix,
            &mut code_ix,
            is_last_block,
            cx,
        );
        container = container.child(el);
        tail.rendered(seg_ix, code_ix);
    }

    tail.measure(container)
}

fn render_block_kind(
    kind: &MdBlockKind,
    rctx: &MarkdownRenderCtx<'_>,
    extras: MarkdownExtras<'_>,
    seg_ix: &mut usize,
    code_ix: &mut usize,
    is_last_block: bool,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = rctx.theme;
    match kind {
        MdBlockKind::Paragraph(rich) => {
            let node = SelectableId {
                msg_ix: rctx.msg_ix,
                seg_ix: *seg_ix,
            };
            *seg_ix += 1;
            let text_el = rich.render("md-p", node, rctx, None);
            if rctx.is_streaming_tail && is_last_block {
                col()
                    .w_full()
                    .min_w_0()
                    .gap(px(4.0))
                    .child(text_el)
                    .child(streaming_caret(rctx.msg_ix, t))
                    .into_any_element()
            } else {
                div().w_full().min_w_0().child(text_el).into_any_element()
            }
        }
        MdBlockKind::Heading { level, text } => {
            let node = SelectableId {
                msg_ix: rctx.msg_ix,
                seg_ix: *seg_ix,
            };
            *seg_ix += 1;
            let (font_px, line_mult, top_pad, weight) = match level {
                1 => ((t.prose * 1.34).round(), 1.32, 6.0, FontWeight::SEMIBOLD),
                2 => ((t.prose * 1.16).round(), 1.36, 4.0, FontWeight::SEMIBOLD),
                3 => ((t.prose * 1.06).round(), 1.40, 2.0, FontWeight::SEMIBOLD),
                _ => (t.prose, 1.45, 1.0, FontWeight::MEDIUM),
            };
            let text_el = text.render("md-h", node, rctx, Some(weight));
            div()
                .w_full()
                .min_w_0()
                .pt(px(top_pad))
                .text_size(px(font_px))
                .line_height(px((font_px * line_mult).round()))
                .font_weight(weight)
                .text_color(t.c("thread-ink"))
                .child(text_el)
                .when(rctx.is_streaming_tail && is_last_block, |d| {
                    d.child(streaming_caret(rctx.msg_ix, t))
                })
                .into_any_element()
        }
        MdBlockKind::Code(code) => {
            let node = SelectableId {
                msg_ix: rctx.msg_ix,
                seg_ix: *seg_ix,
            };
            *seg_ix += 1;
            let cur_code_ix = *code_ix;
            *code_ix += 1;
            let is_incomplete = rctx.is_streaming_tail && is_last_block && rctx.unclosed_fence;
            render_code_frame(code, node, cur_code_ix, is_incomplete, rctx, extras, cx)
                .into_any_element()
        }
        MdBlockKind::BlockQuote { kind, blocks } => {
            let mut inner = col().w_full().min_w_0().gap(px(6.0));
            let len = blocks.len();
            for (idx, sub) in blocks.iter().enumerate() {
                inner = inner.child(render_block_kind(
                    sub,
                    rctx,
                    extras,
                    seg_ix,
                    code_ix,
                    is_last_block && idx + 1 == len,
                    cx,
                ));
            }

            if let Some(alert_kind) = kind {
                let (accent, bg_tint, glyph, label) = match alert_kind {
                    BlockQuoteKind::Note => (
                        t.c("control-on"),
                        t.c("info-tint"),
                        "InformationCircleIcon",
                        t.tr("Note", "说明"),
                    ),
                    BlockQuoteKind::Tip => (
                        t.c("success"),
                        t.c("success-tint"),
                        "InformationCircleIcon",
                        t.tr("Tip", "技巧"),
                    ),
                    BlockQuoteKind::Important => (
                        t.c("attention"),
                        t.c("warning-tint"),
                        "AlertCircleIcon",
                        t.tr("Important", "重要"),
                    ),
                    BlockQuoteKind::Warning => (
                        t.c("warning"),
                        t.c("warning-tint"),
                        "Alert02Icon",
                        t.tr("Warning", "警告"),
                    ),
                    BlockQuoteKind::Caution => (
                        t.c("danger"),
                        t.c("danger-tint"),
                        "AlertCircleIcon",
                        t.tr("Caution", "注意"),
                    ),
                };
                col()
                    .w_full()
                    .min_w_0()
                    .gap(px(6.0))
                    .px(px(12.0))
                    .py(px(10.0))
                    .rounded(px(8.0))
                    .bg(bg_tint)
                    .border_l_2()
                    .border_color(accent)
                    .child(
                        row()
                            .gap(px(6.0))
                            .text_size(px(12.5))
                            .line_height(px(18.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(accent)
                            .child(icon(glyph, 14.0, accent))
                            .child(label),
                    )
                    .child(inner.text_color(t.c("text-primary")))
                    .into_any_element()
            } else {
                inner
                    .pl(px(12.0))
                    .py(px(1.0))
                    .border_l_2()
                    .border_color(t.c("border-strong"))
                    .text_color(t.c("text-secondary"))
                    .into_any_element()
            }
        }
        MdBlockKind::List { items } => {
            let mut list_col = col().w_full().min_w_0().gap(px(5.0));
            let item_count = items.len();
            for (i_idx, item) in items.iter().enumerate() {
                let last_item = is_last_block && i_idx + 1 == item_count;
                let mut item_body = col().flex_1().min_w_0().gap(px(5.0));
                let sub_len = item.blocks.len();
                for (s_idx, sub) in item.blocks.iter().enumerate() {
                    item_body = item_body.child(render_block_kind(
                        sub,
                        rctx,
                        extras,
                        seg_ix,
                        code_ix,
                        last_item && s_idx + 1 == sub_len,
                        cx,
                    ));
                }

                let marker_el = if let Some(done) = item.checked {
                    div()
                        .flex_none()
                        .mt(px(4.0))
                        .w(px(15.0))
                        .h(px(15.0))
                        .rounded(px(4.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .map(|d| {
                            if done {
                                d.bg(t.c("control-on")).child(icon(
                                    "Tick02Icon",
                                    11.0,
                                    t.c("on-fill"),
                                ))
                            } else {
                                d.bg(t.c("bg-surface"))
                                    .border_1()
                                    .border_color(t.c("border-strong"))
                            }
                        })
                        .into_any_element()
                } else {
                    div()
                        .flex_none()
                        .min_w(px(18.0))
                        .text_size(px(t.prose))
                        .line_height(px((t.prose * 1.65).round()))
                        .text_color(t.c("thread-muted"))
                        .child(item.marker.clone())
                        .into_any_element()
                };

                list_col = list_col.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .items_start()
                        .gap(px(6.0))
                        .child(marker_el)
                        .child(item_body),
                );
            }
            list_col.into_any_element()
        }
        MdBlockKind::Table(table) => render_table(table, rctx, seg_ix).into_any_element(),
        MdBlockKind::Rule => div()
            .w_full()
            .my(px(6.0))
            .h(px(1.0))
            .bg(t.c("border-subtle"))
            .into_any_element(),
    }
}

fn render_code_frame(
    code: &CodeBlockData,
    node: SelectableId,
    code_ix: usize,
    is_incomplete: bool,
    rctx: &MarkdownRenderCtx<'_>,
    extras: MarkdownExtras<'_>,
    cx: &mut Context<Workbench>,
) -> Div {
    let reply_commands = extras.reply_commands;
    let t = rctx.theme;
    let key = (rctx.session_ix, rctx.msg_ix, code_ix);
    let matched_fence = extras.fence_slots.and_then(|slots| {
        slots.match_block(
            code,
            is_incomplete,
            rctx.is_streaming_tail,
            rctx.unclosed_fence,
        )
    });
    let fence_source_mode = extras
        .fence_slots
        .is_some_and(|slots| slots.is_source_mode(key));
    let show_fence_preview = matched_fence.is_some() && !fence_source_mode;
    let is_copied = rctx.copied == Some(CopiedTarget::CodeBlock(key));
    let runnable_command = reply_commands
        .filter(|_| !is_incomplete && !rctx.is_streaming_tail && !rctx.unclosed_fence)
        .and_then(|_| {
            command::extract_local_reply_command(
                code.code.as_ref(),
                code.raw_lang.as_ref(),
                code.is_fenced,
            )
        });
    let is_runnable = runnable_command.is_some();
    // Runnable shell commands stay fully visible and wrapped so no part is hidden before execution.
    let wrap = if is_runnable {
        true
    } else {
        rctx.settings.wrap_code_blocks ^ rctx.code_wrap.contains(&key)
    };

    let show_folded = !is_runnable
        && code_block_is_folded(
            is_incomplete,
            code.folded_code.is_some(),
            rctx.settings.expand_long_code_blocks,
            rctx.started_live,
            rctx.code_fold_overrides.get(&key).copied(),
        );
    let (shown_code, hidden_lines, active_spans, shown_line_count) =
        if show_folded && let Some((head, hidden, head_spans)) = &code.folded_code {
            (
                head.clone(),
                *hidden,
                head_spans.clone(),
                CODE_FOLD_HEAD_LINES,
            )
        } else {
            (code.code.clone(), 0, code.spans.clone(), code.line_count)
        };

    let highlights: Vec<(Range<usize>, HighlightStyle)> = active_spans
        .iter()
        .map(|(r, k)| (r.clone(), k.style(t)))
        .collect();

    let compact = !is_runnable
        && matched_fence.is_none()
        && !is_incomplete
        && code.filename.is_none()
        && code.lang.is_empty()
        && code.line_count <= 2;

    let digits = shown_line_count.max(1).to_string().len();
    let gutter_w = (digits as f32 * 7.5 + 16.0).max(28.0);

    let mut line_nums = String::with_capacity(shown_line_count * (digits + 1));
    for n in 1..=shown_line_count {
        if n > 1 {
            line_nums.push('\n');
        }
        use std::fmt::Write as _;
        let _ = write!(line_nums, "{n}");
    }

    let copy_raw: SharedString = runnable_command
        .clone()
        .map(Into::into)
        .unwrap_or_else(|| code.code.clone());
    let reply_state = reply_commands.map(|cmd_ctx| cmd_ctx.state_for(code_ix));
    let run_btn = runnable_command
        .zip(reply_commands)
        .zip(reply_state.as_ref())
        .map(|((cmd, cmd_ctx), state)| {
            command::render_run_button(
                rctx.session_ix,
                rctx.msg_ix,
                code_ix,
                cmd,
                state,
                cmd_ctx.any_pending,
                t,
                cx,
            )
        });
    let reply_footer = reply_commands
        .filter(|_| is_runnable)
        .zip(reply_state.as_ref())
        .and_then(|(cmd_ctx, state)| {
            command::render_reply_footer(
                rctx.msg_ix,
                code_ix,
                cmd_ctx,
                state,
                rctx.settings.code_family(),
                rctx.settings.code_px(),
                t,
                cx,
            )
        });
    let copy_btn = row()
        .id(("code-copy", ((node.msg_ix as u64) << 16) | (code_ix as u64)))
        .gap(px(4.0))
        .h(px(24.0))
        .px(px(7.0))
        .rounded(px(5.0))
        .cursor_pointer()
        .text_size(px(11.5))
        .text_color(if is_copied {
            t.c("success")
        } else {
            t.c("text-secondary")
        })
        .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            cx.write_to_clipboard(ClipboardItem::new_string(copy_raw.to_string()));
            this.thread.mark_copied(CopiedTarget::CodeBlock(key), cx);
        }))
        .child(icon(
            if is_copied {
                "Tick02Icon"
            } else {
                "Copy01Icon"
            },
            13.0,
            if is_copied {
                t.c("success")
            } else {
                t.c("text-secondary")
            },
        ))
        .when(is_copied, |d| d.child(t.tr("Copied", "已复制")));

    let wrap_btn = div()
        .id(("code-wrap", ((node.msg_ix as u64) << 16) | (code_ix as u64)))
        .w(px(24.0))
        .h(px(24.0))
        .rounded(px(5.0))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .when(wrap, |d| d.bg(t.c("bg-selected")))
        .hover(|s| s.bg(t.c("bg-hover")))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            if !this.thread.code_wrap.remove(&key) {
                this.thread.code_wrap.insert(key);
            }
            this.remeasure_thread_item(key.1);
            cx.notify();
        }))
        .child(icon(
            "TextWrapIcon",
            13.5,
            if wrap {
                t.c("thread-ink")
            } else {
                t.c("text-secondary")
            },
        ));

    let code_text = SelectableText::new(
        (
            "code-body",
            ((node.msg_ix as u64) << 24) | (node.seg_ix as u64),
        ),
        node,
        shown_code,
        highlights,
        Vec::new(),
        t.c("selection"),
        rctx.selection.clone(),
    );

    let body_row = div()
        .id((
            "code-scroll",
            ((node.msg_ix as u64) << 16) | (code_ix as u64),
        ))
        .w_full()
        .min_w_0()
        .flex()
        .items_start()
        .px(px(12.0))
        .pt(px(if compact { 9.0 } else { 4.0 }))
        .pb(px(10.0))
        .font(rctx.settings.code_font())
        .text_size(px(rctx.settings.code_px()))
        .line_height(px((rctx.settings.code_px() * 1.65).round()))
        .text_color(crate::settings::themes::syntax_color(
            t,
            "editor",
            "text-primary",
        ))
        .when(!wrap, |d| d.overflow_x_scroll())
        .when(!compact, |d| {
            d.child(
                div()
                    .flex_none()
                    .w(px(gutter_w))
                    .pr(px(12.0))
                    .text_align(TextAlign::Right)
                    .text_color(crate::settings::themes::syntax_color(
                        t,
                        "gutter",
                        "text-disabled",
                    ))
                    .whitespace_nowrap()
                    .child(line_nums),
            )
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .map(|d| {
                    if wrap {
                        d.whitespace_normal()
                    } else {
                        let mut s = d;
                        s.style().text.white_space = Some(WhiteSpace::Nowrap);
                        s
                    }
                })
                .child(code_text),
        );

    let mut frame = col()
        .w_full()
        .min_w_0()
        .relative()
        .rounded(px(crate::settings::themes::radius(
            "code-block-radius",
            10.,
        )))
        .bg(t.c("bg-code-block"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .overflow_hidden();

    if compact {
        frame = frame.group("compact-code").child(body_row).child(
            div()
                .absolute()
                .top(px(5.0))
                .right(px(6.0))
                .rounded(px(5.0))
                .bg(t.c("bg-code-block"))
                .opacity(if is_copied { 1.0 } else { 0.0 })
                .group_hover("compact-code", |s| s.opacity(1.0))
                .child(copy_btn),
        );
    } else {
        let header = row()
            .w_full()
            .h(px(32.0))
            .pl(px(12.0))
            .pr(px(6.0))
            .gap(px(8.0))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .when_some(code.filename.clone(), |d, file| {
                let is_file_link = crate::links::is_explicit_code_file_path(file.as_ref());
                let file_row = row()
                    .gap(px(5.0))
                    .min_w_0()
                    .child(icon("File01Icon", 13.0, t.c("icon-default")))
                    .child(
                        div()
                            .min_w_0()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .truncate()
                            .child(file.clone()),
                    );
                if is_file_link {
                    let session_ix = rctx.session_ix;
                    let file_target = file;
                    d.child(
                        file_row
                            .id((
                                "code-file",
                                ((session_ix as u64) << 32)
                                    | ((node.msg_ix as u64) << 16)
                                    | (code_ix as u64),
                            ))
                            .h(px(24.0))
                            .px(px(5.0))
                            .mx(px(-5.0))
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .text_color(t.c("text-primary"))
                            .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("link")))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.request_code_file_link(
                                    session_ix,
                                    file_target.as_ref(),
                                    window,
                                    cx,
                                );
                            })),
                    )
                } else {
                    d.child(file_row.text_color(t.c("text-primary")))
                }
            })
            .when(!code.lang.is_empty(), |d| {
                d.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("text-secondary"))
                        .child(code.lang.clone()),
                )
            })
            .when_some(matched_fence.as_ref(), |d, (entry, _)| {
                d.child(
                    row()
                        .flex_none()
                        .gap(px(4.0))
                        .px(px(6.0))
                        .py(px(1.5))
                        .rounded(px(4.0))
                        .bg(t.c("bg-subtle"))
                        .child(icon("PuzzleIcon", 11.0, t.c("control-on")))
                        .child(
                            div()
                                .max_w(px(110.0))
                                .truncate()
                                .text_size(px(10.5))
                                .text_color(t.c("text-secondary"))
                                .child(entry.plugin_name.clone()),
                        ),
                )
            })
            .when(is_incomplete, |d| {
                d.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(t.c("attention"))
                        .child(t.tr("Streaming…", "输出中…")),
                )
            })
            .child(div().flex_1())
            .when(matched_fence.is_some(), |d| {
                d.child(plugin_slot::render_preview_source_switch(
                    key,
                    fence_source_mode,
                    t,
                    cx,
                ))
            })
            .when_some(run_btn, |d, btn| d.child(btn))
            .when(!is_runnable && !show_fence_preview, |d| d.child(wrap_btn))
            .child(copy_btn);

        let stage_body = if let Some((entry, matched_lang)) = matched_fence
            && show_fence_preview
        {
            plugin_slot::render_code_fence_stage(key, entry, &matched_lang, &code.code, cx)
                .into_any_element()
        } else {
            body_row.into_any_element()
        };

        frame = frame.child(header).child(stage_body);
    }

    if let Some(footer) = reply_footer {
        frame = frame.child(footer);
    }

    if !show_fence_preview && !is_runnable && !is_incomplete && code.folded_code.is_some() {
        let fold_label = if show_folded {
            if t.zh {
                format!("展开其余 {hidden_lines} 行")
            } else {
                format!("Show {hidden_lines} more lines")
            }
        } else {
            t.tr("Show fewer lines", "收起代码").to_string()
        };
        frame = frame.child(
            row()
                .id(("code-fold", ((node.msg_ix as u64) << 16) | (code_ix as u64)))
                .w_full()
                .h(px(28.0))
                .px(px(12.0))
                .gap(px(6.0))
                .justify_center()
                .cursor_pointer()
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-secondary"))
                .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_code_block_folded(key, cx);
                }))
                .child(icon(
                    if show_folded {
                        "ArrowDown01Icon"
                    } else {
                        "ArrowUp02Icon"
                    },
                    13.0,
                    t.c("text-secondary"),
                ))
                .child(fold_label),
        );
    }

    frame
}

fn render_table(table: &TableBlockData, rctx: &MarkdownRenderCtx<'_>, seg_ix: &mut usize) -> Div {
    let t = rctx.theme;
    let col_count = table
        .headers
        .len()
        .max(table.rows.iter().map(Vec::len).max().unwrap_or(0))
        .max(1);

    let align_for = |c_ix: usize| match table
        .alignments
        .get(c_ix)
        .copied()
        .unwrap_or(Alignment::None)
    {
        Alignment::Center => TextAlign::Center,
        Alignment::Right => TextAlign::Right,
        Alignment::None | Alignment::Left => TextAlign::Left,
    };

    let mut wrapper = col()
        .w_full()
        .min_w_0()
        .rounded(px(8.0))
        .border_1()
        .border_color(t.c("border-default"))
        .bg(t.c("bg-surface"))
        .overflow_hidden();

    if !table.headers.is_empty() {
        let mut head_row = div()
            .w_full()
            .min_w_0()
            .flex()
            .bg(t.c("bg-subtle"))
            .border_b_1()
            .border_color(t.c("border-default"));

        for c_ix in 0..col_count {
            let cell_el = if let Some(cell) = table.headers.get(c_ix) {
                let node = SelectableId {
                    msg_ix: rctx.msg_ix,
                    seg_ix: *seg_ix,
                };
                *seg_ix += 1;
                cell.render("md-th", node, rctx, Some(FontWeight::SEMIBOLD))
                    .into_any_element()
            } else {
                div().into_any_element()
            };

            head_row = head_row.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px(px(10.0))
                    .py(px(7.0))
                    .text_size(px(12.5))
                    .line_height(px(18.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("thread-ink"))
                    .text_align(align_for(c_ix))
                    .when(c_ix + 1 < col_count, |d| {
                        d.border_r_1().border_color(t.c("border-subtle"))
                    })
                    .child(cell_el),
            );
        }
        wrapper = wrapper.child(head_row);
    }

    let row_len = table.rows.len();
    for (r_ix, cells) in table.rows.iter().enumerate() {
        let mut body_row = div()
            .w_full()
            .min_w_0()
            .flex()
            .hover(|s| s.bg(t.c("bg-hover")))
            .when(r_ix + 1 < row_len, |d| {
                d.border_b_1().border_color(t.c("border-subtle"))
            });

        for c_ix in 0..col_count {
            let cell_el = if let Some(cell) = cells.get(c_ix) {
                let node = SelectableId {
                    msg_ix: rctx.msg_ix,
                    seg_ix: *seg_ix,
                };
                *seg_ix += 1;
                cell.render("md-td", node, rctx, None).into_any_element()
            } else {
                div().into_any_element()
            };

            body_row = body_row.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px(px(10.0))
                    .py(px(6.5))
                    .text_size(px(13.0))
                    .line_height(px(19.0))
                    .text_color(t.c("text-primary"))
                    .text_align(align_for(c_ix))
                    .when(c_ix + 1 < col_count, |d| {
                        d.border_r_1().border_color(t.c("border-subtle"))
                    })
                    .child(cell_el),
            );
        }
        wrapper = wrapper.child(body_row);
    }

    wrapper
}

fn streaming_caret(msg_ix: usize, t: Theme) -> AnyElement {
    let caret = div().w(px(6.0)).h(px(6.0)).rounded(px(1.5)).bg(t.c("send"));

    if t.reduce_motion {
        return caret.into_any_element();
    }

    caret
        .with_animation(
            ("stream-caret", msg_ix as u64),
            Animation::new(Duration::from_millis(1000))
                .repeat_synced()
                .with_steps(10),
            |el, delta| {
                let alpha = if delta < 0.5 { 1.0 } else { 0.32 };
                el.opacity(alpha)
            },
        )
        .into_any_element()
}

fn image_fallback_label(raw: &str) -> String {
    let without_suffix = raw
        .trim()
        .split(['#', '?'])
        .next()
        .unwrap_or("")
        .trim_end_matches(['/', '\\']);
    let candidate = without_suffix
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim();
    let clean: String = candidate
        .chars()
        .filter(|c| !c.is_control())
        .take(64)
        .collect();
    let clean = clean.trim();
    if !clean.is_empty() && clean != "." && clean != ".." {
        format!("[Image: {clean}]")
    } else {
        "[Image]".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::{MdBlockKind, parse_markdown_slice};

    #[test]
    fn empty_alt_image_emits_clickable_fallback_link_span() {
        let blocks = parse_markdown_slice("![](docs/arch.png)", 0);
        assert_eq!(blocks.len(), 1);
        let MdBlockKind::Paragraph(rich) = &blocks[0].kind else {
            panic!("expected paragraph");
        };
        assert_eq!(rich.raw_text.as_ref(), "[Image: arch.png]");
        assert_eq!(rich.links.len(), 1);
        assert_eq!(rich.links[0].url.as_ref(), "docs/arch.png");
        assert_eq!(rich.links[0].range, 0..rich.raw_text.len());
    }

    #[test]
    fn named_alt_image_keeps_alt_text_and_link_span() {
        let blocks = parse_markdown_slice("![Diagram](docs/arch.png)", 0);
        assert_eq!(blocks.len(), 1);
        let MdBlockKind::Paragraph(rich) = &blocks[0].kind else {
            panic!("expected paragraph");
        };
        assert_eq!(rich.raw_text.as_ref(), "Diagram");
        assert_eq!(rich.links.len(), 1);
        assert_eq!(rich.links[0].url.as_ref(), "docs/arch.png");
    }

    #[test]
    fn autolinks_bare_urls_inline_code_urls_and_bare_hosts_with_clean_copy() {
        let md = "外部访问：`https://artex.ariember.com/api/health` 返回 `HTTP 200`；https://artex.ariember.com/ 与 localhost:3000/status。";
        let blocks = parse_markdown_slice(md, 0);
        assert_eq!(blocks.len(), 1);
        let MdBlockKind::Paragraph(rich) = &blocks[0].kind else {
            panic!("expected paragraph");
        };
        let urls: Vec<&str> = rich.links.iter().map(|l| l.url.as_ref()).collect();
        assert_eq!(
            urls,
            vec![
                "https://artex.ariember.com/api/health",
                "https://artex.ariember.com/",
                "http://localhost:3000/status",
            ]
        );
        // Backticked URL became a hyperlink rather than an inline-code pill; `HTTP 200` stayed a pill.
        assert_eq!(rich.code_pills.len(), 1);
        assert!(rich.links.iter().all(|l| l.icon_range.is_some()));
        assert_eq!(rich.links[0].icon, super::LinkIcon::Web);
        assert_eq!(rich.links[2].icon, super::LinkIcon::LocalWeb);

        // Selecting and copying strips all icon and inline-code pad bytes cleanly.
        let mut sel = super::SelectionState {
            anchor: Some(crate::thread::selection::TextPoint {
                node: super::SelectableId {
                    msg_ix: 0,
                    seg_ix: 0,
                },
                byte_ix: 0,
            }),
            head: Some(crate::thread::selection::TextPoint {
                node: super::SelectableId {
                    msg_ix: 0,
                    seg_ix: 0,
                },
                byte_ix: rich.raw_text.len(),
            }),
            ..Default::default()
        };
        let segs = vec![super::SourceSegment {
            node: super::SelectableId {
                msg_ix: 0,
                seg_ix: 0,
            },
            raw_text: rich.raw_text.clone(),
            pad_bytes: rich.pad_bytes.clone(),
        }];
        assert_eq!(
            sel.extract_selected_text(&segs),
            "外部访问：https://artex.ariember.com/api/health 返回 HTTP 200；https://artex.ariember.com/ 与 localhost:3000/status。"
        );
        sel.clear();
    }

    #[test]
    fn explicit_markdown_bare_host_link_normalizes_to_http() {
        let blocks = parse_markdown_slice("Open [dev](localhost:4173/app) now.", 0);
        let MdBlockKind::Paragraph(rich) = &blocks[0].kind else {
            panic!("expected paragraph");
        };
        assert_eq!(rich.links.len(), 1);
        assert_eq!(rich.links[0].url.as_ref(), "http://localhost:4173/app");
        assert_eq!(rich.links[0].icon, super::LinkIcon::LocalWeb);
    }
}
