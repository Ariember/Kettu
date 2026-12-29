//! Claude Code JSONL/zstd usage log decoder.
//! Filters lines by `"usage"` and `{"type":"cost-state"`, decodes only assistant usage
//! metadata and output presence, deduplicates per message ID by
//! `stop_reason` / `output` / `cacheWrite1h`, tracks fork-copied lines, and computes
//! incremental cursor offsets and tail hashes in one pass.

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;

use memchr::memmem::Finder;
use napi_derive::napi;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::usage_records::common::{
    NativeUsageRow, UsageError, json_non_empty_str, json_pos_safe_int, normalize_model,
    parse_iso_ms, parse_json_line,
};
use crate::usage_records::stream::{
    LogEnd, StreamEvent, parse_max_inflated, parse_optional_cursor, stream_log_lines,
};
use crate::usage_records::unknown::{Observation, detect};

const TOTAL_PREFIX: &[u8] = b"{\"type\":\"cost-state\"";
const START_SLACK_MS: i64 = 10 * 60_000;

#[napi(object, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeModelTotal {
    pub model: String,
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub cache_write_hour: f64,
}

#[napi(object, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeRunningTotal {
    pub seq: f64,
    pub at: f64,
    pub until: Option<f64>,
    pub start: Option<f64>,
    pub base: bool,
    pub models: Vec<NativeModelTotal>,
}

