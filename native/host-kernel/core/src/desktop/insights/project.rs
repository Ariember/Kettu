//! Bounded, secret-redacted wire projections matching `native/desktop/preview/live-thread-insights.ts`
//! and `native/desktop/src/thread_insights/model.rs`.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use crate::desktop::agents::catalog::harness_of;
use crate::desktop::history::{json_finite_nonneg_f64, json_safe_nonneg_i64, trim_js};

use super::store::{RawOutlineRow, RawSessionOutputs, RawSessionUsageRow};
use super::text::{message_anchor, parse_entry_id, safe_block, safe_line};

pub(crate) const MAX_WINDOW_ENTRIES: usize = 250;
pub(crate) const MAX_OUTLINE_ENTRIES: usize = 1_000;
const MAX_ARTIFACTS: usize = 64;
const MAX_REFERENCES: usize = 64;
const MAX_PLAN_ITEMS: usize = 100;
const MAX_ESTIMATE_ITEMS: usize = 200;
const MAX_SYSTEM_BLOCKS: usize = 40;
const MAX_TOOL_GROUPS: usize = 64;
const MAX_TOOLS_PER_GROUP: usize = 128;
const MAX_TOOL_CHANGES: usize = 32;
const MAX_CONTENT_ITEMS: usize = 40;
const MAX_LOCATIONS: usize = 40;

const MAX_LINE_CHARS: usize = 240;
pub(crate) const MAX_TITLE_CHARS: usize = 180;
const MAX_BODY_CHARS: usize = 1_200;
const MAX_REPLY_CHARS: usize = 2_000;
const MAX_ENTRY_TEXT_CHARS: usize = 24_000;
const MAX_RAW_INPUT_CHARS: usize = 8_000;
const MAX_DIFF_SIDE_CHARS: usize = 8_000;
const MAX_URL_CHARS: usize = 512;

const VALID_SOURCES: &[&str] = &[
    "claude",
    "codex",
    "opencode",
    "cline",
    "antigravity",
    "pi",
    "acp",
];

fn safe_u64(v: Option<&Value>) -> Option<u64> {
    v.and_then(json_safe_nonneg_i64).map(|n| n as u64)
}

fn safe_f64(v: Option<&Value>) -> Option<f64> {
    v.and_then(json_finite_nonneg_f64)
}

fn user_content_plain_text(content: Option<&Value>) -> String {
    let Some(arr) = content.and_then(Value::as_array) else {
        return String::new();
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in arr {
        if let Some(obj) = part.as_object()
            && obj.get("type").and_then(Value::as_str) == Some("text")
            && let Some(text) = obj.get("text").and_then(Value::as_str)
        {
            parts.push(text);
        }
    }
    parts.join("\n\n")
}

fn is_tool_content_digest(item: &Map<String, Value>) -> bool {
    item.get("type").and_then(Value::as_str) == Some("digest")
}

fn has_tool_digest(obj: &Map<String, Value>) -> bool {
    if obj.get("kind").and_then(Value::as_str) != Some("tool") {
        return false;
    }
    if obj.get("rawInputDigest").is_some_and(|v| !v.is_null())
        && obj.get("rawInput").is_none_or(Value::is_null)
    {
        return true;
    }
    obj.get("content")
        .and_then(Value::as_array)
        .is_some_and(|items| {
            items
                .iter()
                .filter_map(Value::as_object)
                .any(is_tool_content_digest)
        })
}

fn summarize_content_ref(raw_ref: Option<&Value>) -> String {
    let Some(obj) = raw_ref.and_then(Value::as_object) else {
        return String::new();
    };
    let Some(kind) = obj.get("kind").and_then(Value::as_str) else {
        return String::new();
    };
    match kind {
        "link" => {
            let name = obj
                .get("name")
                .and_then(Value::as_str)
                .map(|s| safe_line(s, MAX_TITLE_CHARS))
                .unwrap_or_default();
            let uri = obj
                .get("uri")
                .and_then(Value::as_str)
                .map(|s| safe_line(s, MAX_URL_CHARS))
                .unwrap_or_default();
            if !name.is_empty() && !uri.is_empty() && name != uri {
                format!("{name} ({uri})")
            } else if !name.is_empty() {
                name
            } else {
                uri
            }
        }
        "attachment" => obj
            .get("attachment")
            .and_then(Value::as_object)
            .and_then(|a| a.get("name"))
            .and_then(Value::as_str)
            .map(|s| safe_line(s, MAX_TITLE_CHARS))
            .unwrap_or_default(),
        "image" => obj
            .get("mimeType")
            .and_then(Value::as_str)
            .map(|s| safe_line(s, 64))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "image".to_owned()),
        "audio" | "video" => obj
            .get("name")
            .and_then(Value::as_str)
            .map(|s| safe_line(s, MAX_TITLE_CHARS))
            .filter(|s| !s.is_empty())
            .or_else(|| {
                obj.get("mimeType")
                    .and_then(Value::as_str)
                    .map(|s| safe_line(s, 64))
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| kind.to_owned()),
        "terminal" | "page" | "device" => obj
            .get("name")
            .and_then(Value::as_str)
            .map(|s| safe_line(s, MAX_TITLE_CHARS))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| kind.to_owned()),
        "unsupported" => obj
            .get("label")
            .and_then(Value::as_str)
            .map(|s| safe_line(s, MAX_TITLE_CHARS))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "unsupported".to_owned()),
        _ => String::new(),
    }
}

