//! GPUI's StyledText uses one size per paragraph. Shape only Markdown with
//! inline code in separate runs, retaining the original UTF-8 coordinates.
use std::{cell::RefCell, ops::Range, rc::Rc, sync::Arc};

use gpui::{
    App, AvailableSpace, Bounds, Corners, Font, GlobalElementId, HighlightStyle, Hsla, LayoutId,
    Pixels, Point, ShapedLine, SharedString, Size, TextAlign, TextLayout, TextStyle, WhiteSpace,
    Window, fill, point, px, size,
};
use icu_segmenter::LineSegmenter;

const PAD: usize = super::super::markdown::INLINE_CODE_PAD.len_utf8();

#[derive(PartialEq)]
pub(in crate::thread) struct InlineCode {
    pub ranges: Arc<[Range<usize>]>,
    pub font: Font,
    pub offset: Pixels,
    pub bg: Hsla,
}

impl InlineCode {
    pub(in crate::thread) fn size(&self, surrounding: Pixels) -> Pixels {
        surrounding * 0.8667 + self.offset
    }
}

#[derive(PartialEq)]
struct Content {
    text: SharedString,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    code: InlineCode,
}

pub(super) struct InlineText {
    content: Rc<Content>,
    measured: Option<Rc<Measure>>,
}

impl InlineText {
    pub(super) fn new(
        text: SharedString,
        highlights: Vec<(Range<usize>, HighlightStyle)>,
        code: InlineCode,
    ) -> Self {
        Self {
            content: Rc::new(Content {
                text,
                highlights,
                code,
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
    pieces: Vec<Piece>,
}

struct Piece {
    start: usize,
    x: Pixels,
    line: Box<ShapedLine>,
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
        let mut ranges = key.content.code.ranges.iter().peekable();
        for text in key.content.text.split('\n') {
            let end = start + text.len();
            let mut row = Row {
                range: start..end,
                ..Default::default()
            };
            let mut at = start;
            while let Some(code) = ranges.next_if(|r| r.start < end) {
                key.push(&mut row, at..code.start - PAD, false, window);
                key.push(&mut row, code.clone(), true, window);
                at = code.end + PAD;
            }
            key.push(&mut row, at..end, false, window);
            if let Some(width) = width.filter(|w| *w < row.width) {
                row.wrap(text, width, &mut rows);
            } else {
                rows.push(row);
            }
            start = end + 1;
        }
        let widest = rows.iter().map(|row| row.width).fold(px(0.), Pixels::max);
        let rows = Rc::new(Rows {
            width,
            size: size(widest.ceil(), key.line_height * rows.len() as f32),
            line_height: key.line_height,
            align: key.style.text_align,
            bg: key.content.code.bg,
            rows,
        });
        self.cached.replace(Some(rows.clone()));
        rows
    }
}

impl Key {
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
            let spec = &self.content.code;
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
        let text = SharedString::new(&self.content.text[range.clone()]);
        let line = window
            .text_system()
            .shape_line(text, font_size, &runs, None);
        let x = row.width + pad;
        row.width = x + line.width() + pad;
        row.pieces.push(Piece {
            start: range.start,
            x,
            line: Box::new(line),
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
    fn wrap(self, text: &str, width: Pixels, rows: &mut Vec<Row>) {
        let mut stops = Vec::new();
        for piece in &self.pieces {
            stops.push(Stop {
                byte: piece.start - if piece.code { PAD } else { 0 },
                x: piece.x - piece.left,
            });
            for glyph in piece.line.runs.iter().flat_map(|r| r.glyphs.iter()) {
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
            pieces: Vec::new(),
        }));
        let mut index = 0;
        for mut piece in self.pieces {
            while cuts[index + 1].byte <= piece.start {
                index += 1;
            }
            let end = piece.start + piece.line.len();
            if end <= cuts[index + 1].byte {
                piece.x -= cuts[index].x;
                rows[base + index].pieces.push(piece);
                continue;
            }
            let mut cursor = piece.line.cursor();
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
                    line: Box::new(line),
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
        let extra = bounds.size.width - self.rows[index].width;
        let x = match self.align {
            TextAlign::Left => px(0.),
            TextAlign::Center => extra * 0.5,
            TextAlign::Right => extra,
        };
        bounds.origin + point(x, self.line_height * index as f32)
    }
}

impl Layout {
    pub(super) fn line_height(&self) -> Pixels {
        match self {
            Self::Plain(layout) => layout.line_height(),
            Self::Inline(_, rows) => rows.line_height,
        }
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
            if byte <= piece.start + piece.line.len() {
                x = piece.x + piece.line.x_for_index(byte - piece.start);
                break;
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
        let index = ((pos.y - bounds.top()) / rows.line_height) as usize;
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
            if let Some(ix) = piece.line.index_for_x(x - piece.x) {
                return Ok(piece.start + ix);
            }
            if x < piece.x + piece.line.width() + piece.right {
                return Ok(piece.start + piece.line.len());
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
                        let line = &piece.line;
                        let height = (line.ascent + line.descent + line.font_size * 0.1334)
                            .min(rows.line_height);
                        let rect = Bounds::new(
                            origin + point(piece.x - piece.left, (rows.line_height - height) * 0.5),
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
                        if let Err(err) = piece.line.paint(
                            origin + point(piece.x, px(0.)),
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
