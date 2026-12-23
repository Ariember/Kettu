use serde_json::Value;

use super::widgets::{hint, mark, pill, title, trigger};
use crate::{
    Workbench,
    market_live::slots::{Entry, SlotItemLead, SlotItemTarget},
    ui::{Theme, col, row},
};
use gpui::{Context, Div, Hsla, div, prelude::*, px, relative};
use gpui_component::tooltip::Tooltip;

/// Upstream `board-pane.tsx` shows up to 4 plugin rows directly under Status and folds the rest.
pub(super) const BOARD_PLUGIN_STATUS_LIMIT: usize = 4;
/// Matches `PLUGIN_ITEM_LIMITS.items` in `src/shared/plugin-slot-content.ts`.
const MAX_ITEMS_PER_ENTRY: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PluginStatusTone {
    Neutral,
    Info,
    Success,
    Warning,
    Danger,
}

impl PluginStatusTone {
    fn from_wire(raw: Option<&str>) -> Self {
        match raw {
            Some("info") => Self::Info,
            Some("success") => Self::Success,
            Some("warning") => Self::Warning,
            Some("danger") => Self::Danger,
            _ => Self::Neutral,
        }
    }

    fn colors(self, t: Theme) -> (Hsla, Hsla) {
        match self {
            Self::Info => (t.c("info-tint"), t.c("info")),
            Self::Success => (t.c("success-tint"), t.c("success")),
            Self::Warning => (t.c("warning-tint"), t.c("warning")),
            Self::Danger => (t.c("danger-tint"), t.c("danger")),
            Self::Neutral => (t.c("bg-hover"), t.c("text-secondary")),
        }
    }

    fn bar_color(self, t: Theme) -> Hsla {
        match self {
            Self::Info => t.c("info"),
            Self::Success => t.c("success"),
            Self::Warning => t.c("warning"),
            Self::Danger => t.c("danger"),
            Self::Neutral => t.c("text-secondary"),
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct PluginStatusRow {
    pub(super) entry: Entry,
    pub(super) raw_item: Value,
    pub(super) lead: SlotItemLead,
    pub(super) item_key: String,
    pub(super) text: String,
    pub(super) detail: Option<String>,
    pub(super) value: Option<String>,
    pub(super) tone: PluginStatusTone,
    pub(super) icon_name: &'static str,
    pub(super) progress: Option<f32>,
    pub(super) is_error: bool,
}

impl PartialEq for PluginStatusRow {
    fn eq(&self, other: &Self) -> bool {
        self.entry.key == other.entry.key
            && self.entry.plugin_id == other.entry.plugin_id
            && self.entry.plugin_name == other.entry.plugin_name
            && self.entry.title == other.entry.title
            && self.entry.icon == other.entry.icon
            && self.entry.view == other.entry.view
            && self.raw_item == other.raw_item
            && self.lead == other.lead
            && self.item_key == other.item_key
            && self.text == other.text
            && self.detail == other.detail
            && self.value == other.value
            && self.tone == other.tone
            && self.icon_name == other.icon_name
            && self.progress == other.progress
            && self.is_error == other.is_error
    }
}

pub(super) fn plugin_slot_icon_name(name: Option<&str>) -> &'static str {
    match name {
        Some("alert") => "Alert02Icon",
        Some("bell") => "Notification01Icon",
        Some("branch") => "GitBranchIcon",
        Some("bug") => "Bug01Icon",
        Some("calendar") => "Calendar01Icon",
        Some("chart") => "ChartLineData01Icon",
        Some("check") => "Tick02Icon",
        Some("clock") => "Clock01Icon",
        Some("code") => "CodeIcon",
        Some("comment") => "Comment01Icon",
        Some("database") => "DatabaseIcon",
        Some("file") => "File01Icon",
        Some("flag") => "Flag01Icon",
        Some("folder") => "Folder01Icon",
        Some("globe") => "GlobeIcon",
        Some("info") => "InformationCircleIcon",
        Some("link") => "Link01Icon",
        Some("list") => "ListViewIcon",
        Some("lock") => "LockIcon",
        Some("mail") => "Mail01Icon",
        Some("play") => "PlayIcon",
        Some("plus") => "PlusSignIcon",
        Some("pull-request") => "GitPullRequestIcon",
        Some("reload") => "ArrowReloadHorizontalIcon",
        Some("rocket") => "RocketIcon",
        Some("search") => "Search01Icon",
        Some("settings") => "Settings01Icon",
        Some("sparkles") => "SparklesIcon",
        Some("star") => "StarIcon",
        Some("tag") => "Tag01Icon",
        Some("tool") => "Wrench01Icon",
        Some("trash") => "Delete02Icon",
        Some("user") => "UserIcon",
        _ => "PuzzleIcon",
    }
}

fn non_empty_trimmed(value: Option<&Value>) -> Option<String> {
    let raw = value?.as_str()?.trim();
    (!raw.is_empty()).then(|| raw.to_owned())
}

fn string_or_number(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

pub(super) fn parse_plugin_status_item(
    entry: &Entry,
    raw_item: Value,
    ordinal: usize,
) -> Option<PluginStatusRow> {
    match &raw_item {
        Value::Object(map) => {
            if let Some(text) = non_empty_trimmed(map.get("text")) {
                let lead = SlotItemLead::from_raw_value(&raw_item);
                let item_key = match lead.id.as_deref() {
                    Some(id) => format!("{}:{id}", entry.key),
                    None => format!("{}:{ordinal}", entry.key),
                };
                let detail = non_empty_trimmed(map.get("detail"));
                let value = string_or_number(map.get("value"));
                let tone = PluginStatusTone::from_wire(map.get("tone").and_then(Value::as_str));
                let icon_token = map
                    .get("icon")
                    .and_then(Value::as_str)
                    .or(entry.icon.as_deref());
                let icon_name = plugin_slot_icon_name(icon_token);
                let progress = map
                    .get("progress")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite())
                    .map(|v| v.clamp(0.0, 100.0) as f32);
                return Some(PluginStatusRow {
                    entry: entry.clone(),
                    raw_item,
                    lead,
                    item_key,
                    text,
                    detail,
                    value,
                    tone,
                    icon_name,
                    progress,
                    is_error: false,
                });
            }
            if let Some(err) = map.get("error") {
                let detail = match err {
                    Value::Object(e) => non_empty_trimmed(e.get("detail"))
                        .or_else(|| non_empty_trimmed(e.get("code"))),
                    Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
                    _ => None,
                };
                return Some(PluginStatusRow {
                    entry: entry.clone(),
                    raw_item,
                    lead: SlotItemLead::default(),
                    item_key: format!("{}:err:{ordinal}", entry.key),
                    text: String::new(),
                    detail,
                    value: None,
                    tone: PluginStatusTone::Warning,
                    icon_name: "Alert02Icon",
                    progress: None,
                    is_error: true,
                });
            }
            None
        }
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return None;
            }
            Some(PluginStatusRow {
                entry: entry.clone(),
                text: trimmed.to_owned(),
                raw_item,
                lead: SlotItemLead::default(),
                item_key: format!("{}:{ordinal}", entry.key),
                detail: None,
                value: None,
                tone: PluginStatusTone::Neutral,
                icon_name: plugin_slot_icon_name(entry.icon.as_deref()),
                progress: None,
                is_error: false,
            })
        }
        _ => None,
    }
}

