use std::{cell::RefCell, ops::Range, rc::Rc, sync::Arc};

use gpui::{
    ClipboardItem, Context, Div, FontStyle, FontWeight, HighlightStyle, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, SharedString, StatefulInteractiveElement as _,
    StrikethroughStyle, Styled as _, TextAlign, div, linear_color_stop, linear_gradient,
    prelude::FluentBuilder as _, px,
};
use gpui_component::tooltip::Tooltip;
use pulldown_cmark::{
    Alignment, BlockQuoteKind, CodeBlockKind, Event, HeadingLevel, Options, Tag, TagEnd,
};
use unicode_script::{Script, UnicodeScript as _};

use crate::{
    Workbench,
    ui::{Theme, col, icon, row, test_target},
};

use super::{
    CopiedTarget,
    selection::{
        InlineRuns, LinkIcon, LinkSpan, SelectableId, SelectableText, SelectionState,
        SourceSegment, link_icon_for_url, push_link_icon_pad,
    },
};

pub(crate) mod command;
mod math_delimiters;
mod media;
pub(crate) mod mermaid;
pub(super) mod reply;
mod svg;
mod tail;

const CODE_FOLD_THRESHOLD: usize = 20;
const CODE_FOLD_HEAD_LINES: usize = 7;
// Bound synchronous TeX shaping per expression. Longer input stays selectable as source.
const MAX_MATH_BYTES: usize = 8192;

pub(super) const INLINE_CODE_PAD: char = '\u{00A0}';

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
    pub han_emphasis: bool,
    pub strike: bool,
    pub code: bool,
    pub link: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct MathSpan {
    pub range: Range<usize>,
    pub display: bool,
}

#[derive(Clone, Default)]
pub(super) struct RichTextData {
    pub raw_text: SharedString,
    pub spans: Arc<[InlineSpan]>,
    pub pad_bytes: Arc<[usize]>,
    pub code_pills: Arc<[Range<usize>]>,
    math: Arc<[MathSpan]>,
    pub links: Arc<[LinkSpan]>,
    gallery: Option<usize>,
}

impl RichTextData {
    pub fn is_empty(&self) -> bool {
        self.raw_text.is_empty()
    }

    pub(super) fn inline_runs(
        &self,
        t: Theme,
        settings: &crate::settings::Settings,
    ) -> Option<InlineRuns> {
        (!self.code_pills.is_empty() || !self.math.is_empty()).then(|| InlineRuns {
            ranges: self.code_pills.clone(),
            font: settings.code_font(),
            offset: px(code_size_offset(settings)),
            bg: t.c("bg-code-inline"),
            math: self.math.clone(),
            math_theme: (!self.math.is_empty()).then(|| {
                Box::new(
                    crate::panes::markdown::base_theme(
                        t,
                        settings.prose_family(),
                        settings.code_family(),
                    )
                    .math,
                )
            }),
        })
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

        for span in self.spans.iter() {
            if span.range.start >= span.range.end {
                continue;
            }
            let mut hs = HighlightStyle::default();
            if span.code {
                hs.color = Some(t.c("code-inline"));
            } else if span.link {
                hs.color = Some(t.c("link"));
            } else if span.bold {
                hs.color = Some(t.c("foreground"));
            } else if span.strike {
                hs.color = Some(t.c("text-tertiary"));
            }

            if span.bold {
                hs.font_weight = Some(FontWeight::SEMIBOLD);
            } else if span.han_emphasis {
                hs.font_weight = Some(FontWeight::MEDIUM);
            } else if let Some(w) = base_bold {
                hs.font_weight = Some(w);
            }

            if span.italic {
                hs.font_style = Some(FontStyle::Italic);
            }
            if span.strike {
                hs.strikethrough = Some(StrikethroughStyle {
                    thickness: px(1.0),
                    color: Some(t.c("text-tertiary")),
                });
            }

            if hs != HighlightStyle::default() {
                highlights.push((span.range.clone(), hs));
            }
        }

        SelectableText::new(
            (
                id_prefix,
                ((node.msg_ix as u64) << 24) | (node.seg_ix as u64),
            ),
            node,
            self.raw_text.clone(),
            highlights,
            self.inline_runs(t, rctx.settings),
            t.c("selection"),
            rctx.selection.clone(),
        )
        .with_inline_meta(
            self.pad_bytes.clone(),
            self.links.clone(),
            t.c("link-underline-color"),
            t.c("link-underline-hover-color"),
            t.c("text-tertiary"),
            t.c("thread-fox"),
        )
        .with_image_link_color(t.c("tile-teal"))
    }
}

type FoldedCode = (SharedString, usize, Arc<[(Range<usize>, SynKind)]>);

#[derive(Clone)]
pub(super) struct CodeBlockData {
    pub lang: SharedString,
    pub raw_lang: SharedString,
    pub is_fenced: bool,
    pub filename: Option<SharedString>,
    pub start_line: usize,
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
    columns: Vec<TableColumn>,
    gallery: Option<usize>,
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
    Reply(Arc<reply::Block>),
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
    galleries: Vec<media::Gallery>,
    pub source: String,
    pub blocks: Vec<MdBlock>,
    pub unclosed_fence: bool,
}

impl CachedMarkdown {
    pub(super) fn has_images(&self) -> bool {
        !self.galleries.is_empty()
    }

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
                let tail_blocks = self.parse_slice(&text[reparse_from..], reparse_from, keep);
                self.blocks.truncate(keep);
                self.blocks.extend(tail_blocks);
                self.source.push_str(&text[self.source.len()..]);
                self.unclosed_fence = has_unclosed_code_fence(&text[reparse_from..]);
                return;
            }
        }

        self.blocks = self.parse_slice(text, 0, 0);
        self.source.clear();
        self.source.push_str(text);
        self.unclosed_fence = has_unclosed_code_fence(text);
    }

    fn parse_slice(&mut self, text: &str, offset: usize, keep: usize) -> Vec<MdBlock> {
        let old = self.galleries.len();
        let retained = self.galleries.partition_point(|g| g.start < offset);
        self.galleries.truncate(retained);
        let blocks = parse_blocks(text, offset, &mut self.galleries);
        // A new explicit image can replace a preview in an already measured block.
        let resized = (old != retained || self.galleries.len() != retained)
            && media::resolve(&mut self.galleries, retained);
        self.tail.retain_prefix(if resized { 0 } else { keep });
        blocks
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

    /// Returns `code_ix` indices of diagram fences containing at least one match for `words`,
    /// so in-page Find can switch them to Source mode when navigating to a match.
    pub(super) fn mermaid_code_indices_matching(&self, words: &[String]) -> Vec<usize> {
        let mut code_ix = 0;
        let mut out = Vec::new();
        for block in &self.blocks {
            collect_matching_mermaid_code(&block.kind, words, &mut code_ix, &mut out);
        }
        out
    }
}

