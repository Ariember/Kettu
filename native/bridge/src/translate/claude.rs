use std::collections::HashMap;

use serde_json::{Map, Value, json};

use super::{
    CanonicalMessage, CanonicalRequest, CanonicalResponse, CanonicalTool, CanonicalUsage,
    ContentBlock, ImageData, RequestContext, ResponseBlock, Role, StopReason, StreamEvent,
    ToolChoice, ToolResultPart, custom_tool_parameters_schema, format_sse_named_event,
    next_synthetic_id, parse_tool_arguments_object, tool_result_parts_to_string,
};

const DEFAULT_CLAUDE_MAX_TOKENS: u64 = 8192;
const MIN_CLAUDE_THINKING_BUDGET: u64 = 1024;

pub fn parse_request(
    val: &Value,
    fallback_model: &str,
    stream: bool,
) -> Result<CanonicalRequest, String> {
    let obj = val
        .as_object()
        .ok_or_else(|| "Claude request body must be a JSON object".to_owned())?;

    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_model)
        .to_owned();

    let mut system_parts = Vec::new();
    if let Some(sys) = obj.get("system") {
        match sys {
            Value::String(s) if !s.is_empty() => system_parts.push(s.clone()),
            Value::Array(arr) => {
                for item in arr {
                    if let Some(text) = item.get("text").and_then(Value::as_str)
                        && !text.is_empty()
                    {
                        system_parts.push(text.to_owned());
                    }
                }
            }
            _ => {}
        }
    }

    let mut tool_names_by_id: HashMap<String, String> = HashMap::new();
    let mut messages = Vec::new();

    if let Some(raw_msgs) = obj.get("messages").and_then(Value::as_array) {
        for raw_msg in raw_msgs {
            let role_str = raw_msg
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or("user");
            let role = match role_str {
                "assistant" => Role::Assistant,
                _ => Role::User,
            };
            let mut blocks = Vec::new();
            match raw_msg.get("content") {
                Some(Value::String(s)) => {
                    blocks.push(ContentBlock::Text(s.clone()));
                }
                Some(Value::Array(arr)) => {
                    for part in arr {
                        let ptype = part.get("type").and_then(Value::as_str).unwrap_or("");
                        match ptype {
                            "text" => {
                                if let Some(t) = part.get("text").and_then(Value::as_str) {
                                    blocks.push(ContentBlock::Text(t.to_owned()));
                                }
                            }
                            "thinking" => {
                                let text = part
                                    .get("thinking")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_owned();
                                let signature = part
                                    .get("signature")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned);
                                blocks.push(ContentBlock::Thinking { text, signature });
                            }
                            "image" => {
                                if let Some(src) = part.get("source").and_then(Value::as_object) {
                                    let stype =
                                        src.get("type").and_then(Value::as_str).unwrap_or("");
                                    let media_type = src
                                        .get("media_type")
                                        .and_then(Value::as_str)
                                        .unwrap_or("image/png")
                                        .to_owned();
                                    if stype == "base64"
                                        && let Some(data) = src.get("data").and_then(Value::as_str)
                                    {
                                        blocks.push(ContentBlock::Image {
                                            media_type,
                                            data: ImageData::Base64(data.to_owned()),
                                        });
                                    } else if stype == "url"
                                        && let Some(url) = src.get("url").and_then(Value::as_str)
                                    {
                                        blocks.push(ContentBlock::Image {
                                            media_type,
                                            data: ImageData::Url(url.to_owned()),
                                        });
                                    }
                                }
                            }
                            "tool_use" => {
                                let id = part
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned)
                                    .unwrap_or_else(|| next_synthetic_id("toolu"));
                                let name = part
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_owned();
                                let input = part.get("input").cloned().unwrap_or_else(|| json!({}));
                                if !name.is_empty() {
                                    tool_names_by_id.insert(id.clone(), name.clone());
                                }
                                blocks.push(ContentBlock::ToolCall {
                                    id,
                                    name,
                                    arguments: input,
                                    is_custom: false,
                                    raw_input: None,
                                    thought_signature: None,
                                });
                            }
                            "tool_result" => {
                                let tool_call_id = part
                                    .get("tool_use_id")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_owned();
                                let is_error = part
                                    .get("is_error")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false);
                                let mut content_parts = Vec::new();
                                match part.get("content") {
                                    Some(Value::String(s)) => {
                                        content_parts.push(ToolResultPart::Text(s.clone()));
                                    }
                                    Some(Value::Array(items)) => {
                                        for item in items {
                                            match item.get("type").and_then(Value::as_str) {
                                                Some("text") => {
                                                    if let Some(t) =
                                                        item.get("text").and_then(Value::as_str)
                                                    {
                                                        content_parts.push(ToolResultPart::Text(
                                                            t.to_owned(),
                                                        ));
                                                    }
                                                }
                                                Some("image") => {
                                                    if let Some(src) = item
                                                        .get("source")
                                                        .and_then(Value::as_object)
                                                    {
                                                        let media_type = src
                                                            .get("media_type")
                                                            .and_then(Value::as_str)
                                                            .unwrap_or("image/png")
                                                            .to_owned();
                                                        let stype = src
                                                            .get("type")
                                                            .and_then(Value::as_str)
                                                            .unwrap_or("");
                                                        if stype == "base64"
                                                            && let Some(data) = src
                                                                .get("data")
                                                                .and_then(Value::as_str)
                                                        {
                                                            content_parts.push(
                                                                ToolResultPart::Image {
                                                                    media_type,
                                                                    data: ImageData::Base64(
                                                                        data.to_owned(),
                                                                    ),
                                                                },
                                                            );
                                                        } else if stype == "url"
                                                            && let Some(url) = src
                                                                .get("url")
                                                                .and_then(Value::as_str)
                                                        {
                                                            content_parts.push(
                                                                ToolResultPart::Image {
                                                                    media_type,
                                                                    data: ImageData::Url(
                                                                        url.to_owned(),
                                                                    ),
                                                                },
                                                            );
                                                        }
                                                    }
                                                }
                                                _ => {}
                                            }
                                        }
                                    }
                                    Some(other) => {
                                        content_parts.push(ToolResultPart::Text(other.to_string()));
                                    }
                                    None => {}
                                }
                                let name = tool_names_by_id.get(&tool_call_id).cloned();
                                blocks.push(ContentBlock::ToolResult {
                                    tool_call_id,
                                    name,
                                    content: content_parts,
                                    is_error,
                                    is_custom: false,
                                });
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
            if !blocks.is_empty() {
                messages.push(CanonicalMessage { role, blocks });
            }
        }
    }

    let mut tools = Vec::new();
    if let Some(raw_tools) = obj.get("tools").and_then(Value::as_array) {
        for tool in raw_tools {
            if let Some(name) = tool.get("name").and_then(Value::as_str)
                && !name.is_empty()
            {
                let description = tool
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let parameters = tool
                    .get("input_schema")
                    .cloned()
                    .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
                tools.push(CanonicalTool::Function {
                    name: name.to_owned(),
                    description,
                    parameters,
                });
            }
        }
    }

    let mut tool_choice = None;
    let mut parallel_tool_calls = None;
    if let Some(tc) = obj.get("tool_choice").and_then(Value::as_object) {
        if let Some(disable_parallel) = tc.get("disable_parallel_tool_use").and_then(Value::as_bool)
        {
            parallel_tool_calls = Some(!disable_parallel);
        }
        match tc.get("type").and_then(Value::as_str) {
            Some("auto") => tool_choice = Some(ToolChoice::Auto),
            Some("any") => tool_choice = Some(ToolChoice::Required),
            Some("none") => tool_choice = Some(ToolChoice::None),
            Some("tool") => {
                if let Some(name) = tc.get("name").and_then(Value::as_str) {
                    tool_choice = Some(ToolChoice::Named(name.to_owned()));
                }
            }
            _ => {}
        }
    }

    let stop_sequences = obj
        .get("stop_sequences")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let thinking_budget = obj
        .get("thinking")
        .and_then(Value::as_object)
        .and_then(|t| match t.get("type").and_then(Value::as_str) {
            Some("disabled") => Some(0),
            Some("enabled") | None => t.get("budget_tokens").and_then(Value::as_u64),
            _ => None,
        });

    Ok(CanonicalRequest {
        model,
        stream,
        system_parts,
        messages,
        tools,
        tool_choice,
        max_tokens: obj.get("max_tokens").and_then(Value::as_u64),
        temperature: obj.get("temperature").and_then(Value::as_f64),
        top_p: obj.get("top_p").and_then(Value::as_f64),
        top_k: obj.get("top_k").and_then(Value::as_u64),
        stop_sequences,
        reasoning_effort: None,
        thinking_budget,
        parallel_tool_calls,
        response_format: None,
    })
}

enum ClaudeThinkingConfig {
    Unset,
    Disabled,
    Enabled(u64),
}

fn resolve_claude_thinking(req: &CanonicalRequest) -> ClaudeThinkingConfig {
    let raw = if let Some(budget) = req.thinking_budget {
        if budget == 0 {
            ClaudeThinkingConfig::Disabled
        } else {
            ClaudeThinkingConfig::Enabled(budget.max(MIN_CLAUDE_THINKING_BUDGET))
        }
    } else if let Some(effort) = req.reasoning_effort.as_deref() {
        match effort.trim().to_ascii_lowercase().as_str() {
            "none" => ClaudeThinkingConfig::Disabled,
            "minimal" | "low" => ClaudeThinkingConfig::Enabled(MIN_CLAUDE_THINKING_BUDGET),
            "medium" => ClaudeThinkingConfig::Enabled(8192),
            "high" => ClaudeThinkingConfig::Enabled(16384),
            "xhigh" => ClaudeThinkingConfig::Enabled(32768),
            _ => ClaudeThinkingConfig::Unset,
        }
    } else {
        ClaudeThinkingConfig::Unset
    };

    // Anthropic rejects extended thinking when tool_choice forces tool invocation (`any`/`tool`).
    if matches!(raw, ClaudeThinkingConfig::Enabled(_))
        && matches!(
            req.tool_choice,
            Some(ToolChoice::Required | ToolChoice::Named(_))
        )
    {
        return ClaudeThinkingConfig::Unset;
    }
    raw
}

fn format_claude_image_block(media_type: &str, data: &ImageData) -> Value {
    match data {
        ImageData::Base64(b64) => json!({
            "type": "image",
            "source": {
                "type": "base64",
                "media_type": media_type,
                "data": b64,
            }
        }),
        ImageData::Url(u) => {
            if let Some((mt, b64)) = super::openai::parse_data_url(u) {
                json!({
                    "type": "image",
                    "source": {
                        "type": "base64",
                        "media_type": mt,
                        "data": b64,
                    }
                })
            } else {
                json!({
                    "type": "image",
                    "source": {
                        "type": "url",
                        "url": u,
                    }
                })
            }
        }
    }
}

pub fn serialize_request(req: &CanonicalRequest) -> Value {
    let mut out = Map::new();
    out.insert("model".to_owned(), Value::String(req.model.clone()));

    let thinking = resolve_claude_thinking(req);
    let mut max_tokens = req.max_tokens.unwrap_or(DEFAULT_CLAUDE_MAX_TOKENS).max(1);
    if let ClaudeThinkingConfig::Enabled(budget) = thinking
        && max_tokens <= budget
    {
        max_tokens = budget.saturating_add(MIN_CLAUDE_THINKING_BUDGET);
    }
    out.insert("max_tokens".to_owned(), Value::from(max_tokens));
    out.insert("stream".to_owned(), Value::Bool(req.stream));

    if !req.system_parts.is_empty() {
        let sys_blocks: Vec<Value> = req
            .system_parts
            .iter()
            .map(|t| json!({ "type": "text", "text": t }))
            .collect();
        out.insert("system".to_owned(), Value::Array(sys_blocks));
    }

    let mut claude_msgs: Vec<Value> = Vec::new();
    for msg in &req.messages {
        let role = match msg.role {
            Role::Assistant => "assistant",
            Role::User | Role::Tool => "user",
        };
        let mut content_blocks = Vec::new();
        for block in &msg.blocks {
            match block {
                ContentBlock::Text(t) => {
                    if !t.is_empty() {
                        content_blocks.push(json!({ "type": "text", "text": t }));
                    }
                }
                ContentBlock::Thinking { text, signature } => {
                    if let Some(sig) = signature {
                        content_blocks.push(json!({
                            "type": "thinking",
                            "thinking": text,
                            "signature": sig,
                        }));
                    }
                }
                ContentBlock::Image { media_type, data } => {
                    content_blocks.push(format_claude_image_block(media_type, data));
                }
                ContentBlock::ToolCall {
                    id,
                    name,
                    arguments,
                    ..
                } => {
                    let input = if arguments.is_object() {
                        arguments.clone()
                    } else {
                        json!({ "input": arguments })
                    };
                    content_blocks.push(json!({
                        "type": "tool_use",
                        "id": id,
                        "name": name,
                        "input": input,
                    }));
                }
                ContentBlock::ToolResult {
                    tool_call_id,
                    content,
                    is_error,
                    ..
                } => {
                    let mut tr = Map::new();
                    tr.insert("type".to_owned(), Value::String("tool_result".to_owned()));
                    tr.insert(
                        "tool_use_id".to_owned(),
                        Value::String(tool_call_id.clone()),
                    );
                    if *is_error {
                        tr.insert("is_error".to_owned(), Value::Bool(true));
                    }
                    let has_image = content
                        .iter()
                        .any(|p| matches!(p, ToolResultPart::Image { .. }));
                    if has_image {
                        let arr: Vec<Value> = content
                            .iter()
                            .filter_map(|p| match p {
                                ToolResultPart::Text(t) if !t.is_empty() => {
                                    Some(json!({ "type": "text", "text": t }))
                                }
                                ToolResultPart::Text(_) => None,
                                ToolResultPart::Image { media_type, data } => {
                                    Some(format_claude_image_block(media_type, data))
                                }
                            })
                            .collect();
                        tr.insert("content".to_owned(), Value::Array(arr));
                    } else {
                        tr.insert(
                            "content".to_owned(),
                            Value::String(tool_result_parts_to_string(content)),
                        );
                    }
                    content_blocks.push(Value::Object(tr));
                }
            }
        }
        if content_blocks.is_empty() {
            continue;
        }
        // Merge consecutive messages with the same role as Anthropic requires alternating roles.
        if let Some(last) = claude_msgs.last_mut()
            && last.get("role").and_then(Value::as_str) == Some(role)
            && let Some(arr) = last.get_mut("content").and_then(Value::as_array_mut)
        {
            arr.extend(content_blocks);
            continue;
        }
        claude_msgs.push(json!({
            "role": role,
            "content": content_blocks,
        }));
    }
    out.insert("messages".to_owned(), Value::Array(claude_msgs));

    if !req.tools.is_empty() {
        let mut tool_list = Vec::with_capacity(req.tools.len());
        for tool in &req.tools {
            match tool {
                CanonicalTool::Function {
                    name,
                    description,
                    parameters,
                } => {
                    let mut t = Map::new();
                    t.insert("name".to_owned(), Value::String(name.clone()));
                    if let Some(desc) = description {
                        t.insert("description".to_owned(), Value::String(desc.clone()));
                    }
                    t.insert("input_schema".to_owned(), parameters.clone());
                    tool_list.push(Value::Object(t));
                }
                CanonicalTool::Custom {
                    name, description, ..
                } => {
                    let mut t = Map::new();
                    t.insert("name".to_owned(), Value::String(name.clone()));
                    if let Some(desc) = description {
                        t.insert("description".to_owned(), Value::String(desc.clone()));
                    }
                    t.insert("input_schema".to_owned(), custom_tool_parameters_schema());
                    tool_list.push(Value::Object(t));
                }
            }
        }
        out.insert("tools".to_owned(), Value::Array(tool_list));
    }

    if let Some(tc) = &req.tool_choice {
        let mut choice = match tc {
            ToolChoice::Auto => json!({ "type": "auto" }),
            ToolChoice::Required => json!({ "type": "any" }),
            ToolChoice::None => json!({ "type": "none" }),
            ToolChoice::Named(name) => json!({ "type": "tool", "name": name }),
        };
        if let Some(false) = req.parallel_tool_calls
            && let Some(obj) = choice.as_object_mut()
            && obj.get("type").and_then(Value::as_str) != Some("none")
        {
            obj.insert("disable_parallel_tool_use".to_owned(), Value::Bool(true));
        }
        out.insert("tool_choice".to_owned(), choice);
    }

    match thinking {
        ClaudeThinkingConfig::Enabled(budget) => {
            // Extended thinking is incompatible with custom temperature, top_p, and top_k on Claude.
            out.insert(
                "thinking".to_owned(),
                json!({ "type": "enabled", "budget_tokens": budget }),
            );
        }
        ClaudeThinkingConfig::Disabled => {
            out.insert("thinking".to_owned(), json!({ "type": "disabled" }));
            if let Some(temp) = req.temperature {
                out.insert("temperature".to_owned(), json!(temp.clamp(0.0, 1.0)));
            } else if let Some(tp) = req.top_p {
                out.insert("top_p".to_owned(), json!(tp.clamp(0.0, 1.0)));
            }
            if let Some(tk) = req.top_k {
                out.insert("top_k".to_owned(), json!(tk));
            }
        }
        ClaudeThinkingConfig::Unset => {
            // Newer Claude models reject requests specifying both temperature and top_p.
            if let Some(temp) = req.temperature {
                out.insert("temperature".to_owned(), json!(temp.clamp(0.0, 1.0)));
            } else if let Some(tp) = req.top_p {
                out.insert("top_p".to_owned(), json!(tp.clamp(0.0, 1.0)));
            }
            if let Some(tk) = req.top_k {
                out.insert("top_k".to_owned(), json!(tk));
            }
        }
    }
    if !req.stop_sequences.is_empty() {
        out.insert("stop_sequences".to_owned(), json!(req.stop_sequences));
    }

    Value::Object(out)
}

pub fn parse_non_stream_response(
    val: &Value,
    fallback_model: &str,
) -> Result<CanonicalResponse, String> {
    let obj = val
        .as_object()
        .ok_or_else(|| "Claude response body must be a JSON object".to_owned())?;

    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| next_synthetic_id("msg"));
    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_model)
        .to_owned();

    let mut blocks = Vec::new();
    let mut saw_tool = false;
    if let Some(content) = obj.get("content").and_then(Value::as_array) {
        for part in content {
            match part.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(t) = part.get("text").and_then(Value::as_str) {
                        blocks.push(ResponseBlock::Text(t.to_owned()));
                    }
                }
                Some("thinking") => {
                    let text = part
                        .get("thinking")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let signature = part
                        .get("signature")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    blocks.push(ResponseBlock::Thinking { text, signature });
                }
                Some("tool_use") => {
                    saw_tool = true;
                    let cid = part
                        .get("id")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| next_synthetic_id("toolu"));
                    let name = part
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let args = part
                        .get("input")
                        .map(|v| serde_json::to_string(v).unwrap_or_else(|_| "{}".to_owned()))
                        .unwrap_or_else(|| "{}".to_owned());
                    blocks.push(ResponseBlock::ToolCall {
                        id: cid,
                        name,
                        arguments_json: args,
                        thought_signature: None,
                    });
                }
                _ => {}
            }
        }
    }

    let stop_reason = match obj.get("stop_reason").and_then(Value::as_str) {
        Some("tool_use") => StopReason::ToolUse,
        Some("max_tokens") => StopReason::MaxTokens,
        Some("stop_sequence") => StopReason::StopSequence,
        Some("refusal") => StopReason::ContentFilter,
        _ if saw_tool => StopReason::ToolUse,
        _ => StopReason::EndTurn,
    };

    let usage = parse_claude_usage(obj.get("usage"));

    Ok(CanonicalResponse {
        id,
        model,
        blocks,
        stop_reason,
        usage,
    })
}

