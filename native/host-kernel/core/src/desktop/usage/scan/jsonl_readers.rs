//! JSON and JSONL local log readers for Pi, Oh My Pi, Gemini CLI, GitHub Copilot,
//! CodeBuddy, Qoder / Qoder CN, Grok CLI, and Mistral Vibe.
//! Mirrors `native/host-kernel/src/usage_records/{pi,grok}.rs` and
//! `src/agent-host/usage/readers/{pi,omp,gemini,copilot,codebuddy,qoder,grok,mistral-vibe}.ts`.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::path::Path;

use memchr::memmem::Finder;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::super::db::{FileCursor, FileCursorInput, UsageRowInput, UsageStore};
use super::super::locations::canonical_location_key;
use super::super::pricing::normalize_model;
use super::stream::{
    CursorCheck, DEFAULT_MAX_INFLATED, StreamEvent, file_mtime_ns, json_non_neg_f64,
    json_non_neg_safe_int, json_pos_safe_int, json_trimmed_non_empty, parse_iso_ms,
    parse_json_line, stream_log_lines,
};

fn may_be_dir(ft: &fs::FileType) -> bool {
    ft.is_dir() || ft.is_symlink()
}

fn read_bounded_bytes(path: &Path, max_bytes: u64) -> Option<Vec<u8>> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > max_bytes {
        return None;
    }
    let file = File::open(path).ok()?;
    let mut buf = Vec::with_capacity((meta.len() as usize).min(65_536));
    file.take(max_bytes + 1).read_to_end(&mut buf).ok()?;
    if buf.len() as u64 > max_bytes {
        return None;
    }
    Some(buf)
}

fn parse_flexible_ts(value: Option<&Value>) -> Option<i64> {
    let val = value?;
    match val {
        Value::Number(n) => {
            let f = n.as_f64()?;
            if !f.is_finite() || f <= 0.0 {
                return None;
            }
            Some(if f < 1e12 {
                (f * 1000.0).trunc() as i64
            } else {
                f.trunc() as i64
            })
        }
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            let mut saw_dot = false;
            let mut saw_digit = false;
            let mut is_num = true;
            for &b in trimmed.as_bytes() {
                if b.is_ascii_digit() {
                    saw_digit = true;
                } else if b == b'.' && !saw_dot && saw_digit {
                    saw_dot = true;
                } else {
                    is_num = false;
                    break;
                }
            }
            if is_num
                && saw_digit
                && !trimmed.ends_with('.')
                && let Ok(f) = trimmed.parse::<f64>()
                && f.is_finite()
                && f > 0.0
            {
                return Some(if f < 1e12 {
                    (f * 1000.0).trunc() as i64
                } else {
                    f.trunc() as i64
                });
            }
            parse_iso_ms(trimmed)
        }
        _ => None,
    }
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

// ===========================================================================
// 1. Pi & Oh My Pi (`pi` / `omp`)
// ===========================================================================

const PI_STATE_VERSION: u32 = 1;
const PI_MAX_DEPTH: usize = 3;
const OMP_TITLE_PROBE_BYTES: usize = 4096;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PiCursorState {
    v: u32,
    session_id: Option<String>,
    project: Option<String>,
    model: Option<String>,
}

fn restore_pi_state(raw: Option<&str>) -> Option<PiCursorState> {
    let val: Value = serde_json::from_str(raw?).ok()?;
    let obj = val.as_object()?;
    if obj.get("v")?.as_u64()? != u64::from(PI_STATE_VERSION) {
        return None;
    }
    Some(PiCursorState {
        v: PI_STATE_VERSION,
        session_id: obj
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_owned),
        project: obj
            .get("project")
            .and_then(Value::as_str)
            .map(str::to_owned),
        model: obj.get("model").and_then(Value::as_str).map(str::to_owned),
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
    (!id.is_empty()).then(|| id.to_owned())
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
    Some(ParsedPiUsage {
        input: in_v,
        output: out_v,
        cache_read: cr_v,
        cache_write: cw_v,
        cost,
        has_tokens: in_v
            .saturating_add(out_v)
            .saturating_add(cr_v)
            .saturating_add(cw_v)
            > 0,
    })
}

fn parse_pi_epoch_ms(value: Option<&Value>) -> Option<i64> {
    let f = value?.as_f64()?;
    (f.is_finite() && f > 0.0).then_some(f.trunc() as i64)
}

fn parse_pi_at(
    entry_ts: Option<&Value>,
    message_ts: Option<&Value>,
    duration_ms: Option<&Value>,
) -> Option<i64> {
    let entry_at = entry_ts.and_then(Value::as_str).and_then(parse_iso_ms);
    let msg_at = parse_pi_epoch_ms(message_ts);
    let duration = json_non_neg_f64(duration_ms);
    let js_round = |x: f64| (x + 0.5).floor() as i64;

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

fn opens_with_omp_title_slot(path: &Path) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut buf = [0u8; OMP_TITLE_PROBE_BYTES];
    let Ok(n) = file.read(&mut buf) else {
        return false;
    };
    if n == 0 {
        return false;
    }
    let slice = &buf[..n];
    let line = match slice.iter().position(|&b| b == b'\n') {
        Some(pos) => &slice[..pos],
        None => slice,
    };
    let Ok(text) = std::str::from_utf8(line) else {
        return false;
    };
    let trimmed = text.trim();
    if !trimmed.starts_with('{') {
        return false;
    }
    serde_json::from_str::<Value>(trimmed)
        .ok()
        .and_then(|v| v.get("type").and_then(Value::as_str).map(|t| t == "title"))
        .unwrap_or(false)
}

fn lists_within_depth(peer_root_keys: &[String], file_key: &str, is_windows: bool) -> bool {
    let sep = if is_windows { '\\' } else { '/' };
    peer_root_keys.iter().any(|root| {
        let prefix = if root.ends_with(sep) {
            root.as_str().to_owned()
        } else {
            format!("{root}{sep}")
        };
        let Some(rel) = file_key.strip_prefix(&prefix) else {
            return false;
        };
        if rel.is_empty() {
            return false;
        }
        let segs = rel.split(sep).count();
        segs > 0 && segs - 1 <= PI_MAX_DEPTH
    })
}

fn walk_pi_dir(
    dir: &Path,
    depth: usize,
    home: &str,
    is_windows: bool,
    visited: &mut HashSet<String>,
    out: &mut Vec<String>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut subdirs = Vec::new();
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let full = entry.path();
        if !ft.is_dir()
            && entry
                .file_name()
                .to_str()
                .is_some_and(|n| n.ends_with(".jsonl") || n.ends_with(".jsonl.zst"))
        {
            out.push(full.to_string_lossy().into_owned());
            continue;
        }
        if depth < PI_MAX_DEPTH && may_be_dir(&ft) {
            subdirs.push(full);
        }
    }
    for sub in subdirs {
        let Ok(meta) = fs::metadata(&sub) else {
            continue;
        };
        if !meta.is_dir() {
            continue;
        }
        let key = canonical_location_key(&sub.to_string_lossy(), home, is_windows);
        if visited.insert(key) {
            walk_pi_dir(&sub, depth + 1, home, is_windows, visited, out);
        }
    }
}

