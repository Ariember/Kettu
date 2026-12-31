use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

use super::{
    CanonicalMessage, CanonicalRequest, CanonicalResponse, CanonicalTool, CanonicalUsage,
    ContentBlock, ImageData, RequestContext, ResponseBlock, Role, StopReason, StreamEvent,
    ToolChoice, ToolResultPart, custom_tool_parameters_schema, format_sse_data, next_synthetic_id,
    parse_tool_arguments_object, tool_result_parts_to_string,
};

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn parse_request(
    val: &Value,
    fallback_model: &str,
    stream: bool,
) -> Result<CanonicalRequest, String> {
    let obj = val
        .as_object()
        .ok_or_else(|| "OpenAI Chat request body must be a JSON object".to_owned())?;

    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_model)
        .to_owned();

    let mut system_parts = Vec::new();
    let mut messages = Vec::new();
    let mut tool_names_by_id: HashMap<String, String> = HashMap::new();

    if let Some(raw_msgs) = obj.get("messages").and_then(Value::as_array) {
        for raw_msg in raw_msgs {
            let role_str = raw_msg
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or("user");
            match role_str {
                "system" | "developer" => {
                    if let Some(text) = extract_openai_text(raw_msg.get("content"))
                        && !text.is_empty()
                    {
                        system_parts.push(text);
                    }
                }
                "tool" => {
                    let call_id = raw_msg
                        .get("tool_call_id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let name = raw_msg
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .or_else(|| tool_names_by_id.get(&call_id).cloned());
                    let content = extract_openai_tool_result_parts(raw_msg.get("content"));
                    messages.push(CanonicalMessage {
                        role: Role::Tool,
                        blocks: vec![ContentBlock::ToolResult {
                            tool_call_id: call_id,
                            name,
                            content,
                            is_error: false,
                            is_custom: false,
                        }],
                    });
                }
                "assistant" => {
                    let mut blocks = Vec::new();
                    let msg_sig = extract_openai_thought_signature(raw_msg);
                    if let Some(reasoning) = raw_msg
                        .get("reasoning_content")
                        .or_else(|| raw_msg.get("reasoning"))
                        .and_then(Value::as_str)
                        && !reasoning.is_empty()
                    {
                        blocks.push(ContentBlock::Thinking {
                            text: reasoning.to_owned(),
                            signature: msg_sig,
                        });
                    } else if let Some(sig) = msg_sig {
                        blocks.push(ContentBlock::Thinking {
                            text: String::new(),
                            signature: Some(sig),
                        });
                    }
                    push_openai_content_blocks(raw_msg.get("content"), &mut blocks);
                    if let Some(tool_calls) = raw_msg.get("tool_calls").and_then(Value::as_array) {
                        for tc in tool_calls {
                            let id = tc
                                .get("id")
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                                .unwrap_or_else(|| next_synthetic_id("call"));
                            let func = tc.get("function").and_then(Value::as_object);
                            let name = func
                                .and_then(|f| f.get("name"))
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned();
                            let raw_args = func
                                .and_then(|f| f.get("arguments"))
                                .and_then(Value::as_str)
                                .unwrap_or("{}");
                            let arguments = serde_json::from_str::<Value>(raw_args)
                                .unwrap_or_else(|_| json!({}));
                            let thought_signature = extract_openai_thought_signature(tc);
                            if !name.is_empty() {
                                tool_names_by_id.insert(id.clone(), name.clone());
                            }
                            blocks.push(ContentBlock::ToolCall {
                                id,
                                name,
                                arguments,
                                is_custom: false,
                                raw_input: None,
                                thought_signature,
                            });
                        }
                    }
                    if !blocks.is_empty() {
                        messages.push(CanonicalMessage {
                            role: Role::Assistant,
                            blocks,
                        });
                    }
                }
                _ => {
                    let mut blocks = Vec::new();
                    push_openai_content_blocks(raw_msg.get("content"), &mut blocks);
                    if !blocks.is_empty() {
                        messages.push(CanonicalMessage {
                            role: Role::User,
                            blocks,
                        });
                    }
                }
            }
        }
    }

    let mut tools = Vec::new();
    if let Some(raw_tools) = obj.get("tools").and_then(Value::as_array) {
        for tool in raw_tools {
            if let Some(func) = tool.get("function").and_then(Value::as_object)
                && let Some(name) = func.get("name").and_then(Value::as_str)
                && !name.is_empty()
            {
                let description = func
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let parameters = func
                    .get("parameters")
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

    let tool_choice = match obj.get("tool_choice") {
        Some(Value::String(s)) => match s.as_str() {
            "auto" => Some(ToolChoice::Auto),
            "none" => Some(ToolChoice::None),
            "required" => Some(ToolChoice::Required),
            _ => None,
        },
        Some(Value::Object(tc)) => tc
            .get("function")
            .and_then(|f| f.get("name"))
            .and_then(Value::as_str)
            .map(|n| ToolChoice::Named(n.to_owned())),
        _ => None,
    };

    let stop_sequences = match obj.get("stop") {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    };

    Ok(CanonicalRequest {
        model,
        stream,
        system_parts,
        messages,
        tools,
        tool_choice,
        max_tokens: obj
            .get("max_completion_tokens")
            .or_else(|| obj.get("max_tokens"))
            .and_then(Value::as_u64),
        temperature: obj.get("temperature").and_then(Value::as_f64),
        top_p: obj.get("top_p").and_then(Value::as_f64),
        top_k: None,
        stop_sequences,
        reasoning_effort: obj
            .get("reasoning_effort")
            .and_then(Value::as_str)
            .map(str::to_owned),
        thinking_budget: None,
        parallel_tool_calls: obj.get("parallel_tool_calls").and_then(Value::as_bool),
        response_format: obj.get("response_format").cloned(),
    })
}

fn extract_openai_thought_signature(val: &Value) -> Option<String> {
    val.get("extra_content")
        .and_then(|ec| ec.get("google"))
        .and_then(|g| {
            g.get("thought_signature")
                .or_else(|| g.get("thoughtSignature"))
        })
        .or_else(|| val.get("thought_signature"))
        .or_else(|| val.get("thoughtSignature"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn extract_openai_tool_result_parts(content: Option<&Value>) -> Vec<ToolResultPart> {
    let mut parts = Vec::new();
    match content {
        Some(Value::String(s)) => {
            parts.push(ToolResultPart::Text(s.clone()));
        }
        Some(Value::Array(arr)) => {
            for part in arr {
                let ptype = part.get("type").and_then(Value::as_str).unwrap_or("");
                match ptype {
                    "text" | "input_text" | "output_text" => {
                        if let Some(t) = part.get("text").and_then(Value::as_str) {
                            parts.push(ToolResultPart::Text(t.to_owned()));
                        }
                    }
                    "image_url" | "input_image" => {
                        let url_opt = part.get("image_url").and_then(|iu| {
                            iu.as_str()
                                .or_else(|| iu.get("url").and_then(Value::as_str))
                        });
                        if let Some(url) = url_opt {
                            if let Some((media_type, b64)) = parse_data_url(url) {
                                parts.push(ToolResultPart::Image {
                                    media_type,
                                    data: ImageData::Base64(b64),
                                });
                            } else {
                                parts.push(ToolResultPart::Image {
                                    media_type: "image/png".to_owned(),
                                    data: ImageData::Url(url.to_owned()),
                                });
                            }
                        }
                    }
                    _ => {
                        if let Some(t) = part.get("text").and_then(Value::as_str) {
                            parts.push(ToolResultPart::Text(t.to_owned()));
                        }
                    }
                }
            }
        }
        Some(other) => {
            parts.push(ToolResultPart::Text(other.to_string()));
        }
        None => {}
    }
    if parts.is_empty() {
        parts.push(ToolResultPart::Text(String::new()));
    }
    parts
}

fn extract_openai_text(content: Option<&Value>) -> Option<String> {
    match content? {
        Value::String(s) => Some(s.clone()),
        Value::Array(arr) => {
            let parts: Vec<&str> = arr
                .iter()
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect();
            Some(parts.join("\n"))
        }
        _ => None,
    }
}

fn push_openai_content_blocks(content: Option<&Value>, out: &mut Vec<ContentBlock>) {
    match content {
        Some(Value::String(s)) if !s.is_empty() => {
            out.push(ContentBlock::Text(s.clone()));
        }
        Some(Value::Array(arr)) => {
            for part in arr {
                match part.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(t) = part.get("text").and_then(Value::as_str) {
                            out.push(ContentBlock::Text(t.to_owned()));
                        }
                    }
                    Some("image_url") => {
                        if let Some(url) = part
                            .get("image_url")
                            .and_then(|iu| iu.get("url"))
                            .and_then(Value::as_str)
                        {
                            if let Some((media_type, b64)) = parse_data_url(url) {
                                out.push(ContentBlock::Image {
                                    media_type,
                                    data: ImageData::Base64(b64),
                                });
                            } else {
                                out.push(ContentBlock::Image {
                                    media_type: "image/png".to_owned(),
                                    data: ImageData::Url(url.to_owned()),
                                });
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

pub fn parse_data_url(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    let media_type = meta.strip_suffix(";base64")?.trim();
    Some((
        if media_type.is_empty() {
            "application/octet-stream".to_owned()
        } else {
            media_type.to_owned()
        },
        data.to_owned(),
    ))
}

pub fn serialize_request(req: &CanonicalRequest) -> Value {
    let mut out = Map::new();
    out.insert("model".to_owned(), Value::String(req.model.clone()));
    out.insert("stream".to_owned(), Value::Bool(req.stream));

    let mut msgs = Vec::new();
    if !req.system_parts.is_empty() {
        msgs.push(json!({
            "role": "system",
            "content": req.system_parts.join("\n\n"),
        }));
    }

    fn flush_user_parts(parts: &mut Vec<Value>, msgs: &mut Vec<Value>) {
        if parts.is_empty() {
            return;
        }
        let all_text = parts
            .iter()
            .all(|p| p.get("type").and_then(Value::as_str) == Some("text"));
        if all_text && parts.len() == 1 {
            let text = parts[0]
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            msgs.push(json!({ "role": "user", "content": text }));
        } else {
            msgs.push(json!({ "role": "user", "content": std::mem::take(parts) }));
        }
        parts.clear();
    }

    // OpenAI Chat Completions rejects `image_url` inside `role: "tool"` messages and requires
    // all parallel `role: "tool"` responses to remain contiguous right after the assistant call.
    // Carry any images from tool results in a follow-up `role: "user"` message once the contiguous
    // tool-result run ends.
    let mut deferred_tool_images: Vec<Value> = Vec::new();

    for msg in &req.messages {
        match msg.role {
            Role::Assistant => {
                flush_user_parts(&mut deferred_tool_images, &mut msgs);
                let mut text_parts = Vec::new();
                let mut tool_calls = Vec::new();
                let mut pending_thought_sig: Option<String> = None;
                for block in &msg.blocks {
                    match block {
                        ContentBlock::Text(t) => text_parts.push(t.as_str()),
                        ContentBlock::Thinking { signature, .. } => {
                            if let Some(sig) = signature.as_deref().filter(|s| !s.is_empty()) {
                                pending_thought_sig = Some(sig.to_owned());
                            }
                        }
                        ContentBlock::ToolCall {
                            id,
                            name,
                            arguments,
                            thought_signature,
                            ..
                        } => {
                            let args_str = serde_json::to_string(arguments)
                                .unwrap_or_else(|_| "{}".to_owned());
                            let sig = thought_signature
                                .as_deref()
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned)
                                .or_else(|| pending_thought_sig.take());
                            let mut tc = json!({
                                "id": id,
                                "type": "function",
                                "function": {
                                    "name": name,
                                    "arguments": args_str,
                                }
                            });
                            if let Some(sig) = sig
                                && let Some(obj) = tc.as_object_mut()
                            {
                                obj.insert(
                                    "extra_content".to_owned(),
                                    json!({ "google": { "thought_signature": sig } }),
                                );
                            }
                            tool_calls.push(tc);
                        }
                        _ => {}
                    }
                }
                if !text_parts.is_empty() || !tool_calls.is_empty() {
                    let mut m = Map::new();
                    m.insert("role".to_owned(), Value::String("assistant".to_owned()));
                    if !text_parts.is_empty() {
                        m.insert("content".to_owned(), Value::String(text_parts.join("")));
                    } else {
                        m.insert("content".to_owned(), Value::Null);
                    }
                    if !tool_calls.is_empty() {
                        m.insert("tool_calls".to_owned(), Value::Array(tool_calls));
                    }
                    msgs.push(Value::Object(m));
                }
            }
            Role::User | Role::Tool => {
                let mut user_parts: Vec<Value> = Vec::new();
                for block in &msg.blocks {
                    match block {
                        ContentBlock::Text(t) => {
                            if !deferred_tool_images.is_empty() {
                                user_parts.append(&mut deferred_tool_images);
                            }
                            user_parts.push(json!({ "type": "text", "text": t }));
                        }
                        ContentBlock::Image { media_type, data } => {
                            if !deferred_tool_images.is_empty() {
                                user_parts.append(&mut deferred_tool_images);
                            }
                            let url = match data {
                                ImageData::Base64(b64) => format!("data:{media_type};base64,{b64}"),
                                ImageData::Url(u) => u.clone(),
                            };
                            user_parts.push(json!({
                                "type": "image_url",
                                "image_url": { "url": url },
                            }));
                        }
                        ContentBlock::ToolResult {
                            tool_call_id,
                            content,
                            ..
                        } => {
                            flush_user_parts(&mut user_parts, &mut msgs);
                            let mut text = tool_result_parts_to_string(content);
                            let mut had_images = false;
                            for part in content {
                                if let ToolResultPart::Image { media_type, data } = part {
                                    had_images = true;
                                    let url = match data {
                                        ImageData::Base64(b64) => {
                                            format!("data:{media_type};base64,{b64}")
                                        }
                                        ImageData::Url(u) => u.clone(),
                                    };
                                    deferred_tool_images.push(json!({
                                        "type": "image_url",
                                        "image_url": { "url": url },
                                    }));
                                }
                            }
                            if text.is_empty() && had_images {
                                text = "[image attached]".to_owned();
                            }
                            msgs.push(json!({
                                "role": "tool",
                                "tool_call_id": tool_call_id,
                                "content": text,
                            }));
                        }
                        _ => {}
                    }
                }
                flush_user_parts(&mut user_parts, &mut msgs);
            }
        }
    }
    flush_user_parts(&mut deferred_tool_images, &mut msgs);
    out.insert("messages".to_owned(), Value::Array(msgs));

    if !req.tools.is_empty() {
        let mut tool_list = Vec::with_capacity(req.tools.len());
        for tool in &req.tools {
            match tool {
                CanonicalTool::Function {
                    name,
                    description,
                    parameters,
                } => {
                    let mut func = Map::new();
                    func.insert("name".to_owned(), Value::String(name.clone()));
                    if let Some(desc) = description {
                        func.insert("description".to_owned(), Value::String(desc.clone()));
                    }
                    func.insert("parameters".to_owned(), parameters.clone());
                    tool_list.push(json!({
                        "type": "function",
                        "function": func,
                    }));
                }
                CanonicalTool::Custom {
                    name, description, ..
                } => {
                    let mut func = Map::new();
                    func.insert("name".to_owned(), Value::String(name.clone()));
                    if let Some(desc) = description {
                        func.insert("description".to_owned(), Value::String(desc.clone()));
                    }
                    func.insert("parameters".to_owned(), custom_tool_parameters_schema());
                    tool_list.push(json!({
                        "type": "function",
                        "function": func,
                    }));
                }
            }
        }
        out.insert("tools".to_owned(), Value::Array(tool_list));
    }

    if let Some(tc) = &req.tool_choice {
        let choice = match tc {
            ToolChoice::Auto => Value::String("auto".to_owned()),
            ToolChoice::None => Value::String("none".to_owned()),
            ToolChoice::Required => Value::String("required".to_owned()),
            ToolChoice::Named(name) => json!({
                "type": "function",
                "function": { "name": name },
            }),
        };
        out.insert("tool_choice".to_owned(), choice);
    }

    if let Some(max_tokens) = req.max_tokens {
        out.insert("max_tokens".to_owned(), json!(max_tokens));
    }
    if let Some(temp) = req.temperature {
        out.insert("temperature".to_owned(), json!(temp));
    }
    if let Some(tp) = req.top_p {
        out.insert("top_p".to_owned(), json!(tp));
    }
    if !req.stop_sequences.is_empty() {
        out.insert("stop".to_owned(), json!(req.stop_sequences));
    }
    if let Some(effort) = &req.reasoning_effort {
        out.insert("reasoning_effort".to_owned(), Value::String(effort.clone()));
    }
    if let Some(parallel) = req.parallel_tool_calls {
        out.insert("parallel_tool_calls".to_owned(), Value::Bool(parallel));
    }
    if let Some(rf) = &req.response_format {
        out.insert("response_format".to_owned(), rf.clone());
    }

    Value::Object(out)
}

pub fn parse_non_stream_response(
    val: &Value,
    fallback_model: &str,
) -> Result<CanonicalResponse, String> {
    let obj = val
        .as_object()
        .ok_or_else(|| "OpenAI Chat response must be a JSON object".to_owned())?;

    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| next_synthetic_id("chatcmpl"));
    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_model)
        .to_owned();

    let mut blocks = Vec::new();
    let mut saw_tool = false;
    let mut stop_reason = StopReason::EndTurn;

    if let Some(choice) = obj
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
    {
        if let Some(msg) = choice.get("message").and_then(Value::as_object) {
            if let Some(reasoning) = msg
                .get("reasoning_content")
                .or_else(|| msg.get("reasoning"))
                .and_then(Value::as_str)
                && !reasoning.is_empty()
            {
                blocks.push(ResponseBlock::Thinking {
                    text: reasoning.to_owned(),
                    signature: None,
                });
            }
            if let Some(content) = extract_openai_text(msg.get("content"))
                && !content.is_empty()
            {
                blocks.push(ResponseBlock::Text(content));
            }
            if let Some(tool_calls) = msg.get("tool_calls").and_then(Value::as_array) {
                for tc in tool_calls {
                    saw_tool = true;
                    let cid = tc
                        .get("id")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| next_synthetic_id("call"));
                    let func = tc.get("function").and_then(Value::as_object);
                    let name = func
                        .and_then(|f| f.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let args = func
                        .and_then(|f| f.get("arguments"))
                        .and_then(Value::as_str)
                        .unwrap_or("{}")
                        .to_owned();
                    let thought_signature = extract_openai_thought_signature(tc);
                    blocks.push(ResponseBlock::ToolCall {
                        id: cid,
                        name,
                        arguments_json: args,
                        thought_signature,
                    });
                }
            }
        }
        stop_reason = parse_openai_finish_reason(
            choice.get("finish_reason").and_then(Value::as_str),
            saw_tool,
        );
    }

    let usage = parse_openai_usage(obj.get("usage"));

    Ok(CanonicalResponse {
        id,
        model,
        blocks,
        stop_reason,
        usage,
    })
}

pub fn serialize_non_stream_response(resp: &CanonicalResponse) -> Value {
    let mut texts = Vec::new();
    let mut thinking = Vec::new();
    let mut tool_calls = Vec::new();
    for block in &resp.blocks {
        match block {
            ResponseBlock::Text(t) => texts.push(t.as_str()),
            ResponseBlock::Thinking { text, .. } => thinking.push(text.as_str()),
            ResponseBlock::ToolCall {
                id,
                name,
                arguments_json,
                thought_signature,
            } => {
                let mut tc = json!({
                    "id": id,
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": arguments_json,
                    }
                });
                if let Some(sig) = thought_signature.as_deref().filter(|s| !s.is_empty())
                    && let Some(obj) = tc.as_object_mut()
                {
                    obj.insert(
                        "extra_content".to_owned(),
                        json!({ "google": { "thought_signature": sig } }),
                    );
                }
                tool_calls.push(tc);
            }
        }
    }

    let mut message = Map::new();
    message.insert("role".to_owned(), Value::String("assistant".to_owned()));
    if !texts.is_empty() {
        message.insert("content".to_owned(), Value::String(texts.join("")));
    } else if !tool_calls.is_empty() {
        message.insert("content".to_owned(), Value::Null);
    } else {
        message.insert("content".to_owned(), Value::String(String::new()));
    }
    if !thinking.is_empty() {
        message.insert(
            "reasoning_content".to_owned(),
            Value::String(thinking.join("")),
        );
    }
    if !tool_calls.is_empty() {
        message.insert("tool_calls".to_owned(), Value::Array(tool_calls));
    }

    let saw_tool = resp
        .blocks
        .iter()
        .any(|b| matches!(b, ResponseBlock::ToolCall { .. }));
    let finish_reason = map_stop_reason_to_openai(resp.stop_reason, saw_tool);
    let id = if resp.id.is_empty() {
        next_synthetic_id("chatcmpl")
    } else {
        resp.id.clone()
    };

    json!({
        "id": id,
        "object": "chat.completion",
        "created": now_unix_secs(),
        "model": resp.model,
        "choices": [{
            "index": 0,
            "message": message,
            "finish_reason": finish_reason,
        }],
        "usage": {
            "prompt_tokens": resp.usage.input_tokens,
            "completion_tokens": resp.usage.output_tokens,
            "total_tokens": resp.usage.total(),
        }
    })
}

fn parse_openai_usage(val: Option<&Value>) -> CanonicalUsage {
    let Some(u) = val.and_then(Value::as_object) else {
        return CanonicalUsage::default();
    };
    let input = u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0);
    let output = u
        .get("completion_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let total = u.get("total_tokens").and_then(Value::as_u64);
    let cached = u
        .get("prompt_tokens_details")
        .and_then(|d| d.get("cached_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let reasoning = u
        .get("completion_tokens_details")
        .and_then(|d| d.get("reasoning_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    CanonicalUsage {
        input_tokens: input,
        output_tokens: output,
        cached_tokens: cached,
        reasoning_tokens: reasoning,
        total_tokens: total,
    }
}

fn parse_openai_finish_reason(raw: Option<&str>, saw_tool: bool) -> StopReason {
    match raw {
        Some("tool_calls") | Some("function_call") => StopReason::ToolUse,
        Some("length") => StopReason::MaxTokens,
        Some("content_filter") => StopReason::ContentFilter,
        Some("stop") if saw_tool => StopReason::ToolUse,
        _ if saw_tool => StopReason::ToolUse,
        _ => StopReason::EndTurn,
    }
}

fn map_stop_reason_to_openai(reason: StopReason, saw_tool: bool) -> &'static str {
    if saw_tool && matches!(reason, StopReason::EndTurn | StopReason::ToolUse) {
        return "tool_calls";
    }
    match reason {
        StopReason::EndTurn | StopReason::StopSequence => "stop",
        StopReason::ToolUse => "tool_calls",
        StopReason::MaxTokens => "length",
        StopReason::ContentFilter => "content_filter",
    }
}

#[derive(Default)]
pub struct OpenAIStreamParser {
    started: bool,
    finished: bool,
    saw_tool: bool,
    // Maps upstream tool `index` -> (internal_tool_idx, call_id).
    open_tools: HashMap<usize, (usize, String)>,
    next_tool_index: usize,
    usage: CanonicalUsage,
    stop_reason: Option<StopReason>,
}

impl OpenAIStreamParser {
    pub fn new() -> Self {
        Self {
            started: false,
            finished: false,
            saw_tool: false,
            open_tools: HashMap::new(),
            next_tool_index: 0,
            usage: CanonicalUsage::default(),
            stop_reason: None,
        }
    }

    pub fn parse_frame(&mut self, payload: &Value) -> Vec<StreamEvent> {
        let mut events = Vec::new();
        let Some(obj) = payload.as_object() else {
            return events;
        };

        let looks_like_chunk = obj.get("choices").and_then(Value::as_array).is_some()
            || obj.get("usage").is_some_and(Value::is_object)
            || obj.get("object").and_then(Value::as_str) == Some("chat.completion.chunk");
        if !looks_like_chunk {
            return events;
        }

        if !self.started {
            self.started = true;
            let id = obj.get("id").and_then(Value::as_str).map(str::to_owned);
            let model = obj.get("model").and_then(Value::as_str).map(str::to_owned);
            events.push(StreamEvent::Start {
                id,
                model,
                usage: None,
            });
        }

        if let Some(u) = obj.get("usage")
            && !u.is_null()
        {
            let parsed = parse_openai_usage(Some(u));
            self.usage.merge_from(&parsed);
            events.push(StreamEvent::Usage(self.usage.clone()));
        }

        if let Some(choice) = obj
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
        {
            if let Some(delta) = choice.get("delta").and_then(Value::as_object) {
                if let Some(reasoning) = delta
                    .get("reasoning_content")
                    .or_else(|| delta.get("reasoning"))
                    .and_then(Value::as_str)
                    && !reasoning.is_empty()
                {
                    events.push(StreamEvent::ThinkingDelta(reasoning.to_owned()));
                }
                if let Some(content) = delta.get("content").and_then(Value::as_str)
                    && !content.is_empty()
                {
                    events.push(StreamEvent::TextDelta(content.to_owned()));
                }
                if let Some(tool_calls) = delta.get("tool_calls").and_then(Value::as_array) {
                    for tc in tool_calls {
                        let upstream_idx =
                            tc.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                        let func = tc.get("function").and_then(Value::as_object);
                        let name_opt = func
                            .and_then(|f| f.get("name"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty());
                        let id_opt = tc
                            .get("id")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty());

                        // Some OpenAI-compatible gateways reuse index=0 with a new call id for
                        // subsequent parallel tool calls; rotate cleanly when that happens.
                        let needs_new = match self.open_tools.get(&upstream_idx) {
                            None => true,
                            Some((_, existing_id)) => {
                                id_opt.is_some_and(|new_id| new_id != existing_id)
                            }
                        };

                        let tool_idx = if needs_new {
                            if let Some((prev_tidx, _)) = self.open_tools.remove(&upstream_idx) {
                                events.push(StreamEvent::ToolCallEnd { index: prev_tidx });
                            }
                            let tidx = self.next_tool_index;
                            self.next_tool_index += 1;
                            let id = id_opt
                                .map(str::to_owned)
                                .unwrap_or_else(|| next_synthetic_id("call"));
                            let name = name_opt.unwrap_or("").to_owned();
                            let thought_signature = extract_openai_thought_signature(tc);
                            self.open_tools.insert(upstream_idx, (tidx, id.clone()));
                            self.saw_tool = true;
                            events.push(StreamEvent::ToolCallStart {
                                index: tidx,
                                id,
                                name,
                                thought_signature,
                            });
                            tidx
                        } else {
                            self.open_tools[&upstream_idx].0
                        };

                        if let Some(args) = func
                            .and_then(|f| f.get("arguments"))
                            .and_then(Value::as_str)
                            && !args.is_empty()
                        {
                            events.push(StreamEvent::ToolCallArgsDelta {
                                index: tool_idx,
                                delta: args.to_owned(),
                            });
                        }
                    }
                }
            }

            if let Some(fr) = choice.get("finish_reason").and_then(Value::as_str)
                && !fr.is_empty()
            {
                self.stop_reason = Some(parse_openai_finish_reason(Some(fr), self.saw_tool));
            }
        }

        events
    }

    pub fn finish(&mut self) -> Vec<StreamEvent> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;
        let mut events = Vec::new();
        let mut open: Vec<usize> = self.open_tools.values().map(|(tidx, _)| *tidx).collect();
        open.sort_unstable();
        self.open_tools.clear();
        for tidx in open {
            events.push(StreamEvent::ToolCallEnd { index: tidx });
        }
        if self.started {
            events.push(StreamEvent::Finish {
                reason: self.stop_reason.or(Some(if self.saw_tool {
                    StopReason::ToolUse
                } else {
                    StopReason::EndTurn
                })),
                usage: Some(self.usage.clone()),
            });
        }
        events
    }
}

struct OpenAIToolState {
    name: String,
    args_buf: String,
    emitted_args: bool,
    closed: bool,
}

pub struct OpenAIStreamEmitter {
    ctx: RequestContext,
    id: String,
    model: String,
    created: u64,
    sent_role: bool,
    finished: bool,
    saw_tool: bool,
    tools: HashMap<usize, OpenAIToolState>,
    tool_order: Vec<usize>,
    usage: CanonicalUsage,
    stop_reason: StopReason,
}

impl OpenAIStreamEmitter {
    pub fn new(ctx: RequestContext) -> Self {
        let model = ctx.model.clone();
        Self {
            ctx,
            id: next_synthetic_id("chatcmpl"),
            model,
            created: now_unix_secs(),
            sent_role: false,
            finished: false,
            saw_tool: false,
            tools: HashMap::new(),
            tool_order: Vec::new(),
            usage: CanonicalUsage::default(),
            stop_reason: StopReason::EndTurn,
        }
    }

    fn model_name(&self) -> &str {
        if self.model.is_empty() {
            &self.ctx.model
        } else {
            &self.model
        }
    }

    fn make_chunk(&self, delta: Value, finish_reason: Value, usage: Option<Value>) -> Vec<u8> {
        let mut obj = Map::new();
        obj.insert("id".to_owned(), Value::String(self.id.clone()));
        obj.insert(
            "object".to_owned(),
            Value::String("chat.completion.chunk".to_owned()),
        );
        obj.insert("created".to_owned(), json!(self.created));
        obj.insert(
            "model".to_owned(),
            Value::String(self.model_name().to_owned()),
        );
        obj.insert(
            "choices".to_owned(),
            json!([{
                "index": 0,
                "delta": delta,
                "finish_reason": finish_reason,
            }]),
        );
        if let Some(u) = usage {
            obj.insert("usage".to_owned(), u);
        }
        format_sse_data(&Value::Object(obj))
    }

    fn close_tool(&mut self, index: usize, out: &mut Vec<Vec<u8>>) -> Result<(), String> {
        let emit_empty_obj = {
            let Some(state) = self.tools.get_mut(&index) else {
                return Ok(());
            };
            if state.closed {
                return Ok(());
            }
            state.closed = true;
            let _ = parse_tool_arguments_object(&state.args_buf, &state.name)?;
            !state.emitted_args
        };
        if emit_empty_obj {
            let d = json!({
                "tool_calls": [{
                    "index": index,
                    "function": {
                        "arguments": "{}",
                    }
                }]
            });
            out.push(self.make_chunk(d, Value::Null, None));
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
                    self.id = id;
                }
                if let Some(model) = model
                    && !model.is_empty()
                {
                    self.model = model;
                }
                if let Some(u) = usage {
                    self.usage.merge_from(&u);
                }
            }
            StreamEvent::TextDelta(text) => {
                if text.is_empty() {
                    return Ok(out);
                }
                let mut delta = Map::new();
                if !self.sent_role {
                    self.sent_role = true;
                    delta.insert("role".to_owned(), Value::String("assistant".to_owned()));
                }
                delta.insert("content".to_owned(), Value::String(text));
                out.push(self.make_chunk(Value::Object(delta), Value::Null, None));
            }
            StreamEvent::ThinkingDelta(text) => {
                if text.is_empty() {
                    return Ok(out);
                }
                let mut delta = Map::new();
                if !self.sent_role {
                    self.sent_role = true;
                    delta.insert("role".to_owned(), Value::String("assistant".to_owned()));
                }
                delta.insert("reasoning_content".to_owned(), Value::String(text));
                out.push(self.make_chunk(Value::Object(delta), Value::Null, None));
            }
            StreamEvent::ThinkingSignature(_) => {}
            StreamEvent::ToolCallStart {
                index,
                id,
                name,
                thought_signature,
            } => {
                self.saw_tool = true;
                if !self.tools.contains_key(&index) {
                    self.tool_order.push(index);
                }
                self.tools.insert(
                    index,
                    OpenAIToolState {
                        name: name.clone(),
                        args_buf: String::new(),
                        emitted_args: false,
                        closed: false,
                    },
                );
                let mut delta = Map::new();
                if !self.sent_role {
                    self.sent_role = true;
                    delta.insert("role".to_owned(), Value::String("assistant".to_owned()));
                }
                let mut tc = json!({
                    "index": index,
                    "id": id,
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": "",
                    }
                });
                if let Some(sig) = thought_signature.as_deref().filter(|s| !s.is_empty())
                    && let Some(obj) = tc.as_object_mut()
                {
                    obj.insert(
                        "extra_content".to_owned(),
                        json!({ "google": { "thought_signature": sig } }),
                    );
                }
                delta.insert("tool_calls".to_owned(), Value::Array(vec![tc]));
                out.push(self.make_chunk(Value::Object(delta), Value::Null, None));
            }
            StreamEvent::ToolCallArgsDelta { index, delta } => {
                if delta.is_empty() {
                    return Ok(out);
                }
                if let Some(state) = self.tools.get_mut(&index) {
                    state.args_buf.push_str(&delta);
                    state.emitted_args = true;
                }
                let d = json!({
                    "tool_calls": [{
                        "index": index,
                        "function": {
                            "arguments": delta,
                        }
                    }]
                });
                out.push(self.make_chunk(d, Value::Null, None));
            }
            StreamEvent::ToolCallEnd { index } => {
                self.close_tool(index, &mut out)?;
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
        if self.finished || !self.sent_role {
            return Ok(Vec::new());
        }
        self.finalize()
    }

    fn finalize(&mut self) -> Result<Vec<Vec<u8>>, String> {
        self.finished = true;
        let mut out = Vec::new();
        let order = self.tool_order.clone();
        for tidx in order {
            self.close_tool(tidx, &mut out)?;
        }
        let finish_reason = map_stop_reason_to_openai(self.stop_reason, self.saw_tool);
        let usage = json!({
            "prompt_tokens": self.usage.input_tokens,
            "completion_tokens": self.usage.output_tokens,
            "total_tokens": self.usage.total(),
        });
        out.push(self.make_chunk(
            json!({}),
            Value::String(finish_reason.to_owned()),
            Some(usage),
        ));
        out.push(b"data: [DONE]\n\n".to_vec());
        Ok(out)
    }
}
