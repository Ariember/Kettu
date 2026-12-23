//! Wire helpers, payload builders, form/picture collectors, and async image decoding
//! for embedded plugin view cards (`overview.card`, `usage.card`, and inline slot cards).

use std::{collections::BTreeMap, sync::Arc};

use gpui::{Hsla, Image, ImageFormat};
use serde::Deserialize;
use serde_json::{Value, json};

pub(crate) use crate::market_live::views::model::{
    FormValue, PluginChartSeries, PluginEmptyText, PluginFieldItem, PluginFormField,
    PluginListGroup, PluginPageBlock, PluginProgress, PluginTableAsk, PluginTableColumn,
    PluginTablePaging, PluginTableRow, PluginTableSort, PluginValueStyle, PluginViewAction,
    PluginViewBadge, PluginViewContent, PluginViewError, PluginViewField, PluginViewRow,
    SERIES_COLOR_KEYS, WireViewsActionResponse, WireViewsDataResponse, action_error_text,
    chart_scale, column_aligns_end, donut_slices, form_field_missing, form_field_problem,
    form_problem_text, form_start_values, format_duration_ms, format_number_value, format_percent,
    format_plain_number, format_plugin_value, read_number_input, sorted_table_rows,
    tone_bar_color_key, tone_pill, view_error_title, view_icon_name,
};
use crate::{base64::decode_base64, ui::Theme};

/// Maximum decoded byte size accepted for an embedded plugin image (`4 MiB`).
const MAX_CARD_IMAGE_BYTES: usize = 4 * 1024 * 1024;
/// Maximum recursion depth when collecting forms or pictures from nested blocks.
const MAX_WALK_DEPTH: usize = 6;

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireChangedViewItem {
    pub(super) view: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireViewsChangedPush {
    pub(super) event: String,
    #[serde(default)]
    pub(super) plugin_id: Option<String>,
    #[serde(default)]
    pub(super) views: Option<Vec<WireChangedViewItem>>,
}

pub(super) fn card_icon_name(name: Option<&str>) -> &'static str {
    view_icon_name(name).unwrap_or("PuzzleIcon")
}

pub(super) fn tone_colors(tone: Option<&str>, t: Theme) -> (Hsla, Hsla) {
    match tone {
        Some("info") => (t.c("info-tint"), t.c("info")),
        Some("success") => (t.c("success-tint"), t.c("success")),
        Some("warning") => (t.c("warning-tint"), t.c("warning")),
        Some("danger") => (t.c("danger-tint"), t.c("danger")),
        _ => (t.c("bg-subtle"), t.c("text-secondary")),
    }
}

pub(super) fn tone_bar_color(tone: Option<&str>, t: Theme) -> Hsla {
    t.c(tone_bar_color_key(tone))
}

pub(super) fn card_error_title(code: &str, t: Theme) -> &'static str {
    view_error_title(code, t)
}

pub(super) fn card_action_error_text(
    code: &str,
    label: &str,
    detail: Option<&str>,
    t: Theme,
) -> String {
    action_error_text(code, label, detail, t)
}

pub(super) fn progress_ratio(done: f64, total: f64) -> f32 {
    if !done.is_finite() || !total.is_finite() || total <= 0.0 {
        return 0.0;
    }
    (done / total).clamp(0.0, 1.0) as f32
}

pub(super) fn card_action_busy_key(
    action_id: &str,
    block: Option<&str>,
    row_id: Option<&str>,
) -> String {
    format!(
        "{}:{}:{}",
        action_id,
        block.unwrap_or(""),
        row_id.unwrap_or("")
    )
}

pub(super) fn form_state_key(card_key: &str, form_id: &str) -> String {
    format!("{card_key}:{form_id}")
}

