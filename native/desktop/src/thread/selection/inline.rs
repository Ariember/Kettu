//! GPUI's StyledText uses one size per paragraph. Shape only Markdown with
//! inline code or math in separate runs, retaining the original UTF-8 coordinates.
use std::{cell::RefCell, ops::Range, rc::Rc, sync::Arc};

use super::super::markdown::MathSpan;
use gpui::{
    App, AvailableSpace, Bounds, Corners, Font, GlobalElementId, HighlightStyle, Hsla, LayoutId,
    Pixels, Point, ShapedLine, SharedString, Size, TextAlign, TextLayout, TextStyle, WhiteSpace,
    Window, fill, point, px, size,
};
use icu_segmenter::LineSegmenter;
use kettu_markdown::{
    MathBox, MathStyle, MathTheme,
    latex::{layout_math, paint_math_box},
    parse_latex,
};

const PAD: usize = super::super::markdown::INLINE_CODE_PAD.len_utf8();

#[derive(PartialEq)]
pub(in crate::thread) struct InlineRuns {
    pub ranges: Arc<[Range<usize>]>,
    pub font: Font,
    pub offset: Pixels,
    pub bg: Hsla,
    pub math: Arc<[MathSpan]>,
    pub math_theme: Option<Box<MathTheme>>,
}

impl InlineRuns {
    pub(in crate::thread) fn size(&self, surrounding: Pixels) -> Pixels {
        surrounding * 0.8667 + self.offset
    }
}

#[derive(PartialEq)]
struct Content {
    text: SharedString,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    runs: InlineRuns,
}

pub(super) struct InlineText {
    content: Rc<Content>,
    measured: Option<Rc<Measure>>,
}

impl InlineText {
    pub(super) fn new(
        text: SharedString,
        highlights: Vec<(Range<usize>, HighlightStyle)>,
        runs: InlineRuns,
    ) -> Self {
        Self {
            content: Rc::new(Content {
                text,
                highlights,
                runs,
            }),
            measured: None,
        }
    }

    pub(super) fn request_layout(&mut self, id: &GlobalElementId, window: &mut Window) -> LayoutId {
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.pixel_snap(
            style
                .line_height
                .to_pixels(font_size.into(), window.rem_size()),
        );
        let key = Key {
            content: self.content.clone(),
            style,
            font_size,
            line_height,
            scale: window.scale_factor(),
        };
        let measure = window.with_element_state(id, |previous: Option<Rc<Measure>>, _| {
            let measure = previous.filter(|m| m.key == key).unwrap_or_else(|| {
                Rc::new(Measure {
                    key,
                    cached: RefCell::default(),
                })
            });
            (measure.clone(), measure)
        });
        self.measured = Some(measure.clone());
        window.request_keyed_measured_layout(
            Default::default(),
            measure.key.clone(),
            move |known, available, window, _| {
                let width = known.width.or(match available.width {
                    AvailableSpace::Definite(w) => Some(w),
                    _ => None,
                });
                measure.rows(width, window).size
            },
        )
    }

    pub(super) fn layout(&self, bounds: Bounds<Pixels>, window: &Window) -> Layout {
        // A sizing probe need not be the measurement that won.
        let measure = self
            .measured
            .as_ref()
            .expect("request_layout precedes prepaint");
        Layout::Inline(bounds, measure.rows(Some(bounds.size.width), window))
    }
}

#[derive(Clone, PartialEq)]
struct Key {
    content: Rc<Content>,
    style: TextStyle,
    font_size: Pixels,
    line_height: Pixels,
    scale: f32,
}

struct Measure {
    key: Key,
    cached: RefCell<Option<Rc<Rows>>>,
}

pub(in crate::thread) struct Rows {
    width: Option<Pixels>,
    size: Size<Pixels>,
    line_height: Pixels,
    align: TextAlign,
    bg: Hsla,
    rows: Vec<Row>,
}

#[derive(Default)]
struct Row {
    range: Range<usize>,
    width: Pixels,
    top: Pixels,
    height: Pixels,
    baseline: Pixels,
    display: bool,
    pieces: Vec<Piece>,
}

enum Run {
    Text(Box<ShapedLine>),
    Math { layout: Box<MathBox>, len: usize },
}

