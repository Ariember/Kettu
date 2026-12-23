//! Wire models, validation, formatting, sorting, chart geometry, and bilingual copy
//! for GPUI live plugin views (`crate::market_live::views`).

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{catalog::widgets::PillTone, ui::Theme};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct WireMissingSetting {
    pub(crate) key: String,
    pub(crate) title: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WirePluginSettingDecl {
    pub(crate) key: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireViewDecl {
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) description: Option<String>,
    #[serde(default)]
    pub(crate) icon: Option<String>,
    #[serde(default)]
    pub(crate) pane: bool,
    #[serde(default)]
    pub(crate) page: bool,
    #[serde(default)]
    pub(crate) fallback: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct WireActionDecl {
    pub(crate) id: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) description: Option<String>,
    #[serde(default)]
    pub(crate) icon: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct WireSlotDecl {
    pub(crate) slot: String,
    pub(crate) id: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) description: Option<String>,
    #[serde(default)]
    pub(crate) icon: Option<String>,
    #[serde(default)]
    pub(crate) view: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub(crate) enum WireBadgeValue {
    Count(u32),
    Dot(bool),
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct WirePluginSurface {
    pub(crate) plugin_id: String,
    pub(crate) name: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) version: Option<String>,
    #[serde(default)]
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) state: String,
    #[serde(default)]
    pub(crate) script_state: Option<String>,
    #[serde(default)]
    pub(crate) status: Option<String>,
    #[serde(default)]
    pub(crate) revision: String,
    #[serde(default)]
    pub(crate) missing_settings: Vec<WireMissingSetting>,
    #[serde(default)]
    pub(crate) settings: Vec<WirePluginSettingDecl>,
    #[serde(default)]
    pub(crate) views: Vec<WireViewDecl>,
    #[serde(default)]
    pub(crate) actions: Vec<WireActionDecl>,
    #[serde(default)]
    pub(crate) slots: Vec<WireSlotDecl>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct WireProjectAddAsk {
    pub(crate) request_id: String,
    pub(crate) plugin_id: String,
    pub(crate) plugin_name: String,
    pub(crate) plugin_title: String,
    pub(crate) path: String,
    pub(crate) folder_name: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) custom_name: bool,
    #[serde(default)]
    pub(crate) reason: Option<String>,
    #[serde(default)]
    pub(crate) host_name: String,
    #[serde(default)]
    pub(crate) expires_at: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireViewsListResponse {
    pub(crate) action: String,
    #[serde(default)]
    pub(crate) plugins: Vec<WirePluginSurface>,
    #[serde(default)]
    pub(crate) badges: HashMap<String, HashMap<String, WireBadgeValue>>,
    #[serde(default)]
    pub(crate) pending_project_adds: Vec<WireProjectAddAsk>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PluginViewError {
    pub(crate) code: String,
    #[serde(default)]
    pub(crate) detail: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PluginViewOpen {
    pub(crate) view: String,
    #[serde(default)]
    pub(crate) params: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PluginViewBadge {
    pub(crate) text: String,
    #[serde(default)]
    pub(crate) tone: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PluginProgress {
    pub(crate) done: f64,
    #[serde(default = "default_progress_total")]
    pub(crate) total: f64,
    #[serde(default)]
    pub(crate) tone: Option<String>,
}

fn default_progress_total() -> f64 {
    100.
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PluginViewAction {
    pub(crate) id: String,
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) icon: Option<String>,
    #[serde(default)]
    pub(crate) description: Option<String>,
    #[serde(default)]
    pub(crate) primary: bool,
    #[serde(default)]
    pub(crate) destructive: bool,
    #[serde(default)]
    pub(crate) confirm: Option<String>,
    #[serde(default)]
    pub(crate) disabled: bool,
    #[serde(default)]
    pub(crate) open: Option<PluginViewOpen>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PluginViewRow {
    pub(crate) id: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) subtitle: Option<String>,
    #[serde(default)]
    pub(crate) mono: bool,
    #[serde(default)]
    pub(crate) icon: Option<String>,
    #[serde(default)]
    pub(crate) badges: Vec<PluginViewBadge>,
    #[serde(default)]
    pub(crate) end: Option<String>,
    #[serde(default)]
    pub(crate) group: Option<String>,
    #[serde(default)]
    pub(crate) progress: Option<PluginProgress>,
    #[serde(default)]
    pub(crate) since: Option<u64>,
    #[serde(default)]
    pub(crate) actions: Vec<PluginViewAction>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PluginListGroup {
    pub(crate) id: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) end: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PluginEmptyText {
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PluginViewField {
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) value: String,
    #[serde(default)]
    pub(crate) mono: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PluginChoiceOption {
    pub(crate) value: String,
    pub(crate) label: String,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub(crate) enum PluginFormField {
    Switch {
        key: String,
        label: String,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        value: bool,
    },
    Choice {
        key: String,
        label: String,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        options: Vec<PluginChoiceOption>,
        #[serde(default)]
        value: String,
    },
    Text {
        key: String,
        label: String,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        value: String,
        #[serde(default)]
        placeholder: Option<String>,
        #[serde(default = "default_text_max_len", rename = "maxLength")]
        max_length: usize,
        #[serde(default)]
        required: bool,
        #[serde(default)]
        lines: Option<usize>,
    },
    Number {
        key: String,
        label: String,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        value: Option<f64>,
        #[serde(default)]
        min: Option<f64>,
        #[serde(default)]
        max: Option<f64>,
        #[serde(default)]
        step: Option<f64>,
        #[serde(default)]
        unit: Option<String>,
        #[serde(default)]
        required: bool,
    },
    Choices {
        key: String,
        label: String,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        options: Vec<PluginChoiceOption>,
        #[serde(default)]
        value: Vec<String>,
    },
    Secret {
        key: String,
        label: String,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        placeholder: Option<String>,
        #[serde(default = "default_text_max_len", rename = "maxLength")]
        max_length: usize,
        #[serde(default)]
        required: bool,
    },
    Url {
        key: String,
        label: String,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        value: String,
        #[serde(default)]
        placeholder: Option<String>,
        #[serde(default)]
        required: bool,
    },
}

fn default_text_max_len() -> usize {
    500
}

impl PluginFormField {
    pub(crate) fn key(&self) -> &str {
        match self {
            Self::Switch { key, .. }
            | Self::Choice { key, .. }
            | Self::Text { key, .. }
            | Self::Number { key, .. }
            | Self::Choices { key, .. }
            | Self::Secret { key, .. }
            | Self::Url { key, .. } => key,
        }
    }

    pub(crate) fn label(&self) -> &str {
        match self {
            Self::Switch { label, .. }
            | Self::Choice { label, .. }
            | Self::Text { label, .. }
            | Self::Number { label, .. }
            | Self::Choices { label, .. }
            | Self::Secret { label, .. }
            | Self::Url { label, .. } => label,
        }
    }

    pub(crate) fn description(&self) -> Option<&str> {
        match self {
            Self::Switch { description, .. }
            | Self::Choice { description, .. }
            | Self::Text { description, .. }
            | Self::Number { description, .. }
            | Self::Choices { description, .. }
            | Self::Secret { description, .. }
            | Self::Url { description, .. } => description.as_deref(),
        }
    }

    pub(crate) fn required(&self) -> bool {
        match self {
            Self::Text { required, .. }
            | Self::Number { required, .. }
            | Self::Secret { required, .. }
            | Self::Url { required, .. } => *required,
            Self::Switch { .. } | Self::Choice { .. } | Self::Choices { .. } => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum FormValue {
    Bool(bool),
    Text(String),
    Number(Option<f64>),
    Choices(Vec<String>),
}

impl FormValue {
    pub(crate) fn to_json(&self) -> Value {
        match self {
            Self::Bool(b) => Value::Bool(*b),
            Self::Text(s) => Value::String(s.clone()),
            Self::Number(Some(n)) => serde_json::Number::from_f64(*n)
                .map(Value::Number)
                .unwrap_or(Value::Null),
            Self::Number(None) => Value::Null,
            Self::Choices(list) => Value::Array(list.iter().cloned().map(Value::String).collect()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FormProblem {
    Number,
    Least,
    Most,
    Url,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(untagged)]
pub(crate) enum PluginValue {
    Number(f64),
    Text(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PluginValueStyle {
    #[serde(default)]
    pub(crate) format: Option<String>,
    #[serde(default)]
    pub(crate) unit: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PluginStat {
    pub(crate) label: String,
    pub(crate) value: PluginValue,
    #[serde(default)]
    pub(crate) format: Option<String>,
    #[serde(default)]
    pub(crate) unit: Option<String>,
    #[serde(default)]
    pub(crate) icon: Option<String>,
    #[serde(default)]
    pub(crate) note: Option<String>,
    #[serde(default)]
    pub(crate) change: Option<PluginViewBadge>,
    #[serde(default)]
    pub(crate) progress: Option<PluginProgress>,
}

impl PluginStat {
    pub(crate) fn style(&self) -> PluginValueStyle {
        PluginValueStyle {
            format: self.format.clone(),
            unit: self.unit.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PluginChartSeries {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) values: Vec<Option<f64>>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PluginTableColumn {
    pub(crate) key: String,
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) format: Option<String>,
    #[serde(default)]
    pub(crate) unit: Option<String>,
    #[serde(default)]
    pub(crate) align: Option<String>,
    #[serde(default)]
    pub(crate) sortable: bool,
    #[serde(default)]
    pub(crate) mono: bool,
}

impl PluginTableColumn {
    pub(crate) fn style(&self) -> PluginValueStyle {
        PluginValueStyle {
            format: self.format.clone(),
            unit: self.unit.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PluginTableCellObj {
    pub(crate) value: PluginValue,
    #[serde(default)]
    pub(crate) note: Option<String>,
    #[serde(default)]
    pub(crate) icon: Option<String>,
    #[serde(default)]
    pub(crate) tone: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(untagged)]
pub(crate) enum PluginTableCell {
    Object(PluginTableCellObj),
    Plain(PluginValue),
}

impl PluginTableCell {
    pub(crate) fn value(&self) -> &PluginValue {
        match self {
            Self::Object(obj) => &obj.value,
            Self::Plain(val) => val,
        }
    }

    pub(crate) fn note(&self) -> Option<&str> {
        match self {
            Self::Object(obj) => obj.note.as_deref(),
            Self::Plain(_) => None,
        }
    }

    pub(crate) fn icon(&self) -> Option<&str> {
        match self {
            Self::Object(obj) => obj.icon.as_deref(),
            Self::Plain(_) => None,
        }
    }

    pub(crate) fn tone(&self) -> Option<&str> {
        match self {
            Self::Object(obj) => obj.tone.as_deref(),
            Self::Plain(_) => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PluginTableRow {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) cells: HashMap<String, PluginTableCell>,
    #[serde(default)]
    pub(crate) actions: Vec<PluginViewAction>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PluginTableSort {
    pub(crate) column: String,
    #[serde(default)]
    pub(crate) descending: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PluginTablePaging {
    pub(crate) page: u32,
    #[serde(default)]
    pub(crate) pages: Option<u32>,
    #[serde(default)]
    pub(crate) total: Option<u64>,
    #[serde(default)]
    pub(crate) more: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PluginTableAsk {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) page: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) sort: Option<PluginTableSort>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PluginFieldItem {
    pub(crate) label: String,
    pub(crate) value: PluginValue,
    #[serde(default)]
    pub(crate) format: Option<String>,
    #[serde(default)]
    pub(crate) unit: Option<String>,
    #[serde(default)]
    pub(crate) mono: bool,
    #[serde(default)]
    pub(crate) tone: Option<String>,
}

impl PluginFieldItem {
    pub(crate) fn style(&self) -> PluginValueStyle {
        PluginValueStyle {
            format: self.format.clone(),
            unit: self.unit.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct PluginPicture {
    pub(crate) hash: String,
    #[serde(default)]
    pub(crate) src: Option<String>,
    #[serde(default)]
    pub(crate) width: u32,
    #[serde(default)]
    pub(crate) height: u32,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PluginTabItem {
    pub(crate) id: String,
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) icon: Option<String>,
    #[serde(default)]
    pub(crate) blocks: Vec<PluginPageBlock>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct PluginColumnItem {
    #[serde(default = "default_column_width")]
    pub(crate) width: f32,
    #[serde(default)]
    pub(crate) blocks: Vec<PluginPageBlock>,
}

fn default_column_width() -> f32 {
    1.
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) enum PluginPageBlock {
    Heading {
        #[serde(default)]
        id: Option<String>,
        text: String,
        #[serde(default = "default_heading_level")]
        level: u8,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        icon: Option<String>,
        #[serde(default)]
        badges: Vec<PluginViewBadge>,
    },
    Text {
        #[serde(default)]
        id: Option<String>,
        text: String,
        #[serde(default)]
        muted: bool,
    },
    Stats {
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        items: Vec<PluginStat>,
    },
    Progress {
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        note: Option<String>,
        #[serde(default)]
        tone: Option<String>,
        #[serde(default)]
        done: Option<f64>,
        #[serde(default)]
        total: Option<f64>,
        #[serde(default)]
        since: Option<u64>,
        #[serde(default)]
        until: Option<u64>,
    },
    Chart {
        #[serde(default)]
        id: Option<String>,
        chart: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        size: String,
        #[serde(default)]
        format: Option<String>,
        #[serde(default)]
        unit: Option<String>,
        #[serde(default)]
        labels: Option<Vec<String>>,
        #[serde(default)]
        times: Option<Vec<u64>>,
        #[serde(default)]
        series: Vec<PluginChartSeries>,
    },
    Table {
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        columns: Vec<PluginTableColumn>,
        #[serde(default)]
        rows: Vec<PluginTableRow>,
        #[serde(default)]
        sort: Option<PluginTableSort>,
        #[serde(default)]
        paging: Option<PluginTablePaging>,
        #[serde(default)]
        truncated: bool,
        #[serde(default)]
        empty: Option<PluginEmptyText>,
    },
    List {
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        groups: Vec<PluginListGroup>,
        #[serde(default)]
        rows: Vec<PluginViewRow>,
        #[serde(default)]
        truncated: bool,
        #[serde(default)]
        empty: Option<PluginEmptyText>,
    },
    Fields {
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        items: Vec<PluginFieldItem>,
    },
    Image {
        #[serde(default)]
        id: Option<String>,
        alt: String,
        #[serde(default)]
        caption: Option<String>,
        #[serde(default)]
        picture: Option<PluginPicture>,
    },
    Code {
        #[serde(default)]
        id: Option<String>,
        code: String,
        #[serde(default)]
        language: Option<String>,
        #[serde(default)]
        title: Option<String>,
    },
    Notice {
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        tone: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        actions: Vec<PluginViewAction>,
    },
    Tabs {
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        tabs: Vec<PluginTabItem>,
    },
    Columns {
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        columns: Vec<PluginColumnItem>,
    },
    Form {
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        fields: Vec<PluginFormField>,
        submit: PluginViewAction,
        #[serde(default)]
        actions: Vec<PluginViewAction>,
    },
    Buttons {
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        actions: Vec<PluginViewAction>,
    },
    Disclosure {
        #[serde(default)]
        id: Option<String>,
        title: String,
        #[serde(default)]
        note: Option<String>,
        #[serde(default)]
        icon: Option<String>,
        #[serde(default)]
        open: bool,
        #[serde(default)]
        blocks: Vec<PluginPageBlock>,
    },
    Divider {
        #[serde(default)]
        id: Option<String>,
    },
    Empty {
        #[serde(default)]
        id: Option<String>,
        title: String,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        icon: Option<String>,
        #[serde(default)]
        actions: Vec<PluginViewAction>,
    },
    #[serde(other)]
    Unknown,
}

fn default_heading_level() -> u8 {
    2
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) enum PluginViewContent {
    List {
        #[serde(default)]
        scope: Vec<String>,
        #[serde(default, rename = "refreshSeconds")]
        refresh_seconds: Option<u64>,
        #[serde(default, rename = "standsIn")]
        stands_in: bool,
        #[serde(default)]
        actions: Vec<PluginViewAction>,
        #[serde(default)]
        groups: Vec<PluginListGroup>,
        #[serde(default)]
        rows: Vec<PluginViewRow>,
        #[serde(default)]
        truncated: bool,
        #[serde(default)]
        empty: Option<PluginEmptyText>,
    },
    Detail {
        #[serde(default)]
        scope: Vec<String>,
        #[serde(default, rename = "refreshSeconds")]
        refresh_seconds: Option<u64>,
        #[serde(default, rename = "standsIn")]
        stands_in: bool,
        #[serde(default)]
        actions: Vec<PluginViewAction>,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        subtitle: Option<String>,
        #[serde(default)]
        icon: Option<String>,
        #[serde(default)]
        badges: Vec<PluginViewBadge>,
        #[serde(default)]
        fields: Vec<PluginViewField>,
        #[serde(default)]
        body: Option<String>,
    },
    Form {
        #[serde(default)]
        scope: Vec<String>,
        #[serde(default, rename = "refreshSeconds")]
        refresh_seconds: Option<u64>,
        #[serde(default, rename = "standsIn")]
        stands_in: bool,
        #[serde(default)]
        actions: Vec<PluginViewAction>,
        #[serde(default)]
        fields: Vec<PluginFormField>,
        submit: PluginViewAction,
    },
    Actions {
        #[serde(default)]
        scope: Vec<String>,
        #[serde(default, rename = "refreshSeconds")]
        refresh_seconds: Option<u64>,
        #[serde(default, rename = "standsIn")]
        stands_in: bool,
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        actions: Vec<PluginViewAction>,
    },
    Page {
        #[serde(default)]
        scope: Vec<String>,
        #[serde(default, rename = "refreshSeconds")]
        refresh_seconds: Option<u64>,
        #[serde(default, rename = "standsIn")]
        stands_in: bool,
        #[serde(default)]
        actions: Vec<PluginViewAction>,
        #[serde(default)]
        blocks: Vec<PluginPageBlock>,
    },
    Custom {
        #[serde(default)]
        scope: Vec<String>,
        #[serde(default)]
        html: String,
    },
    #[serde(other)]
    Unknown,
}

impl PluginViewContent {
    pub(crate) fn scope(&self) -> &[String] {
        match self {
            Self::List { scope, .. }
            | Self::Detail { scope, .. }
            | Self::Form { scope, .. }
            | Self::Actions { scope, .. }
            | Self::Page { scope, .. }
            | Self::Custom { scope, .. } => scope,
            Self::Unknown => &[],
        }
    }

    pub(crate) fn stands_in(&self) -> bool {
        match self {
            Self::List { stands_in, .. }
            | Self::Detail { stands_in, .. }
            | Self::Form { stands_in, .. }
            | Self::Actions { stands_in, .. }
            | Self::Page { stands_in, .. } => *stands_in,
            Self::Custom { .. } | Self::Unknown => false,
        }
    }

    pub(crate) fn is_custom(&self) -> bool {
        matches!(self, Self::Custom { .. })
    }

    pub(crate) fn refresh_seconds(&self) -> Option<u64> {
        match self {
            Self::List {
                refresh_seconds, ..
            }
            | Self::Detail {
                refresh_seconds, ..
            }
            | Self::Form {
                refresh_seconds, ..
            }
            | Self::Actions {
                refresh_seconds, ..
            }
            | Self::Page {
                refresh_seconds, ..
            } => refresh_seconds.map(|s| s.clamp(5, 86_400)),
            Self::Custom { .. } | Self::Unknown => None,
        }
    }

    pub(crate) fn has_live_clock(&self) -> bool {
        match self {
            Self::List { rows, .. } => rows.iter().any(|r| r.since.is_some()),
            Self::Page { blocks, .. } => blocks_have_live_clock(blocks),
            Self::Detail { .. }
            | Self::Form { .. }
            | Self::Actions { .. }
            | Self::Custom { .. }
            | Self::Unknown => false,
        }
    }
}

fn blocks_have_live_clock(blocks: &[PluginPageBlock]) -> bool {
    blocks.iter().any(|b| match b {
        PluginPageBlock::Progress { since, until, .. } => since.is_some() || until.is_some(),
        PluginPageBlock::List { rows, .. } => rows.iter().any(|r| r.since.is_some()),
        PluginPageBlock::Tabs { tabs, .. } => {
            tabs.iter().any(|tab| blocks_have_live_clock(&tab.blocks))
        }
        PluginPageBlock::Columns { columns, .. } => {
            columns.iter().any(|c| blocks_have_live_clock(&c.blocks))
        }
        PluginPageBlock::Disclosure { blocks, .. } => blocks_have_live_clock(blocks),
        _ => false,
    })
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct WireViewsDataResponse {
    pub(crate) action: String,
    pub(crate) plugin_id: String,
    pub(crate) view_id: String,
    #[serde(default)]
    pub(crate) params: BTreeMap<String, String>,
    pub(crate) ok: bool,
    #[serde(default)]
    pub(crate) view: Option<PluginViewContent>,
    #[serde(default)]
    pub(crate) fallback_view_id: Option<String>,
    #[serde(default)]
    pub(crate) error: Option<PluginViewError>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct WireViewsActionResponse {
    pub(crate) action: String,
    pub(crate) plugin_id: String,
    #[serde(default)]
    pub(crate) view_id: Option<String>,
    #[serde(default)]
    pub(crate) action_id: Option<String>,
    #[serde(default)]
    pub(crate) entry_id: Option<String>,
    pub(crate) ok: bool,
    #[serde(default)]
    pub(crate) notice: Option<String>,
    #[serde(default)]
    pub(crate) open: Option<PluginViewOpen>,
    #[serde(default)]
    pub(crate) insert: Option<String>,
    #[serde(default)]
    pub(crate) replace: Option<String>,
    #[serde(default)]
    pub(crate) error: Option<PluginViewError>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct WireAnswerProjectAddResponse {
    pub(crate) action: String,
    pub(crate) request_id: String,
    #[serde(default)]
    pub(crate) ok: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct WireFrameOpenResponse {
    pub(crate) action: String,
    pub(crate) plugin_id: String,
    pub(crate) view_id: String,
    pub(crate) ok: bool,
    #[serde(default)]
    pub(crate) frame: Option<String>,
    #[serde(default)]
    pub(crate) plugin_title: Option<String>,
    #[serde(default)]
    pub(crate) view_title: Option<String>,
    #[serde(default)]
    pub(crate) document: Option<String>,
    #[serde(default)]
    pub(crate) bridge_token: Option<String>,
    #[serde(default)]
    pub(crate) fallback_view_id: Option<String>,
    #[serde(default)]
    pub(crate) error: Option<PluginViewError>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct WireFrameSayResponse {
    pub(crate) action: String,
    pub(crate) frame: String,
    pub(crate) ok: bool,
    #[serde(default)]
    pub(crate) error: Option<PluginViewError>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct WireSlotItem {
    #[serde(default)]
    pub(crate) id: Option<String>,
    pub(crate) text: String,
    #[serde(default)]
    pub(crate) detail: Option<String>,
    #[serde(default)]
    pub(crate) value: Option<String>,
    #[serde(default)]
    pub(crate) tone: Option<String>,
    #[serde(default)]
    pub(crate) icon: Option<String>,
    #[serde(default)]
    pub(crate) progress: Option<f64>,
    #[serde(default)]
    pub(crate) open: Option<PluginViewOpen>,
    #[serde(default)]
    pub(crate) url: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct WireSlotItemsPayload {
    #[serde(default)]
    pub(crate) items: Vec<WireSlotItem>,
    #[serde(default)]
    pub(crate) refresh_seconds: Option<u64>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct WireSlotItemsResponse {
    pub(crate) action: String,
    pub(crate) plugin_id: String,
    pub(crate) entry_id: String,
    #[serde(default)]
    pub(crate) session_id: Option<String>,
    pub(crate) ok: bool,
    #[serde(default)]
    pub(crate) items: Vec<WireSlotItem>,
    #[serde(default)]
    pub(crate) refresh_seconds: Option<u64>,
    #[serde(default)]
    pub(crate) error: Option<PluginViewError>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "event")]
#[allow(dead_code)]
pub(crate) enum ViewsPushEvent {
    #[serde(rename = "views.changed", rename_all = "camelCase")]
    Changed {
        #[serde(default)]
        plugin_id: Option<String>,
        #[serde(default)]
        views: Option<Vec<WireChangedView>>,
    },
    #[serde(rename = "views.badges", rename_all = "camelCase")]
    Badges {
        #[serde(default)]
        badges: HashMap<String, HashMap<String, WireBadgeValue>>,
    },
    #[serde(rename = "views.ui", rename_all = "camelCase")]
    Ui {
        plugin_id: String,
        title: String,
        request: PluginUiRequest,
    },
    #[serde(rename = "views.projectAddAsked", rename_all = "camelCase")]
    ProjectAddAsked { ask: WireProjectAddAsk },
    #[serde(rename = "views.projectAddSettled", rename_all = "camelCase")]
    ProjectAddSettled { request_id: String },
    #[serde(rename = "views.slotItems", rename_all = "camelCase")]
    SlotItems {
        plugin_id: String,
        entry_id: String,
        #[serde(default)]
        session_id: Option<String>,
        #[serde(default)]
        shows: Option<WireSlotItemsPayload>,
        #[serde(default)]
        again: bool,
    },
    #[serde(rename = "views.frameTold", rename_all = "camelCase")]
    FrameTold {
        #[serde(default)]
        frames: Vec<String>,
        #[serde(default)]
        message: String,
    },
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireChangedView {
    pub(crate) view: String,
    #[serde(default)]
    pub(crate) params: Option<BTreeMap<String, String>>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) enum PluginUiRequest {
    Toast {
        text: String,
        #[serde(default)]
        tone: Option<String>,
    },
    View {
        view: String,
        #[serde(default)]
        params: BTreeMap<String, String>,
        #[serde(default)]
        clicked: bool,
    },
    Session {
        #[serde(rename = "sessionId")]
        session_id: String,
    },
    Artifact {
        #[serde(rename = "artifactId")]
        artifact_id: String,
    },
    #[serde(other)]
    Other,
}

/// Maps a plugin view icon token to a Hugeicons asset name compiled by `assets.mjs`.
pub(crate) fn view_icon_name(name: Option<&str>) -> Option<&'static str> {
    let icon = match name? {
        "alert" => "Alert02Icon",
        "bell" => "Notification01Icon",
        "branch" => "GitBranchIcon",
        "bug" => "Bug01Icon",
        "calendar" => "Calendar01Icon",
        "chart" => "ChartLineData01Icon",
        "check" => "Tick02Icon",
        "clock" => "Clock01Icon",
        "code" => "CodeIcon",
        "comment" => "Comment01Icon",
        "database" => "DatabaseIcon",
        "file" => "File01Icon",
        "flag" => "Flag01Icon",
        "folder" => "Folder01Icon",
        "globe" => "GlobeIcon",
        "info" => "InformationCircleIcon",
        "link" => "Link01Icon",
        "list" => "ListViewIcon",
        "lock" => "LockIcon",
        "mail" => "Mail01Icon",
        "play" => "PlayIcon",
        "plus" => "PlusSignIcon",
        "pull-request" => "GitPullRequestIcon",
        "reload" => "ArrowReloadHorizontalIcon",
        "rocket" => "RocketIcon",
        "search" => "Search01Icon",
        "settings" => "Settings01Icon",
        "sparkles" => "SparklesIcon",
        "star" => "StarIcon",
        "tag" => "Tag01Icon",
        "tool" => "Wrench01Icon",
        "trash" => "Delete02Icon",
        "user" => "UserIcon",
        _ => return None,
    };
    Some(icon)
}

pub(crate) fn plugin_state_pill(state: &str, t: Theme) -> (&'static str, PillTone) {
    match state {
        "ready" => (t.tr("Ready", "就绪"), PillTone::Ok),
        "needsSetup" => (t.tr("Needs setup", "待配置"), PillTone::Warn),
        "recalled" => (t.tr("Recalled", "已撤回"), PillTone::Bad),
        "error" => (t.tr("Error", "异常"), PillTone::Bad),
        _ => (t.tr("Off", "已停用"), PillTone::Neutral),
    }
}

pub(crate) fn tone_pill(tone: Option<&str>) -> PillTone {
    match tone {
        Some("info") => PillTone::Info,
        Some("success") => PillTone::Ok,
        Some("warning") => PillTone::Warn,
        Some("danger") => PillTone::Bad,
        _ => PillTone::Neutral,
    }
}

pub(crate) fn tone_bar_color_key(tone: Option<&str>) -> &'static str {
    match tone {
        Some("info") => "focus",
        Some("success") => "success",
        Some("warning") => "tone-amber-dot",
        Some("danger") => "tone-red",
        _ => "control-on",
    }
}

pub(crate) const SERIES_COLOR_KEYS: [&str; 6] = [
    "series-1", "series-2", "series-3", "series-4", "series-5", "series-6",
];

pub(crate) fn view_error_title(code: &str, t: Theme) -> &'static str {
    match code {
        "not_found" => t.tr("This view isn't available", "这个视图不可用"),
        "disabled" => t.tr(
            "The plugin was turned off after it crashed too often",
            "插件多次崩溃，已被停用",
        ),
        "crashed" => t.tr(
            "The plugin was stopped for using too much time or memory. Try again starts it again.",
            "插件用时或内存超出限制，已被停止。重试会重新启动它。",
        ),
        "timeout" => t.tr("The plugin took too long to answer", "插件响应太慢"),
        "unavailable" => t.tr("Plugins aren't running right now", "插件现在没有运行"),
        "failed" => t.tr("The plugin couldn't show this view", "插件没能显示这个视图"),
        "invalid" => t.tr(
            "The plugin sent something Kettu can't show",
            "插件给的内容 Kettu 显示不了",
        ),
        _ => t.tr("Couldn't load this view", "没能加载这个视图"),
    }
}

pub(crate) fn action_error_text(code: &str, label: &str, detail: Option<&str>, t: Theme) -> String {
    let base = match code {
        "not_found" => {
            if t.zh {
                format!("“{label}”已经不可用")
            } else {
                format!("{label} isn't available anymore")
            }
        }
        "disabled" => {
            if t.zh {
                format!("“{label}”没有执行：插件多次崩溃，已被停用")
            } else {
                format!("{label} didn't run: the plugin was turned off after it crashed too often")
            }
        }
        "crashed" => {
            if t.zh {
                format!("“{label}”没有完成：插件用时或内存超出限制，已被停止")
            } else {
                format!(
                    "{label} didn't finish: the plugin was stopped for using too much time or memory"
                )
            }
        }
        "timeout" => {
            if t.zh {
                format!("“{label}”没有完成：插件响应太慢")
            } else {
                format!("{label} didn't finish: the plugin took too long to answer")
            }
        }
        "unavailable" => {
            if t.zh {
                format!("“{label}”没有执行：插件现在没有运行")
            } else {
                format!("{label} didn't run: plugins aren't running right now")
            }
        }
        "failed" => {
            if t.zh {
                format!("“{label}”没有成功")
            } else {
                format!("{label} didn't work")
            }
        }
        "invalid" => {
            if t.zh {
                format!("“{label}”得到的回答 Kettu 用不了")
            } else {
                format!("{label} got an answer Kettu can't use")
            }
        }
        _ => {
            if t.zh {
                format!("“{label}”没有执行")
            } else {
                format!("{label} didn't run")
            }
        }
    };
    match detail {
        Some(d) if !d.trim().is_empty() => format!("{base}: {d}"),
        _ => base,
    }
}

pub(crate) fn view_kind_label(kind: &str, t: Theme) -> &'static str {
    match kind {
        "list" => t.tr("List", "列表"),
        "detail" => t.tr("Detail", "详情"),
        "form" => t.tr("Form", "表单"),
        "actions" => t.tr("Actions", "操作"),
        "page" => t.tr("Page", "页面"),
        "custom" => t.tr("Custom HTML", "自制页面"),
        _ => t.tr("View", "视图"),
    }
}

pub(crate) fn slot_label(slot: &str, t: Theme) -> &'static str {
    match slot {
        "sidebar.page" => t.tr("Sidebar page", "侧边栏页面"),
        "overview.card" => t.tr("Overview card", "概览卡片"),
        "usage.card" => t.tr("Usage card", "用量卡片"),
        "topbar.action" => t.tr("Top bar action", "顶栏按钮"),
        "statusbar.item" => t.tr("Status bar", "状态栏"),
        "board.status" => t.tr("Board status", "看板状态"),
        "tray.widget" => t.tr("Menu bar widget", "菜单栏小组件"),
        "island.item" => t.tr("Island item", "灵动岛项"),
        "message.action" => t.tr("Message action", "消息操作"),
        "composer.action" => t.tr("Composer action", "输入框操作"),
        "artifact.action" => t.tr("Artifact action", "产物操作"),
        "browser.action" => t.tr("Browser action", "浏览器操作"),
        "menu.item" => t.tr("Menu item", "菜单项"),
        "thread.tool-card" => t.tr("Tool card", "工具卡片"),
        "file.preview" => t.tr("File preview", "文件预览"),
        "code.fence" => t.tr("Code block view", "代码块视图"),
        "export.format" => t.tr("Export format", "导出格式"),
        "search.source" => t.tr("Search source", "搜索源"),
        _ => t.tr("Plugin slot", "插件插槽"),
    }
}

/// Formats a plugin field/table/stat/chart value matching upstream `value-text.ts`.
pub(crate) fn format_plugin_value(
    value: &PluginValue,
    style: &PluginValueStyle,
    now_ms: u64,
    zh: bool,
) -> String {
    match value {
        PluginValue::Text(s) => s.clone(),
        PluginValue::Number(n) => format_number_value(*n, style, now_ms, zh),
    }
}

pub(crate) fn format_number_value(
    value: f64,
    style: &PluginValueStyle,
    now_ms: u64,
    zh: bool,
) -> String {
    if !value.is_finite() {
        return "-".to_owned();
    }
    match style.format.as_deref() {
        Some("compact") => with_unit(format_compact(value, zh), style.unit.as_deref()),
        Some("percent") => format_percent(value),
        Some("bytes") => {
            if value < 0. {
                format!("-{}", format_bytes(-value))
            } else {
                format_bytes(value)
            }
        }
        Some("duration") => {
            if value.abs() < 1000. {
                with_unit(format_plain_number(value), Some("ms"))
            } else if value < 0. {
                format!("-{}", format_duration_ms((-value) as u64, zh))
            } else {
                format_duration_ms(value as u64, zh)
            }
        }
        Some("currency") => format_currency(value, style.unit.as_deref().unwrap_or("")),
        Some("date") => format_timestamp(value as i64, true, false),
        Some("time") => format_timestamp(value as i64, false, true),
        Some("dateTime") => format_timestamp(value as i64, true, true),
        Some("ago") => format_ago(value as u64, now_ms, zh),
        _ => with_unit(format_plain_number(value), style.unit.as_deref()),
    }
}

fn with_unit(text: String, unit: Option<&str>) -> String {
    match unit {
        None | Some("") => text,
        Some("%") => format!("{text}%"),
        Some(u) => format!("{text} {u}"),
    }
}

pub(crate) fn format_plain_number(value: f64) -> String {
    let rounded = (value * 100.).round() / 100.;
    let neg = rounded < 0.;
    let abs = rounded.abs();
    let int_part = abs.trunc() as u64;
    let frac = ((abs - abs.trunc()) * 100.).round() as u64;
    let int_str = format_grouped_int(int_part);
    let prefix = if neg && (int_part > 0 || frac > 0) {
        "-"
    } else {
        ""
    };
    if frac == 0 {
        format!("{prefix}{int_str}")
    } else if frac.is_multiple_of(10) {
        format!("{prefix}{int_str}.{}", frac / 10)
    } else {
        format!("{prefix}{int_str}.{frac:02}")
    }
}

fn format_grouped_int(n: u64) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

fn format_compact(value: f64, zh: bool) -> String {
    let abs = value.abs();
    if zh {
        if abs >= 100_000_000. {
            return format!("{}亿", trim_float(value / 100_000_000., 1));
        }
        if abs >= 10_000. {
            return format!("{}万", trim_float(value / 10_000., 1));
        }
    } else {
        if abs >= 1_000_000_000. {
            return format!("{}B", trim_float(value / 1_000_000_000., 1));
        }
        if abs >= 1_000_000. {
            return format!("{}M", trim_float(value / 1_000_000., 1));
        }
        if abs >= 1_000. {
            return format!("{}K", trim_float(value / 1_000., 1));
        }
    }
    format_plain_number(value)
}

fn trim_float(v: f64, decimals: usize) -> String {
    let s = format!("{v:.decimals$}");
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        s
    }
}

pub(crate) fn format_percent(share: f64) -> String {
    let pct = share * 100.;
    format!("{}%", trim_float(pct, 1))
}

fn format_bytes(bytes: f64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes;
    let mut idx = 0;
    while v >= 1024. && idx + 1 < UNITS.len() {
        v /= 1024.;
        idx += 1;
    }
    if idx == 0 {
        format!("{} B", v.round() as u64)
    } else {
        format!("{} {}", trim_float(v, 1), UNITS[idx])
    }
}

pub(crate) fn format_duration_ms(ms: u64, zh: bool) -> String {
    let secs = ms / 1000;
    if secs < 60 {
        return if zh {
            format!("{secs} 秒")
        } else {
            format!("{secs}s")
        };
    }
    let mins = secs / 60;
    let rem_s = secs % 60;
    if mins < 60 {
        return if rem_s == 0 {
            if zh {
                format!("{mins} 分钟")
            } else {
                format!("{mins}m")
            }
        } else if zh {
            format!("{mins} 分 {rem_s} 秒")
        } else {
            format!("{mins}m {rem_s}s")
        };
    }
    let hours = mins / 60;
    let rem_m = mins % 60;
    if zh {
        if rem_m == 0 {
            format!("{hours} 小时")
        } else {
            format!("{hours} 小时 {rem_m} 分")
        }
    } else if rem_m == 0 {
        format!("{hours}h")
    } else {
        format!("{hours}h {rem_m}m")
    }
}

fn format_currency(value: f64, code: &str) -> String {
    let sym = match code.to_ascii_uppercase().as_str() {
        "USD" => "$",
        "EUR" => "€",
        "GBP" => "£",
        "CNY" | "JPY" => "¥",
        other if !other.is_empty() => return format!("{} {other}", format_plain_number(value)),
        _ => "",
    };
    if value < 0. {
        format!("-{sym}{}", format_plain_number(-value))
    } else {
        format!("{sym}{}", format_plain_number(value))
    }
}

fn format_timestamp(ms: i64, show_date: bool, show_time: bool) -> String {
    let secs = ms / 1000;
    let Ok(dt) = time::OffsetDateTime::from_unix_timestamp(secs) else {
        return ms.to_string();
    };
    let y = dt.year();
    let m = dt.month() as u8;
    let d = dt.day();
    let hh = dt.hour();
    let mm = dt.minute();
    match (show_date, show_time) {
        (true, true) => format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}"),
        (true, false) => format!("{y:04}-{m:02}-{d:02}"),
        (false, true) => format!("{hh:02}:{mm:02}"),
        (false, false) => String::new(),
    }
}

fn format_ago(at_ms: u64, now_ms: u64, zh: bool) -> String {
    let diff_secs = now_ms.saturating_sub(at_ms) / 1000;
    if diff_secs < 60 {
        return if zh { "刚刚" } else { "just now" }.to_owned();
    }
    let mins = diff_secs / 60;
    if mins < 60 {
        return if zh {
            format!("{mins} 分钟前")
        } else {
            format!("{mins}m ago")
        };
    }
    let hours = mins / 60;
    if hours < 24 {
        return if zh {
            format!("{hours} 小时前")
        } else {
            format!("{hours}h ago")
        };
    }
    let days = hours / 24;
    if zh {
        format!("{days} 天前")
    } else {
        format!("{days}d ago")
    }
}

pub(crate) fn is_amount_style(style: &PluginValueStyle) -> bool {
    !matches!(
        style.format.as_deref(),
        Some("date" | "time" | "dateTime" | "ago")
    )
}

pub(crate) fn column_aligns_end(col: &PluginTableColumn, rows: &[PluginTableRow]) -> bool {
    if let Some(align) = col.align.as_deref() {
        return align == "end";
    }
    let mut numbers = 0usize;
    let mut words = 0usize;
    for row in rows {
        if let Some(cell) = row.cells.get(&col.key) {
            match cell.value() {
                PluginValue::Number(_) => numbers += 1,
                PluginValue::Text(s) if !s.is_empty() => words += 1,
                _ => {}
            }
        }
    }
    numbers > 0 && words == 0 && is_amount_style(&col.style())
}

/// Client-side sort for non-paged tables matching upstream `table-model.ts`.
pub(crate) fn sorted_table_rows<'a>(
    rows: &'a [PluginTableRow],
    sort: &PluginTableSort,
) -> Vec<&'a PluginTableRow> {
    let mut out: Vec<&PluginTableRow> = rows.iter().collect();
    out.sort_by(|a, b| {
        let va = a
            .cells
            .get(&sort.column)
            .map(PluginTableCell::value)
            .filter(|v| !matches!(v, PluginValue::Text(s) if s.is_empty()));
        let vb = b
            .cells
            .get(&sort.column)
            .map(PluginTableCell::value)
            .filter(|v| !matches!(v, PluginValue::Text(s) if s.is_empty()));
        match (va, vb) {
            (None, None) => std::cmp::Ordering::Equal,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (Some(_), None) => std::cmp::Ordering::Less,
            (Some(la), Some(rb)) => {
                let ord = match (la, rb) {
                    (PluginValue::Number(x), PluginValue::Number(y)) => {
                        x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal)
                    }
                    (PluginValue::Number(_), PluginValue::Text(_)) => std::cmp::Ordering::Less,
                    (PluginValue::Text(_), PluginValue::Number(_)) => std::cmp::Ordering::Greater,
                    (PluginValue::Text(x), PluginValue::Text(y)) => {
                        x.to_lowercase().cmp(&y.to_lowercase())
                    }
                };
                if sort.descending { ord.reverse() } else { ord }
            }
        }
    });
    out
}

/// Parses a decimal number typed into a `number` form field.
/// Returns `Ok(None)` for blank text, `Ok(Some(v))` for valid finite numbers, `Err(())` otherwise.
pub(crate) fn read_number_input(text: &str) -> Result<Option<f64>, ()> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    match trimmed.parse::<f64>() {
        Ok(v) if v.is_finite() => Ok(Some(v)),
        _ => Err(()),
    }
}

pub(crate) fn is_valid_http_url(text: &str) -> bool {
    let trimmed = text.trim();
    match url::Url::parse(trimmed) {
        Ok(u) => matches!(u.scheme(), "http" | "https") && u.host_str().is_some(),
        Err(_) => false,
    }
}

pub(crate) fn form_start_values(fields: &[PluginFormField]) -> BTreeMap<String, FormValue> {
    let mut out = BTreeMap::new();
    for field in fields {
        let value = match field {
            PluginFormField::Switch { value, .. } => FormValue::Bool(*value),
            PluginFormField::Choice { value, .. }
            | PluginFormField::Text { value, .. }
            | PluginFormField::Url { value, .. } => FormValue::Text(value.clone()),
            PluginFormField::Secret { .. } => FormValue::Text(String::new()),
            PluginFormField::Number { value, .. } => FormValue::Number(*value),
            PluginFormField::Choices { value, .. } => FormValue::Choices(value.clone()),
        };
        out.insert(field.key().to_owned(), value);
    }
    out
}

pub(crate) fn form_field_problem(
    field: &PluginFormField,
    value: Option<&FormValue>,
    raw_number_text: Option<&str>,
) -> Option<FormProblem> {
    match field {
        PluginFormField::Number { min, max, .. } => {
            if let Some(raw) = raw_number_text
                && read_number_input(raw).is_err()
            {
                return Some(FormProblem::Number);
            }
            if let Some(FormValue::Number(Some(n))) = value {
                if let Some(lo) = min
                    && n < lo
                {
                    return Some(FormProblem::Least);
                }
                if let Some(hi) = max
                    && n > hi
                {
                    return Some(FormProblem::Most);
                }
            }
            None
        }
        PluginFormField::Url { .. } => {
            if let Some(FormValue::Text(s)) = value
                && !s.trim().is_empty()
                && !is_valid_http_url(s)
            {
                return Some(FormProblem::Url);
            }
            None
        }
        _ => None,
    }
}

pub(crate) fn form_field_missing(field: &PluginFormField, value: Option<&FormValue>) -> bool {
    if !field.required() {
        return false;
    }
    match value {
        None => true,
        Some(FormValue::Number(None)) => true,
        Some(FormValue::Text(s)) => s.trim().is_empty(),
        Some(FormValue::Choices(list)) => list.is_empty(),
        _ => false,
    }
}

pub(crate) fn form_problem_text(problem: FormProblem, field: &PluginFormField, t: Theme) -> String {
    match problem {
        FormProblem::Number => t.tr("Enter a number", "请输入数字").to_owned(),
        FormProblem::Least => {
            let min = match field {
                PluginFormField::Number { min: Some(n), .. } => format_plain_number(*n),
                _ => String::new(),
            };
            if t.zh {
                format!("请输入不小于 {min} 的数")
            } else {
                format!("Enter {min} or more")
            }
        }
        FormProblem::Most => {
            let max = match field {
                PluginFormField::Number { max: Some(n), .. } => format_plain_number(*n),
                _ => String::new(),
            };
            if t.zh {
                format!("请输入不大于 {max} 的数")
            } else {
                format!("Enter {max} or less")
            }
        }
        FormProblem::Url => t
            .tr(
                "Enter an address that starts with https:// or http://",
                "请输入以 https:// 或 http:// 开头的网址",
            )
            .to_owned(),
    }
}

/// Chart axis scale matching upstream `chart-model.ts`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ChartScale {
    pub(crate) min: f64,
    pub(crate) max: f64,
    pub(crate) ticks: Vec<f64>,
}

fn nice_step(raw: f64) -> f64 {
    if !raw.is_finite() || raw <= 0. {
        return 1.;
    }
    let exp = raw.log10().floor();
    let pow = 10_f64.powf(exp);
    let frac = raw / pow;
    let nice = if frac <= 1. {
        1.
    } else if frac <= 2. {
        2.
    } else if frac <= 5. {
        5.
    } else {
        10.
    };
    nice * pow
}

pub(crate) fn chart_scale(
    chart: &str,
    series: &[PluginChartSeries],
    point_count: usize,
    lines: usize,
) -> ChartScale {
    let mut low = 0_f64;
    let mut high = 0_f64;
    if chart == "stacked-bar" {
        for i in 0..point_count {
            let sum: f64 = series
                .iter()
                .map(|s| s.values.get(i).and_then(|v| *v).unwrap_or(0.))
                .sum();
            if sum > high {
                high = sum;
            }
        }
    } else {
        let mut least = f64::INFINITY;
        let mut most = f64::NEG_INFINITY;
        for s in series {
            for v in s.values.iter().flatten().copied() {
                if v < least {
                    least = v;
                }
                if v > most {
                    most = v;
                }
            }
        }
        if !most.is_finite() {
            return ChartScale {
                min: 0.,
                max: 1.,
                ticks: vec![0., 1.],
            };
        }
        low = least.min(0.);
        high = most.max(0.);
        if chart == "line" && least > 0. && least > most * 0.6 && most > least {
            low = least;
        }
        if chart == "line" && most < 0. && most < least * 0.6 && most > least {
            high = most;
        }
    }
    if (high - low).abs() < f64::EPSILON {
        high = low + 1.;
    }
    let step = nice_step((high - low) / (lines.max(1) as f64));
    let min = ((low / step) + 1e-9).floor() * step;
    let max = ((high / step) - 1e-9).ceil() * step;
    let count = ((max - min) / step).round().max(1.) as usize;
    let mut ticks = Vec::with_capacity(count + 1);
    for i in 0..=count {
        let t = min + (i as f64) * step;
        ticks.push((t * 1e9).round() / 1e9);
    }
    ChartScale { min, max, ticks }
}

/// Donut slices sorted largest-first, grouping slices past 5 into "Other".
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DonutSlice {
    pub(crate) name: String,
    pub(crate) value: f64,
    pub(crate) share: f64,
    pub(crate) color_key: &'static str,
}

pub(crate) fn donut_slices(
    labels: &[String],
    values: &[Option<f64>],
    other_label: &str,
) -> Vec<DonutSlice> {
    let mut all: Vec<(String, f64)> = labels
        .iter()
        .enumerate()
        .filter_map(|(i, name)| {
            let v = values.get(i).and_then(|x| *x).unwrap_or(0.);
            (v > 0. && v.is_finite()).then(|| (name.clone(), v))
        })
        .collect();
    all.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let total: f64 = all.iter().map(|(_, v)| *v).sum();
    if total <= 0. {
        return Vec::new();
    }
    let named_len = if all.len() <= 6 { all.len() } else { 5 };
    let mut slices = Vec::with_capacity(named_len + 1);
    for (i, (name, value)) in all.iter().take(named_len).enumerate() {
        slices.push(DonutSlice {
            name: name.clone(),
            value: *value,
            share: *value / total,
            color_key: SERIES_COLOR_KEYS[i % SERIES_COLOR_KEYS.len()],
        });
    }
    if all.len() > named_len {
        let rest_val: f64 = all.iter().skip(named_len).map(|(_, v)| *v).sum();
        slices.push(DonutSlice {
            name: other_label.to_owned(),
            value: rest_val,
            share: rest_val / total,
            color_key: "series-6",
        });
    }
    slices
}

pub(crate) fn frame_stopped_copy(reason: &str, t: Theme) -> (&'static str, &'static str) {
    match reason {
        "hung" => (
            t.tr("The page stopped answering", "页面没有响应"),
            t.tr(
                "It was closed so it can't slow Kettu down.",
                "已把它关掉，免得拖慢 Kettu。",
            ),
        ),
        "flood" => (
            t.tr("The page was stopped", "页面已被停止"),
            t.tr(
                "It sent the plugin more messages than Kettu allows.",
                "它发给插件的消息超过了 Kettu 允许的量。",
            ),
        ),
        "focus" => (
            t.tr("The page was stopped", "页面已被停止"),
            t.tr(
                "It kept taking the keyboard while you typed somewhere else.",
                "你在别处打字时，它一直抢走键盘。",
            ),
        ),
        "left" => (
            t.tr("The page was stopped", "页面已被停止"),
            t.tr(
                "A plugin's page can't open another address or load itself again.",
                "插件的页面不能打开别的网址，也不能自己重新加载。",
            ),
        ),
        _ => (
            t.tr("The page didn't open", "页面没能打开"),
            t.tr(
                "It may be too large for this computer, or something blocked it.",
                "可能是页面太大，也可能是被拦下了。",
            ),
        ),
    }
}

pub(crate) fn frame_theme_json(dark: bool) -> Value {
    if dark {
        serde_json::json!({
            "mode": "dark",
            "tokens": {
                "--bg-app": "#141416",
                "--bg-sidebar": "#18181b",
                "--bg-surface": "#212124",
                "--bg-subtle": "#2a2a2d",
                "--border-default": "rgb(255 255 255 / 12%)",
                "--border-subtle": "rgb(255 255 255 / 8%)",
                "--text-primary": "#d0d0d0",
                "--text-secondary": "#ababad",
                "--text-tertiary": "#98989b",
                "--focus": "#5b9aff",
                "--primary-foreground": "#a3c6ff",
                "--success": "#6fbf8f",
                "--warning": "#d9b463",
                "--danger": "#ea8a7d"
            }
        })
    } else {
        serde_json::json!({
            "mode": "light",
            "tokens": {
                "--bg-app": "#ffffff",
                "--bg-sidebar": "#f8f8f8",
                "--bg-surface": "#ffffff",
                "--bg-subtle": "#f4f4f5",
                "--border-default": "rgb(0 0 0 / 10%)",
                "--border-subtle": "rgb(0 0 0 / 6%)",
                "--text-primary": "#383838",
                "--text-secondary": "#5c5c5c",
                "--text-tertiary": "#686868",
                "--focus": "#0060e2",
                "--primary-foreground": "#0a59cc",
                "--success": "#2e7550",
                "--warning": "#936600",
                "--danger": "#ac3b2d"
            }
        })
    }
}

pub(crate) fn missing_settings_words(items: &[WireMissingSetting], zh: bool) -> String {
    let names: Vec<&str> = items.iter().map(|m| m.title.as_str()).collect();
    match names.split_last() {
        None => String::new(),
        Some((last, [])) => (*last).to_owned(),
        Some((last, leading)) if zh => format!("{}和{last}", leading.join("、")),
        Some((last, [first])) => format!("{first} and {last}"),
        Some((last, leading)) => format!("{}, and {last}", leading.join(", ")),
    }
}
