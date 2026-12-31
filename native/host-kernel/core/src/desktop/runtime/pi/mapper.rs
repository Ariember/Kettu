use super::{
    super::{Channel, DriverResult, Event},
    preflight::MAX_ID_BYTES,
    protocol::{needs_sign_in, parse_message_usage, strip_ansi_and_controls, truncate_utf8},
};
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};

const MAX_TRACKED_TOOLS: usize = 256;
const MAX_MESSAGE_BLOCKS: usize = 256;
const MAX_TOOL_BODY_BYTES: usize = 64 * 1024;
const MAX_TOOL_ARGS_BODY_BYTES: usize = 4 * 1024;
const MAX_TOOL_TITLE_BYTES: usize = 160;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TurnError {
    pub(super) auth_required: bool,
}

struct ToolEntryState {
    name: String,
    title: String,
    args_body: String,
    last_output: String,
    started: bool,
}

pub(super) struct EventMapper {
    context_window: Option<u64>,
    streamed_text_blocks: HashSet<usize>,
    streamed_thinking_blocks: HashSet<usize>,
    tools: HashMap<String, ToolEntryState>,
    tool_order: VecDeque<String>,
    pub(super) turn_error: Option<TurnError>,
    pub(super) last_aborted: bool,
    pub(super) run_started: bool,
    pub(super) settled: Option<bool>,
}

impl EventMapper {
    pub(super) fn new(context_window: Option<u64>) -> Self {
        Self {
            context_window,
            streamed_text_blocks: HashSet::new(),
            streamed_thinking_blocks: HashSet::new(),
            tools: HashMap::new(),
            tool_order: VecDeque::new(),
            turn_error: None,
            last_aborted: false,
            run_started: false,
            settled: None,
        }
    }

    pub(super) fn set_context_window(&mut self, context_window: Option<u64>) {
        self.context_window = context_window;
    }

