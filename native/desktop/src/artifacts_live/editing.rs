//! Interactive editing controllers for live artifacts:
//! - HTML page inspection, `artifacts.setParams`, and `artifacts.editElement`
//! - Live Canvas editing (`artifacts.canvasOps`, `artifacts.canvasConvert`, undo/redo)
//! - Direct typed-artifact editing via `writeContent` (`artifacts.runtime` `content.write`)
//!   for documents, slides, diagrams and sheets.
use std::collections::BTreeMap;

use gpui::{AppContext as _, Context, Entity, Window};
use gpui_component::input::{InputEvent, InputState, Rope, TextareaState};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Workbench,
    artifacts_live::{
        ActionKind, ArtifactContent, CanvasNote, CanvasOverview, CanvasPage, PendingAction,
        PendingRequest, State,
    },
};

type HtmlInspectionRef<'a> = (&'a str, &'a [PageParam], &'a [HtmlElement], &'a [String]);

pub(crate) const CANVAS_NOTE_COLORS: [&str; 7] =
    ["ink", "red", "orange", "yellow", "green", "blue", "violet"];

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub(crate) enum PageParam {
    Color {
        name: String,
        label: String,
        value: String,
    },
    Text {
        name: String,
        label: String,
        value: String,
    },
    Number {
        name: String,
        label: String,
        value: f64,
        min: f64,
        max: f64,
        step: f64,
        #[serde(default)]
        unit: String,
    },
    Boolean {
        name: String,
        label: String,
        value: bool,
    },
    Choice {
        name: String,
        label: String,
        value: String,
        #[serde(default)]
        options: Vec<String>,
    },
}

impl PageParam {
    pub(crate) fn name(&self) -> &str {
        match self {
            Self::Color { name, .. }
            | Self::Text { name, .. }
            | Self::Number { name, .. }
            | Self::Boolean { name, .. }
            | Self::Choice { name, .. } => name,
        }
    }

    pub(crate) fn label(&self) -> &str {
        match self {
            Self::Color { label, .. }
            | Self::Text { label, .. }
            | Self::Number { label, .. }
            | Self::Boolean { label, .. }
            | Self::Choice { label, .. } => label,
        }
    }

