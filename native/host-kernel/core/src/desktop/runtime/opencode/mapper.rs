//! Incremental, bounded mapper from OpenCode server SSE events to `runtime::Event`.
//!
//! Mirrors `src/agent-host/opencode/mapper.ts` tool summaries, output bounds,
//! token usage normalization, and text/reasoning deduplication.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::super::Event;
use super::preflight::{MAX_ID_BYTES, has_any_control_chars};

const MAX_TRACKED_TOOLS: usize = 256;
const MAX_TRACKED_PARTS: usize = 512;
const MAX_COUNTED_MESSAGES: usize = 512;
const MAX_TEXT_CHUNK_BYTES: usize = 256 * 1024;
const MAX_TOOL_TITLE_BYTES: usize = 200;
/// Matches `OUTPUT_LIMIT` (64 KiB) in `src/agent-host/opencode/mapper.ts`.
const MAX_TOOL_BODY_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug)]
struct ToolState {
    name: String,
    title: String,
    body: String,
}

pub(super) struct EventMapper {
    cwd: PathBuf,
    tools: HashMap<String, ToolState>,
    tool_order: VecDeque<String>,
    streamed_text: HashSet<(String, u64)>,
    streamed_reasoning: HashSet<(String, u64)>,
    counted_messages: HashSet<String>,
    step_model: Option<String>,
    context_window: Option<u64>,
    model_windows: HashMap<String, u64>,
}

impl EventMapper {
    pub(super) fn new(cwd: PathBuf) -> Self {
        Self {
            cwd,
            tools: HashMap::new(),
            tool_order: VecDeque::new(),
            streamed_text: HashSet::new(),
            streamed_reasoning: HashSet::new(),
            counted_messages: HashSet::new(),
            step_model: None,
            context_window: None,
            model_windows: HashMap::new(),
        }
    }

    pub(super) fn set_model_windows(&mut self, windows: HashMap<String, u64>) {
        self.model_windows = windows;
    }

    pub(super) fn set_context_window(&mut self, size: Option<u64>) {
        if let Some(w) = size.filter(|v| *v > 0) {
            self.context_window = Some(w);
        }
    }

