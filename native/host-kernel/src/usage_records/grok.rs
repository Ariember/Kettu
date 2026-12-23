//! Grok CLI `usage.json` + `meta.json` reader.
//! Reads and decodes bounded JSON files on Tokio's blocking pool, decodes platform
//! `file://` workspace URIs, and emits idempotent `NativeUsageRow` records.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use napi_derive::napi;
use serde_json::{Map, Value};

use crate::host_paths::open_nonblocking_readonly;
use crate::process_status::os_error_code;
use crate::usage_records::common::{
    NativeUsageRow, UsageError, io_code_description, json_trimmed_non_empty, normalize_model,
    parse_iso_ms,
};

/// Default per-file read cap (32 MiB), matching `MAX_JSON_BYTES` in `grok.ts`.
const DEFAULT_MAX_JSON_BYTES: u64 = 32 * 1024 * 1024;

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeGrokSessionRequest {
    pub usage_file: String,
    pub meta_file: Option<String>,
    pub agent_id: String,
    pub fallback_session_id: String,
    pub fallback_project: Option<String>,
    pub fallback_at: f64,
    pub platform: String,
    pub max_bytes: Option<f64>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeGrokSessionResult {
    pub parsed: bool,
    pub rows: Vec<NativeUsageRow>,
    pub warnings: Vec<String>,
}

struct GrokMeta {
    project: Option<String>,
    session_id: Option<String>,
    at: Option<i64>,
}

struct ExtractedModelUsage {
    model: String,
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
}

fn check_cancelled(cancelled: &AtomicBool) -> std::result::Result<(), UsageError> {
    if cancelled.load(Ordering::Acquire) {
        Err(UsageError::Cancelled)
    } else {
        Ok(())
    }
}

fn read_bounded_json(
    path: &str,
    max_bytes: u64,
    cancelled: &AtomicBool,
    warnings: &mut Vec<String>,
) -> std::result::Result<Option<Value>, UsageError> {
    check_cancelled(cancelled)?;
    let mut file = match open_nonblocking_readonly(Path::new(path)) {
        Ok(f) => f,
        Err(err) => {
            let code = os_error_code(&err);
            if code != "ENOENT" && code != "ENOTDIR" {
                warnings.push(format!(
                    "Could not read {path}: {}",
                    io_code_description(code)
                ));
            }
            return Ok(None);
        }
    };
    let meta = match file.metadata() {
        Ok(m) => m,
        Err(err) => {
            let code = os_error_code(&err);
            if code != "ENOENT" && code != "ENOTDIR" {
                warnings.push(format!(
                    "Could not read {path}: {}",
                    io_code_description(code)
                ));
            }
            return Ok(None);
        }
    };
    if !meta.is_file() {
        return Ok(None);
    }
    let size = meta.len();
    if size > max_bytes {
        warnings.push(format!(
            "Skipping oversized Grok file {path} ({size} bytes)"
        ));
        return Ok(None);
    }

    let mut bytes = Vec::with_capacity(size as usize);
    let mut chunk = [0u8; 64 * 1024];
    loop {
        check_cancelled(cancelled)?;
        let n = match file.read(&mut chunk) {
            Ok(n) => n,
            Err(err) => {
                let code = os_error_code(&err);
                if code != "ENOENT" && code != "ENOTDIR" {
                    warnings.push(format!(
                        "Could not read {path}: {}",
                        io_code_description(code)
                    ));
                }
                return Ok(None);
            }
        };
        if n == 0 {
            break;
        }
        if (bytes.len() as u64).saturating_add(n as u64) > max_bytes {
            warnings.push(format!(
                "Skipping oversized Grok file {path} (>{max_bytes} bytes)"
            ));
            return Ok(None);
        }
        bytes.extend_from_slice(&chunk[..n]);
    }

    let trimmed_bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
    if trimmed_bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }
    match serde_json::from_slice::<Value>(trimmed_bytes) {
        Ok(val) => Ok(Some(val)),
        Err(_) => {
            warnings.push(format!("Invalid JSON in {path}"));
            Ok(None)
        }
    }
}

fn first_defined<'a>(obj: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a Value> {
    for &key in keys {
        if let Some(val) = obj.get(key)
            && !val.is_null()
        {
            return Some(val);
        }
    }
    None
}