pub(super) fn collect_board_plugin_status(wb: &Workbench) -> Vec<PluginStatusRow> {
    let entries: Vec<Entry> = wb.plugin_slots("board.status").cloned().collect();
    let mut rows = Vec::new();
    for entry in entries {
        let items = wb.plugin_slot_items(&entry);
        for (ordinal, item) in items.into_iter().take(MAX_ITEMS_PER_ENTRY).enumerate() {
            if let Some(parsed) = parse_plugin_status_item(&entry, item, ordinal) {
                rows.push(parsed);
            }
        }
    }
    rows
}

impl Workbench {
    pub(super) fn board_plugin_status_row(&self, index: usize, cx: &mut Context<Self>) -> Div {
        let Some(item) = self.board.plugin_status.get(index) else {
            return div();
        };
        let t = self.theme;
        let plugin = item.entry.plugin_name.as_str();
        let display_title = if item.is_error {
            if t.zh {
                format!("{plugin} 状态加载失败")
            } else {
                format!("{plugin} could not update")
            }
        } else {
            item.text.clone()
        };
        let subtitle_text = if item.is_error {
            item.detail
                .clone()
                .unwrap_or_else(|| item.entry.title.clone())
        } else {
            item.detail.clone().unwrap_or_else(|| plugin.to_owned())
        };
        let (icon_bg, icon_fg) = item.tone.colors(t);
        let tip = if let Some(detail) = item.detail.as_deref() {
            format!("{display_title}\n{detail} · {plugin}")
        } else {
            format!("{display_title}\n{plugin}")
        };
        let aria = match item.value.as_deref() {
            Some(val) => format!("{display_title} {val}"),
            None => display_title.clone(),
        };
        let entry_for_click = item.entry.clone();
        let target_for_click = if item.is_error {
            SlotItemTarget::Error
        } else {
            SlotItemTarget::Item(item.lead.clone())
        };

        let top_line = row()
            .w_full()
            .min_w_0()
            .gap(px(6.))
            .child(title(display_title, t))
            .when_some(item.value.as_deref(), |r, val| {
                if item.tone == PluginStatusTone::Neutral {
                    r.child(
                        hint(val.to_owned(), t)
                            .flex_none()
                            .font_family(self.settings.code_family()),
                    )
                } else {
                    r.child(pill(val.to_owned(), icon_bg, icon_fg, t))
                }
            });

        let bar_color = item.tone.bar_color(t);
        let sub_line = row()
            .w_full()
            .min_w_0()
            .gap(px(6.))
            .child(hint(subtitle_text, t).flex_1().truncate())
            .when_some(item.progress, |r, pct| {
                r.child(
                    div()
                        .flex_none()
                        .w(px(36.))
                        .h(px(3.))
                        .rounded_full()
                        .bg(t.c("bg-selected"))
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .rounded_full()
                                .bg(bar_color)
                                .w(relative((pct / 100.0).clamp(0.0, 1.0))),
                        ),
                )
            });

