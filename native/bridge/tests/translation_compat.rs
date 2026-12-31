use std::collections::HashSet;

use serde_json::{Value, json};

use kettu_protocol_bridge::translate::{
    Protocol, RequestContext, StreamTranslator, sanitize_schema_for_gemini,
    sanitize_tool_parameters_for_gemini, translate_non_stream_response, translate_request,
};

fn parse_sse_frames(chunks: &[Vec<u8>]) -> Vec<(Option<String>, Value)> {
    let raw: String = chunks
        .iter()
        .map(|c| String::from_utf8_lossy(c))
        .collect::<Vec<_>>()
        .join("");
    let normalized = raw.replace("\r\n", "\n");
    let mut frames = Vec::new();
    for block in normalized.split("\n\n") {
        let block = block.trim();
        if block.is_empty() {
            continue;
        }
        let mut event = None;
        let mut data_lines = Vec::new();
        for line in block.lines() {
            if let Some(ev) = line.strip_prefix("event:") {
                event = Some(ev.trim().to_owned());
            } else if let Some(d) = line.strip_prefix("data:") {
                data_lines.push(d.trim().to_owned());
            }
        }
        if data_lines.is_empty() {
            continue;
        }
        let joined = data_lines.join("\n");
        if joined == "[DONE]" {
            continue;
        }
        let parsed: Value = serde_json::from_str(&joined)
            .unwrap_or_else(|e| panic!("invalid SSE JSON frame {joined:?}: {e}"));
        frames.push((event, parsed));
    }
    frames
}

fn translate_req_json(from: Protocol, to: Protocol, model: &str, body: &Value) -> Value {
    let raw = serde_json::to_vec(body).unwrap();
    let out = translate_request(from, to, model, &raw, false).unwrap();
    serde_json::from_slice(&out).unwrap()
}

fn translate_resp_json(
    upstream: Protocol,
    agent: Protocol,
    ctx: &RequestContext,
    body: &Value,
) -> Value {
    let raw = serde_json::to_vec(body).unwrap();
    let out = translate_non_stream_response(upstream, agent, ctx, &raw).unwrap();
    serde_json::from_slice(&out).unwrap()
}

fn assert_valid_gemini_schema_tree(val: &Value, path: &str) {
    let allowed_keys: HashSet<&str> = [
        "type",
        "format",
        "description",
        "nullable",
        "enum",
        "items",
        "properties",
        "required",
        "anyOf",
        "minimum",
        "maximum",
        "minItems",
        "maxItems",
    ]
    .into_iter()
    .collect();

    let obj = val
        .as_object()
        .unwrap_or_else(|| panic!("schema node at {path} must be an object: {val}"));

    for key in obj.keys() {
        assert!(
            allowed_keys.contains(key.as_str()),
            "forbidden/dangling Gemini schema key {key:?} at {path}: {val}"
        );
    }

    if let Some(t) = obj.get("type").and_then(Value::as_str) {
        assert!(
            matches!(
                t,
                "STRING" | "NUMBER" | "INTEGER" | "BOOLEAN" | "ARRAY" | "OBJECT"
            ),
            "invalid Gemini schema type {t:?} at {path}"
        );
        assert!(
            !obj.contains_key("anyOf"),
            "Gemini schema node at {path} must not combine `type` and `anyOf`: {val}"
        );
        if t == "ARRAY" {
            let items = obj
                .get("items")
                .unwrap_or_else(|| panic!("ARRAY schema at {path} missing `items`: {val}"));
            assert_valid_gemini_schema_tree(items, &format!("{path}.items"));
        }
        if let Some(enum_vals) = obj.get("enum").and_then(Value::as_array) {
            assert_eq!(t, "STRING", "enum only valid for STRING at {path}: {val}");
            for (i, item) in enum_vals.iter().enumerate() {
                assert!(
                    item.is_string(),
                    "non-string enum item at {path}.enum[{i}]: {item}"
                );
            }
        }
    } else {
        assert!(
            obj.get("anyOf").and_then(Value::as_array).is_some(),
            "schema node at {path} must have either `type` or `anyOf`: {val}"
        );
    }

    if let Some(props) = obj.get("properties").and_then(Value::as_object) {
        for (pk, pv) in props {
            assert_valid_gemini_schema_tree(pv, &format!("{path}.properties.{pk}"));
        }
        if let Some(req) = obj.get("required").and_then(Value::as_array) {
            for r in req {
                let key = r.as_str().expect("required entry must be string");
                assert!(
                    props.contains_key(key),
                    "dangling required key {key:?} not in properties at {path}: {val}"
                );
            }
        }
    } else {
        assert!(
            !obj.contains_key("required"),
            "dangling `required` without `properties` at {path}: {val}"
        );
    }

    if let Some(variants) = obj.get("anyOf").and_then(Value::as_array) {
        for (i, variant) in variants.iter().enumerate() {
            assert_valid_gemini_schema_tree(variant, &format!("{path}.anyOf[{i}]"));
        }
    }
}

// ============================================================================
// 1. Gemini -> Claude thinking budget & sampling parameters compatibility
// ============================================================================

#[test]
fn test_gemini_to_claude_thinking_budget_zero_disables_thinking() {
    let gemini_req = json!({
        "contents": [{"role": "user", "parts": [{"text": "hello"}]}],
        "generationConfig": {
            "maxOutputTokens": 2048,
            "temperature": 0.4,
            "topP": 0.9,
            "topK": 40,
            "thinkingConfig": {
                "thinkingBudget": 0
            }
        }
    });

    let claude = translate_req_json(
        Protocol::Gemini,
        Protocol::Claude,
        "claude-sonnet-4-5",
        &gemini_req,
    );

    assert_eq!(claude["thinking"]["type"], "disabled");
    assert!(claude["thinking"].get("budget_tokens").is_none());
    assert_eq!(claude["max_tokens"], 2048);
    assert_eq!(claude["temperature"], 0.4);
    // Claude 4.x rejects specifying both temperature and top_p together.
    assert!(claude.get("top_p").is_none());
    assert_eq!(claude["top_k"], 40);

    // When temperature is absent and thinking is disabled, top_p is preserved.
    let gemini_top_p_only = json!({
        "contents": [{"role": "user", "parts": [{"text": "hello"}]}],
        "generationConfig": {
            "topP": 0.85,
            "thinkingConfig": { "thinkingLevel": "NONE" }
        }
    });
    let claude2 = translate_req_json(
        Protocol::Gemini,
        Protocol::Claude,
        "claude-sonnet-4-5",
        &gemini_top_p_only,
    );
    assert_eq!(claude2["thinking"]["type"], "disabled");
    assert_eq!(claude2["top_p"], 0.85);
    assert!(claude2.get("temperature").is_none());
}