fn non_neg_int(value: Option<&Value>) -> u64 {
    let Some(val) = value else {
        return 0;
    };
    let num = match val {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                t.parse::<f64>().ok()
            }
        }
        _ => None,
    };
    match num {
        Some(f) if f.is_finite() && f > 0.0 => f.trunc() as u64,
        _ => 0,
    }
}

fn parse_timestamp(value: Option<&Value>) -> Option<i64> {
    let val = value?;
    match val {
        Value::Number(n) => {
            let f = n.as_f64()?;
            if !f.is_finite() || f <= 0.0 {
                return None;
            }
            if f < 1e12 {
                Some((f * 1000.0).trunc() as i64)
            } else {
                Some(f.trunc() as i64)
            }
        }
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            if is_numeric_str(trimmed) {
                let f = trimmed.parse::<f64>().ok()?;
                if f.is_finite() && f > 0.0 {
                    return Some(if f < 1e12 {
                        (f * 1000.0).trunc() as i64
                    } else {
                        f.trunc() as i64
                    });
                }
            }
            parse_iso_ms(trimmed)
        }
        _ => None,
    }
}

fn is_numeric_str(s: &str) -> bool {
    let mut saw_dot = false;
    let mut saw_digit = false;
    for &b in s.as_bytes() {
        if b.is_ascii_digit() {
            saw_digit = true;
        } else if b == b'.' && !saw_dot && saw_digit {
            saw_dot = true;
        } else {
            return false;
        }
    }
    saw_digit && !s.ends_with('.')
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_val(bytes[i + 1])?;
            let lo = hex_val(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn decode_workspace_path(raw: &str, is_windows: bool) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() < 7 || !trimmed.as_bytes()[..7].eq_ignore_ascii_case(b"file://") {
        return Some(trimmed.to_string());
    }
    let after = &trimmed[7..];
    // Split authority/host from pathname at first '/'.
    let slash = after.find('/')?;
    let host = &after[..slash];
    let raw_path = &after[slash..];
    // Strip query or fragment if any.
    let path_only = raw_path.split(['?', '#']).next().unwrap_or(raw_path);
    let mut pathname = percent_decode(path_only)?;
    if is_windows {
        if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
            return Some(format!("\\\\{host}{}", pathname.replace('/', "\\")));
        }
        let pb = pathname.as_bytes();
        if pb.len() >= 3 && pb[0] == b'/' && pb[1].is_ascii_alphabetic() && pb[2] == b':' {
            pathname.remove(0);
        }
        return Some(pathname.replace('/', "\\"));
    }
    if pathname.is_empty() {
        None
    } else {
        Some(pathname)
    }
}

fn parse_meta(value: Option<&Value>, is_windows: bool) -> GrokMeta {
    let Some(obj) = value.and_then(Value::as_object) else {
        return GrokMeta {
            project: None,
            session_id: None,
            at: None,
        };
    };

    let mut project: Option<String> = None;
    if let Some(Value::Array(list)) =
        first_defined(obj, &["workspacePaths", "workspace_paths", "workspaces"])
    {
        for item in list {
            if let Some(s) = item.as_str() {
                if let Some(decoded) = decode_workspace_path(s, is_windows) {
                    project = Some(decoded);
                    break;
                }
            } else if let Some(rec) = item.as_object()
                && let Some(cand) =
                    json_trimmed_non_empty(first_defined(rec, &["path", "uri", "root"]))
                && let Some(decoded) = decode_workspace_path(cand, is_windows)
            {
                project = Some(decoded);
                break;
            }
        }
    }
    if project.is_none()
        && let Some(single) = json_trimmed_non_empty(first_defined(
            obj,
            &[
                "workspacePath",
                "workspace_path",
                "workingDirectory",
                "working_directory",
                "cwd",
                "project",
            ],
        ))
    {
        project = decode_workspace_path(single, is_windows);
    }

    let session_id = json_trimmed_non_empty(first_defined(obj, &["sessionId", "session_id", "id"]))
        .map(str::to_string);
    let at = parse_timestamp(first_defined(
        obj,
        &[
            "updatedAt",
            "updated_at",
            "lastUpdatedAt",
            "last_updated_at",
            "createdAt",
            "created_at",
            "timestamp",
        ],
    ));

    GrokMeta {
        project,
        session_id,
        at,
    }
}