fn read_pi_record(
    record: &Map<String, Value>,
    state: &mut PiCursorState,
    file: &str,
    line_end: u64,
    fallback_at: i64,
    agent_id: &str,
    key_prefix: &str,
) -> Option<UsageRowInput> {
    let kind = record.get("type").and_then(Value::as_str)?;
    match kind {
        "session" => {
            if let Some(id) = json_trimmed_non_empty(record.get("id")) {
                state.session_id = Some(id.to_owned());
            }
            state.project = json_trimmed_non_empty(record.get("cwd")).map(str::to_owned);
            None
        }
        "model_change" => {
            if let Some(next_model) =
                pi_model_name(record.get("modelId")).or_else(|| pi_model_name(record.get("model")))
            {
                state.model = Some(next_model.to_owned());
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
                Some(entry_id) => format!("{key_prefix}:{entry_id}:{at}"),
                None => format!(
                    "{key_prefix}:line:{}:{line_end}",
                    state.session_id.as_deref().unwrap_or(file)
                ),
            };
            Some(UsageRowInput {
                key,
                source: "log".to_owned(),
                agent_id: agent_id.to_owned(),
                session_id: state.session_id.clone(),
                project: state.project.clone(),
                model: raw_model.map(normalize_model).unwrap_or_default(),
                at,
                input: parsed.input as i64,
                output: parsed.output as i64,
                reasoning: None,
                cache_read: parsed.cache_read as i64,
                cache_write: parsed.cache_write as i64,
                cache_write_1h: 0,
                turn: 0,
                model_turn: None,
                cost: parsed.cost,
                copied: false,
                usage_unknown: false,
            })
        }
        "usage" => {
            let parsed = match record.get("usage") {
                Some(v) if !v.is_null() => parse_pi_usage(Some(v))?,
                _ => {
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
                Some(entry_id) => format!("{key_prefix}:u:{entry_id}:{at}"),
                None => format!(
                    "{key_prefix}:u:line:{}:{line_end}",
                    state.session_id.as_deref().unwrap_or(file)
                ),
            };
            Some(UsageRowInput {
                key,
                source: "log".to_owned(),
                agent_id: agent_id.to_owned(),
                session_id: state.session_id.clone(),
                project: state.project.clone(),
                model: raw_model.map(normalize_model).unwrap_or_default(),
                at,
                input: parsed.input as i64,
                output: parsed.output as i64,
                reasoning: None,
                cache_read: parsed.cache_read as i64,
                cache_write: parsed.cache_write as i64,
                cache_write_1h: 0,
                turn: 0,
                model_turn: None,
                cost: parsed.cost,
                copied: false,
                usage_unknown: false,
            })
        }
        _ => None,
    }
}

fn read_pi_file(
    file: &str,
    agent_id: &str,
    key_prefix: &str,
    cursor: Option<&FileCursor>,
) -> std::io::Result<(Vec<UsageRowInput>, FileCursorInput)> {
    let parsed_state = restore_pi_state(cursor.and_then(|c| c.state.as_deref()));
    let check = if parsed_state.is_some() {
        cursor.and_then(|c| {
            (c.offset > 0)
                .then_some(c.tail)
                .flatten()
                .map(|tail| CursorCheck {
                    offset: c.offset,
                    tail,
                })
        })
    } else {
        None
    };

    let f_usage = Finder::new(b"\"usage\"");
    let f_model = Finder::new(b"\"model_change\"");
    let f_session = Finder::new(b"\"session\"");

    let fresh_state = || PiCursorState {
        v: PI_STATE_VERSION,
        session_id: session_id_from_pi_file(file),
        project: None,
        model: None,
    };

    let mut state = fresh_state();
    let mut fallback_at = 0i64;
    let mut rows = Vec::new();
    let mut by_key: HashMap<String, usize> = HashMap::new();

    let summary = stream_log_lines(
        Path::new(file),
        check,
        DEFAULT_MAX_INFLATED,
        |ev| match ev {
            StreamEvent::Start { meta, resumed } => {
                fallback_at = meta.fallback_at_ms;
                rows.clear();
                by_key.clear();
                state = if resumed {
                    parsed_state.clone().unwrap_or_else(&fresh_state)
                } else {
                    fresh_state()
                };
            }
            StreamEvent::Line { bytes: line, end } => {
                if f_usage.find(line).is_none()
                    && f_model.find(line).is_none()
                    && f_session.find(line).is_none()
                {
                    return;
                }
                let Some(Value::Object(obj)) = parse_json_line::<Value>(line) else {
                    return;
                };
                if let Some(row) = read_pi_record(
                    &obj,
                    &mut state,
                    file,
                    end,
                    fallback_at,
                    agent_id,
                    key_prefix,
                ) {
                    if let Some(&idx) = by_key.get(&row.key) {
                        rows[idx] = row;
                    } else {
                        let idx = rows.len();
                        by_key.insert(row.key.clone(), idx);
                        rows.push(row);
                    }
                }
            }
            StreamEvent::IncompleteTail(_) => {}
        },
    )?;

    let state_json = serde_json::to_string(&state).ok();
    Ok((
        rows,
        FileCursorInput {
            id: file.to_owned(),
            agent_id: agent_id.to_owned(),
            size: summary.meta.size,
            mtime_ns: summary.meta.mtime_ns,
            offset: summary.offset,
            tail: summary.tail,
            state: state_json,
        },
    ))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn scan_pi_or_omp(
    store: &mut UsageStore,
    agent_id: &str,
    is_omp: bool,
    roots: &[String],
    peer_roots: &[String],
    home: &str,
    is_windows: bool,
    now_ms: i64,
) -> Result<(bool, bool), &'static str> {
    let key_prefix = if is_omp { "omp" } else { "pi" };
    let peer_keys: Vec<String> = peer_roots
        .iter()
        .map(|r| canonical_location_key(r, home, is_windows))
        .collect();

    let mut found_any = false;
    let mut had_error = false;
    let mut seen_files = HashSet::new();
    let mut candidates = Vec::new();

    for root in roots {
        let root_path = Path::new(root);
        match fs::read_dir(root_path) {
            Ok(_) => {}
            Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                continue;
            }
            Err(_) => {
                had_error = true;
                continue;
            }
        }
        found_any = true;
        let mut visited = HashSet::new();
        visited.insert(canonical_location_key(root, home, is_windows));
        let mut raw = Vec::new();
        walk_pi_dir(root_path, 0, home, is_windows, &mut visited, &mut raw);
        for file in raw {
            let key = canonical_location_key(&file, home, is_windows);
            if !peer_keys.is_empty() && lists_within_depth(&peer_keys, &key, is_windows) {
                let is_title = opens_with_omp_title_slot(Path::new(&file));
                if is_omp != is_title {
                    continue;
                }
            }
            if !seen_files.insert(key) {
                continue;
            }
            let Ok(meta) = fs::metadata(&file) else {
                continue;
            };
            if meta.is_file() {
                candidates.push((file, meta.len(), file_mtime_ns(&meta)));
            }
        }
    }

    if !found_any {
        return Ok((false, had_error));
    }

    for (file, size, mtime_ns) in candidates {
        let stored = store.cursor(&file)?;
        let cursor = stored.filter(|c| c.agent_id == agent_id);
        if cursor.as_ref().is_some_and(|c| c.unchanged(size, mtime_ns)) {
            continue;
        }
        match read_pi_file(&file, agent_id, key_prefix, cursor.as_ref()) {
            Ok((rows, next_cursor)) => {
                store.write_batch(&rows, Some(&next_cursor), None, now_ms)?;
            }
            Err(_) => had_error = true,
        }
    }
    Ok((true, had_error))
}

// ===========================================================================
// 2. Gemini CLI (`gemini`)
// ===========================================================================

const GEMINI_MAX_BYTES: u64 = 64 * 1024 * 1024;

struct GeminiCandidate {
    file: String,
    project_dir: Option<String>,
    parent_session: Option<String>,
}

fn read_gemini_project_root(hash_dir: &Path) -> Option<String> {
    let bytes = read_bounded_bytes(&hash_dir.join(".project_root"), 64 * 1024)?;
    let s = String::from_utf8(bytes).ok()?;
    let trimmed = s.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn collect_gemini_chats(
    chats_dir: &Path,
    project_dir: Option<&str>,
    out: &mut Vec<GeminiCandidate>,
) {
    let Ok(entries) = fs::read_dir(chats_dir) else {
        return;
    };
    let entries: Vec<fs::DirEntry> = entries.flatten().collect();
    let names: HashSet<String> = entries
        .iter()
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();

    for entry in entries {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let full = entry.path();
        if !ft.is_dir()
            && name.starts_with("session-")
            && (name.ends_with(".jsonl") || name.ends_with(".json"))
        {
            if let Some(stem) = name.strip_suffix(".json")
                && names.contains(&format!("{stem}.jsonl"))
            {
                continue;
            }
            out.push(GeminiCandidate {
                file: full.to_string_lossy().into_owned(),
                project_dir: project_dir.map(str::to_owned),
                parent_session: None,
            });
            continue;
        }
        if may_be_dir(&ft)
            && let Ok(subs) = fs::read_dir(&full)
        {
            for sub in subs.flatten() {
                let Ok(sft) = sub.file_type() else {
                    continue;
                };
                if !sft.is_dir()
                    && sub
                        .file_name()
                        .to_str()
                        .is_some_and(|n| n.ends_with(".jsonl"))
                {
                    out.push(GeminiCandidate {
                        file: sub.path().to_string_lossy().into_owned(),
                        project_dir: project_dir.map(str::to_owned),
                        parent_session: Some(name.clone()),
                    });
                }
            }
        }
    }
}

fn parse_gemini_document(raw: &str) -> Option<(Option<String>, Vec<Map<String, Value>>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(Value::Object(whole)) = serde_json::from_str::<Value>(trimmed) {
        let messages = whole
            .get("messages")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_object().cloned())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let sid = json_trimmed_non_empty(whole.get("sessionId")).map(str::to_owned);
        return Some((sid, messages));
    }

    let mut session_id: Option<String> = None;
    let mut messages: Vec<Map<String, Value>> = Vec::new();
    let mut index_by_id: HashMap<String, usize> = HashMap::new();
    let mut saw_record = false;

    let upsert = |msg: Map<String, Value>,
                  messages: &mut Vec<Map<String, Value>>,
                  index: &mut HashMap<String, usize>| {
        let Some(id) = json_trimmed_non_empty(msg.get("id")).map(str::to_owned) else {
            return;
        };
        if let Some(&existing) = index.get(&id) {
            messages[existing] = msg;
        } else {
            index.insert(id, messages.len());
            messages.push(msg);
        }
    };

    for line in raw.lines() {
        let text = line.trim();
        if text.is_empty() {
            continue;
        }
        let Ok(Value::Object(record)) = serde_json::from_str::<Value>(text) else {
            continue;
        };
        saw_record = true;
        if let Some(rewind_id) = json_trimmed_non_empty(record.get("$rewindTo")) {
            if let Some(&idx) = index_by_id.get(rewind_id) {
                for removed in messages.drain(idx..) {
                    if let Some(id) = json_trimmed_non_empty(removed.get("id")) {
                        index_by_id.remove(id);
                    }
                }
            } else {
                messages.clear();
                index_by_id.clear();
            }
            continue;
        }
        if json_trimmed_non_empty(record.get("id")).is_some() {
            upsert(record, &mut messages, &mut index_by_id);
            continue;
        }
        if let Some(set_obj) = record.get("$set").and_then(Value::as_object) {
            if let Some(next_sid) = json_trimmed_non_empty(set_obj.get("sessionId")) {
                session_id = Some(next_sid.to_owned());
            }
            if let Some(arr) = set_obj.get("messages").and_then(Value::as_array) {
                messages.clear();
                index_by_id.clear();
                for item in arr {
                    if let Some(obj) = item.as_object() {
                        upsert(obj.clone(), &mut messages, &mut index_by_id);
                    }
                }
            }
            continue;
        }
        if let Some(rec_sid) = json_trimmed_non_empty(record.get("sessionId")) {
            session_id = Some(rec_sid.to_owned());
            if let Some(arr) = record.get("messages").and_then(Value::as_array) {
                for item in arr {
                    if let Some(obj) = item.as_object() {
                        upsert(obj.clone(), &mut messages, &mut index_by_id);
                    }
                }
            }
        }
    }

    saw_record.then_some((session_id, messages))
}

