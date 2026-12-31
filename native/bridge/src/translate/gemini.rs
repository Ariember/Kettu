use std::collections::HashMap;

use serde_json::{Map, Value, json};

use super::{
    CanonicalMessage, CanonicalRequest, CanonicalResponse, CanonicalTool, CanonicalUsage,
    ContentBlock, ImageData, RequestContext, ResponseBlock, Role, StopReason, StreamEvent,
    ToolChoice, ToolResultPart, custom_tool_parameters_schema, format_sse_data, next_synthetic_id,
    normalize_schema_to_standard, openai::parse_data_url, parse_tool_arguments_object,
    sanitize_tool_parameters_for_gemini, tool_result_parts_to_string,
};

pub fn parse_request(
    val: &Value,
    fallback_model: &str,
    stream: bool,
) -> Result<CanonicalRequest, String> {
    let obj = val
        .as_object()
        .ok_or_else(|| "Gemini request body must be a JSON object".to_owned())?;

    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_model)
        .to_owned();

    let mut system_parts = Vec::new();
    if let Some(sys) = obj
        .get("systemInstruction")
        .or_else(|| obj.get("system_instruction"))
        && let Some(parts) = sys.get("parts").and_then(Value::as_array)
    {
        for p in parts {
            if let Some(text) = p.get("text").and_then(Value::as_str)
                && !text.is_empty()
            {
                system_parts.push(text.to_owned());
            }
        }
    }

    let mut call_ids_by_name: HashMap<String, Vec<String>> = HashMap::new();
    let mut messages = Vec::new();

    if let Some(contents) = obj.get("contents").and_then(Value::as_array) {
        for content in contents {
            let role = match content.get("role").and_then(Value::as_str) {
                Some("model" | "assistant") => Role::Assistant,
                _ => Role::User,
            };
            let mut blocks = Vec::new();
            if let Some(parts) = content.get("parts").and_then(Value::as_array) {
                for part in parts {
                    let thought_sig = part
                        .get("thoughtSignature")
                        .or_else(|| part.get("thought_signature"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);

                    if let Some(fc) = part
                        .get("functionCall")
                        .or_else(|| part.get("function_call"))
                        .and_then(Value::as_object)
                    {
                        let name = fc
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let id = fc
                            .get("id")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .unwrap_or_else(|| next_synthetic_id("call"));
                        let args = fc.get("args").cloned().unwrap_or_else(|| json!({}));
                        if !name.is_empty() {
                            call_ids_by_name
                                .entry(name.clone())
                                .or_default()
                                .push(id.clone());
                        }
                        blocks.push(ContentBlock::ToolCall {
                            id,
                            name,
                            arguments: args,
                            is_custom: false,
                            raw_input: None,
                            thought_signature: thought_sig,
                        });
                        continue;
                    }

                    if let Some(fr) = part
                        .get("functionResponse")
                        .or_else(|| part.get("function_response"))
                        .and_then(Value::as_object)
                    {
                        let name = fr
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let id = fr
                            .get("id")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .or_else(|| {
                                call_ids_by_name
                                    .get_mut(&name)
                                    .and_then(|queue| (!queue.is_empty()).then(|| queue.remove(0)))
                            })
                            .unwrap_or_else(|| next_synthetic_id("call"));
                        let mut is_error = false;
                        let resp_text = match fr.get("response") {
                            Some(Value::String(s)) => s.clone(),
                            Some(Value::Object(map)) => {
                                if let Some(err) = map.get("error").and_then(Value::as_str) {
                                    is_error = true;
                                    err.to_owned()
                                } else if let Some(r) = map.get("result").and_then(Value::as_str) {
                                    r.to_owned()
                                } else if let Some(r) = map.get("output").and_then(Value::as_str) {
                                    r.to_owned()
                                } else {
                                    serde_json::to_string(map).unwrap_or_default()
                                }
                            }
                            Some(other) => other.to_string(),
                            None => String::new(),
                        };
                        let mut result_parts = Vec::new();
                        if !resp_text.is_empty() {
                            result_parts.push(ToolResultPart::Text(resp_text));
                        }
                        if let Some(fr_parts) = fr.get("parts").and_then(Value::as_array) {
                            for frp in fr_parts {
                                if let Some(inline) = frp
                                    .get("inlineData")
                                    .or_else(|| frp.get("inline_data"))
                                    .and_then(Value::as_object)
                                    && let Some(data) = inline.get("data").and_then(Value::as_str)
                                {
                                    let mime = inline
                                        .get("mimeType")
                                        .or_else(|| inline.get("mime_type"))
                                        .and_then(Value::as_str)
                                        .unwrap_or("image/png")
                                        .to_owned();
                                    result_parts.push(ToolResultPart::Image {
                                        media_type: mime,
                                        data: ImageData::Base64(data.to_owned()),
                                    });
                                } else if let Some(file_data) = frp
                                    .get("fileData")
                                    .or_else(|| frp.get("file_data"))
                                    .and_then(Value::as_object)
                                    && let Some(uri) = file_data
                                        .get("fileUri")
                                        .or_else(|| file_data.get("file_uri"))
                                        .and_then(Value::as_str)
                                {
                                    let mime = file_data
                                        .get("mimeType")
                                        .or_else(|| file_data.get("mime_type"))
                                        .and_then(Value::as_str)
                                        .unwrap_or("image/png")
                                        .to_owned();
                                    result_parts.push(ToolResultPart::Image {
                                        media_type: mime,
                                        data: ImageData::Url(uri.to_owned()),
                                    });
                                } else if let Some(t) = frp.get("text").and_then(Value::as_str)
                                    && !t.is_empty()
                                {
                                    result_parts.push(ToolResultPart::Text(t.to_owned()));
                                }
                            }
                        }
                        if result_parts.is_empty() {
                            result_parts.push(ToolResultPart::Text(String::new()));
                        }
                        blocks.push(ContentBlock::ToolResult {
                            tool_call_id: id,
                            name: if name.is_empty() { None } else { Some(name) },
                            content: result_parts,
                            is_error,
                            is_custom: false,
                        });
                        continue;
                    }

                    if let Some(inline) = part
                        .get("inlineData")
                        .or_else(|| part.get("inline_data"))
                        .and_then(Value::as_object)
                        && let Some(data) = inline.get("data").and_then(Value::as_str)
                    {
                        let mime = inline
                            .get("mimeType")
                            .or_else(|| inline.get("mime_type"))
                            .and_then(Value::as_str)
                            .unwrap_or("image/png")
                            .to_owned();
                        blocks.push(ContentBlock::Image {
                            media_type: mime,
                            data: ImageData::Base64(data.to_owned()),
                        });
                        continue;
                    }

                    if let Some(file_data) = part
                        .get("fileData")
                        .or_else(|| part.get("file_data"))
                        .and_then(Value::as_object)
                        && let Some(uri) = file_data
                            .get("fileUri")
                            .or_else(|| file_data.get("file_uri"))
                            .and_then(Value::as_str)
                    {
                        let mime = file_data
                            .get("mimeType")
                            .or_else(|| file_data.get("mime_type"))
                            .and_then(Value::as_str)
                            .unwrap_or("image/png")
                            .to_owned();
                        blocks.push(ContentBlock::Image {
                            media_type: mime,
                            data: ImageData::Url(uri.to_owned()),
                        });
                        continue;
                    }

                    let is_thought = part.get("thought").and_then(Value::as_bool) == Some(true);
                    if let Some(text) = part.get("text").and_then(Value::as_str) {
                        if is_thought {
                            push_gemini_thinking_block(&mut blocks, text.to_owned(), thought_sig);
                        } else {
                            if !text.is_empty() {
                                blocks.push(ContentBlock::Text(text.to_owned()));
                            }
                            if let Some(sig) = thought_sig.filter(|s| !s.is_empty()) {
                                push_gemini_thinking_block(&mut blocks, String::new(), Some(sig));
                            }
                        }
                    } else if let Some(sig) = thought_sig.filter(|s| !s.is_empty()) {
                        push_gemini_thinking_block(&mut blocks, String::new(), Some(sig));
                    }
                }
            }
            if !blocks.is_empty() {
                messages.push(CanonicalMessage { role, blocks });
            }
        }
    }

    let mut tools = Vec::new();
    if let Some(raw_tools) = obj.get("tools").and_then(Value::as_array) {
        for entry in raw_tools {
            let decls = entry
                .get("functionDeclarations")
                .or_else(|| entry.get("function_declarations"))
                .and_then(Value::as_array);
            if let Some(decls) = decls {
                for decl in decls {
                    if let Some(name) = decl.get("name").and_then(Value::as_str)
                        && !name.is_empty()
                    {
                        let description = decl
                            .get("description")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        let raw_schema = decl
                            .get("parameters")
                            .or_else(|| decl.get("parametersJsonSchema"))
                            .cloned()
                            .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
                        let parameters = normalize_schema_to_standard(&raw_schema);
                        tools.push(CanonicalTool::Function {
                            name: name.to_owned(),
                            description,
                            parameters,
                        });
                    }
                }
            }
        }
    }

    let tool_choice = obj
        .get("toolConfig")
        .or_else(|| obj.get("tool_config"))
        .and_then(|tc| {
            tc.get("functionCallingConfig")
                .or_else(|| tc.get("function_calling_config"))
        })
        .and_then(|fcc| {
            let mode = fcc.get("mode").and_then(Value::as_str)?;
            match mode.to_ascii_uppercase().as_str() {
                "AUTO" => Some(ToolChoice::Auto),
                "NONE" => Some(ToolChoice::None),
                "ANY" => {
                    let allowed = fcc
                        .get("allowedFunctionNames")
                        .or_else(|| fcc.get("allowed_function_names"))
                        .and_then(Value::as_array);
                    if let Some(arr) = allowed
                        && arr.len() == 1
                        && let Some(name) = arr[0].as_str()
                    {
                        return Some(ToolChoice::Named(name.to_owned()));
                    }
                    Some(ToolChoice::Required)
                }
                _ => None,
            }
        });

    let gen_cfg = obj
        .get("generationConfig")
        .or_else(|| obj.get("generation_config"))
        .and_then(Value::as_object);

    let max_tokens = gen_cfg
        .and_then(|g| {
            g.get("maxOutputTokens")
                .or_else(|| g.get("max_output_tokens"))
        })
        .and_then(Value::as_u64);
    let temperature = gen_cfg
        .and_then(|g| g.get("temperature"))
        .and_then(Value::as_f64);
    let top_p = gen_cfg
        .and_then(|g| g.get("topP").or_else(|| g.get("top_p")))
        .and_then(Value::as_f64);
    let top_k = gen_cfg
        .and_then(|g| g.get("topK").or_else(|| g.get("top_k")))
        .and_then(Value::as_u64);
    let stop_sequences = gen_cfg
        .and_then(|g| g.get("stopSequences").or_else(|| g.get("stop_sequences")))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let thinking_cfg = gen_cfg
        .and_then(|g| g.get("thinkingConfig").or_else(|| g.get("thinking_config")))
        .and_then(Value::as_object);
    let mut thinking_budget: Option<u64> = None;
    let mut reasoning_effort: Option<String> = None;
    if let Some(tc) = thinking_cfg {
        if let Some(raw_budget) = tc
            .get("thinkingBudget")
            .or_else(|| tc.get("thinking_budget"))
            .and_then(Value::as_i64)
        {
            if raw_budget == 0 {
                thinking_budget = Some(0);
            } else if raw_budget > 0 {
                thinking_budget = Some(raw_budget as u64);
            } else {
                // Gemini `-1` requests dynamic thinking.
                reasoning_effort = Some("medium".to_owned());
            }
        }
        if let Some(level) = tc
            .get("thinkingLevel")
            .or_else(|| tc.get("thinking_level"))
            .and_then(Value::as_str)
        {
            let lower = level.trim().to_ascii_lowercase();
            match lower.as_str() {
                "none" => {
                    thinking_budget = Some(0);
                    reasoning_effort = None;
                }
                "minimal" | "low" | "medium" | "high" => {
                    reasoning_effort = Some(lower);
                }
                _ => {}
            }
        }
    }

    Ok(CanonicalRequest {
        model,
        stream,
        system_parts,
        messages,
        tools,
        tool_choice,
        max_tokens,
        temperature,
        top_p,
        top_k,
        stop_sequences,
        reasoning_effort,
        thinking_budget,
        parallel_tool_calls: None,
        response_format: None,
    })
}