pub fn serialize_non_stream_response(resp: &CanonicalResponse) -> Result<Value, String> {
    let mut content = Vec::new();
    let mut saw_tool = false;
    for block in &resp.blocks {
        match block {
            ResponseBlock::Text(t) => {
                content.push(json!({ "type": "text", "text": t }));
            }
            ResponseBlock::Thinking { text, signature } => {
                let mut obj = Map::new();
                obj.insert("type".to_owned(), Value::String("thinking".to_owned()));
                obj.insert("thinking".to_owned(), Value::String(text.clone()));
                if let Some(sig) = signature {
                    obj.insert("signature".to_owned(), Value::String(sig.clone()));
                }
                content.push(Value::Object(obj));
            }
            ResponseBlock::ToolCall {
                id,
                name,
                arguments_json,
                thought_signature,
            } => {
                saw_tool = true;
                if let Some(sig) = thought_signature.as_deref().filter(|s| !s.is_empty()) {
                    let attached_to_prev = content.last_mut().is_some_and(|prev| {
                        if prev.get("type").and_then(Value::as_str) == Some("thinking")
                            && let Some(prev_obj) = prev.as_object_mut()
                        {
                            match prev_obj.get("signature").and_then(Value::as_str) {
                                None => {
                                    prev_obj.insert(
                                        "signature".to_owned(),
                                        Value::String(sig.to_owned()),
                                    );
                                    true
                                }
                                Some(existing) => existing == sig,
                            }
                        } else {
                            false
                        }
                    });
                    if !attached_to_prev {
                        content.push(json!({
                            "type": "thinking",
                            "thinking": "",
                            "signature": sig,
                        }));
                    }
                }
                let input = parse_tool_arguments_object(arguments_json, name)?;
                content.push(json!({
                    "type": "tool_use",
                    "id": id,
                    "name": name,
                    "input": input,
                }));
            }
        }
    }

    let stop_reason = map_stop_reason_to_claude(resp.stop_reason, saw_tool);
    let id = if resp.id.is_empty() {
        next_synthetic_id("msg")
    } else {
        resp.id.clone()
    };

    Ok(json!({
        "id": id,
        "type": "message",
        "role": "assistant",
        "model": resp.model,
        "content": content,
        "stop_reason": stop_reason,
        "stop_sequence": Value::Null,
        "usage": {
            "input_tokens": resp.usage.input_tokens,
            "output_tokens": resp.usage.output_tokens,
        }
    }))
}