fn collect_matching_mermaid_code(
    kind: &MdBlockKind,
    words: &[String],
    code_ix: &mut usize,
    out: &mut Vec<usize>,
) {
    match kind {
        MdBlockKind::Code(code) => {
            let cur = *code_ix;
            *code_ix += 1;
            if (mermaid::is_mermaid_fence(code) || svg::is_svg_fence(code))
                && !super::find::find_match_ranges(&code.code, words, &[], 1).is_empty()
            {
                out.push(cur);
            }
        }
        MdBlockKind::BlockQuote { blocks, .. } => {
            for sub in blocks {
                collect_matching_mermaid_code(sub, words, code_ix, out);
            }
        }
        MdBlockKind::List { items } => {
            for item in items {
                for sub in &item.blocks {
                    collect_matching_mermaid_code(sub, words, code_ix, out);
                }
            }
        }
        _ => {}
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
        MdBlockKind::Reply(block) => {
            out.push(SourceSegment {
                node: SelectableId {
                    msg_ix,
                    seg_ix: *seg_ix,
                },
                raw_text: block.source.clone(),
                pad_bytes: Arc::from([]),
            });
            *seg_ix += 1;
        }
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
    math: Vec<MathSpan>,
    links: Vec<LinkSpan>,
    bold_depth: usize,
    italic_depth: usize,
    emphasis_start: (usize, usize),
    strike_depth: usize,
    link_stack: Vec<(SharedString, LinkIcon, bool)>,
    image_stack: Vec<(usize, SharedString)>,
    media: media::Collector,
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
            && !prev.han_emphasis
            && (!italic || range.start != self.emphasis_start.0)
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
                han_emphasis: false,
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
            if let Some((url, kind, icon_emitted)) = self.link_stack.last_mut() {
                let range = if !*icon_emitted && *kind != LinkIcon::None {
                    *icon_emitted = true;
                    Some(push_link_icon_pad(&mut self.buf, &mut self.pad_bytes))
                } else {
                    None
                };
                (Some(url.clone()), *kind, range)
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
            self.code_pills.push(code_start..code_end);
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
            // Keep both synthetic pads outside the code so copying only sees the source.
            self.push_span(start..code_start, false);
            self.push_span(code_start..code_end, true);
            self.push_span(code_end..end, false);
        } else {
            self.push_span(start..end, false);
        }
    }

    fn push_math(&mut self, latex: &str, display: bool) {
        let latex = latex.trim();
        if latex.is_empty() {
            return;
        }
        if display && !self.buf.is_empty() && !self.buf.ends_with('\n') {
            self.push_styled("\n", false);
        }
        self.push_styled(latex, false);
        let end = self.buf.len();
        if latex.len() <= MAX_MATH_BYTES {
            self.math.push(MathSpan {
                range: end - latex.len()..end,
                display,
            });
        }
        if display {
            self.push_styled("\n", false);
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
            self.push_autolink(&s[link.range.clone()], link.url, link.host.into());
            cursor = link.range.end;
        }
        if cursor < s.len() {
            self.push_styled(&s[cursor..], false);
        }
    }

    fn push_autolink(&mut self, label: &str, url: String, icon: LinkIcon) {
        if label.is_empty() {
            return;
        }
        self.link_stack.push((url.into(), icon, false));
        self.push_styled(label, false);
        self.link_stack.pop();
    }

    fn finish(&mut self) -> RichTextData {
        self.emphasis_start = (0, 0);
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
            gallery: std::mem::take(&mut self.media).gallery,
            raw_text: std::mem::take(&mut self.buf).into(),
            spans: std::mem::take(&mut self.spans).into(),
            pad_bytes: std::mem::take(&mut self.pad_bytes).into(),
            code_pills: std::mem::take(&mut self.code_pills).into(),
            math: std::mem::take(&mut self.math).into(),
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
        media: media::Collector,
        in_head: bool,
        headers: Vec<RichTextData>,
        rows: Vec<Vec<RichTextData>>,
        cur_row: Vec<RichTextData>,
        cur_cell: Option<InlineAcc>,
    },
}

fn parse_markdown_slice(slice: &str, base_offset: usize) -> Vec<MdBlock> {
    parse_blocks(slice, base_offset, &mut Vec::new())
}