fn push_gemini_thinking_block(
    blocks: &mut Vec<ContentBlock>,
    text: String,
    signature: Option<String>,
) {
    let sig = signature.filter(|s| !s.is_empty());
    if let Some(ContentBlock::Thinking {
        text: prev_text,
        signature: prev_sig,
    }) = blocks.last_mut()
        && prev_sig.is_none()
    {
        prev_text.push_str(&text);
        if sig.is_some() {
            *prev_sig = sig;
        }
        return;
    }
    if !text.is_empty() || sig.is_some() {
        blocks.push(ContentBlock::Thinking {
            text,
            signature: sig,
        });
    }
}

fn format_gemini_image_part(media_type: &str, data: &ImageData) -> Value {
    match data {
        ImageData::Base64(b64) => json!({
            "inlineData": {
                "mimeType": media_type,
                "data": b64,
            }
        }),
        ImageData::Url(u) => {
            if let Some((mt, b64)) = parse_data_url(u) {
                json!({
                    "inlineData": {
                        "mimeType": mt,
                        "data": b64,
                    }
                })
            } else {
                json!({
                    "fileData": {
                        "mimeType": media_type,
                        "fileUri": u,
                    }
                })
            }
        }
    }
}

pub fn serialize_request(req: &CanonicalRequest) -> Value {
    let mut out = Map::new();

    if !req.system_parts.is_empty() {
        let parts: Vec<Value> = req
            .system_parts
            .iter()
            .map(|t| json!({ "text": t }))
            .collect();
        out.insert("systemInstruction".to_owned(), json!({ "parts": parts }));
    }

    let mut contents: Vec<Value> = Vec::new();
    for msg in &req.messages {
        let role = match msg.role {
            Role::Assistant => "model",
            Role::User | Role::Tool => "user",
        };
        let mut parts: Vec<Value> = Vec::new();
        let mut pending_thought_sig: Option<String> = None;
        let mut pending_thought_part_idx: Option<usize> = None;
        for block in &msg.blocks {
            match block {
                ContentBlock::Text(t) => {
                    if !t.is_empty() {
                        parts.push(json!({ "text": t }));
                    }
                }
                ContentBlock::Thinking { text, signature } => {
                    // Flush any previously held thought signature onto its thought part first.
                    if let Some(prev_sig) = pending_thought_sig.take() {
                        if let Some(idx) = pending_thought_part_idx.take()
                            && let Some(obj) = parts.get_mut(idx).and_then(Value::as_object_mut)
                        {
                            obj.insert("thoughtSignature".to_owned(), Value::String(prev_sig));
                        } else {
                            parts.push(json!({
                                "text": "",
                                "thought": true,
                                "thoughtSignature": prev_sig,
                            }));
                        }
                    } else {
                        pending_thought_part_idx = None;
                    }

                    let sig = signature.as_deref().filter(|s| !s.is_empty());
                    if !text.is_empty() {
                        let idx = parts.len();
                        parts.push(json!({
                            "text": text,
                            "thought": true,
                        }));
                        if let Some(s) = sig {
                            pending_thought_sig = Some(s.to_owned());
                            pending_thought_part_idx = Some(idx);
                        }
                    } else if let Some(s) = sig {
                        pending_thought_sig = Some(s.to_owned());
                        pending_thought_part_idx = None;
                    }
                }
                ContentBlock::Image { media_type, data } => {
                    parts.push(format_gemini_image_part(media_type, data));
                }
                ContentBlock::ToolCall {
                    id,
                    name,
                    arguments,
                    thought_signature,
                    ..
                } => {
                    let own_sig = thought_signature
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let effective_sig = if let Some(sig) = own_sig {
                        // Tool call already has its own signature; flush any prior thought sig back
                        // onto its thought part so neither signature is lost.
                        if let Some(prev_sig) = pending_thought_sig.take() {
                            if let Some(idx) = pending_thought_part_idx.take()
                                && let Some(obj) = parts.get_mut(idx).and_then(Value::as_object_mut)
                            {
                                obj.insert("thoughtSignature".to_owned(), Value::String(prev_sig));
                            } else if prev_sig != sig {
                                parts.push(json!({
                                    "text": "",
                                    "thought": true,
                                    "thoughtSignature": prev_sig,
                                }));
                            }
                        } else {
                            pending_thought_part_idx = None;
                        }
                        Some(sig)
                    } else {
                        pending_thought_part_idx = None;
                        pending_thought_sig.take()
                    };

                    let args = if arguments.is_object() {
                        arguments.clone()
                    } else {
                        json!({ "input": arguments })
                    };
                    let mut fc = Map::new();
                    if !id.is_empty() {
                        fc.insert("id".to_owned(), Value::String(id.clone()));
                    }
                    fc.insert("name".to_owned(), Value::String(name.clone()));
                    fc.insert("args".to_owned(), args);
                    let mut p = Map::new();
                    p.insert("functionCall".to_owned(), Value::Object(fc));
                    if let Some(sig) = effective_sig {
                        p.insert("thoughtSignature".to_owned(), Value::String(sig));
                    }
                    parts.push(Value::Object(p));
                }
                ContentBlock::ToolResult {
                    tool_call_id,
                    name,
                    content,
                    is_error,
                    ..
                } => {
                    let text = tool_result_parts_to_string(content);
                    let response_obj = if *is_error {
                        json!({ "error": text })
                    } else {
                        match serde_json::from_str::<Value>(&text) {
                            Ok(Value::Object(obj)) => Value::Object(obj),
                            _ => json!({ "result": text }),
                        }
                    };
                    let mut fr = Map::new();
                    if !tool_call_id.is_empty() {
                        fr.insert("id".to_owned(), Value::String(tool_call_id.clone()));
                    }
                    fr.insert(
                        "name".to_owned(),
                        Value::String(name.clone().unwrap_or_else(|| "tool".to_owned())),
                    );
                    fr.insert("response".to_owned(), response_obj);

                    let fr_parts: Vec<Value> = content
                        .iter()
                        .filter_map(|part| match part {
                            ToolResultPart::Image { media_type, data } => {
                                Some(format_gemini_image_part(media_type, data))
                            }
                            ToolResultPart::Text(_) => None,
                        })
                        .collect();
                    if !fr_parts.is_empty() {
                        fr.insert("parts".to_owned(), Value::Array(fr_parts));
                    }
                    parts.push(json!({ "functionResponse": fr }));
                }
            }
        }
        if let Some(remaining_sig) = pending_thought_sig.take() {
            if let Some(idx) = pending_thought_part_idx.take()
                && let Some(obj) = parts.get_mut(idx).and_then(Value::as_object_mut)
            {
                obj.insert("thoughtSignature".to_owned(), Value::String(remaining_sig));
            } else {
                parts.push(json!({
                    "text": "",
                    "thought": true,
                    "thoughtSignature": remaining_sig,
                }));
            }
        }
        if parts.is_empty() {
            continue;
        }
        if let Some(last) = contents.last_mut()
            && last.get("role").and_then(Value::as_str) == Some(role)
            && let Some(arr) = last.get_mut("parts").and_then(Value::as_array_mut)
        {
            arr.extend(parts);
            continue;
        }
        contents.push(json!({
            "role": role,
            "parts": parts,
        }));
    }
    out.insert("contents".to_owned(), Value::Array(contents));

    if !req.tools.is_empty() {
        let mut decls = Vec::with_capacity(req.tools.len());
        for tool in &req.tools {
            match tool {
                CanonicalTool::Function {
                    name,
                    description,
                    parameters,
                } => {
                    let mut decl = Map::new();
                    decl.insert("name".to_owned(), Value::String(name.clone()));
                    if let Some(desc) = description {
                        decl.insert("description".to_owned(), Value::String(desc.clone()));
                    }
                    decl.insert(
                        "parameters".to_owned(),
                        sanitize_tool_parameters_for_gemini(parameters),
                    );
                    decls.push(Value::Object(decl));
                }
                CanonicalTool::Custom {
                    name, description, ..
                } => {
                    let mut decl = Map::new();
                    decl.insert("name".to_owned(), Value::String(name.clone()));
                    if let Some(desc) = description {
                        decl.insert("description".to_owned(), Value::String(desc.clone()));
                    }
                    decl.insert(
                        "parameters".to_owned(),
                        sanitize_tool_parameters_for_gemini(&custom_tool_parameters_schema()),
                    );
                    decls.push(Value::Object(decl));
                }
            }
        }
        out.insert(
            "tools".to_owned(),
            json!([{ "functionDeclarations": decls }]),
        );
    }

    if let Some(tc) = &req.tool_choice {
        let fcc = match tc {
            ToolChoice::Auto => json!({ "mode": "AUTO" }),
            ToolChoice::None => json!({ "mode": "NONE" }),
            ToolChoice::Required => json!({ "mode": "ANY" }),
            ToolChoice::Named(name) => json!({
                "mode": "ANY",
                "allowedFunctionNames": [name],
            }),
        };
        out.insert(
            "toolConfig".to_owned(),
            json!({ "functionCallingConfig": fcc }),
        );
    }

    let mut gen_cfg = Map::new();
    if let Some(max_tokens) = req.max_tokens {
        gen_cfg.insert("maxOutputTokens".to_owned(), json!(max_tokens));
    }
    if let Some(temp) = req.temperature {
        gen_cfg.insert("temperature".to_owned(), json!(temp));
    }
    if let Some(tp) = req.top_p {
        gen_cfg.insert("topP".to_owned(), json!(tp));
    }
    if let Some(tk) = req.top_k {
        gen_cfg.insert("topK".to_owned(), json!(tk));
    }
    if !req.stop_sequences.is_empty() {
        gen_cfg.insert("stopSequences".to_owned(), json!(req.stop_sequences));
    }
    if let Some(budget) = req.thinking_budget {
        if budget == 0 {
            gen_cfg.insert("thinkingConfig".to_owned(), json!({ "thinkingBudget": 0 }));
        } else {
            gen_cfg.insert(
                "thinkingConfig".to_owned(),
                json!({ "thinkingBudget": budget, "includeThoughts": true }),
            );
        }
    }
    if !gen_cfg.is_empty() {
        out.insert("generationConfig".to_owned(), Value::Object(gen_cfg));
    }

    Value::Object(out)
}