pub(crate) fn project_window_entry(raw: &Value, session_id: &str) -> Option<(String, Value)> {
    let obj = raw.as_object()?;
    let raw_id = obj.get("id").and_then(Value::as_str)?;
    let entry_id = parse_entry_id(raw_id).ok()?;
    let kind_str = obj.get("kind").and_then(Value::as_str)?;
    let anchor = message_anchor(session_id, entry_id);
    let at = safe_u64(obj.get("at"));

    let mut out = Map::new();
    out.insert("entryId".to_owned(), Value::String(entry_id.to_owned()));
    out.insert("anchor".to_owned(), Value::String(anchor));

    match kind_str {
        "user" => {
            let text = safe_block(&user_content_plain_text(obj.get("content")), MAX_BODY_CHARS).0;
            out.insert("kind".to_owned(), Value::String("user".to_owned()));
            out.insert("text".to_owned(), Value::String(text));
            out.insert("hasDigest".to_owned(), Value::Bool(false));
            out.insert("translatable".to_owned(), Value::Bool(false));
            if let Some(ms) = at {
                out.insert("at".to_owned(), json!(ms));
            }
        }
        "agent" => {
            let md = obj.get("markdown").and_then(Value::as_str).unwrap_or("");
            let text = safe_block(md, MAX_BODY_CHARS).0;
            out.insert("kind".to_owned(), Value::String("agent".to_owned()));
            out.insert("text".to_owned(), Value::String(text));
            out.insert("hasDigest".to_owned(), Value::Bool(false));
            out.insert("translatable".to_owned(), Value::Bool(false));
            if obj.get("streaming") == Some(&Value::Bool(true)) {
                out.insert("streaming".to_owned(), Value::Bool(true));
            }
            if let Some(ms) = at {
                out.insert("at".to_owned(), json!(ms));
            }
        }
        "thought" => {
            let md = obj.get("markdown").and_then(Value::as_str).unwrap_or("");
            let text = safe_block(md, MAX_BODY_CHARS).0;
            let streaming = obj.get("streaming") == Some(&Value::Bool(true));
            let translatable = !trim_js(&text).is_empty() && !streaming;
            out.insert("kind".to_owned(), Value::String("thought".to_owned()));
            out.insert("text".to_owned(), Value::String(text));
            out.insert("hasDigest".to_owned(), Value::Bool(false));
            out.insert("translatable".to_owned(), Value::Bool(translatable));
            if streaming {
                out.insert("streaming".to_owned(), Value::Bool(true));
            }
            if let Some(ms) = safe_u64(obj.get("durationMs")) {
                out.insert("durationMs".to_owned(), json!(ms));
            }
        }
        "tool" => {
            let digest = has_tool_digest(obj);
            let title = obj
                .get("title")
                .and_then(Value::as_str)
                .map(|s| safe_line(s, MAX_TITLE_CHARS))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Tool".to_owned());
            let mut preview = obj
                .get("description")
                .and_then(Value::as_str)
                .map(|s| safe_line(s, MAX_LINE_CHARS))
                .unwrap_or_default();
            if preview.is_empty()
                && let Some(items) = obj.get("content").and_then(Value::as_array)
            {
                for item in items {
                    let Some(io) = item.as_object() else {
                        continue;
                    };
                    if is_tool_content_digest(io) {
                        let size = safe_u64(io.get("size")).unwrap_or(0);
                        if io.get("of").and_then(Value::as_str) == Some("diff") {
                            let path = io
                                .get("path")
                                .and_then(Value::as_str)
                                .map(|s| safe_line(s, 160))
                                .unwrap_or_default();
                            preview = format!("{path} ({size} B)");
                        } else {
                            let lines = safe_u64(io.get("lines")).unwrap_or(0);
                            preview = format!("{lines} lines ({size} B)");
                        }
                        break;
                    }
                    match io.get("type").and_then(Value::as_str) {
                        Some("markdown") => {
                            if let Some(md) = io.get("markdown").and_then(Value::as_str)
                                && !trim_js(md).is_empty()
                            {
                                preview = safe_line(md, MAX_LINE_CHARS);
                                break;
                            }
                        }
                        Some("diff") => {
                            preview = io
                                .get("path")
                                .and_then(Value::as_str)
                                .map(|s| safe_line(s, 160))
                                .unwrap_or_default();
                            break;
                        }
                        Some("ref") => {
                            let summary = summarize_content_ref(io.get("ref"));
                            if !summary.is_empty() {
                                preview = summary;
                                break;
                            }
                        }
                        _ => {}
                    }
                }
            }
            out.insert("kind".to_owned(), Value::String("tool".to_owned()));
            out.insert("title".to_owned(), Value::String(title));
            if let Some(tk) = obj.get("toolKind").and_then(Value::as_str) {
                out.insert("toolKind".to_owned(), Value::String(safe_line(tk, 32)));
            }
            if let Some(st) = obj.get("status").and_then(Value::as_str) {
                out.insert("status".to_owned(), Value::String(safe_line(st, 32)));
            }
            out.insert("text".to_owned(), Value::String(preview));
            out.insert("hasDigest".to_owned(), Value::Bool(digest));
            out.insert("translatable".to_owned(), Value::Bool(false));
        }
        "plan" => {
            let items = obj
                .get("items")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let done = items
                .iter()
                .filter(|item| {
                    item.as_object()
                        .and_then(|o| o.get("status"))
                        .and_then(Value::as_str)
                        == Some("completed")
                })
                .count();
            out.insert("kind".to_owned(), Value::String("plan".to_owned()));
            out.insert(
                "text".to_owned(),
                Value::String(format!("{done}/{}", items.len())),
            );
            out.insert("hasDigest".to_owned(), Value::Bool(false));
            out.insert("translatable".to_owned(), Value::Bool(false));
        }
        "notice" => {
            let title = obj
                .get("title")
                .and_then(Value::as_str)
                .map(|s| safe_line(s, MAX_TITLE_CHARS))
                .unwrap_or_default();
            let desc = obj
                .get("description")
                .and_then(Value::as_str)
                .map(|s| safe_line(s, MAX_LINE_CHARS))
                .unwrap_or_default();
            out.insert("kind".to_owned(), Value::String("notice".to_owned()));
            if !title.is_empty() {
                out.insert("title".to_owned(), Value::String(title.clone()));
            }
            out.insert(
                "text".to_owned(),
                Value::String(if !desc.is_empty() { desc } else { title }),
            );
            out.insert("hasDigest".to_owned(), Value::Bool(false));
            out.insert("translatable".to_owned(), Value::Bool(false));
        }
        _ => {
            out.insert("kind".to_owned(), Value::String("other".to_owned()));
            out.insert("text".to_owned(), Value::String(safe_line(kind_str, 64)));
            out.insert("hasDigest".to_owned(), Value::Bool(false));
            out.insert("translatable".to_owned(), Value::Bool(false));
        }
    }

    Some((entry_id.to_owned(), Value::Object(out)))
}

