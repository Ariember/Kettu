//! Read only the fields used by usage, request details and ACP metrics. Unknown
//! length-delimited fields (including prompts and tool schemas) stay borrowed.
use std::collections::{BTreeMap, HashSet};

use napi::bindgen_prelude::{Error, Result, Uint8Array};
use napi_derive::napi;
use serde::Serialize;

use super::pricing::resolve_static_agy_placeholder;

enum Value<'a> {
    Number(u64),
    Bytes(&'a [u8]),
}

use Value::{Bytes, Number};

struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn varint(&mut self) -> u64 {
        let mut n = 0;
        let mut shift = 0;
        while let Some((&byte, rest)) = self.0.split_first() {
            self.0 = rest;
            if shift < 64 {
                n |= u64::from(byte & 0x7f) << shift;
                shift += 7;
            }
            if byte & 0x80 == 0 {
                break;
            }
        }
        n
    }

    fn take(&mut self, size: usize) -> &'a [u8] {
        let (field, rest) = self.0.split_at(size.min(self.0.len()));
        self.0 = rest;
        field
    }
}

impl<'a> Iterator for Fields<'a> {
    type Item = (u32, Value<'a>);

    fn next(&mut self) -> Option<Self::Item> {
        // Skip obsolete wire groups iteratively, even for corrupt nested input.
        let mut depth = 0usize;
        while !self.0.is_empty() {
            let tag = self.varint() as u32;
            let number = tag >> 3;
            if number == 0 {
                self.0 = &[];
                break;
            }
            let value = match tag & 7 {
                0 => Number(self.varint()),
                1 => {
                    self.take(8);
                    continue;
                }
                2 => {
                    let len = self.varint() as u32;
                    Bytes(self.take(len as usize))
                }
                3 => {
                    depth += 1;
                    continue;
                }
                4 => {
                    depth = depth.saturating_sub(1);
                    continue;
                }
                5 => {
                    self.take(4);
                    continue;
                }
                _ => {
                    self.0 = &[];
                    break;
                }
            };
            if depth == 0 {
                return Some((number, value));
            }
        }
        None
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes)).into_owned()
}

fn trimmed(bytes: &[u8]) -> Option<String> {
    let value = String::from_utf8_lossy(bytes);
    let value = value.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    (!value.is_empty()).then(|| value.to_owned())
}

fn millis(bytes: &[u8], duration: bool) -> Option<f64> {
    let (mut seconds, mut nanos) = (None, None);
    for field in Fields(bytes) {
        match field {
            (1, Number(n)) => seconds = Some(n as i64),
            (2, Number(n)) => nanos = Some(n as i32),
            _ => (),
        }
    }
    if seconds.is_none() && nanos.is_none() {
        return None;
    }
    let seconds = seconds.unwrap_or(0);
    let nanos_ms = f64::from(nanos.unwrap_or(0)) / 1e6;
    let base = seconds as f64 * 1000.0;
    if duration {
        let ms = base + (nanos_ms + 0.5).floor();
        (ms >= 0.0).then_some(ms)
    } else {
        (seconds > 0).then_some(base + nanos_ms.floor())
    }
}

