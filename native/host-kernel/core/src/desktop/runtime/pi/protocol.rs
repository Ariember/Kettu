use super::preflight::MAX_ID_BYTES;
use serde_json::{Map, Value, json};
use std::time::Duration;

pub(super) const START_TIMEOUT: Duration = Duration::from_secs(60);
pub(super) const STATS_TIMEOUT: Duration = Duration::from_secs(2);
pub(super) const ABORT_TIMEOUT: Duration = Duration::from_secs(15);
pub(super) const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(300);
pub(super) const DIALOG_IDLE_TIMEOUT: Duration = Duration::from_secs(3600);
pub(super) const MAX_MODELS: usize = 10_000;
pub(super) const MAX_FRAMES_PER_TURN: usize = 200_000;

pub(super) struct IdGen {
    next: u64,
}

impl IdGen {
    pub(super) fn new() -> Self {
        Self { next: 1 }
    }

    pub(super) fn next_id(&mut self) -> String {
        let id = self.next;
        self.next = self.next.saturating_add(1);
        format!("k{id}")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PiModel {
    pub(super) provider: String,
    pub(super) id: String,
    pub(super) context_window: Option<u64>,
}

#[derive(Debug, Clone)]
pub(super) struct PiState {
    pub(super) session_id: String,
    pub(super) model: Option<PiModel>,
    pub(super) thinking_level: String,
    pub(super) is_streaming: bool,
}

pub(super) struct PiResponse<'a> {
    pub(super) id: &'a str,
    pub(super) success: bool,
    pub(super) data: Option<&'a Value>,
    pub(super) error: Option<&'a str>,
}

pub(super) fn get_state_frame(id: &str) -> Value {
    json!({ "id": id, "type": "get_state" })
}

pub(super) fn get_available_models_frame(id: &str) -> Value {
    json!({ "id": id, "type": "get_available_models" })
}

pub(super) fn set_model_frame(id: &str, provider: &str, model_id: &str) -> Value {
    json!({
        "id": id,
        "type": "set_model",
        "provider": provider,
        "modelId": model_id,
    })
}

pub(super) fn set_thinking_level_frame(id: &str, level: &str) -> Value {
    json!({
        "id": id,
        "type": "set_thinking_level",
        "level": level,
    })
}

pub(super) fn prompt_frame(id: &str, message: &str, images: &[Value]) -> Value {
    let mut obj = Map::new();
    obj.insert("id".to_owned(), Value::String(id.to_owned()));
    obj.insert("type".to_owned(), Value::String("prompt".to_owned()));
    obj.insert("message".to_owned(), Value::String(message.to_owned()));
    if !images.is_empty() {
        obj.insert("images".to_owned(), Value::Array(images.to_vec()));
    }
    Value::Object(obj)
}

pub(super) fn clear_queue_frame(id: &str) -> Value {
    json!({ "id": id, "type": "clear_queue" })
}

pub(super) fn abort_frame(id: &str) -> Value {
    json!({ "id": id, "type": "abort" })
}

pub(super) fn get_session_stats_frame(id: &str) -> Value {
    json!({ "id": id, "type": "get_session_stats" })
}

pub(super) fn ui_response_confirmed(id: &str, confirmed: bool) -> Value {
    json!({
        "type": "extension_ui_response",
        "id": id,
        "confirmed": confirmed,
    })
}

pub(super) fn ui_response_value(id: &str, value: &str) -> Value {
    json!({
        "type": "extension_ui_response",
        "id": id,
        "value": value,
    })
}

pub(super) fn ui_response_cancelled(id: &str) -> Value {
    json!({
        "type": "extension_ui_response",
        "id": id,
        "cancelled": true,
    })
}

pub(super) fn parse_response(frame: &Value) -> Option<PiResponse<'_>> {
    let obj = frame.as_object()?;
    if obj.get("type").and_then(Value::as_str) != Some("response") {
        return None;
    }
    let id = obj.get("id").and_then(Value::as_str)?;
    let success = obj.get("success").and_then(Value::as_bool).unwrap_or(false);
    let data = obj.get("data");
    let error = obj.get("error").and_then(Value::as_str);
    Some(PiResponse {
        id,
        success,
        data,
        error,
    })
}