fn project_tool_content_item(raw: &Value) -> Option<(Value, bool)> {
    let obj = raw.as_object()?;
    let item_type = obj.get("type").and_then(Value::as_str)?;
    if is_tool_content_digest(obj) {
        let mut out = Map::new();
        out.insert("kind".to_owned(), Value::String("digest".to_owned()));
        if obj.get("of").and_then(Value::as_str) == Some("diff") {
            let path = obj
                .get("path")
                .and_then(Value::as_str)
                .map(|s| safe_line(s, 260))
                .unwrap_or_default();
            out.insert("path".to_owned(), Value::String(path));
            out.insert(
                "added".to_owned(),
                safe_u64(obj.get("added")).map_or(Value::Null, |v| json!(v)),
            );
            out.insert(
                "removed".to_owned(),
                safe_u64(obj.get("removed")).map_or(Value::Null, |v| json!(v)),
            );
        } else {
            out.insert(
                "lines".to_owned(),
                json!(safe_u64(obj.get("lines")).unwrap_or(0)),
            );
        }
        out.insert(
            "size".to_owned(),
            json!(safe_u64(obj.get("size")).unwrap_or(0)),
        );
        out.insert("truncated".to_owned(), Value::Bool(false));
        return Some((Value::Object(out), false));
    }
    match item_type {
        "markdown" => {
            let md = obj.get("markdown").and_then(Value::as_str)?;
            let (text, truncated) = safe_block(md, MAX_ENTRY_TEXT_CHARS);
            Some((
                json!({
                    "kind": "markdown",
                    "text": text,
                    "truncated": truncated,
                }),
                truncated,
            ))
        }
        "diff" => {
            let hunks = obj
                .get("hunks")
                .and_then(Value::as_array)
                .filter(|h| !h.is_empty());
            let (raw_old, raw_new) = if let Some(hunks) = hunks {
                let olds: Vec<&str> = hunks
                    .iter()
                    .filter_map(|h| h.get("oldText").and_then(Value::as_str))
                    .collect();
                let news: Vec<&str> = hunks
                    .iter()
                    .filter_map(|h| h.get("newText").and_then(Value::as_str))
                    .collect();
                (olds.join("\n---\n"), news.join("\n---\n"))
            } else {
                (
                    obj.get("oldText")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    obj.get("newText")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                )
            };
            let (old_text, old_trunc) = safe_block(&raw_old, MAX_DIFF_SIDE_CHARS);
            let (new_text, new_trunc) = safe_block(&raw_new, MAX_DIFF_SIDE_CHARS);
            let truncated = old_trunc || new_trunc;
            let path = obj
                .get("path")
                .and_then(Value::as_str)
                .map(|s| safe_line(s, 260))
                .unwrap_or_default();
            Some((
                json!({
                    "kind": "diff",
                    "path": path,
                    "oldText": old_text,
                    "newText": new_text,
                    "truncated": truncated,
                }),
                truncated,
            ))
        }
        "ref" => {
            let summary = summarize_content_ref(obj.get("ref"));
            if summary.is_empty() {
                return None;
            }
            Some((
                json!({
                    "kind": "text",
                    "text": summary,
                    "truncated": false,
                }),
                false,
            ))
        }
        _ => None,
    }
}