#[test]
fn test_gemini_to_claude_thinking_enabled_bounds_and_sampling_cleanup() {
    // Sub-minimum budget (512) clamped up to 1024; incompatible temperature/top_p/top_k removed.
    let low_budget = json!({
        "contents": [{"role": "user", "parts": [{"text": "solve"}]}],
        "generationConfig": {
            "maxOutputTokens": 4096,
            "temperature": 0.7,
            "topP": 0.8,
            "topK": 32,
            "thinkingConfig": { "thinkingBudget": 512 }
        }
    });
    let out1 = translate_req_json(
        Protocol::Gemini,
        Protocol::Claude,
        "claude-sonnet-4-5",
        &low_budget,
    );
    assert_eq!(out1["thinking"]["type"], "enabled");
    let b1 = out1["thinking"]["budget_tokens"].as_u64().unwrap();
    let m1 = out1["max_tokens"].as_u64().unwrap();
    assert_eq!(b1, 1024);
    assert_eq!(m1, 4096);
    assert!(1024 <= b1 && b1 < m1);
    assert!(out1.get("temperature").is_none());
    assert!(out1.get("top_p").is_none());
    assert!(out1.get("top_k").is_none());

    // budget == maxOutputTokens -> max_tokens raised strictly above budget.
    let equal_budget = json!({
        "contents": [{"role": "user", "parts": [{"text": "solve"}]}],
        "generationConfig": {
            "maxOutputTokens": 4096,
            "thinkingConfig": { "thinkingBudget": 4096 }
        }
    });
    let out2 = translate_req_json(
        Protocol::Gemini,
        Protocol::Claude,
        "claude-sonnet-4-5",
        &equal_budget,
    );
    let b2 = out2["thinking"]["budget_tokens"].as_u64().unwrap();
    let m2 = out2["max_tokens"].as_u64().unwrap();
    assert_eq!(b2, 4096);
    assert!(1024 <= b2 && b2 < m2);

    // budget > small maxOutputTokens (512) -> max_tokens raised strictly above budget.
    let tiny_max = json!({
        "contents": [{"role": "user", "parts": [{"text": "solve"}]}],
        "generationConfig": {
            "maxOutputTokens": 512,
            "thinkingConfig": { "thinkingBudget": 2048 }
        }
    });
    let out3 = translate_req_json(
        Protocol::Gemini,
        Protocol::Claude,
        "claude-sonnet-4-5",
        &tiny_max,
    );
    let b3 = out3["thinking"]["budget_tokens"].as_u64().unwrap();
    let m3 = out3["max_tokens"].as_u64().unwrap();
    assert_eq!(b3, 2048);
    assert!(1024 <= b3 && b3 < m3);

    // Large budget (16384) with no explicit maxOutputTokens -> max_tokens raised above 16384.
    let large_budget = json!({
        "contents": [{"role": "user", "parts": [{"text": "deep reason"}]}],
        "generationConfig": {
            "thinkingConfig": { "thinkingBudget": 16384 }
        }
    });
    let out4 = translate_req_json(
        Protocol::Gemini,
        Protocol::Claude,
        "claude-sonnet-4-5",
        &large_budget,
    );
    let b4 = out4["thinking"]["budget_tokens"].as_u64().unwrap();
    let m4 = out4["max_tokens"].as_u64().unwrap();
    assert_eq!(b4, 16384);
    assert!(1024 <= b4 && b4 < m4);

    // Gemini dynamic thinking (-1) enables Claude thinking with valid bounds and strips sampling.
    let dynamic_thinking = json!({
        "contents": [{"role": "user", "parts": [{"text": "dynamic"}]}],
        "generationConfig": {
            "temperature": 1.5,
            "topP": 0.9,
            "thinkingConfig": { "thinkingBudget": -1 }
        }
    });
    let out5 = translate_req_json(
        Protocol::Gemini,
        Protocol::Claude,
        "claude-sonnet-4-5",
        &dynamic_thinking,
    );
    assert_eq!(out5["thinking"]["type"], "enabled");
    let b5 = out5["thinking"]["budget_tokens"].as_u64().unwrap();
    let m5 = out5["max_tokens"].as_u64().unwrap();
    assert!(1024 <= b5 && b5 < m5);
    assert!(out5.get("temperature").is_none());
    assert!(out5.get("top_p").is_none());

    // Forced tool choice (ANY) is incompatible with Claude extended thinking.
    let forced_tool = json!({
        "contents": [{"role": "user", "parts": [{"text": "call tool"}]}],
        "tools": [{"functionDeclarations": [{"name": "ping", "parameters": {"type": "OBJECT"}}]}],
        "toolConfig": {"functionCallingConfig": {"mode": "ANY"}},
        "generationConfig": {
            "thinkingConfig": { "thinkingBudget": 2048 }
        }
    });
    let out6 = translate_req_json(
        Protocol::Gemini,
        Protocol::Claude,
        "claude-sonnet-4-5",
        &forced_tool,
    );
    assert!(out6.get("thinking").is_none());
    assert_eq!(out6["tool_choice"]["type"], "any");
}

#[test]
fn test_claude_disabled_thinking_to_gemini_omits_include_thoughts() {
    let claude_req = json!({
        "model": "gemini-2.5-pro",
        "max_tokens": 1024,
        "thinking": { "type": "disabled" },
        "messages": [{"role": "user", "content": "hi"}]
    });
    let gemini = translate_req_json(
        Protocol::Claude,
        Protocol::Gemini,
        "gemini-2.5-pro",
        &claude_req,
    );
    assert_eq!(
        gemini["generationConfig"]["thinkingConfig"]["thinkingBudget"],
        0
    );
    assert!(
        gemini["generationConfig"]["thinkingConfig"]
            .get("includeThoughts")
            .is_none()
    );
}