fn parse_claude_usage(val: Option<&Value>) -> CanonicalUsage {
    let Some(u) = val.and_then(Value::as_object) else {
        return CanonicalUsage::default();
    };
    let input = u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
    let output = u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
    let cached = u
        .get("cache_read_input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    CanonicalUsage {
        input_tokens: input,
        output_tokens: output,
        cached_tokens: cached,
        reasoning_tokens: 0,
        total_tokens: None,
    }
}

fn map_stop_reason_to_claude(reason: StopReason, saw_tool: bool) -> &'static str {
    if saw_tool && matches!(reason, StopReason::EndTurn | StopReason::ToolUse) {
        return "tool_use";
    }
    match reason {
        StopReason::EndTurn => "end_turn",
        StopReason::ToolUse => "tool_use",
        StopReason::MaxTokens => "max_tokens",
        StopReason::StopSequence => "stop_sequence",
        StopReason::ContentFilter => "refusal",
    }
}

#[derive(Default)]
pub struct ClaudeStreamParser {
    started: bool,
    block_types: HashMap<usize, String>,
    tool_index_by_block: HashMap<usize, usize>,
    next_tool_index: usize,
    usage: CanonicalUsage,
    stop_reason: Option<StopReason>,
    finished: bool,
}

impl ClaudeStreamParser {
    pub fn new() -> Self {
        Self {
            started: false,
            block_types: HashMap::new(),
            tool_index_by_block: HashMap::new(),
            next_tool_index: 0,
            usage: CanonicalUsage::default(),
            stop_reason: None,
            finished: false,
        }
    }

