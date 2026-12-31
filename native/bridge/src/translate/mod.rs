pub mod claude;
pub mod gemini;
pub mod openai;
pub mod responses;

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Map, Value, json};

static SYNTHETIC_ID_COUNTER: AtomicU64 = AtomicU64::new(1);

pub fn next_synthetic_id(prefix: &str) -> String {
    let n = SYNTHETIC_ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}_{n}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Claude,
    OpenAI,
    OpenAIResponse,
    Gemini,
}

impl Protocol {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "claude" => Some(Self::Claude),
            "openai" => Some(Self::OpenAI),
            "openai-response" => Some(Self::OpenAIResponse),
            "gemini" => Some(Self::Gemini),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::OpenAI => "openai",
            Self::OpenAIResponse => "openai-response",
            Self::Gemini => "gemini",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone)]
pub enum ImageData {
    Base64(String),
    Url(String),
}

#[derive(Debug, Clone)]
pub enum ToolResultPart {
    Text(String),
    Image { media_type: String, data: ImageData },
}

#[derive(Debug, Clone)]
pub enum ContentBlock {
    Text(String),
    Thinking {
        text: String,
        signature: Option<String>,
    },
    Image {
        media_type: String,
        data: ImageData,
    },
    ToolCall {
        id: String,
        name: String,
        arguments: Value,
        is_custom: bool,
        raw_input: Option<String>,
        thought_signature: Option<String>,
    },
    ToolResult {
        tool_call_id: String,
        name: Option<String>,
        content: Vec<ToolResultPart>,
        is_error: bool,
        is_custom: bool,
    },
}

#[derive(Debug, Clone)]
pub struct CanonicalMessage {
    pub role: Role,
    pub blocks: Vec<ContentBlock>,
}

#[derive(Debug, Clone)]
pub enum CanonicalTool {
    Function {
        name: String,
        description: Option<String>,
        parameters: Value,
    },
    Custom {
        name: String,
        description: Option<String>,
        format: Option<Value>,
    },
}

#[derive(Debug, Clone)]
pub enum ToolChoice {
    Auto,
    None,
    Required,
    Named(String),
}

#[derive(Debug, Clone, Default)]
pub struct CanonicalRequest {
    pub model: String,
    pub stream: bool,
    pub system_parts: Vec<String>,
    pub messages: Vec<CanonicalMessage>,
    pub tools: Vec<CanonicalTool>,
    pub tool_choice: Option<ToolChoice>,
    pub max_tokens: Option<u64>,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub top_k: Option<u64>,
    pub stop_sequences: Vec<String>,
    pub reasoning_effort: Option<String>,
    pub thinking_budget: Option<u64>,
    pub parallel_tool_calls: Option<bool>,
    pub response_format: Option<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StopReason {
    #[default]
    EndTurn,
    ToolUse,
    MaxTokens,
    ContentFilter,
    StopSequence,
}

#[derive(Debug, Clone, Default)]
pub struct CanonicalUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub reasoning_tokens: u64,
    pub total_tokens: Option<u64>,
}

impl CanonicalUsage {
    pub fn total(&self) -> u64 {
        self.total_tokens
            .unwrap_or(self.input_tokens + self.output_tokens)
    }

    pub fn merge_from(&mut self, other: &CanonicalUsage) {
        if other.input_tokens > 0 {
            self.input_tokens = other.input_tokens;
        }
        if other.output_tokens > 0 {
            self.output_tokens = other.output_tokens;
        }
        if other.cached_tokens > 0 {
            self.cached_tokens = other.cached_tokens;
        }
        if other.reasoning_tokens > 0 {
            self.reasoning_tokens = other.reasoning_tokens;
        }
        if other.total_tokens.is_some() {
            self.total_tokens = other.total_tokens;
        }
    }
}

#[derive(Debug, Clone)]
pub enum ResponseBlock {
    Text(String),
    Thinking {
        text: String,
        signature: Option<String>,
    },
    ToolCall {
        id: String,
        name: String,
        arguments_json: String,
        thought_signature: Option<String>,
    },
}

#[derive(Debug, Clone, Default)]
pub struct CanonicalResponse {
    pub id: String,
    pub model: String,
    pub blocks: Vec<ResponseBlock>,
    pub stop_reason: StopReason,
    pub usage: CanonicalUsage,
}

#[derive(Debug, Clone)]
pub enum StreamEvent {
    Start {
        id: Option<String>,
        model: Option<String>,
        usage: Option<CanonicalUsage>,
    },
    TextDelta(String),
    ThinkingDelta(String),
    ThinkingSignature(String),
    ToolCallStart {
        index: usize,
        id: String,
        name: String,
        thought_signature: Option<String>,
    },
    ToolCallArgsDelta {
        index: usize,
        delta: String,
    },
    ToolCallEnd {
        index: usize,
    },
    Usage(CanonicalUsage),
    Finish {
        reason: Option<StopReason>,
        usage: Option<CanonicalUsage>,
    },
}

