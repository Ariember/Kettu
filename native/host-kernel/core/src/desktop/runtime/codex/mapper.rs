//! Maps Codex app-server notifications, items, deltas, and token usage updates
//! into `runtime::Event` values with bounded per-turn memory.
//!
//! Mirrors `src/agent-host/codex/mapper.ts` and `src/agent-host/codex/turn-helpers.ts`.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use super::super::Event;
use super::approvals::strip_shell_prefix;

const MAX_TOOL_OUTPUT_BYTES: usize = 64 * 1024;
const MAX_TRACKED_ITEMS: usize = 4_096;
const MAX_TITLE_CHARS: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq)]
struct TokenTotals {
    total: u64,
    input: u64,
    output: u64,
    thought: u64,
    cache_read: u64,
    cache_write: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RawUsage {
    total_tokens: u64,
    input_tokens: u64,
    cached_input_tokens: u64,
    cache_write_input_tokens: u64,
    output_tokens: u64,
    reasoning_output_tokens: u64,
}

impl RawUsage {
    fn from_value(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        Some(Self {
            total_tokens: obj.get("totalTokens").and_then(Value::as_u64).unwrap_or(0),
            input_tokens: obj.get("inputTokens").and_then(Value::as_u64).unwrap_or(0),
            cached_input_tokens: obj
                .get("cachedInputTokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            cache_write_input_tokens: obj
                .get("cacheWriteInputTokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            output_tokens: obj.get("outputTokens").and_then(Value::as_u64).unwrap_or(0),
            reasoning_output_tokens: obj
                .get("reasoningOutputTokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        })
    }

    fn to_totals(&self) -> TokenTotals {
        let input = self
            .input_tokens
            .saturating_sub(self.cached_input_tokens)
            .saturating_sub(self.cache_write_input_tokens);
        TokenTotals {
            total: self.total_tokens,
            input,
            output: self.output_tokens,
            thought: self.reasoning_output_tokens,
            cache_read: self.cached_input_tokens,
            cache_write: self.cache_write_input_tokens,
        }
    }
}

impl TokenTotals {
    fn to_json(&self) -> Value {
        json!({
            "total": self.total,
            "input": self.input,
            "output": self.output,
            "thought": self.thought,
            "cacheRead": self.cache_read,
            "cacheWrite": self.cache_write,
        })
    }
}

#[derive(Default)]
pub(super) struct Mapper {
    streamed_messages: HashSet<String>,
    streamed_reasoning: HashSet<String>,
    summarized_reasoning: HashSet<String>,
    tool_titles: HashMap<String, String>,
    command_outputs: HashMap<String, String>,
    plan_texts: HashMap<String, String>,
    last_total_usage: Option<RawUsage>,
}

impl Mapper {
    pub(super) fn new() -> Self {
        Self::default()
    }

    pub(super) fn handle_notification(&mut self, method: &str, params: &Value) -> Vec<Event> {
        let mut events = Vec::new();
        match method {
            "item/started" => {
                if let Some(item) = params.get("item") {
                    self.map_item(item, false, &mut events);
                }
            }
            "item/completed" => {
                if let Some(item) = params.get("item") {
                    self.map_item(item, true, &mut events);
                }
            }
            "item/agentMessage/delta" => {
                if let Some(item_id) = params.get("itemId").and_then(Value::as_str)
                    && let Some(delta) = params.get("delta").and_then(Value::as_str)
                    && !delta.is_empty()
                {
                    bounded_insert(&mut self.streamed_messages, item_id);
                    events.push(Event::Text(delta.to_owned()));
                }
            }
            "item/plan/delta" => {
                if let Some(item_id) = params.get("itemId").and_then(Value::as_str)
                    && let Some(delta) = params.get("delta").and_then(Value::as_str)
                    && !delta.is_empty()
                {
                    let body = self.append_plan(item_id, delta);
                    events.push(Event::Tool {
                        id: item_id.to_owned(),
                        title: "Plan".to_owned(),
                        body,
                        status: "in_progress".to_owned(),
                    });
                }
            }
            "item/reasoning/summaryPartAdded" => {
                if let Some(item_id) = params.get("itemId").and_then(Value::as_str) {
                    bounded_insert(&mut self.summarized_reasoning, item_id);
                }
            }
            "item/reasoning/summaryTextDelta" => {
                if let Some(item_id) = params.get("itemId").and_then(Value::as_str)
                    && let Some(delta) = params.get("delta").and_then(Value::as_str)
                    && !delta.is_empty()
                {
                    bounded_insert(&mut self.summarized_reasoning, item_id);
                    bounded_insert(&mut self.streamed_reasoning, item_id);
                    events.push(Event::Reasoning(delta.to_owned()));
                }
            }
            "item/reasoning/textDelta" => {
                if let Some(item_id) = params.get("itemId").and_then(Value::as_str)
                    && !self.summarized_reasoning.contains(item_id)
                    && let Some(delta) = params.get("delta").and_then(Value::as_str)
                    && !delta.is_empty()
                {
                    bounded_insert(&mut self.streamed_reasoning, item_id);
                    events.push(Event::Reasoning(delta.to_owned()));
                }
            }
            "item/commandExecution/outputDelta" => {
                if let Some(item_id) = params.get("itemId").and_then(Value::as_str)
                    && let Some(delta) = params.get("delta").and_then(Value::as_str)
                    && !delta.is_empty()
                {
                    let body = self.append_command_output(item_id, delta);
                    let title = self
                        .tool_titles
                        .get(item_id)
                        .cloned()
                        .unwrap_or_else(|| "Run command".to_owned());
                    events.push(Event::Tool {
                        id: item_id.to_owned(),
                        title,
                        body,
                        status: "in_progress".to_owned(),
                    });
                }
            }
            "item/fileChange/patchUpdated" => {
                if let Some(item_id) = params.get("itemId").and_then(Value::as_str) {
                    let body = format_file_changes(params.get("changes"));
                    let title = self
                        .tool_titles
                        .get(item_id)
                        .cloned()
                        .unwrap_or_else(|| "Edit files".to_owned());
                    events.push(Event::Tool {
                        id: item_id.to_owned(),
                        title,
                        body,
                        status: "in_progress".to_owned(),
                    });
                }
            }
            "turn/plan/updated" => {
                if let Some(steps) = params.get("plan").and_then(Value::as_array) {
                    let mut lines = Vec::with_capacity(steps.len());
                    for step in steps {
                        let Some(text) = step.get("step").and_then(Value::as_str) else {
                            continue;
                        };
                        let marker = match step.get("status").and_then(Value::as_str) {
                            Some("completed") => "[x]",
                            Some("inProgress") => "[-]",
                            _ => "[ ]",
                        };
                        lines.push(format!("{marker} {text}"));
                    }
                    if !lines.is_empty() {
                        events.push(Event::Tool {
                            id: "turn_plan".to_owned(),
                            title: "Plan".to_owned(),
                            body: lines.join("\n"),
                            status: "in_progress".to_owned(),
                        });
                    }
                }
            }
            "thread/tokenUsage/updated" => {
                if let Some(usage) = params.get("tokenUsage")
                    && let Some(event) = self.map_usage(usage)
                {
                    events.push(event);
                }
            }
            _ => {}
        }
        events
    }

    fn map_item(&mut self, item: &Value, done: bool, events: &mut Vec<Event>) {
        let Some(kind) = item.get("type").and_then(Value::as_str) else {
            return;
        };
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();

        match kind {
            "agentMessage" => {
                let text = item.get("text").and_then(Value::as_str).unwrap_or("");
                if done {
                    let was_streamed = self.streamed_messages.remove(&id);
                    if !was_streamed && !text.is_empty() {
                        events.push(Event::Text(text.to_owned()));
                    }
                } else if !text.is_empty() {
                    bounded_insert(&mut self.streamed_messages, &id);
                    events.push(Event::Text(text.to_owned()));
                }
            }
            "reasoning" => {
                if done {
                    let was_streamed = self.streamed_reasoning.remove(&id);
                    self.summarized_reasoning.remove(&id);
                    if !was_streamed {
                        let text = join_reasoning_parts(item);
                        if !text.is_empty() {
                            events.push(Event::Reasoning(text));
                        }
                    }
                } else {
                    let text = join_reasoning_parts(item);
                    if !text.is_empty() {
                        bounded_insert(&mut self.streamed_reasoning, &id);
                        events.push(Event::Reasoning(text));
                    }
                }
            }
            "plan" => {
                let text = item.get("text").and_then(Value::as_str).unwrap_or("");
                let body = if !text.is_empty() {
                    cut_tail_utf8(text, MAX_TOOL_OUTPUT_BYTES)
                } else {
                    self.plan_texts.get(&id).cloned().unwrap_or_default()
                };
                if done {
                    self.plan_texts.remove(&id);
                } else if !body.is_empty() {
                    bounded_put(&mut self.plan_texts, &id, body.clone());
                }
                if !body.is_empty() || done {
                    events.push(Event::Tool {
                        id,
                        title: "Plan".to_owned(),
                        body,
                        status: if done { "completed" } else { "in_progress" }.to_owned(),
                    });
                }
            }
            "commandExecution" => {
                let command = item.get("command").and_then(Value::as_str).unwrap_or("");
                let title = command_title(command, item.get("commandActions"));
                if done {
                    self.tool_titles.remove(&id);
                } else {
                    bounded_put(&mut self.tool_titles, &id, title.clone());
                }
                let status = if done {
                    map_tool_status(item.get("status").and_then(Value::as_str))
                } else {
                    "in_progress"
                };
                let body = if done {
                    let streamed = self.command_outputs.remove(&id).unwrap_or_default();
                    let raw = item
                        .get("aggregatedOutput")
                        .and_then(Value::as_str)
                        .unwrap_or(&streamed);
                    cut_tail_utf8(&to_lf(raw), MAX_TOOL_OUTPUT_BYTES)
                } else {
                    String::new()
                };
                events.push(Event::Tool {
                    id,
                    title,
                    body,
                    status: status.to_owned(),
                });
            }
            "fileChange" => {
                let title = "Edit files".to_owned();
                if done {
                    self.tool_titles.remove(&id);
                } else {
                    bounded_put(&mut self.tool_titles, &id, title.clone());
                }
                let status = if done {
                    map_tool_status(item.get("status").and_then(Value::as_str))
                } else {
                    "in_progress"
                };
                let body = format_file_changes(item.get("changes"));
                let edits = if done && status == "completed" {
                    file_edits(&item["changes"])
                } else {
                    None
                };
                let key = id.clone();
                events.push(Event::Tool {
                    id,
                    title,
                    body,
                    status: status.to_owned(),
                });
                if let Some(items) = edits {
                    events.push(Event::FileChanges { id: key, items })
                }
            }
            "mcpToolCall" => {
                let server = item.get("server").and_then(Value::as_str).unwrap_or("mcp");
                let tool = item.get("tool").and_then(Value::as_str).unwrap_or("tool");
                let title = format!("{server}: {tool}");
                let status = if done {
                    map_tool_status(item.get("status").and_then(Value::as_str))
                } else {
                    "in_progress"
                };
                let body = if done {
                    format_mcp_tool_body(item)
                } else {
                    String::new()
                };
                events.push(Event::Tool {
                    id,
                    title,
                    body,
                    status: status.to_owned(),
                });
            }
            "dynamicToolCall" => {
                let title = item
                    .get("tool")
                    .and_then(Value::as_str)
                    .unwrap_or("Tool")
                    .to_owned();
                let status = if done {
                    map_tool_status(item.get("status").and_then(Value::as_str))
                } else {
                    "in_progress"
                };
                let body = if done {
                    format_dynamic_tool_body(item)
                } else {
                    String::new()
                };
                events.push(Event::Tool {
                    id,
                    title,
                    body,
                    status: status.to_owned(),
                });
            }
            "collabAgentToolCall" => {
                let title = item
                    .get("tool")
                    .and_then(Value::as_str)
                    .unwrap_or("Agent")
                    .to_owned();
                let body = item
                    .get("prompt")
                    .and_then(Value::as_str)
                    .map(one_line)
                    .unwrap_or_default();
                let status = if done {
                    map_tool_status(item.get("status").and_then(Value::as_str))
                } else {
                    "in_progress"
                };
                events.push(Event::Tool {
                    id,
                    title,
                    body,
                    status: status.to_owned(),
                });
            }
            "webSearch" => {
                let title = web_search_title(item);
                let status = if done { "completed" } else { "in_progress" };
                events.push(Event::Tool {
                    id,
                    title,
                    body: String::new(),
                    status: status.to_owned(),
                });
            }
            "imageView" => {
                let path = item.get("path").and_then(Value::as_str).unwrap_or("");
                let title = if path.is_empty() {
                    "View image".to_owned()
                } else {
                    format!("View {path}")
                };
                let status = if done { "completed" } else { "in_progress" };
                events.push(Event::Tool {
                    id,
                    title,
                    body: String::new(),
                    status: status.to_owned(),
                });
            }
            "imageGeneration" => {
                let has_failure = item.get("failure").is_some_and(|f| !f.is_null());
                let raw_status = map_tool_status(item.get("status").and_then(Value::as_str));
                let status = if done {
                    if has_failure && raw_status != "cancelled" {
                        "failed"
                    } else {
                        raw_status
                    }
                } else {
                    "in_progress"
                };
                let body = item
                    .get("revisedPrompt")
                    .and_then(Value::as_str)
                    .map(one_line)
                    .unwrap_or_default();
                events.push(Event::Tool {
                    id,
                    title: "Generate image".to_owned(),
                    body,
                    status: status.to_owned(),
                });
            }
            "contextCompaction" => {
                events.push(Event::Tool {
                    id,
                    title: "Compact context".to_owned(),
                    body: String::new(),
                    status: if done { "completed" } else { "in_progress" }.to_owned(),
                });
            }
            _ => {}
        }
    }

    fn append_command_output(&mut self, item_id: &str, delta: &str) -> String {
        let normalized = to_lf(delta);
        if let Some(existing) = self.command_outputs.get_mut(item_id) {
            existing.push_str(&normalized);
            if existing.len() > MAX_TOOL_OUTPUT_BYTES {
                *existing = cut_tail_utf8(existing, MAX_TOOL_OUTPUT_BYTES);
            }
            return existing.clone();
        }
        let clipped = cut_tail_utf8(&normalized, MAX_TOOL_OUTPUT_BYTES);
        bounded_put(&mut self.command_outputs, item_id, clipped.clone());
        clipped
    }

    fn append_plan(&mut self, item_id: &str, delta: &str) -> String {
        if let Some(existing) = self.plan_texts.get_mut(item_id) {
            existing.push_str(delta);
            if existing.len() > MAX_TOOL_OUTPUT_BYTES {
                *existing = cut_tail_utf8(existing, MAX_TOOL_OUTPUT_BYTES);
            }
            return existing.clone();
        }
        let clipped = cut_tail_utf8(delta, MAX_TOOL_OUTPUT_BYTES);
        bounded_put(&mut self.plan_texts, item_id, clipped.clone());
        clipped
    }

    fn map_usage(&mut self, usage: &Value) -> Option<Event> {
        let last = usage.get("last").and_then(RawUsage::from_value)?;
        // Codex reports a compaction with a total but no input or output.
        if last.input_tokens == 0 && last.output_tokens == 0 {
            return None;
        }
        let total = usage.get("total").and_then(RawUsage::from_value);
        if let Some(ref next_total) = total {
            if self.last_total_usage.as_ref() == Some(next_total) {
                return None;
            }
            self.last_total_usage = Some(next_total.clone());
        }

        let size = usage
            .get("modelContextWindow")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let last_totals = last.to_totals();
        let total_totals = total
            .as_ref()
            .map(RawUsage::to_totals)
            .unwrap_or_else(|| last_totals.clone());

        Some(Event::Usage(json!({
            "used": last.total_tokens,
            "size": size,
            "tokens": total_totals.to_json(),
            "last": last_totals.to_json(),
        })))
    }
}

/// Checks whether a Codex `TurnError` represents an authentication failure
/// (HTTP 401, `codexErrorInfo == "unauthorized"`, or revoked/expired token).
pub(super) fn is_sign_in_error(error: Option<&Value>) -> bool {
    let Some(obj) = error.and_then(Value::as_object) else {
        return false;
    };
    if let Some(info) = obj.get("codexErrorInfo") {
        if info.as_str() == Some("unauthorized") {
            return true;
        }
        if let Some(info_obj) = info.as_object() {
            for val in info_obj.values() {
                if val
                    .as_object()
                    .and_then(|inner| inner.get("httpStatusCode"))
                    .and_then(Value::as_u64)
                    == Some(401)
                {
                    return true;
                }
            }
        }
    }
    let message = obj.get("message").and_then(Value::as_str).unwrap_or("");
    let details = obj
        .get("additionalDetails")
        .and_then(Value::as_str)
        .unwrap_or("");
    let combined = format!("{message} {details}").to_ascii_lowercase();
    combined.contains("token_revoked")
        || combined.contains("token_expired")
        || combined.contains("token_invalidated")
        || combined.contains("refresh_token_reused")
        || combined.contains("refresh_token_expired")
        || combined.contains("refresh_token_invalidated")
        || combined.contains("invalid_grant")
        || combined.contains("401 unauthorized")
}

fn map_tool_status(status: Option<&str>) -> &'static str {
    match status {
        Some("completed") => "completed",
        Some("failed" | "declined") => "failed",
        Some("interrupted") => "cancelled",
        _ => "in_progress",
    }
}

fn command_title(command: &str, actions: Option<&Value>) -> String {
    if let Some(arr) = actions.and_then(Value::as_array)
        && arr.len() == 1
        && let Some(action) = arr[0].as_object()
    {
        match action.get("type").and_then(Value::as_str) {
            Some("read") => {
                if let Some(path) = action.get("path").and_then(Value::as_str) {
                    return one_line(&format!("Read {path}"));
                }
            }
            Some("search") => {
                let query = action
                    .get("query")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty());
                let path = action
                    .get("path")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty());
                return one_line(&match (query, path) {
                    (Some(q), Some(p)) => format!("Search `{q}` in {p}"),
                    (Some(q), None) => format!("Search `{q}`"),
                    (None, Some(p)) => format!("Search in {p}"),
                    (None, None) => "Search files".to_owned(),
                });
            }
            Some("listFiles") => {
                let path = action
                    .get("path")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty());
                return one_line(&match path {
                    Some(p) => format!("List files in {p}"),
                    None => "List files".to_owned(),
                });
            }
            _ => {
                if let Some(cmd) = action
                    .get("command")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    return one_line(&to_lf(cmd));
                }
            }
        }
    }
    let shown = to_lf(strip_shell_prefix(command));
    if shown.trim().is_empty() {
        "Run command".to_owned()
    } else {
        one_line(&shown)
    }
}

fn web_search_title(item: &Value) -> String {
    if let Some(action) = item.get("action").and_then(Value::as_object) {
        match action.get("type").and_then(Value::as_str) {
            Some("openPage") => {
                if let Some(url) = action
                    .get("url")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    return one_line(&format!("Open {url}"));
                }
            }
            Some("findInPage") => {
                if let Some(url) = action
                    .get("url")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    return one_line(&format!("Find in {url}"));
                }
            }
            _ => {}
        }
    }
    let query = item
        .get("query")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            item.get("action")
                .and_then(Value::as_object)
                .and_then(|a| a.get("query"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        });
    match query {
        Some(q) => one_line(&format!("Search web: {q}")),
        None => "Search web".to_owned(),
    }
}