pub(crate) fn project_full_entry(
    raw: &Value,
    session_id: &str,
) -> Result<(String, Value), &'static str> {
    let (entry_id, base_val) = project_window_entry(raw, session_id).ok_or("request_failed")?;
    let mut out = base_val.as_object().cloned().ok_or("request_failed")?;
    out.remove("streaming");

    let obj = raw.as_object().ok_or("request_failed")?;
    let kind = obj.get("kind").and_then(Value::as_str).unwrap_or("");
    let mut truncated = false;
    let mut content_items = Vec::new();
    let mut locations = Vec::new();

    match kind {
        "user" => {
            let (full_text, trunc) = safe_block(
                &user_content_plain_text(obj.get("content")),
                MAX_ENTRY_TEXT_CHARS,
            );
            out.insert("text".to_owned(), Value::String(full_text));
            truncated = trunc;
        }
        "agent" | "thought" => {
            let md = obj.get("markdown").and_then(Value::as_str).unwrap_or("");
            let (full_text, trunc) = safe_block(md, MAX_ENTRY_TEXT_CHARS);
            out.insert("text".to_owned(), Value::String(full_text));
            truncated = trunc;
        }
        "tool" => {
            if let Some(desc_raw) = obj.get("description").and_then(Value::as_str) {
                let desc = safe_line(desc_raw, MAX_BODY_CHARS);
                if !desc.is_empty() {
                    out.insert("description".to_owned(), Value::String(desc));
                }
            }
            if let Some(raw_in) = obj.get("rawInput").and_then(Value::as_str) {
                let (clamped, trunc) = safe_block(raw_in, MAX_RAW_INPUT_CHARS);
                out.insert("rawInput".to_owned(), Value::String(clamped));
                truncated |= trunc;
            }
            if let Some(items) = obj.get("content").and_then(Value::as_array) {
                if items.len() > MAX_CONTENT_ITEMS {
                    truncated = true;
                }
                for item in items.iter().take(MAX_CONTENT_ITEMS) {
                    if let Some((projected, item_trunc)) = project_tool_content_item(item) {
                        truncated |= item_trunc;
                        content_items.push(projected);
                    }
                }
            }
            if let Some(locs) = obj.get("locations").and_then(Value::as_array) {
                for loc in locs.iter().take(MAX_LOCATIONS) {
                    let Some(lo) = loc.as_object() else {
                        continue;
                    };
                    let Some(raw_path) = lo.get("path").and_then(Value::as_str) else {
                        continue;
                    };
                    let clean_path = safe_line(raw_path, 260);
                    if clean_path.is_empty() {
                        continue;
                    }
                    let mut lobj = Map::new();
                    lobj.insert("path".to_owned(), Value::String(clean_path));
                    if let Some(line) = safe_u64(lo.get("line")) {
                        lobj.insert("line".to_owned(), json!(line));
                    }
                    locations.push(Value::Object(lobj));
                }
            }
        }
        "plan" => {
            if let Some(items) = obj.get("items").and_then(Value::as_array) {
                let mut lines = Vec::new();
                for item in items.iter().take(MAX_PLAN_ITEMS) {
                    let Some(io) = item.as_object() else {
                        continue;
                    };
                    let Some(content) = io.get("content").and_then(Value::as_str) else {
                        continue;
                    };
                    let status = io
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("pending");
                    lines.push(format!("[{status}] {}", safe_line(content, MAX_LINE_CHARS)));
                }
                let (full_text, trunc) = safe_block(&lines.join("\n"), MAX_ENTRY_TEXT_CHARS);
                out.insert("text".to_owned(), Value::String(full_text));
                truncated = trunc || items.len() > MAX_PLAN_ITEMS;
            }
        }
        _ => {}
    }

    out.insert("contentItems".to_owned(), Value::Array(content_items));
    out.insert("locations".to_owned(), Value::Array(locations));
    out.insert("truncated".to_owned(), Value::Bool(truncated));

    Ok((entry_id, Value::Object(out)))
}

