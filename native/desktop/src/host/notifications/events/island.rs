//! Plugin content-slot item parsing (`island.item` / `tray.widget`) and
//! Dynamic Island plugin line rendering.
//!
//! Follows `src/shared/plugin-slot-content.ts` limits and upstream
//! `src/main/island/notices.ts`: plugin lines never wear an agent mark and
//! always display the plugin's own name beside their text so third-party copy
//! cannot pass for Kettu's own notifications.
use crate::{
    Workbench,
    market_live::{
        slots::{Entry, SlotItemLead, SlotItemTarget},
        views::model::{PluginViewOpen, view_icon_name},
    },
    ui::{Theme, col, icon, row},
};
use gpui::{Context, Div, FontWeight, Hsla, Role, div, prelude::*, px};
use serde_json::Value;

const MAX_ISLAND_PLUGIN_LINES: usize = 4;
const MAX_ITEM_TEXT_CHARS: usize = 80;
const MAX_ITEM_DETAIL_CHARS: usize = 200;
const MAX_ITEM_VALUE_CHARS: usize = 24;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SlotTone {
    Neutral,
    Info,
    Success,
    Warning,
    Danger,
}

impl SlotTone {
    fn parse(raw: Option<&str>) -> Option<Self> {
        match raw? {
            "neutral" => Some(Self::Neutral),
            "info" => Some(Self::Info),
            "success" => Some(Self::Success),
            "warning" => Some(Self::Warning),
            "danger" => Some(Self::Danger),
            _ => None,
        }
    }

    pub(crate) fn color(self, t: Theme) -> Hsla {
        match self {
            Self::Neutral => t.c("text-secondary"),
            Self::Info => t.c("info"),
            Self::Success => t.c("success"),
            Self::Warning => t.c("warning"),
            Self::Danger => t.c("danger"),
        }
    }
}

/// Sanitized representation of a single `PluginSlotItem` from `plugin-slot-content.ts`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SlotItem {
    pub(crate) id: Option<String>,
    pub(crate) text: String,
    pub(crate) detail: Option<String>,
    pub(crate) value: Option<String>,
    pub(crate) tone: Option<SlotTone>,
    pub(crate) icon: Option<String>,
    pub(crate) progress: Option<f32>,
    pub(crate) open: Option<PluginViewOpen>,
    pub(crate) url: Option<String>,
}

impl SlotItem {
    /// Returns the short figure/badge text: explicit `value`, else rounded `progress%`.
    pub(crate) fn display_value(&self) -> Option<String> {
        if let Some(value) = &self.value {
            return Some(value.clone());
        }
        self.progress.map(|pct| format!("{}%", pct.round() as u8))
    }

    /// Converts this sanitized item into a unified `SlotItemLead` for click routing.
    pub(crate) fn to_lead(&self) -> SlotItemLead {
        SlotItemLead {
            id: self.id.clone(),
            open: self.open.clone(),
            url: self.url.clone(),
        }
    }
}

fn sanitize_line(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut prev_space = true;
    for ch in raw.chars() {
        let mapped = if ch.is_control() || ch.is_whitespace() {
            ' '
        } else {
            ch
        };
        if mapped == ' ' {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(mapped);
            prev_space = false;
        }
    }
    let trimmed = out.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let keep = max_chars.saturating_sub(1);
    let mut clipped: String = trimmed.chars().take(keep).collect();
    while clipped.ends_with(' ') {
        clipped.pop();
    }
    clipped.push('…');
    clipped
}

/// Parses a single wire `PluginSlotItem` JSON value according to `PLUGIN_ITEM_LIMITS`.
fn parse_slot_item(value: &Value) -> Option<SlotItem> {
    let obj = value.as_object()?;
    let text = sanitize_line(obj.get("text")?.as_str()?, MAX_ITEM_TEXT_CHARS);
    if text.is_empty() {
        return None;
    }
    let lead = SlotItemLead::from_raw_value(value);
    let detail = obj
        .get("detail")
        .and_then(Value::as_str)
        .map(|s| sanitize_line(s, MAX_ITEM_DETAIL_CHARS))
        .filter(|s| !s.is_empty());
    let val = obj
        .get("value")
        .and_then(Value::as_str)
        .map(|s| sanitize_line(s, MAX_ITEM_VALUE_CHARS))
        .filter(|s| !s.is_empty());
    let tone = SlotTone::parse(obj.get("tone").and_then(Value::as_str));
    let icon = obj
        .get("icon")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let progress = obj
        .get("progress")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .map(|v| (v as f32).clamp(0., 100.));

    Some(SlotItem {
        id: lead.id,
        text,
        detail,
        value: val,
        tone,
        icon,
        progress,
        open: lead.open,
        url: lead.url,
    })
}