// ============================================================================
// 2. Tool call round-trip images in tool results
// ============================================================================

#[test]
fn test_claude_tool_result_images_preserved_across_all_upstreams() {
    let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let jpeg_b64 = "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8UHRofHh0a";

    let claude_req = json!({
        "model": "test-model",
        "max_tokens": 1024,
        "messages": [
            {"role": "user", "content": "Take two screenshots"},
            {
                "role": "assistant",
                "content": [
                    {"type": "tool_use", "id": "toolu_1", "name": "screenshot", "input": {"tab": 1}},
                    {"type": "tool_use", "id": "toolu_2", "name": "screenshot", "input": {"tab": 2}}
                ]
            },
            {
                "role": "user",
                "content": [
                    {
                        "type": "tool_result",
                        "tool_use_id": "toolu_1",
                        "content": [
                            {"type": "text", "text": "Captured tab 1"},
                            {
                                "type": "image",
                                "source": {
                                    "type": "base64",
                                    "media_type": "image/png",
                                    "data": png_b64
                                }
                            }
                        ]
                    },
                    {
                        "type": "tool_result",
                        "tool_use_id": "toolu_2",
                        "content": [
                            {
                                "type": "image",
                                "source": {
                                    "type": "base64",
                                    "media_type": "image/jpeg",
                                    "data": jpeg_b64
                                }
                            }
                        ]
                    }
                ]
            }
        ]
    });

    // Claude -> Gemini: images preserved in functionResponse.parts[].inlineData
    let gemini = translate_req_json(
        Protocol::Claude,
        Protocol::Gemini,
        "gemini-2.5-pro",
        &claude_req,
    );
    let user_parts = gemini["contents"][2]["parts"].as_array().unwrap();
    assert_eq!(user_parts.len(), 2);
    assert_eq!(
        user_parts[0]["functionResponse"]["response"]["result"],
        "Captured tab 1"
    );
    assert_eq!(
        user_parts[0]["functionResponse"]["parts"][0]["inlineData"]["mimeType"],
        "image/png"
    );
    assert_eq!(
        user_parts[0]["functionResponse"]["parts"][0]["inlineData"]["data"],
        png_b64
    );
    assert_eq!(
        user_parts[1]["functionResponse"]["parts"][0]["inlineData"]["mimeType"],
        "image/jpeg"
    );
    assert_eq!(
        user_parts[1]["functionResponse"]["parts"][0]["inlineData"]["data"],
        jpeg_b64
    );

    // Claude -> OpenAI Responses: images preserved in function_call_output.output[] as input_image
    let responses = translate_req_json(
        Protocol::Claude,
        Protocol::OpenAIResponse,
        "gpt-5",
        &claude_req,
    );
    let outputs: Vec<&Value> = responses["input"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["type"] == "function_call_output")
        .collect();
    assert_eq!(outputs.len(), 2);
    let out0_arr = outputs[0]["output"].as_array().unwrap();
    assert_eq!(out0_arr[0]["type"], "input_text");
    assert_eq!(out0_arr[0]["text"], "Captured tab 1");
    assert_eq!(out0_arr[1]["type"], "input_image");
    assert_eq!(
        out0_arr[1]["image_url"],
        format!("data:image/png;base64,{png_b64}")
    );
    let out1_arr = outputs[1]["output"].as_array().unwrap();
    assert_eq!(out1_arr.len(), 1);
    assert_eq!(out1_arr[0]["type"], "input_image");
    assert_eq!(
        out1_arr[0]["image_url"],
        format!("data:image/jpeg;base64,{jpeg_b64}")
    );

    // Claude -> OpenAI Chat: both `role: "tool"` messages remain contiguous right after assistant,
    // followed by a `role: "user"` message carrying both `image_url` blocks.
    let openai = translate_req_json(Protocol::Claude, Protocol::OpenAI, "gpt-4o", &claude_req);
    let msgs = openai["messages"].as_array().unwrap();
    assert_eq!(msgs[0]["role"], "user");
    assert_eq!(msgs[1]["role"], "assistant");
    assert_eq!(msgs[2]["role"], "tool");
    assert_eq!(msgs[2]["tool_call_id"], "toolu_1");
    assert_eq!(msgs[2]["content"], "Captured tab 1");
    assert_eq!(msgs[3]["role"], "tool");
    assert_eq!(msgs[3]["tool_call_id"], "toolu_2");
    assert!(msgs[3]["content"].is_string());
    assert_eq!(msgs[4]["role"], "user");
    let img_parts = msgs[4]["content"].as_array().unwrap();
    assert_eq!(img_parts.len(), 2);
    assert_eq!(img_parts[0]["type"], "image_url");
    assert_eq!(
        img_parts[0]["image_url"]["url"],
        format!("data:image/png;base64,{png_b64}")
    );
    assert_eq!(img_parts[1]["type"], "image_url");
    assert_eq!(
        img_parts[1]["image_url"]["url"],
        format!("data:image/jpeg;base64,{jpeg_b64}")
    );
}