struct Piece {
    start: usize,
    x: Pixels,
    run: Run,
    code: bool,
    left: Pixels,
    right: Pixels,
}

impl Measure {
    fn rows(&self, width: Option<Pixels>, window: &Window) -> Rc<Rows> {
        let key = &self.key;
        let width = width.filter(|_| key.style.white_space == WhiteSpace::Normal);
        if let Some(rows) = self.cached.borrow().as_ref()
            && (rows.width == width || Some(rows.size.width) == width)
        {
            return rows.clone();
        }

        let mut rows = Vec::new();
        let mut start = 0;
        let runs = &key.content.runs;
        let mut ranges = runs.ranges.iter().peekable();
        let mut math = runs.math.iter().peekable();
        let source = key.content.text.as_str();
        let mut breaks = source.match_indices('\n').map(|(i, _)| i);
        loop {
            let mut at = start;
            let mut end = breaks.next().unwrap_or(source.len());
            let mut row = Row::default();
            while let Some(span) = math.next_if(|s| s.range.start < end) {
                // Newlines inside a matrix or aligned equation belong to TeX.
                while end < span.range.end {
                    end = breaks.next().unwrap_or(source.len());
                }
                key.push_text(&mut row, at..span.range.start, &mut ranges, window);
                key.push_math(&mut row, span, window);
                at = span.range.end;
            }
            key.push_text(&mut row, at..end, &mut ranges, window);
            row.range = start..end;
            if let Some(width) = width.filter(|w| *w < row.width && !row.display) {
                row.wrap(&source[start..end], width, &mut rows);
            } else {
                rows.push(row);
            }
            if end == source.len() {
                break;
            }
            start = end + 1;
        }
        let mut height = px(0.);
        for row in &mut rows {
            row.top = height;
            row.measure_height(key.line_height, key.font_size);
            height += row.height;
        }
        let widest = rows.iter().map(|row| row.width).fold(px(0.), Pixels::max);
        let rows = Rc::new(Rows {
            width,
            size: size(widest.ceil(), height),
            line_height: key.line_height,
            align: key.style.text_align,
            bg: runs.bg,
            rows,
        });
        self.cached.replace(Some(rows.clone()));
        rows
    }
}

impl Key {
    fn push_text<'a>(
        &self,
        row: &mut Row,
        range: Range<usize>,
        codes: &mut std::iter::Peekable<impl Iterator<Item = &'a Range<usize>>>,
        window: &Window,
    ) {
        let mut at = range.start;
        while let Some(code) = codes.next_if(|r| r.start < range.end) {
            self.push(row, at..code.start - PAD, false, window);
            self.push(row, code.clone(), true, window);
            at = code.end + PAD;
        }
        self.push(row, at..range.end, false, window);
    }

    fn push_math(&self, row: &mut Row, span: &MathSpan, window: &Window) {
        let theme = self.content.runs.math_theme.as_ref().expect("math theme");
        let source = &self.content.text[span.range.clone()];
        let (style, size) = if span.display {
            (MathStyle::Display, theme.display_font_size)
        } else {
            (
                MathStyle::Text,
                f32::from(self.font_size) * theme.inline_scale,
            )
        };
        let layout = layout_math(&parse_latex(source), size, style, theme, window);
        if layout.ops.is_empty() || !layout.width.is_finite() || layout.width <= 0. {
            self.push(row, span.range.clone(), false, window);
            return;
        }
        let pad = px(1.);
        let x = row.width + pad;
        row.width = x + px(layout.width) + pad;
        row.display = span.display;
        row.pieces.push(Piece {
            start: span.range.start,
            x,
            run: Run::Math {
                layout: Box::new(layout),
                len: span.range.len(),
            },
            code: false,
            left: pad,
            right: pad,
        });
    }

    fn push(&self, row: &mut Row, range: Range<usize>, code: bool, window: &Window) {
        if range.is_empty() {
            return;
        }
        let mut runs = Vec::new();
        let mut at = range.start;
        let highlights = &self.content.highlights;
        let first = highlights.partition_point(|(r, _)| r.end <= at);
        for (r, highlight) in &highlights[first..] {
            if r.start >= range.end {
                break;
            }
            if at < r.start {
                runs.push(self.style.to_run(r.start - at));
                at = r.start;
            }
            let end = range.end.min(r.end);
            runs.push(self.style.clone().highlight(*highlight).to_run(end - at));
            at = end;
        }
        if at < range.end {
            runs.push(self.style.to_run(range.end - at));
        }
        let (font_size, pad) = if code {
            let spec = &self.content.runs;
            for run in &mut runs {
                run.font = Font {
                    weight: run.font.weight,
                    style: run.font.style,
                    ..spec.font.clone()
                };
            }
            let size = spec.size(self.font_size);
            (size, size * 0.3333)
        } else {
            (self.font_size, px(0.))
        };
        // Preserve byte offsets when showing the source of an empty multiline equation.
        let raw = &self.content.text[range.clone()];
        let text = if raw.contains('\n') {
            SharedString::from(raw.replace('\n', " "))
        } else {
            SharedString::new(raw)
        };
        let line = window
            .text_system()
            .shape_line(text, font_size, &runs, None);
        let x = row.width + pad;
        row.width = x + line.width() + pad;
        row.pieces.push(Piece {
            start: range.start,
            x,
            run: Run::Text(Box::new(line)),
            code,
            left: pad,
            right: pad,
        });
    }
}

