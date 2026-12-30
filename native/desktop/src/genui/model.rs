use super::{ViewState, chart::effective_chart_value, table::effective_table_value};
use crate::ui::Theme;
use gpui::{App, Entity, Subscription};
use gpui_component::input::InputState;
use serde::Deserialize;
use serde_json::{Map, Number, Value};
use std::collections::HashMap;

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
    pub can_promote: bool,
    #[serde(default)]
    pub has_artifact: bool,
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

pub(crate) fn interaction_hint(
    card: &GenUiCard,
    html_window_supported: bool,
    t: Theme,
) -> Option<&'static str> {
    if cfg!(windows) && html_window_supported && card.mode == GenUiMode::Html {
        return Some(t.tr(
            "Open the isolated offline card here. Your actions go directly to the host.",
            "在此处打开离线隔离卡片，操作结果将直接回传给主机。",
        ));
    }
    match (card.mode, card.interaction) {
        (GenUiMode::Html, GenUiInteraction::Blocking) if html_window_supported => Some(t.tr(
            "Opens in an isolated offline window — submit or dismiss directly from the card.",
            "将在独立离线隔离窗口中打开 — 卡片内的提交或关闭将直接回传。",
        )),
        (GenUiMode::Html, GenUiInteraction::Passive | GenUiInteraction::Unknown)
            if html_window_supported =>
        {
            Some(t.tr(
                "Opens in an isolated offline window — save or submit directly from the card.",
                "将在独立离线隔离窗口中打开 — 卡片内的保存或提交将直接回传。",
            ))
        }
        (GenUiMode::Html, GenUiInteraction::Blocking) => Some(t.tr(
            "This workspace cannot open an interactive HTML window. Review fallback text, save as artifact, or dismiss.",
            "此工作区无法打开 HTML 交互窗口。请查看回退内容、转为产物或关闭以继续。",
        )),
        (GenUiMode::Html, GenUiInteraction::Passive | GenUiInteraction::Unknown) => Some(t.tr(
            "This workspace cannot open an interactive HTML window. Showing fallback text.",
            "此工作区无法打开 HTML 交互窗口。当前仅展示纯文本回退摘要。",
        )),
        (GenUiMode::Spec, GenUiInteraction::Blocking) if card.blocked_reasons.is_empty() => {
            Some(t.tr("Waiting for your response.", "正在等待你的应答。"))
        }
        (GenUiMode::Spec, GenUiInteraction::Passive) if card.blocked_reasons.is_empty() => {
            Some(t.tr(
                "Interactive card — edit values, save draft, or submit when ready.",
                "可交互卡片 — 可随时调整参数、保存草稿或直接提交。",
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
    state: Option<&'a ViewState>,
) -> Option<&'a str> {
    if let Some(selected) = state.and_then(|s| s.active_tabs.get(&group.id))
        && group.tabs.iter().any(|t| &t.id == selected)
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
    state: Option<&ViewState>,
) -> bool {
    item_scope.iter().all(|step| {
        card.tab_groups
            .iter()
            .find(|g| g.id == step.group_id)
            .is_some_and(|g| active_tab_for(g, state) == Some(step.tab_id.as_str()))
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