        div().w_full().min_w_0().child(
            trigger(("board-plugin-status", index), aria, t)
                .w_full()
                .min_w_0()
                .p(px(8.))
                .gap(px(8.))
                .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                .child(mark(item.icon_name, icon_bg, icon_fg))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(top_line)
                        .child(sub_line),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.invoke_plugin_slot_item(
                        entry_for_click.clone(),
                        target_for_click.clone(),
                        window,
                        cx,
                    );
                })),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;

    use super::*;

    fn sample_entry(id: &str) -> Entry {
        Entry {
            plugin_id: "acme.ci".into(),
            plugin_name: "CI Radar".into(),
            slot: "board.status".into(),
            id: id.into(),
            key: format!("acme.ci:board.status:{id}"),
            title: "Build status".into(),
            description: Some("Shows pipeline status".into()),
            icon: Some("rocket".into()),
            view: Some("pipelines".into()),
            when: BTreeMap::new(),
            shown: true,
            offered: false,
            ..Default::default()
        }
    }

    #[test]
    fn parses_plugin_slot_item_with_progress_tone_and_icon_fallback() {
        let entry = sample_entry("ci");
        let raw = json!({
            "id": "job-42",
            "text": "Deploy staging",
            "detail": "3 / 4 steps",
            "value": "75%",
            "tone": "success",
            "progress": 75.5,
            "open": { "view": "job", "params": { "jobId": "42" } },
            "url": "https://ci.example.com/jobs/42"
        });
        let row = parse_plugin_status_item(&entry, raw.clone(), 0).expect("valid item");
        assert_eq!(row.item_key, "acme.ci:board.status:ci:job-42");
        assert_eq!(row.text, "Deploy staging");
        assert_eq!(row.detail.as_deref(), Some("3 / 4 steps"));
        assert_eq!(row.value.as_deref(), Some("75%"));
        assert_eq!(row.tone, PluginStatusTone::Success);
        assert_eq!(row.icon_name, "RocketIcon");
        assert_eq!(row.progress, Some(75.5));
        assert!(!row.is_error);
        assert_eq!(row.raw_item, raw);
        assert_eq!(row.lead.id.as_deref(), Some("job-42"));
        assert_eq!(
            row.lead.subject(),
            json!({ "kind": "item", "id": "job-42" })
        );
        assert_eq!(row.lead.open.as_ref().map(|o| o.view.as_str()), Some("job"));
        assert_eq!(
            row.lead.url.as_deref(),
            Some("https://ci.example.com/jobs/42")
        );
    }

    #[test]
    fn clamps_progress_rejects_empty_and_maps_error_items() {
        let entry = sample_entry("ci");
        assert!(parse_plugin_status_item(&entry, json!({ "text": "   " }), 0).is_none());
        assert!(parse_plugin_status_item(&entry, json!(null), 0).is_none());

        let clamped = parse_plugin_status_item(
            &entry,
            json!({ "text": "Build", "progress": 140.0, "icon": "check" }),
            1,
        )
        .expect("clamped");
        assert_eq!(clamped.progress, Some(100.0));
        assert_eq!(clamped.icon_name, "Tick02Icon");

        let err_row = parse_plugin_status_item(
            &entry,
            json!({ "error": { "code": "timeout", "detail": "Timed out" } }),
            2,
        )
        .expect("error row");
        assert!(err_row.is_error);
        assert_eq!(err_row.tone, PluginStatusTone::Warning);
        assert_eq!(err_row.icon_name, "Alert02Icon");
        assert_eq!(err_row.detail.as_deref(), Some("Timed out"));
    }
}