#[test]
fn test_responses_and_gemini_tool_result_images_round_trip_to_claude_and_openai() {
    let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

    // OpenAI Responses -> Claude & Gemini
    let resp_req = json!({
        "model": "claude-sonnet-4",
        "input": [
            {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "Inspect UI"}]},
            {"type": "function_call", "call_id": "call_ui_1", "name": "capture_ui", "arguments": "{}"},
            {
                "type": "function_call_output",
                "call_id": "call_ui_1",
                "output": [
                    {"type": "input_text", "text": "UI captured"},
                    {"type": "input_image", "image_url": format!("data:image/png;base64,{png_b64}")}
                ]
            }
        ]
    });

    let claude = translate_req_json(
        Protocol::OpenAIResponse,
        Protocol::Claude,
        "claude-sonnet-4",
        &resp_req,
    );
    let tr = &claude["messages"][2]["content"][0];
    assert_eq!(tr["type"], "tool_result");
    assert_eq!(tr["tool_use_id"], "call_ui_1");
    let tr_content = tr["content"].as_array().unwrap();
    assert_eq!(tr_content[0]["type"], "text");
    assert_eq!(tr_content[0]["text"], "UI captured");
    assert_eq!(tr_content[1]["type"], "image");
    assert_eq!(tr_content[1]["source"]["type"], "base64");
    assert_eq!(tr_content[1]["source"]["media_type"], "image/png");
    assert_eq!(tr_content[1]["source"]["data"], png_b64);

    let gemini = translate_req_json(
        Protocol::OpenAIResponse,
        Protocol::Gemini,
        "gemini-2.5-pro",
        &resp_req,
    );
    let fr = &gemini["contents"][2]["parts"][0]["functionResponse"];
    assert_eq!(fr["name"], "capture_ui");
    assert_eq!(fr["parts"][0]["inlineData"]["mimeType"], "image/png");
    assert_eq!(fr["parts"][0]["inlineData"]["data"], png_b64);

    // Gemini multimodal functionResponse -> Claude & Responses & OpenAI Chat
    let gemini_req = json!({
        "contents": [
            {"role": "user", "parts": [{"text": "Inspect UI"}]},
            {"role": "model", "parts": [{"functionCall": {"id": "call_g1", "name": "capture_ui", "args": {}}}]},
            {
                "role": "user",
                "parts": [{
                    "functionResponse": {
                        "id": "call_g1",
                        "name": "capture_ui",
                        "response": {"result": "ok"},
                        "parts": [{
                            "inlineData": {
                                "mimeType": "image/webp",
                                "data": png_b64
                            }
                        }]
                    }
                }]
            }
        ]
    });

    let gem_to_claude = translate_req_json(
        Protocol::Gemini,
        Protocol::Claude,
        "claude-sonnet-4",
        &gemini_req,
    );
    let g2c_content = gem_to_claude["messages"][2]["content"][0]["content"]
        .as_array()
        .unwrap();
    assert_eq!(g2c_content[1]["type"], "image");
    assert_eq!(g2c_content[1]["source"]["media_type"], "image/webp");
    assert_eq!(g2c_content[1]["source"]["data"], png_b64);

    let gem_to_resp = translate_req_json(
        Protocol::Gemini,
        Protocol::OpenAIResponse,
        "gpt-5",
        &gemini_req,
    );
    let g2r_out = gem_to_resp["input"][2]["output"].as_array().unwrap();
    assert_eq!(g2r_out[1]["type"], "input_image");
    assert_eq!(
        g2r_out[1]["image_url"],
        format!("data:image/webp;base64,{png_b64}")
    );

    let gem_to_oai = translate_req_json(Protocol::Gemini, Protocol::OpenAI, "gpt-4o", &gemini_req);
    assert_eq!(gem_to_oai["messages"][2]["role"], "tool");
    assert_eq!(gem_to_oai["messages"][3]["role"], "user");
    assert_eq!(
        gem_to_oai["messages"][3]["content"][0]["image_url"]["url"],
        format!("data:image/webp;base64,{png_b64}")
    );

    // OpenAI Chat multimodal `role: "tool"` -> Claude, Gemini, and OpenAI Responses
    let openai_tool_img_req = json!({
        "model": "test-model",
        "messages": [
            {"role": "user", "content": "Capture screen"},
            {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_oai_1",
                    "type": "function",
                    "function": {"name": "capture_ui", "arguments": "{}"}
                }]
            },
            {
                "role": "tool",
                "tool_call_id": "call_oai_1",
                "content": [
                    {"type": "text", "text": "Captured"},
                    {"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{png_b64}")}}
                ]
            }
        ]
    });
    let o2c = translate_req_json(
        Protocol::OpenAI,
        Protocol::Claude,
        "claude-sonnet-4",
        &openai_tool_img_req,
    );
    assert_eq!(
        o2c["messages"][2]["content"][0]["content"][1]["source"]["data"],
        png_b64
    );
    let o2g = translate_req_json(
        Protocol::OpenAI,
        Protocol::Gemini,
        "gemini-2.5-pro",
        &openai_tool_img_req,
    );
    assert_eq!(
        o2g["contents"][2]["parts"][0]["functionResponse"]["parts"][0]["inlineData"]["data"],
        png_b64
    );
    let o2r = translate_req_json(
        Protocol::OpenAI,
        Protocol::OpenAIResponse,
        "gpt-5",
        &openai_tool_img_req,
    );
    assert_eq!(
        o2r["input"][2]["output"][1]["image_url"],
        format!("data:image/png;base64,{png_b64}")
    );
}

// ============================================================================
// 3. Tool schema cleaning ($defs/$ref/oneOf/allOf/unsupported keywords)
// ============================================================================