fn model_enum(code: u32) -> Option<String> {
    let name = match code {
        0 => return None,
        246 => "gemini-2.5-pro",
        281 => "claude-4-sonnet",
        282 => "claude-4-sonnet-thinking",
        290 => "claude-4-opus",
        291 => "claude-4-opus-thinking",
        312 => "gemini-2.5-flash",
        313 => "gemini-2.5-flash-thinking",
        330 => "gemini-2.5-flash-lite",
        333 => "claude-sonnet-4-5",
        334 => "claude-sonnet-4-5-thinking",
        340 => "claude-haiku-4-5",
        341 => "claude-haiku-4-5-thinking",
        342 => "gpt-oss-120b-medium",
        _ => {
            let number = code.checked_sub(1000).unwrap_or(code);
            let key = format!("MODEL_PLACEHOLDER_M{number}");
            return Some(
                resolve_static_agy_placeholder(&key)
                    .map(str::to_owned)
                    .unwrap_or(key),
            );
        }
    };
    Some(name.to_owned())
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ModelUsage {
    pub model: Option<String>,
    pub input_tokens: f64,
    pub output_tokens: f64,
    pub cache_read_tokens: f64,
    pub thinking_output_tokens: Option<f64>,
    response_output_tokens: Option<f64>,
    api_provider: Option<String>,
    pub request_id: Option<String>,
}

fn usage(data: &[u8]) -> ModelUsage {
    let mut out = ModelUsage::default();
    for field in Fields(data) {
        match field {
            (1, Number(n)) => out.model = model_enum(n as u32),
            (1, Bytes(raw)) => {
                if let Some(m) = trimmed(raw) {
                    out.model = Some(m);
                }
            }
            (2, Number(n)) => out.input_tokens = n as f64,
            (3, Number(n)) => out.output_tokens = n as f64,
            (5, Number(n)) => out.cache_read_tokens = n as f64,
            (6, Number(n)) => {
                out.api_provider = match n as u32 {
                    1 => Some("internal"),
                    3 => Some("google-vertex"),
                    24 => Some("google-gemini"),
                    26 => Some("anthropic-vertex"),
                    30 => Some("google-evergreen"),
                    31 => Some("openai-vertex"),
                    _ => None,
                }
                .map(str::to_owned)
            }
            (7 | 11, Bytes(raw)) if out.request_id.is_none() => out.request_id = trimmed(raw),
            (9, Number(n)) if n > 0 => out.thinking_output_tokens = Some(n as f64),
            (10, Number(n)) if n > 0 => out.response_output_tokens = Some(n as f64),
            _ => (),
        }
    }
    out
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct RetryInfo {
    error: Option<String>,
    reason_code: Option<u32>,
    delay_ms: Option<f64>,
    usage: Option<ModelUsage>,
}

fn retry(data: &[u8]) -> RetryInfo {
    let mut out = RetryInfo::default();
    for field in Fields(data) {
        match field {
            (2, Bytes(raw)) => out.usage = Some(usage(raw)),
            (3, Bytes(raw)) => {
                if let Some(mut error) = trimmed(raw) {
                    if error.encode_utf16().take(241).count() > 240 {
                        let mut left = 239;
                        error = error
                            .chars()
                            .take_while(|c| {
                                if left < c.len_utf16() {
                                    return false;
                                }
                                left -= c.len_utf16();
                                true
                            })
                            .collect();
                        error.push('\u{2026}');
                    }
                    out.error = Some(error);
                }
            }
            (5, Number(n)) if n as u32 > 0 => out.reason_code = Some(n as u32),
            (7, Bytes(raw)) => out.delay_ms = millis(raw, true),
            _ => (),
        }
    }
    out
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Step {
    pub created_at_ms: Option<f64>,
    viewable_at_ms: Option<f64>,
    pub finished_generating_at_ms: Option<f64>,
    pub completed_at_ms: Option<f64>,
    pub model_usage: Option<ModelUsage>,
    pub generator_model: Option<String>,
    pub step_index: u32,
    pub gen_metadata_idx: Option<u32>,
    pub origin_cascade_id: Option<String>,
    retries: Vec<RetryInfo>,
}

pub(super) fn step(data: &[u8], fallback: u32, details: bool) -> Step {
    let mut out = Step {
        step_index: fallback,
        ..Step::default()
    };
    for field in Fields(data) {
        match field {
            (1, Bytes(raw)) => out.created_at_ms = millis(raw, false),
            (6, Bytes(raw)) if details => out.viewable_at_ms = millis(raw, false),
            (7, Bytes(raw)) => out.finished_generating_at_ms = millis(raw, false),
            (8, Bytes(raw)) => out.completed_at_ms = millis(raw, false),
            (9, Bytes(raw)) => out.model_usage = Some(usage(raw)),
            (11, Number(n)) => out.generator_model = model_enum(n as u32),
            (20, Bytes(raw)) => {
                for nested in Fields(raw) {
                    match nested {
                        (2, Number(n)) => out.step_index = n as u32,
                        (3, Number(n)) => out.gen_metadata_idx = Some(n as u32),
                        (4, Bytes(id)) => {
                            if let Some(id) = trimmed(id) {
                                out.origin_cascade_id = Some(id.to_lowercase());
                            }
                        }
                        _ => (),
                    }
                }
            }
            (28, Bytes(raw)) if details => out.retries.push(retry(raw)),
            _ => (),
        }
    }
    out
}

#[derive(Default, Serialize)]
struct TokenChild {
    name: String,
    tokens: i32,
}

#[derive(Default, Serialize)]
struct TokenGroup {
    name: String,
    r#type: u32,
    source: u32,
    tokens: i32,
    children: Vec<TokenChild>,
}

fn group(bytes: &[u8]) -> TokenGroup {
    let mut out = TokenGroup::default();
    for field in Fields(bytes) {
        match field {
            (1, Bytes(raw)) => out.name = text(raw),
            (2, Number(n)) => out.r#type = n as u32,
            (3, Number(n)) => out.source = n as u32,
            (4, Number(n)) => out.tokens = (n as i32).max(0),
            (5, Bytes(raw)) => {
                let mut child = TokenChild::default();
                for nested in Fields(raw) {
                    match nested {
                        (1, Bytes(name)) => child.name = text(name),
                        (3 | 4, Number(n)) => child.tokens = (n as i32).max(0),
                        _ => (),
                    }
                }
                out.children.push(child);
            }
            _ => (),
        }
    }
    out
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct ContextWindow {
    estimated_tokens_used: i32,
    max_context_tokens: i32,
    total_tokens: i32,
    groups: Vec<TokenGroup>,
}

fn context(bytes: &[u8]) -> Option<ContextWindow> {
    let mut out = ContextWindow::default();
    for field in Fields(bytes) {
        match field {
            (1, Number(n)) => out.estimated_tokens_used = (n as i32).max(0),
            (4, Number(n)) => out.max_context_tokens = (n as i32).max(0),
            (3, Bytes(raw)) => {
                for nested in Fields(raw) {
                    match nested {
                        (1, Bytes(data)) => out.groups.push(group(data)),
                        (2, Number(n)) => out.total_tokens = (n as i32).max(0),
                        _ => (),
                    }
                }
            }
            _ => (),
        }
    }
    if out.total_tokens == 0 {
        out.total_tokens = out.estimated_tokens_used;
    }
    (!out.groups.is_empty() || out.estimated_tokens_used > 0 || out.max_context_tokens > 0)
        .then_some(out)
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Generation {
    pub model: Option<String>,
    pub response_model: Option<String>,
    pub model_display_name: Option<String>,
    pub usage: Option<ModelUsage>,
    ttft_ms: Option<f64>,
    streaming_duration_ms: Option<f64>,
    pub extra_meta: BTreeMap<String, String>,
    retries: Vec<RetryInfo>,
    context_window: Option<ContextWindow>,
}

#[derive(PartialEq)]
pub(super) enum Detail {
    Usage,
    Metrics,
    Context,
}

pub(super) fn generation(data: &[u8], detail: Detail) -> Option<Generation> {
    let chat = Fields(data).find_map(|field| match field {
        (1, Bytes(chat)) => Some(chat),
        _ => None,
    })?;
    let mut out = Generation::default();
    for field in Fields(chat) {
        match field {
            (3, Number(n)) => out.model = model_enum(n as u32),
            (4, Bytes(raw)) => out.usage = Some(usage(raw)),
            (9, Bytes(raw)) if detail == Detail::Context => {
                for (number, value) in Fields(raw) {
                    if let (10, Bytes(bytes)) = (number, value) {
                        out.context_window = context(bytes);
                    }
                }
            }
            (11, Bytes(raw)) if detail != Detail::Usage => out.ttft_ms = millis(raw, true),
            (12, Bytes(raw)) if detail != Detail::Usage => {
                out.streaming_duration_ms = millis(raw, true)
            }
            (17, Bytes(raw)) if detail != Detail::Usage => out.retries.push(retry(raw)),
            (19, Bytes(raw)) => {
                if let Some(model) = trimmed(raw) {
                    out.response_model = Some(model);
                }
            }
            (20, Bytes(raw)) => {
                let mut key = &[][..];
                let mut value = &[][..];
                for entry in Fields(raw) {
                    match entry {
                        (1, Bytes(k)) => key = k,
                        (2, Bytes(v)) => value = v,
                        _ => (),
                    }
                }
                if !key.is_empty() && (detail != Detail::Usage || key == b"model_enum") {
                    out.extra_meta.insert(text(key), text(value));
                }
            }
            (21, Bytes(raw)) => {
                if let Some(name) = trimmed(raw) {
                    out.model_display_name = Some(name);
                }
            }
            _ => (),
        }
    }
    Some(out)
}

#[napi]
pub fn decode_agy_step(bytes: Uint8Array, fallback_idx: u32) -> Result<String> {
    serde_json::to_string(&step(&bytes, fallback_idx, true))
        .map_err(|_| Error::from_reason("Failed to encode step metadata"))
}

#[napi]
pub fn decode_agy_generation(bytes: Uint8Array, include_context: bool) -> Result<Option<String>> {
    let detail = if include_context {
        Detail::Context
    } else {
        Detail::Metrics
    };
    generation(&bytes, detail)
        .map(|metadata| serde_json::to_string(&metadata))
        .transpose()
        .map_err(|_| Error::from_reason("Failed to encode generation metadata"))
}

#[napi]
pub fn decode_agy_parent_ids(bytes: Uint8Array) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for (_, field) in Fields(&bytes) {
        let Bytes(raw) = field else { continue };
        let Some(id) = trimmed(raw) else { continue };
        if id.len() == 36
            && id.bytes().enumerate().all(|(index, b)| {
                if matches!(index, 8 | 13 | 18 | 23) {
                    b == b'-'
                } else {
                    b.is_ascii_hexdigit()
                }
            })
        {
            let id = id.to_ascii_lowercase();
            if seen.insert(id.clone()) {
                ids.push(id);
            }
        }
    }
    ids
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_corrupt_groups_and_oversized_fields_without_recursion_or_allocation() {
        let mut data = vec![0x0b; 20_000];
        data.extend_from_slice(&[0x4a, 2, 0x10, 0x7f]);
        data.extend(std::iter::repeat_n(0x0c, 20_000));
        data.extend_from_slice(&[0x4a, 0xff, 0xff, 0xff, 0xff, 0x0f, 0x10, 3]);
        let decoded = step(&data, 15, false);
        assert_eq!(decoded.step_index, 15);
        assert_eq!(decoded.model_usage.unwrap().input_tokens, 3.0);
        assert!(generation(&[0x80; 100], Detail::Usage).is_none());
    }
}