/// Returns the first valid `SlotItem` from a slot's item payload list.
pub(crate) fn first_slot_item(items: &[Value]) -> Option<SlotItem> {
    items.iter().find_map(parse_slot_item)
}

/// Resolves a Hugeicons asset name from the item's icon, then entry's icon, then `PuzzleIcon`.
pub(crate) fn resolve_icon(item: Option<&SlotItem>, entry_icon: Option<&str>) -> &'static str {
    view_icon_name(item.and_then(|i| i.icon.as_deref()))
        .or_else(|| view_icon_name(entry_icon))
        .unwrap_or("PuzzleIcon")
}

/// Formats the island subtitle, always attributing the line to `plugin_name`.
fn format_island_detail(item: &SlotItem, plugin_name: &str, fallback_plugin: &str) -> String {
    let owner = sanitize_line(plugin_name, 48);
    let owner = if owner.is_empty() {
        fallback_plugin
    } else {
        owner.as_str()
    };
    match item.detail.as_deref() {
        Some(detail) if !detail.eq_ignore_ascii_case(owner) => format!("{detail} · {owner}"),
        _ => owner.to_owned(),
    }
}

pub(super) struct IslandPluginLine {
    entry: Entry,
    item: SlotItem,
}

impl Workbench {
    pub(super) fn collect_island_plugin_lines(&self) -> Vec<IslandPluginLine> {
        if self.live.is_none() || self.is_remote_workspace() || !self.settings.notification_island {
            return Vec::new();
        }
        let mut lines = Vec::new();
        for entry in self.plugin_slots("island.item") {
            if !entry.shown {
                continue;
            }
            let raw_items = self.plugin_slot_items(entry);
            let Some(item) = first_slot_item(&raw_items) else {
                continue;
            };
            lines.push(IslandPluginLine {
                entry: entry.clone(),
                item,
            });
            if lines.len() >= MAX_ISLAND_PLUGIN_LINES {
                break;
            }
        }
        lines
    }