#[test]
fn test_gemini_schema_sanitization_resolves_defs_ref_allof_oneof_and_strips_dangling() {
    let complex_schema = json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$id": "https://example.com/tool.schema.json",
        "type": "object",
        "additionalProperties": false,
        "$defs": {
            "Operator": {
                "oneOf": [
                    { "const": "eq" },
                    { "const": "ne" },
                    { "type": "null" }
                ]
            },
            "FilterBase": {
                "type": "object",
                "properties": {
                    "field": { "type": "string", "format": "uuid", "minLength": 1 }
                }
            },
            "Filter": {
                "allOf": [
                    { "$ref": "#/$defs/FilterBase" },
                    {
                        "type": "object",
                        "properties": {
                            "op": { "$ref": "#/$defs/Operator" },
                            "value": {
                                "oneOf": [
                                    { "type": "string" },
                                    { "type": "integer", "minimum": 0 },
                                    { "type": "null" }
                                ]
                            }
                        },
                        "required": ["field", "op"]
                    }
                ]
            },
            "TreeNode": {
                "type": "object",
                "properties": {
                    "label": { "type": "string" },
                    "children": {
                        "type": "array",
                        "items": { "$ref": "#/$defs/TreeNode" }
                    }
                },
                "required": ["label"]
            }
        },
        "properties": {
            "filter": {
                "$ref": "#/$defs/Filter",
                "description": "Primary search filter"
            },
            "tree": { "$ref": "#/$defs/TreeNode" },
            "broken_ref": { "$ref": "#/$defs/NonExistent", "description": "Fallback node" },
            "tags": { "type": "array", "uniqueItems": true },
            "tuple": {
                "type": "array",
                "prefixItems": [
                    { "type": "string" },
                    { "type": "number", "exclusiveMinimum": 0 }
                ]
            },
            "version": { "const": 2 },
            "priority": { "type": "integer", "enum": [1, 2, 3] },
            "created_at": { "type": "string", "format": "date-time" },
            "homepage": { "type": "string", "format": "uri" }
        },
        "required": ["filter", "non_existent_required_field"],
        "not": { "required": ["tree"] }
    });

    let sanitized = sanitize_tool_parameters_for_gemini(&complex_schema);
    assert_valid_gemini_schema_tree(&sanitized, "root");

    // Verify no $defs, $ref, allOf, oneOf, additionalProperties, not, uniqueItems remain.
    let serialized = serde_json::to_string(&sanitized).unwrap();
    for forbidden in [
        "$defs",
        "$ref",
        "allOf",
        "oneOf",
        "additionalProperties",
        "uniqueItems",
        "prefixItems",
        "exclusiveMinimum",
        "non_existent_required_field",
    ] {
        assert!(
            !serialized.contains(forbidden),
            "sanitized schema still contains {forbidden:?}: {serialized}"
        );
    }

    // Verify $ref + allOf merged Filter cleanly and preserved sibling description.
    let filter = &sanitized["properties"]["filter"];
    assert_eq!(filter["type"], "OBJECT");
    assert_eq!(filter["description"], "Primary search filter");
    assert_eq!(filter["properties"]["field"]["type"], "STRING");
    assert!(filter["properties"]["field"].get("format").is_none()); // uuid stripped
    assert_eq!(filter["properties"]["op"]["type"], "STRING");
    assert_eq!(filter["properties"]["op"]["enum"], json!(["eq", "ne"]));
    assert_eq!(filter["properties"]["op"]["nullable"], true);
    assert_eq!(filter["required"], json!(["field", "op"]));

    // Multi-branch oneOf with null converted to anyOf + nullable (no NULL branch).
    let value_schema = &filter["properties"]["value"];
    assert_eq!(value_schema["nullable"], true);
    assert_eq!(value_schema["anyOf"].as_array().unwrap().len(), 2);

    // Recursive TreeNode terminated without dangling $ref.
    assert_eq!(sanitized["properties"]["tree"]["type"], "OBJECT");
    assert_eq!(
        sanitized["properties"]["tree"]["properties"]["children"]["items"]["type"],
        "OBJECT"
    );

    // Missing `items` on array got valid default items.
    assert_eq!(sanitized["properties"]["tags"]["type"], "ARRAY");
    assert_eq!(sanitized["properties"]["tags"]["items"]["type"], "STRING");

    // Valid date-time format preserved; unsupported uri format stripped.
    assert_eq!(sanitized["properties"]["created_at"]["format"], "date-time");
    assert!(sanitized["properties"]["homepage"].get("format").is_none());

    // Non-string const/enum do not emit invalid Gemini string-only `enum`.
    assert_eq!(sanitized["properties"]["version"]["type"], "INTEGER");
    assert!(sanitized["properties"]["version"].get("enum").is_none());
    assert_eq!(sanitized["properties"]["priority"]["type"], "INTEGER");
    assert!(sanitized["properties"]["priority"].get("enum").is_none());

    // Dangling required key filtered out, valid required key kept.
    assert_eq!(sanitized["required"], json!(["filter"]));
}

#[test]
fn test_gemini_tool_declaration_flattens_root_oneof_to_object() {
    let claude_req = json!({
        "model": "gemini-2.5-pro",
        "max_tokens": 1024,
        "tools": [{
            "name": "query_items",
            "description": "Query by id or name",
            "input_schema": {
                "oneOf": [
                    {
                        "type": "object",
                        "properties": {
                            "mode": { "const": "by_id" },
                            "id": { "type": "string" }
                        },
                        "required": ["mode", "id"]
                    },
                    {
                        "type": "object",
                        "properties": {
                            "mode": { "const": "by_name" },
                            "name": { "type": "string" }
                        },
                        "required": ["mode", "name"]
                    }
                ]
            }
        }],
        "messages": [{"role": "user", "content": "find item"}]
    });

    let gemini = translate_req_json(
        Protocol::Claude,
        Protocol::Gemini,
        "gemini-2.5-pro",
        &claude_req,
    );
    let params = &gemini["tools"][0]["functionDeclarations"][0]["parameters"];
    assert_valid_gemini_schema_tree(params, "tool.parameters");
    assert_eq!(params["type"], "OBJECT");
    assert!(params["properties"].get("mode").is_some());
    assert!(params["properties"].get("id").is_some());
    assert!(params["properties"].get("name").is_some());
    // Only keys required in ALL branches stay required.
    assert_eq!(params["required"], json!(["mode"]));

    // Direct sanitize_schema_for_gemini on non-root type array preserves anyOf + nullable.
    let multi_type = sanitize_schema_for_gemini(&json!({ "type": ["string", "integer", "null"] }));
    assert_valid_gemini_schema_tree(&multi_type, "multi_type");
    assert_eq!(multi_type["nullable"], true);
    assert_eq!(multi_type["anyOf"].as_array().unwrap().len(), 2);
}

// ============================================================================
// 4. Multi-turn functionCall thoughtSignature preservation (stateless, standard)
// ============================================================================

