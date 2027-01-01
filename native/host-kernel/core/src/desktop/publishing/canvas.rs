//! Canvas document parsing, `index.html` frame remapping, and read-only overview HTML baking
//! for publishing.
//!
//! Mirrors `src/shared/canvas-doc.ts`, `src/shared/canvas-stroke.ts`,
//! `src/shared/canvas-overview.ts`, and `src/host-services/artifacts/overview.ts`.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use serde_json::{Map, Number, Value};
use unicode_normalization::UnicodeNormalization;

use super::viewers::{ARTIFACT_ENTRY, ARTIFACT_RESERVED, PublishLocale};

pub const CANVAS_FILE: &str = "canvas.json";
pub const CANVAS_FORMAT: u64 = 1;
pub const CANVAS_MAX_CHARS: usize = 5 * 1024 * 1024;
pub const CANVAS_MAX_CANVASES: usize = 50;
pub const CANVAS_MAX_PAGES: usize = 500;
pub const CANVAS_MAX_NOTES: usize = 5_000;
pub const CANVAS_MAX_PEN_NUMBERS: usize = 30_000;
pub const CANVAS_NAME_CHARS: usize = 120;
pub const CANVAS_NOTE_TEXT_CHARS: usize = 4_000;
pub const CANVAS_PAGE_MIN: f64 = 64.0;
pub const CANVAS_PAGE_MAX: f64 = 8_000.0;
pub const CANVAS_DEFAULT_WIDTH: f64 = 1_280.0;
pub const CANVAS_DEFAULT_HEIGHT: f64 = 800.0;
pub const CANVAS_COORD_MAX: f64 = 1_000_000.0;
pub const CANVAS_PAGE_GAP: f64 = 48.0;

const GENERATOR: &str = "<meta name=\"generator\" content=\"kettu-canvas-overview\">";

const NOTE_COLORS: &[&str] = &["ink", "red", "orange", "yellow", "green", "blue", "violet"];