pub fn parse_non_stream_response(
    val: &Value,
    fallback_model: &str,
) -> Result<CanonicalResponse, String> {
    let obj = val
        .as_object()
        .ok_or_else(|| "Gemini response must be a JSON object".to_owned())?;

    let id = obj
        .get("responseId")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| next_synthetic_id("gemini"));
    let model = obj
        .get("modelVersion")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_model)
        .to_owned();

    let mut blocks = Vec::new();
    let mut saw_tool = false;
    let mut stop_reason = StopReason::EndTurn;

    if let Some(cand) = obj
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
    {
        if let Some(parts) = cand
            .get("content")
            .and_then(|c| c.get("parts"))
            .and_then(Value::as_array)
        {
            for part in parts {
                let thought_sig = part
                    .get("thoughtSignature")
                    .or_else(|| part.get("thought_signature"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);

                if let Some(fc) = part
                    .get("functionCall")
                    .or_else(|| part.get("function_call"))
                    .and_then(Value::as_object)
                {
                    saw_tool = true;
                    let cid = fc
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| next_synthetic_id("call"));
                    let name = fc
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let args = fc
                        .get("args")
                        .map(|a| serde_json::to_string(a).unwrap_or_else(|_| "{}".to_owned()))
                        .unwrap_or_else(|| "{}".to_owned());
                    blocks.push(ResponseBlock::ToolCall {
                        id: cid,
                        name,
                        arguments_json: args,
                        thought_signature: thought_sig,
                    });
                } else if let Some(text) = part.get("text").and_then(Value::as_str) {
                    if part.get("thought").and_then(Value::as_bool) == Some(true) {
                        blocks.push(ResponseBlock::Thinking {
                            text: text.to_owned(),
                            signature: thought_sig,
                        });
                    } else {
                        if !text.is_empty() {
                            blocks.push(ResponseBlock::Text(text.to_owned()));
                        }
                        if let Some(sig) = thought_sig.filter(|s| !s.is_empty()) {
                            blocks.push(ResponseBlock::Thinking {
                                text: String::new(),
                                signature: Some(sig),
                            });
                        }
                    }
                } else if let Some(sig) = thought_sig.filter(|s| !s.is_empty()) {
                    blocks.push(ResponseBlock::Thinking {
                        text: String::new(),
                        signature: Some(sig),
                    });
                }
            }
        }
        stop_reason =
            parse_gemini_finish_reason(cand.get("finishReason").and_then(Value::as_str), saw_tool);
    }

    let usage = parse_gemini_usage(obj.get("usageMetadata"));

    Ok(CanonicalResponse {
        id,
        model,
        blocks,
        stop_reason,
        usage,
    })
}