#[test]
fn test_multi_turn_thought_signature_claude_gemini_non_stream_and_stream() {
    let real_sig_1 = "AENu2_REAL_GEMINI_SIG_TURN1_XYZ==";
    let real_sig_2 = "AENu2_REAL_GEMINI_SIG_TURN1_SECOND==";

    // --- Non-stream round trip (parallel calls with distinct real signatures) ---
    let gemini_resp = json!({
        "responseId": "resp_g1",
        "modelVersion": "gemini-3-pro-preview",
        "candidates": [{
            "index": 0,
            "finishReason": "STOP",
            "content": {
                "role": "model",
                "parts": [
                    {
                        "functionCall": {
                            "id": "call_read_1",
                            "name": "Read",
                            "args": { "path": "Cargo.toml" }
                        },
                        "thoughtSignature": real_sig_1
                    },
                    {
                        "functionCall": {
                            "id": "call_stat_2",
                            "name": "Stat",
                            "args": { "path": "README.md" }
                        },
                        "thoughtSignature": real_sig_2
                    }
                ]
            }
        }],
        "usageMetadata": { "promptTokenCount": 10, "candidatesTokenCount": 8, "totalTokenCount": 18 }
    });

    let ctx = RequestContext {
        model: "gemini-3-pro-preview".to_owned(),
        ..RequestContext::default()
    };
    let claude_resp = translate_resp_json(Protocol::Gemini, Protocol::Claude, &ctx, &gemini_resp);
    let content = claude_resp["content"].as_array().unwrap();
    // Standard Claude thinking blocks carry signatures; tool_use names & inputs are untouched.
    assert_eq!(content[0]["type"], "thinking");
    assert_eq!(content[0]["signature"], real_sig_1);
    assert_eq!(content[1]["type"], "tool_use");
    assert_eq!(content[1]["name"], "Read");
    assert_eq!(content[1]["input"], json!({ "path": "Cargo.toml" }));
    assert_eq!(content[2]["type"], "thinking");
    assert_eq!(content[2]["signature"], real_sig_2);
    assert_eq!(content[3]["type"], "tool_use");
    assert_eq!(content[3]["name"], "Stat");
    assert_eq!(content[3]["input"], json!({ "path": "README.md" }));

    // Turn 2: Claude echoes assistant content verbatim + tool results -> Gemini restores signatures!
    let turn2_claude = json!({
        "model": "gemini-3-pro-preview",
        "max_tokens": 1024,
        "messages": [
            { "role": "user", "content": "Inspect files" },
            { "role": "assistant", "content": content },
            {
                "role": "user",
                "content": [
                    { "type": "tool_result", "tool_use_id": "call_read_1", "content": "[package]" },
                    { "type": "tool_result", "tool_use_id": "call_stat_2", "content": "1234 bytes" }
                ]
            }
        ]
    });
    let turn2_gemini = translate_req_json(
        Protocol::Claude,
        Protocol::Gemini,
        "gemini-3-pro-preview",
        &turn2_claude,
    );
    let model_parts = turn2_gemini["contents"][1]["parts"].as_array().unwrap();
    assert_eq!(model_parts.len(), 2);
    assert_eq!(model_parts[0]["functionCall"]["name"], "Read");
    assert_eq!(model_parts[0]["thoughtSignature"], real_sig_1);
    assert_eq!(model_parts[1]["functionCall"]["name"], "Stat");
    assert_eq!(model_parts[1]["thoughtSignature"], real_sig_2);

    // --- Streaming round trip (Gemini -> Claude SSE -> Turn 2 Gemini) ---
    let mut translator = StreamTranslator::new(Protocol::Gemini, Protocol::Claude, ctx);
    let mut chunks = Vec::new();
    chunks.extend(
        translator
            .push_frame(
                None,
                &json!({
                    "candidates": [{
                        "index": 0,
                        "content": {
                            "role": "model",
                            "parts": [
                                { "text": "Inspecting file...", "thought": true },
                                {
                                    "functionCall": {
                                        "id": "call_stream_1",
                                        "name": "Read",
                                        "args": { "path": "src/lib.rs" }
                                    },
                                    "thoughtSignature": real_sig_1
                                }
                            ]
                        },
                        "finishReason": "STOP"
                    }],
                    "usageMetadata": { "promptTokenCount": 5, "candidatesTokenCount": 4, "totalTokenCount": 9 }
                }),
            )
            .unwrap(),
    );
    chunks.extend(translator.finish().unwrap());

    let frames = parse_sse_frames(&chunks);
    let mut rebuilt_content: Vec<Value> = Vec::new();
    let mut active_sig = String::new();
    let mut active_thinking = String::new();
    let mut active_tool: Option<(String, String, String)> = None;

    for (ev, data) in frames {
        match ev.as_deref() {
            Some("content_block_start") => {
                let cb = &data["content_block"];
                match cb["type"].as_str() {
                    Some("thinking") => {
                        active_thinking.clear();
                        active_sig.clear();
                    }
                    Some("tool_use") => {
                        active_tool = Some((
                            cb["id"].as_str().unwrap().to_owned(),
                            cb["name"].as_str().unwrap().to_owned(),
                            String::new(),
                        ));
                    }
                    _ => {}
                }
            }
            Some("content_block_delta") => match data["delta"]["type"].as_str() {
                Some("thinking_delta") => {
                    active_thinking.push_str(data["delta"]["thinking"].as_str().unwrap());
                }
                Some("signature_delta") => {
                    active_sig.push_str(data["delta"]["signature"].as_str().unwrap());
                }
                Some("input_json_delta") => {
                    if let Some((_, _, buf)) = &mut active_tool {
                        buf.push_str(data["delta"]["partial_json"].as_str().unwrap());
                    }
                }
                _ => {}
            },
            Some("content_block_stop") => {
                if let Some((id, name, args)) = active_tool.take() {
                    rebuilt_content.push(json!({
                        "type": "tool_use",
                        "id": id,
                        "name": name,
                        "input": serde_json::from_str::<Value>(&args).unwrap(),
                    }));
                } else if !active_thinking.is_empty() || !active_sig.is_empty() {
                    rebuilt_content.push(json!({
                        "type": "thinking",
                        "thinking": std::mem::take(&mut active_thinking),
                        "signature": std::mem::take(&mut active_sig),
                    }));
                }
            }
            _ => {}
        }
    }

    let turn2_stream_gemini = translate_req_json(
        Protocol::Claude,
        Protocol::Gemini,
        "gemini-3-pro-preview",
        &json!({
            "model": "gemini-3-pro-preview",
            "max_tokens": 1024,
            "messages": [
                { "role": "user", "content": "Read lib.rs" },
                { "role": "assistant", "content": rebuilt_content },
                { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "call_stream_1", "content": "pub mod translate;" }] }
            ]
        }),
    );
    let stream_model_parts = turn2_stream_gemini["contents"][1]["parts"]
        .as_array()
        .unwrap();
    let fc_part = stream_model_parts
        .iter()
        .find(|p| p.get("functionCall").is_some())
        .expect("functionCall part");
    assert_eq!(fc_part["functionCall"]["name"], "Read");
    assert_eq!(fc_part["thoughtSignature"], real_sig_1);
}

