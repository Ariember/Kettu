//! Interactive editing controllers for live artifacts:
//! - HTML page inspection, `artifacts.setParams`, and `artifacts.editElement`
//! - Live Canvas editing (`artifacts.canvasOps`, `artifacts.canvasConvert`, undo/redo)
//! - Direct typed-artifact editing via `writeContent` (`artifacts.runtime` `content.write`)
//!   for Documents (Markdown), Slides (Deck JSON), and Sheets (Workbook JSON).
use std::collections::BTreeMap;

use gpui::{AppContext as _, Context, Entity, Window};
use gpui_component::input::{InputEvent, InputState, TextareaState};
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
}

#[derive(Clone, Debug)]
pub(crate) struct SlideEditDraft {
    pub(crate) base_version: u64,
    pub(crate) slide_index: usize,
    pub(crate) title_input: Entity<InputState>,
    pub(crate) subtitle_input: Entity<InputState>,
    pub(crate) bullets_input: Entity<TextareaState>,
    pub(crate) notes_input: Entity<TextareaState>,
}

#[derive(Clone, Debug)]
pub(crate) struct SheetCellEditDraft {
    pub(crate) base_version: u64,
    pub(crate) sheet_index: usize,
    pub(crate) address: String,
    pub(crate) input: Entity<InputState>,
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

pub(crate) fn patch_slide_json(
    raw_json: &str,
    slide_index: usize,
    title: &str,
    subtitle: &str,
    bullets_text: &str,
    notes: &str,
) -> Option<String> {
    let mut doc: Value = serde_json::from_str(raw_json).ok()?;
    let slides = doc.get_mut("slides")?.as_array_mut()?;
    let slide = slides.get_mut(slide_index)?.as_object_mut()?;
    if title.trim().is_empty() {
        slide.remove("title");
    } else {
        slide.insert("title".into(), json!(title.trim()));
    }
    if subtitle.trim().is_empty() {
        slide.remove("subtitle");
    } else {
        slide.insert("subtitle".into(), json!(subtitle.trim()));
    }
    let layout = slide
        .get("layout")
        .and_then(Value::as_str)
        .unwrap_or("bullets")
        .to_owned();
    if layout == "bullets" || slide.contains_key("bullets") {
        let bullets: Vec<Value> = bullets_text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(|l| json!(l))
            .collect();
        slide.insert("bullets".into(), Value::Array(bullets));
    }
    if notes.trim().is_empty() {
        slide.remove("notes");
    } else {
        slide.insert("notes".into(), json!(notes.trim()));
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

pub(crate) fn patch_sheet_cell_json(
    raw_json: &str,
    sheet_index: usize,
    address: &str,
    raw_value: &str,
) -> Option<String> {
    let mut doc: Value = serde_json::from_str(raw_json).ok()?;
    let sheets = doc.get_mut("sheets")?.as_array_mut()?;
    let sheet = sheets.get_mut(sheet_index)?.as_object_mut()?;
    if !sheet.get("cells").is_some_and(Value::is_object) {
        sheet.insert("cells".into(), json!({}));
    }
    let cells = sheet.get_mut("cells")?.as_object_mut()?;
    let trimmed = raw_value.trim();
    if trimmed.is_empty() {
        cells.remove(address);
    } else if trimmed.starts_with('=') {
        cells.insert(address.into(), json!({ "f": trimmed }));
    } else if let Ok(num) = trimmed.parse::<f64>()
        && num.is_finite()
    {
        cells.insert(address.into(), json!(num));
    } else if trimmed.eq_ignore_ascii_case("true") {
        cells.insert(address.into(), json!(true));
    } else if trimmed.eq_ignore_ascii_case("false") {
        cells.insert(address.into(), json!(false));
    } else {
        cells.insert(address.into(), json!(raw_value));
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
        let Some(detail) = self.live_artifacts.detail.as_ref() else {
            return;
        };
        if detail.summary.deleted_at.is_some() || detail.version < detail.latest_version {
            return;
        }
        let ArtifactContent::Document { markdown, .. } = &detail.content else {
            return;
        };
        let initial = markdown.clone();
        let base_version = detail.latest_version;
        let ph = self.theme.tr("Edit Markdown…", "直接编辑 Markdown 文档…");
        let entity = cx.new(|cx| {
            let mut inp = TextareaState::new(window, cx)
                .auto_grow(8, 24)
                .submit_on_enter(false)
                .indent_with_tab(false)
                .placeholder(ph);
            inp.set_value(initial, window, cx);
            inp
        });
        let sub = cx.subscribe_in(&entity, window, |_, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        self.live_artifacts.subscriptions.push(sub);
        self.live_artifacts.doc_edit = Some(DocumentEditDraft {
            base_version,
            input: entity,
        });
        self.live_artifacts.action_error = None;
        cx.notify();
    }

    pub(crate) fn submit_live_document_edit(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.live_artifacts.doc_edit.as_ref() else {
            return;
        };
        let text = draft.input.read(cx).value().to_string();
        let base_version = draft.base_version;
        self.send_live_write_content(base_version, text, cx);
    }

    pub(crate) fn start_live_slide_edit(
        &mut self,
        slide_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(detail) = self.live_artifacts.detail.as_ref() else {
            return;
        };
        if detail.summary.deleted_at.is_some() || detail.version < detail.latest_version {
            return;
        }
        let ArtifactContent::Slides { slides, .. } = &detail.content else {
            return;
        };
        let Some(slide) = slides.get(slide_index) else {
            return;
        };
        let base_version = detail.latest_version;
        let title_val = slide.title.clone().unwrap_or_default();
        let subtitle_val = slide.subtitle.clone().unwrap_or_default();
        let bullets_val = slide.bullets.join("\n");
        let notes_val = slide.notes.clone().unwrap_or_default();
        let make_line = |this: &mut Self,
                         initial: String,
                         ph: &'static str,
                         window: &mut Window,
                         cx: &mut Context<Self>| {
            let entity = cx.new(|cx| {
                let mut inp = InputState::new(window, cx).placeholder(ph);
                if !initial.is_empty() {
                    inp.set_value(initial, window, cx);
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
        let make_area = |this: &mut Self,
                         initial: String,
                         ph: &'static str,
                         min_rows: usize,
                         max_rows: usize,
                         window: &mut Window,
                         cx: &mut Context<Self>| {
            let entity = cx.new(|cx| {
                let mut inp = TextareaState::new(window, cx)
                    .auto_grow(min_rows, max_rows)
                    .submit_on_enter(false)
                    .indent_with_tab(false)
                    .placeholder(ph);
                if !initial.is_empty() {
                    inp.set_value(initial, window, cx);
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
        let title_ph = self.theme.tr("Slide title", "幻灯片标题");
        let subtitle_ph = self.theme.tr("Subtitle", "副标题");
        let bullets_ph = self.theme.tr("One bullet per line", "每行一条要点");
        let notes_ph = self.theme.tr("Speaker notes", "演讲者备注");
        let title_input = make_line(self, title_val, title_ph, window, cx);
        let subtitle_input = make_line(self, subtitle_val, subtitle_ph, window, cx);
        let bullets_input = make_area(self, bullets_val, bullets_ph, 3, 8, window, cx);
        let notes_input = make_area(self, notes_val, notes_ph, 2, 6, window, cx);
        self.live_artifacts.slide_edit = Some(SlideEditDraft {
            base_version,
            slide_index,
            title_input,
            subtitle_input,
            bullets_input,
            notes_input,
        });
        cx.notify();
    }

    pub(crate) fn submit_live_slide_edit(&mut self, cx: &mut Context<Self>) {
        let (Some(detail), Some(draft)) = (
            self.live_artifacts.detail.as_ref(),
            self.live_artifacts.slide_edit.as_ref(),
        ) else {
            return;
        };
        let ArtifactContent::Slides {
            raw_json: Some(raw),
            ..
        } = &detail.content
        else {
            self.live_artifacts.action_error = Some("operation_restricted".into());
            cx.notify();
            return;
        };
        let title = draft.title_input.read(cx).value().to_string();
        let subtitle = draft.subtitle_input.read(cx).value().to_string();
        let bullets = draft.bullets_input.read(cx).value().to_string();
        let notes = draft.notes_input.read(cx).value().to_string();
        let Some(next_json) =
            patch_slide_json(raw, draft.slide_index, &title, &subtitle, &bullets, &notes)
        else {
            self.live_artifacts.action_error = Some("invalid_request".into());
            cx.notify();
            return;
        };
        let base_version = draft.base_version;
        self.send_live_write_content(base_version, next_json, cx);
    }

    pub(crate) fn mutate_live_slides_structure(
        &mut self,
        op: &str,
        slide_index: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(detail) = self.live_artifacts.detail.as_ref() else {
            return;
        };
        if detail.summary.deleted_at.is_some() || detail.version < detail.latest_version {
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
        self.live_artifacts.selected_slide = next_idx;
        self.live_artifacts.slide_edit = None;
        self.send_live_write_content(detail.latest_version, next_json, cx);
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
        let Some(detail) = self.live_artifacts.detail.as_ref() else {
            return;
        };
        if detail.summary.deleted_at.is_some() || detail.version < detail.latest_version {
            return;
        }
        let base_version = detail.latest_version;
        let address = format!("{}{}", col_index_to_letters(col), row + 1);
        let ph = self.theme.tr(
            "Value or formula (=SUM(A1:A5))",
            "单元格值或公式（如 =SUM(A1:A5)）",
        );
        let entity = cx.new(|cx| {
            let mut inp = InputState::new(window, cx).placeholder(ph);
            inp.set_value(current_value, window, cx);
            inp
        });
        let sub = cx.subscribe_in(
            &entity,
            window,
            |this, state, event: &InputEvent, _window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                    this.submit_live_sheet_cell_edit(cx);
                }
                _ => {}
            },
        );
        self.live_artifacts.subscriptions.push(sub);
        self.live_artifacts.sheet_cell_edit = Some(SheetCellEditDraft {
            base_version,
            sheet_index,
            address,
            input: entity,
        });
        cx.notify();
    }

    pub(crate) fn submit_live_sheet_cell_edit(&mut self, cx: &mut Context<Self>) {
        let (Some(detail), Some(draft)) = (
            self.live_artifacts.detail.as_ref(),
            self.live_artifacts.sheet_cell_edit.as_ref(),
        ) else {
            return;
        };
        let ArtifactContent::Sheet {
            raw_json: Some(raw),
            ..
        } = &detail.content
        else {
            self.live_artifacts.action_error = Some("operation_restricted".into());
            cx.notify();
            return;
        };
        let val = draft.input.read(cx).value().to_string();
        let Some(next_json) = patch_sheet_cell_json(raw, draft.sheet_index, &draft.address, &val)
        else {
            self.live_artifacts.action_error = Some("invalid_request".into());
            cx.notify();
            return;
        };
        let base_version = draft.base_version;
        self.send_live_write_content(base_version, next_json, cx);
    }

    fn send_live_write_content(&mut self, base_version: u64, text: String, cx: &mut Context<Self>) {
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
        }
    }
}
