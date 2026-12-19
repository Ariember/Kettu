use std::collections::HashMap;

use gpui::{
    App, Context, Div, Entity, FontWeight, InteractiveElement as _, MouseButton,
    ParentElement as _, Role, StatefulInteractiveElement as _, Styled as _, Subscription, div,
    prelude::FluentBuilder as _, px,
};
use gpui_component::input::InputState;
use serde::Deserialize;
use serde_json::{Map, Number, Value};

use crate::{
    Workbench,
    ui::{Theme, col, icon, row},
};

use super::{
    State,
    genui_chart::{effective_chart_value, format_chart_answer},
    genui_table::{effective_table_value, format_table_answer},
    view::{RenderOpts, note_editor},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum GenUiMode {
    Spec,
    Html,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum GenUiInteraction {
    Passive,
    Blocking,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum GenUiFieldKind {
    Switch,
    Select,
    Segmented,
    RadioGroup,
    CheckboxGroup,
    TextInput,
    NumberInput,
    Slider,
    DatePicker,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct GenUiOption {
    pub value: String,
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub(crate) enum GenUiValue {
    Bool(bool),
    Number(Number),
    String(String),
    List(Vec<String>),
    Null,
}

impl GenUiValue {
    pub(crate) fn to_json(&self) -> Value {
        match self {
            Self::Bool(b) => Value::Bool(*b),
            Self::Number(n) => Value::Number(n.clone()),
            Self::String(s) => Value::String(s.clone()),
            Self::List(items) => Value::Array(items.iter().cloned().map(Value::String).collect()),
            Self::Null => Value::Null,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GenUiTabScope {
    pub group_id: String,
    pub tab_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GenUiTabOption {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GenUiTabGroup {
    pub id: String,
    pub default_tab: String,
    #[serde(default)]
    pub tabs: Vec<GenUiTabOption>,
    #[serde(default)]
    pub tab_scope: Vec<GenUiTabScope>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GenUiInfoRow {
    pub label: String,
    pub value: String,
    #[serde(default)]
    pub warning: Option<String>,
    #[serde(default)]
    pub mono: bool,
    #[serde(default)]
    pub tab_scope: Vec<GenUiTabScope>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GenUiField {
    pub key: String,
    pub kind: GenUiFieldKind,
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub placeholder: Option<String>,
    #[serde(default)]
    pub options: Vec<GenUiOption>,
    #[serde(default)]
    pub min: Option<Number>,
    #[serde(default)]
    pub max: Option<Number>,
    #[serde(default)]
    pub step: Option<Number>,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub max_length: Option<usize>,
    pub value: GenUiValue,
    #[serde(default)]
    pub tab_scope: Vec<GenUiTabScope>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum GenUiButtonVariant {
    Primary,
    Subtle,
    Ghost,
    Danger,
    #[serde(other)]
    SubtleFallback,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub(crate) enum GenUiScalar {
    Bool(bool),
    Number(Number),
    String(String),
    Null,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct GenUiCondition {
    pub key: String,
    #[serde(default)]
    pub eq: Option<GenUiScalar>,
    #[serde(default)]
    pub neq: Option<GenUiScalar>,
    #[serde(default)]
    pub truthy: Option<bool>,
    #[serde(rename = "in", default)]
    pub in_values: Option<Vec<GenUiScalar>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum GenUiTableSelectable {
    None,
    Single,
    Multi,
    #[serde(other)]
    Unknown,
}

fn default_table_selectable() -> GenUiTableSelectable {
    GenUiTableSelectable::None
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GenUiTableColumn {
    pub key: String,
    pub label: String,
    #[serde(default)]
    pub numeric: bool,
    #[serde(default)]
    pub sortable: bool,
    #[serde(default)]
    pub mono: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GenUiTableFilter {
    pub label: String,
    pub key: String,
    pub value: GenUiScalar,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GenUiTableRow {
    pub id: String,
    #[serde(default)]
    pub cells: HashMap<String, GenUiScalar>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GenUiTableSort {
    pub key: String,
    #[serde(default)]
    pub desc: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GenUiTable {
    pub id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub columns: Vec<GenUiTableColumn>,
    #[serde(default)]
    pub rows: Vec<GenUiTableRow>,
    #[serde(default)]
    pub searchable: bool,
    #[serde(default)]
    pub search_placeholder: Option<String>,
    #[serde(default)]
    pub filters: Vec<GenUiTableFilter>,
    #[serde(default = "default_table_selectable")]
    pub selectable: GenUiTableSelectable,
    #[serde(default)]
    pub bind_selection: Option<String>,
    #[serde(default)]
    pub default_sort: Option<GenUiTableSort>,
    #[serde(default)]
    pub value: Option<GenUiValue>,
    #[serde(default)]
    pub tab_scope: Vec<GenUiTabScope>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum GenUiChartType {
    Bar,
    Line,
    Donut,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum GenUiTone {
    Neutral,
    Accent,
    Ok,
    Warn,
    Danger,
    Fox,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GenUiChartPoint {
    pub label: String,
    pub value: Number,
    #[serde(default)]
    pub tone: Option<GenUiTone>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GenUiChart {
    pub id: String,
    #[serde(default)]
    pub title: Option<String>,
    pub chart_type: GenUiChartType,
    #[serde(default)]
    pub data: Vec<GenUiChartPoint>,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub bind_selected: Option<String>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub tab_scope: Vec<GenUiTabScope>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GenUiSubmitAction {
    pub action_id: String,
    pub label: String,
    #[serde(default = "default_variant")]
    pub variant: GenUiButtonVariant,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub disabled_when: Option<GenUiCondition>,
    #[serde(default)]
    pub tab_scope: Vec<GenUiTabScope>,
}

fn default_variant() -> GenUiButtonVariant {
    GenUiButtonVariant::Primary
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GenUiCard {
    pub mode: GenUiMode,
    pub interaction: GenUiInteraction,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub tab_groups: Vec<GenUiTabGroup>,
    #[serde(default)]
    pub info_rows: Vec<GenUiInfoRow>,
    #[serde(default)]
    pub fields: Vec<GenUiField>,
    #[serde(default)]
    pub tables: Vec<GenUiTable>,
    #[serde(default)]
    pub charts: Vec<GenUiChart>,
    #[serde(default)]
    pub submit_actions: Vec<GenUiSubmitAction>,
    #[serde(default)]
    pub can_save: bool,
    #[serde(default)]
    pub blocked_reasons: Vec<String>,
}

pub(crate) struct GenUiDraft {
    pub digest: String,
    pub values: HashMap<String, GenUiValue>,
    pub inputs: HashMap<String, Entity<InputState>>,
    pub input_subs: HashMap<String, Subscription>,
    pub dirty: bool,
}

pub(crate) fn effective_value(field: &GenUiField, draft: Option<&GenUiDraft>) -> GenUiValue {
    draft
        .and_then(|d| d.values.get(&field.key))
        .cloned()
        .unwrap_or_else(|| field.value.clone())
}

pub(crate) fn toggle_list_value(current: &GenUiValue, item: &str) -> Vec<String> {
    let mut list = match current {
        GenUiValue::List(items) => items.clone(),
        _ => Vec::new(),
    };
    if let Some(pos) = list.iter().position(|v| v == item) {
        list.remove(pos);
    } else {
        list.push(item.to_owned());
    }
    list
}

pub(crate) fn step_number(field: &GenUiField, current: &GenUiValue, delta: i8) -> Option<Number> {
    let cur = match current {
        GenUiValue::Number(n) => n.as_f64()?,
        _ => field.min.as_ref().and_then(Number::as_f64).unwrap_or(0.0),
    };
    let step = field
        .step
        .as_ref()
        .and_then(Number::as_f64)
        .filter(|s| *s > 0.0 && s.is_finite())
        .unwrap_or(1.0);
    let mut next = cur + step * f64::from(delta);
    if let Some(min) = field.min.as_ref().and_then(Number::as_f64) {
        next = next.max(min);
    }
    if let Some(max) = field.max.as_ref().and_then(Number::as_f64) {
        next = next.min(max);
    }
    if !next.is_finite() {
        return None;
    }
    let is_int_step = (step - step.round()).abs() < 1e-9 && (next - next.round()).abs() < 1e-9;
    if is_int_step {
        Some(Number::from(next.round() as i64))
    } else {
        let rounded = (next * 1_000.0).round() / 1_000.0;
        Number::from_f64(rounded)
    }
}

pub(crate) fn format_field_answer(field: &GenUiField, value: &GenUiValue, zh: bool) -> String {
    match value {
        GenUiValue::Bool(b) => {
            if *b {
                if zh { "开" } else { "On" }.to_owned()
            } else if zh {
                "关".to_owned()
            } else {
                "Off".to_owned()
            }
        }
        GenUiValue::Number(n) => match field.unit.as_deref() {
            Some(u) if !u.is_empty() => format!("{n} {u}"),
            _ => n.to_string(),
        },
        GenUiValue::String(s) => {
            if let Some(opt) = field.options.iter().find(|o| o.value == *s) {
                opt.label.clone()
            } else if s.trim().is_empty() {
                if zh { "（空）" } else { "(empty)" }.to_owned()
            } else {
                s.clone()
            }
        }
        GenUiValue::List(items) => {
            if items.is_empty() {
                return if zh { "（无）" } else { "(none)" }.to_owned();
            }
            items
                .iter()
                .map(|val| {
                    field
                        .options
                        .iter()
                        .find(|o| o.value == *val)
                        .map_or(val.as_str(), |o| o.label.as_str())
                })
                .collect::<Vec<_>>()
                .join(", ")
        }
        GenUiValue::Null => if zh { "（空）" } else { "(empty)" }.to_owned(),
    }
}

pub(super) fn interaction_hint(
    card: &GenUiCard,
    html_window_supported: bool,
    t: Theme,
) -> Option<&'static str> {
    match (card.mode, card.interaction) {
        (GenUiMode::Html, GenUiInteraction::Blocking) if html_window_supported => Some(t.tr(
            "Opens in an isolated offline window — review and confirm here before anything is sent to the agent.",
            "将在独立离线隔离窗口中打开 — 任何内容发送给智能体前都会在此完整展示并由你确认。",
        )),
        (GenUiMode::Html, GenUiInteraction::Passive | GenUiInteraction::Unknown)
            if html_window_supported =>
        {
            Some(t.tr(
                "Opens in an isolated offline window — review and confirm here before saving or submitting.",
                "将在独立离线隔离窗口中打开 — 保存或提交前都会在此完整展示并由你确认。",
            ))
        }
        (GenUiMode::Html, GenUiInteraction::Blocking) => Some(t.tr(
            "HTML preview is disabled here — review the plain fallback above or dismiss to continue.",
            "当前视图已禁用 HTML 执行 — 请阅读上方纯文本回退内容或关闭以继续。",
        )),
        (GenUiMode::Html, GenUiInteraction::Passive | GenUiInteraction::Unknown) => Some(t.tr(
            "HTML preview is disabled here — showing plain fallback text only.",
            "当前视图已禁用 HTML 执行 — 仅展示纯文本回退摘要。",
        )),
        (GenUiMode::Spec, GenUiInteraction::Blocking) if card.blocked_reasons.is_empty() => {
            Some(t.tr(
                "Waiting for your answer — values will be shown for confirmation before sending.",
                "正在等待你的应答 — 发送给智能体前将展示实际答案并再次确认。",
            ))
        }
        (GenUiMode::Spec, GenUiInteraction::Passive) if card.blocked_reasons.is_empty() => {
            Some(t.tr(
                "Interactive card — save draft locally or submit explicitly when ready.",
                "可交互卡片 — 可随时保存草稿或在就绪时显式提交。",
            ))
        }
        (GenUiMode::Spec, _) | (GenUiMode::Unknown, _) => None,
    }
}

fn value_is_truthy(val: &GenUiValue) -> bool {
    match val {
        GenUiValue::Bool(b) => *b,
        GenUiValue::Number(n) => n.as_f64().is_some_and(|x| x != 0.0 && x.is_finite()),
        GenUiValue::String(s) => !s.is_empty(),
        GenUiValue::List(items) => !items.is_empty(),
        GenUiValue::Null => false,
    }
}

fn value_eq_scalar(val: &GenUiValue, target: &GenUiScalar) -> bool {
    match (val, target) {
        (GenUiValue::Bool(a), GenUiScalar::Bool(b)) => a == b,
        (GenUiValue::String(a), GenUiScalar::String(b)) => a == b,
        (GenUiValue::Null, GenUiScalar::Null) => true,
        (GenUiValue::Number(a), GenUiScalar::Number(b)) => match (a.as_f64(), b.as_f64()) {
            (Some(fa), Some(fb)) => (fa - fb).abs() < 1e-12,
            _ => a == b,
        },
        _ => false,
    }
}

pub(crate) fn eval_condition_value(cond: &GenUiCondition, val: &GenUiValue) -> bool {
    if let Some(target) = cond.eq.as_ref()
        && !value_eq_scalar(val, target)
    {
        return false;
    }
    if let Some(target) = cond.neq.as_ref()
        && value_eq_scalar(val, target)
    {
        return false;
    }
    if let Some(expected) = cond.truthy
        && value_is_truthy(val) != expected
    {
        return false;
    }
    if let Some(list) = cond.in_values.as_ref()
        && !list.iter().any(|target| value_eq_scalar(val, target))
    {
        return false;
    }
    true
}

pub(crate) fn effective_bound_value(
    card: &GenUiCard,
    key: &str,
    draft: Option<&GenUiDraft>,
    cx: Option<&App>,
) -> Option<GenUiValue> {
    if let Some(field) = card.fields.iter().find(|f| f.key == key) {
        if let Some(app) = cx
            && let Some(input) = draft.and_then(|d| d.inputs.get(key))
        {
            return Some(GenUiValue::String(input.read(app).value().to_string()));
        }
        return Some(effective_value(field, draft));
    }
    if let Some(table) = card.tables.iter().find(|t| {
        t.selectable != GenUiTableSelectable::None && t.bind_selection.as_deref() == Some(key)
    }) {
        return effective_table_value(table, draft);
    }
    if let Some(chart) = card
        .charts
        .iter()
        .find(|c| c.bind_selected.as_deref() == Some(key))
    {
        return effective_chart_value(chart, draft).map(GenUiValue::String);
    }
    None
}

pub(crate) fn is_submit_action_disabled(
    action: &GenUiSubmitAction,
    card: &GenUiCard,
    draft: Option<&GenUiDraft>,
    cx: &App,
) -> bool {
    is_submit_action_disabled_opt(action, card, draft, Some(cx))
}

pub(crate) fn is_submit_action_disabled_opt(
    action: &GenUiSubmitAction,
    card: &GenUiCard,
    draft: Option<&GenUiDraft>,
    cx: Option<&App>,
) -> bool {
    if let Some(cond) = action.disabled_when.as_ref()
        && let Some(val) = effective_bound_value(card, &cond.key, draft, cx)
    {
        return eval_condition_value(cond, &val);
    }
    action.disabled
}

pub(crate) fn active_tab_for<'a>(
    group: &'a GenUiTabGroup,
    state: &'a State,
    row_id: usize,
    view_anchor: &str,
) -> Option<&'a str> {
    if let Some(selected) = state.genui_active_tab_for(row_id, view_anchor, &group.id)
        && group.tabs.iter().any(|t| t.id == selected)
    {
        return Some(selected);
    }
    group
        .tabs
        .iter()
        .find(|t| t.id == group.default_tab)
        .or_else(|| group.tabs.first())
        .map(|t| t.id.as_str())
}

pub(crate) fn is_scope_active(
    card: &GenUiCard,
    item_scope: &[GenUiTabScope],
    state: &State,
    row_id: usize,
    view_anchor: &str,
) -> bool {
    item_scope.iter().all(|step| {
        card.tab_groups
            .iter()
            .find(|g| g.id == step.group_id)
            .is_some_and(|g| {
                active_tab_for(g, state, row_id, view_anchor) == Some(step.tab_id.as_str())
            })
    })
}

fn is_valid_date_str(value: &str) -> bool {
    if value.is_empty() {
        return true;
    }
    let b = value.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[8..10].iter().all(u8::is_ascii_digit)
}

pub(crate) fn collect_state_map(
    card: &GenUiCard,
    draft: Option<&GenUiDraft>,
    cx: &App,
) -> Result<Map<String, Value>, &'static str> {
    let mut map = Map::new();
    for field in &card.fields {
        let edited = draft.is_some_and(|d| {
            d.values.contains_key(&field.key) || d.inputs.contains_key(&field.key)
        });
        let val = if let Some(input) = draft.and_then(|d| d.inputs.get(&field.key)) {
            let state = input.read(cx);
            if state.is_composing() {
                return Err("composing");
            }
            let raw = state.value().to_string();
            if let Some(max_len) = field.max_length
                && raw.chars().count() > max_len
            {
                return Err("text_too_long");
            }
            GenUiValue::String(raw)
        } else {
            effective_value(field, draft)
        };
        if !edited
            && matches!(
                field.kind,
                GenUiFieldKind::Select | GenUiFieldKind::Segmented | GenUiFieldKind::RadioGroup
            )
            && matches!(&val, GenUiValue::String(s) if s.is_empty())
        {
            continue;
        }
        map.insert(field.key.clone(), val.to_json());
    }
    for table in &card.tables {
        if let Some(bind_key) = table.bind_selection.as_ref()
            && let Some(val) = effective_table_value(table, draft)
        {
            map.insert(bind_key.clone(), val.to_json());
        }
    }
    for chart in &card.charts {
        if let Some(bind_key) = chart.bind_selected.as_ref()
            && let Some(val) = effective_chart_value(chart, draft)
        {
            map.insert(bind_key.clone(), Value::String(val));
        }
    }
    Ok(map)
}

/// Collects only user-modified, currently valid draft keys for read-only host `preview`.
/// Never fails on mid-typing IME composition or incomplete date strings.
pub(crate) fn collect_preview_state_map(
    card: &GenUiCard,
    draft: &GenUiDraft,
    cx: &App,
) -> Map<String, Value> {
    let mut map = Map::new();
    for field in &card.fields {
        if let Some(input) = draft.inputs.get(&field.key) {
            let state = input.read(cx);
            if state.is_composing() {
                continue;
            }
            let raw = state.value().to_string();
            if field
                .max_length
                .is_some_and(|max_len| raw.chars().count() > max_len)
            {
                continue;
            }
            if field.kind == GenUiFieldKind::DatePicker && !is_valid_date_str(&raw) {
                continue;
            }
            map.insert(field.key.clone(), Value::String(raw));
        } else if let Some(val) = draft.values.get(&field.key) {
            map.insert(field.key.clone(), val.to_json());
        }
    }
    for table in &card.tables {
        if table.selectable != GenUiTableSelectable::None
            && let Some(bind_key) = table.bind_selection.as_ref()
            && let Some(val) = draft.values.get(bind_key)
        {
            map.insert(bind_key.clone(), val.to_json());
        }
    }
    for chart in &card.charts {
        if let Some(bind_key) = chart.bind_selected.as_ref()
            && let Some(val) = draft.values.get(bind_key)
        {
            map.insert(bind_key.clone(), val.to_json());
        }
    }
    map
}

pub(crate) fn collect_answer_summary(
    card: &GenUiCard,
    draft: Option<&GenUiDraft>,
    zh: bool,
    cx: &App,
) -> Result<Vec<(String, String)>, &'static str> {
    let mut out = Vec::new();
    for field in &card.fields {
        let val = if let Some(input) = draft.and_then(|d| d.inputs.get(&field.key)) {
            let state = input.read(cx);
            if state.is_composing() {
                return Err("composing");
            }
            let raw = state.value().to_string();
            if let Some(max_len) = field.max_length
                && raw.chars().count() > max_len
            {
                return Err("text_too_long");
            }
            GenUiValue::String(raw)
        } else {
            effective_value(field, draft)
        };
        out.push((field.label.clone(), format_field_answer(field, &val, zh)));
    }
    for table in &card.tables {
        if table.selectable != GenUiTableSelectable::None && table.bind_selection.is_some() {
            let label = table.title.clone().unwrap_or_else(|| {
                if zh {
                    "表格选择".to_owned()
                } else {
                    "Table selection".to_owned()
                }
            });
            out.push((label, format_table_answer(table, draft, zh)));
        }
    }
    for chart in &card.charts {
        if chart.bind_selected.is_some() {
            let label = chart.title.clone().unwrap_or_else(|| {
                if zh {
                    "图表选择".to_owned()
                } else {
                    "Chart selection".to_owned()
                }
            });
            out.push((label, format_chart_answer(chart, draft, zh)));
        }
    }
    Ok(out)
}

pub(super) fn render_info_rows(
    genui: &GenUiCard,
    scope: &[GenUiTabScope],
    pending: bool,
    narrow: bool,
    opts: &RenderOpts<'_>,
) -> Option<Div> {
    let matched: Vec<&GenUiInfoRow> = genui
        .info_rows
        .iter()
        .filter(|r| r.tab_scope.as_slice() == scope)
        .collect();
    if matched.is_empty() {
        return None;
    }
    let t = opts.t;
    let mut rows_box = col()
        .w_full()
        .min_w_0()
        .rounded(px(7.0))
        .bg(if pending {
            t.c("bg-code-block")
        } else {
            t.c("bg-surface")
        })
        .border_1()
        .border_color(t.c("border-subtle"))
        .px(px(10.0))
        .py(px(8.0))
        .gap(px(6.0));

    for r in matched {
        let value_el = row().min_w_0().child(
            div()
                .min_w_0()
                .text_color(t.c("text-primary"))
                .when(r.mono, |d| d.font_family(opts.code_family))
                .child(r.value.clone()),
        );
        let item_row = if narrow {
            col()
                .w_full()
                .min_w_0()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(t.ui - 1.5))
                        .text_color(t.c("thread-muted"))
                        .child(r.label.clone()),
                )
                .child(div().min_w_0().text_size(px(t.ui - 0.5)).child(value_el))
        } else {
            row()
                .w_full()
                .min_w_0()
                .gap(px(10.0))
                .items_start()
                .child(
                    div()
                        .w(px(132.0))
                        .flex_none()
                        .text_size(px(t.ui - 1.0))
                        .text_color(t.c("thread-muted"))
                        .child(r.label.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(t.ui - 0.5))
                        .child(value_el),
                )
        };
        rows_box = rows_box.child(item_row);
        if let Some(row_warn) = r.warning.as_ref() {
            rows_box = rows_box.child(
                row()
                    .w_full()
                    .min_w_0()
                    .gap(px(5.0))
                    .pl(px(if narrow { 0.0 } else { 142.0 }))
                    .items_center()
                    .child(icon("Alert02Icon", 12.0, t.c("attention")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("attention"))
                            .child(row_warn.clone()),
                    ),
            );
        }
    }

    Some(rows_box)
}

pub(super) fn render_fields(
    genui: &GenUiCard,
    digest: &str,
    draft: Option<&GenUiDraft>,
    interactive: bool,
    scope: &[GenUiTabScope],
    opts: &RenderOpts<'_>,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    if !genui.fields.iter().any(|f| f.tab_scope.as_slice() == scope) {
        return None;
    }
    let t = opts.t;
    let mut container = col()
        .w_full()
        .min_w_0()
        .rounded(px(7.0))
        .bg(t.c("bg-code-block"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .px(px(10.0))
        .py(px(9.0))
        .gap(px(9.0));

    for (f_idx, field) in genui.fields.iter().enumerate() {
        if field.tab_scope.as_slice() != scope {
            continue;
        }
        let cur = effective_value(field, draft);
        let base_key =
            ((opts.session_ix as u64) << 32) | ((opts.msg_ix as u64) << 12) | ((f_idx as u64) << 5);
        let session_ix = opts.session_ix;
        let anchor = opts.anchor.map(str::to_owned);
        let digest_owned = digest.to_owned();
        let field_key = field.key.clone();

        let mut field_col = col().w_full().min_w_0().gap(px(4.0)).child(
            row()
                .w_full()
                .min_w_0()
                .justify_between()
                .gap(px(8.0))
                .items_center()
                .child(
                    div()
                        .min_w_0()
                        .text_size(px(t.ui - 0.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("thread-ink"))
                        .child(field.label.clone()),
                )
                .when(field.kind == GenUiFieldKind::Switch, |d| {
                    let on = matches!(cur, GenUiValue::Bool(true));
                    let next = GenUiValue::Bool(!on);
                    let state_label = if on {
                        t.tr("On", "开")
                    } else {
                        t.tr("Off", "关")
                    };
                    let sw_anchor = anchor.clone();
                    let sw_digest = digest_owned.clone();
                    let sw_key = field_key.clone();
                    d.child(
                        row()
                            .id(("rv-g-sw", base_key))
                            .role(Role::Button)
                            .aria_label(format!("{}: {state_label}", field.label))
                            .h(px(24.0))
                            .px(px(9.0))
                            .rounded(px(999.0))
                            .bg(if on {
                                t.c("control-on")
                            } else {
                                t.c("bg-subtle")
                            })
                            .border_1()
                            .border_color(if on {
                                t.c("control-on")
                            } else {
                                t.c("border-default")
                            })
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if on {
                                t.c("primary-foreground")
                            } else {
                                t.c("text-secondary")
                            })
                            .when(interactive, |b| {
                                b.cursor_pointer()
                                    .when(opts.focused, |f| {
                                        f.focusable().tab_stop(true).focus_visible(|s| {
                                            s.border_color(t.c("focus-ring-color"))
                                        })
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                        window.prevent_default();
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        if let Some(a) = sw_anchor.clone() {
                                            this.set_genui_value(
                                                session_ix,
                                                a,
                                                sw_digest.clone(),
                                                sw_key.clone(),
                                                next.clone(),
                                                cx,
                                            );
                                        }
                                    }))
                            })
                            .child(state_label),
                    )
                }),
        );

        if let Some(desc) = field.description.as_ref().filter(|s| !s.is_empty()) {
            field_col = field_col.child(
                div()
                    .min_w_0()
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("thread-muted"))
                    .child(desc.clone()),
            );
        }

        match field.kind {
            GenUiFieldKind::Switch => {}

            GenUiFieldKind::Select
            | GenUiFieldKind::Segmented
            | GenUiFieldKind::RadioGroup
            | GenUiFieldKind::CheckboxGroup => {
                let is_multi = field.kind == GenUiFieldKind::CheckboxGroup;
                let mut chips = row().w_full().min_w_0().flex_wrap().gap(px(6.0));
                for (o_idx, opt) in field.options.iter().enumerate() {
                    let selected = if is_multi {
                        matches!(&cur, GenUiValue::List(items) if items.iter().any(|v| v == &opt.value))
                    } else {
                        matches!(&cur, GenUiValue::String(s) if s == &opt.value)
                    };
                    let chip_anchor = anchor.clone();
                    let chip_digest = digest_owned.clone();
                    let chip_key = field_key.clone();
                    let opt_val = opt.value.clone();
                    let cur_clone = cur.clone();
                    chips = chips.child(
                        row()
                            .id(("rv-g-opt", base_key + o_idx as u64 + 1))
                            .role(Role::Button)
                            .aria_label(opt.label.clone())
                            .gap(px(4.0))
                            .min_h(px(26.0))
                            .px(px(9.0))
                            .py(px(3.0))
                            .rounded(px(6.0))
                            .bg(if selected {
                                t.c("control-on-tint")
                            } else {
                                t.c("bg-surface")
                            })
                            .border_1()
                            .border_color(if selected {
                                t.c("control-on")
                            } else {
                                t.c("border-default")
                            })
                            .text_size(px(t.ui - 1.0))
                            .text_color(if selected {
                                t.c("control-on")
                            } else {
                                t.c("text-primary")
                            })
                            .when(interactive, |b| {
                                b.cursor_pointer()
                                    .when(opts.focused, |f| {
                                        f.focusable().tab_stop(true).focus_visible(|s| {
                                            s.border_color(t.c("focus-ring-color"))
                                        })
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                        window.prevent_default();
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        let Some(a) = chip_anchor.clone() else {
                                            return;
                                        };
                                        let next = if is_multi {
                                            GenUiValue::List(toggle_list_value(
                                                &cur_clone, &opt_val,
                                            ))
                                        } else {
                                            GenUiValue::String(opt_val.clone())
                                        };
                                        this.set_genui_value(
                                            session_ix,
                                            a,
                                            chip_digest.clone(),
                                            chip_key.clone(),
                                            next,
                                            cx,
                                        );
                                    }))
                            })
                            .when(selected, |d| {
                                d.child(icon("Tick02Icon", 12.0, t.c("control-on")))
                            })
                            .child(opt.label.clone())
                            .when_some(
                                opt.description.as_ref().filter(|s| !s.is_empty()),
                                |d, desc| {
                                    d.child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(t.c("thread-muted"))
                                            .child(format!("· {desc}")),
                                    )
                                },
                            ),
                    );
                }
                field_col = field_col.child(chips);
            }

            GenUiFieldKind::Slider | GenUiFieldKind::NumberInput => {
                let dec_val = step_number(field, &cur, -1);
                let inc_val = step_number(field, &cur, 1);
                let dec_anchor = anchor.clone();
                let inc_anchor = anchor.clone();
                let dec_digest = digest_owned.clone();
                let inc_digest = digest_owned.clone();
                let dec_key = field_key.clone();
                let inc_key = field_key.clone();
                let display = format_field_answer(field, &cur, t.zh);
                let range_hint = match (field.min.as_ref(), field.max.as_ref()) {
                    (Some(lo), Some(hi)) => Some(format!("{lo}..{hi}")),
                    (Some(lo), None) => Some(format!("≥ {lo}")),
                    (None, Some(hi)) => Some(format!("≤ {hi}")),
                    (None, None) => None,
                };

                field_col = field_col.child(
                    row()
                        .w_full()
                        .min_w_0()
                        .flex_wrap()
                        .gap(px(6.0))
                        .items_center()
                        .child(
                            row()
                                .id(("rv-g-dec", base_key))
                                .role(Role::Button)
                                .aria_label(t.tr("Decrease", "减少"))
                                .justify_center()
                                .size(px(26.0))
                                .rounded(px(6.0))
                                .bg(t.c("bg-surface"))
                                .border_1()
                                .border_color(t.c("border-default"))
                                .text_size(px(13.0))
                                .text_color(t.c("text-primary"))
                                .when(interactive && dec_val.is_some(), |b| {
                                    b.cursor_pointer()
                                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                            window.prevent_default();
                                            cx.stop_propagation();
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            if let (Some(a), Some(num)) =
                                                (dec_anchor.clone(), dec_val.clone())
                                            {
                                                this.set_genui_value(
                                                    session_ix,
                                                    a,
                                                    dec_digest.clone(),
                                                    dec_key.clone(),
                                                    GenUiValue::Number(num),
                                                    cx,
                                                );
                                            }
                                        }))
                                })
                                .child("−"),
                        )
                        .child(
                            div()
                                .px(px(10.0))
                                .py(px(3.0))
                                .rounded(px(6.0))
                                .bg(t.c("bg-surface"))
                                .border_1()
                                .border_color(t.c("border-subtle"))
                                .font_family(opts.code_family)
                                .text_size(px(t.ui - 0.5))
                                .text_color(t.c("text-primary"))
                                .child(display),
                        )
                        .child(
                            row()
                                .id(("rv-g-inc", base_key))
                                .role(Role::Button)
                                .aria_label(t.tr("Increase", "增加"))
                                .justify_center()
                                .size(px(26.0))
                                .rounded(px(6.0))
                                .bg(t.c("bg-surface"))
                                .border_1()
                                .border_color(t.c("border-default"))
                                .text_size(px(13.0))
                                .text_color(t.c("text-primary"))
                                .when(interactive && inc_val.is_some(), |b| {
                                    b.cursor_pointer()
                                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                            window.prevent_default();
                                            cx.stop_propagation();
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            if let (Some(a), Some(num)) =
                                                (inc_anchor.clone(), inc_val.clone())
                                            {
                                                this.set_genui_value(
                                                    session_ix,
                                                    a,
                                                    inc_digest.clone(),
                                                    inc_key.clone(),
                                                    GenUiValue::Number(num),
                                                    cx,
                                                );
                                            }
                                        }))
                                })
                                .child("+"),
                        )
                        .when_some(range_hint, |d, hint| {
                            d.child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(t.c("thread-muted"))
                                    .child(hint),
                            )
                        }),
                );
            }

            GenUiFieldKind::TextInput | GenUiFieldKind::DatePicker => {
                if let Some(input) = draft.and_then(|d| d.inputs.get(&field.key)) {
                    let aria = if field.kind == GenUiFieldKind::DatePicker {
                        t.tr("Date (YYYY-MM-DD)", "日期 (YYYY-MM-DD)")
                    } else {
                        t.tr("Text value", "文本内容")
                    };
                    field_col = field_col.child(note_editor(input, aria, opts.focused, t));
                } else {
                    let shown = match &cur {
                        GenUiValue::String(s) if !s.is_empty() => s.clone(),
                        _ => field.placeholder.clone().unwrap_or_else(|| {
                            if field.kind == GenUiFieldKind::DatePicker {
                                "YYYY-MM-DD".into()
                            } else {
                                t.tr("Click to edit…", "点击编辑…").into()
                            }
                        }),
                    };
                    let initial = match &cur {
                        GenUiValue::String(s) => s.clone(),
                        _ => String::new(),
                    };
                    let placeholder = field.placeholder.clone().unwrap_or_else(|| {
                        if field.kind == GenUiFieldKind::DatePicker {
                            "YYYY-MM-DD".into()
                        } else {
                            t.tr("Enter value…", "输入内容…").into()
                        }
                    });
                    let ed_anchor = anchor.clone();
                    let ed_digest = digest_owned.clone();
                    let ed_key = field_key.clone();
                    field_col = field_col.child(
                        row()
                            .id(("rv-g-txt", base_key))
                            .role(Role::Button)
                            .aria_label(field.label.clone())
                            .w_full()
                            .min_w_0()
                            .justify_between()
                            .gap(px(8.0))
                            .px(px(9.0))
                            .py(px(6.0))
                            .rounded(px(6.0))
                            .bg(t.c("bg-surface"))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .text_size(px(t.ui - 0.5))
                            .text_color(if initial.is_empty() {
                                t.c("thread-muted")
                            } else {
                                t.c("text-primary")
                            })
                            .when(interactive, |b| {
                                b.cursor_pointer()
                                    .hover(|s| s.border_color(t.c("border-strong")))
                                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                        window.prevent_default();
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        if let Some(a) = ed_anchor.clone() {
                                            this.open_genui_text_input(
                                                super::GenUiTextEdit {
                                                    session_ix,
                                                    anchor: a,
                                                    digest: ed_digest.clone(),
                                                    key: ed_key.clone(),
                                                    initial: initial.clone(),
                                                    placeholder: placeholder.clone(),
                                                },
                                                window,
                                                cx,
                                            );
                                        }
                                    }))
                            })
                            .child(div().flex_1().min_w_0().truncate().child(shown))
                            .when(interactive, |d| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .text_size(px(11.0))
                                        .text_color(t.c("control-on"))
                                        .child(t.tr("Edit", "编辑")),
                                )
                            }),
                    );
                }
            }

            GenUiFieldKind::Unknown => {}
        }

        container = container.child(field_col);
    }

    Some(container)
}