    fn drain_open_tools(&mut self, events: &mut Vec<StreamEvent>) {
        if self.tool_index_by_block.is_empty() {
            return;
        }
        let mut tool_indices: Vec<usize> = self.tool_index_by_block.values().copied().collect();
        tool_indices.sort_unstable();
        self.tool_index_by_block.clear();
        for tidx in tool_indices {
            events.push(StreamEvent::ToolCallEnd { index: tidx });
        }
    }

    pub fn parse_frame(&mut self, event_name: Option<&str>, payload: &Value) -> Vec<StreamEvent> {
        let ev_type = payload
            .get("type")
            .and_then(Value::as_str)
            .or(event_name)
            .unwrap_or("");
        let mut events = Vec::new();

        match ev_type {
            "message_start" => {
                self.started = true;
                if let Some(msg) = payload.get("message").and_then(Value::as_object) {
                    let id = msg.get("id").and_then(Value::as_str).map(str::to_owned);
                    let model = msg.get("model").and_then(Value::as_str).map(str::to_owned);
                    let usage = parse_claude_usage(msg.get("usage"));
                    self.usage.merge_from(&usage);
                    events.push(StreamEvent::Start {
                        id,
                        model,
                        usage: Some(usage),
                    });
                }
            }
            "content_block_start" => {
                self.started = true;
                let idx = payload.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some(cb) = payload.get("content_block").and_then(Value::as_object) {
                    let btype = cb.get("type").and_then(Value::as_str).unwrap_or("text");
                    self.block_types.insert(idx, btype.to_owned());
                    match btype {
                        "text" => {
                            if let Some(t) = cb.get("text").and_then(Value::as_str)
                                && !t.is_empty()
                            {
                                events.push(StreamEvent::TextDelta(t.to_owned()));
                            }
                        }
                        "thinking" => {
                            if let Some(t) = cb.get("thinking").and_then(Value::as_str)
                                && !t.is_empty()
                            {
                                events.push(StreamEvent::ThinkingDelta(t.to_owned()));
                            }
                        }
                        "tool_use" => {
                            let tidx = self.next_tool_index;
                            self.next_tool_index += 1;
                            self.tool_index_by_block.insert(idx, tidx);
                            let id = cb
                                .get("id")
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                                .unwrap_or_else(|| next_synthetic_id("toolu"));
                            let name = cb
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned();
                            events.push(StreamEvent::ToolCallStart {
                                index: tidx,
                                id,
                                name,
                                thought_signature: None,
                            });
                            if let Some(input) = cb.get("input").and_then(Value::as_object)
                                && !input.is_empty()
                                && let Ok(s) = serde_json::to_string(input)
                            {
                                events.push(StreamEvent::ToolCallArgsDelta {
                                    index: tidx,
                                    delta: s,
                                });
                            }
                        }
                        _ => {}
                    }
                }
            }
            "content_block_delta" => {
                self.started = true;
                let idx = payload.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some(delta) = payload.get("delta").and_then(Value::as_object) {
                    match delta.get("type").and_then(Value::as_str) {
                        Some("text_delta") => {
                            if let Some(t) = delta.get("text").and_then(Value::as_str)
                                && !t.is_empty()
                            {
                                events.push(StreamEvent::TextDelta(t.to_owned()));
                            }
                        }
                        Some("thinking_delta") => {
                            if let Some(t) = delta.get("thinking").and_then(Value::as_str)
                                && !t.is_empty()
                            {
                                events.push(StreamEvent::ThinkingDelta(t.to_owned()));
                            }
                        }
                        Some("signature_delta") => {
                            if let Some(sig) = delta.get("signature").and_then(Value::as_str)
                                && !sig.is_empty()
                            {
                                events.push(StreamEvent::ThinkingSignature(sig.to_owned()));
                            }
                        }
                        Some("input_json_delta") => {
                            if let Some(partial) = delta.get("partial_json").and_then(Value::as_str)
                                && let Some(&tidx) = self.tool_index_by_block.get(&idx)
                            {
                                events.push(StreamEvent::ToolCallArgsDelta {
                                    index: tidx,
                                    delta: partial.to_owned(),
                                });
                            }
                        }
                        _ => {}
                    }
                }
            }
            "content_block_stop" => {
                self.started = true;
                let idx = payload.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some(tidx) = self.tool_index_by_block.remove(&idx) {
                    events.push(StreamEvent::ToolCallEnd { index: tidx });
                }
                self.block_types.remove(&idx);
            }
            "message_delta" => {
                self.started = true;
                if let Some(delta) = payload.get("delta").and_then(Value::as_object)
                    && let Some(sr) = delta.get("stop_reason").and_then(Value::as_str)
                {
                    self.stop_reason = Some(match sr {
                        "tool_use" => StopReason::ToolUse,
                        "max_tokens" => StopReason::MaxTokens,
                        "stop_sequence" => StopReason::StopSequence,
                        "refusal" => StopReason::ContentFilter,
                        _ => StopReason::EndTurn,
                    });
                }
                if let Some(u) = payload.get("usage") {
                    let parsed = parse_claude_usage(Some(u));
                    self.usage.merge_from(&parsed);
                    events.push(StreamEvent::Usage(self.usage.clone()));
                }
            }
            "message_stop" => {
                self.started = true;
                self.finished = true;
                self.drain_open_tools(&mut events);
                events.push(StreamEvent::Finish {
                    reason: self.stop_reason,
                    usage: Some(self.usage.clone()),
                });
            }
            _ => {}
        }

        events
    }