pub(super) fn scan_gemini(
    store: &mut UsageStore,
    agent_id: &str,
    roots: &[String],
    home: &str,
    is_windows: bool,
    now_ms: i64,
) -> Result<(bool, bool), &'static str> {
    let mut found_any = false;
    let mut had_error = false;
    let mut seen = HashSet::new();
    let mut candidates = Vec::new();

    for root in roots {
        let root_path = Path::new(root);
        let entries = match fs::read_dir(root_path) {
            Ok(iter) => iter,
            Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                continue;
            }
            Err(_) => {
                had_error = true;
                continue;
            }
        };
        found_any = true;
        let mut raw = Vec::new();
        if root_path.file_name().and_then(|n| n.to_str()) == Some("chats") {
            let proj = root_path.parent().and_then(read_gemini_project_root);
            collect_gemini_chats(root_path, proj.as_deref(), &mut raw);
        } else {
            for entry in entries.flatten() {
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if !may_be_dir(&ft) {
                    continue;
                }
                let hash_dir = entry.path();
                let proj = read_gemini_project_root(&hash_dir);
                collect_gemini_chats(&hash_dir.join("chats"), proj.as_deref(), &mut raw);
            }
        }
        for item in raw {
            let key = canonical_location_key(&item.file, home, is_windows);
            if seen.insert(key) {
                candidates.push(item);
            }
        }
    }

    if !found_any {
        return Ok((false, had_error));
    }

    for item in candidates {
        let Ok(meta) = fs::metadata(&item.file) else {
            continue;
        };
        if !meta.is_file() || meta.len() > GEMINI_MAX_BYTES {
            continue;
        }
        let size = meta.len();
        let mtime_ns = file_mtime_ns(&meta);
        let stored = store.cursor(&item.file)?;
        let cursor = stored.filter(|c| c.agent_id == agent_id);
        if cursor.as_ref().is_some_and(|c| c.unchanged(size, mtime_ns)) {
            continue;
        }
        let Some(bytes) = read_bounded_bytes(Path::new(&item.file), GEMINI_MAX_BYTES) else {
            had_error = true;
            continue;
        };
        let raw_text = String::from_utf8_lossy(&bytes);
        let fallback_at = (mtime_ns / 1_000_000) as i64;
        let mut rows = Vec::new();
        let Some((doc_sid, messages)) = parse_gemini_document(&raw_text) else {
            if !raw_text.trim().is_empty() {
                had_error = true;
            }
            continue;
        };
        {
            let fallback_sid = Path::new(&item.file)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("session")
                .to_owned();
            let record_session = doc_sid.unwrap_or(fallback_sid);
            let session_id = item
                .parent_session
                .clone()
                .unwrap_or_else(|| record_session.clone());
            for (i, msg) in messages.iter().enumerate() {
                if msg.get("type").and_then(Value::as_str) != Some("gemini") {
                    continue;
                }
                let Some(tokens) = msg.get("tokens").and_then(Value::as_object) else {
                    continue;
                };
                let raw_input = json_pos_safe_int(tokens.get("input"));
                let output = json_pos_safe_int(tokens.get("output"));
                let cached = json_pos_safe_int(tokens.get("cached"));
                let thoughts = json_pos_safe_int(tokens.get("thoughts"));
                if raw_input == 0 && output == 0 && cached == 0 && thoughts == 0 {
                    continue;
                }
                let cache_read = if raw_input > 0 {
                    cached.min(raw_input)
                } else {
                    cached
                };
                let input = raw_input.saturating_sub(cache_read);
                let msg_id = json_trimmed_non_empty(msg.get("id"))
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("idx-{i}"));
                let at = msg
                    .get("timestamp")
                    .and_then(Value::as_str)
                    .and_then(parse_iso_ms)
                    .unwrap_or(fallback_at);
                let model = json_trimmed_non_empty(msg.get("model"))
                    .map(normalize_model)
                    .unwrap_or_default();
                rows.push(UsageRowInput {
                    key: format!("gemini:{record_session}:{msg_id}"),
                    source: "log".to_owned(),
                    agent_id: agent_id.to_owned(),
                    session_id: Some(session_id.clone()),
                    project: item.project_dir.clone(),
                    model,
                    at,
                    input: input as i64,
                    output: output as i64,
                    reasoning: (thoughts > 0).then_some(thoughts as i64),
                    cache_read: cache_read as i64,
                    cache_write: 0,
                    cache_write_1h: 0,
                    turn: 0,
                    model_turn: None,
                    cost: None,
                    copied: false,
                    usage_unknown: false,
                });
            }
        }
        let next_cursor = FileCursorInput {
            id: item.file,
            agent_id: agent_id.to_owned(),
            size,
            mtime_ns,
            offset: size,
            tail: None,
            state: None,
        };
        store.write_batch(&rows, Some(&next_cursor), None, now_ms)?;
    }
    Ok((true, had_error))
}

// ===========================================================================
// 3. GitHub Copilot (`copilot`)
// ===========================================================================

const COPILOT_STATE_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CopilotCursorState {
    v: u32,
    project: Option<String>,
    selected_model: Option<String>,
}