fn join_reasoning_parts(item: &Value) -> String {
    let summary: Vec<&str> = item
        .get("summary")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if !summary.is_empty() {
        return summary.join("\n\n");
    }
    let content: Vec<&str> = item
        .get("content")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    content.join("\n\n")
}

// Keep machine-readable edits separate from the clipped tool transcript.
fn file_edits(changes: &Value) -> Option<Vec<Value>> {
    fn range(raw: &str) -> Option<(usize, usize)> {
        let (start, count) = raw.split_once(',').unwrap_or((raw, "1"));
        let count = count.parse().ok()?;
        let at = start
            .parse::<usize>()
            .ok()?
            .checked_add(usize::from(count == 0))?;
        (at > 0).then_some((at, count))
    }
    let mut out = Vec::new();
    let mut bytes = 0usize;
    for change in changes.as_array()? {
        let path = change["path"].as_str()?;
        let diff = change["diff"].as_str()?;
        bytes = bytes.checked_add(diff.len() + path.len())?;
        if bytes > 2 * 1024 * 1024 || path.len() > 4096 {
            return None;
        }
        let kind = &change["kind"];
        match kind["type"].as_str()? {
            "add" => out.push(json!({"type":"diff","path":path,"oldText":null,"newText":diff})),
            "delete" => out.push(
                json!({"type":"diff","path":path,"oldText":diff,"newText":"","deleted":true}),
            ),
            "update" if kind["move_path"].is_null() && kind["movePath"].is_null() => {
                let mut lines = diff.split_terminator('\n').peekable();
                let mut hunks = Vec::new();
                while let Some(header) = lines.next() {
                    let Some(rest) = header.strip_prefix("@@ -") else {
                        continue;
                    };
                    let (before, rest) = rest.split_once(" +")?;
                    let (after, _) = rest.split_once(" @@")?;
                    let (old_start, old_count) = range(before)?;
                    let (new_start, new_count) = range(after)?;
                    let mut old = String::new();
                    let mut new = String::new();
                    let mut at_end = false;
                    while let Some(&line) = lines.peek() {
                        if line.starts_with("@@") {
                            break;
                        }
                        lines.next();
                        let missing = lines
                            .next_if(|next| {
                                next.trim_end_matches('\r') == "\\ No newline at end of file"
                            })
                            .is_some();
                        at_end |= missing;
                        let append = |side: &mut String| -> Option<()> {
                            if !side.is_empty() && !side.ends_with('\n') {
                                return None;
                            }
                            if missing {
                                let body = &line[1..];
                                side.push_str(body.strip_suffix('\r').unwrap_or(body));
                            } else {
                                side.push_str(&line[1..]);
                                side.push('\n');
                            }
                            Some(())
                        };
                        match line.as_bytes().first() {
                            Some(b'-') => append(&mut old)?,
                            Some(b'+') => append(&mut new)?,
                            Some(b' ') => {
                                append(&mut old)?;
                                append(&mut new)?;
                            }
                            _ => return None,
                        }
                    }
                    if old.lines().count() != old_count
                        || new.lines().count() != new_count
                        || hunks.len() >= 500
                        || (at_end && lines.peek().is_some())
                    {
                        return None;
                    }
                    hunks.push(json!({"oldText":old,"newText":new,"atEnd":at_end,
                        "oldStart":old_start,"newStart":new_start,"oldCount":old_count,"newCount":new_count}));
                }
                if hunks.is_empty() {
                    return None;
                }
                out.push(json!({"type":"diff","path":path,"oldText":"","newText":"","hunks":hunks}))
            }
            _ => return None,
        }
    }
    (!out.is_empty() && out.len() <= 200).then_some(out)
}