pub(crate) fn project_outputs(raw: &RawSessionOutputs) -> Value {
    let mut artifacts = Vec::new();
    for (art_id, art_title) in raw.artifacts.iter().take(MAX_ARTIFACTS) {
        let id = safe_line(art_id, 128);
        if id.is_empty() {
            continue;
        }
        let title = safe_line(art_title, MAX_TITLE_CHARS);
        artifacts.push(json!({
            "id": id,
            "title": if title.is_empty() { id.clone() } else { title },
        }));
    }

    let mut references = Vec::new();
    for r in raw.references.iter().take(MAX_REFERENCES) {
        let cleaned = safe_line(r, MAX_URL_CHARS);
        if !cleaned.is_empty() {
            references.push(Value::String(cleaned));
        }
    }

    let reply = raw
        .reply
        .as_deref()
        .filter(|s| !trim_js(s).is_empty())
        .map(|s| Value::String(safe_block(s, MAX_REPLY_CHARS).0))
        .unwrap_or(Value::Null);

    let plan = match &raw.plan {
        None => Value::Null,
        Some(items) => {
            let mut out = Vec::new();
            for item in items.iter().take(MAX_PLAN_ITEMS) {
                let Some(io) = item.as_object() else {
                    continue;
                };
                let Some(raw_content) = io.get("content").and_then(Value::as_str) else {
                    continue;
                };
                let content = safe_line(raw_content, MAX_LINE_CHARS);
                if content.is_empty() {
                    continue;
                }
                let priority = match io.get("priority").and_then(Value::as_str) {
                    Some("high") => "high",
                    Some("low") => "low",
                    _ => "medium",
                };
                let status = match io.get("status").and_then(Value::as_str) {
                    Some("in_progress") => "in_progress",
                    Some("completed") => "completed",
                    _ => "pending",
                };
                out.push(json!({
                    "content": content,
                    "priority": priority,
                    "status": status,
                }));
            }
            Value::Array(out)
        }
    };

    json!({
        "artifacts": artifacts,
        "references": references,
        "reply": reply,
        "turnMs": raw.turn_ms,
        "plan": plan,
        "turnStartedAt": raw.turn_started_at,
    })
}

pub(crate) fn project_outline_entry(
    row: &RawOutlineRow,
    session_id: &str,
) -> Result<(String, String, Value), &'static str> {
    let entry_id = parse_entry_id(&row.entry_id)?;
    let anchor = message_anchor(session_id, entry_id);
    let text = safe_line(&row.text, MAX_LINE_CHARS);
    let title = row.title.as_deref().and_then(|t| {
        let s = safe_line(t, MAX_TITLE_CHARS);
        (!s.is_empty()).then_some(s)
    });
    let body = safe_line(&row.body, MAX_BODY_CHARS);
    let mut obj = Map::new();
    obj.insert("pos".to_owned(), json!(row.pos));
    obj.insert("entryId".to_owned(), Value::String(entry_id.to_owned()));
    obj.insert("anchor".to_owned(), Value::String(anchor.clone()));
    obj.insert("text".to_owned(), Value::String(text.clone()));
    obj.insert("title".to_owned(), title.map_or(Value::Null, Value::String));
    if !body.is_empty() && body != text {
        obj.insert("body".to_owned(), Value::String(body));
    }
    if let Some(at) = row.at {
        obj.insert("at".to_owned(), json!(at));
    }
    Ok((entry_id.to_owned(), anchor, Value::Object(obj)))
}