/// Context extracted from the original agent request to preserve protocol-specific details
/// (such as Codex custom tool names like `apply_patch`) when translating responses back.
#[derive(Debug, Clone, Default)]
pub struct RequestContext {
    pub model: String,
    pub custom_tool_names: HashSet<String>,
}

impl RequestContext {
    pub fn from_original_request(agent: Protocol, model: &str, orig_req: &[u8]) -> Self {
        let mut custom_tool_names = HashSet::new();
        if agent == Protocol::OpenAIResponse
            && let Ok(val) = serde_json::from_slice::<Value>(orig_req)
            && let Some(tools) = val.get("tools").and_then(Value::as_array)
        {
            for tool in tools {
                if tool.get("type").and_then(Value::as_str) == Some("custom")
                    && let Some(name) = tool.get("name").and_then(Value::as_str)
                    && !name.is_empty()
                {
                    custom_tool_names.insert(name.to_owned());
                }
            }
        }
        Self {
            model: model.to_owned(),
            custom_tool_names,
        }
    }
}

pub fn translate_request(
    from: Protocol,
    to: Protocol,
    model: &str,
    raw_body: &[u8],
    stream: bool,
) -> Result<Vec<u8>, String> {
    if from == to {
        return Ok(raw_body.to_vec());
    }
    let val: Value =
        serde_json::from_slice(raw_body).map_err(|e| format!("invalid request JSON: {e}"))?;
    let mut canonical = match from {
        Protocol::Claude => claude::parse_request(&val, model, stream)?,
        Protocol::OpenAI => openai::parse_request(&val, model, stream)?,
        Protocol::OpenAIResponse => responses::parse_request(&val, model, stream)?,
        Protocol::Gemini => gemini::parse_request(&val, model, stream)?,
    };
    if canonical.model.is_empty() && !model.is_empty() {
        canonical.model = model.to_owned();
    }
    canonical.stream = stream;
    let out = match to {
        Protocol::Claude => claude::serialize_request(&canonical),
        Protocol::OpenAI => openai::serialize_request(&canonical),
        Protocol::OpenAIResponse => responses::serialize_request(&canonical),
        Protocol::Gemini => gemini::serialize_request(&canonical),
    };
    serde_json::to_vec(&out).map_err(|e| format!("failed to serialize translated request: {e}"))
}

pub fn translate_non_stream_response(
    upstream: Protocol,
    agent: Protocol,
    ctx: &RequestContext,
    raw_body: &[u8],
) -> Result<Vec<u8>, String> {
    if upstream == agent {
        return Ok(raw_body.to_vec());
    }
    let val: Value =
        serde_json::from_slice(raw_body).map_err(|e| format!("invalid upstream JSON: {e}"))?;
    let mut canonical = match upstream {
        Protocol::Claude => claude::parse_non_stream_response(&val, &ctx.model)?,
        Protocol::OpenAI => openai::parse_non_stream_response(&val, &ctx.model)?,
        Protocol::OpenAIResponse => responses::parse_non_stream_response(&val, &ctx.model)?,
        Protocol::Gemini => gemini::parse_non_stream_response(&val, &ctx.model)?,
    };
    if canonical.model.is_empty() {
        canonical.model = ctx.model.clone();
    }
    let out = match agent {
        Protocol::Claude => claude::serialize_non_stream_response(&canonical)?,
        Protocol::OpenAI => openai::serialize_non_stream_response(&canonical),
        Protocol::OpenAIResponse => responses::serialize_non_stream_response(&canonical, ctx),
        Protocol::Gemini => gemini::serialize_non_stream_response(&canonical)?,
    };
    serde_json::to_vec(&out).map_err(|e| format!("failed to serialize translated response: {e}"))
}

enum UpstreamStreamParser {
    Claude(claude::ClaudeStreamParser),
    OpenAI(openai::OpenAIStreamParser),
    OpenAIResponse(responses::ResponsesStreamParser),
    Gemini(gemini::GeminiStreamParser),
}

enum AgentStreamEmitter {
    Claude(claude::ClaudeStreamEmitter),
    OpenAI(openai::OpenAIStreamEmitter),
    OpenAIResponse(responses::ResponsesStreamEmitter),
    Gemini(gemini::GeminiStreamEmitter),
}

pub struct StreamTranslator {
    parser: UpstreamStreamParser,
    emitter: AgentStreamEmitter,
}