fn format_file_changes(changes: Option<&Value>) -> String {
    let Some(arr) = changes.and_then(Value::as_array) else {
        return String::new();
    };
    let mut parts = Vec::new();
    for change in arr {
        let Some(path) = change.get("path").and_then(Value::as_str) else {
            continue;
        };
        let kind = change
            .get("kind")
            .and_then(Value::as_object)
            .and_then(|k| k.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("update");
        let diff = change.get("diff").and_then(Value::as_str).unwrap_or("");
        if diff.is_empty() {
            parts.push(format!("{kind}: {path}"));
        } else {
            parts.push(format!("{kind}: {path}\n{}", to_lf(diff)));
        }
    }
    cut_tail_utf8(&parts.join("\n\n"), MAX_TOOL_OUTPUT_BYTES)
}

fn format_mcp_tool_body(item: &Value) -> String {
    if let Some(msg) = item
        .get("error")
        .and_then(Value::as_object)
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
    {
        return cut_tail_utf8(msg, MAX_TOOL_OUTPUT_BYTES);
    }
    let mut parts = Vec::new();
    if let Some(blocks) = item
        .get("result")
        .and_then(Value::as_object)
        .and_then(|r| r.get("content"))
        .and_then(Value::as_array)
    {
        for block in blocks {
            let Some(obj) = block.as_object() else {
                continue;
            };
            match obj.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(text) = obj.get("text").and_then(Value::as_str) {
                        parts.push(text.to_owned());
                    }
                }
                Some("resource_link") => {
                    if let Some(uri) = obj.get("uri").and_then(Value::as_str) {
                        parts.push(uri.to_owned());
                    }
                }
                _ => {}
            }
        }
    }
    cut_tail_utf8(&parts.join("\n"), MAX_TOOL_OUTPUT_BYTES)
}