const SHEET_KEYS: &[&str] = &["id", "name"];
const PAGE_KEYS: &[&str] = &[
    "id", "canvas", "name", "file", "x", "y", "width", "height", "locked",
];
const TEXT_NOTE_KEYS: &[&str] = &[
    "id", "canvas", "kind", "color", "locked", "by", "x", "y", "text", "size",
];
const STICKY_NOTE_KEYS: &[&str] = &[
    "id", "canvas", "kind", "color", "locked", "by", "x", "y", "width", "text", "done",
];
const PEN_NOTE_KEYS: &[&str] = &[
    "id", "canvas", "kind", "color", "locked", "by", "points", "width", "marker",
];
const SHAPE_NOTE_KEYS: &[&str] = &[
    "id", "canvas", "kind", "color", "locked", "by", "x1", "y1", "x2", "y2", "width", "from", "to",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CanvasError {
    Invalid,
    TooLarge,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CanvasSheet {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CanvasPage {
    pub id: String,
    pub canvas: String,
    pub name: String,
    pub file: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub locked: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NoteBase {
    pub id: String,
    pub canvas: String,
    pub color: String,
    pub locked: bool,
    pub by: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShapeKind {
    Rect,
    Ellipse,
    Line,
    Arrow,
}

impl ShapeKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Rect => "rect",
            Self::Ellipse => "ellipse",
            Self::Line => "line",
            Self::Arrow => "arrow",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum CanvasNote {
    Text {
        base: NoteBase,
        x: f64,
        y: f64,
        text: String,
        size: f64,
    },
    Sticky {
        base: NoteBase,
        x: f64,
        y: f64,
        width: f64,
        text: String,
        done: bool,
    },
    Pen {
        base: NoteBase,
        points: Vec<f64>,
        width: f64,
        marker: bool,
    },
    Shape {
        base: NoteBase,
        kind: ShapeKind,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        width: f64,
        from: Option<String>,
        to: Option<String>,
    },
}

impl CanvasNote {
    fn base(&self) -> &NoteBase {
        match self {
            Self::Text { base, .. }
            | Self::Sticky { base, .. }
            | Self::Pen { base, .. }
            | Self::Shape { base, .. } => base,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CanvasDoc {
    pub format: u64,
    pub canvases: Vec<CanvasSheet>,
    pub pages: Vec<CanvasPage>,
    pub notes: Vec<CanvasNote>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CanvasOverviewWords {
    pub zoom_in: String,
    pub zoom_out: String,
    pub fit: String,
    pub empty: String,
    pub lang: String,
}

impl CanvasOverviewWords {
    pub fn for_locale(locale: PublishLocale) -> Self {
        match locale {
            PublishLocale::ZhCn => Self {
                zoom_in: "\u{653e}\u{5927}".to_owned(),
                zoom_out: "\u{7f29}\u{5c0f}".to_owned(),
                fit: "\u{9002}\u{5408}\u{7a97}\u{53e3}".to_owned(),
                empty: "\u{8fd9}\u{5f20}\u{753b}\u{5e03}\u{8fd8}\u{6ca1}\u{6709}\u{9875}\u{9762}\u{3002}"
                    .to_owned(),
                lang: "zh-CN".to_owned(),
            },
            PublishLocale::En => Self {
                zoom_in: "Zoom in".to_owned(),
                zoom_out: "Zoom out".to_owned(),
                fit: "Fit".to_owned(),
                empty: "This canvas has no pages yet.".to_owned(),
                lang: "en".to_owned(),
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CanvasExportPlan {
    pub overview: String,
    pub remapped_index_path: Option<String>,
    pub canvas_json: Option<String>,
}

struct LoosePage {
    id: String,
    canvas: String,
    name: String,
    file: String,
    x: Option<f64>,
    y: Option<f64>,
    width: f64,
    height: f64,
    locked: bool,
}

fn is_canvas_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn check_only_keys(obj: &Map<String, Value>, allowed: &[&str]) -> Result<(), CanvasError> {
    if obj.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err(CanvasError::Invalid);
    }
    Ok(())
}

fn parse_text(
    val: Option<&Value>,
    max_chars: usize,
    allow_empty: bool,
) -> Result<String, CanvasError> {
    let s = val.and_then(Value::as_str).ok_or(CanvasError::Invalid)?;
    let trimmed = s.trim();
    if !allow_empty && trimmed.is_empty() {
        return Err(CanvasError::Invalid);
    }
    if s.chars().count() > max_chars {
        return Err(CanvasError::Invalid);
    }
    Ok(trimmed.to_owned())
}

fn parse_id(val: Option<&Value>) -> Result<String, CanvasError> {
    let s = val.and_then(Value::as_str).ok_or(CanvasError::Invalid)?;
    if !is_canvas_id(s) {
        return Err(CanvasError::Invalid);
    }
    Ok(s.to_owned())
}

fn round_clean(v: f64) -> f64 {
    if v == 0.0 { 0.0 } else { v }
}

fn parse_coord(val: Option<&Value>) -> Result<f64, CanvasError> {
    let n = val.and_then(Value::as_f64).ok_or(CanvasError::Invalid)?;
    if !n.is_finite() || n.abs() > CANVAS_COORD_MAX {
        return Err(CanvasError::Invalid);
    }
    Ok(round_clean((n * 100.0).round() / 100.0))
}

fn parse_size(val: Option<&Value>) -> Result<f64, CanvasError> {
    let n = val.and_then(Value::as_f64).ok_or(CanvasError::Invalid)?;
    if !n.is_finite() || !(CANVAS_PAGE_MIN..=CANVAS_PAGE_MAX).contains(&n) {
        return Err(CanvasError::Invalid);
    }
    Ok(round_clean(n.round()))
}

fn parse_stroke(val: Option<&Value>) -> Result<f64, CanvasError> {
    let n = val.and_then(Value::as_f64).ok_or(CanvasError::Invalid)?;
    if !n.is_finite() || !(0.5..=64.0).contains(&n) {
        return Err(CanvasError::Invalid);
    }
    Ok(round_clean((n * 10.0).round() / 10.0))
}

fn parse_color(val: Option<&Value>, default_color: &str) -> Result<String, CanvasError> {
    match val {
        None => Ok(default_color.to_owned()),
        Some(v) => {
            let s = v.as_str().ok_or(CanvasError::Invalid)?;
            if !NOTE_COLORS.contains(&s) {
                return Err(CanvasError::Invalid);
            }
            Ok(s.to_owned())
        }
    }
}

fn parse_bool(val: Option<&Value>, default_val: bool) -> Result<bool, CanvasError> {
    match val {
        None => Ok(default_val),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(CanvasError::Invalid),
    }
}

fn parse_ref(val: Option<&Value>) -> Result<Option<String>, CanvasError> {
    match val {
        None | Some(Value::Null) => Ok(None),
        Some(v) => parse_id(Some(v)).map(Some),
    }
}

fn parse_author(val: Option<&Value>) -> Result<Option<String>, CanvasError> {
    match val {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            let len = s.encode_utf16().count();
            if len == 0 || len > 200 {
                return Err(CanvasError::Invalid);
            }
            Ok(Some(s.clone()))
        }
        Some(_) => Err(CanvasError::Invalid),
    }
}

fn parse_page_file(val: Option<&Value>) -> Result<String, CanvasError> {
    let path = parse_text(val, 512, false)?;
    if path.starts_with('/')
        || path.contains('\\')
        || path.starts_with(ARTIFACT_RESERVED)
        || path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(CanvasError::Invalid);
    }
    let lower = path.to_ascii_lowercase();
    if !(lower.ends_with(".html") || lower.ends_with(".htm")) {
        return Err(CanvasError::Invalid);
    }
    Ok(path)
}

fn parse_sheet(val: &Value) -> Result<CanvasSheet, CanvasError> {
    let obj = val.as_object().ok_or(CanvasError::Invalid)?;
    check_only_keys(obj, SHEET_KEYS)?;
    Ok(CanvasSheet {
        id: parse_id(obj.get("id"))?,
        name: parse_text(obj.get("name"), CANVAS_NAME_CHARS, false)?,
    })
}

fn parse_page(val: &Value, only_canvas: Option<&str>) -> Result<LoosePage, CanvasError> {
    let obj = val.as_object().ok_or(CanvasError::Invalid)?;
    check_only_keys(obj, PAGE_KEYS)?;
    let canvas = match obj.get("canvas") {
        None => only_canvas.ok_or(CanvasError::Invalid)?.to_owned(),
        Some(v) => parse_id(Some(v))?,
    };
    let x = match obj.get("x") {
        None | Some(Value::Null) => None,
        Some(v) => Some(parse_coord(Some(v))?),
    };
    let y = match obj.get("y") {
        None | Some(Value::Null) => None,
        Some(v) => Some(parse_coord(Some(v))?),
    };
    let width = match obj.get("width") {
        None => CANVAS_DEFAULT_WIDTH,
        Some(v) => parse_size(Some(v))?,
    };
    let height = match obj.get("height") {
        None => CANVAS_DEFAULT_HEIGHT,
        Some(v) => parse_size(Some(v))?,
    };
    Ok(LoosePage {
        id: parse_id(obj.get("id"))?,
        canvas,
        name: parse_text(obj.get("name"), CANVAS_NAME_CHARS, false)?,
        file: parse_page_file(obj.get("file"))?,
        x,
        y,
        width,
        height,
        locked: parse_bool(obj.get("locked"), false)?,
    })
}

fn parse_note(val: &Value, only_canvas: Option<&str>) -> Result<CanvasNote, CanvasError> {
    let obj = val.as_object().ok_or(CanvasError::Invalid)?;
    let kind = obj
        .get("kind")
        .and_then(Value::as_str)
        .ok_or(CanvasError::Invalid)?;
    let allowed = match kind {
        "text" => TEXT_NOTE_KEYS,
        "sticky" => STICKY_NOTE_KEYS,
        "pen" => PEN_NOTE_KEYS,
        "rect" | "ellipse" | "line" | "arrow" => SHAPE_NOTE_KEYS,
        _ => return Err(CanvasError::Invalid),
    };
    check_only_keys(obj, allowed)?;
    let canvas = match obj.get("canvas") {
        None => only_canvas.ok_or(CanvasError::Invalid)?.to_owned(),
        Some(v) => parse_id(Some(v))?,
    };
    let base = NoteBase {
        id: parse_id(obj.get("id"))?,
        canvas,
        color: parse_color(
            obj.get("color"),
            if kind == "sticky" { "yellow" } else { "ink" },
        )?,
        locked: parse_bool(obj.get("locked"), false)?,
        by: parse_author(obj.get("by"))?,
    };
    match kind {
        "text" => {
            let size = match obj.get("size") {
                None => 24.0,
                Some(v) => parse_coord(Some(v))?.clamp(8.0, 400.0).round(),
            };
            Ok(CanvasNote::Text {
                base,
                x: parse_coord(obj.get("x"))?,
                y: parse_coord(obj.get("y"))?,
                text: parse_text(obj.get("text"), CANVAS_NOTE_TEXT_CHARS, false)?,
                size: round_clean(size),
            })
        }
        "sticky" => {
            let width = match obj.get("width") {
                None => 240.0,
                Some(v) => parse_coord(Some(v))?.clamp(80.0, 2_000.0),
            };
            Ok(CanvasNote::Sticky {
                base,
                x: parse_coord(obj.get("x"))?,
                y: parse_coord(obj.get("y"))?,
                width: round_clean(width),
                text: parse_text(obj.get("text"), CANVAS_NOTE_TEXT_CHARS, true)?,
                done: parse_bool(obj.get("done"), false)?,
            })
        }
        "pen" => {
            let raw_pts = obj
                .get("points")
                .and_then(Value::as_array)
                .ok_or(CanvasError::Invalid)?;
            if raw_pts.len() < 3 || raw_pts.len() % 3 != 0 || raw_pts.len() > CANVAS_MAX_PEN_NUMBERS
            {
                return Err(CanvasError::Invalid);
            }
            let mut points = Vec::with_capacity(raw_pts.len());
            for (idx, item) in raw_pts.iter().enumerate() {
                if idx % 3 == 2 {
                    let p = item.as_f64().ok_or(CanvasError::Invalid)?;
                    if !p.is_finite() || !(0.0..=1.0).contains(&p) {
                        return Err(CanvasError::Invalid);
                    }
                    points.push(round_clean((p * 100.0).round() / 100.0));
                } else {
                    points.push(parse_coord(Some(item))?);
                }
            }
            let width = match obj.get("width") {
                None => 4.0,
                Some(v) => parse_stroke(Some(v))?,
            };
            Ok(CanvasNote::Pen {
                base,
                points,
                width,
                marker: parse_bool(obj.get("marker"), false)?,
            })
        }
        shape_str => {
            let shape_kind = match shape_str {
                "rect" => ShapeKind::Rect,
                "ellipse" => ShapeKind::Ellipse,
                "line" => ShapeKind::Line,
                "arrow" => ShapeKind::Arrow,
                _ => return Err(CanvasError::Invalid),
            };
            let width = match obj.get("width") {
                None => 3.0,
                Some(v) => parse_stroke(Some(v))?,
            };
            Ok(CanvasNote::Shape {
                base,
                kind: shape_kind,
                x1: parse_coord(obj.get("x1"))?,
                y1: parse_coord(obj.get("y1"))?,
                x2: parse_coord(obj.get("x2"))?,
                y2: parse_coord(obj.get("y2"))?,
                width,
                from: parse_ref(obj.get("from"))?,
                to: parse_ref(obj.get("to"))?,
            })
        }
    }
}

/// Parses and validates `canvas.json` matching `parseCanvasDoc()` in `src/shared/canvas-doc.ts`.
pub fn parse_canvas_doc(json_text: &str) -> Result<CanvasDoc, CanvasError> {
    if json_text.encode_utf16().count() > CANVAS_MAX_CHARS {
        return Err(CanvasError::TooLarge);
    }
    let raw: Value = serde_json::from_str(json_text).map_err(|_| CanvasError::Invalid)?;
    let obj = raw.as_object().ok_or(CanvasError::Invalid)?;
    check_only_keys(obj, &["format", "canvases", "pages", "notes"])?;
    if let Some(fmt) = obj.get("format")
        && fmt.as_u64() != Some(CANVAS_FORMAT)
    {
        return Err(CanvasError::Invalid);
    }

    let mut canvases = match obj.get("canvases") {
        None => Vec::new(),
        Some(v) => {
            let arr = v.as_array().ok_or(CanvasError::Invalid)?;
            if arr.len() > CANVAS_MAX_CANVASES {
                return Err(CanvasError::Invalid);
            }
            arr.iter().map(parse_sheet).collect::<Result<Vec<_>, _>>()?
        }
    };
    if canvases.is_empty() {
        canvases.push(CanvasSheet {
            id: "canvas-1".to_owned(),
            name: "Page 1".to_owned(),
        });
    }
    let only_canvas = if canvases.len() == 1 {
        Some(canvases[0].id.as_str())
    } else {
        None
    };

    let loose_pages = match obj.get("pages") {
        None => Vec::new(),
        Some(v) => {
            let arr = v.as_array().ok_or(CanvasError::Invalid)?;
            if arr.len() > CANVAS_MAX_PAGES {
                return Err(CanvasError::Invalid);
            }
            arr.iter()
                .map(|item| parse_page(item, only_canvas))
                .collect::<Result<Vec<_>, _>>()?
        }
    };

    let notes = match obj.get("notes") {
        None => Vec::new(),
        Some(v) => {
            let arr = v.as_array().ok_or(CanvasError::Invalid)?;
            if arr.len() > CANVAS_MAX_NOTES {
                return Err(CanvasError::Invalid);
            }
            arr.iter()
                .map(|item| parse_note(item, only_canvas))
                .collect::<Result<Vec<_>, _>>()?
        }
    };

    // Check unique IDs and referential integrity.
    let mut kinds: HashMap<&str, &'static str> = HashMap::new();
    for c in &canvases {
        if kinds.insert(c.id.as_str(), "canvas").is_some() {
            return Err(CanvasError::Invalid);
        }
    }
    for p in &loose_pages {
        if kinds.insert(p.id.as_str(), "page").is_some() {
            return Err(CanvasError::Invalid);
        }
    }
    for n in &notes {
        if kinds.insert(n.base().id.as_str(), "note").is_some() {
            return Err(CanvasError::Invalid);
        }
    }
    for p in &loose_pages {
        if kinds.get(p.canvas.as_str()).copied() != Some("canvas") {
            return Err(CanvasError::Invalid);
        }
    }
    for n in &notes {
        if kinds.get(n.base().canvas.as_str()).copied() != Some("canvas") {
            return Err(CanvasError::Invalid);
        }
        if let CanvasNote::Shape { from, to, .. } = n {
            for end in [from.as_deref(), to.as_deref()].into_iter().flatten() {
                if kinds.get(end).copied() != Some("page") {
                    return Err(CanvasError::Invalid);
                }
            }
        }
    }

    // Place unplaced pages in row order to the right of already-placed pages on the same canvas.
    let mut placed_map: HashMap<String, CanvasPage> = HashMap::with_capacity(loose_pages.len());
    let mut pending_indices = Vec::new();
    for (idx, p) in loose_pages.iter().enumerate() {
        if let (Some(x), Some(y)) = (p.x, p.y) {
            placed_map.insert(
                p.id.clone(),
                CanvasPage {
                    id: p.id.clone(),
                    canvas: p.canvas.clone(),
                    name: p.name.clone(),
                    file: p.file.clone(),
                    x,
                    y,
                    width: p.width,
                    height: p.height,
                    locked: p.locked,
                },
            );
        } else {
            pending_indices.push(idx);
        }
    }
    for idx in pending_indices {
        let p = &loose_pages[idx];
        let mut left = f64::INFINITY;
        let mut top = f64::INFINITY;
        let mut right = f64::NEG_INFINITY;
        for q in placed_map.values().filter(|q| q.canvas == p.canvas) {
            left = left.min(q.x);
            top = top.min(q.y);
            right = right.max(q.x + q.width);
        }
        let (x, y) = if left.is_finite() {
            (right + CANVAS_PAGE_GAP, top)
        } else {
            (0.0, 0.0)
        };
        placed_map.insert(
            p.id.clone(),
            CanvasPage {
                id: p.id.clone(),
                canvas: p.canvas.clone(),
                name: p.name.clone(),
                file: p.file.clone(),
                x: round_clean(x),
                y: round_clean(y),
                width: p.width,
                height: p.height,
                locked: p.locked,
            },
        );
    }
    let pages: Vec<CanvasPage> = loose_pages
        .into_iter()
        .map(|p| placed_map.remove(&p.id).unwrap())
        .collect();

    Ok(CanvasDoc {
        format: CANVAS_FORMAT,
        canvases,
        pages,
        notes,
    })
}

fn json_num(v: f64) -> Value {
    let clean = round_clean(v);
    if clean.is_finite() && clean.fract() == 0.0 && clean.abs() <= 9_007_199_254_740_991.0 {
        Value::Number(Number::from(clean as i64))
    } else {
        Number::from_f64(clean)
            .map(Value::Number)
            .unwrap_or(Value::Null)
    }
}

fn canvas_doc_to_value(doc: &CanvasDoc) -> Value {
    let mut root = Map::new();
    root.insert("format".into(), Value::Number(Number::from(doc.format)));
    let canvases: Vec<Value> = doc
        .canvases
        .iter()
        .map(|c| {
            let mut m = Map::new();
            m.insert("id".into(), Value::String(c.id.clone()));
            m.insert("name".into(), Value::String(c.name.clone()));
            Value::Object(m)
        })
        .collect();
    root.insert("canvases".into(), Value::Array(canvases));
    let pages: Vec<Value> = doc
        .pages
        .iter()
        .map(|p| {
            let mut m = Map::new();
            m.insert("id".into(), Value::String(p.id.clone()));
            m.insert("canvas".into(), Value::String(p.canvas.clone()));
            m.insert("name".into(), Value::String(p.name.clone()));
            m.insert("file".into(), Value::String(p.file.clone()));
            m.insert("x".into(), json_num(p.x));
            m.insert("y".into(), json_num(p.y));
            m.insert("width".into(), json_num(p.width));
            m.insert("height".into(), json_num(p.height));
            m.insert("locked".into(), Value::Bool(p.locked));
            Value::Object(m)
        })
        .collect();
    root.insert("pages".into(), Value::Array(pages));
    let notes: Vec<Value> = doc
        .notes
        .iter()
        .map(|n| {
            let base = n.base();
            let mut m = Map::new();
            m.insert("id".into(), Value::String(base.id.clone()));
            m.insert("canvas".into(), Value::String(base.canvas.clone()));
            m.insert("color".into(), Value::String(base.color.clone()));
            m.insert("locked".into(), Value::Bool(base.locked));
            m.insert(
                "by".into(),
                match &base.by {
                    Some(b) => Value::String(b.clone()),
                    None => Value::Null,
                },
            );
            match n {
                CanvasNote::Text {
                    x, y, text, size, ..
                } => {
                    m.insert("kind".into(), Value::String("text".into()));
                    m.insert("x".into(), json_num(*x));
                    m.insert("y".into(), json_num(*y));
                    m.insert("text".into(), Value::String(text.clone()));
                    m.insert("size".into(), json_num(*size));
                }
                CanvasNote::Sticky {
                    x,
                    y,
                    width,
                    text,
                    done,
                    ..
                } => {
                    m.insert("kind".into(), Value::String("sticky".into()));
                    m.insert("x".into(), json_num(*x));
                    m.insert("y".into(), json_num(*y));
                    m.insert("width".into(), json_num(*width));
                    m.insert("text".into(), Value::String(text.clone()));
                    m.insert("done".into(), Value::Bool(*done));
                }
                CanvasNote::Pen {
                    points,
                    width,
                    marker,
                    ..
                } => {
                    m.insert("kind".into(), Value::String("pen".into()));
                    m.insert(
                        "points".into(),
                        Value::Array(points.iter().map(|&p| json_num(p)).collect()),
                    );
                    m.insert("width".into(), json_num(*width));
                    m.insert("marker".into(), Value::Bool(*marker));
                }
                CanvasNote::Shape {
                    kind,
                    x1,
                    y1,
                    x2,
                    y2,
                    width,
                    from,
                    to,
                    ..
                } => {
                    m.insert("kind".into(), Value::String(kind.as_str().into()));
                    m.insert("x1".into(), json_num(*x1));
                    m.insert("y1".into(), json_num(*y1));
                    m.insert("x2".into(), json_num(*x2));
                    m.insert("y2".into(), json_num(*y2));
                    m.insert("width".into(), json_num(*width));
                    m.insert(
                        "from".into(),
                        match from {
                            Some(f) => Value::String(f.clone()),
                            None => Value::Null,
                        },
                    );
                    m.insert(
                        "to".into(),
                        match to {
                            Some(t) => Value::String(t.clone()),
                            None => Value::Null,
                        },
                    );
                }
            }
            Value::Object(m)
        })
        .collect();
    root.insert("notes".into(), Value::Array(notes));
    Value::Object(root)
}

/// Serializes a canvas document matching `stringifyCanvasDoc()` in `src/shared/canvas-doc.ts`.
pub fn stringify_canvas_doc(doc: &CanvasDoc) -> Result<String, CanvasError> {
    let val = canvas_doc_to_value(doc);
    let mut text = serde_json::to_string_pretty(&val).map_err(|_| CanvasError::Invalid)?;
    text.push('\n');
    if text.encode_utf16().count() > CANVAS_MAX_CHARS {
        return Err(CanvasError::TooLarge);
    }
    Ok(text)
}

fn stringify_canvas_doc_compact(doc: &CanvasDoc) -> Result<String, CanvasError> {
    let val = canvas_doc_to_value(doc);
    let mut text = serde_json::to_string(&val).map_err(|_| CanvasError::Invalid)?;
    text.push('\n');
    if text.encode_utf16().count() > CANVAS_MAX_CHARS {
        return Err(CanvasError::TooLarge);
    }
    Ok(text)
}

/// Picks a root-level non-colliding HTML filename for a remapped `index.html` canvas page,
/// matching `remapCanvasIndexPath()` in `src/shared/canvas-overview.ts`.
pub fn remap_canvas_index_path(paths: &[String]) -> String {
    let taken: HashSet<String> = paths
        .iter()
        .map(|p| p.nfc().collect::<String>().to_lowercase())
        .collect();
    let base = "canvas-index";
    let mut candidate = format!("{base}.html");
    let mut suffix = 2usize;
    while taken.contains(&candidate) {
        candidate = format!("{base}-{suffix}.html");
        suffix += 1;
    }
    candidate
}

/// Returns `true` when `html` is a Kettu-generated canvas overview page.
pub fn is_canvas_overview(html: &str) -> bool {
    html.contains(GENERATOR)
}

/// Plans canvas overview generation and optional `index.html` frame remapping,
/// matching `planCanvasExport()` in `src/shared/canvas-overview.ts`.
pub fn plan_canvas_export(
    doc: &CanvasDoc,
    paths: &[String],
    title: &str,
    words: &CanvasOverviewWords,
) -> Result<Option<CanvasExportPlan>, CanvasError> {
    let has_index = paths.iter().any(|p| p == ARTIFACT_ENTRY);
    let index_is_canvas_page = has_index && doc.pages.iter().any(|p| p.file == ARTIFACT_ENTRY);
    if has_index && !index_is_canvas_page {
        return Ok(None);
    }
    if !index_is_canvas_page {
        return Ok(Some(CanvasExportPlan {
            overview: canvas_overview(doc, title, words),
            remapped_index_path: None,
            canvas_json: None,
        }));
    }
    let remapped = remap_canvas_index_path(paths);
    let mut remapped_doc = doc.clone();
    for page in &mut remapped_doc.pages {
        if page.file == ARTIFACT_ENTRY {
            page.file = remapped.clone();
        }
    }
    let canvas_json = match stringify_canvas_doc(&remapped_doc) {
        Ok(pretty) => pretty,
        Err(CanvasError::TooLarge) => stringify_canvas_doc_compact(&remapped_doc)?,
        Err(err) => return Err(err),
    };
    Ok(Some(CanvasExportPlan {
        overview: canvas_overview(&remapped_doc, title, words),
        remapped_index_path: Some(remapped),
        canvas_json: Some(canvas_json),
    }))
}

fn joined_ends(
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    from_id: Option<&str>,
    to_id: Option<&str>,
    pages: &[CanvasPage],
) -> (f64, f64, f64, f64) {
    let from = from_id.and_then(|id| pages.iter().find(|p| p.id == id));
    let to = to_id.and_then(|id| pages.iter().find(|p| p.id == id));
    let centre = |p: &CanvasPage| (p.x + p.width / 2.0, p.y + p.height / 2.0);
    let edge = |p: &CanvasPage, toward: (f64, f64)| {
        let (cx, cy) = centre(p);
        let dx = toward.0 - cx;
        let dy = toward.1 - cy;
        let sx = if dx == 0.0 {
            f64::INFINITY
        } else {
            (p.width / 2.0) / dx.abs()
        };
        let sy = if dy == 0.0 {
            f64::INFINITY
        } else {
            (p.height / 2.0) / dy.abs()
        };
        let scale = sx.min(sy);
        if scale.is_finite() {
            (cx + dx * scale, cy + dy * scale)
        } else {
            (cx, cy)
        }
    };
    let (mut ax, mut ay, mut bx, mut by) = (x1, y1, x2, y2);
    if let Some(f) = from {
        let target = to.map(centre).unwrap_or((bx, by));
        let (nx, ny) = edge(f, target);
        ax = nx;
        ay = ny;
    }
    if let Some(t) = to {
        let target = from.map(centre).unwrap_or((ax, ay));
        let (nx, ny) = edge(t, target);
        bx = nx;
        by = ny;
    }
    (ax, ay, bx, by)
}

/// Converts a pen/marker stroke `[x0, y0, p0, ...]` into a closed SVG path outline.
fn stroke_path(points: &[f64], width: f64, marker: bool) -> String {
    let count = points.len() / 3;
    if count == 0 {
        return String::new();
    }
    let size = width * if marker { 4.0 } else { 2.0 };
    let thinning = if marker { 0.0 } else { 0.55 };
    let radius_for = |pressure: f64| -> f64 {
        let p = pressure.clamp(0.0, 1.0);
        let factor = 1.0 - thinning * (0.5 - p);
        (size * factor * 0.5).max(0.5)
    };

    // Streamline input points for smoother outlines.
    let mut pts: Vec<(f64, f64, f64)> = Vec::with_capacity(count);
    let t = 0.55;
    for i in 0..count {
        let x = points[i * 3];
        let y = points[i * 3 + 1];
        let p = points[i * 3 + 2];
        if let Some(&(px, py, _)) = pts.last() {
            let sx = px + (x - px) * t;
            let sy = py + (y - py) * t;
            if (sx - px).hypot(sy - py) < 0.25 && i + 1 < count {
                continue;
            }
            pts.push((sx, sy, p));
        } else {
            pts.push((x, y, p));
        }
    }

    if pts.len() == 1 {
        let (cx, cy, p) = pts[0];
        let r = radius_for(p);
        let mut d = String::new();
        for i in 0..8 {
            let ang = (i as f64) * std::f64::consts::TAU / 8.0;
            let px = round_clean(((cx + r * ang.cos()) * 100.0).round() / 100.0);
            let py = round_clean(((cy + r * ang.sin()) * 100.0).round() / 100.0);
            if i == 0 {
                let _ = write!(&mut d, "M{px},{py}");
            } else {
                let _ = write!(&mut d, " L{px},{py}");
            }
        }
        d.push_str(" Z");
        return d;
    }

    let mut left: Vec<(f64, f64)> = Vec::with_capacity(pts.len());
    let mut right: Vec<(f64, f64)> = Vec::with_capacity(pts.len());
    let mut prev_nx = 0.0;
    let mut prev_ny = 1.0;

    for i in 0..pts.len() {
        let (x, y, p) = pts[i];
        let (dx, dy) = if i == 0 {
            (pts[1].0 - x, pts[1].1 - y)
        } else if i + 1 == pts.len() {
            (x - pts[i - 1].0, y - pts[i - 1].1)
        } else {
            (pts[i + 1].0 - pts[i - 1].0, pts[i + 1].1 - pts[i - 1].1)
        };
        let len = dx.hypot(dy);
        let (nx, ny) = if len > 1e-6 {
            (-dy / len, dx / len)
        } else {
            (prev_nx, prev_ny)
        };
        prev_nx = nx;
        prev_ny = ny;
        let r = radius_for(p);
        left.push((x + nx * r, y + ny * r));
        right.push((x - nx * r, y - ny * r));
    }

    let mut outline: Vec<(f64, f64)> = Vec::with_capacity(left.len() + right.len());
    outline.extend_from_slice(&left);
    for pt in right.into_iter().rev() {
        outline.push(pt);
    }
    if outline.len() < 2 {
        return String::new();
    }
    let fmt = |v: f64| round_clean((v * 100.0).round() / 100.0);
    let mut d = String::with_capacity(outline.len() * 14);
    let (fx, fy) = outline[0];
    let _ = write!(&mut d, "M{},{}", fmt(fx), fmt(fy));
    for &(px, py) in &outline[1..] {
        let _ = write!(&mut d, " L{},{}", fmt(px), fmt(py));
    }
    d.push_str(" Z");
    d
}

fn drawn_note_value(note: &CanvasNote, pages: &[CanvasPage]) -> Value {
    let mut m = Map::new();
    match note {
        CanvasNote::Text {
            base,
            x,
            y,
            text,
            size,
        } => {
            m.insert("kind".into(), Value::String("text".into()));
            m.insert("color".into(), Value::String(base.color.clone()));
            m.insert("x".into(), json_num(*x));
            m.insert("y".into(), json_num(*y));
            m.insert("size".into(), json_num(*size));
            m.insert("text".into(), Value::String(text.clone()));
        }
        CanvasNote::Sticky {
            x,
            y,
            width,
            text,
            done,
            ..
        } => {
            let height = 110.0_f64.max(*width * 0.62);
            m.insert("kind".into(), Value::String("sticky".into()));
            m.insert("x".into(), json_num(*x));
            m.insert("y".into(), json_num(*y));
            m.insert("width".into(), json_num(*width));
            m.insert("height".into(), json_num(height));
            m.insert("text".into(), Value::String(text.clone()));
            m.insert("done".into(), Value::Bool(*done));
        }
        CanvasNote::Pen {
            base,
            points,
            width,
            marker,
        } => {
            m.insert("kind".into(), Value::String("path".into()));
            m.insert("color".into(), Value::String(base.color.clone()));
            m.insert(
                "d".into(),
                Value::String(stroke_path(points, *width, *marker)),
            );
            m.insert("opacity".into(), json_num(if *marker { 0.35 } else { 1.0 }));
        }
        CanvasNote::Shape {
            base,
            kind,
            x1,
            y1,
            x2,
            y2,
            width,
            from,
            to,
        } => {
            let (jx1, jy1, jx2, jy2) =
                joined_ends(*x1, *y1, *x2, *y2, from.as_deref(), to.as_deref(), pages);
            m.insert("kind".into(), Value::String(kind.as_str().into()));
            m.insert("color".into(), Value::String(base.color.clone()));
            m.insert("width".into(), json_num(*width));
            m.insert("x1".into(), json_num(jx1));
            m.insert("y1".into(), json_num(jy1));
            m.insert("x2".into(), json_num(jx2));
            m.insert("y2".into(), json_num(jy2));
        }
    }
    Value::Object(m)
}

fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&#38;"),
            '<' => out.push_str("&#60;"),
            '>' => out.push_str("&#62;"),
            '"' => out.push_str("&#34;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

const OVERVIEW_STYLE: &str = r#"
:root{color-scheme:light dark;--bg:#f5f5f4;--dot:rgba(0,0,0,.09);--bar:rgba(250,250,249,.86);--line:rgba(0,0,0,.08);
--text:#1c1c1c;--muted:#76767a;--hover:rgba(0,0,0,.05);--page:#fff;
--shadow:0 1px 2px rgba(0,0,0,.06),0 8px 28px -8px rgba(0,0,0,.18);--sticky:#fff0b3;--sticky-ink:#4d3b00;--note-ink:#1f1f1f;--note-red:#e5484d;--note-orange:#f2581b;--note-yellow:#e9a800;--note-green:#30a46c;--note-blue:#0090ff;--note-violet:#7653c9;}
@media (prefers-color-scheme:dark){:root{--bg:#161616;--dot:rgba(255,255,255,.08);--bar:rgba(28,28,28,.86);--line:rgba(255,255,255,.09);
--text:#ededed;--muted:#9a9a9e;--hover:rgba(255,255,255,.07);--page:#fff;
--shadow:0 1px 2px rgba(0,0,0,.4),0 10px 30px -8px rgba(0,0,0,.6);--sticky:#5a4812;--sticky-ink:#fdeeb5;--note-ink:#ededed;--note-red:#ff6369;--note-orange:#ff7a3d;--note-yellow:#f5c542;--note-green:#4cc38a;--note-blue:#52a9ff;--note-violet:#a88beb;}}
*{box-sizing:border-box}
html,body{margin:0;height:100%;overflow:hidden;background:var(--bg);color:var(--text);
font:13px/1.4 system-ui,-apple-system,"Segoe UI",sans-serif;-webkit-font-smoothing:antialiased}
header{position:fixed;inset:0 0 auto;z-index:2;display:flex;align-items:center;gap:12px;height:48px;padding:0 12px 0 18px;
background:var(--bar);backdrop-filter:blur(16px);-webkit-backdrop-filter:blur(16px);border-bottom:1px solid var(--line)}
h1{margin:0;font-size:14px;font-weight:600;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;max-width:32vw}
nav{display:flex;gap:2px;min-width:0;overflow-x:auto;scrollbar-width:none}
nav[hidden]{display:none}
button{font:inherit;color:inherit;background:none;border:0;border-radius:7px;height:28px;padding:0 10px;cursor:pointer;white-space:nowrap}
button:hover{background:var(--hover)}
button:focus-visible{outline:2px solid var(--note-blue);outline-offset:1px}
nav button{color:var(--muted)}
nav button[aria-selected=true]{color:var(--text);background:var(--hover);font-weight:500}
.zoom{margin-left:auto;display:flex;align-items:center;gap:2px;color:var(--muted)}
.zoom output{min-width:46px;text-align:center;font-variant-numeric:tabular-nums}
#stage{position:fixed;inset:48px 0 0;overflow:hidden;cursor:grab;touch-action:none;
background-image:radial-gradient(var(--dot) 1px,transparent 1px);background-size:24px 24px}
#stage.panning{cursor:grabbing}
#world{position:absolute;left:0;top:0;transform-origin:0 0}
.page{position:absolute;display:block;color:inherit;text-decoration:none}
.page>span{position:absolute;left:0;bottom:100%;padding-bottom:calc(6px / var(--z));font-size:calc(12px / var(--z));color:var(--muted);
white-space:nowrap;max-width:100%;overflow:hidden;text-overflow:ellipsis}
.page:hover>span{color:var(--text)}
.page>div{width:100%;height:100%;background:var(--page);box-shadow:var(--shadow);border-radius:calc(4px / var(--z));overflow:hidden}
.page:hover>div{outline:calc(2px / var(--z)) solid var(--note-blue)}
.page iframe{border:0;display:block;pointer-events:none}
svg.notes{position:absolute;left:0;top:0;overflow:visible;pointer-events:none}
.text{position:absolute;font-weight:500;line-height:1.3;white-space:pre;pointer-events:none}
.sticky{position:absolute;padding:14px 16px 12px;border-radius:3px;background:var(--sticky);color:var(--sticky-ink);
font-size:15px;line-height:1.5;white-space:pre-wrap;overflow-wrap:anywhere;box-shadow:0 1px 1px var(--line),0 10px 22px -10px rgba(0,0,0,.3);pointer-events:none}
.sticky.done{opacity:.55}
.empty{position:fixed;inset:48px 0 0;display:grid;place-items:center;color:var(--muted)}
"#;

const OVERVIEW_SCRIPT: &str = r#"
(() => {
  const data = JSON.parse(document.getElementById('kettu-canvas').textContent)
  const stage = document.getElementById('stage')
  const world = document.getElementById('world')
  const nav = document.querySelector('nav')
  const level = document.querySelector('output')
  const SVG = 'http://www.w3.org/2000/svg'
  let cam = { x: 0, y: 0, z: 1 }
  let bounds = null
  const apply = () => {
    world.style.transform = 'translate(' + cam.x + 'px,' + cam.y + 'px) scale(' + cam.z + ')'
    world.style.setProperty('--z', String(cam.z))
    level.textContent = Math.round(cam.z * 100) + '%'
  }
  const zoomAt = (z, px, py) => {
    z = Math.min(4, Math.max(0.02, z))
    cam = { z, x: px - ((px - cam.x) * z) / cam.z, y: py - ((py - cam.y) * z) / cam.z }
    apply()
  }
  const fit = () => {
    if (!bounds) return
    const w = stage.clientWidth, h = stage.clientHeight, pad = 72
    const z = Math.min(1, (w - 2 * pad) / bounds.w, (h - 2 * pad) / bounds.h)
    cam = { z, x: (w - bounds.w * z) / 2 - bounds.x * z, y: (h - bounds.h * z) / 2 - bounds.y * z }
    apply()
  }
  const el = (tag, cls, parent) => {
    const node = document.createElement(tag)
    if (cls) node.className = cls
    parent.appendChild(node)
    return node
  }
  const show = (index) => {
    const sheet = data.canvases[index]
    for (const tab of nav.children) tab.setAttribute('aria-selected', String(tab.dataset.i === String(index)))
    world.replaceChildren()
    const boxes = []
    for (const p of sheet.pages) {
      const link = el('a', 'page', world)
      link.href = encodeURI(p.file)
      Object.assign(link.style, { left: p.x + 'px', top: p.y + 'px', width: p.width + 'px', height: p.height + 'px' })
      el('span', '', link).textContent = p.name
      const frame = el('iframe', '', el('div', '', link))
      frame.src = encodeURI(p.file)
      frame.title = p.name
      frame.loading = 'lazy'
      frame.tabIndex = -1
      frame.width = String(p.width)
      frame.height = String(p.height)
      boxes.push(p)
    }
    const svg = document.createElementNS(SVG, 'svg')
    svg.setAttribute('class', 'notes')
    svg.setAttribute('width', '1')
    svg.setAttribute('height', '1')
    world.appendChild(svg)
    const shape = (name, attrs) => {
      const node = document.createElementNS(SVG, name)
      for (const [k, v] of Object.entries(attrs)) node.setAttribute(k, String(v))
      svg.appendChild(node)
      return node
    }
    sheet.notes.forEach((n, i) => {
      const color = n.color ? 'var(--note-' + n.color + ')' : ''
      if (n.kind === 'text') {
        const node = el('div', 'text', world)
        Object.assign(node.style, { left: n.x + 'px', top: n.y + 'px', fontSize: n.size + 'px', color })
        node.textContent = n.text
      } else if (n.kind === 'sticky') {
        const node = el('div', n.done ? 'sticky done' : 'sticky', world)
        Object.assign(node.style, { left: n.x + 'px', top: n.y + 'px', width: n.width + 'px', minHeight: n.height + 'px' })
        node.textContent = n.text
        boxes.push(n)
      } else if (n.kind === 'path') {
        if (n.d) shape('path', { d: n.d, fill: color, opacity: n.opacity })
      } else {
        const stroke = { fill: 'none', stroke: color, 'stroke-width': n.width, 'stroke-linecap': 'round' }
        const x = Math.min(n.x1, n.x2), y = Math.min(n.y1, n.y2)
        const w = Math.abs(n.x2 - n.x1), h = Math.abs(n.y2 - n.y1)
        if (n.kind === 'rect') shape('rect', { ...stroke, x, y, width: w, height: h, rx: 6 })
        else if (n.kind === 'ellipse') shape('ellipse', { ...stroke, cx: x + w / 2, cy: y + h / 2, rx: w / 2, ry: h / 2 })
        else {
          const line = shape('line', { ...stroke, x1: n.x1, y1: n.y1, x2: n.x2, y2: n.y2 })
          if (n.kind === 'arrow') {
            const id = 'head' + i
            const marker = shape('marker', { id, viewBox: '0 0 10 10', refX: 8, refY: 5, markerWidth: 4, markerHeight: 4, orient: 'auto-start-reverse' })
            const tip = document.createElementNS(SVG, 'path')
            tip.setAttribute('d', 'M0 0L10 5 0 10z')
            tip.setAttribute('fill', color)
            marker.appendChild(tip)
            line.setAttribute('marker-end', 'url(#' + id + ')')
          }
        }
      }
    })
    document.querySelector('.empty')?.remove()
    if (boxes.length === 0) {
      bounds = null
      el('div', 'empty', document.body).textContent = data.empty
      return
    }
    const left = Math.min(...boxes.map((b) => b.x)), top = Math.min(...boxes.map((b) => b.y))
    const right = Math.max(...boxes.map((b) => b.x + b.width)), bottom = Math.max(...boxes.map((b) => b.y + (b.height || 0)))
    bounds = { x: left, y: top, w: right - left, h: bottom - top }
    fit()
  }
  data.canvases.forEach((sheet, i) => {
    const tab = el('button', '', nav)
    tab.type = 'button'
    tab.setAttribute('role', 'tab')
    tab.dataset.i = String(i)
    tab.textContent = sheet.name
    tab.onclick = () => show(i)
  })
  if (data.canvases.length < 2) nav.hidden = true
  document.getElementById('out').onclick = () => zoomAt(cam.z / 1.25, stage.clientWidth / 2, stage.clientHeight / 2)
  document.getElementById('in').onclick = () => zoomAt(cam.z * 1.25, stage.clientWidth / 2, stage.clientHeight / 2)
  document.getElementById('fit').onclick = fit
  stage.addEventListener('wheel', (e) => {
    e.preventDefault()
    const r = stage.getBoundingClientRect()
    if (e.ctrlKey || e.metaKey) zoomAt(cam.z * Math.exp(-e.deltaY * 0.01), e.clientX - r.left, e.clientY - r.top)
    else {
      cam = { ...cam, x: cam.x - e.deltaX, y: cam.y - e.deltaY }
      apply()
    }
  }, { passive: false })
  let drag = null
  stage.addEventListener('pointerdown', (e) => {
    if (e.button !== 0) return
    drag = { id: e.pointerId, x: e.clientX, y: e.clientY, cx: cam.x, cy: cam.y, moved: false }
  })
  stage.addEventListener('pointermove', (e) => {
    if (!drag || drag.id !== e.pointerId) return
    const dx = e.clientX - drag.x, dy = e.clientY - drag.y
    if (!drag.moved && Math.hypot(dx, dy) < 4) return
    if (!drag.moved) {
      drag.moved = true
      stage.setPointerCapture(e.pointerId)
      stage.classList.add('panning')
    }
    cam = { ...cam, x: drag.cx + dx, y: drag.cy + dy }
    apply()
  })
  const end = () => {
    stage.classList.remove('panning')
    setTimeout(() => (drag = null))
  }
  stage.addEventListener('pointerup', end)
  stage.addEventListener('pointercancel', end)
  stage.addEventListener('click', (e) => {
    if (drag && drag.moved) e.preventDefault()
  }, true)
  window.addEventListener('keydown', (e) => {
    if (e.target instanceof HTMLButtonElement && (e.key === 'Enter' || e.key === ' ')) return
    if (e.key === '+' || e.key === '=') zoomAt(cam.z * 1.25, stage.clientWidth / 2, stage.clientHeight / 2)
    else if (e.key === '-') zoomAt(cam.z / 1.25, stage.clientWidth / 2, stage.clientHeight / 2)
    else if (e.key === '0') fit()
  })
  window.addEventListener('resize', fit)
  show(0)
})()
"#;

/// Generates the read-only canvas overview HTML matching `canvasOverview()` in
/// `src/shared/canvas-overview.ts`.
pub fn canvas_overview(doc: &CanvasDoc, title: &str, words: &CanvasOverviewWords) -> String {
    let sheets: Vec<Value> = doc
        .canvases
        .iter()
        .map(|canvas| {
            let pages: Vec<Value> = doc
                .pages
                .iter()
                .filter(|p| p.canvas == canvas.id)
                .map(|p| {
                    let mut m = Map::new();
                    m.insert("name".into(), Value::String(p.name.clone()));
                    m.insert("file".into(), Value::String(p.file.clone()));
                    m.insert("x".into(), json_num(p.x));
                    m.insert("y".into(), json_num(p.y));
                    m.insert("width".into(), json_num(p.width));
                    m.insert("height".into(), json_num(p.height));
                    Value::Object(m)
                })
                .collect();
            let notes: Vec<Value> = doc
                .notes
                .iter()
                .filter(|n| n.base().canvas == canvas.id)
                .map(|n| drawn_note_value(n, &doc.pages))
                .collect();
            let mut m = Map::new();
            m.insert("name".into(), Value::String(canvas.name.clone()));
            m.insert("pages".into(), Value::Array(pages));
            m.insert("notes".into(), Value::Array(notes));
            Value::Object(m)
        })
        .collect();
    let mut payload = Map::new();
    payload.insert("canvases".into(), Value::Array(sheets));
    payload.insert("empty".into(), Value::String(words.empty.clone()));
    let data = serde_json::to_string(&Value::Object(payload))
        .unwrap_or_default()
        .replace('<', "\\u003c");

    format!(
        "<!doctype html><html lang=\"{lang}\"><head><meta charset=\"utf-8\">{GENERATOR}\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>{title}</title><style>{OVERVIEW_STYLE}</style></head><body>\
         <header><h1>{title}</h1><nav role=\"tablist\"></nav><div class=\"zoom\">\
         <button type=\"button\" id=\"out\" aria-label=\"{zoom_out}\">&minus;</button>\
         <output></output>\
         <button type=\"button\" id=\"in\" aria-label=\"{zoom_in}\">+</button>\
         <button type=\"button\" id=\"fit\">{fit}</button></div></header>\
         <main id=\"stage\"><div id=\"world\"></div></main>\
         <script type=\"application/json\" id=\"kettu-canvas\">{data}</script>\
         <script>{OVERVIEW_SCRIPT}</script></body></html>",
        lang = escape_html(&words.lang),
        title = escape_html(title),
        zoom_out = escape_html(&words.zoom_out),
        zoom_in = escape_html(&words.zoom_in),
        fit = escape_html(&words.fit),
    )
}
