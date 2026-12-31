use std::collections::HashMap;

use serde_json::{Map, Value, json};

use super::{
    CanonicalMessage, CanonicalRequest, CanonicalResponse, CanonicalTool, CanonicalUsage,
    ContentBlock, ImageData, RequestContext, ResponseBlock, Role, StopReason, StreamEvent,
    ToolChoice, ToolResultPart, format_sse_named_event, next_synthetic_id, openai::parse_data_url,
    parse_tool_arguments_object, tool_result_parts_to_string, unwrap_custom_tool_input,
    unwrap_custom_tool_input_checked,
};

pub fn parse_request(
    val: &Value,
    fallback_model: &str,
    stream: bool,
) -> Result<CanonicalRequest, String> {
    let obj = val
        .as_object()
        .ok_or_else(|| "OpenAI Responses request body must be a JSON object".to_owned())?;

    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_model)
        .to_owned();

    let mut system_parts = Vec::new();
    if let Some(inst) = obj.get("instructions").and_then(Value::as_str)
        && !inst.is_empty()
    {
        system_parts.push(inst.to_owned());
    }

    let mut tool_names_by_id: HashMap<String, String> = HashMap::new();
    let mut messages = Vec::new();

    match obj.get("input") {
        Some(Value::String(s)) if !s.is_empty() => {
            messages.push(CanonicalMessage {
                role: Role::User,
                blocks: vec![ContentBlock::Text(s.clone())],
            });
        }
        Some(Value::Array(items)) => {
            for item in items {
                let item_type = item
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("message");
                match item_type {
                    "message" => {
                        let role_str = item.get("role").and_then(Value::as_str).unwrap_or("user");
                        match role_str {
                            "system" | "developer" => {
                                if let Some(text) = extract_responses_text(item.get("content"))
                                    && !text.is_empty()
                                {
                                    system_parts.push(text);
                                }
                            }
                            "assistant" => {
                                let mut blocks = Vec::new();
                                push_responses_content_blocks(item.get("content"), &mut blocks);
                                if !blocks.is_empty() {
                                    messages.push(CanonicalMessage {
                                        role: Role::Assistant,
                                        blocks,
                                    });
                                }
                            }
                            _ => {
                                let mut blocks = Vec::new();
                                push_responses_content_blocks(item.get("content"), &mut blocks);
                                if !blocks.is_empty() {
                                    messages.push(CanonicalMessage {
                                        role: Role::User,
                                        blocks,
                                    });
                                }
                            }
                        }
                    }
                    "function_call" => {
                        let call_id = item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .unwrap_or_else(|| next_synthetic_id("call"));
                        let name = item
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let arguments = match item.get("arguments") {
                            Some(Value::String(s)) => {
                                serde_json::from_str::<Value>(s).unwrap_or_else(|_| json!({}))
                            }
                            Some(v) if v.is_object() => v.clone(),
                            _ => json!({}),
                        };
                        if !name.is_empty() {
                            tool_names_by_id.insert(call_id.clone(), name.clone());
                        }
                        push_assistant_block(
                            &mut messages,
                            ContentBlock::ToolCall {
                                id: call_id,
                                name,
                                arguments,
                                is_custom: false,
                                raw_input: None,
                                thought_signature: None,
                            },
                        );
                    }
                    "custom_tool_call" => {
                        let call_id = item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .unwrap_or_else(|| next_synthetic_id("call"));
                        let name = item
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let raw_input = item
                            .get("input")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        if !name.is_empty() {
                            tool_names_by_id.insert(call_id.clone(), name.clone());
                        }
                        push_assistant_block(
                            &mut messages,
                            ContentBlock::ToolCall {
                                id: call_id,
                                name,
                                arguments: json!({ "input": raw_input }),
                                is_custom: true,
                                raw_input: Some(raw_input),
                                thought_signature: None,
                            },
                        );
                    }
                    "function_call_output" | "custom_tool_call_output" => {
                        let is_custom = item_type == "custom_tool_call_output";
                        let call_id = item
                            .get("call_id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let name = tool_names_by_id.get(&call_id).cloned();
                        let content = extract_responses_tool_result_parts(item.get("output"));
                        messages.push(CanonicalMessage {
                            role: Role::Tool,
                            blocks: vec![ContentBlock::ToolResult {
                                tool_call_id: call_id,
                                name,
                                content,
                                is_error: false,
                                is_custom,
                            }],
                        });
                    }
                    "reasoning" => {
                        let mut texts = Vec::new();
                        if let Some(summary) = item.get("summary").and_then(Value::as_array) {
                            for s in summary {
                                if let Some(t) = s.get("text").and_then(Value::as_str) {
                                    texts.push(t);
                                }
                            }
                        }
                        let signature = item
                            .get("encrypted_content")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned);
                        if !texts.is_empty() || signature.is_some() {
                            push_assistant_block(
                                &mut messages,
                                ContentBlock::Thinking {
                                    text: texts.join("\n"),
                                    signature,
                                },
                            );
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }

    let mut tools = Vec::new();
    if let Some(raw_tools) = obj.get("tools").and_then(Value::as_array) {
        for tool in raw_tools {
            let ttype = tool
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("function");
            match ttype {
                "custom" => {
                    if let Some(name) = tool.get("name").and_then(Value::as_str)
                        && !name.is_empty()
                    {
                        tools.push(CanonicalTool::Custom {
                            name: name.to_owned(),
                            description: tool
                                .get("description")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            format: tool.get("format").cloned(),
                        });
                    }
                }
                "function" => {
                    let func_obj = tool.get("function").and_then(Value::as_object);
                    let name = tool
                        .get("name")
                        .and_then(Value::as_str)
                        .or_else(|| func_obj.and_then(|f| f.get("name")).and_then(Value::as_str));
                    if let Some(name) = name
                        && !name.is_empty()
                    {
                        let description = tool
                            .get("description")
                            .and_then(Value::as_str)
                            .or_else(|| {
                                func_obj
                                    .and_then(|f| f.get("description"))
                                    .and_then(Value::as_str)
                            })
                            .map(str::to_owned);
                        let parameters = tool
                            .get("parameters")
                            .or_else(|| func_obj.and_then(|f| f.get("parameters")))
                            .cloned()
                            .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
                        tools.push(CanonicalTool::Function {
                            name: name.to_owned(),
                            description,
                            parameters,
                        });
                    }
                }
                _ => {}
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
            .get("name")
            .and_then(Value::as_str)
            .map(|n| ToolChoice::Named(n.to_owned())),
        _ => None,
    };

    let reasoning_effort = obj
        .get("reasoning")
        .and_then(|r| r.get("effort"))
        .and_then(Value::as_str)
        .map(str::to_owned);

    Ok(CanonicalRequest {
        model,
        stream,
        system_parts,
        messages,
        tools,
        tool_choice,
        max_tokens: obj.get("max_output_tokens").and_then(Value::as_u64),
        temperature: obj.get("temperature").and_then(Value::as_f64),
        top_p: obj.get("top_p").and_then(Value::as_f64),
        top_k: None,
        stop_sequences: Vec::new(),
        reasoning_effort,
        thinking_budget: None,
        parallel_tool_calls: obj.get("parallel_tool_calls").and_then(Value::as_bool),
        response_format: obj.get("text").and_then(|t| t.get("format")).cloned(),
    })
}

fn push_assistant_block(messages: &mut Vec<CanonicalMessage>, block: ContentBlock) {
    if let Some(last) = messages.last_mut()
        && last.role == Role::Assistant
    {
        last.blocks.push(block);
        return;
    }
    messages.push(CanonicalMessage {
        role: Role::Assistant,
        blocks: vec![block],
    });
}

fn extract_responses_text(content: Option<&Value>) -> Option<String> {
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

fn extract_responses_image_url(part: &Value) -> Option<(String, ImageData)> {
    let url_opt = part.get("image_url").and_then(|iu| {
        iu.as_str()
            .or_else(|| iu.get("url").and_then(Value::as_str))
    });
    if let Some(url) = url_opt {
        if let Some((media_type, b64)) = parse_data_url(url) {
            return Some((media_type, ImageData::Base64(b64)));
        }
        return Some(("image/png".to_owned(), ImageData::Url(url.to_owned())));
    }
    if let Some(src) = part.get("source").and_then(Value::as_object) {
        let media_type = src
            .get("media_type")
            .and_then(Value::as_str)
            .unwrap_or("image/png")
            .to_owned();
        let stype = src.get("type").and_then(Value::as_str).unwrap_or("");
        if stype == "base64"
            && let Some(data) = src.get("data").and_then(Value::as_str)
        {
            return Some((media_type, ImageData::Base64(data.to_owned())));
        }
        if stype == "url"
            && let Some(url) = src.get("url").and_then(Value::as_str)
        {
            return Some((media_type, ImageData::Url(url.to_owned())));
        }
    }
    None
}

fn extract_responses_tool_result_parts(output: Option<&Value>) -> Vec<ToolResultPart> {
    let mut parts = Vec::new();
    match output {
        Some(Value::String(s)) => {
            parts.push(ToolResultPart::Text(s.clone()));
        }
        Some(Value::Array(arr)) => {
            for item in arr {
                let ptype = item.get("type").and_then(Value::as_str).unwrap_or("");
                match ptype {
                    "input_text" | "output_text" | "text" => {
                        if let Some(t) = item.get("text").and_then(Value::as_str) {
                            parts.push(ToolResultPart::Text(t.to_owned()));
                        }
                    }
                    "input_image" | "image_url" | "image" => {
                        if let Some((media_type, data)) = extract_responses_image_url(item) {
                            parts.push(ToolResultPart::Image { media_type, data });
                        }
                    }
                    _ => {
                        if let Some(t) = item.get("text").and_then(Value::as_str) {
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

fn push_responses_content_blocks(content: Option<&Value>, out: &mut Vec<ContentBlock>) {
    match content {
        Some(Value::String(s)) if !s.is_empty() => {
            out.push(ContentBlock::Text(s.clone()));
        }
        Some(Value::Array(arr)) => {
            for part in arr {
                let ptype = part.get("type").and_then(Value::as_str).unwrap_or("");
                match ptype {
                    "input_text" | "output_text" | "text" => {
                        if let Some(t) = part.get("text").and_then(Value::as_str) {
                            out.push(ContentBlock::Text(t.to_owned()));
                        }
                    }
                    "input_image" | "image_url" => {
                        if let Some((media_type, data)) = extract_responses_image_url(part) {
                            out.push(ContentBlock::Image { media_type, data });
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

pub fn serialize_request(req: &CanonicalRequest) -> Value {
    let mut out = Map::new();
    out.insert("model".to_owned(), Value::String(req.model.clone()));
    out.insert("stream".to_owned(), Value::Bool(req.stream));

    if !req.system_parts.is_empty() {
        out.insert(
            "instructions".to_owned(),
            Value::String(req.system_parts.join("\n\n")),
        );
    }

    let mut input_items = Vec::new();
    for msg in &req.messages {
        match msg.role {
            Role::Assistant => {
                let mut text_parts = Vec::new();
                for block in &msg.blocks {
                    match block {
                        ContentBlock::Text(t) => {
                            text_parts.push(json!({ "type": "output_text", "text": t }));
                        }
                        ContentBlock::Thinking { text, signature } => {
                            if let Some(sig) = signature.as_deref().filter(|s| !s.is_empty()) {
                                if !text_parts.is_empty() {
                                    input_items.push(json!({
                                        "type": "message",
                                        "role": "assistant",
                                        "content": std::mem::take(&mut text_parts),
                                    }));
                                }
                                let summary = if text.is_empty() {
                                    Value::Array(Vec::new())
                                } else {
                                    json!([{ "type": "summary_text", "text": text }])
                                };
                                input_items.push(json!({
                                    "type": "reasoning",
                                    "summary": summary,
                                    "encrypted_content": sig,
                                }));
                            }
                        }
                        ContentBlock::ToolCall {
                            id,
                            name,
                            arguments,
                            is_custom,
                            raw_input,
                            thought_signature,
                        } => {
                            if !text_parts.is_empty() {
                                input_items.push(json!({
                                    "type": "message",
                                    "role": "assistant",
                                    "content": std::mem::take(&mut text_parts),
                                }));
                            }
                            if let Some(sig) =
                                thought_signature.as_deref().filter(|s| !s.is_empty())
                            {
                                let already_attached = input_items.last_mut().is_some_and(|prev| {
                                    if prev.get("type").and_then(Value::as_str) == Some("reasoning")
                                        && let Some(prev_obj) = prev.as_object_mut()
                                    {
                                        match prev_obj
                                            .get("encrypted_content")
                                            .and_then(Value::as_str)
                                        {
                                            None => {
                                                prev_obj.insert(
                                                    "encrypted_content".to_owned(),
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
                                if !already_attached {
                                    input_items.push(json!({
                                        "type": "reasoning",
                                        "summary": [],
                                        "encrypted_content": sig,
                                    }));
                                }
                            }
                            if *is_custom {
                                let raw = raw_input.clone().unwrap_or_else(|| {
                                    arguments
                                        .get("input")
                                        .and_then(Value::as_str)
                                        .map(str::to_owned)
                                        .unwrap_or_else(|| arguments.to_string())
                                });
                                input_items.push(json!({
                                    "type": "custom_tool_call",
                                    "call_id": id,
                                    "name": name,
                                    "input": raw,
                                }));
                            } else {
                                let args_str = serde_json::to_string(arguments)
                                    .unwrap_or_else(|_| "{}".to_owned());
                                input_items.push(json!({
                                    "type": "function_call",
                                    "call_id": id,
                                    "name": name,
                                    "arguments": args_str,
                                }));
                            }
                        }
                        _ => {}
                    }
                }
                if !text_parts.is_empty() {
                    input_items.push(json!({
                        "type": "message",
                        "role": "assistant",
                        "content": text_parts,
                    }));
                }
            }
            Role::User | Role::Tool => {
                let mut user_parts = Vec::new();
                for block in &msg.blocks {
                    match block {
                        ContentBlock::Text(t) => {
                            user_parts.push(json!({ "type": "input_text", "text": t }));
                        }
                        ContentBlock::Image { media_type, data } => {
                            let url = match data {
                                ImageData::Base64(b64) => format!("data:{media_type};base64,{b64}"),
                                ImageData::Url(u) => u.clone(),
                            };
                            user_parts.push(json!({
                                "type": "input_image",
                                "image_url": url,
                            }));
                        }
                        ContentBlock::ToolResult {
                            tool_call_id,
                            content,
                            is_custom,
                            ..
                        } => {
                            if !user_parts.is_empty() {
                                input_items.push(json!({
                                    "type": "message",
                                    "role": "user",
                                    "content": std::mem::take(&mut user_parts),
                                }));
                            }
                            let item_type = if *is_custom {
                                "custom_tool_call_output"
                            } else {
                                "function_call_output"
                            };
                            let has_image = content
                                .iter()
                                .any(|p| matches!(p, ToolResultPart::Image { .. }));
                            let output_val = if has_image {
                                let arr: Vec<Value> = content
                                    .iter()
                                    .filter_map(|p| match p {
                                        ToolResultPart::Text(t) if !t.is_empty() => {
                                            Some(json!({ "type": "input_text", "text": t }))
                                        }
                                        ToolResultPart::Text(_) => None,
                                        ToolResultPart::Image { media_type, data } => {
                                            let url = match data {
                                                ImageData::Base64(b64) => {
                                                    format!("data:{media_type};base64,{b64}")
                                                }
                                                ImageData::Url(u) => u.clone(),
                                            };
                                            Some(json!({
                                                "type": "input_image",
                                                "image_url": url,
                                            }))
                                        }
                                    })
                                    .collect();
                                Value::Array(arr)
                            } else {
                                Value::String(tool_result_parts_to_string(content))
                            };
                            input_items.push(json!({
                                "type": item_type,
                                "call_id": tool_call_id,
                                "output": output_val,
                            }));
                        }
                        _ => {}
                    }
                }
                if !user_parts.is_empty() {
                    input_items.push(json!({
                        "type": "message",
                        "role": "user",
                        "content": user_parts,
                    }));
                }
            }
        }
    }
    out.insert("input".to_owned(), Value::Array(input_items));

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
                    t.insert("type".to_owned(), Value::String("function".to_owned()));
                    t.insert("name".to_owned(), Value::String(name.clone()));
                    if let Some(desc) = description {
                        t.insert("description".to_owned(), Value::String(desc.clone()));
                    }
                    t.insert("parameters".to_owned(), parameters.clone());
                    tool_list.push(Value::Object(t));
                }
                CanonicalTool::Custom {
                    name,
                    description,
                    format,
                } => {
                    let mut t = Map::new();
                    t.insert("type".to_owned(), Value::String("custom".to_owned()));
                    t.insert("name".to_owned(), Value::String(name.clone()));
                    if let Some(desc) = description {
                        t.insert("description".to_owned(), Value::String(desc.clone()));
                    }
                    if let Some(fmt) = format {
                        t.insert("format".to_owned(), fmt.clone());
                    }
                    tool_list.push(Value::Object(t));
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
            ToolChoice::Named(name) => json!({ "type": "function", "name": name }),
        };
        out.insert("tool_choice".to_owned(), choice);
    }

    if let Some(max_tokens) = req.max_tokens {
        out.insert("max_output_tokens".to_owned(), json!(max_tokens));
    }
    if let Some(temp) = req.temperature {
        out.insert("temperature".to_owned(), json!(temp));
    }
    if let Some(tp) = req.top_p {
        out.insert("top_p".to_owned(), json!(tp));
    }
    if let Some(effort) = &req.reasoning_effort {
        out.insert("reasoning".to_owned(), json!({ "effort": effort }));
    }
    if let Some(parallel) = req.parallel_tool_calls {
        out.insert("parallel_tool_calls".to_owned(), Value::Bool(parallel));
    }

    Value::Object(out)
}

pub fn parse_non_stream_response(
    val: &Value,
    fallback_model: &str,
) -> Result<CanonicalResponse, String> {
    let root = val
        .as_object()
        .ok_or_else(|| "OpenAI Responses body must be a JSON object".to_owned())?;
    let resp_obj = if let Some(inner) = root.get("response").and_then(Value::as_object)
        && matches!(
            root.get("type").and_then(Value::as_str),
            Some("response.completed" | "response.incomplete" | "response.failed")
        ) {
        inner
    } else {
        root
    };

    if resp_obj.get("status").and_then(Value::as_str) == Some("failed")
        || root.get("type").and_then(Value::as_str) == Some("response.failed")
    {
        let msg = resp_obj
            .get("error")
            .and_then(|e| {
                e.get("message")
                    .and_then(Value::as_str)
                    .or_else(|| e.as_str())
            })
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Upstream response failed");
        return Err(msg.trim().to_owned());
    }

    let id = resp_obj
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| next_synthetic_id("resp"));
    let model = resp_obj
        .get("model")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_model)
        .to_owned();

    let mut blocks = Vec::new();
    let mut saw_tool = false;

    if let Some(output) = resp_obj.get("output").and_then(Value::as_array) {
        for item in output {
            match item.get("type").and_then(Value::as_str) {
                Some("message") => {
                    if let Some(content) = item.get("content").and_then(Value::as_array) {
                        for part in content {
                            match part.get("type").and_then(Value::as_str) {
                                Some("output_text" | "text") => {
                                    if let Some(t) = part.get("text").and_then(Value::as_str)
                                        && !t.is_empty()
                                    {
                                        blocks.push(ResponseBlock::Text(t.to_owned()));
                                    }
                                }
                                Some("refusal") => {
                                    if let Some(t) = part.get("refusal").and_then(Value::as_str)
                                        && !t.is_empty()
                                    {
                                        blocks.push(ResponseBlock::Text(t.to_owned()));
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
                Some("reasoning") => {
                    let texts: Vec<&str> = item
                        .get("summary")
                        .and_then(Value::as_array)
                        .map(|summary| {
                            summary
                                .iter()
                                .filter_map(|s| s.get("text").and_then(Value::as_str))
                                .collect()
                        })
                        .unwrap_or_default();
                    let signature = item
                        .get("encrypted_content")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    if !texts.is_empty() || signature.is_some() {
                        blocks.push(ResponseBlock::Thinking {
                            text: texts.join("\n"),
                            signature,
                        });
                    }
                }
                Some("function_call") => {
                    saw_tool = true;
                    let call_id = item
                        .get("call_id")
                        .or_else(|| item.get("id"))
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| next_synthetic_id("call"));
                    let name = item
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let args = item
                        .get("arguments")
                        .and_then(Value::as_str)
                        .unwrap_or("{}")
                        .to_owned();
                    blocks.push(ResponseBlock::ToolCall {
                        id: call_id,
                        name,
                        arguments_json: args,
                        thought_signature: None,
                    });
                }
                Some("custom_tool_call") => {
                    saw_tool = true;
                    let call_id = item
                        .get("call_id")
                        .or_else(|| item.get("id"))
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| next_synthetic_id("call"));
                    let name = item
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let raw_input = item.get("input").and_then(Value::as_str).unwrap_or("");
                    let args = serde_json::to_string(&json!({ "input": raw_input }))
                        .unwrap_or_else(|_| "{}".to_owned());
                    blocks.push(ResponseBlock::ToolCall {
                        id: call_id,
                        name,
                        arguments_json: args,
                        thought_signature: None,
                    });
                }
                _ => {}
            }
        }
    }

    let stop_reason = match resp_obj.get("status").and_then(Value::as_str) {
        Some("incomplete") => StopReason::MaxTokens,
        _ if saw_tool => StopReason::ToolUse,
        _ => StopReason::EndTurn,
    };

    let usage = parse_responses_usage(resp_obj.get("usage"));

    Ok(CanonicalResponse {
        id,
        model,
        blocks,
        stop_reason,
        usage,
    })
}

pub fn serialize_non_stream_response(resp: &CanonicalResponse, ctx: &RequestContext) -> Value {
    let mut output = Vec::new();
    let mut text_content = Vec::new();

    for block in &resp.blocks {
        match block {
            ResponseBlock::Text(t) => {
                text_content.push(json!({
                    "type": "output_text",
                    "text": t,
                    "annotations": [],
                }));
            }
            ResponseBlock::Thinking { text, signature } => {
                let mut item = Map::new();
                item.insert("id".to_owned(), Value::String(next_synthetic_id("rs")));
                item.insert("type".to_owned(), Value::String("reasoning".to_owned()));
                item.insert("status".to_owned(), Value::String("completed".to_owned()));
                let summary = if text.is_empty() {
                    Value::Array(Vec::new())
                } else {
                    json!([{ "type": "summary_text", "text": text }])
                };
                item.insert("summary".to_owned(), summary);
                if let Some(sig) = signature.as_deref().filter(|s| !s.is_empty()) {
                    item.insert(
                        "encrypted_content".to_owned(),
                        Value::String(sig.to_owned()),
                    );
                }
                output.push(Value::Object(item));
            }
            ResponseBlock::ToolCall {
                id,
                name,
                arguments_json,
                thought_signature,
            } => {
                if !text_content.is_empty() {
                    output.push(json!({
                        "id": next_synthetic_id("msg"),
                        "type": "message",
                        "status": "completed",
                        "role": "assistant",
                        "content": std::mem::take(&mut text_content),
                    }));
                }
                if let Some(sig) = thought_signature.as_deref().filter(|s| !s.is_empty()) {
                    let attached_to_prev = output.last_mut().is_some_and(|prev| {
                        if prev.get("type").and_then(Value::as_str) == Some("reasoning")
                            && let Some(prev_obj) = prev.as_object_mut()
                        {
                            match prev_obj.get("encrypted_content").and_then(Value::as_str) {
                                None => {
                                    prev_obj.insert(
                                        "encrypted_content".to_owned(),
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
                        output.push(json!({
                            "id": next_synthetic_id("rs"),
                            "type": "reasoning",
                            "status": "completed",
                            "summary": [],
                            "encrypted_content": sig,
                        }));
                    }
                }
                if ctx.custom_tool_names.contains(name) {
                    output.push(json!({
                        "id": next_synthetic_id("ctc"),
                        "type": "custom_tool_call",
                        "status": "completed",
                        "call_id": id,
                        "name": name,
                        "input": unwrap_custom_tool_input(arguments_json),
                    }));
                } else {
                    output.push(json!({
                        "id": next_synthetic_id("fc"),
                        "type": "function_call",
                        "status": "completed",
                        "call_id": id,
                        "name": name,
                        "arguments": arguments_json,
                    }));
                }
            }
        }
    }
    if !text_content.is_empty() {
        output.push(json!({
            "id": next_synthetic_id("msg"),
            "type": "message",
            "status": "completed",
            "role": "assistant",
            "content": text_content,
        }));
    }

    let status = if resp.stop_reason == StopReason::MaxTokens {
        "incomplete"
    } else {
        "completed"
    };
    let id = if resp.id.is_empty() {
        next_synthetic_id("resp")
    } else {
        resp.id.clone()
    };

    json!({
        "id": id,
        "object": "response",
        "status": status,
        "model": resp.model,
        "output": output,
        "usage": format_responses_usage(&resp.usage),
    })
}

fn parse_responses_usage(val: Option<&Value>) -> CanonicalUsage {
    let Some(u) = val.and_then(Value::as_object) else {
        return CanonicalUsage::default();
    };
    let input = u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
    let output = u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
    let total = u.get("total_tokens").and_then(Value::as_u64);
    let cached = u
        .get("input_tokens_details")
        .and_then(|d| d.get("cached_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let reasoning = u
        .get("output_tokens_details")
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

fn format_responses_usage(usage: &CanonicalUsage) -> Value {
    json!({
        "input_tokens": usage.input_tokens,
        "output_tokens": usage.output_tokens,
        "total_tokens": usage.total(),
        "input_tokens_details": {
            "cached_tokens": usage.cached_tokens,
        },
        "output_tokens_details": {
            "reasoning_tokens": usage.reasoning_tokens,
        },
    })
}

struct OpenResponsesTool {
    tool_idx: usize,
    is_custom: bool,
    emitted_args: bool,
    custom_input_buf: String,
}

#[derive(Default)]
pub struct ResponsesStreamParser {
    started: bool,
    finished: bool,
    saw_tool: bool,
    saw_text_delta: bool,
    saw_content_or_tool: bool,
    tool_by_output_index: HashMap<usize, OpenResponsesTool>,
    next_tool_index: usize,
    usage: CanonicalUsage,
}

impl ResponsesStreamParser {
    pub fn new() -> Self {
        Self {
            started: false,
            finished: false,
            saw_tool: false,
            saw_text_delta: false,
            saw_content_or_tool: false,
            tool_by_output_index: HashMap::new(),
            next_tool_index: 0,
            usage: CanonicalUsage::default(),
        }
    }

    fn drain_open_tools(&mut self, events: &mut Vec<StreamEvent>) {
        if self.tool_by_output_index.is_empty() {
            return;
        }
        let mut items: Vec<OpenResponsesTool> =
            self.tool_by_output_index.drain().map(|(_, v)| v).collect();
        items.sort_by_key(|t| t.tool_idx);
        for item in items {
            if !item.emitted_args && item.is_custom && !item.custom_input_buf.is_empty() {
                let wrapped = serde_json::to_string(&json!({ "input": item.custom_input_buf }))
                    .unwrap_or_else(|_| "{}".to_owned());
                events.push(StreamEvent::ToolCallArgsDelta {
                    index: item.tool_idx,
                    delta: wrapped,
                });
            }
            events.push(StreamEvent::ToolCallEnd {
                index: item.tool_idx,
            });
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
            "response.created" | "response.in_progress" if !self.started => {
                self.started = true;
                let resp = payload.get("response").and_then(Value::as_object);
                let id = resp
                    .and_then(|r| r.get("id"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let model = resp
                    .and_then(|r| r.get("model"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                events.push(StreamEvent::Start {
                    id,
                    model,
                    usage: None,
                });
            }
            "response.output_item.added" => {
                self.started = true;
                let out_idx = payload
                    .get("output_index")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as usize;
                if let Some(item) = payload.get("item").and_then(Value::as_object) {
                    let itype = item.get("type").and_then(Value::as_str).unwrap_or("");
                    if itype == "function_call" || itype == "custom_tool_call" {
                        let is_custom = itype == "custom_tool_call";
                        let tidx = self.next_tool_index;
                        self.next_tool_index += 1;
                        self.saw_tool = true;
                        self.saw_content_or_tool = true;
                        let call_id = item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .unwrap_or_else(|| next_synthetic_id("call"));
                        let name = item
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        self.tool_by_output_index.insert(
                            out_idx,
                            OpenResponsesTool {
                                tool_idx: tidx,
                                is_custom,
                                emitted_args: false,
                                custom_input_buf: String::new(),
                            },
                        );
                        events.push(StreamEvent::ToolCallStart {
                            index: tidx,
                            id: call_id,
                            name,
                            thought_signature: None,
                        });
                    }
                }
            }
            "response.output_text.delta" => {
                self.started = true;
                if let Some(delta) = payload.get("delta").and_then(Value::as_str)
                    && !delta.is_empty()
                {
                    self.saw_text_delta = true;
                    self.saw_content_or_tool = true;
                    events.push(StreamEvent::TextDelta(delta.to_owned()));
                }
            }
            "response.output_text.done" => {
                self.started = true;
                if !self.saw_text_delta
                    && let Some(text) = payload.get("text").and_then(Value::as_str)
                    && !text.is_empty()
                {
                    self.saw_content_or_tool = true;
                    events.push(StreamEvent::TextDelta(text.to_owned()));
                }
                self.saw_text_delta = false;
            }
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                self.started = true;
                if let Some(delta) = payload.get("delta").and_then(Value::as_str)
                    && !delta.is_empty()
                {
                    self.saw_content_or_tool = true;
                    events.push(StreamEvent::ThinkingDelta(delta.to_owned()));
                }
            }
            "response.function_call_arguments.delta" => {
                self.started = true;
                let out_idx = payload
                    .get("output_index")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as usize;
                if let Some(delta) = payload.get("delta").and_then(Value::as_str)
                    && !delta.is_empty()
                    && let Some(tool) = self.tool_by_output_index.get_mut(&out_idx)
                {
                    tool.emitted_args = true;
                    events.push(StreamEvent::ToolCallArgsDelta {
                        index: tool.tool_idx,
                        delta: delta.to_owned(),
                    });
                }
            }
            "response.function_call_arguments.done" => {
                self.started = true;
                let out_idx = payload
                    .get("output_index")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as usize;
                if let Some(tool) = self.tool_by_output_index.get_mut(&out_idx)
                    && !tool.emitted_args
                    && let Some(args) = payload.get("arguments").and_then(Value::as_str)
                    && !args.is_empty()
                {
                    tool.emitted_args = true;
                    events.push(StreamEvent::ToolCallArgsDelta {
                        index: tool.tool_idx,
                        delta: args.to_owned(),
                    });
                }
            }
            "response.custom_tool_call_input.delta" => {
                self.started = true;
                let out_idx = payload
                    .get("output_index")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as usize;
                if let Some(delta) = payload.get("delta").and_then(Value::as_str)
                    && !delta.is_empty()
                    && let Some(tool) = self.tool_by_output_index.get_mut(&out_idx)
                {
                    tool.custom_input_buf.push_str(delta);
                }
            }
            "response.custom_tool_call_input.done" => {
                self.started = true;
                let out_idx = payload
                    .get("output_index")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as usize;
                if let Some(tool) = self.tool_by_output_index.get_mut(&out_idx)
                    && !tool.emitted_args
                {
                    let raw = if !tool.custom_input_buf.is_empty() {
                        Some(tool.custom_input_buf.clone())
                    } else {
                        payload
                            .get("input")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    };
                    if let Some(raw_input) = raw {
                        tool.emitted_args = true;
                        let wrapped = serde_json::to_string(&json!({ "input": raw_input }))
                            .unwrap_or_else(|_| "{}".to_owned());
                        events.push(StreamEvent::ToolCallArgsDelta {
                            index: tool.tool_idx,
                            delta: wrapped,
                        });
                    }
                }
            }
            "response.output_item.done" => {
                self.started = true;
                let out_idx = payload
                    .get("output_index")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as usize;
                if let Some(tool) = self.tool_by_output_index.remove(&out_idx) {
                    if !tool.emitted_args {
                        if tool.is_custom {
                            let raw_opt = if !tool.custom_input_buf.is_empty() {
                                Some(tool.custom_input_buf)
                            } else {
                                payload
                                    .get("item")
                                    .and_then(|i| i.get("input"))
                                    .and_then(Value::as_str)
                                    .map(str::to_owned)
                            };
                            if let Some(raw_input) = raw_opt {
                                let wrapped = serde_json::to_string(&json!({ "input": raw_input }))
                                    .unwrap_or_else(|_| "{}".to_owned());
                                events.push(StreamEvent::ToolCallArgsDelta {
                                    index: tool.tool_idx,
                                    delta: wrapped,
                                });
                            }
                        } else if let Some(args) = payload
                            .get("item")
                            .and_then(|i| i.get("arguments"))
                            .and_then(Value::as_str)
                            && !args.is_empty()
                        {
                            events.push(StreamEvent::ToolCallArgsDelta {
                                index: tool.tool_idx,
                                delta: args.to_owned(),
                            });
                        }
                    }
                    events.push(StreamEvent::ToolCallEnd {
                        index: tool.tool_idx,
                    });
                } else if let Some(item) = payload.get("item").and_then(Value::as_object) {
                    // Some gateways omit response.output_item.added and only emit .done.
                    let itype = item.get("type").and_then(Value::as_str).unwrap_or("");
                    if itype == "reasoning" {
                        if let Some(enc) = item
                            .get("encrypted_content")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            self.saw_content_or_tool = true;
                            events.push(StreamEvent::ThinkingSignature(enc.to_owned()));
                        }
                    } else if itype == "function_call" || itype == "custom_tool_call" {
                        let is_custom = itype == "custom_tool_call";
                        let tidx = self.next_tool_index;
                        self.next_tool_index += 1;
                        self.saw_tool = true;
                        self.saw_content_or_tool = true;
                        let call_id = item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .unwrap_or_else(|| next_synthetic_id("call"));
                        let name = item
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        events.push(StreamEvent::ToolCallStart {
                            index: tidx,
                            id: call_id,
                            name,
                            thought_signature: None,
                        });
                        if is_custom {
                            if let Some(raw_input) = item.get("input").and_then(Value::as_str) {
                                let wrapped = serde_json::to_string(&json!({ "input": raw_input }))
                                    .unwrap_or_else(|_| "{}".to_owned());
                                events.push(StreamEvent::ToolCallArgsDelta {
                                    index: tidx,
                                    delta: wrapped,
                                });
                            }
                        } else if let Some(args) = item.get("arguments").and_then(Value::as_str)
                            && !args.is_empty()
                        {
                            events.push(StreamEvent::ToolCallArgsDelta {
                                index: tidx,
                                delta: args.to_owned(),
                            });
                        }
                        events.push(StreamEvent::ToolCallEnd { index: tidx });
                    }
                }
            }
            "response.completed" | "response.incomplete" => {
                self.started = true;
                self.finished = true;
                self.drain_open_tools(&mut events);
                let resp = payload.get("response").and_then(Value::as_object);
                // If a proxy emitted only response.completed with output items and no prior deltas,
                // synthesize content/tool events from response.output.
                if !self.saw_content_or_tool
                    && let Some(output) =
                        resp.and_then(|r| r.get("output")).and_then(Value::as_array)
                {
                    for item in output {
                        match item.get("type").and_then(Value::as_str) {
                            Some("message") => {
                                if let Some(content) = item.get("content").and_then(Value::as_array)
                                {
                                    for part in content {
                                        if matches!(
                                            part.get("type").and_then(Value::as_str),
                                            Some("output_text" | "text")
                                        ) && let Some(t) =
                                            part.get("text").and_then(Value::as_str)
                                            && !t.is_empty()
                                        {
                                            self.saw_content_or_tool = true;
                                            events.push(StreamEvent::TextDelta(t.to_owned()));
                                        }
                                    }
                                }
                            }
                            Some("function_call") => {
                                self.saw_tool = true;
                                self.saw_content_or_tool = true;
                                let tidx = self.next_tool_index;
                                self.next_tool_index += 1;
                                let call_id = item
                                    .get("call_id")
                                    .or_else(|| item.get("id"))
                                    .and_then(Value::as_str)
                                    .map(str::to_owned)
                                    .unwrap_or_else(|| next_synthetic_id("call"));
                                let name = item
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_owned();
                                events.push(StreamEvent::ToolCallStart {
                                    index: tidx,
                                    id: call_id,
                                    name,
                                    thought_signature: None,
                                });
                                if let Some(args) = item.get("arguments").and_then(Value::as_str)
                                    && !args.is_empty()
                                {
                                    events.push(StreamEvent::ToolCallArgsDelta {
                                        index: tidx,
                                        delta: args.to_owned(),
                                    });
                                }
                                events.push(StreamEvent::ToolCallEnd { index: tidx });
                            }
                            Some("custom_tool_call") => {
                                self.saw_tool = true;
                                self.saw_content_or_tool = true;
                                let tidx = self.next_tool_index;
                                self.next_tool_index += 1;
                                let call_id = item
                                    .get("call_id")
                                    .or_else(|| item.get("id"))
                                    .and_then(Value::as_str)
                                    .map(str::to_owned)
                                    .unwrap_or_else(|| next_synthetic_id("call"));
                                let name = item
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_owned();
                                events.push(StreamEvent::ToolCallStart {
                                    index: tidx,
                                    id: call_id,
                                    name,
                                    thought_signature: None,
                                });
                                if let Some(raw_input) = item.get("input").and_then(Value::as_str) {
                                    let wrapped =
                                        serde_json::to_string(&json!({ "input": raw_input }))
                                            .unwrap_or_else(|_| "{}".to_owned());
                                    events.push(StreamEvent::ToolCallArgsDelta {
                                        index: tidx,
                                        delta: wrapped,
                                    });
                                }
                                events.push(StreamEvent::ToolCallEnd { index: tidx });
                            }
                            _ => {}
                        }
                    }
                }
                if let Some(u) = resp.and_then(|r| r.get("usage")) {
                    let parsed = parse_responses_usage(Some(u));
                    self.usage.merge_from(&parsed);
                }
                let status = resp.and_then(|r| r.get("status")).and_then(Value::as_str);
                let reason = if ev_type == "response.incomplete" || status == Some("incomplete") {
                    StopReason::MaxTokens
                } else if self.saw_tool {
                    StopReason::ToolUse
                } else {
                    StopReason::EndTurn
                };
                events.push(StreamEvent::Finish {
                    reason: Some(reason),
                    usage: Some(self.usage.clone()),
                });
            }
            _ => {}
        }

        events
    }

    pub fn finish(&mut self) -> Vec<StreamEvent> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;
        if self.started {
            let mut events = Vec::new();
            self.drain_open_tools(&mut events);
            events.push(StreamEvent::Finish {
                reason: Some(if self.saw_tool {
                    StopReason::ToolUse
                } else {
                    StopReason::EndTurn
                }),
                usage: Some(self.usage.clone()),
            });
            events
        } else {
            Vec::new()
        }
    }
}

struct OpenToolState {
    output_index: usize,
    item_id: String,
    call_id: String,
    name: String,
    is_custom: bool,
    args_buf: String,
    closed: bool,
}

pub struct ResponsesStreamEmitter {
    ctx: RequestContext,
    response_id: String,
    model: String,
    started: bool,
    finished: bool,
    next_output_index: usize,
    active_message: Option<(usize, String, String)>, // (output_index, item_id, text_buf)
    active_reasoning: Option<(usize, String, String, Option<String>)>, // (output_index, item_id, text_buf, encrypted_content)
    tools: HashMap<usize, OpenToolState>,
    tool_order: Vec<usize>,
    completed_items: Vec<Value>,
    usage: CanonicalUsage,
    stop_reason: StopReason,
}

impl ResponsesStreamEmitter {
    pub fn new(ctx: RequestContext) -> Self {
        let model = ctx.model.clone();
        Self {
            ctx,
            response_id: next_synthetic_id("resp"),
            model,
            started: false,
            finished: false,
            next_output_index: 0,
            active_message: None,
            active_reasoning: None,
            tools: HashMap::new(),
            tool_order: Vec::new(),
            completed_items: Vec::new(),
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

    fn ensure_started(&mut self, out: &mut Vec<Vec<u8>>) {
        if self.started {
            return;
        }
        self.started = true;
        let base = json!({
            "id": self.response_id,
            "object": "response",
            "status": "in_progress",
            "model": self.model_name(),
            "output": [],
        });
        out.push(format_sse_named_event(
            "response.created",
            &json!({ "type": "response.created", "response": base }),
        ));
        out.push(format_sse_named_event(
            "response.in_progress",
            &json!({ "type": "response.in_progress", "response": base }),
        ));
    }

    fn close_reasoning(&mut self, out: &mut Vec<Vec<u8>>) {
        let Some((output_index, item_id, text, encrypted_content)) = self.active_reasoning.take()
        else {
            return;
        };
        let summary = if text.is_empty() {
            Value::Array(Vec::new())
        } else {
            json!([{ "type": "summary_text", "text": text }])
        };
        let mut item_map = Map::new();
        item_map.insert("id".to_owned(), Value::String(item_id));
        item_map.insert("type".to_owned(), Value::String("reasoning".to_owned()));
        item_map.insert("status".to_owned(), Value::String("completed".to_owned()));
        item_map.insert("summary".to_owned(), summary);
        if let Some(enc) = encrypted_content.filter(|s| !s.is_empty()) {
            item_map.insert("encrypted_content".to_owned(), Value::String(enc));
        }
        let item = Value::Object(item_map);
        out.push(format_sse_named_event(
            "response.output_item.done",
            &json!({
                "type": "response.output_item.done",
                "output_index": output_index,
                "item": item,
            }),
        ));
        self.completed_items.push(item);
    }

    fn emit_standalone_reasoning_signature(&mut self, sig: &str, out: &mut Vec<Vec<u8>>) {
        if sig.is_empty() {
            return;
        }
        let oi = self.next_output_index;
        self.next_output_index += 1;
        let id = next_synthetic_id("rs");
        out.push(format_sse_named_event(
            "response.output_item.added",
            &json!({
                "type": "response.output_item.added",
                "output_index": oi,
                "item": {
                    "id": id,
                    "type": "reasoning",
                    "status": "in_progress",
                    "summary": [],
                }
            }),
        ));
        let item = json!({
            "id": id,
            "type": "reasoning",
            "status": "completed",
            "summary": [],
            "encrypted_content": sig,
        });
        out.push(format_sse_named_event(
            "response.output_item.done",
            &json!({
                "type": "response.output_item.done",
                "output_index": oi,
                "item": item,
            }),
        ));
        self.completed_items.push(item);
    }

    fn close_message(&mut self, out: &mut Vec<Vec<u8>>) {
        let Some((output_index, item_id, text)) = self.active_message.take() else {
            return;
        };
        out.push(format_sse_named_event(
            "response.output_text.done",
            &json!({
                "type": "response.output_text.done",
                "item_id": item_id,
                "output_index": output_index,
                "content_index": 0,
                "text": text,
            }),
        ));
        let part = json!({
            "type": "output_text",
            "text": text,
            "annotations": [],
        });
        out.push(format_sse_named_event(
            "response.content_part.done",
            &json!({
                "type": "response.content_part.done",
                "item_id": item_id,
                "output_index": output_index,
                "content_index": 0,
                "part": part,
            }),
        ));
        let item = json!({
            "id": item_id,
            "type": "message",
            "status": "completed",
            "role": "assistant",
            "content": [part],
        });
        out.push(format_sse_named_event(
            "response.output_item.done",
            &json!({
                "type": "response.output_item.done",
                "output_index": output_index,
                "item": item,
            }),
        ));
        self.completed_items.push(item);
    }

    fn close_tool(&mut self, tool_idx: usize, out: &mut Vec<Vec<u8>>) -> Result<(), String> {
        let Some(state) = self.tools.get_mut(&tool_idx) else {
            return Ok(());
        };
        if state.closed {
            return Ok(());
        }
        state.closed = true;
        if state.is_custom {
            let raw_input = unwrap_custom_tool_input_checked(&state.args_buf, &state.name)?;
            if !raw_input.is_empty() {
                out.push(format_sse_named_event(
                    "response.custom_tool_call_input.delta",
                    &json!({
                        "type": "response.custom_tool_call_input.delta",
                        "item_id": state.item_id,
                        "output_index": state.output_index,
                        "delta": raw_input,
                    }),
                ));
            }
            out.push(format_sse_named_event(
                "response.custom_tool_call_input.done",
                &json!({
                    "type": "response.custom_tool_call_input.done",
                    "item_id": state.item_id,
                    "output_index": state.output_index,
                    "input": raw_input,
                }),
            ));
            let item = json!({
                "id": state.item_id,
                "type": "custom_tool_call",
                "status": "completed",
                "call_id": state.call_id,
                "name": state.name,
                "input": raw_input,
            });
            out.push(format_sse_named_event(
                "response.output_item.done",
                &json!({
                    "type": "response.output_item.done",
                    "output_index": state.output_index,
                    "item": item,
                }),
            ));
            self.completed_items.push(item);
        } else {
            let _ = parse_tool_arguments_object(&state.args_buf, &state.name)?;
            let final_args = if state.args_buf.trim().is_empty() {
                "{}".to_owned()
            } else {
                state.args_buf.clone()
            };
            out.push(format_sse_named_event(
                "response.function_call_arguments.done",
                &json!({
                    "type": "response.function_call_arguments.done",
                    "item_id": state.item_id,
                    "output_index": state.output_index,
                    "arguments": final_args,
                }),
            ));
            let item = json!({
                "id": state.item_id,
                "type": "function_call",
                "status": "completed",
                "call_id": state.call_id,
                "name": state.name,
                "arguments": final_args,
            });
            out.push(format_sse_named_event(
                "response.output_item.done",
                &json!({
                    "type": "response.output_item.done",
                    "output_index": state.output_index,
                    "item": item,
                }),
            ));
            self.completed_items.push(item);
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
                    self.response_id = id;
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
            StreamEvent::ThinkingDelta(delta) => {
                if delta.is_empty() {
                    return Ok(out);
                }
                self.ensure_started(&mut out);
                let (output_index, item_id) =
                    if let Some((oi, id, buf, _)) = &mut self.active_reasoning {
                        buf.push_str(&delta);
                        (*oi, id.clone())
                    } else {
                        let oi = self.next_output_index;
                        self.next_output_index += 1;
                        let id = next_synthetic_id("rs");
                        out.push(format_sse_named_event(
                            "response.output_item.added",
                            &json!({
                                "type": "response.output_item.added",
                                "output_index": oi,
                                "item": {
                                    "id": id,
                                    "type": "reasoning",
                                    "status": "in_progress",
                                    "summary": [],
                                }
                            }),
                        ));
                        self.active_reasoning = Some((oi, id.clone(), delta.clone(), None));
                        (oi, id)
                    };
                out.push(format_sse_named_event(
                    "response.reasoning_summary_text.delta",
                    &json!({
                        "type": "response.reasoning_summary_text.delta",
                        "item_id": item_id,
                        "output_index": output_index,
                        "summary_index": 0,
                        "delta": delta,
                    }),
                ));
            }
            StreamEvent::ThinkingSignature(sig) => {
                if sig.is_empty() {
                    return Ok(out);
                }
                self.ensure_started(&mut out);
                if let Some((_, _, _, enc)) = &mut self.active_reasoning {
                    *enc = Some(sig);
                } else {
                    self.close_message(&mut out);
                    self.emit_standalone_reasoning_signature(&sig, &mut out);
                }
            }
            StreamEvent::TextDelta(delta) => {
                if delta.is_empty() {
                    return Ok(out);
                }
                self.ensure_started(&mut out);
                self.close_reasoning(&mut out);
                let (output_index, item_id) = if let Some((oi, id, buf)) = &mut self.active_message
                {
                    buf.push_str(&delta);
                    (*oi, id.clone())
                } else {
                    let oi = self.next_output_index;
                    self.next_output_index += 1;
                    let id = next_synthetic_id("msg");
                    out.push(format_sse_named_event(
                        "response.output_item.added",
                        &json!({
                            "type": "response.output_item.added",
                            "output_index": oi,
                            "item": {
                                "id": id,
                                "type": "message",
                                "status": "in_progress",
                                "role": "assistant",
                                "content": [],
                            }
                        }),
                    ));
                    out.push(format_sse_named_event(
                        "response.content_part.added",
                        &json!({
                            "type": "response.content_part.added",
                            "item_id": id,
                            "output_index": oi,
                            "content_index": 0,
                            "part": {
                                "type": "output_text",
                                "text": "",
                                "annotations": [],
                            }
                        }),
                    ));
                    self.active_message = Some((oi, id.clone(), delta.clone()));
                    (oi, id)
                };
                out.push(format_sse_named_event(
                    "response.output_text.delta",
                    &json!({
                        "type": "response.output_text.delta",
                        "item_id": item_id,
                        "output_index": output_index,
                        "content_index": 0,
                        "delta": delta,
                    }),
                ));
            }
            StreamEvent::ToolCallStart {
                index,
                id,
                name,
                thought_signature,
            } => {
                self.ensure_started(&mut out);
                if let Some(sig) = thought_signature.filter(|s| !s.is_empty()) {
                    let handled_in_active = match &mut self.active_reasoning {
                        Some((_, _, _, enc)) => match enc.as_deref() {
                            None => {
                                *enc = Some(sig.clone());
                                true
                            }
                            Some(existing) => existing == sig,
                        },
                        None => false,
                    };
                    self.close_reasoning(&mut out);
                    self.close_message(&mut out);
                    if !handled_in_active {
                        self.emit_standalone_reasoning_signature(&sig, &mut out);
                    }
                } else {
                    self.close_reasoning(&mut out);
                    self.close_message(&mut out);
                }
                let is_custom = self.ctx.custom_tool_names.contains(&name);
                let oi = self.next_output_index;
                self.next_output_index += 1;
                let item_id = next_synthetic_id(if is_custom { "ctc" } else { "fc" });
                let item = if is_custom {
                    json!({
                        "id": item_id,
                        "type": "custom_tool_call",
                        "status": "in_progress",
                        "call_id": id,
                        "name": name,
                        "input": "",
                    })
                } else {
                    json!({
                        "id": item_id,
                        "type": "function_call",
                        "status": "in_progress",
                        "call_id": id,
                        "name": name,
                        "arguments": "",
                    })
                };
                out.push(format_sse_named_event(
                    "response.output_item.added",
                    &json!({
                        "type": "response.output_item.added",
                        "output_index": oi,
                        "item": item,
                    }),
                ));
                if !self.tools.contains_key(&index) {
                    self.tool_order.push(index);
                }
                self.tools.insert(
                    index,
                    OpenToolState {
                        output_index: oi,
                        item_id,
                        call_id: id,
                        name,
                        is_custom,
                        args_buf: String::new(),
                        closed: false,
                    },
                );
            }
            StreamEvent::ToolCallArgsDelta { index, delta } => {
                if delta.is_empty() {
                    return Ok(out);
                }
                if let Some(state) = self.tools.get_mut(&index) {
                    state.args_buf.push_str(&delta);
                    if !state.is_custom {
                        out.push(format_sse_named_event(
                            "response.function_call_arguments.delta",
                            &json!({
                                "type": "response.function_call_arguments.delta",
                                "item_id": state.item_id,
                                "output_index": state.output_index,
                                "delta": delta,
                            }),
                        ));
                    }
                }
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
        if self.finished || !self.started {
            return Ok(Vec::new());
        }
        self.finalize()
    }

    fn finalize(&mut self) -> Result<Vec<Vec<u8>>, String> {
        self.finished = true;
        let mut out = Vec::new();
        self.ensure_started(&mut out);
        self.close_reasoning(&mut out);
        self.close_message(&mut out);
        let order = self.tool_order.clone();
        for tidx in order {
            self.close_tool(tidx, &mut out)?;
        }
        let is_incomplete = self.stop_reason == StopReason::MaxTokens;
        let ev_name = if is_incomplete {
            "response.incomplete"
        } else {
            "response.completed"
        };
        let status = if is_incomplete {
            "incomplete"
        } else {
            "completed"
        };
        let mut resp_body = Map::new();
        resp_body.insert("id".to_owned(), Value::String(self.response_id.clone()));
        resp_body.insert("object".to_owned(), Value::String("response".to_owned()));
        resp_body.insert("status".to_owned(), Value::String(status.to_owned()));
        resp_body.insert(
            "model".to_owned(),
            Value::String(self.model_name().to_owned()),
        );
        resp_body.insert(
            "output".to_owned(),
            Value::Array(self.completed_items.clone()),
        );
        resp_body.insert("usage".to_owned(), format_responses_usage(&self.usage));
        if is_incomplete {
            resp_body.insert(
                "incomplete_details".to_owned(),
                json!({ "reason": "max_output_tokens" }),
            );
        }
        out.push(format_sse_named_event(
            ev_name,
            &json!({
                "type": ev_name,
                "response": Value::Object(resp_body),
            }),
        ));
        Ok(out)
    }
}
