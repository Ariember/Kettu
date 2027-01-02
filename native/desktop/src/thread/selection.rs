use std::{cell::RefCell, ops::Range, rc::Rc, sync::Arc};

use crate::links::autolink::WebHost;
use gpui::{
    App, Bounds, Corners, CursorStyle, Element, ElementId, GlobalElementId, HighlightStyle, Hitbox,
    HitboxBehavior, Hsla, InspectorElementId, LayoutId, Pixels, Point, SharedString, StyledText,
    TransformationMatrix, Window, fill, point, px, size,
};

mod inline;
use inline::InlineText;
pub(super) use inline::{InlineRuns, Layout};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct SelectableId {
    pub msg_ix: usize,
    pub seg_ix: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct TextPoint {
    pub node: SelectableId,
    pub byte_ix: usize,
}

/// Reserved invisible prefix inside `raw_text` where `SelectableText` paints the link icon.
/// `\u{2003}` (EM SPACE, 1em) reserves the icon box, `\u{2060}` (WORD JOINER) glues it to
/// `\u{00A0}` (NO-BREAK SPACE) which supplies the gap and glues to the first link character.
const LINK_ICON_PREFIX: &str = "\u{2003}\u{2060}\u{00A0}";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum LinkIcon {
    #[default]
    None,
    Web,
    LocalWeb,
    Image,
}

impl From<WebHost> for LinkIcon {
    fn from(host: WebHost) -> Self {
        match host {
            WebHost::Local => Self::LocalWeb,
            WebHost::Remote => Self::Web,
        }
    }
}

pub(super) fn link_icon_for_url(url: &str) -> LinkIcon {
    WebHost::parse(url).map_or(LinkIcon::None, LinkIcon::from)
}

pub(super) fn push_link_icon_pad(buf: &mut String, pad_bytes: &mut Vec<usize>) -> Range<usize> {
    let start = buf.len();
    for ch in LINK_ICON_PREFIX.chars() {
        pad_bytes.push(buf.len());
        buf.push(ch);
    }
    start..buf.len()
}

#[derive(Clone)]
pub(super) struct LinkSpan {
    pub range: Range<usize>,
    pub url: SharedString,
    pub icon_range: Option<Range<usize>>,
    pub icon: LinkIcon,
}

#[derive(Clone)]
pub(super) struct PaintedSegment {
    pub node: SelectableId,
    pub bounds: Bounds<Pixels>,
    pub layout: Layout,
    pub raw_text: SharedString,
    pub visible_end: usize,
    pub pad_bytes: Arc<[usize]>,
    pub links: Arc<[LinkSpan]>,
}

#[derive(Clone)]
pub(super) struct SourceSegment {
    pub node: SelectableId,
    pub raw_text: SharedString,
    pub pad_bytes: Arc<[usize]>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct AnchorSpan {
    pub left: Pixels,
    pub right: Pixels,
    pub top: Pixels,
    pub bottom: Pixels,
}

#[derive(Clone, Debug)]
pub(super) struct FindMarks {
    pub words: Arc<[String]>,
    pub active_msg_ix: Option<usize>,
    pub active_occurrence: usize,
    pub match_color: Hsla,
    pub active_color: Hsla,
}

#[derive(Default)]
pub(super) struct SelectionState {
    pub anchor: Option<TextPoint>,
    pub head: Option<TextPoint>,
    pub dragging: bool,
    pub pointer: Point<Pixels>,
    pub pointer_moved: bool,
    pub viewport_bounds: Bounds<Pixels>,
    pub painted: Vec<PaintedSegment>,
    pub down_point: Option<Point<Pixels>>,
    pub hovered_link: Option<(SelectableId, usize)>,
    pub quoted_mark: Option<(TextPoint, TextPoint)>,
    pub find_marks: Option<FindMarks>,
}

impl SelectionState {
    pub fn begin_frame(&mut self) {
        self.painted.clear();
    }

    // The whole prompt lays out at its natural height. Only visible lines
    // may receive clicks or participate in drag selection below the fold.
    pub fn clip_prompt(&mut self, msg_ix: usize, bottom: Pixels) {
        self.painted.retain_mut(|segment| {
            if segment.node.msg_ix != msg_ix || segment.bounds.bottom() <= bottom {
                return true;
            }
            if segment.bounds.top() >= bottom {
                return false;
            }
            segment.bounds.size.height = bottom - segment.bounds.top();
            let last_row = point(
                segment.bounds.right() + px(1.),
                bottom - segment.layout.line_height() * 0.5,
            );
            segment.visible_end = byte_at_layout(
                &segment.layout,
                &segment.raw_text[..segment.visible_end],
                last_row,
            );
            true
        });
    }

    pub fn clear(&mut self) {
        self.anchor = None;
        self.head = None;
        self.dragging = false;
        self.down_point = None;
    }

    pub fn shift_from(&mut self, from: usize, delta: usize) {
        if delta == 0 {
            return;
        }
        if let Some(a) = &mut self.anchor
            && a.node.msg_ix >= from
        {
            a.node.msg_ix += delta;
        }
        if let Some(h) = &mut self.head
            && h.node.msg_ix >= from
        {
            h.node.msg_ix += delta;
        }
        if let Some((node, _)) = &mut self.hovered_link
            && node.msg_ix >= from
        {
            node.msg_ix += delta;
        }
        if let Some((start, end)) = &mut self.quoted_mark {
            if start.node.msg_ix >= from {
                start.node.msg_ix += delta;
            }
            if end.node.msg_ix >= from {
                end.node.msg_ix += delta;
            }
        }
        for seg in &mut self.painted {
            if seg.node.msg_ix >= from {
                seg.node.msg_ix += delta;
            }
        }
        if let Some(marks) = &mut self.find_marks
            && let Some(active) = &mut marks.active_msg_ix
            && *active >= from
        {
            *active += delta;
        }
    }

    pub fn clamp_len(&mut self, msg_count: usize) {
        let out_of_bounds = self.anchor.is_some_and(|p| p.node.msg_ix >= msg_count)
            || self.head.is_some_and(|p| p.node.msg_ix >= msg_count);
        if msg_count == 0 || out_of_bounds {
            self.clear();
        }
        if self
            .hovered_link
            .is_some_and(|(node, _)| node.msg_ix >= msg_count)
        {
            self.hovered_link = None;
        }
        if self
            .quoted_mark
            .is_some_and(|(s, e)| s.node.msg_ix >= msg_count || e.node.msg_ix >= msg_count)
        {
            self.quoted_mark = None;
        }
        if let Some(marks) = &mut self.find_marks
            && marks.active_msg_ix.is_some_and(|ix| ix >= msg_count)
        {
            marks.active_msg_ix = None;
        }
    }

    /// Computes vertical screen bounds `(top, bottom)` of the `occurrence`-th match
    /// inside `msg_ix` across painted segments so the thread scroller can bring the
    /// exact matching line into view.
    pub fn find_occurrence_vertical_bounds(
        &self,
        msg_ix: usize,
        occurrence: usize,
        words: &[String],
    ) -> Option<(Pixels, Pixels)> {
        if words.is_empty() {
            return None;
        }
        let mut segments: Vec<&PaintedSegment> = self
            .painted
            .iter()
            .filter(|seg| seg.node.msg_ix == msg_ix)
            .collect();
        if segments.is_empty() {
            return None;
        }
        segments.sort_by_key(|seg| seg.node.seg_ix);

        let mut running = 0usize;
        let mut last_hit: Option<(&PaintedSegment, Range<usize>)> = None;
        for seg in segments {
            let ranges = super::find::find_match_ranges(&seg.raw_text, words, &seg.pad_bytes, 512);
            for range in ranges {
                if running == occurrence {
                    let top = seg
                        .layout
                        .position_for_index(range.start)
                        .map_or(seg.bounds.top(), |p| p.y);
                    let line_h = seg.layout.height_at(top).max(px(16.0));
                    return Some((top, top + line_h));
                }
                last_hit = Some((seg, range));
                running += 1;
            }
        }
        let (seg, range) = last_hit?;
        let top = seg
            .layout
            .position_for_index(range.start)
            .map_or(seg.bounds.top(), |p| p.y);
        let line_h = seg.layout.height_at(top).max(px(16.0));
        Some((top, top + line_h))
    }

    pub fn update_hovered_link(&mut self, pos: Point<Pixels>) -> bool {
        let next = if self.dragging {
            None
        } else {
            self.link_at(pos).map(|(seg, ix)| (seg.node, ix))
        };
        if self.hovered_link != next {
            self.hovered_link = next;
            true
        } else {
            false
        }
    }

    pub fn ordered_range(&self) -> Option<(TextPoint, TextPoint)> {
        let a = self.anchor?;
        let b = self.head?;
        if a == b {
            return None;
        }
        if a <= b { Some((a, b)) } else { Some((b, a)) }
    }

    pub fn has_selection(&self) -> bool {
        self.ordered_range().is_some()
    }

    pub fn range_for_node(&self, node: SelectableId, text_len: usize) -> Option<Range<usize>> {
        let (start, end) = self.ordered_range()?;
        range_within_bounds(start, end, node, text_len)
    }

    pub fn quoted_range_for_node(
        &self,
        node: SelectableId,
        text_len: usize,
    ) -> Option<Range<usize>> {
        let (start, end) = self.quoted_mark?;
        range_within_bounds(start, end, node, text_len)
    }

    fn link_at(&self, pos: Point<Pixels>) -> Option<(&PaintedSegment, usize)> {
        self.painted.iter().rev().find_map(|seg| {
            if !seg.bounds.contains(&pos) || seg.links.is_empty() {
                return None;
            }
            let ix = seg.layout.index_for_position(pos).ok()?;
            let index = seg.links.iter().position(|link| link.range.contains(&ix))?;
            Some((seg, index))
        })
    }

    pub fn hit_link_at(&self, pos: Point<Pixels>) -> Option<SharedString> {
        let (seg, ix) = self.link_at(pos)?;
        Some(seg.links[ix].url.clone())
    }

    pub fn link_with_label(&self, pos: Point<Pixels>) -> Option<(SharedString, String)> {
        let (seg, ix) = self.link_at(pos)?;
        let link = &seg.links[ix];
        let mut label = String::new();
        append_stripped(
            &mut label,
            &seg.raw_text,
            link.range.clone(),
            &seg.pad_bytes,
        );
        Some((link.url.clone(), label))
    }

    pub fn hit_point(&self, pos: Point<Pixels>, snap_nearest: bool) -> Option<TextPoint> {
        for seg in self.painted.iter().rev() {
            if seg.bounds.contains(&pos) {
                let ix = byte_at_layout(&seg.layout, &seg.raw_text[..seg.visible_end], pos);
                return Some(TextPoint {
                    node: seg.node,
                    byte_ix: ix,
                });
            }
        }
        if !snap_nearest || self.painted.is_empty() {
            return None;
        }

        let mut best: Option<(&PaintedSegment, f32)> = None;
        for seg in &self.painted {
            let dy = if pos.y < seg.bounds.top() {
                f32::from(seg.bounds.top() - pos.y)
            } else if pos.y > seg.bounds.bottom() {
                f32::from(pos.y - seg.bounds.bottom())
            } else {
                0.0
            };
            let dx = if pos.x < seg.bounds.left() {
                f32::from(seg.bounds.left() - pos.x)
            } else if pos.x > seg.bounds.right() {
                f32::from(pos.x - seg.bounds.right())
            } else {
                0.0
            };
            let score = dy * 4.0 + dx * 0.25;
            if best.is_none_or(|(_, b)| score < b) {
                best = Some((seg, score));
            }
        }

        let (seg, _) = best?;
        let ix = if pos.y < seg.bounds.top() {
            0
        } else if pos.y > seg.bounds.bottom() {
            seg.visible_end
        } else {
            byte_at_layout(&seg.layout, &seg.raw_text[..seg.visible_end], pos)
        };
        Some(TextPoint {
            node: seg.node,
            byte_ix: ix,
        })
    }

    pub fn select_word_at(&mut self, pt: TextPoint) {
        let Some(seg) = self.painted.iter().find(|s| s.node == pt.node) else {
            self.anchor = Some(pt);
            self.head = Some(pt);
            return;
        };
        let (from, to) = word_bounds(&seg.raw_text[..seg.visible_end], pt.byte_ix, &seg.pad_bytes);
        self.anchor = Some(TextPoint {
            node: pt.node,
            byte_ix: from,
        });
        self.head = Some(TextPoint {
            node: pt.node,
            byte_ix: to,
        });
    }

    pub fn select_segment_at(&mut self, pt: TextPoint) {
        let len = self
            .painted
            .iter()
            .find(|s| s.node == pt.node)
            .map_or(pt.byte_ix, |s| s.visible_end);
        self.anchor = Some(TextPoint {
            node: pt.node,
            byte_ix: 0,
        });
        self.head = Some(TextPoint {
            node: pt.node,
            byte_ix: len,
        });
    }

    pub fn pill_anchor_span(&self) -> Option<AnchorSpan> {
        if self.dragging {
            return None;
        }
        let (start, end) = self.ordered_range()?;
        let vp = self.viewport_bounds;
        let has_vp = vp.size.width > px(1.0) && vp.size.height > px(1.0);
        let span_visible =
            |span: AnchorSpan| !has_vp || (span.bottom > vp.top() && span.top < vp.bottom());

        let first_line_span = |seg: &PaintedSegment, from_ix: usize, to_ix: usize| -> AnchorSpan {
            let seg_left = seg.bounds.left();
            let seg_right = seg.bounds.right().max(seg_left);
            let from = clamp_char_boundary(&seg.raw_text, from_ix);
            let to = clamp_char_boundary(&seg.raw_text, to_ix);
            let start_pt = seg
                .layout
                .position_for_index(from)
                .unwrap_or(seg.bounds.origin);
            let line_h = seg.layout.height_at(start_pt.y).max(px(18.0));
            let end_pt = seg
                .layout
                .position_for_index(to)
                .unwrap_or_else(|| point(seg_right, start_pt.y));
            let same_line = (end_pt.y - start_pt.y).abs() < line_h * 0.5;
            let left = if same_line {
                start_pt.x.min(end_pt.x).clamp(seg_left, seg_right)
            } else {
                start_pt.x.clamp(seg_left, seg_right)
            };
            let right = if same_line {
                start_pt.x.max(end_pt.x).clamp(left, seg_right)
            } else {
                seg_right
            };
            AnchorSpan {
                left,
                right,
                top: start_pt.y,
                bottom: start_pt.y + line_h,
            }
        };

        for seg in &self.painted {
            if seg.node == start.node {
                let to_ix = if end.node == start.node {
                    end.byte_ix
                } else {
                    seg.raw_text.len()
                };
                let span = first_line_span(seg, start.byte_ix, to_ix);
                if span_visible(span) {
                    return Some(span);
                }
            }
        }
        for seg in self.painted.iter().rev() {
            if seg.node == end.node {
                let from_ix = if start.node == end.node {
                    start.byte_ix
                } else {
                    0
                };
                let span = first_line_span(seg, from_ix, end.byte_ix);
                if span_visible(span) {
                    return Some(span);
                }
            }
        }
        for seg in &self.painted {
            if seg.node >= start.node && seg.node <= end.node {
                let seg_left = seg.bounds.left();
                let seg_right = seg.bounds.right().max(seg_left);
                if !has_vp {
                    let seg_top = seg.bounds.top();
                    let seg_bottom = seg.bounds.bottom().max(seg_top);
                    let line_h = (seg_bottom - seg_top).min(px(22.0));
                    return Some(AnchorSpan {
                        left: seg_left,
                        right: seg_right,
                        top: seg_top,
                        bottom: seg_top + line_h,
                    });
                }
                if seg.bounds.bottom() > vp.top() && seg.bounds.top() < vp.bottom() {
                    let min_top = (vp.top() + px(8.0)).min(vp.bottom());
                    let max_top = (vp.bottom() - px(8.0)).max(min_top);
                    let top = seg.bounds.top().clamp(min_top, max_top);
                    let visible_bottom = seg.bounds.bottom().min(vp.bottom()).max(top);
                    let line_h = (visible_bottom - top).min(px(22.0));
                    return Some(AnchorSpan {
                        left: seg_left,
                        right: seg_right,
                        top,
                        bottom: top + line_h,
                    });
                }
            }
        }
        None
    }

    pub fn extract_selected_text(&self, catalog: &[SourceSegment]) -> String {
        let Some((start, end)) = self.ordered_range() else {
            return String::new();
        };

        let mut out = String::new();
        let mut prev_msg: Option<usize> = None;

        for seg in catalog {
            if seg.node < start.node || seg.node > end.node {
                continue;
            }
            let text = seg.raw_text.as_ref();
            let from = if seg.node == start.node {
                clamp_char_boundary(text, start.byte_ix)
            } else {
                0
            };
            let to = if seg.node == end.node {
                clamp_char_boundary(text, end.byte_ix)
            } else {
                text.len()
            };
            if from >= to {
                continue;
            }

            if !out.is_empty() {
                if prev_msg.is_some_and(|m| m != seg.node.msg_ix) {
                    out.push_str("\n\n");
                } else {
                    out.push('\n');
                }
            }
            prev_msg = Some(seg.node.msg_ix);
            append_stripped(&mut out, text, from..to, &seg.pad_bytes);
        }

        if out.is_empty() {
            let mut prev_painted_msg: Option<usize> = None;
            for seg in &self.painted {
                if seg.node < start.node || seg.node > end.node {
                    continue;
                }
                let text = seg.raw_text.as_ref();
                let from = if seg.node == start.node {
                    clamp_char_boundary(text, start.byte_ix)
                } else {
                    0
                };
                let to = if seg.node == end.node {
                    clamp_char_boundary(text, end.byte_ix)
                } else {
                    text.len()
                };
                if from >= to {
                    continue;
                }
                if !out.is_empty() {
                    if prev_painted_msg.is_some_and(|m| m != seg.node.msg_ix) {
                        out.push_str("\n\n");
                    } else {
                        out.push('\n');
                    }
                }
                prev_painted_msg = Some(seg.node.msg_ix);
                append_stripped(&mut out, text, from..to, &seg.pad_bytes);
            }
        }

        out
    }
}

fn range_within_bounds(
    start: TextPoint,
    end: TextPoint,
    node: SelectableId,
    text_len: usize,
) -> Option<Range<usize>> {
    if node < start.node || node > end.node {
        return None;
    }
    let from = if node == start.node {
        start.byte_ix.min(text_len)
    } else {
        0
    };
    let to = if node == end.node {
        end.byte_ix.min(text_len)
    } else {
        text_len
    };
    (from < to).then_some(from..to)
}

fn byte_at_layout(layout: &Layout, text: &str, pos: Point<Pixels>) -> usize {
    let raw = match layout.index_for_position(pos) {
        Ok(ix) | Err(ix) => ix,
    };
    clamp_char_boundary(text, raw)
}

pub(super) fn clamp_char_boundary(text: &str, mut ix: usize) -> usize {
    ix = ix.min(text.len());
    while ix > 0 && !text.is_char_boundary(ix) {
        ix -= 1;
    }
    ix
}

fn append_stripped(out: &mut String, text: &str, range: Range<usize>, pad_bytes: &[usize]) {
    if pad_bytes.is_empty() {
        out.push_str(&text[range]);
        return;
    }
    for (rel, ch) in text[range.clone()].char_indices() {
        let abs = range.start + rel;
        if pad_bytes.binary_search(&abs).is_err() {
            out.push(ch);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Space,
    Word,
    Cjk,
    Punct,
}

fn classify_char(ch: char) -> CharClass {
    if ch.is_whitespace() || ch == '\u{202F}' {
        CharClass::Space
    } else if is_cjk(ch) {
        CharClass::Cjk
    } else if ch.is_alphanumeric() || ch == '_' || ch == '-' {
        CharClass::Word
    } else {
        CharClass::Punct
    }
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3040..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2EBFF
    )
}

pub(super) fn word_bounds(text: &str, byte_ix: usize, pad_bytes: &[usize]) -> (usize, usize) {
    if text.is_empty() {
        return (0, 0);
    }
    let mut chars: Vec<(usize, usize, char)> = Vec::new();
    for (ix, ch) in text.char_indices() {
        if pad_bytes.binary_search(&ix).is_ok() {
            continue;
        }
        chars.push((ix, ix + ch.len_utf8(), ch));
    }
    if chars.is_empty() {
        return (0, text.len());
    }
    let target_pos = chars
        .iter()
        .position(|(start, end, _)| byte_ix >= *start && byte_ix < *end)
        .unwrap_or_else(|| {
            if byte_ix >= text.len() {
                chars.len() - 1
            } else {
                0
            }
        });
    let cls = classify_char(chars[target_pos].2);
    let mut lo = target_pos;
    while lo > 0 && classify_char(chars[lo - 1].2) == cls {
        lo -= 1;
    }
    let mut hi = target_pos;
    while hi + 1 < chars.len() && classify_char(chars[hi + 1].2) == cls {
        hi += 1;
    }
    (chars[lo].0, chars[hi].1)
}

enum TextBody {
    Plain(StyledText),
    Inline(InlineText),
}

struct CodeGutter {
    first: usize,
    size: Pixels,
    color: Hsla,
}

impl CodeGutter {
    // Only logical lines get a number. Use the shaped wraps of the source so
    // toggling wrap never detaches a label from its line or changes selection.
    fn paint(&self, layout: &gpui::TextLayout, window: &mut Window, cx: &mut App) {
        let bounds = layout.bounds();
        let visible = window.content_mask().bounds;
        let right = bounds.left() - px(14.);
        if right <= visible.left() || bounds.bottom() <= visible.top() {
            return;
        }
        let height = layout.line_height();
        let mut top = bounds.top();
        for (offset, line) in layout.line_layouts().iter().enumerate() {
            if top >= visible.bottom() {
                break;
            }
            if top + height > visible.top() {
                let text = (self.first + offset).to_string();
                let mut run = window.text_style().to_run(text.len());
                run.color = self.color;
                let label = window
                    .text_system()
                    .shape_line(text.into(), self.size, &[run], None);
                let origin = point(right - label.width, top);
                if let Err(err) =
                    label.paint(origin, height, gpui::TextAlign::Left, None, window, cx)
                {
                    eprintln!("Failed to paint code line number: {err}");
                }
            }
            top += line.size(height).height;
        }
    }
}

pub(super) struct SelectableText {
    id: ElementId,
    node: SelectableId,
    raw_text: SharedString,
    body: TextBody,
    pad_bytes: Arc<[usize]>,
    links: Arc<[LinkSpan]>,
    link_line_color: Hsla,
    link_hover_line_color: Hsla,
    link_icon_color: Hsla,
    link_local_icon_color: Hsla,
    image_link_color: Hsla,
    gutter: Option<CodeGutter>,
    clip_height: Option<Pixels>,
    selection_color: Hsla,
    selection: Rc<RefCell<SelectionState>>,
}

impl SelectableText {
    pub fn new(
        id: impl Into<ElementId>,
        node: SelectableId,
        raw_text: SharedString,
        highlights: Vec<(Range<usize>, HighlightStyle)>,
        runs: Option<InlineRuns>,
        selection_color: Hsla,
        selection: Rc<RefCell<SelectionState>>,
    ) -> Self {
        let body = if let Some(runs) = runs {
            TextBody::Inline(InlineText::new(raw_text.clone(), highlights, runs))
        } else {
            let mut text = StyledText::new(raw_text.clone());
            if !highlights.is_empty() {
                text = text.with_highlights(highlights);
            }
            TextBody::Plain(text)
        };
        Self {
            id: id.into(),
            node,
            raw_text,
            body,
            pad_bytes: Arc::from([]),
            links: Arc::from([]),
            link_line_color: gpui::transparent_black(),
            link_hover_line_color: gpui::transparent_black(),
            link_icon_color: gpui::transparent_black(),
            link_local_icon_color: gpui::transparent_black(),
            image_link_color: gpui::transparent_black(),
            gutter: None,
            clip_height: None,
            selection_color,
            selection,
        }
    }

    pub fn with_clip_height(mut self, height: Pixels) -> Self {
        self.clip_height = Some(height);
        self
    }

    pub fn with_line_numbers(mut self, first: usize, size: Pixels, color: Hsla) -> Self {
        self.gutter = Some(CodeGutter { first, size, color });
        self
    }

    pub fn with_image_link_color(mut self, color: Hsla) -> Self {
        self.image_link_color = color;
        self
    }

    pub fn with_inline_meta(
        mut self,
        pad_bytes: Arc<[usize]>,
        links: Arc<[LinkSpan]>,
        link_line_color: Hsla,
        link_hover_line_color: Hsla,
        link_icon_color: Hsla,
        link_local_icon_color: Hsla,
    ) -> Self {
        self.pad_bytes = pad_bytes;
        self.links = links;
        self.link_line_color = link_line_color;
        self.link_hover_line_color = link_hover_line_color;
        self.link_icon_color = link_icon_color;
        self.link_local_icon_color = link_local_icon_color;
        self
    }
}

impl Element for SelectableText {
    type RequestLayoutState = ();
    type PrepaintState = (Hitbox, Layout);

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        match &mut self.body {
            TextBody::Plain(text) => text.request_layout(id, inspector_id, window, cx),
            TextBody::Inline(text) => (
                text.request_layout(id.expect("selectable text has an id"), window),
                (),
            ),
        }
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let layout = match &mut self.body {
            TextBody::Plain(text) => {
                text.prepaint(id, inspector_id, bounds, state, window, cx);
                Layout::Plain(text.layout().clone())
            }
            TextBody::Inline(text) => text.layout(bounds, window),
        };
        // A folded quote lays out its entire text. Hidden lines must not
        // intercept selection or links on subsequent segments of the bubble.
        let mut bounds = bounds;
        let visible_end = if let Some(height) = self.clip_height
            && bounds.size.height > height
        {
            bounds.size.height = height;
            // Probe the right edge of the last visible row. Both hard breaks
            // and soft wraps use the shaped layout's UTF-8 byte offsets.
            let last_row = point(
                bounds.right() + px(1.),
                bounds.bottom() - layout.line_height() * 0.5,
            );
            byte_at_layout(&layout, &self.raw_text, last_row)
        } else {
            self.raw_text.len()
        };
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        self.selection.borrow_mut().painted.push(PaintedSegment {
            node: self.node,
            bounds,
            layout: layout.clone(),
            raw_text: self.raw_text.clone(),
            visible_end,
            pad_bytes: self.pad_bytes.clone(),
            links: self.links.clone(),
        });
        (hitbox, layout)
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _state: &mut Self::RequestLayoutState,
        (hitbox, layout): &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (sel_range, quoted_range, hovered_link_ix, find_spans) = {
            let sel = self.selection.borrow();
            let range = sel.range_for_node(self.node, self.raw_text.len());
            let quoted = if range.is_none() {
                sel.quoted_range_for_node(self.node, self.raw_text.len())
            } else {
                None
            };
            let hovered_ix =
                if !sel.dragging && bounds.contains(&sel.pointer) && !self.links.is_empty() {
                    layout
                        .index_for_position(sel.pointer)
                        .ok()
                        .and_then(|ix| self.links.iter().position(|l| l.range.contains(&ix)))
                } else {
                    None
                };
            let find_spans = sel.find_marks.as_ref().and_then(|marks| {
                let ranges = super::find::find_match_ranges(
                    &self.raw_text,
                    &marks.words,
                    &self.pad_bytes,
                    512,
                );
                if ranges.is_empty() {
                    return None;
                }
                let active_local = if marks.active_msg_ix == Some(self.node.msg_ix) {
                    let mut prior = 0usize;
                    let mut later = 0usize;
                    for seg in &sel.painted {
                        if seg.node.msg_ix != self.node.msg_ix
                            || seg.node.seg_ix == self.node.seg_ix
                        {
                            continue;
                        }
                        let cnt = super::find::find_match_ranges(
                            &seg.raw_text,
                            &marks.words,
                            &seg.pad_bytes,
                            512,
                        )
                        .len();
                        if seg.node.seg_ix < self.node.seg_ix {
                            prior += cnt;
                        } else {
                            later += cnt;
                        }
                    }
                    let total_in_msg = prior + ranges.len() + later;
                    let clamped_occ = marks.active_occurrence.min(total_in_msg.saturating_sub(1));
                    clamped_occ
                        .checked_sub(prior)
                        .filter(|&ix| ix < ranges.len())
                } else {
                    None
                };
                Some((ranges, active_local, marks.match_color, marks.active_color))
            });
            (range, quoted, hovered_ix, find_spans)
        };

        window.set_cursor_style(
            if hovered_link_ix.is_some() {
                CursorStyle::PointingHand
            } else {
                CursorStyle::IBeam
            },
            hitbox,
        );

        layout.paint_background(window, cx);

        for (link_ix, link) in self.links.iter().enumerate() {
            let line_color = if hovered_link_ix == Some(link_ix) {
                self.link_hover_line_color
            } else {
                self.link_line_color
            };
            paint_underline_quads(
                layout,
                &self.raw_text,
                bounds,
                link.range.clone(),
                line_color,
                window,
            );
        }

        if let Some((ranges, active_local, match_color, active_color)) = find_spans {
            for (idx, range) in ranges.into_iter().enumerate() {
                let is_active = active_local == Some(idx);
                paint_span_quads(
                    layout,
                    &self.raw_text,
                    bounds,
                    range,
                    SpanPaint {
                        color: if is_active { active_color } else { match_color },
                        radius: px(2.5),
                        inset_y: px(0.5),
                    },
                    window,
                );
            }
        }

        if let Some(range) = quoted_range {
            paint_span_quads(
                layout,
                &self.raw_text,
                bounds,
                range,
                SpanPaint {
                    color: self.selection_color,
                    radius: px(2.5),
                    inset_y: px(0.5),
                },
                window,
            );
        }

        if let Some(range) = sel_range {
            paint_span_quads(
                layout,
                &self.raw_text,
                bounds,
                range,
                SpanPaint {
                    color: self.selection_color,
                    radius: px(2.5),
                    inset_y: px(0.5),
                },
                window,
            );
        }

        layout.paint_foreground(window, cx);
        if let Some(gutter) = &self.gutter
            && let Layout::Plain(layout) = layout
        {
            gutter.paint(layout, window, cx);
        }

        for (link_ix, link) in self.links.iter().enumerate() {
            if let Some(icon_range) = &link.icon_range {
                let glyph_color = if hovered_link_ix == Some(link_ix) {
                    self.link_hover_line_color
                } else if link.icon == LinkIcon::Image {
                    self.image_link_color
                } else {
                    self.link_icon_color
                };
                paint_link_icon(
                    layout,
                    &self.raw_text,
                    bounds,
                    icon_range.clone(),
                    link.icon,
                    glyph_color,
                    self.link_local_icon_color,
                    window,
                    cx,
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_link_icon(
    layout: &Layout,
    text: &str,
    bounds: Bounds<Pixels>,
    icon_range: Range<usize>,
    kind: LinkIcon,
    color: Hsla,
    local_color: Hsla,
    window: &mut Window,
    cx: &App,
) {
    if kind == LinkIcon::None {
        return;
    }
    let start = clamp_char_boundary(text, icon_range.start);
    let end = clamp_char_boundary(text, icon_range.end);
    if start >= end {
        return;
    }
    let Some(start_pos) = layout.position_for_index(start) else {
        return;
    };
    let line_h = layout.height_at(start_pos.y);
    if line_h <= px(0.0) {
        return;
    }
    let end_pos = layout
        .position_for_index(end)
        .unwrap_or_else(|| point(bounds.right(), start_pos.y));
    let same_line = (end_pos.y - start_pos.y).abs() < line_h * 0.5;
    let slot_w = if same_line {
        (end_pos.x - start_pos.x).max(px(0.0))
    } else {
        line_h
    };
    if slot_w < px(8.0) {
        return;
    }
    match kind {
        LinkIcon::None => {}
        LinkIcon::Web | LinkIcon::Image => {
            let glyph = if kind == LinkIcon::Image {
                "Image01Icon"
            } else {
                "Globe02Icon"
            };
            let icon_size = (line_h * 0.64).clamp(px(11.5), px(14.5)).min(slot_w);
            let top = start_pos.y + (line_h - icon_size) * 0.5;
            let rect = Bounds::new(point(start_pos.x, top), size(icon_size, icon_size));
            let _ = window.paint_svg(
                rect,
                SharedString::from(glyph),
                None,
                TransformationMatrix::unit(),
                color,
                cx,
            );
        }
        LinkIcon::LocalWeb => {
            let tile_size = (line_h * 0.72).clamp(px(12.5), px(16.0)).min(slot_w);
            let tile_top = start_pos.y + (line_h - tile_size) * 0.5;
            let tile_rect = Bounds::new(point(start_pos.x, tile_top), size(tile_size, tile_size));
            window.paint_quad(
                fill(tile_rect, local_color.opacity(0.14)).corner_radii(Corners::all(px(4.0))),
            );
            let icon_size = (tile_size * 0.72).max(px(9.0));
            let inset = (tile_size - icon_size) * 0.5;
            let icon_rect = Bounds::new(
                point(start_pos.x + inset, tile_top + inset),
                size(icon_size, icon_size),
            );
            let _ = window.paint_svg(
                icon_rect,
                SharedString::from("Globe02Icon"),
                None,
                TransformationMatrix::unit(),
                local_color,
                cx,
            );
        }
    }
}

struct SpanPaint {
    color: Hsla,
    radius: Pixels,
    inset_y: Pixels,
}

fn paint_span_quads(
    layout: &Layout,
    text: &str,
    bounds: Bounds<Pixels>,
    range: Range<usize>,
    SpanPaint {
        color,
        radius,
        inset_y,
    }: SpanPaint,
    window: &mut Window,
) {
    let start = clamp_char_boundary(text, range.start);
    let end = clamp_char_boundary(text, range.end);
    if start >= end {
        return;
    }

    let Some(start_pos) = layout.position_for_index(start) else {
        return;
    };
    let line_h = layout.height_at(start_pos.y);
    if line_h <= px(0.0) {
        return;
    }
    let end_pos = layout
        .position_for_index(end)
        .unwrap_or_else(|| point(bounds.right(), start_pos.y));

    let same_line = (end_pos.y - start_pos.y).abs() < line_h * 0.5;
    if same_line {
        let left = start_pos.x.min(end_pos.x).max(bounds.left());
        let right = start_pos.x.max(end_pos.x).min(bounds.right());
        let w = (right - left).max(px(3.0));
        let top = start_pos.y + inset_y;
        let h = (line_h - inset_y * 2.0).max(px(2.0));
        let rect = Bounds::new(point(left, top), size(w, h));
        window.paint_quad(fill(rect, color).corner_radii(Corners::all(radius)));
        return;
    }

    // First wrapped/multi-line row
    let first_w = (bounds.right() - start_pos.x).max(px(3.0));
    let h = (line_h - inset_y * 2.0).max(px(2.0));
    if first_w > px(0.0) {
        let rect = Bounds::new(point(start_pos.x, start_pos.y + inset_y), size(first_w, h));
        window.paint_quad(fill(rect, color).corner_radii(Corners::all(radius)));
    }

    // Middle full-width rows
    let mut y = start_pos.y + line_h;
    while y + layout.line_height() * 0.5 < end_pos.y {
        let line_h = layout.height_at(y);
        let h = (line_h - inset_y * 2.0).max(px(2.0));
        let full_w = bounds.size.width.max(px(3.0));
        let rect = Bounds::new(point(bounds.left(), y + inset_y), size(full_w, h));
        window.paint_quad(fill(rect, color).corner_radii(Corners::all(px(1.5))));
        y += line_h;
    }

    // Last partial row
    let last_w = (end_pos.x - bounds.left()).max(px(0.0));
    if last_w > px(1.0) {
        let h = (layout.height_at(end_pos.y) - inset_y * 2.0).max(px(2.0));
        let rect = Bounds::new(point(bounds.left(), end_pos.y + inset_y), size(last_w, h));
        window.paint_quad(fill(rect, color).corner_radii(Corners::all(radius)));
    }
}

fn paint_underline_quads(
    layout: &Layout,
    text: &str,
    bounds: Bounds<Pixels>,
    range: Range<usize>,
    color: Hsla,
    window: &mut Window,
) {
    let start = clamp_char_boundary(text, range.start);
    let end = clamp_char_boundary(text, range.end);
    if start >= end {
        return;
    }

    let Some(start_pos) = layout.position_for_index(start) else {
        return;
    };
    let line_h = layout.height_at(start_pos.y);
    if line_h <= px(0.0) {
        return;
    }
    let end_pos = layout
        .position_for_index(end)
        .unwrap_or_else(|| point(bounds.right(), start_pos.y));

    let thickness = px(1.0);
    let offset_y = (line_h - px(2.5)).max(px(1.0));
    let same_line = (end_pos.y - start_pos.y).abs() < line_h * 0.5;
    if same_line {
        let left = start_pos.x.min(end_pos.x).max(bounds.left());
        let right = start_pos.x.max(end_pos.x).min(bounds.right());
        let w = (right - left).max(px(2.0));
        let rect = Bounds::new(point(left, start_pos.y + offset_y), size(w, thickness));
        window.paint_quad(fill(rect, color));
        return;
    }

    let first_w = (bounds.right() - start_pos.x).max(px(0.0));
    if first_w > px(1.0) {
        let rect = Bounds::new(
            point(start_pos.x, start_pos.y + offset_y),
            size(first_w, thickness),
        );
        window.paint_quad(fill(rect, color));
    }

    let mut y = start_pos.y + line_h;
    while y + layout.line_height() * 0.5 < end_pos.y {
        let line_h = layout.height_at(y);
        let offset_y = (line_h - px(2.5)).max(px(1.0));
        let full_w = bounds.size.width.max(px(2.0));
        let rect = Bounds::new(point(bounds.left(), y + offset_y), size(full_w, thickness));
        window.paint_quad(fill(rect, color));
        y += line_h;
    }

    let last_w = (end_pos.x - bounds.left()).max(px(0.0));
    if last_w > px(1.0) {
        let offset_y = (layout.height_at(end_pos.y) - px(2.5)).max(px(1.0));
        let rect = Bounds::new(
            point(bounds.left(), end_pos.y + offset_y),
            size(last_w, thickness),
        );
        window.paint_quad(fill(rect, color));
    }
}