impl StreamTranslator {
    pub fn new(upstream: Protocol, agent: Protocol, ctx: RequestContext) -> Self {
        let parser = match upstream {
            Protocol::Claude => UpstreamStreamParser::Claude(claude::ClaudeStreamParser::new()),
            Protocol::OpenAI => UpstreamStreamParser::OpenAI(openai::OpenAIStreamParser::new()),
            Protocol::OpenAIResponse => {
                UpstreamStreamParser::OpenAIResponse(responses::ResponsesStreamParser::new())
            }
            Protocol::Gemini => UpstreamStreamParser::Gemini(gemini::GeminiStreamParser::new()),
        };
        let emitter = match agent {
            Protocol::Claude => AgentStreamEmitter::Claude(claude::ClaudeStreamEmitter::new(ctx)),
            Protocol::OpenAI => AgentStreamEmitter::OpenAI(openai::OpenAIStreamEmitter::new(ctx)),
            Protocol::OpenAIResponse => {
                AgentStreamEmitter::OpenAIResponse(responses::ResponsesStreamEmitter::new(ctx))
            }
            Protocol::Gemini => AgentStreamEmitter::Gemini(gemini::GeminiStreamEmitter::new(ctx)),
        };
        Self { parser, emitter }
    }

    pub fn push_frame(
        &mut self,
        event_name: Option<&str>,
        payload: &Value,
    ) -> Result<Vec<Vec<u8>>, String> {
        let events = match &mut self.parser {
            UpstreamStreamParser::Claude(p) => p.parse_frame(event_name, payload),
            UpstreamStreamParser::OpenAI(p) => p.parse_frame(payload),
            UpstreamStreamParser::OpenAIResponse(p) => p.parse_frame(event_name, payload),
            UpstreamStreamParser::Gemini(p) => p.parse_frame(payload),
        };
        self.emit_events(events)
    }

    pub fn finish(&mut self) -> Result<Vec<Vec<u8>>, String> {
        let events = match &mut self.parser {
            UpstreamStreamParser::Claude(p) => p.finish(),
            UpstreamStreamParser::OpenAI(p) => p.finish(),
            UpstreamStreamParser::OpenAIResponse(p) => p.finish(),
            UpstreamStreamParser::Gemini(p) => p.finish(),
        };
        let mut out = self.emit_events(events)?;
        let tail = match &mut self.emitter {
            AgentStreamEmitter::Claude(e) => e.finish()?,
            AgentStreamEmitter::OpenAI(e) => e.finish()?,
            AgentStreamEmitter::OpenAIResponse(e) => e.finish()?,
            AgentStreamEmitter::Gemini(e) => e.finish()?,
        };
        out.extend(tail);
        Ok(out)
    }

    fn emit_events(&mut self, events: Vec<StreamEvent>) -> Result<Vec<Vec<u8>>, String> {
        let mut out = Vec::new();
        for ev in events {
            let chunks = match &mut self.emitter {
                AgentStreamEmitter::Claude(e) => e.emit(ev)?,
                AgentStreamEmitter::OpenAI(e) => e.emit(ev)?,
                AgentStreamEmitter::OpenAIResponse(e) => e.emit(ev)?,
                AgentStreamEmitter::Gemini(e) => e.emit(ev)?,
            };
            out.extend(chunks);
        }
        Ok(out)
    }
}

/// Parses a tool call arguments string into a JSON object (empty string maps to `{}`).
/// Returns an error if a non-empty argument string is malformed JSON.
pub fn parse_tool_arguments_object(raw: &str, tool_name: &str) -> Result<Value, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(json!({}));
    }
    let val: Value = serde_json::from_str(trimmed)
        .map_err(|e| format!("invalid JSON arguments for tool {tool_name:?}: {e}"))?;
    if val.is_object() {
        Ok(val)
    } else {
        Ok(json!({ "input": val }))
    }
}

/// Unwraps a custom tool's `{"input": "..."}` JSON wrapper back into the raw input string.
/// Returns an error if the argument string looks like a truncated/malformed JSON object.
pub fn unwrap_custom_tool_input_checked(raw_args: &str, tool_name: &str) -> Result<String, String> {
    let trimmed = raw_args.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(val) => {
            if let Some(s) = val.get("input").and_then(Value::as_str) {
                return Ok(s.to_owned());
            }
            if let Some(s) = val.as_str() {
                return Ok(s.to_owned());
            }
            Ok(raw_args.to_owned())
        }
        Err(err) if trimmed.starts_with('{') => Err(format!(
            "invalid JSON arguments for custom tool {tool_name:?}: {err}"
        )),
        Err(_) => Ok(raw_args.to_owned()),
    }
}

/// Unwraps a custom tool's `{"input": "..."}` JSON wrapper back into the raw input string.
pub fn unwrap_custom_tool_input(raw_args: &str) -> String {
    let trimmed = raw_args.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        if let Some(s) = val.get("input").and_then(Value::as_str) {
            return s.to_owned();
        }
        if let Some(s) = val.as_str() {
            return s.to_owned();
        }
    }
    raw_args.to_owned()
}

/// Builds the synthetic function schema used when forwarding a Codex custom tool (e.g. `apply_patch`)
/// to standard function-calling protocols (`openai`, `claude`, `gemini`).
pub fn custom_tool_parameters_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "input": {
                "type": "string",
                "description": "Raw input text for the custom tool."
            }
        },
        "required": ["input"]
    })
}