#[test]
fn test_multi_turn_thought_signature_responses_and_openai_chat() {
    let real_sig = "AENu2_REAL_SIG_CODEX_OPENAI==";

    // --- OpenAI Responses (Codex) streaming round trip including custom tool ---
    let mut ctx = RequestContext {
        model: "gemini-3-pro-preview".to_owned(),
        ..RequestContext::default()
    };
    ctx.custom_tool_names.insert("apply_patch".to_owned());

    let mut translator = StreamTranslator::new(Protocol::Gemini, Protocol::OpenAIResponse, ctx);
    let mut chunks = Vec::new();
    chunks.extend(
        translator
            .push_frame(
                None,
                &json!({
                    "candidates": [{
                        "index": 0,
                        "content": {
                            "role": "model",
                            "parts": [{
                                "functionCall": {
                                    "id": "call_patch_1",
                                    "name": "apply_patch",
                                    "args": { "input": "*** Begin Patch\n*** End Patch" }
                                },
                                "thoughtSignature": real_sig
                            }]
                        },
                        "finishReason": "STOP"
                    }]
                }),
            )
            .unwrap(),
    );
    chunks.extend(translator.finish().unwrap());

    let frames = parse_sse_frames(&chunks);
    let completed = frames
        .iter()
        .find(|(ev, _)| ev.as_deref() == Some("response.completed"))
        .map(|(_, d)| d)
        .expect("response.completed");
    let output_items = completed["response"]["output"].as_array().unwrap();
    assert_eq!(output_items[0]["type"], "reasoning");
    assert_eq!(output_items[0]["encrypted_content"], real_sig);
    assert_eq!(output_items[1]["type"], "custom_tool_call");
    assert_eq!(output_items[1]["name"], "apply_patch");

    // Turn 2: Codex sends reasoning + custom_tool_call + custom_tool_call_output back.
    let mut turn2_input = vec![
        json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "Patch file"}]}),
    ];
    turn2_input.extend(output_items.iter().cloned());
    turn2_input.push(json!({
        "type": "custom_tool_call_output",
        "call_id": "call_patch_1",
        "output": "Patched"
    }));
    let turn2_gemini = translate_req_json(
        Protocol::OpenAIResponse,
        Protocol::Gemini,
        "gemini-3-pro-preview",
        &json!({ "model": "gemini-3-pro-preview", "input": turn2_input }),
    );
    let model_parts = turn2_gemini["contents"][1]["parts"].as_array().unwrap();
    assert_eq!(model_parts.len(), 1);
    assert_eq!(model_parts[0]["functionCall"]["name"], "apply_patch");
    assert_eq!(model_parts[0]["thoughtSignature"], real_sig);

    // --- OpenAI Chat non-stream & stream round trip via extra_content.google.thought_signature ---
    let oai_ctx = RequestContext {
        model: "gemini-3-pro-preview".to_owned(),
        ..RequestContext::default()
    };
    let oai_resp = translate_resp_json(
        Protocol::Gemini,
        Protocol::OpenAI,
        &oai_ctx,
        &json!({
            "candidates": [{
                "index": 0,
                "finishReason": "STOP",
                "content": {
                    "role": "model",
                    "parts": [{
                        "functionCall": {
                            "id": "call_weather_1",
                            "name": "get_weather",
                            "args": { "city": "Tokyo" }
                        },
                        "thoughtSignature": real_sig
                    }]
                }
            }]
        }),
    );
    let tc = &oai_resp["choices"][0]["message"]["tool_calls"][0];
    assert_eq!(tc["function"]["name"], "get_weather");
    assert_eq!(tc["extra_content"]["google"]["thought_signature"], real_sig);

    let turn2_oai_to_gem = translate_req_json(
        Protocol::OpenAI,
        Protocol::Gemini,
        "gemini-3-pro-preview",
        &json!({
            "model": "gemini-3-pro-preview",
            "messages": [
                { "role": "user", "content": "Weather in Tokyo?" },
                oai_resp["choices"][0]["message"],
                { "role": "tool", "tool_call_id": "call_weather_1", "content": "20C Sunny" }
            ]
        }),
    );
    assert_eq!(
        turn2_oai_to_gem["contents"][1]["parts"][0]["thoughtSignature"],
        real_sig
    );

    // Streaming OpenAI Chat also carries extra_content.google.thought_signature on tool_calls delta.
    let mut oai_stream = StreamTranslator::new(Protocol::Gemini, Protocol::OpenAI, oai_ctx);
    let mut oai_chunks = Vec::new();
    oai_chunks.extend(
        oai_stream
            .push_frame(
                None,
                &json!({
                    "candidates": [{
                        "index": 0,
                        "content": {
                            "role": "model",
                            "parts": [{
                                "functionCall": { "id": "call_s1", "name": "get_weather", "args": { "city": "NYC" } },
                                "thoughtSignature": real_sig
                            }]
                        },
                        "finishReason": "STOP"
                    }]
                }),
            )
            .unwrap(),
    );
    oai_chunks.extend(oai_stream.finish().unwrap());
    let oai_frames = parse_sse_frames(&oai_chunks);
    let saw_sig = oai_frames.iter().any(|(_, d)| {
        d["choices"][0]["delta"]["tool_calls"][0]["extra_content"]["google"]["thought_signature"]
            == real_sig
    });
    assert!(saw_sig, "OpenAI Chat stream missing thought_signature");
}