pub fn serialize_non_stream_response(resp: &CanonicalResponse) -> Result<Value, String> {
    let mut parts = Vec::new();
    for block in &resp.blocks {
        match block {
            ResponseBlock::Text(t) => {
                parts.push(json!({ "text": t }));
            }
            ResponseBlock::Thinking { text, signature } => {
                let mut p = Map::new();
                p.insert("text".to_owned(), Value::String(text.clone()));
                p.insert("thought".to_owned(), Value::Bool(true));
                if let Some(sig) = signature {
                    p.insert("thoughtSignature".to_owned(), Value::String(sig.clone()));
                }
                parts.push(Value::Object(p));
            }
            ResponseBlock::ToolCall {
                id,
                name,
                arguments_json,
                thought_signature,
            } => {
                let args = parse_tool_arguments_object(arguments_json, name)?;
                let mut fc = Map::new();
                if !id.is_empty() {
                    fc.insert("id".to_owned(), Value::String(id.clone()));
                }
                fc.insert("name".to_owned(), Value::String(name.clone()));
                fc.insert("args".to_owned(), args);
                let mut p = Map::new();
                p.insert("functionCall".to_owned(), Value::Object(fc));
                if let Some(sig) = thought_signature {
                    p.insert("thoughtSignature".to_owned(), Value::String(sig.clone()));
                }
                parts.push(Value::Object(p));
            }
        }
    }

    let finish_reason = map_stop_reason_to_gemini(resp.stop_reason);
    Ok(json!({
        "candidates": [{
            "content": {
                "role": "model",
                "parts": parts,
            },
            "finishReason": finish_reason,
            "index": 0,
        }],
        "usageMetadata": format_gemini_usage(&resp.usage),
        "modelVersion": resp.model,
    }))
}