/// Recursively normalizes JSON Schema `type` fields from Gemini's uppercase enum names
/// (`OBJECT`, `STRING`, `ARRAY`, `INTEGER`, `NUMBER`, `BOOLEAN`) to lowercase JSON Schema types.
pub fn normalize_schema_to_standard(val: &Value) -> Value {
    match val {
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                if k == "type"
                    && let Some(s) = v.as_str()
                {
                    out.insert(k.clone(), Value::String(s.to_ascii_lowercase()));
                    continue;
                }
                out.insert(k.clone(), normalize_schema_to_standard(v));
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(normalize_schema_to_standard).collect()),
        _ => val.clone(),
    }
}

const MAX_SCHEMA_DEPTH: usize = 24;

/// Sanitizes a standard JSON Schema for Gemini `functionDeclarations[].parameters` by resolving
/// local `$ref` pointers (into `$defs`/`definitions`/etc.), merging `allOf`, normalizing
/// `oneOf`/`anyOf`/`const`/`type` arrays, and keeping only Gemini OpenAPI Schema fields.
pub fn sanitize_schema_for_gemini(val: &Value) -> Value {
    let mut visiting = HashSet::new();
    sanitize_schema_node(val, val, &mut visiting, 0)
}

/// Sanitizes a tool's top-level `parameters` schema for Gemini `functionDeclarations[].parameters`,
/// guaranteeing the root schema is a valid `OBJECT` schema.
pub fn sanitize_tool_parameters_for_gemini(val: &Value) -> Value {
    let sanitized = sanitize_schema_for_gemini(val);
    let Value::Object(mut map) = sanitized else {
        return json!({ "type": "OBJECT" });
    };

    if map.get("type").and_then(Value::as_str) == Some("OBJECT") {
        return Value::Object(map);
    }

    // Gemini requires top-level functionDeclarations[].parameters to be type=OBJECT.
    // If a discriminated union (oneOf/anyOf) appeared at root, merge object branch properties.
    if let Some(variants) = map.remove("anyOf").and_then(|v| match v {
        Value::Array(a) => Some(a),
        _ => None,
    }) {
        let mut merged_props = Map::new();
        let mut common_required: Option<HashSet<String>> = None;
        let mut merged_desc = map
            .get("description")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let mut all_objects = !variants.is_empty();

        for variant in &variants {
            let Some(vobj) = variant.as_object() else {
                all_objects = false;
                break;
            };
            if vobj.get("type").and_then(Value::as_str) != Some("OBJECT") {
                all_objects = false;
                break;
            }
            if let Some(props) = vobj.get("properties").and_then(Value::as_object) {
                for (pk, pv) in props {
                    merged_props.entry(pk.clone()).or_insert_with(|| pv.clone());
                }
            }
            let req_set: HashSet<String> = vobj
                .get("required")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            common_required = Some(match common_required {
                None => req_set,
                Some(prev) => prev.intersection(&req_set).cloned().collect(),
            });
            if merged_desc.is_none()
                && let Some(d) = vobj.get("description").and_then(Value::as_str)
                && !d.is_empty()
            {
                merged_desc = Some(d.to_owned());
            }
        }

        if all_objects {
            let mut root_obj = Map::new();
            root_obj.insert("type".to_owned(), Value::String("OBJECT".to_owned()));
            if let Some(desc) = merged_desc {
                root_obj.insert("description".to_owned(), Value::String(desc));
            }
            if !merged_props.is_empty() {
                root_obj.insert("properties".to_owned(), Value::Object(merged_props.clone()));
            }
            if let Some(req) = common_required {
                let mut req_list: Vec<String> = req
                    .into_iter()
                    .filter(|k| merged_props.contains_key(k))
                    .collect();
                req_list.sort();
                if !req_list.is_empty() {
                    root_obj.insert(
                        "required".to_owned(),
                        Value::Array(req_list.into_iter().map(Value::String).collect()),
                    );
                }
            }
            return Value::Object(root_obj);
        }
    }

    let mut fallback = Map::new();
    fallback.insert("type".to_owned(), Value::String("OBJECT".to_owned()));
    if let Some(desc) = map.get("description").and_then(Value::as_str) {
        fallback.insert("description".to_owned(), Value::String(desc.to_owned()));
    }
    if let Some(props) = map.get("properties").and_then(Value::as_object)
        && !props.is_empty()
    {
        fallback.insert("properties".to_owned(), Value::Object(props.clone()));
    }
    Value::Object(fallback)
}

fn resolve_local_json_pointer<'a>(root: &'a Value, pointer: &str) -> Option<&'a Value> {
    if pointer == "#" {
        return Some(root);
    }
    let rest = pointer.strip_prefix("#/")?;
    let mut cur = root;
    for raw_seg in rest.split('/') {
        let seg = raw_seg.replace("~1", "/").replace("~0", "~");
        match cur {
            Value::Object(map) => cur = map.get(&seg)?,
            Value::Array(arr) => {
                let idx = seg.parse::<usize>().ok()?;
                cur = arr.get(idx)?;
            }
            _ => return None,
        }
    }
    Some(cur)
}