// Wrap at Unicode line opportunities, or at a shaped cluster inside an
// overlong token. The two synthetic pads travel with the outer glyphs.
#[derive(Clone, Copy)]
struct Stop {
    byte: usize,
    x: Pixels,
}

fn wrap_stops(stops: &[Stop], text: &str, width: Pixels) -> Vec<Stop> {
    let mut result = vec![stops[0]];
    let mut breaks = LineSegmenter::new_for_non_complex_scripts(Default::default())
        .segment_str(text)
        .peekable();
    let mut start = stops[0];
    let mut preferred = None;
    for pair in stops.windows(2) {
        let [at, next] = [pair[0], pair[1]];
        let local = at.byte - stops[0].byte;
        while breaks.next_if(|b| *b < local).is_some() {}
        if at.byte > start.byte && breaks.peek() == Some(&local) {
            preferred = Some(at);
        }
        if next.x - start.x > width && at.byte > start.byte {
            start = preferred.take().unwrap_or(at);
            result.push(start);
            if next.x - start.x > width && at.byte > start.byte {
                start = at;
                result.push(at);
            }
        }
    }
    result.push(*stops.last().unwrap());
    result
}

impl Row {
    fn measure_height(&mut self, line_height: Pixels, font_size: Pixels) {
        if !self
            .pieces
            .iter()
            .any(|p| matches!(p.run, Run::Math { .. }))
        {
            self.height = line_height;
            return;
        }
        let baseline = self
            .pieces
            .iter()
            .find_map(|piece| match &piece.run {
                Run::Text(line) if !piece.code => {
                    Some((line_height + line.ascent - line.descent) * 0.5)
                }
                _ => None,
            })
            .unwrap_or(line_height * 0.5 + font_size * 0.3);
        let mut above = baseline;
        let mut below = line_height - baseline;
        for piece in &self.pieces {
            if let Run::Math { layout, .. } = &piece.run {
                let pad = if self.display { 4. } else { 1. };
                above = above.max(px(layout.ascent + pad));
                below = below.max(px(layout.descent + pad));
            }
        }
        self.height = (above + below).ceil();
        self.baseline = above;
    }

