//! Claude Code JSONL/zstd usage log decoder.
//! Filters lines by `"usage"`, decodes only assistant usage metadata (skipping
//! message content), deduplicates per message ID by `stop_reason` / `output` /
//! `cacheWrite1h`, and computes incremental cursor offsets and tail hashes in one pass.

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;

use memchr::memmem::Finder;
use napi_derive::napi;
use serde::Deserialize;
use serde_json::Value;

use crate::usage_records::common::{
    NativeUsageRow, UsageError, json_non_empty_str, json_pos_safe_int, normalize_model,
    parse_iso_ms, parse_json_line,
};
use crate::usage_records::stream::{
    StreamEvent, parse_max_inflated, parse_optional_cursor, stream_log_lines,
};

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeClaudeScanRequest {
    pub path: String,
    pub agent_id: String,
    pub cursor_offset: Option<f64>,
    pub cursor_tail: Option<u32>,
    pub max_inflated: Option<f64>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeClaudeScanResult {
    pub rows: Vec<NativeUsageRow>,
    pub size: f64,
    pub mtime_ns: String,
    pub offset: f64,
    pub tail: Option<u32>,
    pub resumed: bool,
}

#[derive(Deserialize)]
struct ClaudeLine {
    #[serde(rename = "type")]
    kind: Option<Value>,
    timestamp: Option<Value>,
    #[serde(rename = "sessionId")]
    session_id: Option<Value>,
    cwd: Option<Value>,
    message: Option<ClaudeMessage>,
}

#[derive(Deserialize)]
struct ClaudeMessage {
    id: Option<Value>,
    model: Option<Value>,
    stop_reason: Option<Value>,
    usage: Option<ClaudeUsage>,
}

#[derive(Deserialize)]
struct ClaudeUsage {
    input_tokens: Option<Value>,
    output_tokens: Option<Value>,
    cache_read_input_tokens: Option<Value>,
    cache_creation_input_tokens: Option<Value>,
    cache_creation: Option<Value>,
}

struct MessageEntry {
    stopped: bool,
    output: u64,
    cache_write1h: u64,
    row: NativeUsageRow,
}

fn replaces(known: Option<&MessageEntry>, stopped: bool, output: u64, cache_write1h: u64) -> bool {
    let Some(existing) = known else {
        return true;
    };
    if stopped != existing.stopped {
        return stopped;
    }
    if output != existing.output {
        return output > existing.output;
    }
    cache_write1h > existing.cache_write1h
}

pub(crate) fn scan_claude_log_sync(
    request: NativeClaudeScanRequest,
    cancelled: &AtomicBool,
) -> std::result::Result<NativeClaudeScanResult, UsageError> {
    let cursor = parse_optional_cursor(request.cursor_offset, request.cursor_tail)?;
    let max_inflated = parse_max_inflated(request.max_inflated)?;
    let finder = Finder::new(b"\"usage\"");

    let mut fallback_at_ms: i64 = 0;
    let mut entries: Vec<MessageEntry> = Vec::new();
    let mut index_by_id: HashMap<String, usize> = HashMap::new();

    let summary = stream_log_lines(
        &request.path,
        cursor,
        max_inflated,
        false,
        cancelled,
        |event| match event {
            StreamEvent::Start { meta, .. } => {
                fallback_at_ms = meta.fallback_at_ms;
                entries.clear();
                index_by_id.clear();
                Ok(())
            }
            StreamEvent::Line { bytes: line, .. } => {
                if finder.find(line).is_none() {
                    return Ok(());
                }
                let Some(parsed) = parse_json_line::<ClaudeLine>(line) else {
                    return Ok(());
                };
                if parsed.kind.as_ref().and_then(Value::as_str) != Some("assistant") {
                    return Ok(());
                }
                let Some(message) = parsed.message else {
                    return Ok(());
                };
                let Some(Value::String(id)) = message.id else {
                    return Ok(());
                };
                let Some(usage) = message.usage else {
                    return Ok(());
                };

                let stopped = matches!(message.stop_reason, Some(Value::String(_)));
                let output = json_pos_safe_int(usage.output_tokens.as_ref());
                let cache_write1h = usage
                    .cache_creation
                    .as_ref()
                    .and_then(Value::as_object)
                    .map(|obj| json_pos_safe_int(obj.get("ephemeral_1h_input_tokens")))
                    .unwrap_or(0);

                let existing_idx = index_by_id.get(&id).copied();
                let existing = existing_idx.map(|i| &entries[i]);
                if !replaces(existing, stopped, output, cache_write1h) {
                    return Ok(());
                }

                let input = json_pos_safe_int(usage.input_tokens.as_ref());
                let cache_read = json_pos_safe_int(usage.cache_read_input_tokens.as_ref());
                let cache_write = json_pos_safe_int(usage.cache_creation_input_tokens.as_ref());
                let at = parsed
                    .timestamp
                    .as_ref()
                    .and_then(Value::as_str)
                    .and_then(parse_iso_ms)
                    .unwrap_or(fallback_at_ms);

                let row = NativeUsageRow {
                    key: format!("claude:{id}"),
                    source: "log".to_string(),
                    agent_id: request.agent_id.clone(),
                    session_id: json_non_empty_str(parsed.session_id.as_ref()).map(str::to_string),
                    project: json_non_empty_str(parsed.cwd.as_ref()).map(str::to_string),
                    model: normalize_model(json_non_empty_str(message.model.as_ref())),
                    at: at as f64,
                    input: input as f64,
                    output: output as f64,
                    reasoning: None,
                    cache_read: cache_read as f64,
                    cache_write: cache_write as f64,
                    cache_write_hour: cache_write1h as f64,
                    turn: 0,
                    cost: None,
                };

                let entry = MessageEntry {
                    stopped,
                    output,
                    cache_write1h,
                    row,
                };
                if let Some(idx) = existing_idx {
                    entries[idx] = entry;
                } else {
                    let idx = entries.len();
                    entries.push(entry);
                    index_by_id.insert(id, idx);
                }
                Ok(())
            }
            StreamEvent::IncompleteTail(_) => Ok(()),
        },
    )?;

    let rows: Vec<NativeUsageRow> = entries
        .into_iter()
        .map(|entry| entry.row)
        .filter(|row| {
            row.input > 0.0 || row.output > 0.0 || row.cache_read > 0.0 || row.cache_write > 0.0
        })
        .collect();

    Ok(NativeClaudeScanResult {
        rows,
        size: summary.meta.size as f64,
        mtime_ns: summary.meta.mtime_ns.to_string(),
        offset: summary.offset as f64,
        tail: summary.tail,
        resumed: summary.resumed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deduplicates_by_stop_reason_output_and_cache_write_1h_and_resumes_zst() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "kettu-claude-test-{}-{}.jsonl.zst",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));

        let line1 = r#"{"type":"assistant","timestamp":"2026-12-18T10:00:00.000Z","sessionId":"s1","cwd":"/repo","message":{"id":"m1","model":"claude-sonnet-4-6-20260101","stop_reason":null,"usage":{"input_tokens":10,"output_tokens":5,"cache_creation_input_tokens":1200,"cache_creation":{"ephemeral_1h_input_tokens":0}}}}"#;
        let line2 = r#"{"type":"assistant","timestamp":"2026-12-18T10:00:01.000Z","sessionId":"s1","cwd":"/repo","message":{"id":"m1","model":"claude-sonnet-4-6-20260101","stop_reason":"end_turn","usage":{"input_tokens":10,"output_tokens":5,"cache_creation_input_tokens":1200,"cache_creation":{"ephemeral_1h_input_tokens":1200}}}}"#;
        let line3 = r#"{"type":"user","content":"ignore me"}"#;
        let broken = r#"{"type":"assistant","usage":BROKEN"#;

        let part1 = format!("{line1}\n{line3}\n{broken}\n");
        let full = format!("{part1}{line2}\n{{\"partial\":true");

        std::fs::write(
            &path,
            zstd::stream::encode_all(part1.as_bytes(), 0).unwrap(),
        )
        .unwrap();

        let cancelled = AtomicBool::new(false);
        let r1 = scan_claude_log_sync(
            NativeClaudeScanRequest {
                path: path.to_string_lossy().into_owned(),
                agent_id: "claude-code".to_string(),
                cursor_offset: None,
                cursor_tail: None,
                max_inflated: None,
            },
            &cancelled,
        )
        .unwrap();
        assert_eq!(r1.rows.len(), 1);
        assert_eq!(r1.rows[0].key, "claude:m1");
        assert_eq!(r1.rows[0].model, "claude-sonnet-4-6");
        assert_eq!(r1.rows[0].cache_write_hour, 0.0);

        std::fs::write(&path, zstd::stream::encode_all(full.as_bytes(), 0).unwrap()).unwrap();
        let r2 = scan_claude_log_sync(
            NativeClaudeScanRequest {
                path: path.to_string_lossy().into_owned(),
                agent_id: "claude-code".to_string(),
                cursor_offset: Some(r1.offset),
                cursor_tail: r1.tail,
                max_inflated: None,
            },
            &cancelled,
        )
        .unwrap();
        assert!(r2.resumed);
        assert_eq!(r2.rows.len(), 1);
        assert_eq!(r2.rows[0].cache_write_hour, 1200.0);

        let _ = std::fs::remove_file(&path);
    }
}