#[derive(Debug, Clone)]
pub(crate) struct WireUsageCost {
    pub(crate) amount: f64,
    pub(crate) currency: String,
    pub(crate) source: &'static str,
    pub(crate) partial: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct WireUsageTokens {
    pub(crate) total: u64,
    pub(crate) input: u64,
    pub(crate) output: u64,
    pub(crate) thought: Option<u64>,
    pub(crate) cache_read: Option<u64>,
    pub(crate) cache_write: Option<u64>,
}

#[derive(Debug, Clone)]
pub(crate) struct WireSessionUsage {
    pub(crate) used: u64,
    pub(crate) size: u64,
    pub(crate) auto_compact_window: Option<u64>,
    pub(crate) pending: bool,
    pub(crate) cost: Option<WireUsageCost>,
    pub(crate) tokens: Option<WireUsageTokens>,
}

impl WireSessionUsage {
    pub(crate) fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("used".to_owned(), json!(self.used));
        obj.insert("size".to_owned(), json!(self.size));
        if let Some(acw) = self.auto_compact_window {
            obj.insert("autoCompactWindow".to_owned(), json!(acw));
        }
        if self.pending {
            obj.insert("pending".to_owned(), Value::Bool(true));
        }
        let cost_val = match &self.cost {
            None => Value::Null,
            Some(c) => {
                let mut co = Map::new();
                co.insert("amount".to_owned(), json!(c.amount));
                co.insert("currency".to_owned(), Value::String(c.currency.clone()));
                co.insert("source".to_owned(), Value::String(c.source.to_owned()));
                if c.partial {
                    co.insert("partial".to_owned(), Value::Bool(true));
                }
                Value::Object(co)
            }
        };
        obj.insert("cost".to_owned(), cost_val);
        let tokens_val = match &self.tokens {
            None => Value::Null,
            Some(t) => json!({
                "total": t.total,
                "input": t.input,
                "output": t.output,
                "thought": t.thought,
                "cacheRead": t.cache_read,
                "cacheWrite": t.cache_write,
            }),
        };
        obj.insert("tokens".to_owned(), tokens_val);
        Value::Object(obj)
    }
}

/// Applies `resolveSessionUsageCost` (including OpenCode zero-placeholder stripping and
/// `turn_end.usage.costUsd` fallback) and projects to `WireSessionUsage`.
pub(crate) fn project_session_usage_row(
    raw: Option<&RawSessionUsageRow>,
) -> Option<WireSessionUsage> {
    let row = raw?;
    let is_opencode = harness_of(&row.agent_id) == "opencode";
    let estimated = row.estimated_cost_usd.map(|amount| WireUsageCost {
        amount,
        currency: "USD".to_owned(),
        source: "estimated",
        partial: row.estimated_partial,
    });

    let Some(usage_obj) = row.usage.as_ref().and_then(Value::as_object) else {
        let est = estimated?;
        return Some(WireSessionUsage {
            used: 0,
            size: 0,
            auto_compact_window: None,
            pending: false,
            cost: Some(est),
            tokens: None,
        });
    };

    let used = safe_u64(usage_obj.get("used"))?;
    let size = safe_u64(usage_obj.get("size"))?;
    let auto_compact_window = safe_u64(usage_obj.get("autoCompactWindow"));
    let pending = usage_obj.get("pending") == Some(&Value::Bool(true));

    let mut cost: Option<WireUsageCost> = None;
    if let Some(co) = usage_obj.get("cost").and_then(Value::as_object)
        && let Some(amount) = safe_f64(co.get("amount"))
    {
        let currency = co
            .get("currency")
            .and_then(Value::as_str)
            .map(|s| safe_line(s, 16).to_ascii_uppercase())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "USD".to_owned());
        let source = if co.get("source").and_then(Value::as_str) == Some("estimated") {
            "estimated"
        } else {
            "reported"
        };
        let is_placeholder = is_opencode && source != "estimated" && amount == 0.0;
        if !is_placeholder {
            cost = Some(WireUsageCost {
                amount,
                currency,
                source,
                partial: co.get("partial") == Some(&Value::Bool(true)),
            });
        }
    }

    let resolved_cost = match cost {
        Some(c) if c.source == "reported" => Some(c),
        Some(c) => Some(estimated.unwrap_or(c)),
        None => estimated,
    };

    let tokens = usage_obj
        .get("tokens")
        .and_then(Value::as_object)
        .and_then(|to| {
            let total = safe_u64(to.get("total"))?;
            let input = safe_u64(to.get("input"))?;
            let output = safe_u64(to.get("output"))?;
            Some(WireUsageTokens {
                total,
                input,
                output,
                thought: safe_u64(to.get("thought")),
                cache_read: safe_u64(to.get("cacheRead")),
                cache_write: safe_u64(to.get("cacheWrite")),
            })
        });

    Some(WireSessionUsage {
        used,
        size,
        auto_compact_window,
        pending,
        cost: resolved_cost,
        tokens,
    })
}