fn format_dynamic_tool_body(item: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(items) = item.get("contentItems").and_then(Value::as_array) {
        for part in items {
            if part.get("type").and_then(Value::as_str) == Some("inputText")
                && let Some(text) = part.get("text").and_then(Value::as_str)
            {
                parts.push(text.to_owned());
            }
        }
    }
    cut_tail_utf8(&parts.join("\n"), MAX_TOOL_OUTPUT_BYTES)
}

fn bounded_insert(set: &mut HashSet<String>, key: &str) {
    if set.contains(key) {
        return;
    }
    if set.len() >= MAX_TRACKED_ITEMS {
        return;
    }
    set.insert(key.to_owned());
}

fn bounded_put(map: &mut HashMap<String, String>, key: &str, value: String) {
    if map.contains_key(key) || map.len() < MAX_TRACKED_ITEMS {
        map.insert(key.to_owned(), value);
    }
}

fn to_lf(text: &str) -> String {
    if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text.to_owned()
    }
}

fn one_line(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let head: String = chars.by_ref().take(MAX_TITLE_CHARS).collect();
    if chars.next().is_some() {
        format!("{}...", head.trim_end())
    } else {
        head
    }
}

fn cut_tail_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut start = text.len().saturating_sub(max_bytes);
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::{
        catalog::management::turn::{Writer, edits::undo::Previews},
        history,
        runtime::Outcome,
    };
    use std::fs;

    #[test]
    fn codex_undo_restores_exact_final_newline_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let project = profile.join("repo");
        let state = profile.join("state");
        fs::create_dir(&project).unwrap();
        fs::create_dir(&state).unwrap();
        fs::write(
            state.join("projects.json"),
            json!({"version":1, "projects":[{"name":"repo", "path":project,
                "addedAt":10, "lastOpenedAt":10}]})
            .to_string(),
        )
        .unwrap();
        fs::write(
            state.join("sessions.json"),
            json!({"version":1, "sessions":[{"id":"s1", "agentId":"codex", "origin":"user",
                "title":null,"parentId":null,"lastViewedAt":100,"branch":null,"description":null,
                "projectPath":project, "createdAt":100, "updatedAt":100, "acpSessionId":""}]})
            .to_string(),
        )
        .unwrap();
        let cases = [
            (
                "old",
                "new\n",
                "@@ -1 +1 @@\n-old\n\\ No newline at end of file\n+new\n",
            ),
            (
                "old\n",
                "new",
                "@@ -1 +1 @@\n-old\n+new\n\\ No newline at end of file\n",
            ),
            (
                "old\r\n",
                "new",
                "@@ -1 +1 @@\n-old\r\n+new\n\\ No newline at end of file\n",
            ),
            (
                "old\nlast",
                "new\nlast",
                "@@ -1,2 +1,2 @@\n-old\n+new\n last\n\\ No newline at end of file\n",
            ),
            (
                "old\r\nlast",
                "new\nlast\n",
                "@@ -1,2 +1,2 @@\n-old\r\n-last\n\\ No newline at end of file\n+new\n+last\n",
            ),
            (
                "one\n\nthree\n",
                "one\nnew\nthree\n",
                "@@ -2 +2 @@\n-\n+new\n",
            ),
        ];
        let mut writer = Writer::open(profile, "s1").unwrap();
        writer.start("edit files", 100).unwrap();
        let mut changes = Vec::new();
        for (i, (_, current, diff)) in cases.iter().enumerate() {
            let path = format!("file{i}.txt");
            fs::write(project.join(&path), current).unwrap();
            changes.push(json!({"path":path, "kind":{"type":"update"}, "diff":diff}));
        }
        let events = Mapper::new().handle_notification(
            "item/completed",
            &json!({"item":{
                "id":"edit", "type":"fileChange", "status":"completed", "changes":changes
            }}),
        );
        for event in &events {
            writer.apply(event, 101).unwrap();
        }
        let reply = writer.apply(&Event::Text("done".into()), 102).unwrap();
        writer.finish(Ok(Outcome::Completed), 103).unwrap();
        drop(writer);
        let anchor = history::message_anchor("s1", reply[0]["id"].as_str().unwrap());
        let mut previews = Previews::default();
        let preview = previews
            .service(
                profile,
                1,
                "s1",
                &json!({"action":"preview","anchor":anchor}),
                104,
            )
            .unwrap();
        assert_eq!(preview["canApply"], true, "{preview}");
        let apply =
            json!({"action":"apply","anchor":anchor,"confirmed":true,"handle":preview["handle"]});
        previews.service(profile, 1, "s1", &apply, 105).unwrap();
        for (i, (before, _, _)) in cases.iter().enumerate() {
            assert_eq!(
                fs::read(project.join(format!("file{i}.txt"))).unwrap(),
                before.as_bytes()
            );
        }
    }
}