    pub(super) fn handle_event(
        &mut self,
        frame: &Value,
        channel: &mut dyn Channel,
    ) -> DriverResult<()> {
        let Some(event_type) = frame.get("type").and_then(Value::as_str) else {
            return Ok(());
        };
        match event_type {
            "agent_start" => {
                self.run_started = true;
            }
            "agent_settled" => {
                let aborted = frame
                    .get("aborted")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                self.settled = Some(aborted);
            }
            "message_start" => {
                if let Some(msg) = frame.get("message")
                    && msg.get("role").and_then(Value::as_str) == Some("assistant")
                {
                    self.streamed_text_blocks.clear();
                    self.streamed_thinking_blocks.clear();
                }
            }
            "message_update" => {
                if let Some(delta) = frame.get("assistantMessageEvent") {
                    self.handle_message_delta(delta, channel)?;
                }
            }
            "message_end" => {
                if let Some(msg) = frame.get("message") {
                    self.handle_message_end(msg, channel)?;
                }
            }
            "tool_execution_start" => {
                self.handle_tool_start(frame, channel)?;
            }
            "tool_execution_update" => {
                self.handle_tool_update(frame, channel)?;
            }
            "tool_execution_end" => {
                self.handle_tool_end(frame, channel)?;
            }
            "auto_retry_end" => {
                let success = frame
                    .get("success")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                if !success && self.turn_error.is_none() {
                    let msg = frame
                        .get("finalError")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    self.turn_error = Some(TurnError {
                        auth_required: needs_sign_in(msg),
                    });
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_message_delta(
        &mut self,
        delta: &Value,
        channel: &mut dyn Channel,
    ) -> DriverResult<()> {
        let Some(kind) = delta.get("type").and_then(Value::as_str) else {
            return Ok(());
        };
        let index = delta
            .get("contentIndex")
            .and_then(Value::as_u64)
            .map(|v| v as usize);

        match kind {
            "text_delta" => {
                if let Some(text) = delta.get("delta").and_then(Value::as_str)
                    && !text.is_empty()
                {
                    if let Some(idx) = index
                        && self.streamed_text_blocks.len() < MAX_MESSAGE_BLOCKS
                    {
                        self.streamed_text_blocks.insert(idx);
                    }
                    channel.emit(Event::Text(text.to_owned()))?;
                }
            }
            "text_end" => {
                if let Some(idx) = index
                    && !self.streamed_text_blocks.contains(&idx)
                    && let Some(content) = delta.get("content").and_then(Value::as_str)
                    && !content.is_empty()
                {
                    if self.streamed_text_blocks.len() < MAX_MESSAGE_BLOCKS {
                        self.streamed_text_blocks.insert(idx);
                    }
                    channel.emit(Event::Text(content.to_owned()))?;
                }
            }
            "thinking_delta" => {
                if let Some(text) = delta.get("delta").and_then(Value::as_str)
                    && !text.is_empty()
                {
                    if let Some(idx) = index
                        && self.streamed_thinking_blocks.len() < MAX_MESSAGE_BLOCKS
                    {
                        self.streamed_thinking_blocks.insert(idx);
                    }
                    channel.emit(Event::Reasoning(text.to_owned()))?;
                }
            }
            "thinking_end" => {
                if let Some(idx) = index
                    && !self.streamed_thinking_blocks.contains(&idx)
                    && let Some(content) = delta.get("content").and_then(Value::as_str)
                    && !content.is_empty()
                {
                    if self.streamed_thinking_blocks.len() < MAX_MESSAGE_BLOCKS {
                        self.streamed_thinking_blocks.insert(idx);
                    }
                    channel.emit(Event::Reasoning(content.to_owned()))?;
                }
            }
            "toolcall_start" => {
                // Pi >= 0.84.3 supplies `id`/`toolName` directly; older Pi supplies them in `partial.content[index]`.
                let partial_block = index.and_then(|idx| {
                    delta
                        .get("partial")?
                        .get("content")?
                        .as_array()?
                        .get(idx)
                        .filter(|b| b.get("type").and_then(Value::as_str) == Some("toolCall"))
                });
                let id = delta
                    .get("id")
                    .and_then(Value::as_str)
                    .or_else(|| partial_block.and_then(|b| b.get("id").and_then(Value::as_str)));
                let name = delta
                    .get("toolName")
                    .and_then(Value::as_str)
                    .or_else(|| partial_block.and_then(|b| b.get("name").and_then(Value::as_str)));
                if let (Some(id), Some(name)) = (id, name) {
                    self.announce_tool(id, name, None, channel)?;
                }
            }
            "toolcall_end" => {
                if let Some(call) = delta.get("toolCall")
                    && let (Some(id), Some(name)) = (
                        call.get("id").and_then(Value::as_str),
                        call.get("name").and_then(Value::as_str),
                    )
                {
                    self.announce_tool(id, name, call.get("arguments"), channel)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_message_end(&mut self, msg: &Value, channel: &mut dyn Channel) -> DriverResult<()> {
        if msg.get("role").and_then(Value::as_str) != Some("assistant") {
            return Ok(());
        }

        // Flush any non-streamed text, thinking, or tool call blocks from the final message.
        if let Some(content) = msg.get("content").and_then(Value::as_array) {
            for (idx, block) in content.iter().take(MAX_MESSAGE_BLOCKS).enumerate() {
                let Some(block_type) = block.get("type").and_then(Value::as_str) else {
                    continue;
                };
                match block_type {
                    "text" => {
                        if !self.streamed_text_blocks.contains(&idx)
                            && let Some(text) = block.get("text").and_then(Value::as_str)
                            && !text.is_empty()
                        {
                            channel.emit(Event::Text(text.to_owned()))?;
                        }
                    }
                    "thinking" => {
                        if !self.streamed_thinking_blocks.contains(&idx)
                            && let Some(thinking) = block.get("thinking").and_then(Value::as_str)
                            && !thinking.is_empty()
                        {
                            channel.emit(Event::Reasoning(thinking.to_owned()))?;
                        }
                    }
                    "toolCall" => {
                        if let (Some(id), Some(name)) = (
                            block.get("id").and_then(Value::as_str),
                            block.get("name").and_then(Value::as_str),
                        ) && !self.tools.contains_key(id)
                        {
                            self.announce_tool(id, name, block.get("arguments"), channel)?;
                        }
                    }
                    _ => {}
                }
            }
        }

        match msg.get("stopReason").and_then(Value::as_str) {
            Some("error") => {
                let err_msg = msg
                    .get("errorMessage")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                self.turn_error = Some(TurnError {
                    auth_required: needs_sign_in(err_msg),
                });
                self.last_aborted = false;
            }
            Some("aborted") => {
                self.turn_error = None;
                self.last_aborted = true;
            }
            Some("length") | Some("stop") | Some("toolUse") => {
                self.turn_error = None;
                self.last_aborted = false;
            }
            _ => {}
        }

        if let Some(usage) = parse_message_usage(msg, self.context_window) {
            channel.emit(Event::Usage(usage))?;
        }

        self.streamed_text_blocks.clear();
        self.streamed_thinking_blocks.clear();
        Ok(())
    }

    fn announce_tool(
        &mut self,
        raw_id: &str,
        raw_name: &str,
        args: Option<&Value>,
        channel: &mut dyn Channel,
    ) -> DriverResult<()> {
        let Some(id) = clean_tool_id(raw_id) else {
            return Ok(());
        };
        let name = clean_tool_name(raw_name);
        if name.is_empty() {
            return Ok(());
        }
        let (title, args_body) = tool_facts(&name, args);
        if let Some(existing) = self.tools.get_mut(&id) {
            if existing.started || args.is_none() {
                return Ok(());
            }
            existing.name = name;
            existing.title = title.clone();
            existing.args_body = args_body.clone();
        } else {
            self.insert_tool(
                id.clone(),
                ToolEntryState {
                    name,
                    title: title.clone(),
                    args_body: args_body.clone(),
                    last_output: String::new(),
                    started: false,
                },
            );
        }
        channel.emit(Event::Tool {
            id,
            title,
            body: args_body,
            status: "pending".to_owned(),
        })
    }

    fn handle_tool_start(&mut self, frame: &Value, channel: &mut dyn Channel) -> DriverResult<()> {
        let Some(id) = frame
            .get("toolCallId")
            .and_then(Value::as_str)
            .and_then(clean_tool_id)
        else {
            return Ok(());
        };
        let name = frame
            .get("toolName")
            .and_then(Value::as_str)
            .map(clean_tool_name)
            .filter(|n| !n.is_empty())
            .or_else(|| self.tools.get(&id).map(|t| t.name.clone()))
            .unwrap_or_else(|| "tool".to_owned());
        let (title, args_body) = tool_facts(&name, frame.get("args"));

        if let Some(existing) = self.tools.get_mut(&id) {
            existing.name = name;
            existing.title = title.clone();
            if !args_body.is_empty() {
                existing.args_body = args_body.clone();
            }
            existing.started = true;
        } else {
            self.insert_tool(
                id.clone(),
                ToolEntryState {
                    name,
                    title: title.clone(),
                    args_body: args_body.clone(),
                    last_output: String::new(),
                    started: true,
                },
            );
        }

        let body = self
            .tools
            .get(&id)
            .map(|t| t.args_body.clone())
            .unwrap_or(args_body);
        channel.emit(Event::Tool {
            id,
            title,
            body,
            status: "in_progress".to_owned(),
        })
    }

    fn handle_tool_update(&mut self, frame: &Value, channel: &mut dyn Channel) -> DriverResult<()> {
        let Some(id) = frame
            .get("toolCallId")
            .and_then(Value::as_str)
            .and_then(clean_tool_id)
        else {
            return Ok(());
        };
        let text = extract_tool_result_text(frame.get("partialResult"));
        if text.is_empty() {
            return Ok(());
        }
        let Some(existing) = self.tools.get_mut(&id) else {
            return Ok(());
        };
        if existing.last_output == text {
            return Ok(());
        }
        existing.last_output = text.clone();
        channel.emit(Event::Tool {
            id,
            title: existing.title.clone(),
            body: text,
            status: "in_progress".to_owned(),
        })
    }

    fn handle_tool_end(&mut self, frame: &Value, channel: &mut dyn Channel) -> DriverResult<()> {
        let Some(id) = frame
            .get("toolCallId")
            .and_then(Value::as_str)
            .and_then(clean_tool_id)
        else {
            return Ok(());
        };
        let is_error = frame
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let fallback_name = frame
            .get("toolName")
            .and_then(Value::as_str)
            .map(clean_tool_name)
            .unwrap_or_else(|| "tool".to_owned());

        let (name, title, fallback_body) = match self.tools.remove(&id) {
            Some(entry) => (entry.name, entry.title, entry.args_body),
            None => (fallback_name.clone(), fallback_name, String::new()),
        };

        let result_body = extract_tool_end_body(&name, frame.get("result"), is_error);
        let body = if result_body.is_empty() {
            fallback_body
        } else {
            result_body
        };

        channel.emit(Event::Tool {
            id,
            title,
            body,
            status: if is_error {
                "failed".to_owned()
            } else {
                "completed".to_owned()
            },
        })
    }

    fn insert_tool(&mut self, id: String, state: ToolEntryState) {
        if self.tools.len() >= MAX_TRACKED_TOOLS
            && let Some(oldest) = self.tool_order.pop_front()
        {
            self.tools.remove(&oldest);
        }
        self.tool_order.push_back(id.clone());
        self.tools.insert(id, state);
    }
}

fn tool_facts(name: &str, args: Option<&Value>) -> (String, String) {
    let obj = args.and_then(Value::as_object);
    let path_str = obj
        .and_then(|m| {
            m.get("path")
                .or_else(|| m.get("file_path"))
                .and_then(Value::as_str)
        })
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());

    match name {
        "bash" | "powershell" => {
            let cmd = obj
                .and_then(|m| m.get("command").and_then(Value::as_str))
                .map(normalize_lf)
                .unwrap_or_default();
            let first_line = cmd.lines().next().unwrap_or("").trim();
            let title = if first_line.is_empty() {
                "Run command".to_owned()
            } else {
                truncate_utf8(first_line, MAX_TOOL_TITLE_BYTES)
            };
            (title, truncate_utf8(&cmd, MAX_TOOL_ARGS_BODY_BYTES))
        }
        "read" => {
            let title = match path_str {
                Some(p) => truncate_utf8(&format!("Read {p}"), MAX_TOOL_TITLE_BYTES),
                None => "Read file".to_owned(),
            };
            (title, String::new())
        }
        "write" => {
            let title = match path_str {
                Some(p) => truncate_utf8(&format!("Write {p}"), MAX_TOOL_TITLE_BYTES),
                None => "Write file".to_owned(),
            };
            (title, String::new())
        }
        "edit" => {
            let title = match path_str {
                Some(p) => truncate_utf8(&format!("Edit {p}"), MAX_TOOL_TITLE_BYTES),
                None => "Edit file".to_owned(),
            };
            (title, String::new())
        }
        "grep" | "find" => {
            let pattern = obj
                .and_then(|m| {
                    m.get("pattern")
                        .or_else(|| m.get("query"))
                        .and_then(Value::as_str)
                })
                .map(|s| s.trim())
                .filter(|s| !s.is_empty());
            let where_in = path_str.or_else(|| {
                obj.and_then(|m| m.get("glob").and_then(Value::as_str))
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
            });
            let title = match (pattern, where_in) {
                (Some(q), Some(w)) => format!("Search {q} in {w}"),
                (Some(q), None) => format!("Search {q}"),
                (None, Some(w)) => format!("Search in {w}"),
                (None, None) => "Search files".to_owned(),
            };
            (truncate_utf8(&title, MAX_TOOL_TITLE_BYTES), String::new())
        }
        "ls" => {
            let title = match path_str {
                Some(p) => truncate_utf8(&format!("List files in {p}"), MAX_TOOL_TITLE_BYTES),
                None => "List files".to_owned(),
            };
            (title, String::new())
        }
        "tool_search" => {
            let query = obj
                .and_then(|m| m.get("query").and_then(Value::as_str))
                .map(|s| s.trim())
                .filter(|s| !s.is_empty());
            let title = match query {
                Some(q) => truncate_utf8(&format!("Search tools: {q}"), MAX_TOOL_TITLE_BYTES),
                None => "Search tools".to_owned(),
            };
            (title, String::new())
        }
        "codemode" => {
            let code = obj
                .and_then(|m| m.get("code").and_then(Value::as_str))
                .map(normalize_lf)
                .unwrap_or_default();
            (
                "Run script".to_owned(),
                truncate_utf8(&code, MAX_TOOL_ARGS_BODY_BYTES),
            )
        }
        "exit_plan_mode" => ("Exit plan mode".to_owned(), String::new()),
        other => {
            let title = if let Some((server, tool)) = parse_mcp_tool_name(other) {
                truncate_utf8(&format!("{server}/{tool}"), MAX_TOOL_TITLE_BYTES)
            } else {
                truncate_utf8(other, MAX_TOOL_TITLE_BYTES)
            };
            let body = obj
                .filter(|m| !m.is_empty())
                .and_then(|m| serde_json::to_string(m).ok())
                .map(|s| truncate_utf8(&s, MAX_TOOL_ARGS_BODY_BYTES))
                .unwrap_or_default();
            (title, body)
        }
    }
}

fn parse_mcp_tool_name(name: &str) -> Option<(&str, &str)> {
    let rest = name.strip_prefix("mcp__")?;
    let sep = rest.find("__")?;
    let server = &rest[..sep];
    let tool = &rest[sep + 2..];
    if server.is_empty() || tool.is_empty() {
        None
    } else {
        Some((server, tool))
    }
}

fn extract_tool_result_text(result: Option<&Value>) -> String {
    let Some(content) = result
        .and_then(|r| r.get("content"))
        .and_then(Value::as_array)
    else {
        return String::new();
    };
    let mut out = String::new();
    for block in content {
        if block.get("type").and_then(Value::as_str) != Some("text") {
            continue;
        }
        let Some(text) = block.get("text").and_then(Value::as_str) else {
            continue;
        };
        let remaining = MAX_TOOL_BODY_BYTES.saturating_sub(out.len());
        if remaining == 0 {
            break;
        }
        let normalized = normalize_lf(text);
        if normalized.len() <= remaining {
            out.push_str(&normalized);
        } else {
            out.push_str(&truncate_utf8(&normalized, remaining));
            break;
        }
    }
    out
}

fn extract_tool_end_body(name: &str, result: Option<&Value>, is_error: bool) -> String {
    if !is_error
        && name == "edit"
        && let Some(patch) = result
            .and_then(|r| r.get("details"))
            .and_then(|d| d.get("patch").or_else(|| d.get("diff")))
            .and_then(Value::as_str)
        && !patch.trim().is_empty()
    {
        return truncate_utf8(&normalize_lf(patch), MAX_TOOL_BODY_BYTES);
    }
    extract_tool_result_text(result)
}

fn clean_tool_id(raw: &str) -> Option<String> {
    let cleaned = strip_ansi_and_controls(raw, false);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(truncate_utf8(trimmed, MAX_ID_BYTES))
    }
}

fn clean_tool_name(raw: &str) -> String {
    let cleaned = strip_ansi_and_controls(raw, false);
    truncate_utf8(cleaned.trim(), MAX_TOOL_TITLE_BYTES)
}

fn normalize_lf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}