fn parse_blocks(
    slice: &str,
    base_offset: usize,
    galleries: &mut Vec<media::Gallery>,
) -> Vec<MdBlock> {
    let prepared = kettu_markdown::CjkEmphasisPrepared::prepare(slice);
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

    for (event, range) in math_delimiters::events(slice, &prepared, md_options()) {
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
                            media: media::Collector::default(),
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
                    if let Some((
                        _,
                        ContainerFrame::Table {
                            cur_cell, media, ..
                        },
                    )) = stack.last_mut()
                    {
                        *cur_cell = Some(InlineAcc {
                            media: std::mem::take(media),
                            ..Default::default()
                        });
                    }
                }
                Tag::Strong => {
                    if let Some(inline) = active_inline(&mut stack) {
                        inline.bold_depth += 1;
                    }
                }
                Tag::Emphasis => {
                    if let Some(inline) = active_inline(&mut stack) {
                        if inline.italic_depth == 0 {
                            inline.emphasis_start = (inline.buf.len(), inline.spans.len());
                        }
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
                        let icon = if inline.media.link(
                            &normalized,
                            false,
                            base_offset + range.start,
                            galleries,
                        ) {
                            LinkIcon::Image
                        } else {
                            link_icon_for_url(&normalized)
                        };
                        inline.link_stack.push((normalized.into(), icon, false));
                    }
                }
                Tag::Image {
                    dest_url, title, ..
                } => {
                    if let Some(inline) = active_inline(&mut stack) {
                        let url: SharedString =
                            crate::links::autolink::normalize_markdown_link_url(&dest_url).into();
                        inline
                            .media
                            .link(&url, true, base_offset + range.start, galleries);
                        let start = inline.buf.len();
                        inline
                            .link_stack
                            .push((url.clone(), link_icon_for_url(&url), false));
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
                        let kind = if is_fenced
                            && stack.is_empty()
                            && gpui_intelligent_ui::is_openui_fence(&info)
                        {
                            let original = &slice[start..range.end];
                            let done = !has_unclosed_code_fence(original);
                            MdBlockKind::Reply(Arc::new(reply::Block::new(
                                buf,
                                done,
                                original,
                                base_offset + start,
                            )))
                        } else if is_fenced
                            && matches!(
                                info.trim().to_ascii_lowercase().as_str(),
                                "math" | "latex" | "katex"
                            )
                            && !buf.trim().is_empty()
                            && buf.len() <= MAX_MATH_BYTES
                            && !has_unclosed_code_fence(&slice[start..range.end])
                        {
                            let mut inline = InlineAcc::default();
                            inline.push_math(&buf, true);
                            MdBlockKind::Paragraph(inline.finish())
                        } else {
                            MdBlockKind::Code(build_code_block_data_with_fence(
                                &info, &buf, is_fenced,
                            ))
                        };
                        push_kind(&mut stack, &mut top_blocks, start..range.end, kind);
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
                            cur_row,
                            cur_cell,
                            media,
                            ..
                        },
                    )) = stack.last_mut()
                        && let Some(mut cell) = cur_cell.take()
                    {
                        *media = std::mem::take(&mut cell.media);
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
                            media,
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
                                columns: table_columns(&alignments, &headers, &rows),
                                gallery: media.gallery,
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
                        let (start, first_span) = inline.emphasis_start;
                        if inline.italic_depth == 0
                            && inline.buf[start..]
                                .chars()
                                .any(|c| c.script() == Script::Han)
                        {
                            for span in &mut inline.spans[first_span..] {
                                span.italic = false;
                                span.han_emphasis = true;
                            }
                        }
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
                        let icon = link_icon_for_url(&web_url);
                        inline.push_autolink(code.trim(), web_url, icon);
                    } else {
                        if inline.link_stack.is_empty() {
                            inline
                                .media
                                .code(&code, base_offset + range.start, galleries);
                        }
                        inline.push_styled(&code, true);
                    }
                }
            }
            Event::InlineMath(math) => {
                if let Some(inline) = active_inline(&mut stack) {
                    inline.push_math(&math, false);
                }
            }
            Event::DisplayMath(math) => {
                if let Some(inline) = active_inline(&mut stack) {
                    inline.push_math(&math, true);
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                if let Some(inline) = active_inline(&mut stack)
                    && !inline
                        .math
                        .last()
                        .is_some_and(|m| m.display && m.range.end + 1 == inline.buf.len())
                {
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
        start_line: fence_start_line(info),
        code: cleaned_owned.into(),
        line_count,
        spans,
        folded_code,
    }
}

fn fence_start_line(info: &str) -> usize {
    let mut quote = None;
    for token in info.split_whitespace().skip(1) {
        if quote.is_none()
            && let Some(value) = token.strip_prefix("startLine=")
            && value.bytes().all(|b| b.is_ascii_digit())
            && let Ok(line) = value.parse::<u32>()
            && line > 0
        {
            return line as usize;
        }
        // A quoted title or path can contain the same words as a fence option.
        for ch in token.chars().filter(|&ch| matches!(ch, '"' | '\'')) {
            if quote == Some(ch) {
                quote = None;
            } else if quote.is_none() {
                quote = Some(ch);
            }
        }
    }
    1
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

    if matches!(lang, "mermaid" | "mmd") {
        return mermaid::highlight_mermaid_tokens(code);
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
    pub card_revision: u64,
    pub mermaid_revision: u64,
    pub stage_width: f32,
    pub session_ix: usize,
    pub msg_ix: usize,
    pub images: Option<&'a super::images::ThreadImages>,
    pub theme: Theme,
    pub settings: &'a crate::settings::Settings,
    pub is_streaming_tail: bool,
    pub started_live: bool,
    pub command_bars: bool,
    pub tail_layout: Option<(gpui::Pixels, gpui::Pixels)>,
    pub scroll_offset: Option<gpui::Pixels>,
    pub unclosed_fence: bool,
    pub selection: Rc<RefCell<SelectionState>>,
    pub code_wrap: &'a std::collections::HashSet<(usize, usize, usize)>,
    pub code_fold_overrides: &'a std::collections::HashMap<(usize, usize, usize), bool>,
    pub mermaid_source: &'a std::collections::HashSet<(usize, usize, usize)>,
    pub copied: Option<CopiedTarget>,
}

impl MarkdownRenderCtx<'_> {
    // Body text and em-based spacing follow the active prose face. Fenced
    // code and tables use the underlying text preset, even in a serif theme.
    fn prose_size(&self) -> f32 {
        self.theme.prose * self.settings.prose_scale()
    }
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
    prose: f32,
    galleries: &'a [media::Gallery],
    reply_commands: Option<&'a command::ReplyCommandContext>,
    list_depth: usize,
    parent_unordered: bool,
}

#[derive(Clone, Copy)]
struct HeadingStyle {
    size: f32,
    line_height: f32,
    before: f32,
    after: f32,
    weight: FontWeight,
}

fn heading_style(level: u8, prose: f32) -> HeadingStyle {
    let (scale, line_height, before, after) = match level {
        1 => (1.3333, 1.35, 1.2, 0.6),
        2 => (1.1, 1.4, 1.3333, 0.4848),
        _ => (1., 1.5, 1.2, 0.4),
    };
    let size = prose * scale;
    HeadingStyle {
        size,
        line_height: size * line_height,
        before: size * before,
        after: size * after,
        weight: if level == 1 {
            FontWeight::BOLD
        } else {
            FontWeight::SEMIBOLD
        },
    }
}

// The thread uses collapsed margins. Attach each gap to the following block
// so a measured streaming prefix can be replaced by a single spacer.
fn block_gap(prev: Option<&MdBlockKind>, next: &MdBlockKind, prose: f32) -> f32 {
    use MdBlockKind::*;
    let Some(prev) = prev else { return 0. };
    if matches!((prev, next), (Paragraph(_), List { .. })) {
        return 0.4 * prose;
    }
    let after = match prev {
        Heading { level, .. } => heading_style(*level, prose).after,
        List { .. } => 1.0667 * prose,
        BlockQuote { .. } | Rule => 0.9333 * prose,
        Table(_) => 0.15 * prose,
        _ => 0.8 * prose,
    };
    let before = match next {
        Paragraph(_) => 0.,
        Heading { level, .. } => heading_style(*level, prose).before,
        Rule => 1.3333 * prose,
        BlockQuote { .. } => 0.9333 * prose,
        Table(_) => 0.9 * prose,
        _ => 0.8 * prose,
    };
    after.max(before)
}

fn code_size_offset(settings: &crate::settings::Settings) -> f32 {
    let zoom = f32::from(settings.zoom_pct) / 100.;
    settings.code_px() - f32::from(crate::settings::DEFAULT_CODE_SIZE) * zoom
}

pub(super) fn thread_code_size(t: Theme, settings: &crate::settings::Settings) -> f32 {
    let zoom = f32::from(settings.zoom_pct) / 100.;
    t.prose - 2.5 * zoom + code_size_offset(settings)
}

pub(super) fn render_markdown_doc_with_slots(
    doc: &CachedMarkdown,
    rctx: &MarkdownRenderCtx<'_>,
    place: &mut reply::Place<'_>,
    reply_commands: Option<&command::ReplyCommandContext>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = rctx.theme;
    let prose = rctx.prose_size();
    let extras = MarkdownExtras {
        prose,
        galleries: &doc.galleries,
        reply_commands,
        list_depth: 0,
        parent_unordered: false,
    };
    let block_count = doc.blocks.len();
    let mut tail = doc.tail.prepare(rctx, block_count);
    let prefix = tail.prefix;
    let mut seg_ix = prefix.segments;
    let mut code_ix = prefix.code;

    let mut container = col()
        .w_full()
        .min_w_0()
        .font(rctx.settings.prose_font())
        .text_size(px(prose))
        .line_height(px(prose * 1.65))
        .text_color(t.c("message-agent-fg"));

    if prefix.blocks > 0 {
        container = container.child(div().flex_none().h(prefix.height));
    }
    let resume = tail.resume.map_or(block_count, |p| p.blocks);
    for b_idx in (prefix.blocks..tail.end).chain(resume..block_count) {
        if b_idx == resume
            && let Some(next) = tail.resume
        {
            seg_ix = next.segments;
            code_ix = next.code;
            if tail.suffix > px(0.) {
                container = container.child(div().flex_none().h(tail.suffix));
            }
        }
        let block = &doc.blocks[b_idx];
        let is_last_block = b_idx + 1 == block_count;
        let el = if let MdBlockKind::Reply(card) = &block.kind {
            let node = SelectableId {
                msg_ix: rctx.msg_ix,
                seg_ix,
            };
            seg_ix += 1;
            reply::render(card, node, place, rctx, cx)
        } else {
            render_block_kind(
                &block.kind,
                rctx,
                extras,
                &mut seg_ix,
                &mut code_ix,
                is_last_block,
                cx,
            )
        };
        let prev = b_idx.checked_sub(1).map(|ix| &doc.blocks[ix].kind);
        container = container.child(el.mt(px(block_gap(prev, &block.kind, prose))));
        tail.rendered(seg_ix, code_ix);
    }

    if tail.resume.is_none() && tail.suffix > px(0.) {
        container = container.child(div().flex_none().h(tail.suffix));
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
) -> Div {
    let t = rctx.theme;
    let prose = extras.prose;
    let first_segment = *seg_ix;
    let block = match kind {
        MdBlockKind::Paragraph(rich) => {
            let node = SelectableId {
                msg_ix: rctx.msg_ix,
                seg_ix: *seg_ix,
            };
            *seg_ix += 1;
            let text = rich.render("md-p", node, rctx, None);
            let paragraph = div().w_full().min_w_0();
            if let [span] = rich.math.as_ref()
                && span.display
                && span.range.len() == rich.raw_text.len()
            {
                let id = ((node.msg_ix as u64) << 24) | node.seg_ix as u64;
                paragraph.child(
                    kettu_markdown::HorizontalScrollBox::new(("md-equation", id), text, t.dark)
                        .center_when_fits(true)
                        .pad_bottom(px(4.)),
                )
            } else {
                paragraph.child(text)
            }
        }
        MdBlockKind::Heading { level, text } => {
            let node = SelectableId {
                msg_ix: rctx.msg_ix,
                seg_ix: *seg_ix,
            };
            *seg_ix += 1;
            let style = heading_style(*level, prose);
            let text = text.render("md-h", node, rctx, Some(style.weight));
            div()
                .w_full()
                .min_w_0()
                .when(*level == 1, |d| d.font(rctx.settings.display_font()))
                .text_size(px(style.size))
                .line_height(px(style.line_height))
                .font_weight(style.weight)
                .text_color(t.c(if *level >= 4 {
                    "text-secondary"
                } else {
                    "foreground"
                }))
                .child(text)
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
        }
        MdBlockKind::BlockQuote { kind, blocks } => {
            let mut inner = col().w_full().min_w_0();
            for (idx, sub) in blocks.iter().enumerate() {
                let prev = idx.checked_sub(1).map(|i| &blocks[i]);
                inner = inner.child(
                    render_block_kind(
                        sub,
                        rctx,
                        extras,
                        seg_ix,
                        code_ix,
                        is_last_block && idx + 1 == blocks.len(),
                        cx,
                    )
                    .mt(px(block_gap(prev, sub, prose))),
                );
            }

            let quote = col().w_full().min_w_0().pl(px(12.)).py(px(2.)).border_l_2();
            if let Some(alert_kind) = kind {
                let (role, glyph, label) = match alert_kind {
                    BlockQuoteKind::Note => ("info", "InformationCircleIcon", t.tr("Note", "说明")),
                    BlockQuoteKind::Tip => {
                        ("success", "InformationCircleIcon", t.tr("Tip", "技巧"))
                    }
                    BlockQuoteKind::Important => {
                        ("merged", "AlertCircleIcon", t.tr("Important", "重要"))
                    }
                    BlockQuoteKind::Warning => ("warning", "Alert02Icon", t.tr("Warning", "警告")),
                    BlockQuoteKind::Caution => {
                        ("danger", "AlertCircleIcon", t.tr("Caution", "注意"))
                    }
                };
                let accent = t.c(role);
                let size = prose * 0.9333;
                quote
                    .border_color(accent)
                    .gap(px(size * 0.4))
                    .child(
                        row()
                            .gap(px(size * 0.4667))
                            .font(rctx.settings.ui_font())
                            .text_size(px(size))
                            .line_height(px(size * 1.4))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(accent)
                            .child(icon(glyph, size * 1.1429, accent))
                            .child(label),
                    )
                    .child(inner)
            } else {
                quote
                    .border_color(t.c("border-default"))
                    .text_color(t.c("text-secondary"))
                    .child(inner)
            }
        }
        MdBlockKind::List { items } => {
            let unordered = items.first().is_some_and(|item| item.marker == "•");
            let nested = MarkdownExtras {
                list_depth: extras.list_depth + 1,
                parent_unordered: unordered,
                ..extras
            };
            let indent = prose * if unordered { 1.7333 } else { 1.8667 };
            let mut list_col = col()
                .min_w_0()
                .gap(px(prose * 0.4))
                .line_height(px(prose * 1.6))
                .when(unordered && extras.parent_unordered, |d| {
                    d.ml(px(-0.2667 * prose))
                });
            for (i_idx, item) in items.iter().enumerate() {
                let last_item = is_last_block && i_idx + 1 == items.len();
                let mut item_body = col()
                    .flex_1()
                    .min_w_0()
                    .when(item.checked == Some(true), |d| {
                        d.line_through().text_color(t.c("text-tertiary"))
                    });
                for (s_idx, sub) in item.blocks.iter().enumerate() {
                    let gap = if s_idx == 0 || matches!(sub, MdBlockKind::Paragraph(_)) {
                        0.
                    } else if matches!(sub, MdBlockKind::List { .. }) {
                        prose * 0.4
                    } else {
                        prose * 0.8
                    };
                    item_body = item_body.child(
                        render_block_kind(
                            sub,
                            rctx,
                            nested,
                            seg_ix,
                            code_ix,
                            last_item && s_idx + 1 == item.blocks.len(),
                            cx,
                        )
                        .mt(px(gap)),
                    );
                }

                let marker = if let Some(done) = item.checked {
                    div()
                        .mt(px(prose * 0.2667))
                        .size(px(16.))
                        .rounded(px(4.2))
                        .flex()
                        .items_center()
                        .justify_center()
                        .map(|d| {
                            if done {
                                d.bg(t.c("control-on")).child(icon(
                                    "Tick02Icon",
                                    10.,
                                    t.c("switch-thumb"),
                                ))
                            } else {
                                d.bg(t.c("bg-surface"))
                                    .border(px(1.5))
                                    .border_color(t.c("border-strong"))
                            }
                        })
                } else if unordered {
                    div()
                        .size(px(5.))
                        .rounded_full()
                        .mt(px(0.6667 * prose))
                        .ml(px(0.5333 * prose - 2.5))
                        .map(|d| {
                            if extras.list_depth == 0 {
                                d.bg(t.c("text-disabled"))
                            } else {
                                d.border(px(1.2)).border_color(t.c("text-tertiary"))
                            }
                        })
                } else {
                    div()
                        .flex_none()
                        .whitespace_nowrap()
                        .text_color(t.c("text-tertiary"))
                        .child(item.marker.clone())
                };

                list_col = list_col.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .items_start()
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .w(px(indent))
                                .when(!unordered && item.checked.is_none(), |d| {
                                    d.justify_end().pr(px(0.6667 * prose))
                                })
                                .child(marker),
                        )
                        .child(item_body),
                );
            }
            list_col
        }
        MdBlockKind::Reply(_) => unreachable!("only top-level fences become cards"),
        MdBlockKind::Table(table) => render_table(table, rctx, seg_ix),
        MdBlockKind::Rule => div().w_full().h(px(1.)).bg(t.c("border-subtle")),
    };
    let gallery = match kind {
        MdBlockKind::Paragraph(rich) | MdBlockKind::Heading { text: rich, .. } => rich.gallery,
        MdBlockKind::Table(table) => table.gallery,
        _ => None,
    };
    if let (Some(images), Some(index)) = (rctx.images, gallery)
        && !extras.galleries[index].pictures.is_empty()
    {
        let pictures = &extras.galleries[index].pictures;
        block.child(
            images
                .gallery(rctx.session_ix, rctx.msg_ix, first_segment, pictures, t, cx)
                .mt(px(6.)),
        )
    } else {
        block
    }
}