    /// Maps one OpenCode SSE event payload for the active session into zero or more `Event`s.
    pub(super) fn map_event(&mut self, event_type: &str, data: &Value) -> Vec<Event> {
        let mut out = Vec::new();
        match event_type {
            "session.step.started" => {
                if let Some(model) = data.get("model").and_then(Value::as_object)
                    && let (Some(pid), Some(id)) = (
                        model.get("providerID").and_then(Value::as_str),
                        model.get("id").and_then(Value::as_str),
                    )
                    && !pid.is_empty()
                    && !id.is_empty()
                {
                    let key = format!("{pid}/{id}");
                    if let Some(&window) = self.model_windows.get(&key) {
                        self.context_window = Some(window);
                    }
                    self.step_model = Some(key);
                }
            }
            "session.text.delta" => {
                if let Some(delta) = data.get("delta").and_then(Value::as_str)
                    && !delta.is_empty()
                {
                    if let Some(part) = part_key(data) {
                        record_bounded_part(&mut self.streamed_text, part);
                    }
                    out.push(Event::Text(truncate_utf8(delta, MAX_TEXT_CHUNK_BYTES)));
                }
            }
            "session.text.ended" => {
                let already = part_key(data).is_some_and(|k| self.streamed_text.contains(&k));
                if !already
                    && let Some(text) = data.get("text").and_then(Value::as_str)
                    && !text.is_empty()
                {
                    if let Some(part) = part_key(data) {
                        record_bounded_part(&mut self.streamed_text, part);
                    }
                    out.push(Event::Text(truncate_utf8(text, MAX_TEXT_CHUNK_BYTES)));
                }
            }
            "session.reasoning.delta" => {
                if let Some(delta) = data.get("delta").and_then(Value::as_str)
                    && !delta.is_empty()
                {
                    if let Some(part) = part_key(data) {
                        record_bounded_part(&mut self.streamed_reasoning, part);
                    }
                    out.push(Event::Reasoning(truncate_utf8(delta, MAX_TEXT_CHUNK_BYTES)));
                }
            }
            "session.reasoning.ended" => {
                let already = part_key(data).is_some_and(|k| self.streamed_reasoning.contains(&k));
                if !already
                    && let Some(text) = data.get("text").and_then(Value::as_str)
                    && !text.is_empty()
                {
                    if let Some(part) = part_key(data) {
                        record_bounded_part(&mut self.streamed_reasoning, part);
                    }
                    out.push(Event::Reasoning(truncate_utf8(text, MAX_TEXT_CHUNK_BYTES)));
                }
            }
            "session.tool.input.started" => {
                if let Some(id) = clean_id(data.get("id")) {
                    let name = data
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("tool")
                        .to_owned();
                    let title = truncate_utf8(&name, MAX_TOOL_TITLE_BYTES);
                    self.upsert_tool(
                        id.clone(),
                        ToolState {
                            name,
                            title: title.clone(),
                            body: String::new(),
                        },
                    );
                    out.push(Event::Tool {
                        id,
                        title,
                        body: String::new(),
                        status: "pending".to_owned(),
                    });
                }
            }
            "session.tool.called" => {
                if let Some(id) = clean_id(data.get("id")) {
                    let name = self
                        .tools
                        .get(&id)
                        .map(|t| t.name.clone())
                        .or_else(|| {
                            data.get("name")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned)
                        })
                        .unwrap_or_else(|| "tool".to_owned());
                    let empty = Map::new();
                    let input = data
                        .get("input")
                        .and_then(Value::as_object)
                        .unwrap_or(&empty);
                    let (title, body) = tool_facts(&name, input, &self.cwd);
                    self.upsert_tool(
                        id.clone(),
                        ToolState {
                            name,
                            title: title.clone(),
                            body: body.clone(),
                        },
                    );
                    out.push(Event::Tool {
                        id,
                        title,
                        body,
                        status: "in_progress".to_owned(),
                    });
                }
            }
            "session.tool.success" => {
                if let Some(id) = clean_id(data.get("id")) {
                    let (name, title, prev_body) = self
                        .tools
                        .get(&id)
                        .map(|t| (t.name.clone(), t.title.clone(), t.body.clone()))
                        .unwrap_or_else(|| {
                            ("tool".to_owned(), "Tool call".to_owned(), String::new())
                        });
                    let rendered = render_tool_result(&name, data);
                    let body = if rendered.is_empty() {
                        prev_body
                    } else {
                        rendered
                    };
                    self.upsert_tool(
                        id.clone(),
                        ToolState {
                            name,
                            title: title.clone(),
                            body: body.clone(),
                        },
                    );
                    out.push(Event::Tool {
                        id,
                        title,
                        body,
                        status: "completed".to_owned(),
                    });
                }
            }
            "session.tool.failed" => {
                if let Some(id) = clean_id(data.get("id")) {
                    let (name, title, prev_body) = self
                        .tools
                        .get(&id)
                        .map(|t| (t.name.clone(), t.title.clone(), t.body.clone()))
                        .unwrap_or_else(|| {
                            ("tool".to_owned(), "Tool call".to_owned(), String::new())
                        });
                    let rendered = render_tool_error(&name, data);
                    let body = if rendered.is_empty() {
                        prev_body
                    } else {
                        rendered
                    };
                    self.upsert_tool(
                        id.clone(),
                        ToolState {
                            name,
                            title: title.clone(),
                            body: body.clone(),
                        },
                    );
                    out.push(Event::Tool {
                        id,
                        title,
                        body,
                        status: "failed".to_owned(),
                    });
                }
            }
            "session.step.ended" | "session.step.failed" => {
                let msg_id = clean_id(data.get("assistantMessageID"));
                let should_count = match &msg_id {
                    Some(id) => !self.counted_messages.contains(id),
                    None => true,
                };
                if should_count
                    && let Some(usage) =
                        map_usage(data, self.context_window, self.step_model.as_deref())
                {
                    if let Some(id) = msg_id {
                        if self.counted_messages.len() >= MAX_COUNTED_MESSAGES {
                            self.counted_messages.clear();
                        }
                        self.counted_messages.insert(id);
                    }
                    out.push(Event::Usage(usage));
                }
            }
            _ => {}
        }
        out
    }

    fn upsert_tool(&mut self, id: String, state: ToolState) {
        if !self.tools.contains_key(&id) {
            if self.tools.len() >= MAX_TRACKED_TOOLS
                && let Some(oldest) = self.tool_order.pop_front()
            {
                self.tools.remove(&oldest);
            }
            self.tool_order.push_back(id.clone());
        }
        self.tools.insert(id, state);
    }
}