    fn wrap(self, text: &str, width: Pixels, rows: &mut Vec<Row>) {
        let mut stops = Vec::new();
        for piece in &self.pieces {
            stops.push(Stop {
                byte: piece.start - if piece.code { PAD } else { 0 },
                x: piece.x - piece.left,
            });
            let Run::Text(line) = &piece.run else {
                continue;
            };
            for glyph in line.runs.iter().flat_map(|r| r.glyphs.iter()) {
                let byte = piece.start + glyph.index;
                if glyph.index > 0 && byte > stops.last().unwrap().byte {
                    stops.push(Stop {
                        byte,
                        x: piece.x + glyph.position.x,
                    });
                }
            }
        }
        stops.push(Stop {
            byte: self.range.end,
            x: self.width,
        });
        let cuts = wrap_stops(&stops, text, width);
        let base = rows.len();
        rows.extend(cuts.windows(2).map(|p| Row {
            range: p[0].byte..p[1].byte,
            width: p[1].x - p[0].x,
            ..Default::default()
        }));
        let mut index = 0;
        for mut piece in self.pieces {
            while cuts[index + 1].byte <= piece.start {
                index += 1;
            }
            let Run::Text(line) = &piece.run else {
                piece.x -= cuts[index].x;
                rows[base + index].pieces.push(piece);
                continue;
            };
            let end = piece.start + line.len();
            if end <= cuts[index + 1].byte {
                piece.x -= cuts[index].x;
                rows[base + index].pieces.push(piece);
                continue;
            }
            let mut cursor = line.cursor();
            let mut start = piece.start;
            while start < end {
                let next = end.min(cuts[index + 1].byte);
                let line = cursor.take_until(next - piece.start);
                rows[base + index].pieces.push(Piece {
                    start,
                    x: if start == piece.start {
                        piece.x - cuts[index].x
                    } else {
                        px(0.)
                    },
                    run: Run::Text(Box::new(line)),
                    code: piece.code,
                    left: if start == piece.start {
                        piece.left
                    } else {
                        px(0.)
                    },
                    right: if next == end { piece.right } else { px(0.) },
                });
                start = next;
                if start < end {
                    index += 1;
                }
            }
        }
    }
}

#[derive(Clone)]
pub(in crate::thread) enum Layout {
    Plain(TextLayout),
    Inline(Bounds<Pixels>, Rc<Rows>),
}

impl Rows {
    fn origin(&self, bounds: Bounds<Pixels>, index: usize) -> Point<Pixels> {
        let row = &self.rows[index];
        let extra = (bounds.size.width - row.width).max(px(0.));
        let x = match if row.display {
            TextAlign::Center
        } else {
            self.align
        } {
            TextAlign::Left => px(0.),
            TextAlign::Center => extra * 0.5,
            TextAlign::Right => extra,
        };
        bounds.origin + point(x, row.top)
    }
}

impl Layout {
    pub(super) fn line_height(&self) -> Pixels {
        match self {
            Self::Plain(layout) => layout.line_height(),
            Self::Inline(_, rows) => rows.line_height,
        }
    }

    pub(super) fn height_at(&self, y: Pixels) -> Pixels {
        let Self::Inline(bounds, rows) = self else {
            return self.line_height();
        };
        let index = rows
            .rows
            .partition_point(|row| row.top + row.height <= y - bounds.top());
        rows.rows
            .get(index)
            .map_or(rows.line_height, |row| row.height)
    }

    pub(in crate::thread) fn position_for_index(&self, byte: usize) -> Option<Point<Pixels>> {
        let (bounds, rows) = match self {
            Self::Plain(layout) => return layout.position_for_index(byte),
            Self::Inline(bounds, rows) => (*bounds, rows),
        };
        let index = rows
            .rows
            .partition_point(|row| row.range.start <= byte)
            .checked_sub(1)?;
        let row = &rows.rows[index];
        if byte > row.range.end {
            return None;
        }
        let mut x = row.width;
        for piece in &row.pieces {
            if byte < piece.start {
                x = piece.x - piece.left;
                break;
            }
            match &piece.run {
                Run::Text(line) if byte <= piece.start + line.len() => {
                    x = piece.x + line.x_for_index(byte - piece.start);
                    break;
                }
                Run::Math { layout, len } if byte <= piece.start + len => {
                    x = piece.x + px(layout.width) * ((byte - piece.start) as f32 / *len as f32);
                    break;
                }
                _ => {}
            }
        }
        Some(rows.origin(bounds, index) + point(x, px(0.)))
    }