#[derive(IntoElement)]
struct CodeFrame {
    key: (usize, usize, usize),
    header: Option<Div>,
    body: Div,
    tools: Div,
    copied: bool,
    theme: Theme,
}

impl gpui::RenderOnce for CodeFrame {
    fn render(self, window: &mut gpui::Window, cx: &mut gpui::App) -> impl IntoElement {
        let t = self.theme;
        let actions = super::motion::Actions::new(
            self.key.0,
            self.key.1,
            self.copied || window.viewport_size().width < px(720.),
            t.reduce_motion,
            window,
            cx,
        );
        let tools = self
            .tools
            .track_focus(&actions.focus)
            .opacity(actions.opacity);
        let frame = if let Some(header) = self.header {
            col()
                .w_full()
                .min_w_0()
                .child(header.child(tools))
                .child(self.body)
        } else {
            self.body.relative().child(
                tools
                    .absolute()
                    .top(px(6.))
                    .right(px(8.))
                    .rounded(px(6.))
                    .bg(t.c("bg-code-block").opacity(0.88)),
            )
        };
        actions.area(frame.into_any_element())
    }
}

fn toolbar_button(
    button: gpui::Stateful<Div>,
    label: &'static str,
    t: Theme,
) -> gpui::Stateful<Div> {
    button
        .role(gpui::Role::Button)
        .aria_label(label)
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.bg(t.c("thread-hover")))
        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
        .size(px(26. * t.ui_scale()))
        .flex_none()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .hover(|s| s.bg(t.c("thread-hover")))
        .active(|s| s.bg(t.c("bg-selected")))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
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
    let is_mermaid = mermaid::is_mermaid_fence(code);
    let is_svg = svg::is_svg_fence(code);
    let source_mode = rctx.mermaid_source.contains(&key);
    let is_copied = rctx.copied == Some(CopiedTarget::CodeBlock(key));
    if is_mermaid && is_incomplete && !source_mode {
        return mermaid::render_mermaid_streaming_placeholder(key, t, cx);
    }
    let mermaid_parsed = (is_mermaid && !is_incomplete)
        .then(|| mermaid::parse_mermaid_cached(code.code.as_ref(), t.zh));
    if let Some((source_hash, Ok(ref diagram))) = mermaid_parsed
        && !source_mode
    {
        return mermaid::render_mermaid_diagram_stage(
            key,
            source_hash,
            diagram.clone(),
            code.code.clone(),
            is_copied,
            rctx,
            cx,
        );
    }
    let runnable_command = reply_commands
        .filter(|_| {
            !is_mermaid
                && !is_svg
                && !is_incomplete
                && !rctx.is_streaming_tail
                && !rctx.unclosed_fence
        })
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
    let (shown_code, hidden_lines, active_spans) =
        if show_folded && let Some((head, hidden, head_spans)) = &code.folded_code {
            (head.clone(), *hidden, head_spans.clone())
        } else {
            (code.code.clone(), 0, code.spans.clone())
        };

    let compact = !is_runnable
        && !is_mermaid
        && !is_svg
        && !is_incomplete
        && code.filename.is_none()
        && code.line_count <= 3
        && !code.code.trim().is_empty();

    // A fold only hides content. Keep the gutter at the width of the full block.
    let digits = (code.start_line + code.line_count - 1).to_string().len();
    let code_size = thread_code_size(t, rctx.settings);
    let gutter_w = (digits as f32 * code_size * 0.6).max(18.) + 14.;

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
                cmd_ctx,
                t,
                cx,
            )
        });
    let reply_footer = reply_commands
        .filter(|ctx| is_runnable && ctx.can_run)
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
    let button = |id: &'static str, label: &'static str| {
        let key = ((node.msg_ix as u64) << 16) | code_ix as u64;
        toolbar_button(test_target(row(), id).id((id, key)), label, t)
    };
    let copy_label = if is_copied {
        t.tr("Copied", "已复制")
    } else {
        t.tr("Copy code", "复制代码")
    };
    let copy_btn = button("code-copy", copy_label)
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            cx.write_to_clipboard(ClipboardItem::new_string(copy_raw.to_string()));
            this.thread.mark_copied(CopiedTarget::CodeBlock(key), cx);
        }))
        .child(super::motion::CopyGlyph {
            copied: is_copied,
            t,
        });

    if is_svg && !source_mode {
        return svg::render(key, &code.code, is_incomplete, copy_btn, rctx, cx);
    }
    if let Some((_, Err(ref err))) = mermaid_parsed
        && !source_mode
    {
        return mermaid::render_mermaid_error_bar(key, &err.to_string(), copy_btn, t, cx);
    }

    let highlights: Vec<(Range<usize>, HighlightStyle)> = active_spans
        .iter()
        .map(|(r, k)| (r.clone(), k.style(t)))
        .collect();
    let wrap_btn = button("code-wrap", t.tr("Wrap lines", "自动换行"))
        .aria_toggled(wrap.into())
        .when(wrap, |d| d.bg(t.c("bg-selected")))
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            if !this.thread.code_wrap.remove(&key) {
                this.thread.code_wrap.insert(key);
            }
            if let Some(session) = this.sessions.get(key.0)
                && key.1 < session.list.item_count()
            {
                session.list.remeasure_items(key.1..key.1 + 1);
            }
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
        None,
        t.c("selection"),
        rctx.selection.clone(),
    );
    let code_text = if compact {
        code_text
    } else {
        code_text.with_line_numbers(
            code.start_line,
            px(code_size),
            crate::settings::themes::syntax_color(t, "gutter", "text-disabled"),
        )
    };

    let body_row = div()
        .id((
            "code-scroll",
            ((node.msg_ix as u64) << 16) | (code_ix as u64),
        ))
        .w_full()
        .min_w_0()
        .flex()
        .items_start()
        .px(px(14.))
        .pt(px(if compact { 10. } else { 2. }))
        .pb(px(if compact { 10. } else { 11. }))
        .font(rctx.settings.code_font())
        .text_size(px(code_size))
        .line_height(px(code_size * 1.7))
        .text_color(crate::settings::themes::syntax_color(
            t,
            "editor",
            "text-primary",
        ))
        .when(!wrap, |d| d.overflow_x_scroll())
        .when(!compact, |d| d.child(div().flex_none().w(px(gutter_w))))
        .child(
            div()
                .map(|d| {
                    if wrap {
                        d.flex_1().min_w_0().whitespace_normal()
                    } else {
                        d.flex_none().whitespace_nowrap()
                    }
                })
                .child(code_text),
        );

    let shell = col()
        .w_full()
        .min_w_0()
        .relative()
        .rounded(px(crate::settings::themes::radius(
            "code-block-radius",
            9.6,
        )))
        .font(rctx.settings.ui_font())
        .bg(t.c("bg-code-block"))
        .border(px(0.5))
        .border_color(t.c("code-block-border"))
        .overflow_hidden();

    let tools = row()
        .flex_none()
        .gap(px(2.))
        .when(!compact && !is_runnable, |d| d.child(wrap_btn))
        .child(copy_btn);
    let header = (!compact).then(|| {
        row()
            .w_full()
            .min_w_0()
            .h(px(32. * t.ui_scale()))
            .pl(px(14.))
            .pr(px(8.))
            .gap(px(8.))
            .bg(t.c("code-block-header-bg"))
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
                    let file_target = file.clone();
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
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, event, window, cx| {
                                    this.show_thread_link_menu(
                                        session_ix, &file, &file, event, window, cx,
                                    );
                                }),
                            )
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
                        .min_w_0()
                        .truncate()
                        .font(rctx.settings.code_font())
                        .text_size(px(12.5))
                        .text_color(t.c("code-block-header-fg"))
                        .child(code.lang.clone()),
                )
            })
            .when_some(
                mermaid_parsed
                    .as_ref()
                    .and_then(|(_, res)| res.as_ref().ok()),
                |d, diag| {
                    d.child(
                        div()
                            .flex_none()
                            .px(px(6.0))
                            .py(px(1.5))
                            .rounded(px(4.0))
                            .bg(t.c("bg-subtle"))
                            .text_size(px(10.5))
                            .text_color(t.c("text-secondary"))
                            .child(mermaid::diagram_kind_label(diag.kind(), t)),
                    )
                },
            )
            .when(is_incomplete, |d| {
                d.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(t.c("attention"))
                        .child(t.tr("Streaming…", "输出中…")),
                )
            })
            .child(div().flex_1())
            .when(
                is_svg || mermaid_parsed.as_ref().is_some_and(|(_, r)| r.is_ok()),
                |d| {
                    d.child(mermaid::render_mermaid_source_switch(
                        key,
                        source_mode,
                        t,
                        cx,
                    ))
                },
            )
            .when(
                is_mermaid
                    && (is_incomplete || mermaid_parsed.as_ref().is_some_and(|(_, r)| r.is_err())),
                |d| {
                    d.child(mermaid::render_mermaid_source_toggle_button(
                        key, true, t, cx,
                    ))
                },
            )
            .when_some(run_btn, |d, btn| d.child(btn))
    });
    let stage_body = body_row.into_any_element();
    let mermaid_error_footer = mermaid_parsed
        .as_ref()
        .and_then(|(_, res)| res.as_ref().err())
        .map(|err| mermaid::render_mermaid_error_banner(&err.to_string(), t));
    let mut frame = col()
        .w_full()
        .min_w_0()
        .child(stage_body)
        .children(mermaid_error_footer)
        .children(reply_footer);

    if !is_runnable && !is_incomplete && code.folded_code.is_some() {
        let fold_label = if show_folded {
            if t.zh {
                format!("再显示 {hidden_lines} 行")
            } else {
                format!("Show {hidden_lines} more lines")
            }
        } else {
            t.tr("Show fewer lines", "收起").to_string()
        };
        frame = frame.child(
            test_target(row(), "code-fold")
                .w_full()
                .justify_center()
                .pt(px(4.))
                .pb(px(10.))
                .when(show_folded, |bar| {
                    bar.mt(px(-28.)).pt(px(16.)).bg(linear_gradient(
                        180.,
                        linear_color_stop(t.c("bg-code-block").opacity(0.), 0.),
                        linear_color_stop(t.c("bg-code-block"), 0.68),
                    ))
                })
                .child(
                    row()
                        .id(("code-fold", ((node.msg_ix as u64) << 16) | (code_ix as u64)))
                        .role(gpui::Role::Button)
                        .aria_label(fold_label.clone())
                        .aria_expanded(!show_folded)
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
                        .h(px(24. * t.ui_scale()))
                        .px(px(11.))
                        .rounded_full()
                        .bg(t.c("bg-app"))
                        .cursor_pointer()
                        .border_1()
                        .border_color(t.c("border-default"))
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-secondary"))
                        .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_code_block_folded(key, cx);
                        }))
                        .child(fold_label),
                ),
        );
    }

    let scope = ((key.0 as u64) << 48) | ((key.1 as u64) << 16) | key.2 as u64;
    div()
        .w_full()
        .min_w_0()
        .child(shell.id(("md-code-frame", scope)).child(CodeFrame {
            key,
            header,
            body: frame,
            tools,
            copied: is_copied,
            theme: t,
        }))
}