/// Computes `WireFamilyUsageRollup` matching `rollupWireUsages` in `live-thread-insights.ts`.
pub(crate) fn rollup_wire_usages(items: &[(String, Option<WireSessionUsage>)]) -> Value {
    let mut tokens_known = 0u64;
    let mut tokens_missing = 0u64;
    let mut total_tokens = 0u64;
    let mut input_tokens = 0u64;
    let mut output_tokens = 0u64;
    let mut cache_read_tokens = 0u64;
    let mut cache_write_tokens = 0u64;
    let mut cache_read_known = 0u64;
    let mut cache_write_known = 0u64;

    let mut cost_known = 0u64;
    let mut cost_missing = 0u64;
    let mut any_estimated_partial = false;
    let mut by_currency: BTreeMap<String, (f64, bool)> = BTreeMap::new();

    for (_, usage) in items {
        if let Some(t) = usage.as_ref().and_then(|u| u.tokens.as_ref()) {
            tokens_known += 1;
            total_tokens = total_tokens.saturating_add(t.total);
            input_tokens = input_tokens
                .saturating_add(t.input)
                .saturating_add(t.cache_read.unwrap_or(0))
                .saturating_add(t.cache_write.unwrap_or(0));
            output_tokens = output_tokens.saturating_add(t.output);
            if let Some(cr) = t.cache_read {
                cache_read_known += 1;
                cache_read_tokens = cache_read_tokens.saturating_add(cr);
            }
            if let Some(cw) = t.cache_write {
                cache_write_known += 1;
                cache_write_tokens = cache_write_tokens.saturating_add(cw);
            }
        } else {
            tokens_missing += 1;
        }

        if let Some(c) = usage.as_ref().and_then(|u| u.cost.as_ref()) {
            cost_known += 1;
            if c.partial {
                any_estimated_partial = true;
            }
            let entry = by_currency
                .entry(c.currency.clone())
                .or_insert((0.0, false));
            entry.0 += c.amount;
            entry.1 |= c.source == "estimated";
        } else {
            cost_missing += 1;
        }
    }

    let costs: Vec<Value> = by_currency
        .into_iter()
        .map(|(currency, (amount, estimated))| {
            let rounded = (amount * 1e6).round() / 1e6;
            json!({
                "currency": currency,
                "amount": rounded,
                "estimated": estimated,
            })
        })
        .collect();

    json!({
        "memberCount": items.len() as u64,
        "tokensKnown": tokens_known,
        "tokensMissing": tokens_missing,
        "tokensPartial": tokens_known > 0 && tokens_missing > 0,
        "totalTokens": (tokens_known > 0).then_some(total_tokens),
        "inputTokens": (tokens_known > 0).then_some(input_tokens),
        "outputTokens": (tokens_known > 0).then_some(output_tokens),
        "cacheReadTokens": (cache_read_known > 0).then_some(cache_read_tokens),
        "cacheWriteTokens": (cache_write_known > 0).then_some(cache_write_tokens),
        "costKnown": cost_known,
        "costMissing": cost_missing,
        "costPartial": (cost_known > 0 && cost_missing > 0) || any_estimated_partial,
        "costs": costs,
    })
}