/// Builds the `views.data` market-service request payload for an embedded plugin view.
pub(crate) fn build_card_data_payload(
    plugin_id: &str,
    view_id: &str,
    about: Value,
    tables: &BTreeMap<String, PluginTableAsk>,
    project_path: Option<&str>,
) -> Value {
    let mut payload = json!({
        "action": "views.data",
        "pluginId": plugin_id,
        "viewId": view_id,
    });
    if !about.is_null() {
        payload["about"] = about;
    }
    if !tables.is_empty()
        && let Ok(val) = serde_json::to_value(tables)
    {
        payload["tables"] = val;
    }
    if let Some(folder) = project_path.filter(|s| !s.trim().is_empty()) {
        payload["projectPath"] = Value::String(folder.to_owned());
    }
    payload
}

/// Builds the `views.action` market-service request payload for an embedded plugin view.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_card_action_payload(
    plugin_id: &str,
    view_id: &str,
    about: Value,
    action_id: &str,
    block: Option<&str>,
    row_id: Option<&str>,
    values: Option<&Value>,
    project_path: Option<&str>,
) -> Value {
    let mut payload = json!({
        "action": "views.action",
        "pluginId": plugin_id,
        "viewId": view_id,
        "actionId": action_id,
    });
    if !about.is_null() {
        payload["about"] = about;
    }
    if let Some(b) = block.filter(|s| !s.trim().is_empty()) {
        payload["block"] = Value::String(b.to_owned());
    }
    if let Some(r) = row_id.filter(|s| !s.trim().is_empty()) {
        payload["row"] = Value::String(r.to_owned());
    }
    if let Some(v) = values {
        payload["values"] = v.clone();
    }
    if let Some(folder) = project_path.filter(|s| !s.trim().is_empty()) {
        payload["projectPath"] = Value::String(folder.to_owned());
    }
    payload
}

/// Formats a live `since`/`until` elapsed duration for `Progress` blocks and `List` rows.
pub(super) fn format_elapsed_text(
    since: Option<u64>,
    until: Option<u64>,
    now_ms: u64,
    zh: bool,
) -> Option<String> {
    if let Some(start) = since {
        let elapsed = now_ms.saturating_sub(start);
        return Some(format_duration_ms(elapsed, zh));
    }
    if let Some(target) = until {
        let remaining = target.saturating_sub(now_ms);
        return Some(if remaining == 0 {
            if zh { "已到期" } else { "Done" }.to_owned()
        } else {
            format_duration_ms(remaining, zh)
        });
    }
    None
}

/// Decodes a bounded `data:image/*;base64,...` URL off the UI thread into an `Arc<gpui::Image>`.
/// Supports PNG, JPEG, WebP, GIF, and sanitized SVG (rejecting `<script` and `javascript:`).
pub(super) fn decode_card_data_image(src: &str) -> Option<Arc<Image>> {
    let rest = src.strip_prefix("data:image/")?;
    let (mime_part, b64) = rest.split_once(";base64,")?;
    let format = match mime_part.to_ascii_lowercase().as_str() {
        "png" => ImageFormat::Png,
        "jpeg" | "jpg" => ImageFormat::Jpeg,
        "webp" => ImageFormat::Webp,
        "gif" => ImageFormat::Gif,
        "svg+xml" => ImageFormat::Svg,
        _ => return None,
    };
    let bytes = decode_base64(b64, MAX_CARD_IMAGE_BYTES)?;
    if bytes.is_empty() {
        return None;
    }
    if format == ImageFormat::Svg {
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return None;
        };
        let lower = text.to_ascii_lowercase();
        if lower.contains("<script") || lower.contains("javascript:") {
            return None;
        }
    }
    Some(Arc::new(Image::from_bytes(format, bytes)))
}

/// Collects all `(picture.hash, picture.src)` pairs inside a `PluginViewContent` for async decode.
pub(super) fn collect_view_pictures(view: &PluginViewContent) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let PluginViewContent::Page { blocks, .. } = view {
        collect_block_pictures(blocks, 0, &mut out);
    }
    out
}