#[derive(Clone, Copy)]
struct TableColumn {
    align: TextAlign,
    width_em: f32,
    numeric: bool,
}

fn table_columns(
    alignments: &[Alignment],
    headers: &[RichTextData],
    rows: &[Vec<RichTextData>],
) -> Vec<TableColumn> {
    let count = headers
        .len()
        .max(rows.iter().map(Vec::len).max().unwrap_or(0));
    (0..count)
        .map(|i| {
            let cells = rows
                .iter()
                .filter_map(|row| row.get(i))
                .filter(|cell| !cell.is_empty());
            let align = alignments.get(i).copied().unwrap_or(Alignment::None);
            let mut numeric = None;
            let mut width = headers.get(i).map_or(0., cell_width_em);
            for cell in cells {
                width = width.max(cell_width_em(cell));
                let value = cell.raw_text.trim().trim_end_matches('%');
                numeric =
                    Some(numeric.unwrap_or(true) && value.parse::<f64>().is_ok_and(f64::is_finite));
            }
            let numeric = align == Alignment::None && numeric == Some(true);
            let align = match align {
                Alignment::Center => TextAlign::Center,
                Alignment::Right => TextAlign::Right,
                _ if numeric => TextAlign::Right,
                _ => TextAlign::Left,
            };
            TableColumn {
                align,
                numeric,
                width_em: width.clamp(3., 16.),
            }
        })
        .collect()
}