    pub fn finish(&mut self) -> Vec<StreamEvent> {
        if self.finished || !self.started {
            return Vec::new();
        }
        self.finished = true;
        let mut events = Vec::new();
        self.drain_open_tools(&mut events);
        events.push(StreamEvent::Finish {
            reason: self.stop_reason,
            usage: Some(self.usage.clone()),
        });
        events
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ActiveClaudeBlock {
    Text {
        index: usize,
    },
    Thinking {
        index: usize,
        signature: Option<String>,
    },
    ToolUse {
        block_index: usize,
        tool_index: usize,
        name: String,
        args_buf: String,
    },
}

#[derive(Debug, Clone)]
struct PendingClaudeTool {
    tool_index: usize,
    id: String,
    name: String,
    thought_signature: Option<String>,
    deltas: Vec<String>,
    ended: bool,
}

pub struct ClaudeStreamEmitter {
    ctx: RequestContext,
    message_id: String,
    model: String,
    started: bool,
    finished: bool,
    next_block_index: usize,
    active_block: Option<ActiveClaudeBlock>,
    pending_tools: Vec<PendingClaudeTool>,
    saw_tool: bool,
    usage: CanonicalUsage,
    stop_reason: StopReason,
}

impl ClaudeStreamEmitter {
    pub fn new(ctx: RequestContext) -> Self {
        let model = ctx.model.clone();
        Self {
            ctx,
            message_id: next_synthetic_id("msg"),
            model,
            started: false,
            finished: false,
            next_block_index: 0,
            active_block: None,
            pending_tools: Vec::new(),
            saw_tool: false,
            usage: CanonicalUsage::default(),
            stop_reason: StopReason::EndTurn,
        }
    }

    fn ensure_started(&mut self, out: &mut Vec<Vec<u8>>) {
        if self.started {
            return;
        }
        self.started = true;
        let model = if self.model.is_empty() {
            &self.ctx.model
        } else {
            &self.model
        };
        out.push(format_sse_named_event(
            "message_start",
            &json!({
                "type": "message_start",
                "message": {
                    "id": self.message_id,
                    "type": "message",
                    "role": "assistant",
                    "model": model,
                    "content": [],
                    "stop_reason": Value::Null,
                    "stop_sequence": Value::Null,
                    "usage": {
                        "input_tokens": self.usage.input_tokens,
                        "output_tokens": 0,
                    }
                }
            }),
        ));
    }

    fn open_tool_block(
        &mut self,
        tool_index: usize,
        id: String,
        name: String,
        out: &mut Vec<Vec<u8>>,
    ) {
        let block_idx = self.next_block_index;
        self.next_block_index += 1;
        out.push(format_sse_named_event(
            "content_block_start",
            &json!({
                "type": "content_block_start",
                "index": block_idx,
                "content_block": {
                    "type": "tool_use",
                    "id": id,
                    "name": name,
                    "input": {}
                }
            }),
        ));
        self.active_block = Some(ActiveClaudeBlock::ToolUse {
            block_index: block_idx,
            tool_index,
            name,
            args_buf: String::new(),
        });
    }

    fn emit_standalone_thinking_signature(&mut self, sig: &str, out: &mut Vec<Vec<u8>>) {
        if sig.is_empty() {
            return;
        }
        let block_idx = self.next_block_index;
        self.next_block_index += 1;
        out.push(format_sse_named_event(
            "content_block_start",
            &json!({
                "type": "content_block_start",
                "index": block_idx,
                "content_block": { "type": "thinking", "thinking": "" }
            }),
        ));
        out.push(format_sse_named_event(
            "content_block_delta",
            &json!({
                "type": "content_block_delta",
                "index": block_idx,
                "delta": { "type": "signature_delta", "signature": sig }
            }),
        ));
        out.push(format_sse_named_event(
            "content_block_stop",
            &json!({
                "type": "content_block_stop",
                "index": block_idx,
            }),
        ));
    }

    fn promote_pending_tools(&mut self, out: &mut Vec<Vec<u8>>) -> Result<(), String> {
        while self.active_block.is_none() && !self.pending_tools.is_empty() {
            let pending = self.pending_tools.remove(0);
            if let Some(sig) = pending.thought_signature.as_deref() {
                self.emit_standalone_thinking_signature(sig, out);
            }
            self.open_tool_block(pending.tool_index, pending.id, pending.name, out);
            if let Some(ActiveClaudeBlock::ToolUse {
                block_index,
                args_buf,
                ..
            }) = &mut self.active_block
            {
                let bidx = *block_index;
                for delta in pending.deltas {
                    if delta.is_empty() {
                        continue;
                    }
                    args_buf.push_str(&delta);
                    out.push(format_sse_named_event(
                        "content_block_delta",
                        &json!({
                            "type": "content_block_delta",
                            "index": bidx,
                            "delta": {
                                "type": "input_json_delta",
                                "partial_json": delta,
                            }
                        }),
                    ));
                }
            }
            if pending.ended {
                self.close_active_block(out)?;
            }
        }
        Ok(())
    }

    fn close_active_block(&mut self, out: &mut Vec<Vec<u8>>) -> Result<(), String> {
        let Some(active) = self.active_block.take() else {
            return Ok(());
        };
        match active {
            ActiveClaudeBlock::Text { index } | ActiveClaudeBlock::Thinking { index, .. } => {
                out.push(format_sse_named_event(
                    "content_block_stop",
                    &json!({
                        "type": "content_block_stop",
                        "index": index,
                    }),
                ));
            }
            ActiveClaudeBlock::ToolUse {
                block_index,
                name,
                args_buf,
                ..
            } => {
                let _ = parse_tool_arguments_object(&args_buf, &name)?;
                out.push(format_sse_named_event(
                    "content_block_stop",
                    &json!({
                        "type": "content_block_stop",
                        "index": block_index,
                    }),
                ));
            }
        }
        Ok(())
    }

    pub fn emit(&mut self, event: StreamEvent) -> Result<Vec<Vec<u8>>, String> {
        let mut out = Vec::new();
        match event {
            StreamEvent::Start { id, model, usage } => {
                if let Some(id) = id
                    && !id.is_empty()
                {
                    self.message_id = id;
                }
                if let Some(model) = model
                    && !model.is_empty()
                {
                    self.model = model;
                }
                if let Some(u) = usage {
                    self.usage.merge_from(&u);
                }
                self.ensure_started(&mut out);
            }
            StreamEvent::TextDelta(text) => {
                if text.is_empty() {
                    return Ok(out);
                }
                self.ensure_started(&mut out);
                let block_idx = match &self.active_block {
                    Some(ActiveClaudeBlock::Text { index }) => *index,
                    _ => {
                        self.close_active_block(&mut out)?;
                        let idx = self.next_block_index;
                        self.next_block_index += 1;
                        out.push(format_sse_named_event(
                            "content_block_start",
                            &json!({
                                "type": "content_block_start",
                                "index": idx,
                                "content_block": { "type": "text", "text": "" }
                            }),
                        ));
                        self.active_block = Some(ActiveClaudeBlock::Text { index: idx });
                        idx
                    }
                };
                out.push(format_sse_named_event(
                    "content_block_delta",
                    &json!({
                        "type": "content_block_delta",
                        "index": block_idx,
                        "delta": { "type": "text_delta", "text": text }
                    }),
                ));
            }
            StreamEvent::ThinkingDelta(text) => {
                if text.is_empty() {
                    return Ok(out);
                }
                self.ensure_started(&mut out);
                let block_idx = match &self.active_block {
                    Some(ActiveClaudeBlock::Thinking { index, .. }) => *index,
                    _ => {
                        self.close_active_block(&mut out)?;
                        let idx = self.next_block_index;
                        self.next_block_index += 1;
                        out.push(format_sse_named_event(
                            "content_block_start",
                            &json!({
                                "type": "content_block_start",
                                "index": idx,
                                "content_block": { "type": "thinking", "thinking": "" }
                            }),
                        ));
                        self.active_block = Some(ActiveClaudeBlock::Thinking {
                            index: idx,
                            signature: None,
                        });
                        idx
                    }
                };
                out.push(format_sse_named_event(
                    "content_block_delta",
                    &json!({
                        "type": "content_block_delta",
                        "index": block_idx,
                        "delta": { "type": "thinking_delta", "thinking": text }
                    }),
                ));
            }
            StreamEvent::ThinkingSignature(sig) => {
                if sig.is_empty() {
                    return Ok(out);
                }
                self.ensure_started(&mut out);
                if let Some(ActiveClaudeBlock::Thinking { index, signature }) =
                    &mut self.active_block
                {
                    let bidx = *index;
                    *signature = Some(sig.clone());
                    out.push(format_sse_named_event(
                        "content_block_delta",
                        &json!({
                            "type": "content_block_delta",
                            "index": bidx,
                            "delta": { "type": "signature_delta", "signature": sig }
                        }),
                    ));
                } else {
                    self.close_active_block(&mut out)?;
                    self.emit_standalone_thinking_signature(&sig, &mut out);
                }
            }
            StreamEvent::ToolCallStart {
                index,
                id,
                name,
                thought_signature,
            } => {
                self.ensure_started(&mut out);
                self.saw_tool = true;
                let thought_sig = thought_signature.filter(|s| !s.is_empty());
                match &mut self.active_block {
                    Some(ActiveClaudeBlock::ToolUse { tool_index, .. }) => {
                        if *tool_index != index
                            && !self.pending_tools.iter().any(|p| p.tool_index == index)
                        {
                            self.pending_tools.push(PendingClaudeTool {
                                tool_index: index,
                                id,
                                name,
                                thought_signature: thought_sig,
                                deltas: Vec::new(),
                                ended: false,
                            });
                        }
                    }
                    _ => {
                        if let Some(sig) = thought_sig {
                            let handled_in_active_thinking = match &mut self.active_block {
                                Some(ActiveClaudeBlock::Thinking {
                                    index: bidx,
                                    signature,
                                }) => match signature.as_deref() {
                                    None => {
                                        let idx = *bidx;
                                        *signature = Some(sig.clone());
                                        out.push(format_sse_named_event(
                                            "content_block_delta",
                                            &json!({
                                                "type": "content_block_delta",
                                                "index": idx,
                                                "delta": {
                                                    "type": "signature_delta",
                                                    "signature": sig
                                                }
                                            }),
                                        ));
                                        true
                                    }
                                    Some(existing) => existing == sig,
                                },
                                _ => false,
                            };
                            self.close_active_block(&mut out)?;
                            if !handled_in_active_thinking {
                                self.emit_standalone_thinking_signature(&sig, &mut out);
                            }
                        } else {
                            self.close_active_block(&mut out)?;
                        }
                        self.open_tool_block(index, id, name, &mut out);
                    }
                }
            }
            StreamEvent::ToolCallArgsDelta { index, delta } => {
                if delta.is_empty() {
                    return Ok(out);
                }
                if let Some(ActiveClaudeBlock::ToolUse {
                    block_index,
                    tool_index,
                    args_buf,
                    ..
                }) = &mut self.active_block
                    && *tool_index == index
                {
                    args_buf.push_str(&delta);
                    out.push(format_sse_named_event(
                        "content_block_delta",
                        &json!({
                            "type": "content_block_delta",
                            "index": *block_index,
                            "delta": {
                                "type": "input_json_delta",
                                "partial_json": delta,
                            }
                        }),
                    ));
                } else if let Some(pending) = self
                    .pending_tools
                    .iter_mut()
                    .find(|p| p.tool_index == index)
                {
                    pending.deltas.push(delta);
                }
            }
            StreamEvent::ToolCallEnd { index } => {
                if let Some(ActiveClaudeBlock::ToolUse { tool_index, .. }) = &self.active_block
                    && *tool_index == index
                {
                    self.close_active_block(&mut out)?;
                    self.promote_pending_tools(&mut out)?;
                } else if let Some(pending) = self
                    .pending_tools
                    .iter_mut()
                    .find(|p| p.tool_index == index)
                {
                    pending.ended = true;
                }
            }
            StreamEvent::Usage(u) => {
                self.usage.merge_from(&u);
            }
            StreamEvent::Finish { reason, usage } => {
                if let Some(r) = reason {
                    self.stop_reason = r;
                }
                if let Some(u) = usage {
                    self.usage.merge_from(&u);
                }
                if !self.finished {
                    out.extend(self.finalize()?);
                }
            }
        }
        Ok(out)
    }

    pub fn finish(&mut self) -> Result<Vec<Vec<u8>>, String> {
        if self.finished || !self.started {
            return Ok(Vec::new());
        }
        self.finalize()
    }

    fn finalize(&mut self) -> Result<Vec<Vec<u8>>, String> {
        self.finished = true;
        let mut out = Vec::new();
        self.ensure_started(&mut out);
        self.close_active_block(&mut out)?;
        for pending in &mut self.pending_tools {
            pending.ended = true;
        }
        self.promote_pending_tools(&mut out)?;
        let stop_reason = map_stop_reason_to_claude(self.stop_reason, self.saw_tool);
        out.push(format_sse_named_event(
            "message_delta",
            &json!({
                "type": "message_delta",
                "delta": {
                    "stop_reason": stop_reason,
                    "stop_sequence": Value::Null,
                },
                "usage": {
                    "input_tokens": self.usage.input_tokens,
                    "output_tokens": self.usage.output_tokens,
                }
            }),
        ));
        out.push(format_sse_named_event(
            "message_stop",
            &json!({ "type": "message_stop" }),
        ));
        Ok(out)
    }
}