#[test]
fn test_thought_signature_never_fabricated_and_never_leaks_across_users() {
    let ctx = RequestContext {
        model: "gemini-3-pro-preview".to_owned(),
        ..RequestContext::default()
    };

    // 1. Upstream returns NO thoughtSignature -> bridge MUST NOT fabricate one.
    let unsigned_gemini = json!({
        "candidates": [{
            "index": 0,
            "finishReason": "STOP",
            "content": {
                "role": "model",
                "parts": [{
                    "functionCall": { "id": "call_1", "name": "Read", "args": { "path": "a.txt" } }
                }]
            }
        }]
    });
    let claude_unsigned =
        translate_resp_json(Protocol::Gemini, Protocol::Claude, &ctx, &unsigned_gemini);
    assert_eq!(claude_unsigned["content"].as_array().unwrap().len(), 1);
    assert_eq!(claude_unsigned["content"][0]["type"], "tool_use");
    let claude_str = serde_json::to_string(&claude_unsigned).unwrap();
    assert!(!claude_str.contains("signature"));
    assert!(!claude_str.contains("skip_thought_signature_validator"));

    let turn2_unsigned = translate_req_json(
        Protocol::Claude,
        Protocol::Gemini,
        "gemini-3-pro-preview",
        &json!({
            "model": "gemini-3-pro-preview",
            "max_tokens": 1024,
            "messages": [
                { "role": "user", "content": "Read a.txt" },
                { "role": "assistant", "content": claude_unsigned["content"] },
                { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "call_1", "content": "ok" }] }
            ]
        }),
    );
    assert!(
        turn2_unsigned["contents"][1]["parts"][0]
            .get("thoughtSignature")
            .is_none()
    );

    // 2. Interleaved requests for User A (with signature) and User B (without signature) using
    // identical tool id, name, and arguments never leak state across users.
    let user_a_resp = translate_resp_json(
        Protocol::Gemini,
        Protocol::Claude,
        &ctx,
        &json!({
            "candidates": [{
                "index": 0,
                "finishReason": "STOP",
                "content": {
                    "role": "model",
                    "parts": [{
                        "functionCall": { "id": "call_same", "name": "Read", "args": { "path": "secret.txt" } },
                        "thoughtSignature": "USER_A_SECRET_SIG"
                    }]
                }
            }]
        }),
    );
    let user_b_turn2 = translate_req_json(
        Protocol::Claude,
        Protocol::Gemini,
        "gemini-3-pro-preview",
        &json!({
            "model": "gemini-3-pro-preview",
            "max_tokens": 1024,
            "messages": [
                { "role": "user", "content": "Read secret.txt" },
                { "role": "assistant", "content": [{ "type": "tool_use", "id": "call_same", "name": "Read", "input": { "path": "secret.txt" } }] },
                { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "call_same", "content": "ok" }] }
            ]
        }),
    );
    assert!(
        !serde_json::to_string(&user_b_turn2)
            .unwrap()
            .contains("USER_A_SECRET_SIG")
    );
    assert!(
        user_b_turn2["contents"][1]["parts"][0]
            .get("thoughtSignature")
            .is_none()
    );

    let user_a_turn2 = translate_req_json(
        Protocol::Claude,
        Protocol::Gemini,
        "gemini-3-pro-preview",
        &json!({
            "model": "gemini-3-pro-preview",
            "max_tokens": 1024,
            "messages": [
                { "role": "user", "content": "Read secret.txt" },
                { "role": "assistant", "content": user_a_resp["content"] },
                { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "call_same", "content": "ok" }] }
            ]
        }),
    );
    assert_eq!(
        user_a_turn2["contents"][1]["parts"][0]["thoughtSignature"],
        "USER_A_SECRET_SIG"
    );
}

#[test]
fn test_claude_stream_thinking_signature_round_trips_through_gemini() {
    let ctx = RequestContext {
        model: "claude-sonnet-4-5".to_owned(),
        ..RequestContext::default()
    };
    let mut translator = StreamTranslator::new(Protocol::Claude, Protocol::Gemini, ctx);
    let mut chunks = Vec::new();
    for (ev, payload) in [
        (
            "message_start",
            json!({
                "type": "message_start",
                "message": { "id": "msg_1", "model": "claude-sonnet-4-5", "usage": { "input_tokens": 10, "output_tokens": 0 } }
            }),
        ),
        (
            "content_block_start",
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "thinking", "thinking": "" } }),
        ),
        (
            "content_block_delta",
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "thinking_delta", "thinking": "Step 1. " } }),
        ),
        (
            "content_block_delta",
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "thinking_delta", "thinking": "Step 2." } }),
        ),
        (
            "content_block_delta",
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "signature_delta", "signature": "CLAUDE_REAL_SIG_123" } }),
        ),
        (
            "content_block_stop",
            json!({ "type": "content_block_stop", "index": 0 }),
        ),
        (
            "content_block_start",
            json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "tool_use", "id": "toolu_1", "name": "Read", "input": {} } }),
        ),
        (
            "content_block_delta",
            json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "input_json_delta", "partial_json": "{\"path\":\"a.rs\"}" } }),
        ),
        (
            "content_block_stop",
            json!({ "type": "content_block_stop", "index": 1 }),
        ),
        (
            "message_delta",
            json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" }, "usage": { "output_tokens": 12 } }),
        ),
        ("message_stop", json!({ "type": "message_stop" })),
    ] {
        chunks.extend(translator.push_frame(Some(ev), &payload).unwrap());
    }
    chunks.extend(translator.finish().unwrap());

    let frames = parse_sse_frames(&chunks);
    let mut model_parts = Vec::new();
    for (_, frame) in frames {
        if let Some(parts) = frame["candidates"][0]["content"]["parts"].as_array() {
            model_parts.extend(parts.iter().cloned());
        }
    }

    // Echo collected Gemini model parts back to Claude on Turn 2.
    let turn2_claude = translate_req_json(
        Protocol::Gemini,
        Protocol::Claude,
        "claude-sonnet-4-5",
        &json!({
            "contents": [
                { "role": "user", "parts": [{ "text": "Read a.rs" }] },
                { "role": "model", "parts": model_parts },
                { "role": "user", "parts": [{ "functionResponse": { "id": "toolu_1", "name": "Read", "response": { "result": "fn main() {}" } } }] }
            ]
        }),
    );

    let assistant_blocks = turn2_claude["messages"][1]["content"].as_array().unwrap();
    assert_eq!(assistant_blocks[0]["type"], "thinking");
    assert_eq!(assistant_blocks[0]["thinking"], "Step 1. Step 2.");
    assert_eq!(assistant_blocks[0]["signature"], "CLAUDE_REAL_SIG_123");
    assert_eq!(assistant_blocks[1]["type"], "tool_use");
    assert_eq!(assistant_blocks[1]["name"], "Read");
}