    pub(super) fn index_for_position(&self, pos: Point<Pixels>) -> Result<usize, usize> {
        let (bounds, rows) = match self {
            Self::Plain(layout) => return layout.index_for_position(pos),
            Self::Inline(bounds, rows) => (*bounds, rows),
        };
        if pos.y < bounds.top() {
            return Err(0);
        }
        let index = rows
            .rows
            .partition_point(|r| r.top + r.height <= pos.y - bounds.top());
        let Some(row) = rows.rows.get(index) else {
            return Err(rows.rows.last().unwrap().range.end);
        };
        let x = pos.x - rows.origin(bounds, index).x;
        if x < px(0.) {
            return Err(row.range.start);
        }
        for piece in &row.pieces {
            if x < piece.x {
                return Ok(piece.start);
            }
            match &piece.run {
                Run::Text(line) => {
                    if let Some(ix) = line.index_for_x(x - piece.x) {
                        return Ok(piece.start + ix);
                    }
                    if x < piece.x + line.width() + piece.right {
                        return Ok(piece.start + line.len());
                    }
                }
                Run::Math { layout, len } if x < piece.x + px(layout.width) + piece.right => {
                    return Ok(if x - piece.x < px(layout.width * 0.5) {
                        piece.start
                    } else {
                        piece.start + len
                    });
                }
                _ => {}
            }
        }
        Err(row.range.end)
    }

    pub(super) fn paint_background(&self, window: &mut Window, cx: &mut App) {
        match self {
            Self::Plain(layout) => {
                if let Err(err) = layout.paint_background(window, cx) {
                    eprintln!("Failed to paint text background: {err}");
                }
            }
            Self::Inline(bounds, rows) => {
                for (index, row) in rows.rows.iter().enumerate() {
                    let origin = rows.origin(*bounds, index);
                    for piece in row.pieces.iter().filter(|p| p.code) {
                        let Run::Text(line) = &piece.run else {
                            continue;
                        };
                        let height = (line.ascent + line.descent + line.font_size * 0.1334)
                            .min(rows.line_height);
                        let rect = Bounds::new(
                            origin + point(piece.x - piece.left, (row.height - height) * 0.5),
                            size(line.width() + piece.left + piece.right, height),
                        );
                        window.paint_quad(fill(rect, rows.bg).corner_radii(Corners::all(px(4.2))));
                    }
                }
            }
        }
    }

    pub(super) fn paint_foreground(&self, window: &mut Window, cx: &mut App) {
        match self {
            Self::Plain(layout) => {
                if let Err(err) = layout.paint_foreground(window, cx) {
                    eprintln!("Failed to paint text: {err}");
                }
            }
            Self::Inline(bounds, rows) => {
                for (index, row) in rows.rows.iter().enumerate() {
                    let origin = rows.origin(*bounds, index);
                    for piece in &row.pieces {
                        match &piece.run {
                            Run::Math { layout, .. } => {
                                #[cfg(feature = "visual-tests")]
                                crate::visual_tests::record_target(
                                    if row.display {
                                        "math-display"
                                    } else {
                                        "math-inline"
                                    },
                                    Bounds::new(
                                        origin + point(piece.x, row.baseline - px(layout.ascent)),
                                        size(px(layout.width), px(layout.total_height())),
                                    ),
                                );
                                paint_math_box(
                                    layout,
                                    origin.x + piece.x,
                                    origin.y + row.baseline,
                                    window,
                                    cx,
                                );
                            }
                            Run::Text(line) => {
                                let y = if row.height == rows.line_height || piece.code {
                                    (row.height - rows.line_height) * 0.5
                                } else {
                                    row.baseline
                                        - (rows.line_height + line.ascent - line.descent) * 0.5
                                };
                                if let Err(err) = line.paint(
                                    origin + point(piece.x, y),
                                    rows.line_height,
                                    TextAlign::Left,
                                    None,
                                    window,
                                    cx,
                                ) {
                                    eprintln!("Failed to paint inline text: {err}");
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_inline_code_wraps_at_slashes_then_shaped_clusters() {
        let text = "路径 opt/abcdefghi";
        let stops: Vec<_> = text
            .char_indices()
            .map(|(i, _)| i)
            .chain([text.len()])
            .enumerate()
            .map(|(i, byte)| Stop {
                byte: 21 + byte,
                x: px(i as f32 * 8.),
            })
            .collect();
        let cuts = wrap_stops(&stops, text, px(48.));
        let lines = cuts
            .windows(2)
            .map(|c| &text[c[0].byte - 21..c[1].byte - 21])
            .collect::<Vec<_>>();
        assert_eq!(lines, ["路径 ", "opt/", "abcdef", "ghi"]);
    }
}