#[napi(object, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeSessionTotals {
    pub session_id: String,
    pub agent_id: String,
    pub project: Option<String>,
    pub whole: bool,
    pub next: Option<f64>,
    pub totals: Vec<NativeRunningTotal>,
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeClaudeScanRequest {
    pub path: String,
    pub agent_id: String,
    pub session_id: Option<String>,
    pub cursor_offset: Option<f64>,
    pub cursor_tail: Option<u32>,
    pub cursor_state: Option<String>,
    pub max_inflated: Option<f64>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeClaudeScanResult {
    pub rows: Vec<NativeUsageRow>,
    pub unknown_keys: Vec<String>,
    pub size: f64,
    pub mtime_ns: String,
    pub offset: f64,
    pub tail: Option<u32>,
    pub resumed: bool,
    pub state_json: Option<String>,
    pub totals: Option<NativeSessionTotals>,
}

#[derive(Deserialize)]
struct ForkedFrom {
    #[serde(rename = "sessionId")]
    session_id: Option<Value>,
}

#[derive(Deserialize)]
struct ClaudeLine {
    #[serde(rename = "isApiErrorMessage")]
    is_api_error: Option<Value>,
    #[serde(rename = "type")]
    kind: Option<Value>,
    timestamp: Option<Value>,
    #[serde(rename = "sessionId")]
    session_id: Option<Value>,
    cwd: Option<Value>,
    #[serde(rename = "forkedFrom")]
    forked_from: Option<ForkedFrom>,
    message: Option<ClaudeMessage>,
}

#[derive(Deserialize)]
struct ClaudeMessage {
    id: Option<Value>,
    model: Option<Value>,
    stop_reason: Option<Value>,
    content: Option<Value>,
    usage_unknown: Option<Value>,
    usage: Option<ClaudeUsage>,
}

#[derive(Deserialize)]
struct ClaudeUsage {
    usage_unknown: Option<Value>,
    unknown: Option<Value>,
    estimated: Option<Value>,
    input_tokens: Option<Value>,
    output_tokens: Option<Value>,
    cache_read_input_tokens: Option<Value>,
    cache_creation_input_tokens: Option<Value>,
    cache_creation: Option<Value>,
}

#[derive(Deserialize)]
struct TotalLine {
    #[serde(rename = "sessionId")]
    session_id: Option<Value>,
    #[serde(rename = "startTime")]
    start_time: Option<Value>,
    #[serde(rename = "modelUsage")]
    model_usage: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LogState {
    first: i64,
    last: i64,
    project: Option<String>,
    copied: bool,
    counted: bool,
}

fn parse_log_state(raw: Option<&str>) -> Option<LogState> {
    let raw = raw?;
    let val: Value = serde_json::from_str(raw).ok()?;
    let obj = val.as_object()?;
    let first = obj.get("first")?.as_f64().filter(|v| v.is_finite())? as i64;
    let last = obj.get("last")?.as_f64().filter(|v| v.is_finite())? as i64;
    let project = obj
        .get("project")
        .and_then(Value::as_str)
        .map(str::to_string);
    let copied = obj.get("copied").and_then(Value::as_bool) == Some(true);
    let counted = obj.get("counted").and_then(Value::as_bool) == Some(true);
    Some(LogState {
        first,
        last,
        project,
        copied,
        counted,
    })
}

fn parse_model_totals(line: &TotalLine) -> Option<Vec<NativeModelTotal>> {
    let obj = line.model_usage.as_ref()?.as_object()?;
    let mut out = Vec::with_capacity(obj.len());
    for (model, usage) in obj {
        let u = usage.as_object();
        out.push(NativeModelTotal {
            model: normalize_model(Some(model)),
            input: json_pos_safe_int(u.and_then(|m| m.get("inputTokens"))) as f64,
            output: json_pos_safe_int(u.and_then(|m| m.get("outputTokens"))) as f64,
            cache_read: json_pos_safe_int(u.and_then(|m| m.get("cacheReadInputTokens"))) as f64,
            cache_write: json_pos_safe_int(u.and_then(|m| m.get("cacheCreationInputTokens")))
                as f64,
            cache_write_hour: json_pos_safe_int(
                u.and_then(|m| m.get("cacheCreationEphemeral1hInputTokens")),
            ) as f64,
        });
    }
    Some(out)
}

struct TotalsReader {
    session_id: String,
    agent_id: String,
    whole: bool,
    totals: Vec<NativeRunningTotal>,
    next: Option<i64>,
    state: Option<LogState>,
}

impl TotalsReader {
    fn new(session_id: String, agent_id: String, whole: bool, raw_state: Option<&str>) -> Self {
        let state = if whole {
            None
        } else {
            parse_log_state(raw_state)
        };
        Self {
            session_id,
            agent_id,
            whole,
            totals: Vec::new(),
            next: None,
            state,
        }
    }

    fn message(&mut self, at: i64, project: Option<&str>, copied: bool) {
        if self.next.is_none() {
            self.next = Some(at);
        }
        for total in &mut self.totals {
            if total.until.is_none() {
                total.until = Some(at as f64);
            }
        }
        let next_state = match self.state.take() {
            Some(prev) => LogState {
                first: prev.first,
                last: at,
                project: project.map(str::to_string).or(prev.project),
                copied: copied || prev.copied,
                counted: prev.counted,
            },
            None => LogState {
                first: at,
                last: at,
                project: project.map(str::to_string),
                copied,
                counted: false,
            },
        };
        self.state = Some(next_state);
    }

    fn total(&mut self, line_bytes: &[u8], seq: u64) {
        let Some(parsed) = parse_json_line::<TotalLine>(line_bytes) else {
            return;
        };
        let Some(models) = parse_model_totals(&parsed) else {
            return;
        };
        let Some(state) = self.state.as_mut() else {
            return;
        };
        let own =
            parsed.session_id.as_ref().and_then(Value::as_str) == Some(self.session_id.as_str());
        let start = parsed
            .start_time
            .as_ref()
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite());
        let carried = !state.counted
            && (state.copied
                || start.is_none()
                || (state.first as f64) - start.unwrap_or(0.0) > START_SLACK_MS as f64);
        self.totals.push(NativeRunningTotal {
            seq: seq as f64,
            at: state.last as f64,
            until: None,
            start,
            base: !own || carried,
            models,
        });
        if own {
            state.counted = true;
        }
    }

    fn result(&self) -> Option<NativeSessionTotals> {
        if !self.whole && self.totals.is_empty() && self.next.is_none() {
            return None;
        }
        Some(NativeSessionTotals {
            session_id: self.session_id.clone(),
            agent_id: self.agent_id.clone(),
            project: self.state.as_ref().and_then(|s| s.project.clone()),
            whole: self.whole,
            next: self.next.map(|v| v as f64),
            totals: self.totals.clone(),
        })
    }

    fn stored(&self) -> Option<String> {
        self.state
            .as_ref()
            .and_then(|s| serde_json::to_string(s).ok())
    }
}

struct MessageEntry {
    stopped: bool,
    generated: bool,
    explicit_unknown: bool,
    terminal_output: bool,
    output: u64,
    cache_write1h: u64,
    row: NativeUsageRow,
}

fn has_generated_output(content: Option<&Value>) -> bool {
    let non_empty = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .is_some_and(|text| !text.trim().is_empty())
    };
    if non_empty(content) {
        return true;
    }
    content.and_then(Value::as_array).is_some_and(|blocks| {
        blocks
            .iter()
            .any(|block| match block.get("type").and_then(Value::as_str) {
                Some("tool_use" | "server_tool_use" | "mcp_tool_use") => true,
                Some("text") => non_empty(block.get("text")),
                Some("thinking") => non_empty(block.get("thinking")),
                Some("redacted_thinking") => non_empty(block.get("data")),
                _ => false,
            })
    })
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
    let mut totals_reader: Option<TotalsReader> = None;

    let summary = stream_log_lines(
        &request.path,
        cursor,
        max_inflated,
        LogEnd::CompleteLines,
        cancelled,
        |event| match event {
            StreamEvent::Start { meta, resumed } => {
                fallback_at_ms = meta.fallback_at_ms;
                entries.clear();
                index_by_id.clear();
                totals_reader = request.session_id.as_ref().map(|sid| {
                    TotalsReader::new(
                        sid.clone(),
                        request.agent_id.clone(),
                        !resumed,
                        request.cursor_state.as_deref(),
                    )
                });
                Ok(())
            }
            StreamEvent::Line { bytes: line, end } => {
                if line.starts_with(TOTAL_PREFIX) {
                    if let Some(reader) = totals_reader.as_mut() {
                        reader.total(line, end);
                    }
                    return Ok(());
                }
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
                if parsed.is_api_error.as_ref().and_then(Value::as_bool) == Some(true)
                    || message.model.as_ref().and_then(Value::as_str) == Some("<synthetic>")
                {
                    return Ok(());
                }
                let Some(Value::String(id)) = message.id else {
                    return Ok(());
                };
                let Some(usage) = message.usage else {
                    return Ok(());
                };

                let at = parsed
                    .timestamp
                    .as_ref()
                    .and_then(Value::as_str)
                    .and_then(parse_iso_ms)
                    .unwrap_or(fallback_at_ms);
                let origin = parsed
                    .forked_from
                    .as_ref()
                    .and_then(|f| json_non_empty_str(f.session_id.as_ref()));
                let project = json_non_empty_str(parsed.cwd.as_ref());
                if let Some(reader) = totals_reader.as_mut() {
                    reader.message(at, project, origin.is_some());
                }

                let stop_reason = message.stop_reason.as_ref().and_then(Value::as_str);
                let stopped = stop_reason.is_some();
                let terminal_output = matches!(
                    stop_reason,
                    Some("tool_use" | "max_tokens" | "stop_sequence")
                );
                let output = json_pos_safe_int(usage.output_tokens.as_ref());
                let cache_write1h = usage
                    .cache_creation
                    .as_ref()
                    .and_then(Value::as_object)
                    .map(|obj| json_pos_safe_int(obj.get("ephemeral_1h_input_tokens")))
                    .unwrap_or(0);

                let existing_idx = index_by_id.get(&id).copied();
                let existing = existing_idx.map(|i| &entries[i]);
                let generated = existing.is_some_and(|entry| entry.generated)
                    || has_generated_output(message.content.as_ref());
                let explicit_unknown = existing.is_some_and(|entry| entry.explicit_unknown)
                    || [
                        message.usage_unknown,
                        usage.usage_unknown,
                        usage.unknown,
                        usage.estimated,
                    ]
                    .iter()
                    .any(|flag| flag.as_ref().and_then(Value::as_bool) == Some(true));
                if !replaces(existing, stopped, output, cache_write1h) {
                    if let Some(idx) = existing_idx {
                        entries[idx].generated = generated;
                        entries[idx].explicit_unknown = explicit_unknown;
                    }
                    return Ok(());
                }

                let input = json_pos_safe_int(usage.input_tokens.as_ref());
                let cache_read = json_pos_safe_int(usage.cache_read_input_tokens.as_ref());
                let cache_write = json_pos_safe_int(usage.cache_creation_input_tokens.as_ref());
                let session_id = origin
                    .or_else(|| json_non_empty_str(parsed.session_id.as_ref()))
                    .map(str::to_string);

                let row = NativeUsageRow {
                    key: format!("claude:{id}"),
                    source: "log".to_string(),
                    agent_id: request.agent_id.clone(),
                    session_id,
                    project: project.map(str::to_string),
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
                    copied: origin.map(|_| true),
                };

                let entry = MessageEntry {
                    stopped,
                    generated,
                    explicit_unknown,
                    terminal_output,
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

    let unknown = |entry: &MessageEntry| {
        entry.explicit_unknown || (entry.output == 0 && (entry.generated || entry.terminal_output))
    };
    entries.retain(|entry| {
        let row = &entry.row;
        unknown(entry)
            || row.input != 0.0
            || row.output != 0.0
            || row.cache_read != 0.0
            || row.cache_write != 0.0
    });
    let flags = detect(&entries, |entry| Observation {
        model: &entry.row.model,
        at: entry.row.at as i64,
        input: entry.row.input as i64,
        cache_read: entry.row.cache_read as i64,
        cache_write: entry.row.cache_write as i64,
        unknown: unknown(entry),
    });
    let mut unknown_keys = Vec::new();
    let mut rows = Vec::with_capacity(entries.len());
    for (entry, flag) in entries.into_iter().zip(flags) {
        if flag {
            unknown_keys.push(entry.row.key.clone());
        }
        rows.push(entry.row);
    }

    Ok(NativeClaudeScanResult {
        rows,
        unknown_keys,
        size: summary.meta.size as f64,
        mtime_ns: summary.meta.mtime_ns.to_string(),
        offset: summary.offset as f64,
        tail: summary.tail,
        resumed: summary.resumed,
        state_json: totals_reader.as_ref().and_then(TotalsReader::stored),
        totals: totals_reader.as_ref().and_then(TotalsReader::result),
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
                session_id: None,
                cursor_offset: None,
                cursor_tail: None,
                cursor_state: None,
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
                session_id: None,
                cursor_offset: Some(r1.offset),
                cursor_tail: r1.tail,
                cursor_state: r1.state_json,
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