    pub(crate) fn default_json_value(&self) -> Value {
        match self {
            Self::Color { value, .. } | Self::Text { value, .. } | Self::Choice { value, .. } => {
                json!(value)
            }
            Self::Number { value, .. } => json!(value),
            Self::Boolean { value, .. } => json!(value),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HtmlElement {
    pub(crate) offset: u64,
    pub(crate) tag: String,
    #[serde(default)]
    pub(crate) text: String,
    #[serde(default)]
    pub(crate) text_only: bool,
    #[serde(default)]
    pub(crate) style: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HtmlInspection {
    pub(crate) path: String,
    pub(crate) version: u64,
    #[serde(default)]
    pub(crate) text_blocks: Vec<String>,
    #[serde(default)]
    pub(crate) params: Vec<PageParam>,
    #[serde(default)]
    pub(crate) elements: Vec<HtmlElement>,
}

#[derive(Clone, Debug)]
pub(crate) struct ElementEditDraft {
    pub(crate) path: String,
    pub(crate) offset: u64,
    pub(crate) tag: String,
    pub(crate) original_text: String,
    pub(crate) text_input: Option<Entity<InputState>>,
    pub(crate) color_input: Entity<InputState>,
    pub(crate) bg_input: Entity<InputState>,
    pub(crate) size_input: Entity<InputState>,
    pub(crate) weight: String,
    pub(crate) align: String,
    pub(crate) padding_input: Entity<InputState>,
    pub(crate) radius_input: Entity<InputState>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ParamDrafts {
    pub(crate) path: String,
    pub(crate) values: BTreeMap<String, Value>,
    pub(crate) text_inputs: BTreeMap<String, Entity<InputState>>,
}

#[derive(Clone, Debug)]
pub(crate) struct CanvasUndoStep {
    pub(crate) undo: Vec<Value>,
    pub(crate) redo: Vec<Value>,
}

#[derive(Clone, Debug)]
pub(crate) struct CanvasNoteDraft {
    pub(crate) kind: String,
    pub(crate) color: String,
    pub(crate) input: Entity<InputState>,
}

#[derive(Clone, Debug)]
pub(crate) struct CanvasRenameDraft {
    pub(crate) target_id: String,
    pub(crate) input: Entity<InputState>,
}

#[derive(Clone, Debug)]
pub(crate) struct DocumentEditDraft {
    pub(crate) base_version: u64,
    pub(crate) input: Entity<TextareaState>,
    pub(crate) labels: Option<DiagramLabels>,
    original: Rope,
    diagram: Option<Value>,
}

#[derive(Clone, Debug)]
pub(crate) struct DiagramLabels {
    source: Value,
    page: usize,
    nodes: usize,
    other_changes: bool,
    pub(crate) len: usize,
    pub(crate) active: usize,
}

impl DiagramLabels {
    // Only the complete bounded source offered by the adapter can enter
    // this editor. The host validates the entire diagram before writing it.
    fn new(text: &str, page: usize) -> Option<Self> {
        if text.len() > 256 * 1024 {
            return None;
        }
        let source: Value = serde_json::from_str(text).ok()?;
        let selected = source.get("pages")?.as_array()?.get(page)?;
        selected.get("name")?.as_str()?;
        let nodes = selected.get("nodes")?.as_array()?;
        for node in nodes {
            node.get("id")?.as_str()?;
            node.get("text")?.as_str()?;
        }
        let edges = selected
            .get("edges")
            .map_or(Some(&[][..]), |v| v.as_array().map(Vec::as_slice))?;
        for edge in edges {
            edge.get("from")?.as_str()?;
            edge.get("to")?.as_str()?;
        }
        let len = 1 + nodes.len() + edges.len();
        Some(Self {
            nodes: nodes.len(),
            page,
            source,
            len,
            active: 0,
            other_changes: false,
        })
    }

    pub(crate) fn title(&self, index: usize, t: crate::ui::Theme) -> String {
        let page = &self.source["pages"][self.page];
        if index == 0 {
            t.tr("Page name", "页名").to_owned()
        } else if index <= self.nodes {
            let id = page["nodes"][index - 1]["id"].as_str().unwrap_or_default();
            format!("{} · {id}", t.tr("Node", "节点"))
        } else {
            let edge = &page["edges"][index - self.nodes - 1];
            let from = edge["from"].as_str().unwrap_or_default();
            let to = edge["to"].as_str().unwrap_or_default();
            format!("{} · {from} → {to}", t.tr("Edge", "连线"))
        }
    }

    pub(crate) fn text(&self, index: usize) -> &str {
        let page = &self.source["pages"][self.page];
        let value = if index == 0 {
            &page["name"]
        } else if index <= self.nodes {
            &page["nodes"][index - 1]["text"]
        } else {
            &page["edges"][index - self.nodes - 1]["text"]
        };
        value.as_str().unwrap_or_default()
    }

    // The active value lives in the input. Keep the original in its place
    // so reverting that field clears its dirty flag even after a round trip
    // through JSON. Only switching fields compares the full document.
    fn activate(&mut self, index: usize, original: &Value) -> String {
        self.active = index;
        let text = self.text(index).to_owned();
        let page = &original["pages"][self.page];
        let initial = if index == 0 {
            page.get("name")
        } else if index <= self.nodes {
            page["nodes"][index - 1].get("text")
        } else {
            page["edges"][index - self.nodes - 1].get("text")
        };
        let (target, key) = self.field();
        if let Some(value) = initial {
            target[key] = value.clone();
        } else if let Some(object) = target.as_object_mut() {
            object.remove(key);
        }
        self.other_changes = self.source != *original;
        text
    }

    fn field(&mut self) -> (&mut Value, &'static str) {
        let page = &mut self.source["pages"][self.page];
        if self.active == 0 {
            (page, "name")
        } else if self.active <= self.nodes {
            (&mut page["nodes"][self.active - 1], "text")
        } else {
            (&mut page["edges"][self.active - self.nodes - 1], "text")
        }
    }

    fn apply(&mut self, text: String) {
        if text != self.text(self.active) {
            let (target, key) = self.field();
            target[key] = Value::String(text);
        }
    }
}

fn diagram_source(source: &Value) -> String {
    let pretty = format!("{source:#}");
    if pretty.encode_utf16().count() <= 64_000 {
        pretty
    } else {
        source.to_string()
    }
}

fn editor_source(content: &ArtifactContent) -> Option<&str> {
    match content {
        ArtifactContent::Document {
            markdown,
            truncated: false,
            ..
        } => Some(markdown),
        ArtifactContent::Diagram {
            raw_json: Some(raw),
            ..
        } => Some(raw),
        _ => None,
    }
}

fn editor_input(
    initial: String,
    placeholder: &'static str,
    label: bool,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Entity<TextareaState> {
    // Each field has its own undo history, even when switching directly
    // from a node's label to the full JSON source.
    let input = cx.new(|cx| {
        TextareaState::new(window, cx)
            .auto_grow(if label { 2 } else { 8 }, if label { 6 } else { 24 })
            .submit_on_enter(false)
            .indent_with_tab(false)
            .placeholder(placeholder)
            .default_value(initial)
    });
    if label {
        cx.subscribe_in(&input, window, |_, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
    }
    input.update(cx, |state, cx| state.focus(window, cx));
    input
}

#[derive(Clone, Debug)]
pub(crate) struct SlideEditDraft {
    pub(crate) base_version: u64,
    pub(crate) slide_index: usize,
    selected_after_write: Option<usize>,
    original: [Rope; 4],
    pub(crate) show_title: bool,
    pub(crate) show_subtitle: bool,
    pub(crate) show_bullets: bool,
    pub(crate) title_input: Entity<InputState>,
    pub(crate) subtitle_input: Entity<InputState>,
    pub(crate) bullets_input: Entity<TextareaState>,
    pub(crate) notes_input: Entity<TextareaState>,
}

impl SlideEditDraft {
    fn values<'a>(&self, cx: &'a gpui::App) -> [&'a Rope; 4] {
        [
            self.title_input.read(cx).text(),
            self.subtitle_input.read(cx).text(),
            self.bullets_input.read(cx).text(),
            self.notes_input.read(cx).text(),
        ]
    }

    fn composing(&self, cx: &gpui::App) -> bool {
        self.title_input.read(cx).is_composing()
            || self.subtitle_input.read(cx).is_composing()
            || self.bullets_input.read(cx).is_composing()
            || self.notes_input.read(cx).is_composing()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct SheetCellEditDraft {
    pub(crate) base_version: u64,
    pub(crate) sheet_index: usize,
    pub(crate) address: String,
    pub(crate) input: Entity<InputState>,
    original: Rope,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InspectHtmlPayload {
    id: String,
    inspection: HtmlInspection,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CanvasOpsPayload {
    id: String,
    seq: u64,
    #[serde(default)]
    overview: Option<CanvasOverview>,
}

pub(crate) fn col_index_to_letters(index: usize) -> String {
    let mut n = index + 1;
    let mut out = String::new();
    while n > 0 {
        let rem = (n - 1) % 26;
        out.insert(0, (b'A' + rem as u8) as char);
        n = (n - 1) / 26;
    }
    out
}

fn placed_title(slide: &Value) -> Option<usize> {
    if slide["title"].is_string() || slide["layout"] == "quote" {
        return None;
    }
    slide["elements"].as_array()?.iter().position(|element| {
        element["type"] == "text" && element["role"] == "title" && element["text"].is_string()
    })
}

// Read the editable fields from the complete slide. The preview sanitizes
// line breaks, clips long strings and merges hand-placed text into bullets.
fn slide_fields(slide: &Value) -> [String; 4] {
    let text = |key: &str| slide[key].as_str().unwrap_or_default().to_owned();
    let mut bullets = Vec::new();
    if let Some(items) = slide["bullets"].as_array() {
        for item in items {
            if let Some(line) = item.as_str() {
                bullets.push(line.to_owned());
            } else if let Some(line) = item["text"].as_str() {
                bullets.push(line.to_owned());
                if let Some(subs) = item["bullets"].as_array() {
                    bullets.extend(
                        subs.iter()
                            .filter_map(Value::as_str)
                            .map(|v| format!("  • {v}")),
                    );
                }
            }
        }
    }
    let (title, subtitle) = if slide["layout"] == "quote" {
        (text("quote"), text("attribution"))
    } else if let Some(index) = placed_title(slide) {
        (
            slide["elements"][index]["text"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            text("subtitle"),
        )
    } else {
        (text("title"), text("subtitle"))
    };
    // Match InputState's single-line normalization for comparisons. An
    // unchanged caption keeps its original line breaks when saving notes.
    [
        title.replace(['\r', '\n', '\t'], ""),
        subtitle.replace(['\r', '\n', '\t'], ""),
        bullets.join("\n"),
        text("notes"),
    ]
}

fn slide_bullets(text: &str) -> Vec<Value> {
    let mut items: Vec<Value> = Vec::new();
    for line in text.lines().filter(|s| !s.trim().is_empty()) {
        if let Some(sub) = line.strip_prefix("  • ")
            && let Some(parent) = items.last_mut()
        {
            if let Some(label) = parent.as_str() {
                *parent = json!({"text": label, "bullets": []});
            }
            if let Some(subs) = parent["bullets"].as_array_mut() {
                subs.push(json!(sub.trim()));
                continue;
            }
        }
        items.push(json!(line.trim()));
    }
    items
}

pub(crate) fn patch_slide_json(
    raw_json: &str,
    slide_index: usize,
    title: &str,
    subtitle: &str,
    bullets_text: &str,
    notes: &str,
) -> Option<String> {
    let mut doc: Value = serde_json::from_str(raw_json).ok()?;
    let slide = doc
        .get_mut("slides")?
        .as_array_mut()?
        .get_mut(slide_index)?;
    let [old_title, old_subtitle, old_bullets, old_notes] = slide_fields(slide);
    let placed = placed_title(slide);
    let quote = slide["layout"] == "quote";
    if let Some(index) = placed
        && title != old_title
    {
        slide["elements"][index]["text"] = json!(title);
    }
    let slide = slide.as_object_mut()?;
    for (key, text, old) in [
        (if quote { "quote" } else { "title" }, title, old_title),
        (
            if quote { "attribution" } else { "subtitle" },
            subtitle,
            old_subtitle,
        ),
        ("notes", notes, old_notes),
    ] {
        if text == old || (key == "title" && placed.is_some()) {
            continue;
        }
        if text.trim().is_empty() {
            slide.remove(key);
        } else {
            slide.insert(key.into(), json!(text.trim()));
        }
    }
    if bullets_text != old_bullets
        && (slide.get("layout").and_then(Value::as_str) == Some("bullets")
            || slide.contains_key("bullets"))
    {
        slide.insert("bullets".into(), Value::Array(slide_bullets(bullets_text)));
    }
    serde_json::to_string(&doc).ok()
}

pub(crate) fn mutate_deck_slides_json(
    raw_json: &str,
    op: &str,
    slide_index: usize,
) -> Option<(String, usize)> {
    let mut doc: Value = serde_json::from_str(raw_json).ok()?;
    let slides = doc.get_mut("slides")?.as_array_mut()?;
    let next_idx = match op {
        "add" => {
            let insert_at = (slide_index + 1).min(slides.len());
            slides.insert(
                insert_at,
                json!({
                    "layout": "bullets",
                    "title": "New Slide",
                    "bullets": ["Key point"],
                }),
            );
            insert_at
        }
        "duplicate" => {
            let existing = slides.get(slide_index)?.clone();
            let insert_at = (slide_index + 1).min(slides.len());
            slides.insert(insert_at, existing);
            insert_at
        }
        "up" => {
            if slide_index == 0 || slide_index >= slides.len() {
                return None;
            }
            slides.swap(slide_index - 1, slide_index);
            slide_index - 1
        }
        "down" => {
            if slide_index + 1 >= slides.len() {
                return None;
            }
            slides.swap(slide_index, slide_index + 1);
            slide_index + 1
        }
        "remove" => {
            if slides.len() <= 1 || slide_index >= slides.len() {
                return None;
            }
            slides.remove(slide_index);
            slide_index.min(slides.len().saturating_sub(1))
        }
        _ => return None,
    };
    Some((serde_json::to_string(&doc).ok()?, next_idx))
}

fn sheet_cell_text(
    raw_json: &str,
    sheet_index: usize,
    address: &str,
    display: String,
) -> Option<String> {
    let doc: Value = serde_json::from_str(raw_json).ok()?;
    let sheet = doc.get("sheets")?.as_array()?.get(sheet_index)?;
    let cell = &sheet["cells"][address];
    // The reader shows the last computed value. The formula bar must offer
    // the original expression, including formulas with a cached result.
    Some(
        cell["f"]
            .as_str()
            .or_else(|| cell["v"].as_str())
            .or_else(|| cell.as_str())
            .map_or(display, str::to_owned),
    )
}

pub(crate) fn patch_sheet_cell_json(
    raw_json: &str,
    sheet_index: usize,
    address: &str,
    raw_value: &str,
) -> Option<String> {
    let mut doc: Value = serde_json::from_str(raw_json).ok()?;
    let sheets = doc.get_mut("sheets")?.as_array_mut()?;
    let sheet = sheets.get_mut(sheet_index)?.as_object_mut()?;
    if !sheet.contains_key("cells") {
        sheet.insert("cells".into(), json!({}));
    }
    let cells = sheet.get_mut("cells")?.as_object_mut()?;
    let style = cells.get(address).and_then(|v| v.get("s")).cloned();
    let trimmed = raw_value.trim();
    let value = if trimmed.is_empty() {
        None
    } else if trimmed.starts_with('=') {
        Some(json!({ "f": trimmed }))
    } else if let Ok(num) = trimmed.parse::<f64>()
        && num.is_finite()
    {
        Some(json!(num))
    } else if trimmed.eq_ignore_ascii_case("true") {
        Some(json!(true))
    } else if trimmed.eq_ignore_ascii_case("false") {
        Some(json!(false))
    } else {
        Some(json!(raw_value))
    };
    if let Some(style) = style {
        let mut cell = match value {
            Some(v) if v.is_object() => v,
            Some(v) => json!({"v": v}),
            None => json!({}),
        };
        cell["s"] = style;
        cells.insert(address.into(), cell);
    } else if let Some(value) = value {
        cells.insert(address.into(), value);
    } else {
        cells.remove(address);
    }
    serde_json::to_string(&doc).ok()
}
fn normalize_css_px(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let num = s.strip_suffix("px").unwrap_or(s).trim();
    if num.parse::<f64>().is_ok() {
        Some(format!("{num}px"))
    } else {
        None
    }
}

fn normalize_css_color(raw: &str) -> Option<String> {
    let s = raw.trim().to_lowercase();
    if s.is_empty() {
        return None;
    }
    let hex = if s.starts_with('#') {
        s
    } else {
        format!("#{s}")
    };
    let digits = hex.strip_prefix('#')?;
    if digits.len() == 3 && digits.chars().all(|c| c.is_ascii_hexdigit()) {
        let expanded: String = digits.chars().flat_map(|c| [c, c]).collect();
        return Some(format!("#{expanded}"));
    }
    if (digits.len() == 6 || digits.len() == 8) && digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return Some(hex);
    }
    None
}

fn normalize_css_padding(raw: &str) -> Option<String> {
    let parts: Vec<String> = raw
        .split(|c: char| c.is_whitespace() || c == ',' || c == '·')
        .filter(|p| !p.is_empty())
        .map(normalize_css_px)
        .collect::<Option<Vec<_>>>()?;
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    Some(parts.join(" "))
}

impl State {
    pub(super) fn apply_slide_selection_after_write(&mut self, version: u64) {
        if let Some(draft) = &mut self.slide_edit
            && let Some(next) = draft.selected_after_write.take()
            && draft.base_version.checked_add(1) == Some(version)
            && draft.slide_index == self.selected_slide
        {
            self.selected_slide = next;
        }
    }

    pub(crate) fn typed_edits_dirty(&self, cx: &gpui::App) -> bool {
        // A structural deck edit can be in flight without any text inputs.
        self.action_in_flight
            .as_ref()
            .is_some_and(|p| matches!(p.kind, ActionKind::WriteContent { .. }))
            || self.doc_edit.as_ref().is_some_and(|draft| {
                let input = draft.input.read(cx);
                input.is_composing()
                    || input.text() != &draft.original
                    || draft.labels.as_ref().is_some_and(|form| form.other_changes)
            })
            || self.slide_edit.as_ref().is_some_and(|draft| {
                draft.composing(cx) || draft.values(cx) != draft.original.each_ref()
            })
            || self.sheet_cell_edit.as_ref().is_some_and(|draft| {
                let input = draft.input.read(cx);
                input.is_composing() || input.text() != &draft.original
            })
    }

    pub(crate) fn canvas_client_id(&mut self) -> String {
        if self.canvas_client_id.is_empty() {
            self.canvas_client_id = format!("gpui-c-{}", std::process::id());
        }
        self.canvas_client_id.clone()
    }

    pub(crate) fn next_canvas_client_seq(&mut self) -> u64 {
        self.canvas_client_seq = self.canvas_client_seq.saturating_add(1);
        self.canvas_client_seq
    }

    pub(crate) fn apply_inspect_html_response(
        &mut self,
        id: usize,
        token: u32,
        active: usize,
        result: Result<Value, String>,
    ) -> bool {
        let Some(pending) = self.inspect_html_in_flight else {
            return false;
        };
        if pending.token != token || pending.row_id != id {
            return false;
        }
        self.inspect_html_in_flight = None;
        if id != active {
            return false;
        }
        match result {
            Ok(val) => {
                if let Ok(payload) = serde_json::from_value::<InspectHtmlPayload>(val)
                    && self.selected_id.as_deref() == Some(payload.id.as_str())
                {
                    self.inspected_html = Some(payload.inspection);
                    self.inspect_html_error = None;
                    return true;
                }
                self.inspect_html_error = Some("invalid_response".into());
                true
            }
            Err(code) => {
                self.inspect_html_error = Some(code);
                true
            }
        }
    }

    pub(crate) fn apply_canvas_ops_response(
        &mut self,
        id: usize,
        token: u32,
        active: usize,
        result: Result<Value, String>,
    ) -> bool {
        let Some(pending) = self.canvas_ops_in_flight else {
            return false;
        };
        if pending.token != token || pending.row_id != id {
            return false;
        }
        self.canvas_ops_in_flight = None;
        if id != active {
            return false;
        }
        match result {
            Ok(val) => {
                if let Ok(payload) = serde_json::from_value::<CanvasOpsPayload>(val)
                    && let Some(detail) = self.detail.as_mut()
                    && detail.summary.id == payload.id
                {
                    if let Some(ov) = payload.overview {
                        detail.content = ArtifactContent::Canvas(Box::new(ov));
                    } else if let ArtifactContent::Canvas(ov) = &mut detail.content {
                        ov.seq = ov.seq.max(payload.seq);
                    }
                    self.action_error = None;
                    return true;
                }
                false
            }
            Err(code) => {
                self.action_error = Some(code);
                true
            }
        }
    }

    pub(crate) fn active_html_params_and_elements(&self) -> Option<HtmlInspectionRef<'_>> {
        let detail = self.detail.as_ref()?;
        match &detail.content {
            ArtifactContent::Web(web) => {
                if let Some(insp) = &self.inspected_html
                    && insp.version == detail.version
                {
                    return Some((
                        insp.path.as_str(),
                        &insp.params,
                        &insp.elements,
                        &insp.text_blocks,
                    ));
                }
                Some((
                    web.entry_path.as_str(),
                    &web.params,
                    &web.elements,
                    &web.text_blocks,
                ))
            }
            ArtifactContent::Canvas(_) => {
                let insp = self.inspected_html.as_ref()?;
                if insp.version != detail.version {
                    return None;
                }
                Some((
                    insp.path.as_str(),
                    &insp.params,
                    &insp.elements,
                    &insp.text_blocks,
                ))
            }
            _ => None,
        }
    }
}

impl Workbench {
    pub(crate) fn request_live_inspect_html(
        &mut self,
        artifact_id: String,
        version: u64,
        path: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || path.is_empty() {
            return;
        }
        let row_id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            row_id,
            json!({
                "action": "inspectHtml",
                "id": artifact_id,
                "version": version,
                "path": path,
            }),
            cx,
        ) {
            self.live_artifacts.inspect_html_in_flight = Some(PendingRequest { token, row_id });
            self.live_artifacts.inspect_html_error = None;
            cx.notify();
        }
    }

    pub(crate) fn start_live_element_edit(
        &mut self,
        path: String,
        element: &HtmlElement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text_input = if element.text_only {
            let initial = element.text.clone();
            let ph = self.theme.tr("Element text", "元素文字");
            let entity = cx.new(|cx| {
                let mut inp = InputState::new(window, cx).placeholder(ph);
                inp.set_value(initial, window, cx);
                inp
            });
            let sub = cx.subscribe_in(&entity, window, |_, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
            self.live_artifacts.subscriptions.push(sub);
            Some(entity)
        } else {
            None
        };

        let make_field = |this: &mut Self,
                          initial: Option<&String>,
                          placeholder: &'static str,
                          window: &mut Window,
                          cx: &mut Context<Self>| {
            let val = initial.cloned().unwrap_or_default();
            let entity = cx.new(|cx| {
                let mut inp = InputState::new(window, cx).placeholder(placeholder);
                if !val.is_empty() {
                    inp.set_value(val, window, cx);
                }
                inp
            });
            let sub = cx.subscribe_in(&entity, window, |_, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
            this.live_artifacts.subscriptions.push(sub);
            entity
        };

        let color_input = make_field(self, element.style.get("color"), "#112233", window, cx);
        let bg_input = make_field(
            self,
            element.style.get("background-color"),
            "#ffffff",
            window,
            cx,
        );
        let size_input = make_field(self, element.style.get("font-size"), "16px", window, cx);
        let padding_input = make_field(self, element.style.get("padding"), "8px 14px", window, cx);
        let radius_input = make_field(self, element.style.get("border-radius"), "8px", window, cx);

        self.live_artifacts.element_edit = Some(ElementEditDraft {
            path,
            offset: element.offset,
            tag: element.tag.clone(),
            original_text: element.text.clone(),
            text_input,
            color_input,
            bg_input,
            size_input,
            weight: element
                .style
                .get("font-weight")
                .cloned()
                .unwrap_or_default(),
            align: element.style.get("text-align").cloned().unwrap_or_default(),
            padding_input,
            radius_input,
        });
        self.live_artifacts.action_error = None;
        cx.notify();
    }

    pub(crate) fn submit_live_element_edit(&mut self, cx: &mut Context<Self>) {
        if self.live_artifacts.is_action_busy() || !self.services_ready() {
            return;
        }
        let (Some(detail), Some(draft)) = (
            self.live_artifacts.detail.as_ref(),
            self.live_artifacts.element_edit.as_ref(),
        ) else {
            return;
        };
        if detail.summary.deleted_at.is_some() || detail.version < detail.latest_version {
            return;
        }
        let mut style = serde_json::Map::new();
        if let Some(c) = normalize_css_color(draft.color_input.read(cx).value().as_ref()) {
            style.insert("color".into(), json!(c));
        }
        if let Some(bg) = normalize_css_color(draft.bg_input.read(cx).value().as_ref()) {
            style.insert("background-color".into(), json!(bg));
        }
        if let Some(sz) = normalize_css_px(draft.size_input.read(cx).value().as_ref()) {
            style.insert("font-size".into(), json!(sz));
        }
        if !draft.weight.is_empty() {
            style.insert("font-weight".into(), json!(draft.weight));
        }
        if !draft.align.is_empty() {
            style.insert("text-align".into(), json!(draft.align));
        }
        if let Some(pad) = normalize_css_padding(draft.padding_input.read(cx).value().as_ref()) {
            style.insert("padding".into(), json!(pad));
        }
        if let Some(rad) = normalize_css_px(draft.radius_input.read(cx).value().as_ref()) {
            style.insert("border-radius".into(), json!(rad));
        }
        let text = draft.text_input.as_ref().and_then(|inp| {
            let v = inp.read(cx).value().to_string();
            (v != draft.original_text).then_some(v)
        });
        let style_val = if style.is_empty() {
            Value::Null
        } else {
            Value::Object(style)
        };
        if style_val.is_null() && text.is_none() {
            self.live_artifacts.action_error = Some("invalid_request".into());
            cx.notify();
            return;
        }
        let art_id = detail.summary.id.clone();
        let base_version = detail.latest_version;
        let path = draft.path.clone();
        let offset = draft.offset;
        let row_id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            row_id,
            json!({
                "action": "editElement",
                "id": art_id,
                "baseVersion": base_version,
                "path": path,
                "offset": offset,
                "style": style_val,
                "text": text,
            }),
            cx,
        ) {
            self.live_artifacts.action_in_flight = Some(PendingAction {
                token,
                row_id,
                kind: ActionKind::EditElement { id: art_id },
            });
            self.live_artifacts.action_error = None;
            cx.notify();
        }
    }

    pub(crate) fn set_live_param_draft(
        &mut self,
        path: &str,
        name: String,
        value: Value,
        cx: &mut Context<Self>,
    ) {
        if self.live_artifacts.param_drafts.path != path {
            self.live_artifacts.param_drafts.path = path.to_owned();
            self.live_artifacts.param_drafts.values.clear();
            self.live_artifacts.param_drafts.text_inputs.clear();
        }
        self.live_artifacts.param_drafts.values.insert(name, value);
        cx.notify();
    }

    pub(crate) fn start_live_text_param_edit(
        &mut self,
        path: &str,
        name: String,
        current_value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_artifacts.param_drafts.path != path {
            self.live_artifacts.param_drafts.path = path.to_owned();
            self.live_artifacts.param_drafts.values.clear();
            self.live_artifacts.param_drafts.text_inputs.clear();
        }
        if self
            .live_artifacts
            .param_drafts
            .text_inputs
            .contains_key(&name)
        {
            return;
        }
        let ph = self.theme.tr("Enter text value", "输入文本参数值");
        let entity = cx.new(|cx| {
            let mut inp = InputState::new(window, cx).placeholder(ph);
            if !current_value.is_empty() {
                inp.set_value(current_value, window, cx);
            }
            inp
        });
        let sub = cx.subscribe_in(&entity, window, |_, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        self.live_artifacts.subscriptions.push(sub);
        self.live_artifacts
            .param_drafts
            .text_inputs
            .insert(name, entity);
        cx.notify();
    }

    pub(crate) fn submit_live_set_params(&mut self, path: String, cx: &mut Context<Self>) {
        if self.live_artifacts.is_action_busy() || !self.services_ready() {
            return;
        }
        let Some(detail) = self.live_artifacts.detail.as_ref() else {
            return;
        };
        if detail.summary.deleted_at.is_some() || detail.version < detail.latest_version {
            return;
        }
        let mut values = serde_json::Map::new();
        if self.live_artifacts.param_drafts.path == path {
            for (k, v) in &self.live_artifacts.param_drafts.values {
                values.insert(k.clone(), v.clone());
            }
            for (k, inp) in &self.live_artifacts.param_drafts.text_inputs {
                let raw = inp.read(cx).value().trim().to_owned();
                if !raw.is_empty() {
                    values.insert(k.clone(), json!(raw));
                }
            }
        }
        if values.is_empty() {
            return;
        }
        let art_id = detail.summary.id.clone();
        let base_version = detail.latest_version;
        let row_id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            row_id,
            json!({
                "action": "setParams",
                "id": art_id,
                "baseVersion": base_version,
                "path": path,
                "values": Value::Object(values),
            }),
            cx,
        ) {
            self.live_artifacts.action_in_flight = Some(PendingAction {
                token,
                row_id,
                kind: ActionKind::SetParams { id: art_id },
            });
            self.live_artifacts.action_error = None;
            cx.notify();
        }
    }

    pub(crate) fn convert_live_legacy_canvas(&mut self, cx: &mut Context<Self>) {
        if self.live_artifacts.is_action_busy() || !self.services_ready() {
            return;
        }
        let Some(detail) = self.live_artifacts.detail.as_ref() else {
            return;
        };
        let art_id = detail.summary.id.clone();
        let row_id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            row_id,
            json!({ "action": "canvasConvert", "id": art_id }),
            cx,
        ) {
            self.live_artifacts.action_in_flight = Some(PendingAction {
                token,
                row_id,
                kind: ActionKind::CanvasConvert { id: art_id },
            });
            self.live_artifacts.action_error = None;
            cx.notify();
        }
    }

    pub(crate) fn send_live_canvas_ops(
        &mut self,
        ops: Vec<Value>,
        undo_ops: Option<Vec<Value>>,
        cx: &mut Context<Self>,
    ) {
        if ops.is_empty()
            || !self.services_ready()
            || self.live_artifacts.canvas_ops_in_flight.is_some()
        {
            return;
        }
        let Some(art_id) = self
            .live_artifacts
            .detail
            .as_ref()
            .filter(|d| d.summary.deleted_at.is_none() && d.version >= d.latest_version)
            .map(|d| d.summary.id.clone())
        else {
            return;
        };
        if let Some(undo) = undo_ops {
            if self.live_artifacts.canvas_undo.len() >= 100 {
                self.live_artifacts.canvas_undo.remove(0);
            }
            self.live_artifacts.canvas_undo.push(CanvasUndoStep {
                undo,
                redo: ops.clone(),
            });
            self.live_artifacts.canvas_redo.clear();
        }
        let client = self.live_artifacts.canvas_client_id();
        let client_seq = self.live_artifacts.next_canvas_client_seq();
        let row_id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            row_id,
            json!({
                "action": "canvasOps",
                "id": art_id,
                "ops": ops,
                "client": client,
                "clientSeq": client_seq,
            }),
            cx,
        ) {
            self.live_artifacts.canvas_ops_in_flight = Some(PendingRequest { token, row_id });
            self.live_artifacts.action_error = None;
            cx.notify();
        }
    }

    pub(crate) fn undo_live_canvas(&mut self, cx: &mut Context<Self>) {
        if let Some(step) = self.live_artifacts.canvas_undo.pop() {
            let undo = step.undo.clone();
            self.live_artifacts.canvas_redo.push(step);
            self.send_live_canvas_ops(undo, None, cx);
        }
    }

    pub(crate) fn redo_live_canvas(&mut self, cx: &mut Context<Self>) {
        if let Some(step) = self.live_artifacts.canvas_redo.pop() {
            let redo = step.redo.clone();
            self.live_artifacts.canvas_undo.push(step);
            self.send_live_canvas_ops(redo, None, cx);
        }
    }

    pub(crate) fn start_add_live_canvas_note(
        &mut self,
        kind: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ph = self.theme.tr("Write note text…", "输入便签/标注文字…");
        let entity = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
        let sub = cx.subscribe_in(
            &entity,
            window,
            |this, state, event: &InputEvent, _window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                    this.submit_add_live_canvas_note(cx);
                }
                _ => {}
            },
        );
        self.live_artifacts.subscriptions.push(sub);
        self.live_artifacts.canvas_note_draft = Some(CanvasNoteDraft {
            kind: kind.to_owned(),
            color: if kind == "sticky" {
                "yellow".into()
            } else {
                "ink".into()
            },
            input: entity,
        });
        cx.notify();
    }

    pub(crate) fn submit_add_live_canvas_note(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.live_artifacts.canvas_note_draft.clone() else {
            return;
        };
        let text = draft.input.read(cx).value().trim().to_owned();
        if text.is_empty() {
            return;
        }
        let canvas_id = self
            .live_artifacts
            .selected_canvas_id
            .clone()
            .unwrap_or_else(|| "default".into());
        let seq = self.live_artifacts.canvas_client_seq.saturating_add(1);
        let note_id = format!("n_gpui_{seq}");
        let obj = if draft.kind == "text" {
            json!({
                "type": "note",
                "id": note_id,
                "canvas": canvas_id,
                "kind": "text",
                "color": draft.color,
                "locked": false,
                "by": Value::Null,
                "x": 80,
                "y": 80,
                "text": text,
                "size": 16,
            })
        } else {
            json!({
                "type": "note",
                "id": note_id,
                "canvas": canvas_id,
                "kind": "sticky",
                "color": draft.color,
                "locked": false,
                "by": Value::Null,
                "x": 80,
                "y": 80,
                "width": 220,
                "text": text,
                "done": false,
            })
        };
        self.live_artifacts.canvas_note_draft = None;
        self.send_live_canvas_ops(
            vec![json!({ "op": "add", "object": obj })],
            Some(vec![json!({ "op": "remove", "id": note_id })]),
            cx,
        );
    }

    pub(crate) fn add_live_canvas_sheet(&mut self, cx: &mut Context<Self>) {
        let count = match self.live_artifacts.detail.as_ref().map(|d| &d.content) {
            Some(ArtifactContent::Canvas(ov)) => ov.canvases.len() + 1,
            _ => 1,
        };
        let sheet_id = format!("c_gpui_{}", self.live_artifacts.canvas_client_seq + 1);
        let name = if self.theme.zh {
            format!("页面 {count}")
        } else {
            format!("Page {count}")
        };
        self.send_live_canvas_ops(
            vec![json!({ "op": "add", "object": { "type": "canvas", "id": sheet_id, "name": name } })],
            Some(vec![json!({ "op": "remove", "id": sheet_id })]),
            cx,
        );
    }

    pub(crate) fn nudge_live_canvas_page(
        &mut self,
        page: &CanvasPage,
        dx: i64,
        dy: i64,
        dw: i64,
        dh: i64,
        cx: &mut Context<Self>,
    ) {
        let mut ops = Vec::new();
        let mut undo = Vec::new();
        if dx != 0 {
            ops.push(json!({ "op": "set", "id": page.id, "key": "x", "value": page.x + dx }));
            undo.push(json!({ "op": "set", "id": page.id, "key": "x", "value": page.x }));
        }
        if dy != 0 {
            ops.push(json!({ "op": "set", "id": page.id, "key": "y", "value": page.y + dy }));
            undo.push(json!({ "op": "set", "id": page.id, "key": "y", "value": page.y }));
        }
        if dw != 0 {
            let next_w = ((page.width as i64) + dw).clamp(64, 8000);
            ops.push(json!({ "op": "set", "id": page.id, "key": "width", "value": next_w }));
            undo.push(json!({ "op": "set", "id": page.id, "key": "width", "value": page.width }));
        }
        if dh != 0 {
            let next_h = ((page.height as i64) + dh).clamp(64, 8000);
            ops.push(json!({ "op": "set", "id": page.id, "key": "height", "value": next_h }));
            undo.push(json!({ "op": "set", "id": page.id, "key": "height", "value": page.height }));
        }
        self.send_live_canvas_ops(ops, Some(undo), cx);
    }

    pub(crate) fn toggle_live_canvas_page_lock(
        &mut self,
        page: &CanvasPage,
        cx: &mut Context<Self>,
    ) {
        let next = !page.locked;
        self.send_live_canvas_ops(
            vec![json!({ "op": "set", "id": page.id, "key": "locked", "value": next })],
            Some(vec![
                json!({ "op": "set", "id": page.id, "key": "locked", "value": page.locked }),
            ]),
            cx,
        );
    }

    pub(crate) fn remove_live_canvas_page(&mut self, page_id: String, cx: &mut Context<Self>) {
        self.send_live_canvas_ops(vec![json!({ "op": "remove", "id": page_id })], None, cx);
    }

    pub(crate) fn start_rename_live_canvas_item(
        &mut self,
        target_id: String,
        current_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ph = self.theme.tr("Name", "名称");
        let entity = cx.new(|cx| {
            let mut inp = InputState::new(window, cx).placeholder(ph);
            inp.set_value(current_name, window, cx);
            inp
        });
        let sub = cx.subscribe_in(
            &entity,
            window,
            |this, state, event: &InputEvent, _window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                    this.submit_rename_live_canvas_item(cx);
                }
                _ => {}
            },
        );
        self.live_artifacts.subscriptions.push(sub);
        self.live_artifacts.canvas_rename_draft = Some(CanvasRenameDraft {
            target_id,
            input: entity,
        });
        cx.notify();
    }

    pub(crate) fn submit_rename_live_canvas_item(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.live_artifacts.canvas_rename_draft.take() else {
            return;
        };
        let next = draft.input.read(cx).value().trim().to_owned();
        if next.is_empty() {
            cx.notify();
            return;
        }
        self.send_live_canvas_ops(
            vec![json!({ "op": "set", "id": draft.target_id, "key": "name", "value": next })],
            None,
            cx,
        );
    }

    pub(crate) fn toggle_live_canvas_note_done(
        &mut self,
        note: &CanvasNote,
        cx: &mut Context<Self>,
    ) {
        if note.kind != "sticky" {
            return;
        }
        let next = !note.done;
        self.send_live_canvas_ops(
            vec![json!({ "op": "set", "id": note.id, "key": "done", "value": next })],
            Some(vec![
                json!({ "op": "set", "id": note.id, "key": "done", "value": note.done }),
            ]),
            cx,
        );
    }

    pub(crate) fn cycle_live_canvas_note_color(
        &mut self,
        note: &CanvasNote,
        cx: &mut Context<Self>,
    ) {
        let idx = CANVAS_NOTE_COLORS
            .iter()
            .position(|c| *c == note.color)
            .unwrap_or(0);
        let next = CANVAS_NOTE_COLORS[(idx + 1) % CANVAS_NOTE_COLORS.len()];
        self.send_live_canvas_ops(
            vec![json!({ "op": "set", "id": note.id, "key": "color", "value": next })],
            Some(vec![
                json!({ "op": "set", "id": note.id, "key": "color", "value": note.color }),
            ]),
            cx,
        );
    }

    pub(crate) fn remove_live_canvas_note(&mut self, note_id: String, cx: &mut Context<Self>) {
        self.send_live_canvas_ops(vec![json!({ "op": "remove", "id": note_id })], None, cx);
    }

    // --- Direct Typed Content Editing (`writeContent` -> `artifacts.runtime` content.write) ---

    pub(crate) fn start_live_document_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.live_artifacts.doc_edit.is_some() || self.live_artifacts.is_action_busy() {
            return;
        }
        let Some(detail) = self.live_artifacts.detail.as_ref() else {
            return;
        };
        if !detail.can_edit() {
            return;
        }
        let Some(source) = editor_source(&detail.content) else {
            return;
        };
        let (labels, ph) = if let ArtifactContent::Diagram { pages, .. } = &detail.content {
            let page = self
                .live_artifacts
                .selected_sheet
                .min(pages.len().saturating_sub(1));
            (
                DiagramLabels::new(source, page),
                self.theme.tr("Edit diagram…", "编辑图…"),
            )
        } else {
            (None, self.theme.tr("Edit Markdown…", "编辑 Markdown 文档…"))
        };
        let initial = labels
            .as_ref()
            .map_or(source, |form| form.text(0))
            .to_owned();
        let input = editor_input(initial, ph, labels.is_some(), window, cx);
        self.live_artifacts.doc_edit = Some(DocumentEditDraft {
            base_version: detail.version,
            original: input.read(cx).text().clone(),
            diagram: labels.as_ref().map(|form| form.source.clone()),
            input,
            labels,
        });
        self.live_artifacts.action_error = None;
        cx.notify();
    }

    pub(crate) fn select_live_diagram_field(
        &mut self,
        field: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_artifacts.is_action_busy() {
            return;
        }
        let Some(draft) = self.live_artifacts.doc_edit.as_mut() else {
            return;
        };
        if draft.input.read(cx).is_composing() {
            return;
        }
        let Some(original) = &draft.diagram else {
            self.live_artifacts.action_error = Some("invalid_entry".into());
            cx.notify();
            return;
        };
        let text = draft.input.read(cx).text().to_string();
        let value = if let Some(index) = field {
            let form = if let Some(form) = &mut draft.labels {
                if index >= form.len || form.active == index {
                    return;
                }
                form.apply(text);
                form
            } else {
                let Some(form) = DiagramLabels::new(&text, self.live_artifacts.selected_sheet)
                else {
                    self.live_artifacts.action_error = Some("invalid_entry".into());
                    cx.notify();
                    return;
                };
                if index >= form.len {
                    return;
                }
                draft.labels.insert(form)
            };
            let value = form.activate(index, original);
            draft.original = Rope::from(form.text(index));
            value
        } else {
            let Some(mut form) = draft.labels.take() else {
                return;
            };
            form.apply(text);
            draft.original = Rope::from(diagram_source(original));
            diagram_source(&form.source)
        };
        draft.input = editor_input(
            value,
            self.theme.tr("Edit diagram…", "编辑图…"),
            field.is_some(),
            window,
            cx,
        );
        self.live_artifacts.action_error = None;
        cx.notify();
    }

    pub(crate) fn submit_live_document_edit(&mut self, cx: &mut Context<Self>) {
        if self.live_artifacts.is_action_busy() {
            return;
        }
        let Some(draft) = self.live_artifacts.doc_edit.as_ref() else {
            return;
        };
        if draft.input.read(cx).is_composing() {
            return;
        }
        let mut text = draft.input.read(cx).text().to_string();
        if let Some(mut form) = draft.labels.clone() {
            form.apply(text);
            text = form.source.to_string();
        }
        let base_version = draft.base_version;
        self.send_live_write_content(base_version, text, cx);
    }

    pub(crate) fn start_live_slide_edit(
        &mut self,
        slide_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_artifacts.is_action_busy() || self.artifact_navigation_blocked(cx) {
            return;
        }
        let Some(detail) = self.live_artifacts.detail.as_ref().filter(|d| d.can_edit()) else {
            return;
        };
        let ArtifactContent::Slides {
            slides,
            raw_json: Some(raw),
            ..
        } = &detail.content
        else {
            return;
        };
        let Some(slide) = slides.get(slide_index) else {
            return;
        };
        let base_version = detail.version;
        let Some(doc) = serde_json::from_str::<Value>(raw).ok() else {
            self.live_artifacts.action_error = Some("invalid_entry".into());
            cx.notify();
            return;
        };
        let source = &doc["slides"][slide_index];
        if !source.is_object() || slide.index != slide_index + 1 {
            self.live_artifacts.action_error = Some("invalid_entry".into());
            cx.notify();
            return;
        }
        let [title, subtitle, bullets, notes] = slide_fields(source);
        let quote = slide.layout == "quote";
        let t = self.theme;
        let title_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(if quote {
                    t.tr("Quote", "引文")
                } else {
                    t.tr("Slide title", "幻灯片标题")
                })
                .default_value(title)
        });
        let subtitle_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(if quote {
                    t.tr("Attribution", "出处")
                } else {
                    t.tr("Subtitle", "副标题")
                })
                .default_value(subtitle)
        });
        let bullets_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 8)
                .submit_on_enter(false)
                .indent_with_tab(false)
                .placeholder(t.tr("One bullet per line", "每行一条要点"))
                .default_value(bullets)
        });
        let notes_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 6)
                .submit_on_enter(false)
                .indent_with_tab(false)
                .placeholder(t.tr("Speaker notes", "演讲者备注"))
                .default_value(notes)
        });
        self.live_artifacts.slide_edit = Some(SlideEditDraft {
            base_version,
            slide_index,
            selected_after_write: None,
            show_title: slide.layout != "blank" || placed_title(source).is_some(),
            show_subtitle: matches!(slide.layout.as_str(), "title" | "section" | "quote"),
            show_bullets: slide.layout == "bullets",
            original: [
                title_input.read(cx).text().clone(),
                subtitle_input.read(cx).text().clone(),
                bullets_input.read(cx).text().clone(),
                notes_input.read(cx).text().clone(),
            ],
            title_input,
            subtitle_input,
            bullets_input,
            notes_input,
        });
        self.live_artifacts.action_error = None;
        cx.notify();
    }

    pub(crate) fn submit_live_slide_edit(&mut self, cx: &mut Context<Self>) {
        let (Some(detail), Some(draft)) = (
            self.live_artifacts.detail.as_ref(),
            self.live_artifacts.slide_edit.as_ref(),
        ) else {
            return;
        };
        if self.live_artifacts.is_action_busy() || draft.composing(cx) {
            return;
        }
        let ArtifactContent::Slides {
            raw_json: Some(raw),
            ..
        } = &detail.content
        else {
            self.live_artifacts.action_error = Some("operation_restricted".into());
            cx.notify();
            return;
        };
        let [title, subtitle, bullets, notes] = draft.values(cx).map(ToString::to_string);
        let Some(next_json) =
            patch_slide_json(raw, draft.slide_index, &title, &subtitle, &bullets, &notes)
        else {
            self.live_artifacts.action_error = Some("invalid_request".into());
            cx.notify();
            return;
        };
        let base_version = draft.base_version;
        if let Some(draft) = &mut self.live_artifacts.slide_edit {
            draft.selected_after_write = None;
        }
        self.send_live_write_content(base_version, next_json, cx);
    }

    pub(crate) fn mutate_live_slides_structure(
        &mut self,
        op: &str,
        slide_index: usize,
        cx: &mut Context<Self>,
    ) {
        if self.live_artifacts.is_action_busy() || self.artifact_navigation_blocked(cx) {
            return;
        }
        let Some(detail) = self.live_artifacts.detail.as_ref() else {
            return;
        };
        if !detail.can_edit() {
            return;
        }
        let ArtifactContent::Slides {
            raw_json: Some(raw),
            ..
        } = &detail.content
        else {
            return;
        };
        let Some((next_json, next_idx)) = mutate_deck_slides_json(raw, op, slide_index) else {
            return;
        };
        if self.send_live_write_content(detail.version, next_json, cx)
            && let Some(draft) = &mut self.live_artifacts.slide_edit
        {
            draft.selected_after_write = Some(next_idx);
        }
    }

    pub(crate) fn start_live_sheet_cell_edit(
        &mut self,
        sheet_index: usize,
        row: usize,
        col: usize,
        current_value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_artifacts.is_action_busy() {
            return;
        }
        let address = format!("{}{}", col_index_to_letters(col), row + 1);
        if let Some(draft) = &self.live_artifacts.sheet_cell_edit
            && draft.sheet_index == sheet_index
            && draft.address == address
        {
            draft.input.update(cx, |input, cx| input.focus(window, cx));
            return;
        }
        if self.artifact_navigation_blocked(cx) {
            return;
        }
        let Some(detail) = self.live_artifacts.detail.as_ref() else {
            return;
        };
        if !detail.can_edit() {
            return;
        }
        let ArtifactContent::Sheet {
            raw_json: Some(raw),
            ..
        } = &detail.content
        else {
            return;
        };
        let Some(current_value) = sheet_cell_text(raw, sheet_index, &address, current_value) else {
            self.live_artifacts.action_error = Some("invalid_entry".into());
            cx.notify();
            return;
        };
        let base_version = detail.version;
        let ph = self.theme.tr(
            "Value or formula (=SUM(A1:A5))",
            "单元格值或公式（如 =SUM(A1:A5)）",
        );
        let entity = cx.new(|cx| {
            let mut inp = InputState::new(window, cx).placeholder(ph);
            inp.set_value(current_value, window, cx);
            inp
        });
        entity.update(cx, |input, cx| input.focus(window, cx));
        cx.subscribe_in(&entity, window, |this, state, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) && !state.read(cx).is_composing() {
                this.submit_live_sheet_cell_edit(cx);
            }
        })
        .detach();
        self.live_artifacts.sheet_cell_edit = Some(SheetCellEditDraft {
            base_version,
            sheet_index,
            address,
            original: entity.read(cx).text().clone(),
            input: entity,
        });
        self.live_artifacts.action_error = None;
        cx.notify();
    }

    pub(crate) fn submit_live_sheet_cell_edit(&mut self, cx: &mut Context<Self>) {
        let (Some(detail), Some(draft)) = (
            self.live_artifacts.detail.as_ref(),
            self.live_artifacts.sheet_cell_edit.as_ref(),
        ) else {
            return;
        };
        if self.live_artifacts.is_action_busy() || draft.input.read(cx).is_composing() {
            return;
        }
        if draft.input.read(cx).text() == &draft.original {
            return;
        }
        let ArtifactContent::Sheet {
            raw_json: Some(raw),
            ..
        } = &detail.content
        else {
            self.live_artifacts.action_error = Some("operation_restricted".into());
            cx.notify();
            return;
        };
        let val = draft.input.read(cx).text().to_string();
        let Some(next_json) = patch_sheet_cell_json(raw, draft.sheet_index, &draft.address, &val)
        else {
            self.live_artifacts.action_error = Some("invalid_request".into());
            cx.notify();
            return;
        };
        let base_version = draft.base_version;
        self.send_live_write_content(base_version, next_json, cx);
    }

    fn send_live_write_content(
        &mut self,
        base_version: u64,
        text: String,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.live_artifacts.is_action_busy() || !self.services_ready() {
            return false;
        }
        let Some(art_id) = self
            .live_artifacts
            .detail
            .as_ref()
            .map(|d| d.summary.id.clone())
        else {
            return false;
        };
        let row_id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            row_id,
            json!({
                "action": "writeContent",
                "id": art_id,
                "baseVersion": base_version,
                "text": text,
            }),
            cx,
        ) {
            self.live_artifacts.action_in_flight = Some(PendingAction {
                token,
                row_id,
                kind: ActionKind::WriteContent { id: art_id },
            });
            self.live_artifacts.action_error = None;
            cx.notify();
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagram_field_and_source_round_trips_keep_changes_until_reverted() {
        let original = json!({"pages":[{"name":"Home", "nodes":[{"id":"a","text":"Old"}],
            "edges":[{"from":"a","to":"a"}]}]});
        let mut form = DiagramLabels::new(&original.to_string(), 0).unwrap();
        assert_eq!(form.activate(1, &original), "Old");
        assert!(!form.other_changes);
        form.apply("New".into());
        assert_eq!(form.activate(2, &original), "");
        assert!(form.other_changes);
        form.apply("Loop".into());
        let source = diagram_source(&form.source);
        assert_ne!(source, diagram_source(&original));
        let mut reopened = DiagramLabels::new(&source, 0).unwrap();
        assert_eq!(reopened.activate(1, &original), "New");
        assert!(reopened.other_changes);
        reopened.apply("Old".into());
        assert_eq!(reopened.activate(2, &original), "Loop");
        assert!(!reopened.other_changes);
        assert_eq!(reopened.text(2), "");
        reopened.apply(String::new());
        assert_eq!(reopened.source, original);
        assert_eq!(diagram_source(&reopened.source), diagram_source(&original));
    }

    #[test]
    fn slide_edits_keep_unmodified_fields_and_nested_points() {
        let deck = json!({"slides":[{"layout":"bullets","title":"Old",
            "bullets":[{"text":"Parent", "bullets":["Child"]},"Other"],
            "notes":" Keep whitespace\n","elements":[{"type":"text","text":"Overlay"}]}]});
        let [_, _, bullets, notes] = slide_fields(&deck["slides"][0]);
        assert_eq!(bullets, "Parent\n  • Child\nOther");
        let next = patch_slide_json(&deck.to_string(), 0, "New", "", &bullets, &notes).unwrap();
        let mut expected = deck;
        expected["slides"][0]["title"] = json!("New");
        assert_eq!(serde_json::from_str::<Value>(&next).unwrap(), expected);
        let changed = patch_slide_json(
            &next,
            0,
            "New",
            "",
            &bullets.replace("Other", "Last"),
            &notes,
        )
        .unwrap();
        expected["slides"][0]["bullets"][1] = json!("Last");
        assert_eq!(serde_json::from_str::<Value>(&changed).unwrap(), expected);
    }

    #[test]
    fn placed_titles_and_quotes_are_edited_in_their_original_slots() {
        let mut deck = json!({"slides":[
            {"layout":"blank","elements":[{"type":"text","role":"title","x":8,"text":"A\nB"}]},
            {"layout":"quote","quote":"Example","attribution":"Author"}
        ]});
        let [title, ..] = slide_fields(&deck["slides"][0]);
        let saved = patch_slide_json(&deck.to_string(), 0, &title, "", "", "Note").unwrap();
        deck["slides"][0]["notes"] = json!("Note");
        assert_eq!(serde_json::from_str::<Value>(&saved).unwrap(), deck);
        let renamed = patch_slide_json(&saved, 0, "Header", "", "", "Note").unwrap();
        deck["slides"][0]["elements"][0]["text"] = json!("Header");
        assert_eq!(serde_json::from_str::<Value>(&renamed).unwrap(), deck);
        let updated = patch_slide_json(&renamed, 1, "Revised", "Editor", "", "").unwrap();
        deck["slides"][1]["quote"] = json!("Revised");
        deck["slides"][1]["attribution"] = json!("Editor");
        assert_eq!(serde_json::from_str::<Value>(&updated).unwrap(), deck);
    }

    #[test]
    fn sheet_edits_offer_the_formula_and_preserve_style_without_stale_results() {
        let book =
            json!({"sheets":[{"cells":{"A1":{"f":"=B1+1","v":4,"s":{"bold":true}}}}]}).to_string();
        assert_eq!(
            sheet_cell_text(&book, 0, "A1", "4".into()).as_deref(),
            Some("=B1+1")
        );
        for (input, expected) in [
            ("=B1+2", json!({"f":"=B1+2","s":{"bold":true}})),
            ("9", json!({"v":9.0,"s":{"bold":true}})),
            ("", json!({"s":{"bold":true}})),
        ] {
            let next = patch_sheet_cell_json(&book, 0, "A1", input).unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(&next).unwrap()["sheets"][0]["cells"]["A1"],
                expected
            );
        }
    }

    #[test]
    fn typed_drafts_only_start_from_complete_editable_sources() {
        for truncated in [true, false] {
            let content = serde_json::from_value(json!({
                "kind": "document", "markdown": "# Summary", "truncated": truncated,
                "imageCount": 0,
            }))
            .unwrap();
            assert_eq!(editor_source(&content), (!truncated).then_some("# Summary"));
        }
        for raw in [None, Some(r#"{"pages":[]}"#)] {
            let content = serde_json::from_value(json!({
                "kind": "diagram", "pages": [], "rawJson": raw,
            }))
            .unwrap();
            assert_eq!(editor_source(&content), raw);
        }
    }

    #[test]
    fn diagram_labels_keep_adjacent_pages_and_node_and_edge_properties() {
        let source = json!({
            "pages": [
                {"id": "p0", "name": "First", "nodes": []},
                {"id": "p1", "name": "Second", "nodes": [
                    {"id":"a", "shape":"step", "text":"Old", "color":"blue", "x": 4, "y": 6},
                    {"id":"b", "shape":"decision", "text":"OK?"},
                ],"edges":[{"from":"a","to":"b","route":"curve"}]}
            ]
        });
        let text = source.to_string();
        assert!(DiagramLabels::new("{}", 0).is_none());
        assert!(DiagramLabels::new(&text, 2).is_none());
        assert_eq!(DiagramLabels::new(&text, 0).unwrap().len, 1);
        let mut form = DiagramLabels::new(&text, 1).unwrap();
        assert_eq!(form.len, 4);
        assert_eq!(form.text(0), "Second");
        assert_eq!(form.text(3), "");
        form.apply("Release".into());
        form.active = 1;
        form.apply("Review".into());
        form.active = 3;
        form.apply("Next".into());
        let mut expected = source;
        expected["pages"][1]["name"] = json!("Release");
        expected["pages"][1]["nodes"][0]["text"] = json!("Review");
        expected["pages"][1]["edges"][0]["text"] = json!("Next");
        assert_eq!(form.source, expected);
        let reopened = DiagramLabels::new(&form.source.to_string(), 1).unwrap();
        assert_eq!(
            (reopened.text(0), reopened.text(1), reopened.text(3)),
            ("Release", "Review", "Next")
        );
    }
}