fn parse_gemini_usage(val: Option<&Value>) -> CanonicalUsage {
    let Some(u) = val.and_then(Value::as_object) else {
        return CanonicalUsage::default();
    };
    let input = u
        .get("promptTokenCount")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output = u
        .get("candidatesTokenCount")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let total = u.get("totalTokenCount").and_then(Value::as_u64);
    let cached = u
        .get("cachedContentTokenCount")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let reasoning = u
        .get("thoughtsTokenCount")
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

fn format_gemini_usage(usage: &CanonicalUsage) -> Value {
    let mut u = Map::new();
    u.insert("promptTokenCount".to_owned(), json!(usage.input_tokens));
    u.insert(
        "candidatesTokenCount".to_owned(),
        json!(usage.output_tokens),
    );
    u.insert("totalTokenCount".to_owned(), json!(usage.total()));
    if usage.cached_tokens > 0 {
        u.insert(
            "cachedContentTokenCount".to_owned(),
            json!(usage.cached_tokens),
        );
    }
    if usage.reasoning_tokens > 0 {
        u.insert(
            "thoughtsTokenCount".to_owned(),
            json!(usage.reasoning_tokens),
        );
    }
    Value::Object(u)
}

fn parse_gemini_finish_reason(raw: Option<&str>, saw_tool: bool) -> StopReason {
    match raw {
        Some("MAX_TOKENS") => StopReason::MaxTokens,
        Some("SAFETY" | "RECITATION" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "SPII") => {
            StopReason::ContentFilter
        }
        Some("STOP") if saw_tool => StopReason::ToolUse,
        _ if saw_tool => StopReason::ToolUse,
        _ => StopReason::EndTurn,
    }
}

fn map_stop_reason_to_gemini(reason: StopReason) -> &'static str {
    match reason {
        StopReason::MaxTokens => "MAX_TOKENS",
        StopReason::ContentFilter => "SAFETY",
        StopReason::EndTurn | StopReason::ToolUse | StopReason::StopSequence => "STOP",
    }
}