const TOKEN_KEYS: &[&str] = &[
    "inputTokens",
    "input_tokens",
    "promptTokens",
    "prompt_tokens",
    "outputTokens",
    "output_tokens",
    "completionTokens",
    "completion_tokens",
    "cachedReadTokens",
    "cached_read_tokens",
    "cacheReadTokens",
    "cache_read_tokens",
    "cacheReadInputTokens",
    "cache_read_input_tokens",
    "cachedInputTokens",
    "cached_input_tokens",
    "cacheCreationTokens",
    "cache_creation_tokens",
    "cacheWriteTokens",
    "cache_write_tokens",
    "cacheCreationInputTokens",
    "cache_creation_input_tokens",
];

fn has_any_token_key(record: &Map<String, Value>) -> bool {
    TOKEN_KEYS.iter().any(|&key| record.contains_key(key))
}

fn extract_token_row(
    record: &Map<String, Value>,
    model_raw: Option<&str>,
) -> Option<ExtractedModelUsage> {
    let cache_read = non_neg_int(first_defined(
        record,
        &[
            "cachedReadTokens",
            "cached_read_tokens",
            "cacheReadTokens",
            "cache_read_tokens",
            "cacheReadInputTokens",
            "cache_read_input_tokens",
            "cachedInputTokens",
            "cached_input_tokens",
        ],
    ));
    let cache_write = non_neg_int(first_defined(
        record,
        &[
            "cacheCreationTokens",
            "cache_creation_tokens",
            "cacheWriteTokens",
            "cache_write_tokens",
            "cacheCreationInputTokens",
            "cache_creation_input_tokens",
        ],
    ));
    let raw_input = non_neg_int(first_defined(
        record,
        &[
            "inputTokens",
            "input_tokens",
            "promptTokens",
            "prompt_tokens",
        ],
    ));
    let input = raw_input.saturating_sub(cache_read);
    let output = non_neg_int(first_defined(
        record,
        &[
            "outputTokens",
            "output_tokens",
            "completionTokens",
            "completion_tokens",
        ],
    ));
    if input == 0 && output == 0 && cache_read == 0 && cache_write == 0 {
        return None;
    }
    Some(ExtractedModelUsage {
        model: model_raw
            .map(|m| normalize_model(Some(m)))
            .unwrap_or_default(),
        input,
        output,
        cache_read,
        cache_write,
    })
}

fn extract_model_usages(source: &Value, fallback_model: Option<&str>) -> Vec<ExtractedModelUsage> {
    if let Some(arr) = source.as_array() {
        let mut out = Vec::new();
        for item in arr {
            let Some(rec) = item.as_object() else {
                continue;
            };
            let inner = rec.get("usage").and_then(Value::as_object).unwrap_or(rec);
            let model = json_trimmed_non_empty(first_defined(
                rec,
                &["modelId", "model_id", "model", "modelName", "name"],
            ))
            .or(fallback_model);
            if let Some(parsed) = extract_token_row(inner, model) {
                out.push(parsed);
            }
        }
        return out;
    }

    let Some(obj) = source.as_object() else {
        return Vec::new();
    };
    if has_any_token_key(obj) {
        let model = json_trimmed_non_empty(first_defined(
            obj,
            &["modelId", "model_id", "model", "modelName"],
        ))
        .or(fallback_model);
        return extract_token_row(obj, model).into_iter().collect();
    }

    let mut out = Vec::new();
    for (model_key, entry) in obj {
        let Some(rec) = entry.as_object() else {
            continue;
        };
        let inner = rec.get("usage").and_then(Value::as_object).unwrap_or(rec);
        if !has_any_token_key(inner) {
            continue;
        }
        let model = json_trimmed_non_empty(first_defined(rec, &["modelId", "model_id", "model"]))
            .or_else(|| {
                let t = model_key.trim();
                (!t.is_empty()).then_some(t)
            })
            .or(fallback_model);
        if let Some(parsed) = extract_token_row(inner, model) {
            out.push(parsed);
        }
    }
    out
}