fn is_null_schema_value(val: &Value) -> bool {
    let Some(obj) = val.as_object() else {
        return false;
    };
    if obj
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|t| t.eq_ignore_ascii_case("null"))
    {
        return true;
    }
    if obj.get("const").is_some_and(Value::is_null) {
        return true;
    }
    if let Some(arr) = obj.get("enum").and_then(Value::as_array)
        && !arr.is_empty()
        && arr.iter().all(Value::is_null)
    {
        return true;
    }
    false
}

fn append_description(base: Option<String>, extra: &str) -> Option<String> {
    let extra = extra.trim();
    if extra.is_empty() {
        return base;
    }
    match base {
        Some(mut b) if !b.trim().is_empty() => {
            if !b.contains(extra) {
                b.push_str(" (");
                b.push_str(extra);
                b.push(')');
            }
            Some(b)
        }
        _ => Some(extra.to_owned()),
    }
}

fn extract_string_enum_only(val: &Value) -> Option<Vec<String>> {
    let obj = val.as_object()?;
    if obj.get("type").and_then(Value::as_str) != Some("STRING") {
        return None;
    }
    if obj.contains_key("properties") || obj.contains_key("items") || obj.contains_key("anyOf") {
        return None;
    }
    let arr = obj.get("enum")?.as_array()?;
    if arr.is_empty() {
        return None;
    }
    let mut vals = Vec::with_capacity(arr.len());
    for item in arr {
        vals.push(item.as_str()?.to_owned());
    }
    Some(vals)
}

fn merge_resolved_raw_objects(target: &mut Map<String, Value>, source: &Map<String, Value>) {
    for (k, v) in source {
        match k.as_str() {
            "properties" => {
                if let Some(src_props) = v.as_object() {
                    let entry = target
                        .entry("properties".to_owned())
                        .or_insert_with(|| Value::Object(Map::new()));
                    if let Some(dst_props) = entry.as_object_mut() {
                        for (pk, pv) in src_props {
                            dst_props.entry(pk.clone()).or_insert_with(|| pv.clone());
                        }
                    }
                }
            }
            "required" => {
                if let Some(src_req) = v.as_array() {
                    let entry = target
                        .entry("required".to_owned())
                        .or_insert_with(|| Value::Array(Vec::new()));
                    if let Some(dst_req) = entry.as_array_mut() {
                        for item in src_req {
                            if let Some(s) = item.as_str()
                                && !dst_req.iter().any(|x| x.as_str() == Some(s))
                            {
                                dst_req.push(Value::String(s.to_owned()));
                            }
                        }
                    }
                }
            }
            "description" => {
                if let Some(src_desc) = v.as_str()
                    && !src_desc.trim().is_empty()
                    && target
                        .get("description")
                        .and_then(Value::as_str)
                        .is_none_or(|d| d.trim().is_empty())
                {
                    target.insert(k.clone(), Value::String(src_desc.to_owned()));
                }
            }
            _ => {
                target.entry(k.clone()).or_insert_with(|| v.clone());
            }
        }
    }
}

fn expand_raw_refs_and_all_of(
    val: &Value,
    root: &Value,
    visiting: &mut HashSet<String>,
    depth: usize,
) -> Value {
    if depth >= MAX_SCHEMA_DEPTH {
        return json!({ "type": "object" });
    }
    let Some(raw_map) = val.as_object() else {
        return val.clone();
    };
    if let Some(ref_str) = raw_map.get("$ref").and_then(Value::as_str) {
        let mut sibling = raw_map.clone();
        sibling.remove("$ref");
        if visiting.contains(ref_str) {
            return Value::Object(sibling);
        }
        if let Some(target_val) = resolve_local_json_pointer(root, ref_str) {
            visiting.insert(ref_str.to_owned());
            let resolved_target = expand_raw_refs_and_all_of(target_val, root, visiting, depth + 1);
            visiting.remove(ref_str);
            if sibling.is_empty() {
                return resolved_target;
            }
            if let Some(target_map) = resolved_target.as_object() {
                merge_resolved_raw_objects(&mut sibling, target_map);
            }
            return Value::Object(sibling);
        }
        return Value::Object(sibling);
    }
    if let Some(all_of) = raw_map.get("allOf").and_then(Value::as_array) {
        let mut merged = raw_map.clone();
        merged.remove("allOf");
        for sub in all_of {
            let expanded = expand_raw_refs_and_all_of(sub, root, visiting, depth + 1);
            if let Some(sub_map) = expanded.as_object() {
                merge_resolved_raw_objects(&mut merged, sub_map);
            }
        }
        return Value::Object(merged);
    }
    val.clone()
}