fn collect_block_pictures(
    blocks: &[PluginPageBlock],
    depth: usize,
    out: &mut Vec<(String, String)>,
) {
    if depth > MAX_WALK_DEPTH {
        return;
    }
    for block in blocks {
        match block {
            PluginPageBlock::Image {
                picture: Some(pic), ..
            } => {
                if let Some(src) = pic.src.as_deref().filter(|s| !s.is_empty()) {
                    out.push((pic.hash.clone(), src.to_owned()));
                }
            }
            PluginPageBlock::Tabs { tabs, .. } => {
                for tab in tabs {
                    collect_block_pictures(&tab.blocks, depth + 1, out);
                }
            }
            PluginPageBlock::Columns { columns, .. } => {
                for col in columns {
                    collect_block_pictures(&col.blocks, depth + 1, out);
                }
            }
            PluginPageBlock::Disclosure { blocks: inner, .. } => {
                collect_block_pictures(inner, depth + 1, out);
            }
            _ => {}
        }
    }
}

/// Collects all `(form_id, fields)` pairs in a `PluginViewContent` using the same path keys
/// that `blocks.rs` uses when rendering `Form` views and nested `PluginPageBlock::Form` blocks.
pub(super) fn collect_view_forms<'a>(
    view: &'a PluginViewContent,
) -> Vec<(String, &'a [PluginFormField])> {
    let mut out = Vec::new();
    match view {
        PluginViewContent::Form { fields, .. } => {
            out.push(("root-form".to_owned(), fields.as_slice()));
        }
        PluginViewContent::Page { blocks, .. } => {
            collect_block_forms(blocks, "root", 0, &mut out);
        }
        _ => {}
    }
    out
}