fn restore_copilot_state(raw: Option<&str>) -> Option<CopilotCursorState> {
    let val: Value = serde_json::from_str(raw?).ok()?;
    let obj = val.as_object()?;
    if obj.get("v")?.as_u64()? != u64::from(COPILOT_STATE_VERSION) {
        return None;
    }
    Some(CopilotCursorState {
        v: COPILOT_STATE_VERSION,
        project: obj
            .get("project")
            .and_then(Value::as_str)
            .map(str::to_owned),
        selected_model: obj
            .get("selectedModel")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

fn copilot_detail_count(usage: &Map<String, Value>, kind: &str) -> Option<u64> {
    let details = usage
        .get("copilotUsage")
        .and_then(Value::as_object)
        .and_then(|c| c.get("tokenDetails"))
        .and_then(Value::as_array)?;
    for item in details {
        let Some(obj) = item.as_object() else {
            continue;
        };
        if obj.get("tokenType").and_then(Value::as_str) == Some(kind) {
            return Some(json_pos_safe_int(obj.get("tokenCount")));
        }
    }
    None
}

pub(super) fn scan_copilot(
    store: &mut UsageStore,
    agent_id: &str,
    roots: &[String],
    home: &str,
    is_windows: bool,
    now_ms: i64,
) -> Result<(bool, bool), &'static str> {
    let mut found_any = false;
    let mut had_error = false;
    let mut seen = HashSet::new();
    let mut candidates = Vec::new();

    for root in roots {
        let root_path = Path::new(root);
        let entries = match fs::read_dir(root_path) {
            Ok(iter) => iter,
            Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                continue;
            }
            Err(_) => {
                had_error = true;
                continue;
            }
        };
        found_any = true;
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if name == ".session-operation-locks" {
                continue;
            }
            let full = entry.path();
            if !ft.is_dir() && name == "events.jsonl" {
                let sid = root_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("session")
                    .to_owned();
                let s = full.to_string_lossy().into_owned();
                if seen.insert(canonical_location_key(&s, home, is_windows)) {
                    candidates.push((s, sid));
                }
            } else if may_be_dir(&ft) {
                let ev_path = full.join("events.jsonl");
                if ev_path.is_file() {
                    let s = ev_path.to_string_lossy().into_owned();
                    if seen.insert(canonical_location_key(&s, home, is_windows)) {
                        candidates.push((s, name));
                    }
                }
            }
        }
    }

    if !found_any {
        return Ok((false, had_error));
    }

    let f_usage = Finder::new(b"\"session.usage_record\"");
    let f_start = Finder::new(b"\"session.start\"");
    let f_resume = Finder::new(b"\"session.resume\"");
    let f_model = Finder::new(b"\"session.model_change\"");

    for (file, session_id) in candidates {
        let Ok(meta) = fs::metadata(&file) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let size = meta.len();
        let mtime_ns = file_mtime_ns(&meta);
        let stored = store.cursor(&file)?;
        let cursor = stored.filter(|c| c.agent_id == agent_id);
        if cursor.as_ref().is_some_and(|c| c.unchanged(size, mtime_ns)) {
            continue;
        }
        let parsed_state = restore_copilot_state(cursor.as_ref().and_then(|c| c.state.as_deref()));
        let check = if parsed_state.is_some() {
            cursor.as_ref().and_then(|c| {
                (c.offset > 0)
                    .then_some(c.tail)
                    .flatten()
                    .map(|tail| CursorCheck {
                        offset: c.offset,
                        tail,
                    })
            })
        } else {
            None
        };

        let fresh = || CopilotCursorState {
            v: COPILOT_STATE_VERSION,
            project: None,
            selected_model: None,
        };
        let mut state = fresh();
        let mut fallback_at = 0i64;
        let mut rows = Vec::new();

        let summary =
            match stream_log_lines(
                Path::new(&file),
                check,
                DEFAULT_MAX_INFLATED,
                |ev| match ev {
                    StreamEvent::Start { meta, resumed } => {
                        fallback_at = meta.fallback_at_ms;
                        rows.clear();
                        state = if resumed {
                            parsed_state.clone().unwrap_or_else(&fresh)
                        } else {
                            fresh()
                        };
                    }
                    StreamEvent::Line { bytes: line, end } => {
                        if f_usage.find(line).is_none()
                            && f_start.find(line).is_none()
                            && f_resume.find(line).is_none()
                            && f_model.find(line).is_none()
                        {
                            return;
                        }
                        let Some(Value::Object(event)) = parse_json_line::<Value>(line) else {
                            return;
                        };
                        let Some(kind) = event.get("type").and_then(Value::as_str) else {
                            return;
                        };
                        let Some(data) = event.get("data").and_then(Value::as_object) else {
                            return;
                        };
                        match kind {
                            "session.start" | "session.resume" => {
                                if let Some(sel) = json_trimmed_non_empty(data.get("selectedModel"))
                                {
                                    state.selected_model = Some(sel.to_owned());
                                }
                                let ctx_obj = data.get("context").and_then(Value::as_object);
                                let cwd = json_trimmed_non_empty(data.get("cwd"))
                                    .or_else(|| {
                                        ctx_obj.and_then(|c| json_trimmed_non_empty(c.get("cwd")))
                                    })
                                    .or_else(|| {
                                        ctx_obj.and_then(|c| {
                                            json_trimmed_non_empty(c.get("workingDirectory"))
                                        })
                                    });
                                if let Some(c) = cwd {
                                    state.project = Some(c.to_owned());
                                }
                            }
                            "session.model_change" => {
                                if let Some(m) = json_trimmed_non_empty(data.get("newModel")) {
                                    state.selected_model = Some(m.to_owned());
                                }
                            }
                            "session.usage_record" => {
                                let Some(usage) = data.get("usage").and_then(Value::as_object)
                                else {
                                    return;
                                };
                                let cache_read = copilot_detail_count(usage, "cache_read")
                                    .unwrap_or_else(|| {
                                        json_pos_safe_int(usage.get("cacheReadTokens"))
                                    });
                                let cache_write = copilot_detail_count(usage, "cache_write")
                                    .unwrap_or_else(|| {
                                        json_pos_safe_int(usage.get("cacheWriteTokens"))
                                    });
                                let input =
                                    copilot_detail_count(usage, "input").unwrap_or_else(|| {
                                        json_pos_safe_int(usage.get("inputTokens"))
                                            .saturating_sub(cache_read)
                                            .saturating_sub(cache_write)
                                    });
                                let output =
                                    copilot_detail_count(usage, "output").unwrap_or_else(|| {
                                        json_pos_safe_int(usage.get("outputTokens"))
                                    });
                                if input == 0 && output == 0 && cache_read == 0 && cache_write == 0
                                {
                                    return;
                                }
                                let seq = usage
                                    .get("accounting")
                                    .and_then(Value::as_object)
                                    .and_then(|a| json_non_neg_safe_int(a.get("sequence")));
                                let identity = json_trimmed_non_empty(event.get("id"))
                                    .map(str::to_owned)
                                    .or_else(|| seq.map(|s| format!("seq{s}")))
                                    .unwrap_or_else(|| format!("line{end}"));
                                let at = event
                                    .get("timestamp")
                                    .and_then(Value::as_str)
                                    .and_then(parse_iso_ms)
                                    .unwrap_or(fallback_at);
                                let raw_model = json_trimmed_non_empty(usage.get("model"))
                                    .or(state.selected_model.as_deref());
                                rows.push(UsageRowInput {
                                    key: format!("copilot:{session_id}:{identity}"),
                                    source: "log".to_owned(),
                                    agent_id: agent_id.to_owned(),
                                    session_id: Some(session_id.clone()),
                                    project: state.project.clone(),
                                    model: raw_model.map(normalize_model).unwrap_or_default(),
                                    at,
                                    input: input as i64,
                                    output: output as i64,
                                    reasoning: None,
                                    cache_read: cache_read as i64,
                                    cache_write: cache_write as i64,
                                    cache_write_1h: 0,
                                    turn: 0,
                                    model_turn: None,
                                    cost: None,
                                    copied: false,
                                    usage_unknown: false,
                                });
                            }
                            _ => {}
                        }
                    }
                    StreamEvent::IncompleteTail(_) => {}
                },
            ) {
                Ok(s) => s,
                Err(_) => {
                    had_error = true;
                    continue;
                }
            };

        let next_cursor = FileCursorInput {
            id: file,
            agent_id: agent_id.to_owned(),
            size: summary.meta.size,
            mtime_ns: summary.meta.mtime_ns,
            offset: summary.offset,
            tail: summary.tail,
            state: serde_json::to_string(&state).ok(),
        };
        store.write_batch(&rows, Some(&next_cursor), None, now_ms)?;
    }

    Ok((true, had_error))
}

// ===========================================================================
// 4. CodeBuddy (`codebuddy`)
// ===========================================================================

fn strip_codebuddy_custom_prefix(model: &str) -> &str {
    if let Some((prefix, rest)) = model.split_once(':')
        && prefix.starts_with("custom-")
        && !rest.trim().is_empty()
    {
        return rest.trim();
    }
    model
}

fn extract_codebuddy_tokens(provider_data: &Map<String, Value>) -> Option<(u64, u64, u64, u64)> {
    if let Some(raw) = provider_data.get("rawUsage").and_then(Value::as_object) {
        let prompt = json_pos_safe_int(raw.get("prompt_tokens"));
        let details = raw.get("prompt_tokens_details").and_then(Value::as_object);
        let cache_read = json_pos_safe_int(raw.get("prompt_cache_hit_tokens"))
            .max(json_pos_safe_int(raw.get("cache_read_input_tokens")))
            .max(json_pos_safe_int(raw.get("cached_tokens")))
            .max(json_pos_safe_int(
                details.and_then(|d| d.get("cached_tokens")),
            ));
        let cache_write = json_pos_safe_int(raw.get("prompt_cache_write_tokens"))
            .max(json_pos_safe_int(raw.get("cache_creation_input_tokens")));
        let input = prompt
            .saturating_sub(cache_read)
            .saturating_sub(cache_write);
        let output = json_pos_safe_int(raw.get("completion_tokens"));
        if input == 0 && output == 0 && cache_read == 0 && cache_write == 0 {
            return None;
        }
        return Some((input, output, cache_read, cache_write));
    }
    let usage = provider_data.get("usage").and_then(Value::as_object)?;
    let prompt = json_pos_safe_int(usage.get("inputTokens"));
    let mut cache_read = 0u64;
    if let Some(arr) = usage.get("inputTokensDetails").and_then(Value::as_array) {
        for item in arr {
            cache_read = cache_read.saturating_add(json_pos_safe_int(
                item.as_object().and_then(|o| o.get("cached_tokens")),
            ));
        }
    }
    let input = prompt.saturating_sub(cache_read);
    let output = json_pos_safe_int(usage.get("outputTokens"));
    if input == 0 && output == 0 && cache_read == 0 {
        return None;
    }
    Some((input, output, cache_read, 0))
}