pub(crate) fn project_overview(raw: Option<&Value>) -> Result<Option<Value>, &'static str> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let obj = raw.as_object().ok_or("request_failed")?;
    let source = obj
        .get("source")
        .and_then(Value::as_str)
        .filter(|s| VALID_SOURCES.contains(s))
        .ok_or("request_failed")?;

    let tokens = obj
        .get("tokens")
        .and_then(Value::as_object)
        .map(|t| {
            json!({
                "input": safe_u64(t.get("input")),
                "cacheRead": safe_u64(t.get("cacheRead")),
                "cacheWrite": safe_u64(t.get("cacheWrite")),
                "cacheWrite1h": safe_u64(t.get("cacheWrite1h")),
                "output": safe_u64(t.get("output")),
                "reasoning": safe_u64(t.get("reasoning")),
            })
        })
        .unwrap_or(Value::Null);

    let system = obj
        .get("system")
        .and_then(Value::as_object)
        .and_then(|s| {
            let kind = match s.get("kind").and_then(Value::as_str) {
                Some("instructions") => "instructions",
                Some("system") => "system",
                _ => return None,
            };
            let mut blocks = Vec::new();
            if let Some(arr) = s.get("blocks").and_then(Value::as_array) {
                for b in arr.iter().take(MAX_SYSTEM_BLOCKS) {
                    let Some(bo) = b.as_object() else {
                        continue;
                    };
                    let Some(chars) = safe_u64(bo.get("chars")) else {
                        continue;
                    };
                    let preview = bo
                        .get("preview")
                        .and_then(Value::as_str)
                        .map(|p| safe_line(p, MAX_BODY_CHARS))
                        .unwrap_or_default();
                    blocks.push(json!({ "preview": preview, "chars": chars }));
                }
            }
            let mut groups = Vec::new();
            if let Some(arr) = s.get("groups").and_then(Value::as_array) {
                for g in arr.iter().take(MAX_TOOL_GROUPS) {
                    let Some(go) = g.as_object() else {
                        continue;
                    };
                    let g_kind = match go.get("kind").and_then(Value::as_str) {
                        Some("builtin") => "builtin",
                        Some("mcp") => "mcp",
                        _ => "other",
                    };
                    let name = go
                        .get("name")
                        .and_then(Value::as_str)
                        .map(|n| safe_line(n, MAX_TITLE_CHARS))
                        .unwrap_or_default();
                    let tools: Vec<String> = go
                        .get("tools")
                        .and_then(Value::as_array)
                        .map(|list| {
                            list.iter()
                                .take(MAX_TOOLS_PER_GROUP)
                                .filter_map(Value::as_str)
                                .map(|t| safe_line(t, 128))
                                .filter(|t| !t.is_empty())
                                .collect()
                        })
                        .unwrap_or_default();
                    if name.is_empty() && tools.is_empty() {
                        continue;
                    }
                    groups.push(json!({
                        "kind": g_kind,
                        "name": if name.is_empty() { g_kind.to_owned() } else { name },
                        "tools": tools,
                    }));
                }
            }
            let mut changes = Vec::new();
            if let Some(arr) = s.get("changes").and_then(Value::as_array) {
                for c in arr.iter().take(MAX_TOOL_CHANGES) {
                    let Some(co) = c.as_object() else {
                        continue;
                    };
                    let added: Vec<String> = co
                        .get("added")
                        .and_then(Value::as_array)
                        .map(|list| {
                            list.iter()
                                .take(MAX_TOOLS_PER_GROUP)
                                .filter_map(Value::as_str)
                                .map(|t| safe_line(t, 128))
                                .filter(|t| !t.is_empty())
                                .collect()
                        })
                        .unwrap_or_default();
                    let removed: Vec<String> = co
                        .get("removed")
                        .and_then(Value::as_array)
                        .map(|list| {
                            list.iter()
                                .take(MAX_TOOLS_PER_GROUP)
                                .filter_map(Value::as_str)
                                .map(|t| safe_line(t, 128))
                                .filter(|t| !t.is_empty())
                                .collect()
                        })
                        .unwrap_or_default();
                    changes.push(json!({
                        "at": safe_u64(co.get("at")),
                        "added": added,
                        "removed": removed,
                    }));
                }
            }
            Some(json!({
                "kind": kind,
                "blocks": blocks,
                "groups": groups,
                "toolCount": safe_u64(s.get("toolCount")),
                "changes": changes,
            }))
        })
        .unwrap_or(Value::Null);

    let turn_count = obj
        .get("turnCount")
        .and_then(json_safe_nonneg_i64)
        .map(|n| n as u64)
        .or_else(|| {
            obj.get("turns")
                .and_then(Value::as_object)
                .map(|m| m.len() as u64)
        });

    Ok(Some(json!({
        "source": source,
        "requests": safe_u64(obj.get("requests")),
        "costUsd": safe_f64(obj.get("costUsd")),
        "tokens": tokens,
        "system": system,
        "turnCount": turn_count,
    })))
}

fn project_estimates_list(items: Option<&[(String, Option<u64>)]>) -> Value {
    let Some(items) = items else {
        return Value::Null;
    };
    let mut out = Vec::new();
    for (name, tokens) in items.iter().take(MAX_ESTIMATE_ITEMS) {
        let clean = safe_line(name, MAX_TITLE_CHARS);
        if clean.is_empty() {
            continue;
        }
        out.push(json!({
            "name": clean,
            "tokens": tokens,
        }));
    }
    Value::Array(out)
}

pub(crate) fn project_context_estimates(
    skills: Option<&[(String, Option<u64>)]>,
    mcp_servers: Option<&[(String, Option<u64>)]>,
) -> Value {
    json!({
        "skills": project_estimates_list(skills),
        "mcpServers": project_estimates_list(mcp_servers),
    })
}