pub(super) fn parse_model(raw: &Value) -> Option<PiModel> {
    let obj = raw.as_object()?;
    let provider = obj.get("provider").and_then(Value::as_str)?.trim();
    let id = obj.get("id").and_then(Value::as_str)?.trim();
    if provider.is_empty() || id.is_empty() {
        return None;
    }
    if provider.eq_ignore_ascii_case("unknown") && id.eq_ignore_ascii_case("unknown") {
        return None;
    }
    if provider.len() > MAX_ID_BYTES || id.len() > MAX_ID_BYTES {
        return None;
    }
    let context_window = obj
        .get("contextWindow")
        .and_then(non_neg_u64)
        .filter(|v| *v > 0);
    Some(PiModel {
        provider: provider.to_owned(),
        id: id.to_owned(),
        context_window,
    })
}

pub(super) fn parse_state(data: &Value) -> Option<PiState> {
    let obj = data.as_object()?;
    let session_id = obj.get("sessionId").and_then(Value::as_str)?.trim();
    if session_id.is_empty()
        || session_id.len() > MAX_ID_BYTES
        || session_id.bytes().any(|b| b < 0x20 || b == 0x7F)
    {
        return None;
    }
    let model = obj.get("model").and_then(parse_model);
    let thinking_level = obj
        .get("thinkingLevel")
        .and_then(Value::as_str)
        .unwrap_or("off")
        .trim()
        .to_owned();
    let is_streaming = obj
        .get("isStreaming")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some(PiState {
        session_id: session_id.to_owned(),
        model,
        thinking_level,
        is_streaming,
    })
}

pub(super) fn parse_available_models(data: &Value) -> Vec<PiModel> {
    let Some(list) = data.get("models").and_then(Value::as_array) else {
        return Vec::new();
    };
    list.iter()
        .take(MAX_MODELS)
        .filter_map(parse_model)
        .collect()
}

pub(super) fn parse_prompt_disposition(data: Option<&Value>) -> Option<&str> {
    data?.get("disposition").and_then(Value::as_str)
}

/// Mirrors `NEEDS_SIGN_IN` in `src/agent-host/pi/connection.ts`.
pub(super) fn needs_sign_in(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("api key")
        || lower.contains("not configured")
        || lower.contains("unauthorized")
        || lower.contains("authentication")
        || lower.contains("/login")
}

/// Extracts normalized, non-secret usage totals from an assistant `message_end` payload.
pub(super) fn parse_message_usage(message: &Value, context_window: Option<u64>) -> Option<Value> {
    let usage = message.get("usage")?.as_object()?;
    let input = usage.get("input").and_then(non_neg_u64).unwrap_or(0);
    let output = usage.get("output").and_then(non_neg_u64).unwrap_or(0);
    let cache_read = usage.get("cacheRead").and_then(non_neg_u64).unwrap_or(0);
    let cache_write = usage.get("cacheWrite").and_then(non_neg_u64).unwrap_or(0);
    let reasoning = usage.get("reasoning").and_then(non_neg_u64);
    let raw_total = usage.get("totalTokens").and_then(non_neg_u64).unwrap_or(0);
    let total = if raw_total > 0 {
        raw_total
    } else {
        input
            .saturating_add(output)
            .saturating_add(cache_read)
            .saturating_add(cache_write)
    };
    let cost = confirmed_pi_cost(usage.get("cost"));

    if total == 0 && cost.is_none() {
        return None;
    }

    let mut out = Map::new();
    out.insert("input".to_owned(), json!(input));
    out.insert("output".to_owned(), json!(output));
    out.insert("cacheRead".to_owned(), json!(cache_read));
    out.insert("cacheWrite".to_owned(), json!(cache_write));
    if let Some(r) = reasoning {
        out.insert("reasoning".to_owned(), json!(r));
    }
    out.insert("totalTokens".to_owned(), json!(total));
    if let Some(c) = cost {
        out.insert("cost".to_owned(), json!(c));
    }
    if let Some(window) = context_window.filter(|v| *v > 0) {
        out.insert("contextWindow".to_owned(), json!(window));
    }
    if let (Some(provider), Some(model)) = (
        clean_identifier(message.get("provider")),
        clean_identifier(message.get("model")),
    ) {
        out.insert(
            "model".to_owned(),
            Value::String(format!("{provider}/{model}")),
        );
    }
    Some(Value::Object(out))
}

