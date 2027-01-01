use super::{DriverResult, Emit, Event, HashMap, Outcome, json, session_id};
use claude_agent_sdk::{ContentBlock, Message, UserContent};

pub(super) fn safe(raw: &str) -> String {
    super::super::builtin::redact_tool_text(raw)
        .chars()
        .take(16_384)
        .collect()
}

#[derive(Default)]
pub(super) struct Output {
    session: Option<String>,
    streamed_text: String,
    streamed_thinking: String,
    tools: HashMap<String, String>,
    text_seen: bool,
    success: bool,
}

impl Output {
    pub(super) fn apply(
        &mut self,
        message: Message,
        resume: Option<&str>,
        emit: &mut Emit<'_>,
    ) -> DriverResult<()> {
        if matches!(&message, Message::StreamEvent(m) if m.parent_tool_use_id.is_some())
            || matches!(&message, Message::Assistant(m) if m.parent_tool_use_id.is_some())
            || matches!(&message, Message::User(m) if m.parent_tool_use_id.is_some())
        {
            return Ok(());
        }
        if matches!(&message, Message::System(m) if m.subtype == "init")
            || matches!(message, Message::Result(_))
            || (matches!(
                &message,
                Message::Assistant(_) | Message::User(_) | Message::StreamEvent(_)
            ) && message.session_id().is_some())
        {
            let id = message
                .session_id()
                .filter(|s| session_id(s))
                .ok_or("invalid_session_id")?;
            if self
                .session
                .as_deref()
                .or(resume)
                .is_some_and(|expected| expected != id)
            {
                return Err("invalid_session_id");
            }
            if self.session.is_none() {
                self.session = Some(id.to_owned());
                emit(Event::Session(id.to_owned()))?;
            }
        }
        match message {
            Message::StreamEvent(frame) => {
                if let Some(text) = frame.text_delta() {
                    self.streamed_text.push_str(text);
                    self.text_seen = true;
                    emit(Event::Text(text.to_owned()))?;
                } else if frame.event["type"] == "content_block_delta"
                    && frame.event["delta"]["type"] == "thinking_delta"
                    && let Some(text) = frame.event["delta"]["thinking"].as_str()
                {
                    self.streamed_thinking.push_str(text);
                    emit(Event::Reasoning(text.to_owned()))?;
                }
            }
            Message::Assistant(frame) => {
                if let Some(error) = frame.error {
                    return Err(if error == "authentication_failed" {
                        "auth_required"
                    } else {
                        "agent_failed"
                    });
                }
                for block in frame.message.content {
                    match block {
                        ContentBlock::Text { text, .. } => {
                            self.text_seen = true;
                            if let Some(part) = remaining(&mut self.streamed_text, &text) {
                                emit(Event::Text(part.to_owned()))?;
                            }
                        }
                        ContentBlock::Thinking { thinking, .. } => {
                            if let Some(part) = remaining(&mut self.streamed_thinking, &thinking) {
                                emit(Event::Reasoning(part.to_owned()))?;
                            }
                        }
                        ContentBlock::ToolUse {
                            id, name, input, ..
                        }
                        | ContentBlock::ServerToolUse {
                            id, name, input, ..
                        } => {
                            let title = safe(&name);
                            self.tools.insert(id.clone(), title.clone());
                            emit(Event::Tool {
                                id,
                                title,
                                body: safe(&input.to_string()),
                                status: "in_progress".into(),
                            })?;
                        }
                        ContentBlock::ServerToolResult(result) => {
                            self.tool_result(
                                result.tool_use_id,
                                &result.content.to_string(),
                                result.content["type"]
                                    .as_str()
                                    .is_some_and(|t| t.ends_with("_error")),
                                emit,
                            )?;
                        }
                        _ => {}
                    }
                }
            }
            Message::User(frame) => {
                if let UserContent::Blocks(blocks) = frame.message.content {
                    for block in blocks {
                        if let ContentBlock::ToolResult {
                            tool_use_id,
                            content,
                            is_error,
                            ..
                        } = block
                        {
                            let text = content
                                .as_ref()
                                .and_then(UserContent::text)
                                .unwrap_or_default();
                            self.tool_result(tool_use_id, text, is_error == Some(true), emit)?;
                        }
                    }
                }
            }
            Message::Result(result) => {
                if result.is_error || result.subtype != "success" {
                    return Err(if result.api_error_status == Some(401) {
                        "auth_required"
                    } else {
                        "agent_failed"
                    });
                }
                if !self.text_seen
                    && let Some(text) = result.result.filter(|s| !s.is_empty())
                {
                    emit(Event::Text(text))?;
                }
                if let Some(usage) = result.usage {
                    let count = |key: &str| usage[key].as_u64().unwrap_or_default();
                    let mut event = json!({
                        "input":count("input_tokens"),"output":count("output_tokens"),
                        "cacheRead":count("cache_read_input_tokens"),"cacheWrite":count("cache_creation_input_tokens")
                    });
                    if let Some(cost) = result.total_cost_usd {
                        event["cost"] = json!(cost);
                    }
                    emit(Event::Usage(event))?;
                }
                self.success = true;
                self.text_seen = false;
                self.streamed_text.clear();
                self.streamed_thinking.clear();
            }
            _ => {}
        }
        Ok(())
    }

    fn tool_result(
        &mut self,
        id: String,
        text: &str,
        failed: bool,
        emit: &mut Emit<'_>,
    ) -> DriverResult<()> {
        if let Some(title) = self.tools.remove(&id) {
            emit(Event::Tool {
                id,
                title,
                body: safe(text),
                status: if failed { "failed" } else { "completed" }.to_owned(),
            })?;
        }
        Ok(())
    }

    pub(super) fn finish(self) -> DriverResult<Outcome> {
        if self.success {
            Ok(Outcome::Completed)
        } else {
            Err("agent_failed")
        }
    }
}

// Partial events and final blocks can have different boundaries.
fn remaining<'a>(streamed: &mut String, full: &'a str) -> Option<&'a str> {
    if streamed.starts_with(full) {
        streamed.drain(..full.len());
        return None;
    }
    let suffix = full.strip_prefix(streamed.as_str()).unwrap_or(full);
    streamed.clear();
    (!suffix.is_empty()).then_some(suffix)
}