fn format_turn_id(turn_obj: &Map<String, Value>, fallback_index: usize) -> String {
    if let Some(cand) = first_defined(
        turn_obj,
        &[
            "turn",
            "turnNumber",
            "turn_number",
            "turnIndex",
            "turn_index",
            "index",
            "id",
        ],
    ) {
        if let Some(n) = cand.as_f64()
            && n.is_finite()
        {
            return (n.trunc() as i64).to_string();
        }
        if let Some(s) = json_trimmed_non_empty(Some(cand)) {
            return s.to_string();
        }
    }
    fallback_index.to_string()
}

fn parse_usage_rows(
    root: &Map<String, Value>,
    agent_id: &str,
    fallback_session_id: &str,
    meta: &GrokMeta,
    fallback_at: i64,
) -> Vec<NativeUsageRow> {
    let session_id = json_trimmed_non_empty(first_defined(root, &["sessionId", "session_id"]))
        .map(str::to_string)
        .or_else(|| meta.session_id.clone())
        .unwrap_or_else(|| fallback_session_id.to_string());
    let primary_model = json_trimmed_non_empty(first_defined(
        root,
        &[
            "primaryModelId",
            "primary_model_id",
            "modelId",
            "model_id",
            "model",
        ],
    ));
    let root_at = parse_timestamp(first_defined(
        root,
        &[
            "updatedAt",
            "updated_at",
            "lastUpdatedAt",
            "last_updated_at",
            "timestamp",
            "createdAt",
            "created_at",
        ],
    ))
    .or(meta.at)
    .unwrap_or(fallback_at);

    let mut rows: Vec<NativeUsageRow> = Vec::new();
    let mut index_by_key: HashMap<String, usize> = HashMap::new();

    let turn_ts_keys = [
        "completedAt",
        "completed_at",
        "finishedAt",
        "finished_at",
        "updatedAt",
        "updated_at",
        "timestamp",
        "at",
        "createdAt",
        "created_at",
    ];
    let turn_model_keys = [
        "modelId",
        "model_id",
        "model",
        "primaryModelId",
        "primary_model_id",
    ];
    let model_source_keys = [
        "modelUsage",
        "model_usage",
        "models",
        "usageByModel",
        "usage_by_model",
        "usage",
    ];

    let raw_turns = first_defined(
        root,
        &[
            "turns",
            "turnUsage",
            "turn_usage",
            "usageByTurn",
            "usage_by_turn",
            "requests",
            "entries",
            "history",
            "steps",
        ],
    );

    if let Some(Value::Array(arr)) = raw_turns
        && !arr.is_empty()
    {
        for (i, item) in arr.iter().enumerate() {
            let Some(turn_obj) = item.as_object() else {
                continue;
            };
            let turn_id = format_turn_id(turn_obj, i + 1);
            let turn_at =
                parse_timestamp(first_defined(turn_obj, &turn_ts_keys)).unwrap_or(root_at);
            let turn_model =
                json_trimmed_non_empty(first_defined(turn_obj, &turn_model_keys)).or(primary_model);
            let extracted = match first_defined(turn_obj, &model_source_keys) {
                Some(src) => extract_model_usages(src, turn_model),
                None => extract_model_usages(item, turn_model),
            };
            for usage in extracted {
                push_grok_row(
                    &mut rows,
                    &mut index_by_key,
                    agent_id,
                    &session_id,
                    meta.project.as_deref(),
                    &turn_id,
                    turn_at,
                    usage,
                );
            }
        }
        return rows;
    }

    if let Some(Value::Object(turn_map)) = raw_turns
        && !turn_map.is_empty()
    {
        for (turn_key, entry) in turn_map {
            let Some(turn_obj) = entry.as_object() else {
                continue;
            };
            let turn_at =
                parse_timestamp(first_defined(turn_obj, &turn_ts_keys)).unwrap_or(root_at);
            let turn_model =
                json_trimmed_non_empty(first_defined(turn_obj, &turn_model_keys)).or(primary_model);
            let extracted = match first_defined(turn_obj, &model_source_keys) {
                Some(src) => extract_model_usages(src, turn_model),
                None => extract_model_usages(entry, turn_model),
            };
            for usage in extracted {
                push_grok_row(
                    &mut rows,
                    &mut index_by_key,
                    agent_id,
                    &session_id,
                    meta.project.as_deref(),
                    turn_key,
                    turn_at,
                    usage,
                );
            }
        }
        if !rows.is_empty() {
            return rows;
        }
    }

    let extracted = match first_defined(root, &model_source_keys) {
        Some(src) => extract_model_usages(src, primary_model),
        None => {
            let root_val = Value::Object(root.clone());
            extract_model_usages(&root_val, primary_model)
        }
    };
    for usage in extracted {
        push_grok_row(
            &mut rows,
            &mut index_by_key,
            agent_id,
            &session_id,
            meta.project.as_deref(),
            "0",
            root_at,
            usage,
        );
    }
    rows
}