/// Extracts normalized context and cumulative cost from `get_session_stats`.
pub(super) fn parse_session_stats(data: &Value) -> Option<Value> {
    let obj = data.as_object()?;
    let mut out = Map::new();

    if let Some(ctx) = obj.get("contextUsage").and_then(Value::as_object)
        && let Some(window) = ctx.get("contextWindow").and_then(non_neg_u64)
        && window > 0
    {
        out.insert("contextWindow".to_owned(), json!(window));
        if let Some(tokens) = ctx.get("tokens").and_then(non_neg_u64) {
            out.insert("contextTokens".to_owned(), json!(tokens));
        }
        if let Some(percent) = ctx.get("percent").and_then(non_neg_f64) {
            out.insert("contextPercent".to_owned(), json!(percent));
        }
    }

    if let Some(cost) = obj.get("cost").and_then(non_neg_f64)
        && cost > 0.0
    {
        out.insert("cost".to_owned(), json!(cost));
    }

    if let Some(tokens) = obj.get("tokens").and_then(Value::as_object) {
        let input = tokens.get("input").and_then(non_neg_u64);
        let output = tokens.get("output").and_then(non_neg_u64);
        let cache_read = tokens.get("cacheRead").and_then(non_neg_u64);
        let cache_write = tokens.get("cacheWrite").and_then(non_neg_u64);
        let total = tokens.get("total").and_then(non_neg_u64);
        if input.is_some()
            || output.is_some()
            || cache_read.is_some()
            || cache_write.is_some()
            || total.is_some()
        {
            if let Some(v) = input {
                out.insert("input".to_owned(), json!(v));
            }
            if let Some(v) = output {
                out.insert("output".to_owned(), json!(v));
            }
            if let Some(v) = cache_read {
                out.insert("cacheRead".to_owned(), json!(v));
            }
            if let Some(v) = cache_write {
                out.insert("cacheWrite".to_owned(), json!(v));
            }
            if let Some(v) = total {
                out.insert("totalTokens".to_owned(), json!(v));
            }
        }
    }

    if out.is_empty() {
        None
    } else {
        Some(Value::Object(out))
    }
}

/// Mirrors `confirmedPiCost` in `src/agent-host/pi/usage.ts`:
/// zero counts only when `totalFromProvider === true`.
fn confirmed_pi_cost(raw_cost: Option<&Value>) -> Option<f64> {
    let cost = raw_cost?.as_object()?;
    let total = cost.get("total").and_then(non_neg_f64)?;
    if total > 0.0 {
        return Some(total);
    }
    if cost.get("totalFromProvider").and_then(Value::as_bool) == Some(true) {
        return Some(0.0);
    }
    None
}

fn clean_identifier(raw: Option<&Value>) -> Option<&str> {
    let val = raw?.as_str()?.trim();
    if val.is_empty()
        || val.len() > MAX_ID_BYTES
        || val.eq_ignore_ascii_case("unknown")
        || val.eq_ignore_ascii_case("unknown/unknown")
        || val.bytes().any(|b| b < 0x20 || b == 0x7F)
    {
        return None;
    }
    Some(val)
}

pub(super) fn non_neg_u64(v: &Value) -> Option<u64> {
    if let Some(u) = v.as_u64() {
        return Some(u);
    }
    let f = v.as_f64()?;
    if f.is_finite() && f >= 0.0 && f.fract() == 0.0 && f <= (u64::MAX as f64) {
        Some(f as u64)
    } else {
        None
    }
}

pub(super) fn non_neg_f64(v: &Value) -> Option<f64> {
    let f = v.as_f64()?;
    if f.is_finite() && f >= 0.0 {
        Some(f)
    } else {
        None
    }
}

pub(super) fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// Strips ANSI escape sequences and control characters from untrusted extension text.
pub(super) fn strip_ansi_and_controls(text: &str, allow_newlines: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1B' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    while let Some(next) = chars.next() {
                        if next == '\x07' {
                            break;
                        }
                        if next == '\x1B' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
            continue;
        }
        if c == '\r' {
            if allow_newlines {
                if chars.peek() != Some(&'\n') {
                    out.push('\n');
                }
            } else {
                out.push(' ');
            }
            continue;
        }
        if c == '\n' {
            if allow_newlines {
                out.push('\n');
            } else {
                out.push(' ');
            }
            continue;
        }
        if c.is_control() {
            continue;
        }
        out.push(c);
    }
    out
}
