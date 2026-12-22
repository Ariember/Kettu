//! Antigravity `transcript.jsonl` fallback usage scanner.
//! Streams JSONL lines containing `_tokens"`, filters cloned `origin_cascade_id`
//! entries, tracks `step_index` / `nextLineIndex`, and returns compact raw step
//! records so TypeScript resolves model placeholders from its single source of truth.

use std::sync::atomic::AtomicBool;

use memchr::memmem::Finder;
use napi_derive::napi;
use serde::Deserialize;
use serde_json::Value;

use crate::usage_lines::MAX_SAFE_OFFSET;
use crate::usage_records::common::{UsageError, parse_iso_ms, parse_json_line};
use crate::usage_records::stream::{
    StreamEvent, parse_max_inflated, parse_optional_cursor, stream_log_lines,
};

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeAntigravityTranscriptRequest {
    pub path: String,
    pub session_id: String,
    pub cursor_offset: Option<f64>,
    pub cursor_tail: Option<u32>,
    pub initial_line_index: Option<f64>,
    pub max_inflated: Option<f64>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeAntigravityTranscriptStep {
    pub step_index: f64,
    pub at: f64,
    pub response_model: Option<String>,
    pub model: Option<String>,
    pub model_display_name: Option<String>,
    pub input: f64,
    pub output: f64,
    pub thinking: Option<f64>,
    pub cache_read: f64,
    pub cache_write: f64,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeAntigravityTranscriptResult {
    pub steps: Vec<NativeAntigravityTranscriptStep>,
    pub next_line_index: f64,
    pub size: f64,
    pub mtime_ns: String,
    pub offset: f64,
    pub tail: Option<u32>,
    pub resumed: bool,
}

#[derive(Deserialize)]
struct TranscriptLine {
    origin_cascade_id: Option<Value>,
    input_tokens: Option<Value>,
    output_tokens: Option<Value>,
    cache_read_tokens: Option<Value>,
    cache_write_tokens: Option<Value>,
    cache_creation_tokens: Option<Value>,
    thinking_tokens: Option<Value>,
    step_index: Option<Value>,
    response_model: Option<Value>,
    model: Option<Value>,
    model_display_name: Option<Value>,
    created_at: Option<Value>,
}

fn non_neg_trunc(value: Option<&Value>) -> u64 {
    let Some(Value::Number(num)) = value else {
        return 0;
    };
    let Some(f) = num.as_f64() else {
        return 0;
    };
    if f.is_finite() && f > 0.0 {
        f.trunc().min(MAX_SAFE_OFFSET as f64) as u64
    } else {
        0
    }
}

fn non_neg_trunc_opt(value: Option<&Value>) -> Option<u64> {
    let v = non_neg_trunc(value);
    (v > 0).then_some(v)
}

pub(crate) fn scan_antigravity_transcript_sync(
    request: NativeAntigravityTranscriptRequest,
    cancelled: &AtomicBool,
) -> std::result::Result<NativeAntigravityTranscriptResult, UsageError> {
    let cursor = parse_optional_cursor(request.cursor_offset, request.cursor_tail)?;
    let max_inflated = parse_max_inflated(request.max_inflated)?;
    let initial_index = match request.initial_line_index {
        Some(v) if v.is_finite() && v >= 0.0 && v.fract() == 0.0 && v <= MAX_SAFE_OFFSET as f64 => {
            v as i64
        }
        Some(_) => {
            return Err(UsageError::InvalidArg(
                "Invalid Antigravity transcript initial line index".to_string(),
            ));
        }
        None => 0,
    };

    let norm_cid = request.session_id.trim().to_lowercase();
    let finder = Finder::new(b"_tokens\"");

    let mut fallback_at_ms: i64 = 0;
    let mut line_index: i64 = 0;
    let mut steps: Vec<NativeAntigravityTranscriptStep> = Vec::new();

    let summary = stream_log_lines(
        &request.path,
        cursor,
        max_inflated,
        false,
        cancelled,
        |event| match event {
            StreamEvent::Start { meta, resumed } => {
                fallback_at_ms = meta.fallback_at_ms;
                steps.clear();
                line_index = if resumed { initial_index } else { 0 };
                Ok(())
            }
            StreamEvent::Line { bytes: line, .. } => {
                if finder.find(line).is_none() {
                    return Ok(());
                }
                let Some(record) = parse_json_line::<TranscriptLine>(line) else {
                    return Ok(());
                };
                if let Some(Value::String(origin)) = record.origin_cascade_id.as_ref() {
                    let trimmed = origin.trim();
                    if !trimmed.is_empty() && trimmed.to_lowercase() != norm_cid {
                        return Ok(());
                    }
                }

                let input = non_neg_trunc(record.input_tokens.as_ref());
                let output = non_neg_trunc(record.output_tokens.as_ref());
                let cache_read = non_neg_trunc(record.cache_read_tokens.as_ref());
                let cw_primary = non_neg_trunc(record.cache_write_tokens.as_ref());
                let cache_write = if cw_primary > 0 {
                    cw_primary
                } else {
                    non_neg_trunc(record.cache_creation_tokens.as_ref())
                };
                if input == 0 && output == 0 && cache_read == 0 && cache_write == 0 {
                    return Ok(());
                }

                let step_index: i64 = if let Some(Value::Number(n)) = record.step_index.as_ref()
                    && let Some(f) = n.as_f64()
                    && f.is_finite()
                {
                    let idx = f.trunc() as i64;
                    if idx >= 0 && (idx as u64) < MAX_SAFE_OFFSET {
                        line_index = line_index.max(idx + 1);
                    }
                    idx
                } else {
                    let idx = line_index;
                    line_index = line_index.saturating_add(1);
                    idx
                };

                let at = record
                    .created_at
                    .as_ref()
                    .and_then(Value::as_str)
                    .and_then(parse_iso_ms)
                    .unwrap_or(fallback_at_ms);

                steps.push(NativeAntigravityTranscriptStep {
                    step_index: step_index as f64,
                    at: at as f64,
                    response_model: record
                        .response_model
                        .as_ref()
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    model: record
                        .model
                        .as_ref()
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    model_display_name: record
                        .model_display_name
                        .as_ref()
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    input: input as f64,
                    output: output as f64,
                    thinking: non_neg_trunc_opt(record.thinking_tokens.as_ref()).map(|v| v as f64),
                    cache_read: cache_read as f64,
                    cache_write: cache_write as f64,
                });
                Ok(())
            }
            StreamEvent::IncompleteTail(_) => Ok(()),
        },
    )?;

    Ok(NativeAntigravityTranscriptResult {
        steps,
        next_line_index: line_index as f64,
        size: summary.meta.size as f64,
        mtime_ns: summary.meta.mtime_ns.to_string(),
        offset: summary.offset as f64,
        tail: summary.tail,
        resumed: summary.resumed,
    })
}