pub(super) fn scan_codebuddy(
    store: &mut UsageStore,
    agent_id: &str,
    roots: &[String],
    home: &str,
    is_windows: bool,
    now_ms: i64,
) -> Result<(bool, bool), &'static str> {
    let mut found_any = false;
    let mut had_error = false;
    let mut seen = HashSet::new();
    let mut candidates: Vec<(String, Option<String>)> = Vec::new();

    for root in roots {
        let entries = match fs::read_dir(root) {
            Ok(iter) => iter,
            Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                continue;
            }
            Err(_) => {
                had_error = true;
                continue;
            }
        };
        found_any = true;
        for proj in entries.flatten() {
            let Ok(ft) = proj.file_type() else {
                continue;
            };
            if !may_be_dir(&ft) {
                continue;
            }
            let proj_dir = proj.path();
            let Ok(children) = fs::read_dir(&proj_dir) else {
                continue;
            };
            for child in children.flatten() {
                let Ok(cft) = child.file_type() else {
                    continue;
                };
                let Ok(name) = child.file_name().into_string() else {
                    continue;
                };
                if !cft.is_dir() && name.ends_with(".jsonl") {
                    let s = child.path().to_string_lossy().into_owned();
                    if seen.insert(canonical_location_key(&s, home, is_windows)) {
                        candidates.push((s, None));
                    }
                    let stem = &name[..name.len() - 6];
                    let sub_dir = proj_dir.join(stem).join("subagents");
                    if let Ok(subs) = fs::read_dir(&sub_dir) {
                        for sub in subs.flatten() {
                            let Ok(sft) = sub.file_type() else {
                                continue;
                            };
                            if !sft.is_dir()
                                && sub
                                    .file_name()
                                    .to_str()
                                    .is_some_and(|n| n.ends_with(".jsonl"))
                            {
                                let ss = sub.path().to_string_lossy().into_owned();
                                if seen.insert(canonical_location_key(&ss, home, is_windows)) {
                                    candidates.push((ss, Some(stem.to_owned())));
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if !found_any {
        return Ok((false, had_error));
    }

    let finder = Finder::new(b"\"providerData\"");
    for (file, parent_session) in candidates {
        let Ok(meta) = fs::metadata(&file) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let size = meta.len();
        let mtime_ns = file_mtime_ns(&meta);
        let stored = store.cursor(&file)?;
        let cursor = stored.filter(|c| c.agent_id == agent_id);
        if cursor.as_ref().is_some_and(|c| c.unchanged(size, mtime_ns)) {
            continue;
        }
        let check = cursor.as_ref().and_then(|c| {
            (c.offset > 0)
                .then_some(c.tail)
                .flatten()
                .map(|tail| CursorCheck {
                    offset: c.offset,
                    tail,
                })
        });
        let fallback_sid = Path::new(&file)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("session")
            .to_owned();
        let mut fallback_at = 0i64;
        let mut rows = Vec::new();
        let mut seen_keys = HashSet::new();

        let summary =
            match stream_log_lines(
                Path::new(&file),
                check,
                DEFAULT_MAX_INFLATED,
                |ev| match ev {
                    StreamEvent::Start { meta, .. } => {
                        fallback_at = meta.fallback_at_ms;
                        rows.clear();
                        seen_keys.clear();
                    }
                    StreamEvent::Line { bytes: line, end } => {
                        if finder.find(line).is_none() {
                            return;
                        }
                        let Some(Value::Object(rec)) = parse_json_line::<Value>(line) else {
                            return;
                        };
                        let kind = rec.get("type").and_then(Value::as_str);
                        let is_assistant = kind == Some("message")
                            && rec.get("role").and_then(Value::as_str) == Some("assistant");
                        let is_fn = kind == Some("function_call");
                        if !is_assistant && !is_fn {
                            return;
                        }
                        let Some(pd) = rec.get("providerData").and_then(Value::as_object) else {
                            return;
                        };
                        let Some((input, output, cache_read, cache_write)) =
                            extract_codebuddy_tokens(pd)
                        else {
                            return;
                        };
                        let raw_model = json_trimmed_non_empty(pd.get("requestModelId"))
                            .or_else(|| json_trimmed_non_empty(pd.get("model")));
                        let model = raw_model
                            .map(|m| normalize_model(strip_codebuddy_custom_prefix(m)))
                            .unwrap_or_default();
                        let rec_session =
                            json_trimmed_non_empty(rec.get("sessionId")).unwrap_or(&fallback_sid);
                        let step_key = if let Some(seq) = json_non_neg_safe_int(pd.get("stepSeq")) {
                            format!("{rec_session}:step:{seq}")
                        } else if let Some(id) = json_trimmed_non_empty(rec.get("id")) {
                            id.to_owned()
                        } else {
                            format!("{rec_session}:line:{end}")
                        };
                        let key = format!("codebuddy:{step_key}");
                        if !seen_keys.insert(key.clone()) {
                            return;
                        }
                        let at = parse_flexible_ts(rec.get("timestamp")).unwrap_or(fallback_at);
                        rows.push(UsageRowInput {
                            key,
                            source: "log".to_owned(),
                            agent_id: agent_id.to_owned(),
                            session_id: Some(
                                parent_session
                                    .clone()
                                    .unwrap_or_else(|| rec_session.to_owned()),
                            ),
                            project: json_trimmed_non_empty(rec.get("cwd")).map(str::to_owned),
                            model,
                            at,
                            input: input as i64,
                            output: output as i64,
                            reasoning: None,
                            cache_read: cache_read as i64,
                            cache_write: cache_write as i64,
                            cache_write_1h: 0,
                            turn: 0,
                            model_turn: None,
                            cost: None,
                            copied: false,
                            usage_unknown: false,
                        });
                    }
                    StreamEvent::IncompleteTail(_) => {}
                },
            ) {
                Ok(s) => s,
                Err(_) => {
                    had_error = true;
                    continue;
                }
            };

        let next_cursor = FileCursorInput {
            id: file,
            agent_id: agent_id.to_owned(),
            size: summary.meta.size,
            mtime_ns: summary.meta.mtime_ns,
            offset: summary.offset,
            tail: summary.tail,
            state: None,
        };
        store.write_batch(&rows, Some(&next_cursor), None, now_ms)?;
    }
    Ok((true, had_error))
}

// ===========================================================================
// 5. Qoder & Qoder CN (`qoder` / `qoder-cn`)
// ===========================================================================

const QODER_MAX_DEPTH: usize = 4;

fn read_qoder_anthropic_providers(projects_roots: &[String]) -> HashSet<String> {
    let mut ids = HashSet::new();
    for root in projects_roots {
        let Some(cfg_dir) = Path::new(root).parent() else {
            continue;
        };
        let Some(bytes) = read_bounded_bytes(&cfg_dir.join("settings.json"), 1024 * 1024) else {
            continue;
        };
        let Ok(Value::Object(parsed)) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        let providers = parsed
            .get("customProviders")
            .and_then(Value::as_object)
            .or_else(|| parsed.get("providers").and_then(Value::as_object));
        if let Some(map) = providers {
            for (id, val) in map {
                if val
                    .as_object()
                    .and_then(|o| json_trimmed_non_empty(o.get("protocol")))
                    .is_some_and(|p| p.eq_ignore_ascii_case("anthropic"))
                {
                    ids.insert(id.clone());
                }
            }
        }
    }
    ids
}

fn walk_qoder_dir(
    dir: &Path,
    depth: usize,
    home: &str,
    is_windows: bool,
    visited: &mut HashSet<String>,
    out: &mut Vec<String>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut subdirs = Vec::new();
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let full = entry.path();
        if !ft.is_dir()
            && entry
                .file_name()
                .to_str()
                .is_some_and(|n| n.ends_with(".jsonl"))
        {
            out.push(full.to_string_lossy().into_owned());
            continue;
        }
        if depth < QODER_MAX_DEPTH && may_be_dir(&ft) {
            subdirs.push(full);
        }
    }
    for sub in subdirs {
        let Ok(meta) = fs::metadata(&sub) else {
            continue;
        };
        if !meta.is_dir() {
            continue;
        }
        let key = canonical_location_key(&sub.to_string_lossy(), home, is_windows);
        if visited.insert(key) {
            walk_qoder_dir(&sub, depth + 1, home, is_windows, visited, out);
        }
    }
}

pub(super) fn scan_qoder(
    store: &mut UsageStore,
    edition: &str,
    agent_id: &str,
    roots: &[String],
    home: &str,
    is_windows: bool,
    now_ms: i64,
) -> Result<(bool, bool), &'static str> {
    let anthropic_providers = read_qoder_anthropic_providers(roots);
    let mut found_any = false;
    let mut had_error = false;
    let mut seen = HashSet::new();
    let mut files = Vec::new();

    for root in roots {
        let root_path = Path::new(root);
        match fs::read_dir(root_path) {
            Ok(_) => {}
            Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                continue;
            }
            Err(_) => {
                had_error = true;
                continue;
            }
        }
        found_any = true;
        let mut visited = HashSet::new();
        visited.insert(canonical_location_key(root, home, is_windows));
        let mut raw = Vec::new();
        walk_qoder_dir(root_path, 0, home, is_windows, &mut visited, &mut raw);
        for file in raw {
            if seen.insert(canonical_location_key(&file, home, is_windows)) {
                files.push(file);
            }
        }
    }

    if !found_any {
        return Ok((false, had_error));
    }

    let finder = Finder::new(b"\"usage\"");
    for file in files {
        let Ok(meta) = fs::metadata(&file) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let size = meta.len();
        let mtime_ns = file_mtime_ns(&meta);
        let stored = store.cursor(&file)?;
        let cursor = stored.filter(|c| c.agent_id == agent_id);
        if cursor.as_ref().is_some_and(|c| c.unchanged(size, mtime_ns)) {
            continue;
        }
        let check = cursor.as_ref().and_then(|c| {
            (c.offset > 0)
                .then_some(c.tail)
                .flatten()
                .map(|tail| CursorCheck {
                    offset: c.offset,
                    tail,
                })
        });
        let fallback_sid = Path::new(&file)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("session")
            .to_owned();
        let mut fallback_at = 0i64;
        let mut messages: Vec<(bool, UsageRowInput)> = Vec::new();
        let mut idx_by_id: HashMap<String, usize> = HashMap::new();

        let summary =
            match stream_log_lines(
                Path::new(&file),
                check,
                DEFAULT_MAX_INFLATED,
                |ev| match ev {
                    StreamEvent::Start { meta, .. } => {
                        fallback_at = meta.fallback_at_ms;
                        messages.clear();
                        idx_by_id.clear();
                    }
                    StreamEvent::Line { bytes: line, .. } => {
                        if finder.find(line).is_none() {
                            return;
                        }
                        let Some(Value::Object(obj)) = parse_json_line::<Value>(line) else {
                            return;
                        };
                        if obj.get("type").and_then(Value::as_str) != Some("assistant")
                            || obj.get("isApiErrorMessage").and_then(Value::as_bool) == Some(true)
                        {
                            return;
                        }
                        let Some(msg) = obj.get("message").and_then(Value::as_object) else {
                            return;
                        };
                        let Some(usage) = msg.get("usage").and_then(Value::as_object) else {
                            return;
                        };
                        let Some(identity) = json_trimmed_non_empty(msg.get("id"))
                            .or_else(|| json_trimmed_non_empty(obj.get("requestId")))
                            .or_else(|| json_trimmed_non_empty(obj.get("uuid")))
                        else {
                            return;
                        };
                        let raw_input = json_pos_safe_int(usage.get("input_tokens"));
                        let output = json_pos_safe_int(usage.get("output_tokens"));
                        let cache_read = json_pos_safe_int(usage.get("cache_read_input_tokens"));
                        let cache_write =
                            json_pos_safe_int(usage.get("cache_creation_input_tokens"));
                        let cache_write_1h = usage
                            .get("cache_creation")
                            .and_then(Value::as_object)
                            .map(|c| json_pos_safe_int(c.get("ephemeral_1h_input_tokens")))
                            .unwrap_or(0);
                        if raw_input == 0 && output == 0 && cache_read == 0 && cache_write == 0 {
                            return;
                        }
                        let custom_prov = json_trimmed_non_empty(obj.get("customProviderId"));
                        let fresh_input =
                            if custom_prov.is_some_and(|p| anthropic_providers.contains(p)) {
                                raw_input
                            } else {
                                raw_input
                                    .saturating_sub(cache_read)
                                    .saturating_sub(cache_write)
                            };
                        let raw_model = json_trimmed_non_empty(msg.get("model")).unwrap_or("");
                        let stripped = match custom_prov {
                            Some(p) => raw_model
                                .strip_prefix(p)
                                .and_then(|rest| rest.strip_prefix('/'))
                                .unwrap_or(raw_model),
                            None => raw_model,
                        };
                        let stopped = msg.get("stop_reason").is_some_and(Value::is_string);
                        let existing_idx = idx_by_id.get(identity).copied();
                        if let Some(i) = existing_idx {
                            let (prev_stopped, ref prev_row) = messages[i];
                            let better = if stopped != prev_stopped {
                                stopped
                            } else if (output as i64) != prev_row.output {
                                (output as i64) > prev_row.output
                            } else {
                                (cache_write_1h as i64) > prev_row.cache_write_1h
                            };
                            if !better {
                                return;
                            }
                        }
                        let at = obj
                            .get("timestamp")
                            .and_then(Value::as_str)
                            .and_then(parse_iso_ms)
                            .unwrap_or(fallback_at);
                        let row = UsageRowInput {
                            key: format!("{edition}:{identity}"),
                            source: "log".to_owned(),
                            agent_id: agent_id.to_owned(),
                            session_id: Some(
                                json_trimmed_non_empty(obj.get("sessionId"))
                                    .unwrap_or(&fallback_sid)
                                    .to_owned(),
                            ),
                            project: json_trimmed_non_empty(obj.get("cwd")).map(str::to_owned),
                            model: normalize_model(stripped),
                            at,
                            input: fresh_input as i64,
                            output: output as i64,
                            reasoning: None,
                            cache_read: cache_read as i64,
                            cache_write: cache_write as i64,
                            cache_write_1h: cache_write_1h as i64,
                            turn: 0,
                            model_turn: None,
                            cost: None,
                            copied: false,
                            usage_unknown: false,
                        };
                        if let Some(i) = existing_idx {
                            messages[i] = (stopped, row);
                        } else {
                            let idx = messages.len();
                            messages.push((stopped, row));
                            idx_by_id.insert(identity.to_owned(), idx);
                        }
                    }
                    StreamEvent::IncompleteTail(_) => {}
                },
            ) {
                Ok(s) => s,
                Err(_) => {
                    had_error = true;
                    continue;
                }
            };

        let rows: Vec<UsageRowInput> = messages
            .into_iter()
            .map(|(_, row)| row)
            .filter(|r| r.input > 0 || r.output > 0 || r.cache_read > 0 || r.cache_write > 0)
            .collect();
        let next_cursor = FileCursorInput {
            id: file,
            agent_id: agent_id.to_owned(),
            size: summary.meta.size,
            mtime_ns: summary.meta.mtime_ns,
            offset: summary.offset,
            tail: summary.tail,
            state: None,
        };
        store.write_batch(&rows, Some(&next_cursor), None, now_ms)?;
    }
    Ok((true, had_error))
}

// ===========================================================================
// 6. Grok CLI (`grok`: `usage.json` + `meta.json` AND `updates.jsonl`)
// ===========================================================================

const GROK_MAX_JSON_BYTES: u64 = 32 * 1024 * 1024;
const GROK_STATE_VERSION: u32 = 1;

const GROK_TOKEN_KEYS: &[&str] = &[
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

fn grok_non_neg_int(value: Option<&Value>) -> u64 {
    let Some(val) = value else {
        return 0;
    };
    let num = match val {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    };
    match num {
        Some(f) if f.is_finite() && f > 0.0 => f.trunc() as u64,
        _ => 0,
    }
}

fn decode_grok_workspace(raw: &str, is_windows: bool) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() < 7 || !trimmed.as_bytes()[..7].eq_ignore_ascii_case(b"file://") {
        return Some(trimmed.to_owned());
    }
    let after = &trimmed[7..];
    let slash = after.find('/')?;
    let host = &after[..slash];
    let path_only = after[slash..].split(['?', '#']).next().unwrap_or("");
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
    (!pathname.is_empty()).then_some(pathname)
}

fn decode_grok_cwd_folder(name: &str) -> Option<String> {
    if !name.contains('%') {
        return None;
    }
    let decoded = percent_decode(name)?;
    let trimmed = decoded.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

struct GrokExtracted {
    model: String,
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
}

fn grok_extract_token_row(
    rec: &Map<String, Value>,
    model_raw: Option<&str>,
) -> Option<GrokExtracted> {
    let cache_read = grok_non_neg_int(first_defined(
        rec,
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
    let cache_write = grok_non_neg_int(first_defined(
        rec,
        &[
            "cacheCreationTokens",
            "cache_creation_tokens",
            "cacheWriteTokens",
            "cache_write_tokens",
            "cacheCreationInputTokens",
            "cache_creation_input_tokens",
        ],
    ));
    let raw_input = grok_non_neg_int(first_defined(
        rec,
        &[
            "inputTokens",
            "input_tokens",
            "promptTokens",
            "prompt_tokens",
        ],
    ));
    let input = raw_input.saturating_sub(cache_read);
    let output = grok_non_neg_int(first_defined(
        rec,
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
    Some(GrokExtracted {
        model: model_raw.map(normalize_model).unwrap_or_default(),
        input,
        output,
        cache_read,
        cache_write,
    })
}

fn grok_extract_models(source: &Value, fallback_model: Option<&str>) -> Vec<GrokExtracted> {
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
            if let Some(p) = grok_extract_token_row(inner, model) {
                out.push(p);
            }
        }
        return out;
    }
    let Some(obj) = source.as_object() else {
        return Vec::new();
    };
    if GROK_TOKEN_KEYS.iter().any(|&k| obj.contains_key(k)) {
        let model = json_trimmed_non_empty(first_defined(
            obj,
            &["modelId", "model_id", "model", "modelName"],
        ))
        .or(fallback_model);
        return grok_extract_token_row(obj, model).into_iter().collect();
    }
    let mut out = Vec::new();
    for (model_key, entry) in obj {
        let Some(rec) = entry.as_object() else {
            continue;
        };
        let inner = rec.get("usage").and_then(Value::as_object).unwrap_or(rec);
        if !GROK_TOKEN_KEYS.iter().any(|&k| inner.contains_key(k)) {
            continue;
        }
        let model = json_trimmed_non_empty(first_defined(rec, &["modelId", "model_id", "model"]))
            .or_else(|| {
                let t = model_key.trim();
                (!t.is_empty()).then_some(t)
            })
            .or(fallback_model);
        if let Some(p) = grok_extract_token_row(inner, model) {
            out.push(p);
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn push_grok_row(
    rows: &mut Vec<UsageRowInput>,
    idx_by_key: &mut HashMap<String, usize>,
    agent_id: &str,
    session_id: &str,
    project: Option<&str>,
    turn_id: &str,
    at: i64,
    item: GrokExtracted,
    cost: Option<f64>,
) {
    let key_model = if item.model.is_empty() {
        "unknown"
    } else {
        item.model.as_str()
    };
    let key = format!("grok:{session_id}:{turn_id}:{key_model}");
    if let Some(&idx) = idx_by_key.get(&key) {
        let existing = &mut rows[idx];
        existing.input += item.input as i64;
        existing.output += item.output as i64;
        existing.cache_read += item.cache_read as i64;
        existing.cache_write += item.cache_write as i64;
        if at > existing.at {
            existing.at = at;
        }
        existing.cost = match (existing.cost, cost) {
            (Some(a), Some(b)) => Some(a + b),
            _ => None,
        };
        return;
    }
    let idx = rows.len();
    rows.push(UsageRowInput {
        key: key.clone(),
        source: "log".to_owned(),
        agent_id: agent_id.to_owned(),
        session_id: Some(session_id.to_owned()),
        project: project.map(str::to_owned),
        model: item.model,
        at,
        input: item.input as i64,
        output: item.output as i64,
        reasoning: None,
        cache_read: item.cache_read as i64,
        cache_write: item.cache_write as i64,
        cache_write_1h: 0,
        turn: 0,
        model_turn: None,
        cost,
        copied: false,
        usage_unknown: false,
    });
    idx_by_key.insert(key, idx);
}

enum GrokSessionKind {
    UsageJson {
        usage_file: String,
        meta_file: String,
        size: u64,
        mtime_ns: i128,
        meta_mtime_ns: i128,
    },
    UpdatesJsonl {
        updates_file: String,
        size: u64,
        mtime_ns: i128,
    },
}

struct GrokDiscovered {
    kind: GrokSessionKind,
    dir_name: String,
    fallback_project: Option<String>,
}

fn grok_stat_usage(dir: &Path) -> Option<GrokSessionKind> {
    let usage_path = dir.join("usage.json");
    let um = fs::metadata(&usage_path).ok()?;
    if !um.is_file() {
        return None;
    }
    let meta_path = dir.join("meta.json");
    let meta_mtime = fs::metadata(&meta_path)
        .ok()
        .filter(fs::Metadata::is_file)
        .map(|m| file_mtime_ns(&m))
        .unwrap_or(0);
    Some(GrokSessionKind::UsageJson {
        usage_file: usage_path.to_string_lossy().into_owned(),
        meta_file: meta_path.to_string_lossy().into_owned(),
        size: um.len(),
        mtime_ns: file_mtime_ns(&um),
        meta_mtime_ns: meta_mtime,
    })
}

fn grok_stat_updates(dir: &Path) -> Option<GrokSessionKind> {
    let updates_path = dir.join("updates.jsonl");
    let um = fs::metadata(&updates_path).ok()?;
    if !um.is_file() {
        return None;
    }
    Some(GrokSessionKind::UpdatesJsonl {
        updates_file: updates_path.to_string_lossy().into_owned(),
        size: um.len(),
        mtime_ns: file_mtime_ns(&um),
    })
}

fn parse_grok_usage_json(
    usage_val: &Map<String, Value>,
    meta_val: Option<&Map<String, Value>>,
    agent_id: &str,
    fallback_sid: &str,
    fallback_project: Option<&str>,
    fallback_at: i64,
    is_windows: bool,
) -> Vec<UsageRowInput> {
    let mut meta_project = None;
    let mut meta_sid = None;
    let mut meta_at = None;
    if let Some(m) = meta_val {
        if let Some(Value::Array(list)) =
            first_defined(m, &["workspacePaths", "workspace_paths", "workspaces"])
        {
            for item in list {
                if let Some(s) = item.as_str()
                    && let Some(dec) = decode_grok_workspace(s, is_windows)
                {
                    meta_project = Some(dec);
                    break;
                } else if let Some(rec) = item.as_object()
                    && let Some(cand) =
                        json_trimmed_non_empty(first_defined(rec, &["path", "uri", "root"]))
                    && let Some(dec) = decode_grok_workspace(cand, is_windows)
                {
                    meta_project = Some(dec);
                    break;
                }
            }
        }
        if meta_project.is_none()
            && let Some(single) = json_trimmed_non_empty(first_defined(
                m,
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
            meta_project = decode_grok_workspace(single, is_windows);
        }
        meta_sid = json_trimmed_non_empty(first_defined(m, &["sessionId", "session_id", "id"]))
            .map(str::to_owned);
        meta_at = parse_flexible_ts(first_defined(
            m,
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
    }
    let project = meta_project.or_else(|| fallback_project.map(str::to_owned));
    let session_id = json_trimmed_non_empty(first_defined(usage_val, &["sessionId", "session_id"]))
        .map(str::to_owned)
        .or(meta_sid)
        .unwrap_or_else(|| fallback_sid.to_owned());
    let primary_model = json_trimmed_non_empty(first_defined(
        usage_val,
        &[
            "primaryModelId",
            "primary_model_id",
            "modelId",
            "model_id",
            "model",
        ],
    ));
    let root_at = parse_flexible_ts(first_defined(
        usage_val,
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
    .or(meta_at)
    .unwrap_or(fallback_at);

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
        usage_val,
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

    let mut rows = Vec::new();
    let mut idx_by_key = HashMap::new();

    if let Some(Value::Array(arr)) = raw_turns
        && !arr.is_empty()
    {
        for (i, item) in arr.iter().enumerate() {
            let Some(turn_obj) = item.as_object() else {
                continue;
            };
            let turn_id = first_defined(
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
            )
            .and_then(|cand| {
                cand.as_f64()
                    .filter(|n| n.is_finite())
                    .map(|n| (n.trunc() as i64).to_string())
                    .or_else(|| json_trimmed_non_empty(Some(cand)).map(str::to_owned))
            })
            .unwrap_or_else(|| (i + 1).to_string());
            let turn_at =
                parse_flexible_ts(first_defined(turn_obj, &turn_ts_keys)).unwrap_or(root_at);
            let turn_model =
                json_trimmed_non_empty(first_defined(turn_obj, &turn_model_keys)).or(primary_model);
            let extracted = match first_defined(turn_obj, &model_source_keys) {
                Some(src) => grok_extract_models(src, turn_model),
                None => grok_extract_models(item, turn_model),
            };
            for u in extracted {
                push_grok_row(
                    &mut rows,
                    &mut idx_by_key,
                    agent_id,
                    &session_id,
                    project.as_deref(),
                    &turn_id,
                    turn_at,
                    u,
                    None,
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
                parse_flexible_ts(first_defined(turn_obj, &turn_ts_keys)).unwrap_or(root_at);
            let turn_model =
                json_trimmed_non_empty(first_defined(turn_obj, &turn_model_keys)).or(primary_model);
            let extracted = match first_defined(turn_obj, &model_source_keys) {
                Some(src) => grok_extract_models(src, turn_model),
                None => grok_extract_models(entry, turn_model),
            };
            for u in extracted {
                push_grok_row(
                    &mut rows,
                    &mut idx_by_key,
                    agent_id,
                    &session_id,
                    project.as_deref(),
                    turn_key,
                    turn_at,
                    u,
                    None,
                );
            }
        }
        if !rows.is_empty() {
            return rows;
        }
    }

    let extracted = match first_defined(usage_val, &model_source_keys) {
        Some(src) => grok_extract_models(src, primary_model),
        None => grok_extract_models(&Value::Object(usage_val.clone()), primary_model),
    };
    for u in extracted {
        push_grok_row(
            &mut rows,
            &mut idx_by_key,
            agent_id,
            &session_id,
            project.as_deref(),
            "0",
            root_at,
            u,
            None,
        );
    }
    rows
}

pub(super) fn scan_grok(
    store: &mut UsageStore,
    agent_id: &str,
    roots: &[String],
    home: &str,
    is_windows: bool,
    now_ms: i64,
) -> Result<(bool, bool), &'static str> {
    let mut found_any = false;
    let mut had_error = false;
    let mut visited_roots = HashSet::new();
    let mut visited_dirs = HashSet::new();
    let mut sessions: Vec<GrokDiscovered> = Vec::new();

    for root in roots {
        let entries = match fs::read_dir(root) {
            Ok(iter) => iter,
            Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                continue;
            }
            Err(_) => {
                had_error = true;
                found_any = true;
                continue;
            }
        };
        found_any = true;
        if !visited_roots.insert(canonical_location_key(root, home, is_windows)) {
            continue;
        }
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if !may_be_dir(&ft) {
                continue;
            }
            let dir = entry.path();
            let dir_name = entry.file_name().to_string_lossy().into_owned();
            let dir_key = canonical_location_key(&dir.to_string_lossy(), home, is_windows);
            if let Some(kind) = grok_stat_usage(&dir).or_else(|| grok_stat_updates(&dir)) {
                if visited_dirs.insert(dir_key) {
                    sessions.push(GrokDiscovered {
                        kind,
                        dir_name,
                        fallback_project: None,
                    });
                }
                continue;
            }
            let project = decode_grok_cwd_folder(&dir_name);
            let Ok(children) = fs::read_dir(&dir) else {
                continue;
            };
            for child in children.flatten() {
                let Ok(cft) = child.file_type() else {
                    continue;
                };
                if !may_be_dir(&cft) {
                    continue;
                }
                let cdir = child.path();
                let cname = child.file_name().to_string_lossy().into_owned();
                let ckey = canonical_location_key(&cdir.to_string_lossy(), home, is_windows);
                if let Some(kind) = grok_stat_updates(&cdir).or_else(|| grok_stat_usage(&cdir))
                    && visited_dirs.insert(ckey)
                {
                    sessions.push(GrokDiscovered {
                        kind,
                        dir_name: cname,
                        fallback_project: project.clone(),
                    });
                }
            }
        }
    }

    if !found_any {
        return Ok((false, had_error));
    }

    let f_turn = Finder::new(b"\"turn_completed\"");

    for sess in sessions {
        match sess.kind {
            GrokSessionKind::UsageJson {
                usage_file,
                meta_file,
                size,
                mtime_ns,
                meta_mtime_ns,
            } => {
                let stored = store.cursor(&usage_file)?;
                let cursor = stored.filter(|c| c.agent_id == agent_id);
                let prev_meta_mtime = cursor
                    .as_ref()
                    .and_then(|c| c.state.as_deref())
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .filter(|v| {
                        v.get("v").and_then(Value::as_u64) == Some(u64::from(GROK_STATE_VERSION))
                    })
                    .and_then(|v| {
                        v.get("metaMtimeNs")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    });
                let meta_mtime_str = meta_mtime_ns.to_string();
                if cursor.as_ref().is_some_and(|c| c.unchanged(size, mtime_ns))
                    && prev_meta_mtime.as_deref() == Some(meta_mtime_str.as_str())
                {
                    continue;
                }
                let Some(usage_bytes) =
                    read_bounded_bytes(Path::new(&usage_file), GROK_MAX_JSON_BYTES)
                else {
                    had_error = true;
                    continue;
                };
                let trimmed = usage_bytes
                    .strip_prefix(&[0xEF, 0xBB, 0xBF])
                    .unwrap_or(&usage_bytes);
                let Ok(Value::Object(usage_obj)) = serde_json::from_slice::<Value>(trimmed) else {
                    had_error = true;
                    continue;
                };
                let meta_val = read_bounded_bytes(Path::new(&meta_file), GROK_MAX_JSON_BYTES)
                    .and_then(|b| {
                        let t = b.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&b);
                        serde_json::from_slice::<Value>(t).ok()
                    });
                let fallback_at = (mtime_ns / 1_000_000) as i64;
                let rows = parse_grok_usage_json(
                    &usage_obj,
                    meta_val.as_ref().and_then(Value::as_object),
                    agent_id,
                    &sess.dir_name,
                    sess.fallback_project.as_deref(),
                    fallback_at,
                    is_windows,
                );
                let next_cursor = FileCursorInput {
                    id: usage_file,
                    agent_id: agent_id.to_owned(),
                    size,
                    mtime_ns,
                    offset: size,
                    tail: None,
                    state: Some(
                        json!({ "v": GROK_STATE_VERSION, "metaMtimeNs": meta_mtime_str })
                            .to_string(),
                    ),
                };
                store.write_batch(&rows, Some(&next_cursor), None, now_ms)?;
            }
            GrokSessionKind::UpdatesJsonl {
                updates_file,
                size,
                mtime_ns,
            } => {
                let stored = store.cursor(&updates_file)?;
                let cursor = stored.filter(|c| c.agent_id == agent_id);
                if cursor.as_ref().is_some_and(|c| c.unchanged(size, mtime_ns)) {
                    continue;
                }
                let check = cursor.as_ref().and_then(|c| {
                    (c.offset > 0)
                        .then_some(c.tail)
                        .flatten()
                        .map(|tail| CursorCheck {
                            offset: c.offset,
                            tail,
                        })
                });
                let mut fallback_at = 0i64;
                let mut rows = Vec::new();
                let mut idx_by_key = HashMap::new();

                let summary = match stream_log_lines(
                    Path::new(&updates_file),
                    check,
                    DEFAULT_MAX_INFLATED,
                    |ev| match ev {
                        StreamEvent::Start { meta, .. } => {
                            fallback_at = meta.fallback_at_ms;
                            rows.clear();
                            idx_by_key.clear();
                        }
                        StreamEvent::Line { bytes: line, end } => {
                            if f_turn.find(line).is_none() {
                                return;
                            }
                            let Some(Value::Object(rec)) = parse_json_line::<Value>(line) else {
                                return;
                            };
                            if rec.get("method").and_then(Value::as_str)
                                != Some("_x.ai/session/update")
                            {
                                return;
                            }
                            let Some(params) = rec.get("params").and_then(Value::as_object) else {
                                return;
                            };
                            let Some(update) = params.get("update").and_then(Value::as_object)
                            else {
                                return;
                            };
                            if let Some(kind) = update.get("sessionUpdate").and_then(Value::as_str)
                                && kind != "turn_completed"
                            {
                                return;
                            }
                            let Some(usage) = update.get("usage").and_then(Value::as_object) else {
                                return;
                            };
                            let sid = json_trimmed_non_empty(params.get("sessionId"))
                                .unwrap_or(&sess.dir_name);
                            let prompt_id = json_trimmed_non_empty(update.get("prompt_id"))
                                .map(str::to_owned)
                                .unwrap_or_else(|| format!("off{end}"));
                            let at = parse_flexible_ts(rec.get("timestamp")).unwrap_or(fallback_at);
                            let partial =
                                usage.get("costIsPartial").and_then(Value::as_bool) == Some(true);

                            let mut per_model: Vec<(Option<&str>, &Map<String, Value>)> =
                                Vec::new();
                            if let Some(by_model) =
                                usage.get("modelUsage").and_then(Value::as_object)
                            {
                                for (m, c) in by_model {
                                    if let Some(c_obj) = c.as_object() {
                                        per_model.push((Some(m.as_str()), c_obj));
                                    }
                                }
                            }
                            if per_model.is_empty() {
                                per_model.push((None, usage));
                            }
                            for (m_name, counters) in per_model {
                                let Some(item) = grok_extract_token_row(counters, m_name) else {
                                    continue;
                                };
                                let ticks = grok_non_neg_int(counters.get("costUsdTicks"));
                                let confirmed = !partial
                                    && counters.get("costIsPartial").and_then(Value::as_bool)
                                        != Some(true)
                                    && ticks > 0;
                                let cost = confirmed.then_some((ticks as f64) / 1e10);
                                push_grok_row(
                                    &mut rows,
                                    &mut idx_by_key,
                                    agent_id,
                                    sid,
                                    sess.fallback_project.as_deref(),
                                    &prompt_id,
                                    at,
                                    item,
                                    cost,
                                );
                            }
                        }
                        StreamEvent::IncompleteTail(_) => {}
                    },
                ) {
                    Ok(s) => s,
                    Err(_) => {
                        had_error = true;
                        continue;
                    }
                };
                let next_cursor = FileCursorInput {
                    id: updates_file,
                    agent_id: agent_id.to_owned(),
                    size: summary.meta.size,
                    mtime_ns: summary.meta.mtime_ns,
                    offset: summary.offset,
                    tail: summary.tail,
                    state: None,
                };
                store.write_batch(&rows, Some(&next_cursor), None, now_ms)?;
            }
        }
    }
    Ok((true, had_error))
}

// ===========================================================================
// 7. Mistral Vibe (`mistral-vibe`)
// ===========================================================================

const VIBE_MAX_BYTES: u64 = 16 * 1024 * 1024;
const VIBE_COMMITTED: &str = "row";

pub(super) fn scan_mistral_vibe(
    store: &mut UsageStore,
    agent_id: &str,
    roots: &[String],
    home: &str,
    is_windows: bool,
    now_ms: i64,
) -> Result<(bool, bool), &'static str> {
    let mut found_any = false;
    let mut had_error = false;
    let mut seen = HashSet::new();
    let mut folders = Vec::new();

    for root in roots {
        let entries = match fs::read_dir(root) {
            Ok(iter) => iter,
            Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                continue;
            }
            Err(_) => {
                had_error = true;
                continue;
            }
        };
        found_any = true;
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if !may_be_dir(&ft) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name != "unified" {
                let f = entry.path();
                let key = canonical_location_key(&f.to_string_lossy(), home, is_windows);
                if seen.insert(key) {
                    folders.push(f);
                }
            } else if let Ok(subs) = fs::read_dir(entry.path()) {
                for sub in subs.flatten() {
                    let Ok(sft) = sub.file_type() else {
                        continue;
                    };
                    if !may_be_dir(&sft) {
                        continue;
                    }
                    let sname = sub.file_name().to_string_lossy().into_owned();
                    if sname.starts_with("child-") {
                        continue;
                    }
                    let f = sub.path();
                    let key = canonical_location_key(&f.to_string_lossy(), home, is_windows);
                    if seen.insert(key) {
                        folders.push(f);
                    }
                }
            }
        }
    }

    if !found_any {
        return Ok((false, had_error));
    }

    for folder in folders {
        let meta_path = folder.join("meta.json");
        let Ok(info) = fs::metadata(&meta_path) else {
            continue;
        };
        if !info.is_file() || info.len() > VIBE_MAX_BYTES {
            continue;
        }
        let file = meta_path.to_string_lossy().into_owned();
        let cid = if agent_id == "mistral-vibe" {
            file.clone()
        } else {
            format!("{agent_id}:{file}")
        };
        let size = info.len();
        let mtime_ns = file_mtime_ns(&info);
        let stored = store.cursor(&cid)?;
        let cursor = stored.filter(|c| c.agent_id == agent_id);
        if cursor.as_ref().is_some_and(|c| c.unchanged(size, mtime_ns)) {
            continue;
        }
        let Some(bytes) = read_bounded_bytes(&meta_path, VIBE_MAX_BYTES) else {
            had_error = true;
            continue;
        };
        let Ok(Value::Object(meta_obj)) = serde_json::from_slice::<Value>(&bytes) else {
            had_error = true;
            continue;
        };
        let totals = if let Some(u) = meta_obj.get("token_usage").and_then(Value::as_object) {
            Some((
                grok_non_neg_int(u.get("input_tokens")),
                grok_non_neg_int(u.get("output_tokens")),
                grok_non_neg_int(u.get("cached_input_tokens")),
            ))
        } else if let Some(s) = meta_obj.get("stats").and_then(Value::as_object) {
            Some((
                grok_non_neg_int(s.get("session_prompt_tokens")),
                grok_non_neg_int(s.get("session_completion_tokens")),
                grok_non_neg_int(s.get("session_cached_tokens")),
            ))
        } else {
            None
        };
        let Some((raw_input, output, cached)) = totals else {
            continue;
        };
        let cache_read = cached.min(raw_input);
        let input = raw_input.saturating_sub(cache_read);
        let empty = input + output + cache_read == 0;
        let was_committed =
            cursor.as_ref().and_then(|c| c.state.as_deref()) == Some(VIBE_COMMITTED);

        let mut rows = Vec::new();
        let next_state = if !empty || was_committed {
            let sid = json_trimmed_non_empty(meta_obj.get("session_id"))
                .map(str::to_owned)
                .or_else(|| {
                    folder
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| "session".to_owned());
            let project = meta_obj
                .get("environment")
                .and_then(Value::as_object)
                .and_then(|e| json_trimmed_non_empty(e.get("working_directory")))
                .or_else(|| json_trimmed_non_empty(meta_obj.get("origin_directory")))
                .map(str::to_owned);
            let model = meta_obj
                .get("config")
                .and_then(Value::as_object)
                .and_then(|c| {
                    json_trimmed_non_empty(c.get("model_name"))
                        .or_else(|| json_trimmed_non_empty(c.get("active_model")))
                })
                .map(normalize_model)
                .unwrap_or_default();
            let at = json_trimmed_non_empty(meta_obj.get("start_time"))
                .and_then(parse_iso_ms)
                .unwrap_or_else(|| (mtime_ns / 1_000_000) as i64);
            if !empty {
                rows.push(UsageRowInput {
                    key: format!("mistral-vibe:{sid}"),
                    source: "log".to_owned(),
                    agent_id: agent_id.to_owned(),
                    session_id: Some(sid),
                    project,
                    model,
                    at,
                    input: input as i64,
                    output: output as i64,
                    reasoning: None,
                    cache_read: cache_read as i64,
                    cache_write: 0,
                    cache_write_1h: 0,
                    turn: 0,
                    model_turn: None,
                    cost: None,
                    copied: false,
                    usage_unknown: false,
                });
            }
            (!empty).then(|| VIBE_COMMITTED.to_owned())
        } else {
            None
        };

        let next_cursor = FileCursorInput {
            id: cid,
            agent_id: agent_id.to_owned(),
            size,
            mtime_ns,
            offset: size,
            tail: None,
            state: next_state,
        };
        store.write_batch(&rows, Some(&next_cursor), None, now_ms)?;
    }

    Ok((true, had_error))
}