fn is_valid_gemini_format(schema_type: &str, fmt: &str) -> bool {
    match schema_type {
        "STRING" => matches!(fmt, "enum" | "date-time"),
        "INTEGER" => matches!(fmt, "int32" | "int64"),
        "NUMBER" => matches!(fmt, "float" | "double"),
        _ => false,
    }
}

fn infer_type_from_literal(val: &Value) -> Option<&'static str> {
    match val {
        Value::String(_) => Some("STRING"),
        Value::Bool(_) => Some("BOOLEAN"),
        Value::Number(n) => {
            if n.is_i64() || n.is_u64() {
                Some("INTEGER")
            } else {
                Some("NUMBER")
            }
        }
        Value::Array(_) => Some("ARRAY"),
        Value::Object(_) => Some("OBJECT"),
        Value::Null => None,
    }
}

fn sanitize_schema_node(
    val: &Value,
    root: &Value,
    visiting: &mut HashSet<String>,
    depth: usize,
) -> Value {
    if depth >= MAX_SCHEMA_DEPTH {
        return json!({ "type": "OBJECT" });
    }
    let Some(raw_map) = val.as_object() else {
        return json!({ "type": "STRING" });
    };

    // Step 1: Resolve local `$ref` pointers before stripping `$defs`/`definitions`.
    if let Some(ref_str) = raw_map.get("$ref").and_then(Value::as_str) {
        let mut sibling = raw_map.clone();
        sibling.remove("$ref");
        if visiting.contains(ref_str) {
            // Recursive schema cycle: stop expanding and preserve any sibling metadata.
            if sibling.is_empty() {
                return json!({ "type": "OBJECT" });
            }
            if !sibling.contains_key("type") && !sibling.contains_key("properties") {
                sibling.insert("type".to_owned(), Value::String("OBJECT".to_owned()));
            }
            return sanitize_schema_node(&Value::Object(sibling), root, visiting, depth + 1);
        }
        if let Some(target_val) = resolve_local_json_pointer(root, ref_str) {
            visiting.insert(ref_str.to_owned());
            let resolved = if sibling.is_empty() {
                sanitize_schema_node(target_val, root, visiting, depth + 1)
            } else if let Some(target_map) = target_val.as_object() {
                // Sibling fields (e.g. description, nullable) take precedence over $ref target.
                let mut combined = sibling;
                merge_resolved_raw_objects(&mut combined, target_map);
                sanitize_schema_node(&Value::Object(combined), root, visiting, depth + 1)
            } else {
                sanitize_schema_node(target_val, root, visiting, depth + 1)
            };
            visiting.remove(ref_str);
            return resolved;
        }
        // Unresolvable/external $ref: drop $ref so no dangling reference leaks to Gemini.
        if !sibling.contains_key("type") && !sibling.contains_key("properties") {
            sibling.insert("type".to_owned(), Value::String("OBJECT".to_owned()));
        }
        return sanitize_schema_node(&Value::Object(sibling), root, visiting, depth + 1);
    }

    // Step 2: Expand and merge `allOf` subschemas into a single flat object before allowlisting.
    if let Some(all_of) = raw_map.get("allOf").and_then(Value::as_array) {
        let mut merged = raw_map.clone();
        merged.remove("allOf");
        for sub in all_of {
            let expanded = expand_raw_refs_and_all_of(sub, root, visiting, depth + 1);
            if let Some(sub_map) = expanded.as_object() {
                merge_resolved_raw_objects(&mut merged, sub_map);
            }
        }
        return sanitize_schema_node(&Value::Object(merged), root, visiting, depth + 1);
    }

    let mut out = Map::new();
    let mut nullable = raw_map
        .get("nullable")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut description = raw_map
        .get("description")
        .and_then(Value::as_str)
        .map(str::to_owned);

    // Step 3: Resolve `oneOf` / `anyOf` (flattening nullability and string-literal unions).
    let mut any_of_variants: Option<Vec<Value>> = None;
    for union_key in ["anyOf", "oneOf"] {
        if let Some(variants) = raw_map.get(union_key).and_then(Value::as_array) {
            let mut non_null = Vec::new();
            for item in variants {
                if is_null_schema_value(item) {
                    nullable = true;
                    continue;
                }
                let cleaned = sanitize_schema_node(item, root, visiting, depth + 1);
                if is_null_schema_value(&cleaned) {
                    nullable = true;
                    continue;
                }
                non_null.push(cleaned);
            }
            if non_null.len() == 1 {
                if let Value::Object(inner) = non_null.remove(0) {
                    for (ik, iv) in inner {
                        if ik == "nullable" && iv.as_bool() == Some(true) {
                            nullable = true;
                        } else if ik == "description" {
                            if description.is_none() {
                                description = iv.as_str().map(str::to_owned);
                            }
                        } else {
                            out.entry(ik).or_insert(iv);
                        }
                    }
                }
            } else if non_null.len() > 1 {
                // Collapse union of string literal/enum schemas into a single STRING enum.
                let mut all_str_enums = Vec::new();
                let mut can_collapse_enum = true;
                for v in &non_null {
                    if let Some(vals) = extract_string_enum_only(v) {
                        for s in vals {
                            if !all_str_enums.contains(&s) {
                                all_str_enums.push(s);
                            }
                        }
                    } else {
                        can_collapse_enum = false;
                        break;
                    }
                }
                if can_collapse_enum && !all_str_enums.is_empty() {
                    out.insert("type".to_owned(), Value::String("STRING".to_owned()));
                    out.insert(
                        "enum".to_owned(),
                        Value::Array(all_str_enums.into_iter().map(Value::String).collect()),
                    );
                } else {
                    any_of_variants = Some(non_null);
                }
            }
            break;
        }
    }

    // Step 4: Normalize `type` (single string or JSON Schema type array like ["string", "null"]).
    if let Some(raw_type) = raw_map.get("type") {
        if let Some(s) = raw_type.as_str() {
            if s.eq_ignore_ascii_case("null") {
                nullable = true;
            } else {
                let upper = s.to_ascii_uppercase();
                if matches!(
                    upper.as_str(),
                    "STRING" | "NUMBER" | "INTEGER" | "BOOLEAN" | "ARRAY" | "OBJECT"
                ) {
                    out.insert("type".to_owned(), Value::String(upper));
                }
            }
        } else if let Some(arr) = raw_type.as_array() {
            let mut valid_types = Vec::new();
            for item in arr {
                if let Some(s) = item.as_str() {
                    if s.eq_ignore_ascii_case("null") {
                        nullable = true;
                    } else {
                        let upper = s.to_ascii_uppercase();
                        if matches!(
                            upper.as_str(),
                            "STRING" | "NUMBER" | "INTEGER" | "BOOLEAN" | "ARRAY" | "OBJECT"
                        ) && !valid_types.contains(&upper)
                        {
                            valid_types.push(upper);
                        }
                    }
                }
            }
            if valid_types.len() == 1 {
                out.insert("type".to_owned(), Value::String(valid_types.remove(0)));
            } else if valid_types.len() > 1 && any_of_variants.is_none() {
                any_of_variants = Some(
                    valid_types
                        .into_iter()
                        .map(|t| json!({ "type": t }))
                        .collect(),
                );
            }
        }
    }

    // Step 5: Handle `const` and `enum` (Gemini Schema.enum only allows strings with type=STRING).
    if let Some(c) = raw_map.get("const") {
        if c.is_null() {
            nullable = true;
        } else if let Some(s) = c.as_str() {
            out.entry("type".to_owned())
                .or_insert_with(|| Value::String("STRING".to_owned()));
            out.insert(
                "enum".to_owned(),
                Value::Array(vec![Value::String(s.to_owned())]),
            );
        } else {
            if let Some(inferred) = infer_type_from_literal(c) {
                out.entry("type".to_owned())
                    .or_insert_with(|| Value::String(inferred.to_owned()));
            }
            description = append_description(description, &format!("constant value: {c}"));
        }
    }

    if let Some(raw_enum) = raw_map.get("enum").and_then(Value::as_array) {
        let mut non_null_vals = Vec::new();
        for item in raw_enum {
            if item.is_null() {
                nullable = true;
            } else {
                non_null_vals.push(item);
            }
        }
        if !non_null_vals.is_empty() {
            if non_null_vals.iter().all(|v| v.is_string()) {
                out.insert("type".to_owned(), Value::String("STRING".to_owned()));
                out.insert(
                    "enum".to_owned(),
                    Value::Array(non_null_vals.into_iter().cloned().collect()),
                );
            } else {
                if !out.contains_key("type")
                    && let Some(inferred) = infer_type_from_literal(non_null_vals[0])
                {
                    out.insert("type".to_owned(), Value::String(inferred.to_owned()));
                }
                let allowed: Vec<String> = non_null_vals.iter().map(|v| v.to_string()).collect();
                description = append_description(
                    description,
                    &format!("allowed values: {}", allowed.join(", ")),
                );
            }
        }
    }

    // Step 6: Handle `properties` and `required` (filtering required keys to known properties).
    if let Some(props) = raw_map.get("properties").and_then(Value::as_object) {
        out.entry("type".to_owned())
            .or_insert_with(|| Value::String("OBJECT".to_owned()));
        if !props.is_empty() {
            let mut cleaned_props = Map::with_capacity(props.len());
            for (pk, pv) in props {
                cleaned_props.insert(
                    pk.clone(),
                    sanitize_schema_node(pv, root, visiting, depth + 1),
                );
            }
            out.insert("properties".to_owned(), Value::Object(cleaned_props));
        }
    }

    if let Some(raw_req) = raw_map.get("required").and_then(Value::as_array)
        && let Some(props) = out.get("properties").and_then(Value::as_object)
    {
        let mut cleaned_req = Vec::new();
        for item in raw_req {
            if let Some(key) = item.as_str()
                && props.contains_key(key)
                && !cleaned_req.iter().any(|x: &Value| x.as_str() == Some(key))
            {
                cleaned_req.push(Value::String(key.to_owned()));
            }
        }
        if !cleaned_req.is_empty() {
            out.insert("required".to_owned(), Value::Array(cleaned_req));
        }
    }

    // Step 7: Handle `items` and `prefixItems` (tuple arrays).
    let raw_items = raw_map.get("items").or_else(|| raw_map.get("prefixItems"));
    if let Some(items_val) = raw_items {
        match items_val {
            Value::Object(_) => {
                out.insert(
                    "items".to_owned(),
                    sanitize_schema_node(items_val, root, visiting, depth + 1),
                );
                out.entry("type".to_owned())
                    .or_insert_with(|| Value::String("ARRAY".to_owned()));
            }
            Value::Array(arr) if !arr.is_empty() => {
                let cleaned: Vec<Value> = arr
                    .iter()
                    .map(|item| sanitize_schema_node(item, root, visiting, depth + 1))
                    .collect();
                let item_schema = if cleaned.len() == 1 {
                    cleaned.into_iter().next().unwrap()
                } else {
                    json!({ "anyOf": cleaned })
                };
                out.insert("items".to_owned(), item_schema);
                out.entry("type".to_owned())
                    .or_insert_with(|| Value::String("ARRAY".to_owned()));
            }
            _ => {}
        }
    }

    // Step 8: If `anyOf` is present, Gemini OpenAPI Schema expects `anyOf` without sibling `type`.
    if let Some(variants) = any_of_variants {
        let mut union_out = Map::new();
        union_out.insert("anyOf".to_owned(), Value::Array(variants));
        if let Some(desc) = description
            && !desc.is_empty()
        {
            union_out.insert("description".to_owned(), Value::String(desc));
        }
        if nullable {
            union_out.insert("nullable".to_owned(), Value::Bool(true));
        }
        return Value::Object(union_out);
    }

    // Step 9: Ensure a valid `type` and apply type-scoped Gemini allowlist fields.
    if !out.contains_key("type") {
        let fallback_type = if out.contains_key("properties") {
            "OBJECT"
        } else if out.contains_key("items") {
            "ARRAY"
        } else {
            "STRING"
        };
        out.insert("type".to_owned(), Value::String(fallback_type.to_owned()));
    }
    let schema_type = out
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("STRING")
        .to_owned();

    if schema_type == "ARRAY" && !out.contains_key("items") {
        out.insert("items".to_owned(), json!({ "type": "STRING" }));
    }

    // Strip type-mismatched fields so Gemini rejects nothing.
    if schema_type != "OBJECT" {
        out.remove("properties");
        out.remove("required");
    }
    if schema_type != "ARRAY" {
        out.remove("items");
    }
    if schema_type != "STRING" {
        out.remove("enum");
    }

    if let Some(fmt) = raw_map.get("format").and_then(Value::as_str)
        && is_valid_gemini_format(&schema_type, fmt)
    {
        out.insert("format".to_owned(), Value::String(fmt.to_owned()));
    }

    if matches!(schema_type.as_str(), "INTEGER" | "NUMBER") {
        if let Some(min) = raw_map.get("minimum").filter(|v| v.is_number()) {
            out.insert("minimum".to_owned(), min.clone());
        }
        if let Some(max) = raw_map.get("maximum").filter(|v| v.is_number()) {
            out.insert("maximum".to_owned(), max.clone());
        }
    }

    if schema_type == "ARRAY" {
        if let Some(min_i) = raw_map.get("minItems").and_then(Value::as_u64) {
            out.insert("minItems".to_owned(), Value::from(min_i));
        }
        if let Some(max_i) = raw_map.get("maxItems").and_then(Value::as_u64) {
            out.insert("maxItems".to_owned(), Value::from(max_i));
        }
    }

    if let Some(desc) = description
        && !desc.is_empty()
    {
        out.insert("description".to_owned(), Value::String(desc));
    }
    if nullable {
        out.insert("nullable".to_owned(), Value::Bool(true));
    }

    Value::Object(out)
}

pub fn tool_result_parts_to_string(parts: &[ToolResultPart]) -> String {
    let mut texts = Vec::new();
    for part in parts {
        if let ToolResultPart::Text(t) = part {
            texts.push(t.as_str());
        }
    }
    texts.join("\n")
}

pub fn format_sse_named_event(event: &str, data: &Value) -> Vec<u8> {
    let json_str = serde_json::to_string(data).unwrap_or_else(|_| "{}".to_owned());
    format!("event: {event}\ndata: {json_str}\n\n").into_bytes()
}

pub fn format_sse_data(data: &Value) -> Vec<u8> {
    let json_str = serde_json::to_string(data).unwrap_or_else(|_| "{}".to_owned());
    format!("data: {json_str}\n\n").into_bytes()
}