#[allow(clippy::too_many_arguments)]
fn push_grok_row(
    rows: &mut Vec<NativeUsageRow>,
    index_by_key: &mut HashMap<String, usize>,
    agent_id: &str,
    session_id: &str,
    project: Option<&str>,
    turn_id: &str,
    at: i64,
    item: ExtractedModelUsage,
) {
    let key_model = if item.model.is_empty() {
        "unknown"
    } else {
        item.model.as_str()
    };
    let key = format!("grok:{session_id}:{turn_id}:{key_model}");
    if let Some(&idx) = index_by_key.get(&key) {
        let existing = &mut rows[idx];
        existing.input += item.input as f64;
        existing.output += item.output as f64;
        existing.cache_read += item.cache_read as f64;
        existing.cache_write += item.cache_write as f64;
        if (at as f64) > existing.at {
            existing.at = at as f64;
        }
        return;
    }
    let idx = rows.len();
    rows.push(NativeUsageRow {
        key: key.clone(),
        source: "log".to_string(),
        agent_id: agent_id.to_string(),
        session_id: Some(session_id.to_string()),
        project: project.map(str::to_string),
        model: item.model,
        at: at as f64,
        input: item.input as f64,
        output: item.output as f64,
        reasoning: None,
        cache_read: item.cache_read as f64,
        cache_write: item.cache_write as f64,
        cache_write_hour: 0.0,
        turn: 0,
        cost: None,
        copied: None,
    });
    index_by_key.insert(key, idx);
}

pub(crate) fn scan_grok_session_sync(
    request: NativeGrokSessionRequest,
    cancelled: &AtomicBool,
) -> std::result::Result<NativeGrokSessionResult, UsageError> {
    let max_bytes = match request.max_bytes {
        Some(v) if v.is_finite() && v > 0.0 => v.trunc() as u64,
        _ => DEFAULT_MAX_JSON_BYTES,
    };
    let mut warnings = Vec::new();
    let Some(usage_val) =
        read_bounded_json(&request.usage_file, max_bytes, cancelled, &mut warnings)?
    else {
        return Ok(NativeGrokSessionResult {
            parsed: false,
            rows: Vec::new(),
            warnings,
        });
    };
    let meta_val = match request.meta_file.as_deref() {
        Some(path) if !path.is_empty() => {
            read_bounded_json(path, max_bytes, cancelled, &mut warnings)?
        }
        _ => None,
    };
    let is_windows = request.platform == "win32";
    let mut meta = parse_meta(meta_val.as_ref(), is_windows);
    if meta.project.is_none() {
        meta.project = request.fallback_project;
    }
    let fallback_at = if request.fallback_at.is_finite() {
        request.fallback_at.trunc() as i64
    } else {
        0
    };
    let rows = match usage_val.as_object() {
        Some(root) => parse_usage_rows(
            root,
            &request.agent_id,
            &request.fallback_session_id,
            &meta,
            fallback_at,
        ),
        None => Vec::new(),
    };
    Ok(NativeGrokSessionResult {
        parsed: true,
        rows,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_chinese_and_percent_encoded_workspace_paths_without_panicking() {
        assert_eq!(
            decode_workspace_path("中文路径/项目", false).as_deref(),
            Some("中文路径/项目")
        );
        assert_eq!(
            decode_workspace_path("file:///E:/%E4%B8%AD%E6%96%87/demo", true).as_deref(),
            Some("E:\\中文\\demo")
        );
        assert_eq!(
            decode_workspace_path("FILE://server/%E9%A1%B9%E7%9B%AE/a", true).as_deref(),
            Some("\\\\server\\项目\\a")
        );
    }
}