    pub(super) fn render_island_plugin_lines(
        &self,
        lines: Vec<IslandPluginLine>,
        card_width: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let fallback_plugin = t.tr("Plugin", "插件");
        let view_label = t.tr("View", "查看");
        let mut list = col().w(px(card_width)).gap(px(6.));
        for (idx, line) in lines.into_iter().enumerate() {
            let entry = line.entry;
            let item = line.item;
            let icon_name = resolve_icon(Some(&item), entry.icon.as_deref());
            let subtitle = format_island_detail(&item, &entry.plugin_name, fallback_plugin);
            let badge = item.display_value();
            let tone_color = item.tone.map(|tone| tone.color(t));
            let icon_color = tone_color.unwrap_or_else(|| t.c("text-secondary"));
            let progress = item.progress;
            let target = SlotItemTarget::Item(item.to_lead());
            let aria = format!("{}. {subtitle}", item.text);
            let key_id = ("island-plugin-line", idx);

            let mut card = col()
                .id(key_id)
                .role(Role::Button)
                .aria_label(aria)
                .relative()
                .occlude()
                .w_full()
                .overflow_hidden()
                .rounded(px(12.))
                .border_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-surface"))
                .shadow_md()
                .cursor_pointer()
                .focusable()
                .tab_stop(true)
                .hover(|s| s.bg(t.c("bg-subtle")))
                .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.invoke_plugin_slot_item(entry.clone(), target.clone(), window, cx);
                }))
                .child(
                    row()
                        .w_full()
                        .px(px(12.))
                        .py(px(9.))
                        .gap(px(9.))
                        .child(
                            row()
                                .size(px(24.))
                                .flex_shrink_0()
                                .justify_center()
                                .rounded(px(7.))
                                .bg(t.c("bg-subtle"))
                                .child(icon(icon_name, 14., icon_color)),
                        )
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(1.))
                                .child(
                                    div()
                                        .w_full()
                                        .truncate()
                                        .line_height(px(17.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-primary"))
                                        .child(item.text),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .truncate()
                                        .line_height(px(15.))
                                        .text_size(px(t.ui - 1.5))
                                        .text_color(t.c("text-secondary"))
                                        .child(subtitle),
                                ),
                        )
                        .when_some(badge, |el, val| {
                            el.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(t.ui - 1.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(tone_color.unwrap_or_else(|| t.c("text-primary")))
                                    .child(val),
                            )
                        })
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(t.ui - 1.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-tertiary"))
                                .child(view_label),
                        ),
                );

            if let Some(pct) = progress {
                let bar_color = tone_color.unwrap_or_else(|| t.c("control-on"));
                card = card.child(
                    div().w_full().h(px(2.)).bg(t.c("bg-subtle")).child(
                        div()
                            .h_full()
                            .w(gpui::relative((pct / 100.).clamp(0., 1.)))
                            .bg(bar_color),
                    ),
                );
            }

            list = list.child(card);
        }
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_slot_item_with_limits_sanitization_and_clamping() {
        let long_text = format!("  hello\n\t{}  ", "a".repeat(120));
        let raw = json!({
            "id": "build-42",
            "text": long_text,
            "detail": "Branch\rmain   pipeline",
            "value": "  99%  ",
            "tone": "warning",
            "icon": "rocket",
            "progress": 140.0,
            "open": { "view": "pipeline", "params": { "id": "42" } },
            "url": "https://ci.example.com/builds/42"
        });
        let parsed = parse_slot_item(&raw).expect("valid slot item");
        assert_eq!(parsed.id.as_deref(), Some("build-42"));
        assert_eq!(parsed.text.chars().count(), MAX_ITEM_TEXT_CHARS);
        assert!(parsed.text.ends_with('…'));
        assert!(!parsed.text.contains('\n'));
        assert_eq!(parsed.detail.as_deref(), Some("Branch main pipeline"));
        assert_eq!(parsed.value.as_deref(), Some("99%"));
        assert_eq!(parsed.tone, Some(SlotTone::Warning));
        assert_eq!(parsed.icon.as_deref(), Some("rocket"));
        assert_eq!(parsed.progress, Some(100.0));
        assert_eq!(parsed.display_value().as_deref(), Some("99%"));
        assert_eq!(
            parsed.open.as_ref().map(|o| o.view.as_str()),
            Some("pipeline")
        );
        assert_eq!(
            parsed.url.as_deref(),
            Some("https://ci.example.com/builds/42")
        );
    }

    #[test]
    fn rejects_empty_text_and_builds_protocol_subjects() {
        assert!(parse_slot_item(&json!({ "text": "   \n\t " })).is_none());
        assert!(parse_slot_item(&json!({ "value": "3" })).is_none());

        let with_id = parse_slot_item(&json!({ "id": "row-1", "text": "PR #12" })).unwrap();
        assert_eq!(
            with_id.to_lead().subject(),
            json!({ "kind": "item", "id": "row-1" })
        );

        let without_id = parse_slot_item(&json!({ "text": "Idle", "progress": 42.6 })).unwrap();
        assert_eq!(without_id.to_lead().subject(), json!({ "kind": "item" }));
        assert_eq!(without_id.display_value().as_deref(), Some("43%"));

        // Control characters in id and unsafe urls are dropped instead of crashing or leaking.
        let bad_id = parse_slot_item(&json!({
            "id": "bad\nid",
            "text": "OK",
            "url": "javascript:alert(1)"
        }))
        .unwrap();
        assert!(bad_id.id.is_none());
        assert!(bad_id.url.is_none());
        assert_eq!(bad_id.to_lead().subject(), json!({ "kind": "item" }));
    }

    #[test]
    fn resolves_icons_and_always_attributes_plugin_name() {
        let item = parse_slot_item(&json!({
            "text": "CI Passing",
            "detail": "3 checks",
            "icon": "check"
        }))
        .unwrap();
        assert_eq!(resolve_icon(Some(&item), Some("rocket")), "Tick02Icon");
        assert_eq!(resolve_icon(None, Some("rocket")), "RocketIcon");
        assert_eq!(resolve_icon(None, Some("unknown-icon")), "PuzzleIcon");
        assert_eq!(
            format_island_detail(&item, "GitHub Actions", "Plugin"),
            "3 checks · GitHub Actions"
        );
        // Never hides the plugin name even when detail matches or is blank.
        let bare = parse_slot_item(&json!({ "text": "OK" })).unwrap();
        assert_eq!(format_island_detail(&bare, "Linear", "Plugin"), "Linear");
        assert_eq!(format_island_detail(&bare, "   ", "Plugin"), "Plugin");
    }
}