fn collect_block_forms<'a>(
    blocks: &'a [PluginPageBlock],
    path_prefix: &str,
    depth: usize,
    out: &mut Vec<(String, &'a [PluginFormField])>,
) {
    if depth > MAX_WALK_DEPTH {
        return;
    }
    for (idx, block) in blocks.iter().enumerate() {
        let block_path = format!("{path_prefix}-b{idx}");
        match block {
            PluginPageBlock::Form { id, fields, .. } => {
                let form_id = id.clone().unwrap_or(block_path);
                out.push((form_id, fields.as_slice()));
            }
            PluginPageBlock::Tabs { tabs, .. } => {
                for tab in tabs {
                    let tab_prefix = format!("{block_path}-tab-{}", tab.id);
                    collect_block_forms(&tab.blocks, &tab_prefix, depth + 1, out);
                }
            }
            PluginPageBlock::Columns { columns, .. } => {
                for (c_ix, col) in columns.iter().enumerate() {
                    let col_prefix = format!("{block_path}-c{c_ix}");
                    collect_block_forms(&col.blocks, &col_prefix, depth + 1, out);
                }
            }
            PluginPageBlock::Disclosure { blocks: inner, .. } => {
                let disc_prefix = format!("{block_path}-disc");
                collect_block_forms(inner, &disc_prefix, depth + 1, out);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn deserializes_full_page_with_form_table_and_image_blocks() {
        let raw = json!({
            "action": "views.data",
            "pluginId": "acme.metrics",
            "viewId": "summary",
            "ok": true,
            "view": {
                "kind": "page",
                "scope": ["main", "24h"],
                "refreshSeconds": 2,
                "blocks": [
                    {
                        "type": "image",
                        "alt": "Chart snapshot",
                        "caption": "Latest build trend",
                        "picture": {
                            "hash": "abc123",
                            "src": "data:image/png;base64,iVBORw0KGgo=",
                            "width": 320,
                            "height": 180
                        }
                    },
                    {
                        "type": "table",
                        "id": "runs",
                        "columns": [
                            { "key": "name", "label": "Run", "sortable": true },
                            { "key": "ms", "label": "Duration", "format": "duration", "sortable": true }
                        ],
                        "rows": [
                            {
                                "id": "r1",
                                "cells": { "name": "CI", "ms": 2500 },
                                "actions": [
                                    { "id": "retry", "label": "Retry" },
                                    { "id": "delete", "label": "Delete", "destructive": true, "confirm": "Delete run?" }
                                ]
                            }
                        ],
                        "paging": { "page": 1, "pages": 3, "total": 25 }
                    },
                    {
                        "type": "form",
                        "id": "filter-form",
                        "fields": [
                            { "type": "text", "key": "branch", "label": "Branch", "value": "main", "required": true },
                            { "type": "switch", "key": "onlyFailed", "label": "Failed only", "value": false }
                        ],
                        "submit": { "id": "apply", "label": "Apply", "primary": true }
                    },
                    {
                        "type": "futureBlockType",
                        "foo": "bar"
                    }
                ]
            }
        });
        let resp: WireViewsDataResponse = serde_json::from_value(raw).expect("valid response");
        assert!(resp.ok);
        let view = resp.view.expect("view content");
        assert_eq!(view.refresh_seconds(), Some(5));
        assert_eq!(view.scope(), &["main", "24h"]);

        let pics = collect_view_pictures(&view);
        assert_eq!(pics.len(), 1);
        assert_eq!(pics[0].0, "abc123");

        let forms = collect_view_forms(&view);
        assert_eq!(forms.len(), 1);
        assert_eq!(forms[0].0, "filter-form");
        assert_eq!(forms[0].1.len(), 2);
    }

    #[test]
    fn decodes_raster_and_sanitized_svg_data_urls_and_rejects_scripted_svg() {
        // 1x1 transparent PNG base64
        let png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        assert!(decode_card_data_image(png).is_some());

        // Safe SVG: `<svg xmlns="http://www.w3.org/2000/svg"/>`
        let safe_svg =
            "data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciLz4=";
        assert!(decode_card_data_image(safe_svg).is_some());

        // Scripted SVG: `<svg><script>alert(1)</script></svg>`
        let evil_svg = "data:image/svg+xml;base64,PHN2Zz48c2NyaXB0PmFsZXJ0KDEpPC9zY3JpcHQ+PC9zdmc+";
        assert!(decode_card_data_image(evil_svg).is_none());

        assert!(decode_card_data_image("https://example.com/a.png").is_none());
        assert!(decode_card_data_image("data:text/plain;base64,aGVsbG8=").is_none());
    }

    #[test]
    fn builds_payloads_with_about_tables_and_form_values() {
        let mut tables = BTreeMap::new();
        tables.insert(
            "runs".to_owned(),
            PluginTableAsk {
                page: Some(2),
                sort: Some(PluginTableSort {
                    column: "ms".to_owned(),
                    descending: true,
                }),
            },
        );
        let data_payload = build_card_data_payload(
            "acme.metrics",
            "summary",
            json!({ "kind": "card", "entry": "ov-summary" }),
            &tables,
            Some("/repo"),
        );
        assert_eq!(data_payload["action"], "views.data");
        assert_eq!(data_payload["about"]["kind"], "card");
        assert_eq!(data_payload["about"]["entry"], "ov-summary");
        assert_eq!(data_payload["tables"]["runs"]["page"], 2);
        assert_eq!(data_payload["tables"]["runs"]["sort"]["column"], "ms");
        assert_eq!(data_payload["tables"]["runs"]["sort"]["descending"], true);
        assert_eq!(data_payload["projectPath"], "/repo");

        let values = json!({ "branch": "main", "onlyFailed": true });
        let action_payload = build_card_action_payload(
            "acme.metrics",
            "summary",
            json!({ "kind": "code", "entry": "fence-1", "language": "sql", "code": "SELECT 1" }),
            "apply",
            Some("filter-form"),
            None,
            Some(&values),
            None,
        );
        assert_eq!(action_payload["action"], "views.action");
        assert_eq!(action_payload["actionId"], "apply");
        assert_eq!(action_payload["block"], "filter-form");
        assert_eq!(action_payload["values"]["branch"], "main");
        assert_eq!(action_payload["about"]["kind"], "code");
        assert!(action_payload.get("projectPath").is_none());
    }
}