// Estimate once at parse time. Keep CJK text at full width and cap prose
// columns at the same comfortable measure as the desktop reader.
fn cell_width_em(cell: &RichTextData) -> f32 {
    cell.raw_text
        .chars()
        .map(|ch| match ch {
            ' ' | 'i' | 'l' | '.' | ',' => 0.34,
            '0'..='9' | 'A'..='Z' => 0.66,
            c if c.is_ascii() => 0.58,
            _ => 1.02,
        })
        .sum()
}

fn render_table(table: &TableBlockData, rctx: &MarkdownRenderCtx<'_>, seg_ix: &mut usize) -> Div {
    let t = rctx.theme;
    let id = ("md-table", ((rctx.msg_ix as u64) << 24) | *seg_ix as u64);
    let mut natural_width = 0.;
    let mut minimum_width = 0.;
    let widths: Vec<_> = table
        .columns
        .iter()
        .enumerate()
        .map(|(i, col)| {
            let right = if i + 1 < table.columns.len() { 18. } else { 0. };
            let left = if i > 0 && col.numeric { 16. } else { 0. };
            let width = col.width_em * (t.prose - 1.5) + left + right + 4.;
            let minimum = if col.numeric {
                width
            } else {
                left + right + t.prose * 2.
            };
            natural_width += width;
            minimum_width += minimum;
            (width, minimum, left, right)
        })
        .collect();
    let mut body = col()
        .flex_none()
        .w(px(natural_width))
        .max_w_full()
        .min_w(px(minimum_width))
        .font(rctx.settings.ui_font());
    let rows = std::iter::once(&table.headers).chain(&table.rows);
    for (r, cells) in rows.enumerate() {
        let header = r == 0;
        let mut line = div()
            .flex()
            .min_w_0()
            .w_full()
            .when(header, |d| {
                d.items_end()
                    .border_b_1()
                    .border_color(t.c("border-default"))
            })
            .when(!header, |d| {
                d.items_start()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .when(r < table.rows.len(), |d| {
                        d.border_b(px(0.5)).border_color(t.c("border-subtle"))
                    })
            });
        for (i, col) in table.columns.iter().enumerate() {
            let (width, minimum, left, right) = widths[i];
            let mut cell = div()
                .w(px(width))
                .min_w(px(minimum))
                .pl(px(left))
                .pr(px(right))
                .text_align(col.align)
                .map(|d| {
                    if header {
                        d.pt(px(6.))
                            .pb(px(8.))
                            .text_size(px(t.prose - 2.5))
                            .line_height(px(t.prose + 2.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-tertiary"))
                    } else {
                        d.py(px(9.))
                            .text_size(px(t.prose - 1.5))
                            .line_height(px(t.prose + 6.))
                            .text_color(t.c("text-primary"))
                    }
                });
            if let Some(text) = cells.get(i) {
                let node = SelectableId {
                    msg_ix: rctx.msg_ix,
                    seg_ix: *seg_ix,
                };
                *seg_ix += 1;
                cell = cell.child(text.render(
                    if header { "md-th" } else { "md-td" },
                    node,
                    rctx,
                    None,
                ));
            }
            line = line.child(cell);
        }
        body = body.child(line);
    }
    div()
        .w_full()
        .min_w_0()
        .child(div().id(id).max_w_full().overflow_x_scroll().child(body))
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
    use super::{CachedMarkdown, MdBlockKind, block_gap, heading_style, parse_markdown_slice};

    #[test]
    fn streaming_math_keeps_prose_order_and_code_ranges() {
        let mut doc = CachedMarkdown::default();
        let source = "条件 \\(\\omega=0\\) 处，\n\\[\n2\\omega_c<B\n\\]\n再取 $x_1$ 和 `$y$`。\n\n前$$\\frac{a}{b}$$后";
        for (i, ch) in source.char_indices() {
            doc.sync(&source[..i + ch.len_utf8()]);
        }
        assert_eq!(doc.blocks.len(), 2);
        let MdBlockKind::Paragraph(first) = &doc.blocks[0].kind else {
            panic!("missing prose")
        };
        let math = first
            .math
            .iter()
            .map(|m| (&first.raw_text[m.range.clone()], m.display))
            .collect::<Vec<_>>();
        assert_eq!(
            math,
            [(r"\omega=0", false), (r"2\omega_c<B", true), ("x_1", false)]
        );
        assert_eq!(first.code_pills.len(), 1);
        assert_eq!(&first.raw_text[first.code_pills[0].clone()], "$y$");
        let mut segments = Vec::new();
        doc.collect_segments(0, &mut segments);
        assert_eq!(segments.len(), 2);
        assert!(
            segments[0]
                .raw_text
                .starts_with("条件 \\omega=0 处，\n2\\omega_c<B\n再取 x_1 和 ")
        );
        assert_eq!(segments[1].raw_text.as_ref(), "前\n\\frac{a}{b}\n后");
    }

    #[test]
    fn only_complete_formula_fences_are_typeset() {
        for lang in ["math", "latex", "katex"] {
            let source = format!("~~~{lang}\n\\begin{{aligned}}\na &= b\n\\end{{aligned}}\n");
            let mut doc = CachedMarkdown::default();
            doc.sync(&source);
            assert!(matches!(doc.blocks[0].kind, MdBlockKind::Code(_)));
            doc.sync(&format!("{source}~~~"));
            let MdBlockKind::Paragraph(rich) = &doc.blocks[0].kind else {
                panic!("missing formula")
            };
            assert_eq!(rich.math.len(), 1);
            assert!(rich.math[0].display);
            assert_eq!(
                &rich.raw_text[rich.math[0].range.clone()],
                "\\begin{aligned}\na &= b\n\\end{aligned}"
            );
        }
    }

    #[test]
    fn find_exposes_svg_source_at_its_code_index() {
        let mut doc = CachedMarkdown::default();
        doc.sync("```rs\nlet x = 1;\n```\n\n```svg\n<svg><path id='mainlobe'/></svg>\n```");
        assert_eq!(doc.mermaid_code_indices_matching(&["mainlobe".into()]), [1]);
    }

    #[test]
    fn streaming_preserves_cjk_emphasis_breaks_and_source_offsets() {
        let source = "用**方案（甲）**完成\n*中文 **API** 示例* and *English*  \nDone\n\n## Next\n\n- item\n\nend";
        let mut doc = CachedMarkdown::default();
        for (pos, ch) in source.char_indices() {
            doc.sync(&source[..pos + ch.len_utf8()]);
        }
        let MdBlockKind::Paragraph(text) = &doc.blocks[0].kind else {
            panic!("expected paragraph")
        };
        assert_eq!(
            &*text.raw_text,
            "用方案（甲）完成\n中文 API 示例 and English\nDone"
        );
        let span = |label: &str| {
            text.spans
                .iter()
                .find(|s| &text.raw_text[s.range.clone()] == label)
                .unwrap()
        };
        assert!(span("方案（甲）").bold);
        assert!(span("中文 ").han_emphasis && !span("中文 ").italic);
        assert!(span("API").bold && span("API").han_emphasis);
        assert!(span("English").italic && !span("English").han_emphasis);
        let mut segments = Vec::new();
        doc.collect_segments(7, &mut segments);
        assert_eq!(segments[0].raw_text, text.raw_text);
        assert_eq!(segments[3].raw_text.as_ref(), "end");
        assert_eq!(doc.blocks[1].source_range.start, source.find("##").unwrap());
        assert_eq!(
            doc.blocks[2].source_range.start,
            source.find("- item").unwrap()
        );
    }

    #[test]
    fn adjacent_emphasis_keeps_english_italic_and_han_upright() {
        let blocks = parse_markdown_slice("*English*_中文_", 0);
        let MdBlockKind::Paragraph(text) = &blocks[0].kind else {
            panic!("expected paragraph")
        };
        assert_eq!(text.raw_text.as_ref(), "English中文");
        assert!(text.spans[0].italic && !text.spans[0].han_emphasis);
        assert!(text.spans[1].han_emphasis && !text.spans[1].italic);
    }

    #[test]
    fn heading_and_list_spacing_follows_the_surrounding_prose() {
        let blocks = parse_markdown_slice("## Topic\n\nIntro\n\n- one\n- two\n\nEnd\n\n# Next", 0);
        let gap = |i: usize| {
            let prev = i.checked_sub(1).map(|j| &blocks[j].kind);
            block_gap(prev, &blocks[i].kind, 15.)
        };
        assert_eq!(gap(0), 0.);
        assert!((gap(1) - 8.).abs() < 0.01);
        assert!((gap(2) - 6.).abs() < 0.01);
        assert!((gap(3) - 16.).abs() < 0.01);
        assert!((gap(4) - 24.).abs() < 0.01);
        let h2 = heading_style(2, 20.);
        assert!((h2.size - 22.).abs() < 0.01);
        assert!((h2.line_height - 30.8).abs() < 0.01);
        assert_eq!(heading_style(4, 14.).size, 14.);
    }

    #[test]
    fn table_uses_body_widths_and_respects_explicit_alignment() {
        let blocks = parse_markdown_slice(
            "| Name | Rate | Key |\n| --- | --- | :--- |\n| 项目进展说明 | 12% | 123 |\n| x | 95% | 1 |",
            0,
        );
        let MdBlockKind::Table(table) = &blocks[0].kind else {
            panic!("expected table")
        };
        assert!(table.columns[0].width_em > table.columns[1].width_em);
        assert_eq!(table.columns[1].align, gpui::TextAlign::Right);
        assert_eq!(table.columns[2].align, gpui::TextAlign::Left);
    }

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
        assert_eq!(&rich.raw_text[rich.code_pills[0].clone()], "HTTP 200");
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
