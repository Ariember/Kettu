//! Pi JSONL/zstd usage log decoder.
//! Filters lines by `"usage"`, `"model_change"`, or `"session"` before JSON parsing,
//! preserves `PiCursorState` v1 compatibility, and matches `src/agent-host/pi/usage.ts`.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use memchr::memmem::Finder;
use napi_derive::napi;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::usage_records::common::{
    NativeUsageRow, UsageError, json_non_neg_f64, json_non_neg_safe_int, json_trimmed_non_empty,
    normalize_model, parse_iso_ms, parse_json_line,
};
use crate::usage_records::stream::{
    LogEnd, StreamEvent, parse_max_inflated, parse_optional_cursor, stream_log_lines,
};

const STATE_VERSION: u32 = 1;

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativePiScanRequest {
    pub path: String,
    pub agent_id: String,
    pub cursor_offset: Option<f64>,
    pub cursor_tail: Option<u32>,
    pub cursor_state: Option<String>,
    pub max_inflated: Option<f64>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativePiScanResult {
    pub rows: Vec<NativeUsageRow>,
    pub size: f64,
    pub mtime_ns: String,
    pub offset: f64,
    pub tail: Option<u32>,
    pub state_json: String,
    pub resumed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PiCursorState {
    v: u32,
    session_id: Option<String>,
    project: Option<String>,
    model: Option<String>,
}

fn restore_state(raw: Option<&str>) -> Option<PiCursorState> {
    let text = raw?;
    let val: Value = serde_json::from_str(text).ok()?;
    let obj = val.as_object()?;
    if obj.get("v")?.as_u64()? != u64::from(STATE_VERSION) {
        return None;
    }
    Some(PiCursorState {
        v: STATE_VERSION,
        session_id: obj
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_string),
        project: obj
            .get("project")
            .and_then(Value::as_str)
            .map(str::to_string),
        model: obj.get("model").and_then(Value::as_str).map(str::to_string),
    })
}

fn session_id_from_pi_file(file: &str) -> Option<String> {
    let raw_name = Path::new(file).file_name()?.to_str()?;
    let name = raw_name.strip_suffix(".zst").unwrap_or(raw_name);
    let stem = name.strip_suffix(".jsonl")?;
    let id = match stem.find('_') {
        Some(idx) => &stem[idx + 1..],
        None => stem,
    }
    .trim();
    (!id.is_empty()).then(|| id.to_string())
}

fn pi_model_name(value: Option<&Value>) -> Option<&str> {
    let trimmed = json_trimmed_non_empty(value)?;
    if trimmed.eq_ignore_ascii_case("unknown") || trimmed.eq_ignore_ascii_case("unknown/unknown") {
        return None;
    }
    Some(trimmed)
}

fn confirmed_pi_cost(usage: &Map<String, Value>) -> Option<f64> {
    let cost = usage.get("cost")?.as_object()?;
    let total = json_non_neg_f64(cost.get("total"))?;
    if total > 0.0 {
        return Some(total);
    }
    if cost.get("totalFromProvider").and_then(Value::as_bool) == Some(true) {
        Some(0.0)
    } else {
        None
    }
}

struct ParsedPiUsage {
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
    cost: Option<f64>,
    has_tokens: bool,
}

fn parse_pi_usage(raw: Option<&Value>) -> Option<ParsedPiUsage> {
    let usage = raw?.as_object()?;
    let input = json_non_neg_safe_int(usage.get("input"));
    let output = json_non_neg_safe_int(usage.get("output"));
    let cache_read = json_non_neg_safe_int(usage.get("cacheRead"));
    let cache_write = json_non_neg_safe_int(usage.get("cacheWrite"));
    let reasoning = json_non_neg_safe_int(usage.get("reasoning"));
    let cost = confirmed_pi_cost(usage);

    if input.is_none()
        && output.is_none()
        && cache_read.is_none()
        && cache_write.is_none()
        && reasoning.is_none()
        && cost.is_none()
    {
        return None;
    }

    let in_v = input.unwrap_or(0);
    let out_v = output.unwrap_or(0);
    let cr_v = cache_read.unwrap_or(0);
    let cw_v = cache_write.unwrap_or(0);
    let has_tokens = in_v
        .saturating_add(out_v)
        .saturating_add(cr_v)
        .saturating_add(cw_v)
        > 0;
    Some(ParsedPiUsage {
        input: in_v,
        output: out_v,
        cache_read: cr_v,
        cache_write: cw_v,
        cost,
        has_tokens,
    })
}

fn parse_epoch_ms(value: Option<&Value>) -> Option<i64> {
    let Value::Number(num) = value? else {
        return None;
    };
    let f = num.as_f64()?;
    if f.is_finite() && f > 0.0 {
        Some(f.trunc() as i64)
    } else {
        None
    }
}

fn js_round(x: f64) -> i64 {
    (x + 0.5).floor() as i64
}

fn parse_pi_at(
    entry_ts: Option<&Value>,
    message_ts: Option<&Value>,
    duration_ms: Option<&Value>,
) -> Option<i64> {
    let entry_at = entry_ts.and_then(Value::as_str).and_then(parse_iso_ms);
    let msg_at = parse_epoch_ms(message_ts);
    let duration = json_non_neg_f64(duration_ms);

    let mut sent_at = msg_at;
    let mut ended_at = entry_at;

    if sent_at.is_none()
        && let (Some(ended), Some(dur)) = (ended_at, duration)
    {
        sent_at = Some(js_round(ended as f64 - dur).max(0));
    }
    if ended_at.is_none()
        && let (Some(sent), Some(dur)) = (sent_at, duration)
    {
        ended_at = Some(js_round(sent as f64 + dur));
    }
    if let (Some(sent), Some(ended)) = (sent_at, ended_at)
        && ended < sent
    {
        ended_at = Some(match duration {
            Some(dur) => js_round(sent as f64 + dur),
            None => sent,
        });
    }
    if sent_at.is_none() && ended_at.is_some() {
        sent_at = ended_at;
    }
    ended_at.or(sent_at)
}

fn read_record(
    record: &Map<String, Value>,
    state: &mut PiCursorState,
    file: &str,
    line_end: u64,
    fallback_at: i64,
    agent_id: &str,
) -> Option<NativeUsageRow> {
    let kind = record.get("type").and_then(Value::as_str)?;
    match kind {
        "session" => {
            if let Some(id) = json_trimmed_non_empty(record.get("id")) {
                state.session_id = Some(id.to_string());
            }
            state.project = json_trimmed_non_empty(record.get("cwd")).map(str::to_string);
            None
        }
        "model_change" => {
            if let Some(next_model) =
                pi_model_name(record.get("modelId")).or_else(|| pi_model_name(record.get("model")))
            {
                state.model = Some(next_model.to_string());
            }
            None
        }
        "message" => {
            let message = record.get("message")?.as_object()?;
            if message.get("role").and_then(Value::as_str) != Some("assistant") {
                return None;
            }
            let parsed = parse_pi_usage(message.get("usage"))?;
            if !parsed.has_tokens {
                return None;
            }
            let raw_model = pi_model_name(message.get("model")).or(state.model.as_deref());
            let at = parse_pi_at(
                record.get("timestamp"),
                message.get("timestamp"),
                message.get("durationMs"),
            )
            .unwrap_or(fallback_at);
            let key = match json_trimmed_non_empty(record.get("id")) {
                Some(entry_id) => format!("pi:{entry_id}:{at}"),
                None => format!(
                    "pi:line:{}:{line_end}",
                    state.session_id.as_deref().unwrap_or(file)
                ),
            };
            Some(NativeUsageRow {
                key,
                source: "log".to_string(),
                agent_id: agent_id.to_string(),
                session_id: state.session_id.clone(),
                project: state.project.clone(),
                model: raw_model
                    .map(|m| normalize_model(Some(m)))
                    .unwrap_or_default(),
                at: at as f64,
                input: parsed.input as f64,
                output: parsed.output as f64,
                reasoning: None,
                cache_read: parsed.cache_read as f64,
                cache_write: parsed.cache_write as f64,
                cache_write_hour: 0.0,
                turn: 0,
                cost: parsed.cost,
                copied: None,
            })
        }
        "usage" => {
            let usage_val = match record.get("usage") {
                Some(val) if !val.is_null() => Some(val),
                _ => None,
            };
            let parsed = match usage_val {
                Some(v) => parse_pi_usage(Some(v))?,
                None => {
                    let as_val = Value::Object(record.clone());
                    parse_pi_usage(Some(&as_val))?
                }
            };
            if !parsed.has_tokens {
                return None;
            }
            let raw_model = pi_model_name(record.get("model"))
                .or_else(|| pi_model_name(record.get("modelId")))
                .or(state.model.as_deref());
            let at = parse_pi_at(record.get("timestamp"), None, record.get("durationMs"))
                .unwrap_or(fallback_at);
            let key = match json_trimmed_non_empty(record.get("id")) {
                Some(entry_id) => format!("pi:u:{entry_id}:{at}"),
                None => format!(
                    "pi:u:line:{}:{line_end}",
                    state.session_id.as_deref().unwrap_or(file)
                ),
            };
            Some(NativeUsageRow {
                key,
                source: "log".to_string(),
                agent_id: agent_id.to_string(),
                session_id: state.session_id.clone(),
                project: state.project.clone(),
                model: raw_model
                    .map(|m| normalize_model(Some(m)))
                    .unwrap_or_default(),
                at: at as f64,
                input: parsed.input as f64,
                output: parsed.output as f64,
                reasoning: None,
                cache_read: parsed.cache_read as f64,
                cache_write: parsed.cache_write as f64,
                cache_write_hour: 0.0,
                turn: 0,
                cost: parsed.cost,
                copied: None,
            })
        }
        _ => None,
    }
}

pub(crate) fn scan_pi_log_sync(
    request: NativePiScanRequest,
    cancelled: &AtomicBool,
) -> std::result::Result<NativePiScanResult, UsageError> {
    let parsed_state = restore_state(request.cursor_state.as_deref());
    let cursor = if parsed_state.is_some() {
        parse_optional_cursor(request.cursor_offset, request.cursor_tail)?
    } else {
        None
    };
    let max_inflated = parse_max_inflated(request.max_inflated)?;

    let f_usage = Finder::new(b"\"usage\"");
    let f_model = Finder::new(b"\"model_change\"");
    let f_session = Finder::new(b"\"session\"");

    let fresh_state = || PiCursorState {
        v: STATE_VERSION,
        session_id: session_id_from_pi_file(&request.path),
        project: None,
        model: None,
    };

    let mut state = fresh_state();
    let mut fallback_at_ms: i64 = 0;
    let mut rows: Vec<NativeUsageRow> = Vec::new();

    let summary = stream_log_lines(
        &request.path,
        cursor,
        max_inflated,
        LogEnd::CompleteLines,
        cancelled,
        |event| match event {
            StreamEvent::Start { meta, resumed } => {
                fallback_at_ms = meta.fallback_at_ms;
                rows.clear();
                state = if resumed {
                    parsed_state.clone().unwrap_or_else(fresh_state)
                } else {
                    fresh_state()
                };
                Ok(())
            }
            StreamEvent::Line {
                bytes: line,
                end: line_end,
            } => {
                if f_usage.find(line).is_none()
                    && f_model.find(line).is_none()
                    && f_session.find(line).is_none()
                {
                    return Ok(());
                }
                let Some(Value::Object(record)) = parse_json_line::<Value>(line) else {
                    return Ok(());
                };
                if let Some(row) = read_record(
                    &record,
                    &mut state,
                    &request.path,
                    line_end,
                    fallback_at_ms,
                    &request.agent_id,
                ) {
                    rows.push(row);
                }
                Ok(())
            }
            StreamEvent::IncompleteTail(_) => Ok(()),
        },
    )?;

    let state_json = serde_json::to_string(&state)
        .map_err(|_| UsageError::Processing("Could not encode Pi cursor state"))?;

    Ok(NativePiScanResult {
        rows,
        size: summary.meta.size as f64,
        mtime_ns: summary.meta.mtime_ns.to_string(),
        offset: summary.offset as f64,
        tail: summary.tail,
        state_json,
        resumed: summary.resumed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pi_session_model_change_cost_and_incremental_resume() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "2026-12-18_pi-file-id-{}.jsonl",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));

        let part1 = concat!(
            "{\"type\":\"session\",\"id\":\"pi-s1\",\"cwd\":\"/repo/pi\"}\n",
            "{\"type\":\"model_change\",\"modelId\":\"claude-sonnet-4-6\"}\n",
            "{\"type\":\"toolResult\",\"text\":\"giant payload without usage\"}\n"
        );
        let part2 = concat!(
            "{\"type\":\"message\",\"id\":\"m1\",\"timestamp\":\"2026-12-18T10:00:05.000Z\",",
            "\"message\":{\"role\":\"assistant\",\"timestamp\":1797588000000,\"durationMs\":5000,",
            "\"usage\":{\"input\":500,\"output\":120,\"cacheRead\":100,\"cacheWrite\":0,",
            "\"cost\":{\"total\":0.015}}}}\n"
        );
        std::fs::write(&path, part1).unwrap();

        let cancelled = AtomicBool::new(false);
        let r1 = scan_pi_log_sync(
            NativePiScanRequest {
                path: path.to_string_lossy().into_owned(),
                agent_id: "pi".to_string(),
                cursor_offset: None,
                cursor_tail: None,
                cursor_state: None,
                max_inflated: None,
            },
            &cancelled,
        )
        .unwrap();
        assert!(r1.rows.is_empty());

        std::fs::write(&path, format!("{part1}{part2}")).unwrap();
        let r2 = scan_pi_log_sync(
            NativePiScanRequest {
                path: path.to_string_lossy().into_owned(),
                agent_id: "pi".to_string(),
                cursor_offset: Some(r1.offset),
                cursor_tail: r1.tail,
                cursor_state: Some(r1.state_json),
                max_inflated: None,
            },
            &cancelled,
        )
        .unwrap();
        assert!(r2.resumed);
        assert_eq!(r2.rows.len(), 1);
        assert_eq!(r2.rows[0].session_id.as_deref(), Some("pi-s1"));
        assert_eq!(r2.rows[0].project.as_deref(), Some("/repo/pi"));
        assert_eq!(r2.rows[0].model, "claude-sonnet-4-6");
        assert_eq!(r2.rows[0].input, 500.0);
        assert_eq!(r2.rows[0].output, 120.0);
        assert_eq!(r2.rows[0].cost, Some(0.015));

        let _ = std::fs::remove_file(&path);
    }
}