/// Classifies an OpenCode `StructuredError` on `session.execution.failed`.
pub(super) fn is_auth_error(error: Option<&Value>) -> bool {
    let Some(obj) = error.and_then(Value::as_object) else {
        return false;
    };
    if matches!(obj.get("status").and_then(Value::as_u64), Some(401 | 403)) {
        return true;
    }
    let etype = obj
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    if etype.contains("auth") || etype.contains("unauthorized") {
        return true;
    }
    let msg = obj
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    msg.contains("unauthorized")
        || msg.contains("invalid api key")
        || msg.contains("authentication")
}

/// Extracts the session id targeted by an OpenCode SSE event, matching `sessionOf` in `protocol.ts`.
pub(super) fn session_of(event: &Value) -> Option<&str> {
    let data = event.get("data")?.as_object()?;
    if let Some(sid) = data.get("sessionID").and_then(Value::as_str) {
        return Some(sid);
    }
    data.get("form")
        .and_then(Value::as_object)
        .and_then(|f| f.get("sessionID"))
        .and_then(Value::as_str)
}

fn part_key(data: &Value) -> Option<(String, u64)> {
    let msg_id = clean_id(data.get("assistantMessageID"))?;
    let ordinal = data.get("ordinal").and_then(Value::as_u64).unwrap_or(0);
    Some((msg_id, ordinal))
}

fn record_bounded_part(set: &mut HashSet<(String, u64)>, key: (String, u64)) {
    if set.len() >= MAX_TRACKED_PARTS {
        set.clear();
    }
    set.insert(key);
}