#[derive(Default)]
pub struct GeminiStreamParser {
    started: bool,
    finished: bool,
    saw_tool: bool,
    next_tool_index: usize,
    usage: CanonicalUsage,
    stop_reason: Option<StopReason>,
}

impl GeminiStreamParser {
    pub fn new() -> Self {
        Self {
            started: false,
            finished: false,
            saw_tool: false,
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

        let has_prompt_block = obj
            .get("promptFeedback")
            .and_then(|pf| pf.get("blockReason"))
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
        let looks_like_chunk = obj.get("candidates").and_then(Value::as_array).is_some()
            || obj.get("usageMetadata").is_some_and(Value::is_object)
            || has_prompt_block;
        if !looks_like_chunk {
            return events;
        }

        if !self.started {
            self.started = true;
            let id = obj
                .get("responseId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let model = obj
                .get("modelVersion")
                .and_then(Value::as_str)
                .map(str::to_owned);
            events.push(StreamEvent::Start {
                id,
                model,
                usage: None,
            });
        }

        if has_prompt_block && self.stop_reason.is_none() {
            self.stop_reason = Some(StopReason::ContentFilter);
        }

        if let Some(u) = obj.get("usageMetadata") {
            let parsed = parse_gemini_usage(Some(u));
            self.usage.merge_from(&parsed);
            events.push(StreamEvent::Usage(self.usage.clone()));
        }

        if let Some(cand) = obj
            .get("candidates")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
        {
            if let Some(parts) = cand
                .get("content")
                .and_then(|c| c.get("parts"))
                .and_then(Value::as_array)
            {
                for part in parts {
                    let thought_sig = part
                        .get("thoughtSignature")
                        .or_else(|| part.get("thought_signature"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);

                    if let Some(fc) = part
                        .get("functionCall")
                        .or_else(|| part.get("function_call"))
                        .and_then(Value::as_object)
                    {
                        self.saw_tool = true;
                        let tidx = self.next_tool_index;
                        self.next_tool_index += 1;
                        let id = fc
                            .get("id")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .unwrap_or_else(|| next_synthetic_id("call"));
                        let name = fc
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let args_str = fc
                            .get("args")
                            .map(|a| serde_json::to_string(a).unwrap_or_else(|_| "{}".to_owned()))
                            .unwrap_or_else(|| "{}".to_owned());
                        events.push(StreamEvent::ToolCallStart {
                            index: tidx,
                            id,
                            name,
                            thought_signature: thought_sig,
                        });
                        events.push(StreamEvent::ToolCallArgsDelta {
                            index: tidx,
                            delta: args_str,
                        });
                        events.push(StreamEvent::ToolCallEnd { index: tidx });
                    } else if let Some(text) = part.get("text").and_then(Value::as_str) {
                        if part.get("thought").and_then(Value::as_bool) == Some(true) {
                            if !text.is_empty() {
                                events.push(StreamEvent::ThinkingDelta(text.to_owned()));
                            }
                            if let Some(sig) = thought_sig.filter(|s| !s.is_empty()) {
                                events.push(StreamEvent::ThinkingSignature(sig));
                            }
                        } else {
                            if !text.is_empty() {
                                events.push(StreamEvent::TextDelta(text.to_owned()));
                            }
                            if let Some(sig) = thought_sig.filter(|s| !s.is_empty()) {
                                events.push(StreamEvent::ThinkingSignature(sig));
                            }
                        }
                    } else if let Some(sig) = thought_sig.filter(|s| !s.is_empty()) {
                        events.push(StreamEvent::ThinkingSignature(sig));
                    }
                }
            }

            if let Some(fr) = cand.get("finishReason").and_then(Value::as_str)
                && !fr.is_empty()
            {
                self.stop_reason = Some(parse_gemini_finish_reason(Some(fr), self.saw_tool));
            }
        }

        events
    }

    pub fn finish(&mut self) -> Vec<StreamEvent> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;
        if self.started {
            vec![StreamEvent::Finish {
                reason: self.stop_reason.or(Some(if self.saw_tool {
                    StopReason::ToolUse
                } else {
                    StopReason::EndTurn
                })),
                usage: Some(self.usage.clone()),
            }]
        } else {
            Vec::new()
        }
    }
}

struct PendingGeminiTool {
    id: String,
    name: String,
    args_buf: String,
    thought_signature: Option<String>,
    emitted: bool,
}

pub struct GeminiStreamEmitter {
    ctx: RequestContext,
    model: String,
    emitted_any: bool,
    finished: bool,
    tools: HashMap<usize, PendingGeminiTool>,
    tool_order: Vec<usize>,
    usage: CanonicalUsage,
    stop_reason: StopReason,
}

impl GeminiStreamEmitter {
    pub fn new(ctx: RequestContext) -> Self {
        let model = ctx.model.clone();
        Self {
            ctx,
            model,
            emitted_any: false,
            finished: false,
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

    fn make_chunk(
        &self,
        parts: Vec<Value>,
        finish_reason: Option<&str>,
        include_usage: bool,
    ) -> Vec<u8> {
        let mut cand = Map::new();
        cand.insert(
            "content".to_owned(),
            json!({
                "role": "model",
                "parts": parts,
            }),
        );
        if let Some(fr) = finish_reason {
            cand.insert("finishReason".to_owned(), Value::String(fr.to_owned()));
        }
        cand.insert("index".to_owned(), json!(0));

        let mut root = Map::new();
        root.insert(
            "candidates".to_owned(),
            Value::Array(vec![Value::Object(cand)]),
        );
        if include_usage {
            root.insert("usageMetadata".to_owned(), format_gemini_usage(&self.usage));
        }
        root.insert(
            "modelVersion".to_owned(),
            Value::String(self.model_name().to_owned()),
        );
        format_sse_data(&Value::Object(root))
    }

    fn flush_tool(&mut self, index: usize) -> Result<Option<Value>, String> {
        let Some(tool) = self.tools.get_mut(&index) else {
            return Ok(None);
        };
        if tool.emitted {
            return Ok(None);
        }
        tool.emitted = true;
        let args = parse_tool_arguments_object(&tool.args_buf, &tool.name)?;
        let mut fc = Map::new();
        if !tool.id.is_empty() {
            fc.insert("id".to_owned(), Value::String(tool.id.clone()));
        }
        fc.insert("name".to_owned(), Value::String(tool.name.clone()));
        fc.insert("args".to_owned(), args);
        let mut p = Map::new();
        p.insert("functionCall".to_owned(), Value::Object(fc));
        if let Some(sig) = &tool.thought_signature {
            p.insert("thoughtSignature".to_owned(), Value::String(sig.clone()));
        }
        Ok(Some(Value::Object(p)))
    }

    pub fn emit(&mut self, event: StreamEvent) -> Result<Vec<Vec<u8>>, String> {
        let mut out = Vec::new();
        match event {
            StreamEvent::Start { model, usage, .. } => {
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
                if !text.is_empty() {
                    self.emitted_any = true;
                    out.push(self.make_chunk(vec![json!({ "text": text })], None, false));
                }
            }
            StreamEvent::ThinkingDelta(text) => {
                if !text.is_empty() {
                    self.emitted_any = true;
                    out.push(self.make_chunk(
                        vec![json!({ "text": text, "thought": true })],
                        None,
                        false,
                    ));
                }
            }
            StreamEvent::ThinkingSignature(sig) => {
                if !sig.is_empty() {
                    self.emitted_any = true;
                    out.push(self.make_chunk(
                        vec![json!({
                            "text": "",
                            "thought": true,
                            "thoughtSignature": sig,
                        })],
                        None,
                        false,
                    ));
                }
            }
            StreamEvent::ToolCallStart {
                index,
                id,
                name,
                thought_signature,
            } => {
                self.emitted_any = true;
                if !self.tools.contains_key(&index) {
                    self.tool_order.push(index);
                }
                self.tools.insert(
                    index,
                    PendingGeminiTool {
                        id,
                        name,
                        args_buf: String::new(),
                        thought_signature,
                        emitted: false,
                    },
                );
            }
            StreamEvent::ToolCallArgsDelta { index, delta } => {
                if let Some(tool) = self.tools.get_mut(&index) {
                    tool.args_buf.push_str(&delta);
                }
            }
            StreamEvent::ToolCallEnd { index } => {
                if let Some(part) = self.flush_tool(index)? {
                    self.emitted_any = true;
                    out.push(self.make_chunk(vec![part], None, false));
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
        if self.finished || !self.emitted_any {
            return Ok(Vec::new());
        }
        self.finalize()
    }

    fn finalize(&mut self) -> Result<Vec<Vec<u8>>, String> {
        self.finished = true;
        let mut remaining_parts = Vec::new();
        let order = self.tool_order.clone();
        for tidx in order {
            if let Some(part) = self.flush_tool(tidx)? {
                remaining_parts.push(part);
            }
        }
        let finish_reason = map_stop_reason_to_gemini(self.stop_reason);
        Ok(vec![self.make_chunk(
            remaining_parts,
            Some(finish_reason),
            true,
        )])
    }
}