fn map_usage(data: &Value, context_window: Option<u64>, model: Option<&str>) -> Option<Value> {
    let tokens = data.get("tokens")?.as_object()?;
    let input = tokens.get("input").and_then(Value::as_u64).unwrap_or(0);
    let output = tokens.get("output").and_then(Value::as_u64).unwrap_or(0);
    let reasoning = tokens.get("reasoning").and_then(Value::as_u64).unwrap_or(0);
    let cache = tokens.get("cache").and_then(Value::as_object);
    let cache_read = cache
        .and_then(|c| c.get("read"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_write = cache
        .and_then(|c| c.get("write"))
        .and_then(Value::as_u64)
        .unwrap_or(0);

    let total = input
        .saturating_add(output)
        .saturating_add(reasoning)
        .saturating_add(cache_read)
        .saturating_add(cache_write);
    let cost = data
        .get("cost")
        .and_then(Value::as_f64)
        .filter(|c| c.is_finite() && *c > 0.0);

    if total == 0 && cost.is_none() {
        return None;
    }

    let mut out = Map::new();
    out.insert("total".to_owned(), json!(total));
    out.insert("input".to_owned(), json!(input));
    out.insert("output".to_owned(), json!(output));
    out.insert("thought".to_owned(), json!(reasoning));
    out.insert("cacheRead".to_owned(), json!(cache_read));
    out.insert("cacheWrite".to_owned(), json!(cache_write));
    if let Some(c) = cost {
        out.insert("cost".to_owned(), json!(c));
    }
    if let Some(w) = context_window.filter(|v| *v > 0) {
        out.insert("contextWindow".to_owned(), json!(w));
    }
    if let Some(m) = model {
        out.insert("model".to_owned(), Value::String(m.to_owned()));
    }
    Some(Value::Object(out))
}

fn tool_facts(name: &str, input: &Map<String, Value>, cwd: &Path) -> (String, String) {
    let file = str_field(input, "path")
        .or_else(|| str_field(input, "filePath"))
        .or_else(|| str_field(input, "file_path"));

    let (title, body) = match name {
        "shell" => {
            let cmd = str_field(input, "command").map(to_lf).unwrap_or_default();
            let title = if cmd.is_empty() {
                "Run command".to_owned()
            } else {
                cmd.clone()
            };
            (title, cmd)
        }
        "read" => {
            let title = match file {
                Some(f) => format!("Read {}", shown_path(cwd, f)),
                None => "Read file".to_owned(),
            };
            (title, String::new())
        }
        "write" => {
            let title = match file {
                Some(f) => format!("Write {}", shown_path(cwd, f)),
                None => "Write file".to_owned(),
            };
            (title, String::new())
        }
        "edit" => {
            let title = match file {
                Some(f) => format!("Edit {}", shown_path(cwd, f)),
                None => "Edit file".to_owned(),
            };
            (title, String::new())
        }
        "patch" | "apply_patch" => ("Edit files".to_owned(), String::new()),
        "glob" | "grep" => {
            let pattern = str_field(input, "pattern");
            let where_path = str_field(input, "path");
            let title = match (pattern, where_path) {
                (Some(q), Some(p)) => format!("Search {q} in {}", shown_path(cwd, p)),
                (Some(q), None) => format!("Search {q}"),
                _ => "Search files".to_owned(),
            };
            (title, String::new())
        }
        "list" => {
            let title = match file {
                Some(f) => format!("List files in {}", shown_path(cwd, f)),
                None => "List files".to_owned(),
            };
            (title, String::new())
        }
        "websearch" => {
            let title = match str_field(input, "query") {
                Some(q) => format!("Web search: {q}"),
                None => "Web search".to_owned(),
            };
            (title, String::new())
        }
        "webfetch" => {
            let title = match str_field(input, "url") {
                Some(u) => format!("Open {u}"),
                None => "Fetch URL".to_owned(),
            };
            (title, String::new())
        }
        "subagent" => {
            let title = str_field(input, "description")
                .unwrap_or("Spawn agent")
                .to_owned();
            (title, String::new())
        }
        "question" => {
            let q = input
                .get("questions")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(Value::as_object)
                .and_then(|o| str_field(o, "question"))
                .unwrap_or("Ask question");
            (q.to_owned(), String::new())
        }
        "skill" => {
            let skill = str_field(input, "name")
                .or_else(|| str_field(input, "id"))
                .or_else(|| str_field(input, "skill"));
            let title = match skill {
                Some(s) => format!("Skill: {s}"),
                None => "skill".to_owned(),
            };
            (title, String::new())
        }
        "execute" => {
            let code = str_field(input, "code").map(to_lf).unwrap_or_default();
            ("Run script".to_owned(), code)
        }
        _ => {
            let title = if name.is_empty() { "Tool call" } else { name }.to_owned();
            let body = if input.is_empty() {
                String::new()
            } else {
                serde_json::to_string_pretty(input).unwrap_or_default()
            };
            (title, body)
        }
    };

    (
        truncate_utf8(&title, MAX_TOOL_TITLE_BYTES),
        cut_tail_utf8(&body, MAX_TOOL_BODY_BYTES),
    )
}

fn render_tool_result(name: &str, data: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(items) = data.get("content").and_then(Value::as_array) {
        for item in items.iter().take(32) {
            let Some(obj) = item.as_object() else {
                continue;
            };
            if obj.get("type").and_then(Value::as_str) == Some("text")
                && let Some(text) = obj.get("text").and_then(Value::as_str)
                && !text.is_empty()
            {
                parts.push(text);
            }
        }
    }

    let combined = to_lf(&parts.join("\n"));
    let trimmed = combined.trim_end_matches('\n');
    if !trimmed.is_empty() {
        let bounded = cut_tail_utf8(trimmed, MAX_TOOL_BODY_BYTES);
        return if name == "shell" {
            format!("```\n{bounded}\n```")
        } else {
            bounded
        };
    }

    if let Some(files) = data
        .get("metadata")
        .and_then(|m| m.get("files"))
        .and_then(Value::as_array)
    {
        let patches: Vec<&str> = files
            .iter()
            .take(16)
            .filter_map(|f| f.get("patch").and_then(Value::as_str))
            .filter(|p| !p.is_empty())
            .collect();
        if !patches.is_empty() {
            return cut_tail_utf8(&to_lf(&patches.join("\n")), MAX_TOOL_BODY_BYTES);
        }
    }

    String::new()
}

fn render_tool_error(name: &str, data: &Value) -> String {
    let mut chunks = Vec::new();
    if let Some(msg) = data
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        chunks.push(to_lf(msg));
    }
    let content = render_tool_result(name, data);
    if !content.is_empty() {
        chunks.push(content);
    }
    cut_tail_utf8(&chunks.join("\n\n"), MAX_TOOL_BODY_BYTES)
}

fn shown_path(cwd: &Path, raw: &str) -> String {
    let p = Path::new(raw);
    if let Ok(rel) = p.strip_prefix(cwd) {
        let text = rel.to_string_lossy();
        if !text.is_empty() {
            return text.into_owned();
        }
    }
    raw.to_owned()
}

fn str_field<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn clean_id(raw: Option<&Value>) -> Option<String> {
    let text = raw?.as_str()?.trim();
    if text.is_empty() || text.len() > MAX_ID_BYTES || has_any_control_chars(text) {
        return None;
    }
    Some(text.to_owned())
}

fn to_lf(text: &str) -> String {
    if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text.to_owned()
    }
}

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

fn cut_tail_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut start = text.len() - max_bytes;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    format!("...\n{}", &text[start..])
}
