//! JSON and JSONL local log readers for DeepSeek Harness, Cline, Qwen Code, and Kimi Code.
//! Mirrors `src/agent-host/usage/readers/{deepseek,cline,qwen,kimi}.ts`.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use memchr::memmem::Finder;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use super::super::db::{FileCursor, FileCursorInput, UsageRowInput, UsageStore};
use super::super::locations::{canonical_location_key, join_platform};
use super::super::pricing::normalize_model;
use super::stream::{
    CursorCheck, DEFAULT_MAX_INFLATED, MAX_SAFE_OFFSET, StreamEvent, file_mtime_ns,
    json_non_neg_safe_int, json_trimmed_non_empty, parse_iso_ms, parse_json_line, stream_log_lines,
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

fn basename_platform(path: &str, is_windows: bool) -> &str {
    let trimmed = if is_windows {
        path.trim_end_matches(['\\', '/'])
    } else {
        path.trim_end_matches('/')
    };
    if trimmed.is_empty() {
        return "";
    }
    let pos = if is_windows {
        trimmed.rfind(['\\', '/'])
    } else {
        trimmed.rfind('/')
    };
    match pos {
        Some(idx) => &trimmed[idx + 1..],
        None => trimmed,
    }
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

fn cursor_id_of(base_agent: &str, agent_id: &str, file: &str) -> String {
    if agent_id == base_agent {
        file.to_owned()
    } else {
        format!("{agent_id}:{file}")
    }
}

// ===========================================================================
// 1. DeepSeek Harness (`deepseek`)
// ===========================================================================

const DSH_STATE_VERSION: u32 = 1;
const ZSTD_MAGIC: u32 = 0xFD2F_B528;
const SKIPPABLE_MAGIC_MIN: u32 = 0x184D_2A50;
const SKIPPABLE_MAGIC_MAX: u32 = 0x184D_2A5F;
const DSH_MAX_ZSTD_FILE_BYTES: u64 = 256 * 1024 * 1024;
const DSH_MAX_FRAME_INFLATED: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DshCursorState {
    v: u32,
    session_id: String,
    project: Option<String>,
}

fn restore_dsh_state(raw: Option<&str>) -> Option<DshCursorState> {
    let val: Value = serde_json::from_str(raw?).ok()?;
    let obj = val.as_object()?;
    if obj.get("v")?.as_u64()? != u64::from(DSH_STATE_VERSION) {
        return None;
    }
    let session_id = obj.get("sessionId")?.as_str()?.to_owned();
    let project = obj
        .get("project")
        .and_then(Value::as_str)
        .map(str::to_owned);
    Some(DshCursorState {
        v: DSH_STATE_VERSION,
        session_id,
        project,
    })
}

/// Scans concatenated RFC 8878 zstd frames without decompressing.
/// Returns `(complete_frame_ranges, boundary_ok)`.
pub(super) fn scan_zstd_frames(buffer: &[u8]) -> (Vec<(usize, usize)>, bool) {
    let mut frames = Vec::new();
    if buffer.is_empty() {
        return (frames, true);
    }
    if buffer.len() < 4 {
        return (frames, false);
    }
    let read_u32_le = |off: usize| -> u32 {
        u32::from_le_bytes([
            buffer[off],
            buffer[off + 1],
            buffer[off + 2],
            buffer[off + 3],
        ])
    };
    let is_frame_magic =
        |m: u32| m == ZSTD_MAGIC || (SKIPPABLE_MAGIC_MIN..=SKIPPABLE_MAGIC_MAX).contains(&m);
    if !is_frame_magic(read_u32_le(0)) {
        return (frames, false);
    }

    let mut offset = 0usize;
    while offset < buffer.len() {
        let start = offset;
        if buffer.len() - offset < 4 {
            break;
        }
        let magic = read_u32_le(offset);
        offset += 4;

        if (SKIPPABLE_MAGIC_MIN..=SKIPPABLE_MAGIC_MAX).contains(&magic) {
            if buffer.len() - offset < 4 {
                break;
            }
            let skip_size = read_u32_le(offset) as usize;
            offset += 4;
            if buffer.len() - offset < skip_size {
                break;
            }
            offset += skip_size;
            continue;
        }

        if magic != ZSTD_MAGIC || offset >= buffer.len() {
            break;
        }
        let descriptor = buffer[offset];
        offset += 1;
        if (descriptor & 0x18) != 0 {
            break;
        }
        let content_size_flag = descriptor >> 6;
        let single_segment = (descriptor & 0x20) != 0;
        let has_checksum = (descriptor & 0x04) != 0;
        let dict_flag = descriptor & 0x03;
        let dict_bytes = if dict_flag == 3 {
            4usize
        } else {
            usize::from(dict_flag)
        };
        let content_size_bytes = if content_size_flag == 0 {
            usize::from(single_segment)
        } else {
            1usize << content_size_flag
        };
        let window_bytes = usize::from(!single_segment);
        let header_tail = window_bytes + dict_bytes + content_size_bytes;
        if buffer.len() - offset < header_tail {
            break;
        }
        offset += header_tail;

        let mut complete = false;
        loop {
            if buffer.len() - offset < 3 {
                break;
            }
            let block_header = u32::from(buffer[offset])
                | (u32::from(buffer[offset + 1]) << 8)
                | (u32::from(buffer[offset + 2]) << 16);
            offset += 3;
            let last_block = (block_header & 1) != 0;
            let block_type = (block_header >> 1) & 3;
            let block_size = (block_header >> 3) as usize;
            if block_type == 3 {
                break;
            }
            let payload_bytes = if block_type == 1 { 1 } else { block_size };
            if buffer.len() - offset < payload_bytes {
                break;
            }
            offset += payload_bytes;
            if last_block {
                if has_checksum {
                    if buffer.len() - offset < 4 {
                        break;
                    }
                    offset += 4;
                }
                complete = true;
                break;
            }
        }
        if !complete {
            break;
        }
        frames.push((start, offset));
    }

    (frames, true)
}

fn dsh_num_tag(val: Option<&Value>) -> String {
    match val {
        Some(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else if let Some(f) = n.as_f64()
                && f.is_finite()
            {
                if f.fract() == 0.0 {
                    (f as i64).to_string()
                } else {
                    f.to_string()
                }
            } else {
                "0".to_owned()
            }
        }
        _ => "0".to_owned(),
    }
}

struct DshFinders {
    asst: Finder<'static>,
    compact: Finder<'static>,
    sess: Finder<'static>,
}

impl DshFinders {
    fn new() -> Self {
        Self {
            asst: Finder::new(b"\"assistant/message\""),
            compact: Finder::new(b"\"compaction/summary\""),
            sess: Finder::new(b"\"type\":\"session\""),
        }
    }

    fn may_matter(&self, line: &[u8]) -> bool {
        self.asst.find(line).is_some()
            || self.compact.find(line).is_some()
            || self.sess.find(line).is_some()
    }
}

fn dsh_parse_line(
    line: &[u8],
    state: &mut DshCursorState,
    fallback_at: i64,
    agent_id: &str,
    finders: &DshFinders,
) -> Option<UsageRowInput> {
    if !finders.may_matter(line) {
        return None;
    }
    let Value::Object(record) = parse_json_line::<Value>(line)? else {
        return None;
    };
    let kind = record.get("type").and_then(Value::as_str)?;
    if kind == "session" {
        if let Some(id) = json_trimmed_non_empty(record.get("id")) {
            state.session_id = id.to_owned();
        }
        if let Some(cwd) = json_trimmed_non_empty(record.get("cwd")) {
            state.project = Some(cwd.to_owned());
        }
        return None;
    }
    let data = record.get("data").and_then(Value::as_object)?;
    let at = parse_flexible_ts(record.get("time")).unwrap_or(fallback_at);

    if kind == "assistant/message" {
        let usage = data.get("usage").and_then(Value::as_object)?;
        let input = json_non_neg_safe_int(usage.get("inputTokens")).unwrap_or(0) as i64;
        let output = json_non_neg_safe_int(usage.get("outputTokens")).unwrap_or(0) as i64;
        let cache_read = json_non_neg_safe_int(usage.get("cacheReadTokens")).unwrap_or(0) as i64;
        let cache_write = json_non_neg_safe_int(usage.get("cacheWriteTokens")).unwrap_or(0) as i64;
        if input == 0 && output == 0 && cache_read == 0 && cache_write == 0 {
            return None;
        }
        let msg = data.get("message").and_then(Value::as_object);
        let source = msg.and_then(|m| m.get("source")).and_then(Value::as_object);
        let raw_model = source
            .and_then(|s| json_trimmed_non_empty(s.get("model")))
            .or_else(|| json_trimmed_non_empty(data.get("model")));
        let msg_id = msg.and_then(|m| json_trimmed_non_empty(m.get("id")));
        let identity = match msg_id {
            Some(id) => id.to_owned(),
            None => format!(
                "{}:t{}:s{}:{at}",
                state.session_id,
                dsh_num_tag(data.get("turn")),
                dsh_num_tag(data.get("step")),
            ),
        };
        return Some(UsageRowInput {
            key: format!("deepseek:{identity}"),
            source: "log".to_owned(),
            agent_id: agent_id.to_owned(),
            session_id: Some(state.session_id.clone()),
            project: state.project.clone(),
            model: raw_model.map(normalize_model).unwrap_or_default(),
            at,
            input,
            output,
            reasoning: None,
            cache_read,
            cache_write,
            cache_write_1h: 0,
            turn: 0,
            model_turn: None,
            cost: None,
            copied: false,
            usage_unknown: false,
        });
    }

    if kind == "compaction/summary" {
        let usage = data.get("usage").and_then(Value::as_object)?;
        let input = json_non_neg_safe_int(usage.get("inputTokens")).unwrap_or(0) as i64;
        let output = json_non_neg_safe_int(usage.get("outputTokens")).unwrap_or(0) as i64;
        let cache_read = json_non_neg_safe_int(usage.get("cacheReadTokens")).unwrap_or(0) as i64;
        let cache_write = json_non_neg_safe_int(usage.get("cacheWriteTokens")).unwrap_or(0) as i64;
        if input == 0 && output == 0 && cache_read == 0 && cache_write == 0 {
            return None;
        }
        let compaction_id = json_trimmed_non_empty(data.get("compactionId"))
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{}:{at}", state.session_id));
        return Some(UsageRowInput {
            key: format!("deepseek:compact:{compaction_id}"),
            source: "log".to_owned(),
            agent_id: agent_id.to_owned(),
            session_id: Some(state.session_id.clone()),
            project: state.project.clone(),
            model: json_trimmed_non_empty(data.get("model"))
                .map(normalize_model)
                .unwrap_or_default(),
            at,
            input,
            output,
            reasoning: None,
            cache_read,
            cache_write,
            cache_write_1h: 0,
            turn: 0,
            model_turn: None,
            cost: None,
            copied: false,
            usage_unknown: false,
        });
    }

    None
}

fn read_dsh_range(path: &Path, start: u64, size: u64) -> std::io::Result<Vec<u8>> {
    if start >= size {
        return Ok(Vec::new());
    }
    let len = size - start;
    if len > DSH_MAX_ZSTD_FILE_BYTES {
        return Err(std::io::Error::new(
            ErrorKind::InvalidData,
            "compressed log exceeds size limit",
        ));
    }
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::with_capacity((len as usize).min(65_536));
    file.take(len).read_to_end(&mut buf)?;
    Ok(buf)
}

fn read_deepseek_compressed(
    file: &str,
    session_id: &str,
    size: u64,
    mtime_ns: i128,
    agent_id: &str,
    cursor: Option<&FileCursor>,
    finders: &DshFinders,
) -> std::io::Result<(Vec<UsageRowInput>, FileCursorInput)> {
    let prev_state = cursor
        .filter(|c| c.offset > 0 && c.offset <= size)
        .and_then(|c| restore_dsh_state(c.state.as_deref()));
    let mut start = if prev_state.is_some() {
        cursor.map(|c| c.offset).unwrap_or(0)
    } else {
        0
    };
    let mut state = prev_state.unwrap_or_else(|| DshCursorState {
        v: DSH_STATE_VERSION,
        session_id: session_id.to_owned(),
        project: None,
    });

    let path = Path::new(file);
    let mut tail = read_dsh_range(path, start, size)?;
    let (mut frames, mut boundary_ok) = scan_zstd_frames(&tail);
    if !boundary_ok && start > 0 {
        start = 0;
        state = DshCursorState {
            v: DSH_STATE_VERSION,
            session_id: session_id.to_owned(),
            project: None,
        };
        tail = read_dsh_range(path, 0, size)?;
        let rescanned = scan_zstd_frames(&tail);
        frames = rescanned.0;
        boundary_ok = rescanned.1;
    }
    if !boundary_ok && !tail.is_empty() {
        return Err(std::io::Error::new(
            ErrorKind::InvalidData,
            "invalid zstd frame header",
        ));
    }

    let fallback_at = (mtime_ns / 1_000_000) as i64;
    let mut rows = Vec::new();
    let mut next_offset = start;
    let mut total_inflated = 0u64;

    for (frame_start, frame_end) in frames {
        if total_inflated >= DEFAULT_MAX_INFLATED {
            break;
        }
        let decoder = zstd::stream::read::Decoder::new(&tail[frame_start..frame_end])?;
        let mut decompressed = Vec::new();
        let cap = DSH_MAX_FRAME_INFLATED.min(DEFAULT_MAX_INFLATED.saturating_sub(total_inflated));
        decoder.take(cap + 1).read_to_end(&mut decompressed)?;
        if decompressed.len() as u64 > cap {
            return Err(std::io::Error::new(
                ErrorKind::InvalidData,
                "zstd frame exceeds inflate limit",
            ));
        }
        total_inflated = total_inflated.saturating_add(decompressed.len() as u64);
        for raw_line in decompressed.split(|&b| b == b'\n') {
            let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            if let Some(row) = dsh_parse_line(line, &mut state, fallback_at, agent_id, finders) {
                rows.push(row);
            }
        }
        next_offset = start.saturating_add(frame_end as u64);
    }

    Ok((
        rows,
        FileCursorInput {
            id: file.to_owned(),
            agent_id: agent_id.to_owned(),
            size,
            mtime_ns,
            offset: next_offset,
            tail: None,
            state: serde_json::to_string(&state).ok(),
        },
    ))
}

fn read_deepseek_plain(
    file: &str,
    session_id: &str,
    agent_id: &str,
    cursor: Option<&FileCursor>,
    finders: &DshFinders,
) -> std::io::Result<(Vec<UsageRowInput>, FileCursorInput)> {
    let parsed_state = restore_dsh_state(cursor.and_then(|c| c.state.as_deref()));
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

    let fresh_state = || DshCursorState {
        v: DSH_STATE_VERSION,
        session_id: session_id.to_owned(),
        project: None,
    };
    let mut state = fresh_state();
    let mut fallback_at = 0i64;
    let mut rows = Vec::new();

    let summary = stream_log_lines(
        Path::new(file),
        check,
        DEFAULT_MAX_INFLATED,
        |ev| match ev {
            StreamEvent::Start { meta, resumed } => {
                fallback_at = meta.fallback_at_ms;
                rows.clear();
                state = if resumed {
                    parsed_state.clone().unwrap_or_else(&fresh_state)
                } else {
                    fresh_state()
                };
            }
            StreamEvent::Line { bytes: line, .. } => {
                if let Some(row) = dsh_parse_line(line, &mut state, fallback_at, agent_id, finders)
                {
                    rows.push(row);
                }
            }
            StreamEvent::IncompleteTail(_) => {}
        },
    )?;

    Ok((
        rows,
        FileCursorInput {
            id: file.to_owned(),
            agent_id: agent_id.to_owned(),
            size: summary.meta.size,
            mtime_ns: summary.meta.mtime_ns,
            offset: summary.offset,
            tail: summary.tail,
            state: serde_json::to_string(&state).ok(),
        },
    ))
}

fn is_dsh_session_log(name: &str) -> bool {
    name.starts_with("session.") && (name.ends_with(".jsonl") || name.ends_with(".jsonl.zstd"))
}

pub(super) fn scan_deepseek(
    store: &mut UsageStore,
    agent_id: &str,
    roots: &[String],
    home: &str,
    is_windows: bool,
    now_ms: i64,
) -> Result<(bool, bool), &'static str> {
    let mut found_any = false;
    let mut had_error = false;
    let mut seen_files = HashSet::new();
    let mut candidates: Vec<(String, String, bool, u64, i128)> = Vec::new();

    for raw_root in roots {
        let root = if basename_platform(raw_root, is_windows) == "sessions" {
            raw_root.clone()
        } else {
            let nested = join_platform(raw_root, "sessions", is_windows);
            if Path::new(&nested).exists() {
                nested
            } else {
                raw_root.clone()
            }
        };
        let workspaces = match fs::read_dir(&root) {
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
        for ws in workspaces.flatten() {
            let Ok(wft) = ws.file_type() else {
                continue;
            };
            if !may_be_dir(&wft) {
                continue;
            }
            let Ok(sessions) = fs::read_dir(ws.path()) else {
                continue;
            };
            for sess in sessions.flatten() {
                let Ok(sft) = sess.file_type() else {
                    continue;
                };
                if !may_be_dir(&sft) {
                    continue;
                }
                let sess_name = sess.file_name().to_string_lossy().into_owned();
                let Ok(files) = fs::read_dir(sess.path()) else {
                    continue;
                };
                for entry in files.flatten() {
                    let Ok(eft) = entry.file_type() else {
                        continue;
                    };
                    if eft.is_dir() {
                        continue;
                    }
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if !is_dsh_session_log(&name) {
                        continue;
                    }
                    let file_str = entry.path().to_string_lossy().into_owned();
                    let key = canonical_location_key(&file_str, home, is_windows);
                    if !seen_files.insert(key) {
                        continue;
                    }
                    let Ok(meta) = fs::metadata(&file_str) else {
                        continue;
                    };
                    if !meta.is_file() {
                        continue;
                    }
                    candidates.push((
                        file_str,
                        sess_name.clone(),
                        name.ends_with(".zstd"),
                        meta.len(),
                        file_mtime_ns(&meta),
                    ));
                }
            }
        }
    }

    if !found_any {
        return Ok((false, had_error));
    }

    let finders = DshFinders::new();

    for (file, session_id, compressed, size, mtime_ns) in candidates {
        let stored = store.cursor(&file)?;
        let cursor = stored.filter(|c| c.agent_id == agent_id);
        if cursor.as_ref().is_some_and(|c| c.unchanged(size, mtime_ns)) {
            continue;
        }
        let read = if compressed {
            read_deepseek_compressed(
                &file,
                &session_id,
                size,
                mtime_ns,
                agent_id,
                cursor.as_ref(),
                &finders,
            )
        } else {
            read_deepseek_plain(&file, &session_id, agent_id, cursor.as_ref(), &finders)
        };
        match read {
            Ok((rows, next_cursor)) => {
                store.write_batch(&rows, Some(&next_cursor), None, now_ms)?;
            }
            Err(_) => {
                had_error = true;
            }
        }
    }

    Ok((true, had_error))
}

// ===========================================================================
// 2. Cline (`cline`)
// ===========================================================================

const CLINE_MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
const CLINE_MAX_SIDE_FILE_BYTES: u64 = 16 * 1024 * 1024;
const CLINE_SDK_SUFFIX: &str = ".messages.json";
const CLINE_CLASSIC_FILE: &str = "ui_messages.json";
const LEGACY_RESUME_MARK: &str =
    "this is a legacy conversation, which means tool names may have changed";

pub(super) fn cline_fresh_input(input: i64, cache_read: i64, cache_write: i64) -> i64 {
    let cached = cache_read.saturating_add(cache_write);
    if input >= cached {
        input - cached
    } else {
        input
    }
}

fn cline_count(val: Option<&Value>) -> i64 {
    let Some(f) = val.and_then(Value::as_f64) else {
        return 0;
    };
    if f.is_finite() && f > 0.0 {
        // Matches JS Math.round for positive numbers.
        ((f + 0.5).floor().min(MAX_SAFE_OFFSET as f64)) as i64
    } else {
        0
    }
}

fn cline_reported_cost(val: Option<&Value>) -> Option<f64> {
    let f = val?.as_f64()?;
    (f.is_finite() && f > 0.0).then_some(f)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClineKind {
    Sdk,
    Classic,
}

struct ClineCandidate {
    kind: ClineKind,
    file: String,
    folder: PathBuf,
    folder_id: String,
    root: PathBuf,
}

#[derive(Clone)]
struct ClineManifest {
    cwd: Option<String>,
    model: Option<String>,
    forked_at: Option<i64>,
}

#[derive(Clone)]
struct ClineTaskHistoryItem {
    cwd: Option<String>,
    model: Option<String>,
}

fn read_json_bounded(path: &Path, max_bytes: u64) -> Option<Value> {
    let bytes = read_bounded_bytes(path, max_bytes)?;
    serde_json::from_slice::<Value>(&bytes).ok()
}

fn read_cline_manifest(folder: &Path, folder_id: &str) -> Option<ClineManifest> {
    let val = read_json_bounded(
        &folder.join(format!("{folder_id}.json")),
        CLINE_MAX_SIDE_FILE_BYTES,
    )?;
    let obj = val.as_object()?;
    let fork = obj
        .get("metadata")
        .and_then(Value::as_object)
        .and_then(|m| m.get("fork"))
        .and_then(Value::as_object);
    Some(ClineManifest {
        cwd: json_trimmed_non_empty(obj.get("cwd"))
            .or_else(|| json_trimmed_non_empty(obj.get("workspace_root")))
            .map(str::to_owned),
        model: json_trimmed_non_empty(obj.get("model")).map(str::to_owned),
        forked_at: fork.and_then(|f| parse_flexible_ts(f.get("forkedAt"))),
    })
}

fn read_cline_task_history(root: &Path) -> HashMap<String, ClineTaskHistoryItem> {
    let mut items = HashMap::new();
    let Some(parent) = root.parent() else {
        return items;
    };
    let Some(Value::Array(arr)) = read_json_bounded(
        &parent.join("state").join("taskHistory.json"),
        CLINE_MAX_FILE_BYTES,
    ) else {
        return items;
    };
    for raw in arr {
        let Some(obj) = raw.as_object() else {
            continue;
        };
        let Some(id) = json_trimmed_non_empty(obj.get("id")) else {
            continue;
        };
        items.insert(
            id.to_owned(),
            ClineTaskHistoryItem {
                cwd: json_trimmed_non_empty(obj.get("cwdOnTaskInitialization")).map(str::to_owned),
                model: json_trimmed_non_empty(obj.get("modelId")).map(str::to_owned),
            },
        );
    }
    items
}

fn read_cline_model_usage(folder: &Path) -> Vec<(i64, String)> {
    let Some(Value::Object(obj)) = read_json_bounded(
        &folder.join("task_metadata.json"),
        CLINE_MAX_SIDE_FILE_BYTES,
    ) else {
        return Vec::new();
    };
    let Some(list) = obj.get("model_usage").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for raw in list {
        let Some(entry) = raw.as_object() else {
            continue;
        };
        if let Some(model) = json_trimmed_non_empty(entry.get("model_id")) {
            let at = parse_flexible_ts(entry.get("ts")).unwrap_or(0);
            out.push((at, model.to_owned()));
        }
    }
    out.sort_by_key(|(at, _)| *at);
    out
}

fn cline_model_at(usage: &[(i64, String)], at: i64) -> Option<&str> {
    let mut found = usage.first().map(|(_, m)| m.as_str());
    for (entry_at, model) in usage {
        if *entry_at > at {
            break;
        }
        found = Some(model.as_str());
    }
    found
}

fn cline_message_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => {
            let mut out = String::new();
            for (i, block) in blocks.iter().enumerate() {
                if i > 0 {
                    out.push('\n');
                }
                if let Some(t) = block
                    .as_object()
                    .and_then(|o| o.get("text"))
                    .and_then(Value::as_str)
                {
                    out.push_str(t);
                }
            }
            out
        }
        _ => String::new(),
    }
}

fn parse_cline_sdk_rows(
    item: &ClineCandidate,
    agent_id: &str,
    mtime_ns: i128,
    manifests: &mut HashMap<PathBuf, Option<ClineManifest>>,
) -> Result<Vec<UsageRowInput>, ()> {
    let bytes = read_bounded_bytes(Path::new(&item.file), CLINE_MAX_FILE_BYTES).ok_or(())?;
    let data: Value = serde_json::from_slice(&bytes).map_err(|_| ())?;
    let (payload_obj, list) = match &data {
        Value::Array(arr) => (None, arr.as_slice()),
        Value::Object(obj) => {
            let arr = obj.get("messages").and_then(Value::as_array).ok_or(())?;
            (Some(obj), arr.as_slice())
        }
        _ => return Err(()),
    };

    let base_name = Path::new(&item.file)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    let stem = base_name
        .strip_suffix(CLINE_SDK_SUFFIX)
        .unwrap_or(base_name);
    let main = stem == item.folder_id;
    let session_key = payload_obj
        .and_then(|p| json_trimmed_non_empty(p.get("sessionId")))
        .map(str::to_owned)
        .unwrap_or_else(|| {
            if main {
                item.folder_id.clone()
            } else {
                format!("{}__{stem}", item.folder_id)
            }
        });
    let manifest = manifests
        .entry(item.folder.clone())
        .or_insert_with(|| read_cline_manifest(&item.folder, &item.folder_id))
        .clone();
    let fallback_at = (mtime_ns / 1_000_000) as i64;
    let forked_at = if main {
        manifest.as_ref().and_then(|m| m.forked_at)
    } else {
        None
    };

    let mut from = 0usize;
    if main {
        for (idx, raw) in list.iter().enumerate() {
            if let Some(msg) = raw.as_object()
                && msg.get("role").and_then(Value::as_str) == Some("user")
                && cline_message_text(msg.get("content")).contains(LEGACY_RESUME_MARK)
            {
                from = idx + 1;
                break;
            }
        }
    }

    let mut rows = Vec::new();
    for (i, raw) in list.iter().enumerate().skip(from) {
        let Some(msg) = raw.as_object() else {
            continue;
        };
        if msg.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let Some(metrics) = msg.get("metrics").and_then(Value::as_object) else {
            continue;
        };
        let raw_input = cline_count(metrics.get("inputTokens"));
        let output = cline_count(metrics.get("outputTokens"));
        let cache_read = cline_count(metrics.get("cacheReadTokens"));
        let cache_write = cline_count(metrics.get("cacheWriteTokens"));
        if raw_input == 0 && output == 0 && cache_read == 0 && cache_write == 0 {
            continue;
        }
        let ts = parse_flexible_ts(msg.get("ts"));
        if let Some(cut) = forked_at
            && ts.is_none_or(|t| t < cut)
        {
            continue;
        }
        let id = json_trimmed_non_empty(msg.get("id"))
            .map(str::to_owned)
            .unwrap_or_else(|| match ts {
                Some(t) => format!("t{t}"),
                None => format!("n{i}"),
            });
        let raw_model = msg
            .get("modelInfo")
            .and_then(Value::as_object)
            .and_then(|mi| json_trimmed_non_empty(mi.get("id")))
            .or_else(|| json_trimmed_non_empty(msg.get("modelId")))
            .or_else(|| manifest.as_ref().and_then(|m| m.model.as_deref()));
        rows.push(UsageRowInput {
            key: format!("cline:{session_key}:{id}"),
            source: "log".to_owned(),
            agent_id: agent_id.to_owned(),
            session_id: Some(item.folder_id.clone()),
            project: manifest.as_ref().and_then(|m| m.cwd.clone()),
            model: raw_model.map(normalize_model).unwrap_or_default(),
            at: ts.unwrap_or(fallback_at),
            input: cline_fresh_input(raw_input, cache_read, cache_write),
            output,
            reasoning: None,
            cache_read,
            cache_write,
            cache_write_1h: 0,
            turn: 0,
            model_turn: None,
            cost: cline_reported_cost(metrics.get("cost")),
            copied: false,
            usage_unknown: false,
        });
    }
    Ok(rows)
}

fn parse_cline_classic_rows(
    item: &ClineCandidate,
    agent_id: &str,
    mtime_ns: i128,
    histories: &mut HashMap<PathBuf, HashMap<String, ClineTaskHistoryItem>>,
) -> Result<Vec<UsageRowInput>, ()> {
    let bytes = read_bounded_bytes(Path::new(&item.file), CLINE_MAX_FILE_BYTES).ok_or(())?;
    let Value::Array(list) = serde_json::from_slice::<Value>(&bytes).map_err(|_| ())? else {
        return Err(());
    };
    let history = histories
        .entry(item.root.clone())
        .or_insert_with(|| read_cline_task_history(&item.root));
    let task = history.get(&item.folder_id).cloned();
    let mut model_usage: Option<Vec<(i64, String)>> = None;
    let fallback_at = (mtime_ns / 1_000_000) as i64;

    let mut rows = Vec::new();
    for (i, raw) in list.iter().enumerate() {
        let Some(msg) = raw.as_object() else {
            continue;
        };
        if msg.get("type").and_then(Value::as_str) != Some("say")
            || msg.get("say").and_then(Value::as_str) != Some("api_req_started")
        {
            continue;
        }
        let Some(text) = msg.get("text").and_then(Value::as_str) else {
            continue;
        };
        let Ok(Value::Object(info)) = serde_json::from_str::<Value>(text) else {
            continue;
        };
        let input = cline_count(info.get("tokensIn"));
        let output = cline_count(info.get("tokensOut"));
        let cache_read = cline_count(info.get("cacheReads"));
        let cache_write = cline_count(info.get("cacheWrites"));
        if input == 0 && output == 0 && cache_read == 0 && cache_write == 0 {
            continue;
        }
        let ts = parse_flexible_ts(msg.get("ts"));
        let at = ts.unwrap_or(fallback_at);
        let mut model = msg
            .get("modelInfo")
            .and_then(Value::as_object)
            .and_then(|mi| json_trimmed_non_empty(mi.get("modelId")))
            .map(str::to_owned);
        if model.is_none() {
            let mu = model_usage.get_or_insert_with(|| read_cline_model_usage(&item.folder));
            model = cline_model_at(mu, at)
                .map(str::to_owned)
                .or_else(|| task.as_ref().and_then(|t| t.model.clone()));
        }
        let req_id = match ts {
            Some(t) => t.to_string(),
            None => format!("n{i}"),
        };
        rows.push(UsageRowInput {
            key: format!("cline:{}:req:{req_id}", item.folder_id),
            source: "log".to_owned(),
            agent_id: agent_id.to_owned(),
            session_id: Some(item.folder_id.clone()),
            project: task.as_ref().and_then(|t| t.cwd.clone()),
            model: model.as_deref().map(normalize_model).unwrap_or_default(),
            at,
            input,
            output,
            reasoning: None,
            cache_read,
            cache_write,
            cache_write_1h: 0,
            turn: 0,
            model_turn: None,
            cost: cline_reported_cost(info.get("cost")),
            copied: false,
            usage_unknown: false,
        });
    }
    Ok(rows)
}

fn collect_cline_logs_in(
    names: &[String],
    folder: &Path,
    root: &Path,
    out: &mut Vec<ClineCandidate>,
) {
    let folder_id = folder
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_owned();
    for name in names {
        if name == CLINE_CLASSIC_FILE {
            out.push(ClineCandidate {
                kind: ClineKind::Classic,
                file: folder.join(name).to_string_lossy().into_owned(),
                folder: folder.to_path_buf(),
                folder_id: folder_id.clone(),
                root: root.to_path_buf(),
            });
        } else if name.ends_with(CLINE_SDK_SUFFIX) && name.len() > CLINE_SDK_SUFFIX.len() {
            out.push(ClineCandidate {
                kind: ClineKind::Sdk,
                file: folder.join(name).to_string_lossy().into_owned(),
                folder: folder.to_path_buf(),
                folder_id: folder_id.clone(),
                root: root.to_path_buf(),
            });
        }
    }
}

pub(super) fn scan_cline(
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

    for root_str in roots {
        let root_path = Path::new(root_str);
        let entries = match fs::read_dir(root_path) {
            Ok(iter) => iter,
            Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                continue;
            }
            Err(_) => {
                found_any = true;
                had_error = true;
                continue;
            }
        };
        found_any = true;
        let mut own_names = Vec::new();
        let mut subdirs = Vec::new();
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if may_be_dir(&ft) {
                subdirs.push(entry.path());
            } else if let Ok(name) = entry.file_name().into_string() {
                own_names.push(name);
            }
        }
        let mut raw = Vec::new();
        collect_cline_logs_in(&own_names, root_path, root_path, &mut raw);
        for sub in subdirs {
            let Ok(children) = fs::read_dir(&sub) else {
                continue;
            };
            let names: Vec<String> = children
                .flatten()
                .filter_map(|e| e.file_name().into_string().ok())
                .collect();
            collect_cline_logs_in(&names, &sub, root_path, &mut raw);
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

    let mut manifests: HashMap<PathBuf, Option<ClineManifest>> = HashMap::new();
    let mut histories: HashMap<PathBuf, HashMap<String, ClineTaskHistoryItem>> = HashMap::new();

    for item in candidates {
        let Ok(meta) = fs::metadata(&item.file) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let size = meta.len();
        if size > CLINE_MAX_FILE_BYTES {
            continue;
        }
        let mtime_ns = file_mtime_ns(&meta);
        let cid = cursor_id_of("cline", agent_id, &item.file);
        let stored = store.cursor(&cid)?;
        let cursor = stored.filter(|c| c.agent_id == agent_id);
        if cursor.as_ref().is_some_and(|c| c.unchanged(size, mtime_ns)) {
            continue;
        }
        let rows = match item.kind {
            ClineKind::Sdk => parse_cline_sdk_rows(&item, agent_id, mtime_ns, &mut manifests),
            ClineKind::Classic => {
                parse_cline_classic_rows(&item, agent_id, mtime_ns, &mut histories)
            }
        };
        match rows {
            Ok(batch) => {
                let next_cursor = FileCursorInput {
                    id: cid,
                    agent_id: agent_id.to_owned(),
                    size,
                    mtime_ns,
                    offset: size,
                    tail: None,
                    state: None,
                };
                store.write_batch(&batch, Some(&next_cursor), None, now_ms)?;
            }
            Err(()) => {
                had_error = true;
            }
        }
    }

    Ok((true, had_error))
}

// ===========================================================================
// 3. Qwen Code (`qwen`)
// ===========================================================================

const QWEN_NEEDLE: &[u8] = b"\"qwen-code.api_response\"";

fn is_qwen_hex_id(stem: &str) -> bool {
    let b = stem.as_bytes();
    (32..=36).contains(&b.len()) && b.iter().all(|c| c.is_ascii_hexdigit() || *c == b'-')
}

fn qwen_session_of_name(name: &str) -> Option<&str> {
    if let Some(stem) = name.strip_suffix(".telemetry.json") {
        is_qwen_hex_id(stem).then_some(stem)
    } else if let Some(stem) = name.strip_suffix(".jsonl") {
        is_qwen_hex_id(stem).then_some(stem)
    } else {
        None
    }
}

fn list_qwen_chats(chats_dir: &Path, out: &mut Vec<String>) {
    for dir in [chats_dir.to_path_buf(), chats_dir.join("archive")] {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() {
                continue;
            }
            if entry
                .file_name()
                .to_str()
                .is_some_and(|n| qwen_session_of_name(n).is_some())
            {
                out.push(entry.path().to_string_lossy().into_owned());
            }
        }
    }
}

fn split_glued_objects(line: &[u8]) -> Vec<&[u8]> {
    let mut objects = Vec::new();
    let mut depth = 0usize;
    let mut start: Option<usize> = None;
    let mut in_string = false;
    let mut escaped = false;
    for (i, &c) in line.iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if c == b'\\' {
                escaped = true;
            } else if c == b'"' {
                in_string = false;
            }
        } else if c == b'"' {
            in_string = true;
        } else if c == b'{' || c == b'[' {
            if c == b'{' && depth == 0 {
                start = Some(i);
            }
            depth += 1;
        } else if (c == b'}' || c == b']') && depth > 0 {
            depth -= 1;
            if c == b'}'
                && depth == 0
                && let Some(s) = start.take()
            {
                objects.push(&line[s..=i]);
            }
        }
    }
    objects
}

fn qwen_parse_records(line: &[u8]) -> Vec<Map<String, Value>> {
    if let Some(Value::Object(obj)) = parse_json_line::<Value>(line) {
        return vec![obj];
    }
    if memchr::memmem::find(line, b"}{").is_none() {
        return Vec::new();
    }
    let mut records = Vec::new();
    for chunk in split_glued_objects(line) {
        if let Some(Value::Object(obj)) = parse_json_line::<Value>(chunk) {
            records.push(obj);
        }
    }
    records
}

fn qwen_count(val: Option<&Value>) -> i64 {
    let Some(f) = val.and_then(Value::as_f64) else {
        return 0;
    };
    if f.is_finite() && f > 0.0 {
        f.trunc().min(MAX_SAFE_OFFSET as f64) as i64
    } else {
        0
    }
}

fn qwen_thoughts_apart(event: &Map<String, Value>, prompt_all: i64) -> bool {
    let output = qwen_count(event.get("output_token_count"));
    let total = qwen_count(event.get("total_token_count"));
    let billed = total - prompt_all;
    if billed == output {
        return false;
    }
    if billed == output.saturating_add(qwen_count(event.get("thoughts_token_count"))) {
        return true;
    }
    !matches!(
        json_trimmed_non_empty(event.get("auth_type")),
        Some("openai" | "openai-responses" | "qwen-oauth" | "qwen-subscription")
    )
}

fn qwen_row_of(
    record: &Map<String, Value>,
    file_session: &str,
    fallback_at: i64,
    agent_id: &str,
) -> Option<UsageRowInput> {
    if record.get("type").and_then(Value::as_str) != Some("system")
        || record.get("subtype").and_then(Value::as_str) != Some("ui_telemetry")
    {
        return None;
    }
    // Copied from the session it was forked from, where it is counted.
    if record.contains_key("forkedFrom") {
        return None;
    }
    let event = record
        .get("systemPayload")
        .and_then(Value::as_object)?
        .get("uiEvent")
        .and_then(Value::as_object)?;
    if event.get("event.name").and_then(Value::as_str) != Some("qwen-code.api_response") {
        return None;
    }
    let session_id = json_trimmed_non_empty(record.get("sessionId")).unwrap_or(file_session);
    let identity = json_trimmed_non_empty(event.get("execution_id"))
        .or_else(|| json_trimmed_non_empty(record.get("uuid")))?;

    let prompt = qwen_count(event.get("input_token_count"));
    let cached = qwen_count(event.get("cached_content_token_count"));
    let prompt_all = if prompt > 0 { prompt } else { cached };
    let cache_read = cached.min(prompt_all);
    let input = prompt_all - cache_read;
    let output = qwen_count(event.get("output_token_count"));
    let thoughts = qwen_count(event.get("thoughts_token_count"));
    let reasoning = (thoughts > 0 && qwen_thoughts_apart(event, prompt_all)).then_some(thoughts);
    if input + output + reasoning.unwrap_or(0) + cache_read == 0 {
        return None;
    }

    let at = event
        .get("event.timestamp")
        .and_then(Value::as_str)
        .and_then(parse_iso_ms)
        .or_else(|| {
            record
                .get("timestamp")
                .and_then(Value::as_str)
                .and_then(parse_iso_ms)
        })
        .unwrap_or(fallback_at);

    Some(UsageRowInput {
        key: format!("qwen:{session_id}:{identity}"),
        source: "log".to_owned(),
        agent_id: agent_id.to_owned(),
        session_id: Some(session_id.to_owned()),
        project: json_trimmed_non_empty(record.get("cwd")).map(str::to_owned),
        model: json_trimmed_non_empty(event.get("model"))
            .map(normalize_model)
            .unwrap_or_default(),
        at,
        input,
        output,
        reasoning,
        cache_read,
        cache_write: 0,
        cache_write_1h: 0,
        turn: 0,
        model_turn: None,
        cost: None,
        copied: false,
        usage_unknown: false,
    })
}

pub(super) fn scan_qwen(
    store: &mut UsageStore,
    agent_id: &str,
    roots: &[String],
    home: &str,
    is_windows: bool,
    now_ms: i64,
) -> Result<(bool, bool), &'static str> {
    let mut found_any = false;
    let mut had_error = false;
    let mut seen_files = HashSet::new();
    let mut candidates = Vec::new();

    for raw_root in roots {
        let base = basename_platform(raw_root, is_windows);
        let root_str = if matches!(base, "projects" | "chats" | "archive") {
            raw_root.clone()
        } else {
            let nested = join_platform(raw_root, "projects", is_windows);
            if Path::new(&nested).exists() {
                nested
            } else {
                raw_root.clone()
            }
        };
        let root_path = Path::new(&root_str);
        let entries = match fs::read_dir(root_path) {
            Ok(iter) => iter.flatten().collect::<Vec<_>>(),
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
        let root_base = basename_platform(&root_str, is_windows);
        if root_base == "chats" || root_base == "archive" {
            list_qwen_chats(root_path, &mut raw);
        } else if entries.iter().any(|e| {
            e.file_name().to_str() == Some("chats") && e.file_type().is_ok_and(|ft| may_be_dir(&ft))
        }) {
            list_qwen_chats(&root_path.join("chats"), &mut raw);
        } else {
            for entry in entries {
                if entry.file_type().is_ok_and(|ft| may_be_dir(&ft)) {
                    list_qwen_chats(&entry.path().join("chats"), &mut raw);
                }
            }
        }
        for file in raw {
            let key = canonical_location_key(&file, home, is_windows);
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

    let finder = Finder::new(QWEN_NEEDLE);

    for (file, size, mtime_ns) in candidates {
        let cid = cursor_id_of("qwen", agent_id, &file);
        let stored = store.cursor(&cid)?;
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
        let file_session = Path::new(&file)
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(qwen_session_of_name)
            .unwrap_or("")
            .to_owned();
        let mut fallback_at = 0i64;
        let mut rows = Vec::new();
        match stream_log_lines(
            Path::new(&file),
            check,
            DEFAULT_MAX_INFLATED,
            |ev| match ev {
                StreamEvent::Start { meta, .. } => {
                    fallback_at = meta.fallback_at_ms;
                    rows.clear();
                }
                StreamEvent::Line { bytes: line, .. } => {
                    if finder.find(line).is_none() {
                        return;
                    }
                    for record in qwen_parse_records(line) {
                        if let Some(row) =
                            qwen_row_of(&record, &file_session, fallback_at, agent_id)
                        {
                            rows.push(row);
                        }
                    }
                }
                StreamEvent::IncompleteTail(_) => {}
            },
        ) {
            Ok(summary) => {
                let next_cursor = FileCursorInput {
                    id: cid,
                    agent_id: agent_id.to_owned(),
                    size: summary.meta.size,
                    mtime_ns: summary.meta.mtime_ns,
                    offset: summary.offset,
                    tail: summary.tail,
                    state: None,
                };
                store.write_batch(&rows, Some(&next_cursor), None, now_ms)?;
            }
            Err(_) => {
                had_error = true;
            }
        }
    }

    Ok((true, had_error))
}

// ===========================================================================
// 4. Kimi Code (`kimi`)
// ===========================================================================

const KIMI_STATE_VERSION: u32 = 1;
const KIMI_META_MAX_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct KimiCursorState {
    v: u32,
    last_model: Option<String>,
    project: Option<String>,
}

fn restore_kimi_state(raw: Option<&str>) -> Option<KimiCursorState> {
    let val: Value = serde_json::from_str(raw?).ok()?;
    let obj = val.as_object()?;
    if obj.get("v")?.as_u64()? != u64::from(KIMI_STATE_VERSION) {
        return None;
    }
    Some(KimiCursorState {
        v: KIMI_STATE_VERSION,
        last_model: obj
            .get("lastModel")
            .and_then(Value::as_str)
            .map(str::to_owned),
        project: obj
            .get("project")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

fn read_kimi_session_project(sess_dir: &Path) -> Option<String> {
    for name in ["session.json", "meta.json"] {
        let Some(Value::Object(obj)) = read_json_bounded(&sess_dir.join(name), KIMI_META_MAX_BYTES)
        else {
            continue;
        };
        if let Some(dir) = json_trimmed_non_empty(obj.get("cwd"))
            .or_else(|| json_trimmed_non_empty(obj.get("workDir")))
            .or_else(|| json_trimmed_non_empty(obj.get("workspace")))
        {
            return Some(dir.to_owned());
        }
    }
    None
}

fn kimi_usage_counts(usage: &Map<String, Value>) -> (i64, i64, i64, i64) {
    let input = json_non_neg_safe_int(
        usage
            .get("inputOther")
            .or_else(|| usage.get("input_other"))
            .or_else(|| usage.get("input")),
    )
    .unwrap_or(0) as i64;
    let output = json_non_neg_safe_int(usage.get("output")).unwrap_or(0) as i64;
    let cache_read = json_non_neg_safe_int(
        usage
            .get("inputCacheRead")
            .or_else(|| usage.get("input_cache_read")),
    )
    .unwrap_or(0) as i64;
    let cache_write = json_non_neg_safe_int(
        usage
            .get("inputCacheCreation")
            .or_else(|| usage.get("input_cache_creation")),
    )
    .unwrap_or(0) as i64;
    (input, output, cache_read, cache_write)
}

fn kimi_usage_sig(usage: &Map<String, Value>) -> String {
    let (input, output, cache_read, cache_write) = kimi_usage_counts(usage);
    format!("{input}:{output}:{cache_read}:{cache_write}")
}

fn kimi_usable_model(raw: Option<&Value>) -> Option<String> {
    let value = json_trimmed_non_empty(raw)?;
    if value.eq_ignore_ascii_case("agent-loop") || value.eq_ignore_ascii_case("unknown") {
        return None;
    }
    Some(value.to_owned())
}

fn sha256_hex_24(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(24);
    for b in &digest[..12] {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

struct KimiCandidate {
    file: String,
    session_id: String,
    agent_name: String,
    project: Option<String>,
    size: u64,
    mtime_ns: i128,
}

fn read_kimi_file(
    item: &KimiCandidate,
    agent_id: &str,
    cursor: Option<&FileCursor>,
) -> std::io::Result<(Vec<UsageRowInput>, FileCursorInput)> {
    let parsed_state = restore_kimi_state(cursor.and_then(|c| c.state.as_deref()));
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

    let fresh_state = || KimiCursorState {
        v: KIMI_STATE_VERSION,
        last_model: None,
        project: item.project.clone(),
    };
    let mut state = fresh_state();
    let mut fallback_at = 0i64;
    let mut rows = Vec::new();
    let mut usage_models: HashMap<String, Vec<Option<String>>> = HashMap::new();
    let is_main = item.agent_name == "main";

    let summary = stream_log_lines(
        Path::new(&item.file),
        check,
        DEFAULT_MAX_INFLATED,
        |ev| match ev {
            StreamEvent::Start { meta, resumed } => {
                fallback_at = meta.fallback_at_ms;
                rows.clear();
                usage_models.clear();
                state = if resumed {
                    let mut restored = parsed_state.clone().unwrap_or_else(&fresh_state);
                    if restored.project.is_none() && item.project.is_some() {
                        restored.project = item.project.clone();
                    }
                    restored
                } else {
                    fresh_state()
                };
            }
            StreamEvent::Line { bytes: line, .. } => {
                let Some(Value::Object(record)) = parse_json_line::<Value>(line) else {
                    return;
                };
                if let Some(rec_agent) = json_trimmed_non_empty(record.get("agentId"))
                    && rec_agent != item.agent_name
                {
                    return;
                }
                if state.project.is_none()
                    && let Some(cwd) = json_trimmed_non_empty(record.get("cwd"))
                {
                    state.project = Some(cwd.to_owned());
                }

                let kind = record.get("type").and_then(Value::as_str);
                let event = record.get("event").and_then(Value::as_object);

                if matches!(kind, Some("agent.switched" | "agent.turn.started"))
                    || (kind == Some("context.append_loop_event")
                        && event.and_then(|e| e.get("type")).and_then(Value::as_str)
                            == Some("step.begin"))
                {
                    usage_models.clear();
                    return;
                }

                if kind == Some("usage.record") {
                    let model = kimi_usable_model(record.get("model"));
                    if let Some(ref m) = model {
                        state.last_model = Some(m.clone());
                    }
                    if let Some(usage_obj) = record.get("usage").and_then(Value::as_object) {
                        let sig = kimi_usage_sig(usage_obj);
                        usage_models.entry(sig).or_default().push(model);
                    }
                    return;
                }

                let legacy_main = is_main
                    && matches!(
                        kind,
                        Some("agent.message.appended" | "human.agent.message.appended")
                    );

                let (usage_obj, message_id, provider, raw_model) = if legacy_main {
                    let Some(outer_msg) = record.get("message").and_then(Value::as_object) else {
                        return;
                    };
                    let inner_role = outer_msg
                        .get("message")
                        .and_then(Value::as_object)
                        .and_then(|m| m.get("role"))
                        .and_then(Value::as_str);
                    if inner_role != Some("assistant") {
                        return;
                    }
                    let Some(meta) = outer_msg.get("meta").and_then(Value::as_object) else {
                        return;
                    };
                    let Some(u) = meta.get("usage").and_then(Value::as_object) else {
                        return;
                    };
                    let msg_id = json_trimmed_non_empty(meta.get("messageId")).map(str::to_owned);
                    let meta_model = meta.get("model").and_then(Value::as_object);
                    let prov = meta_model
                        .and_then(|m| json_trimmed_non_empty(m.get("provider")))
                        .unwrap_or("agent-loop")
                        .to_owned();
                    let rm = meta_model
                        .and_then(|m| kimi_usable_model(m.get("model")))
                        .or_else(|| state.last_model.clone());
                    (u, msg_id, prov, rm)
                } else if kind == Some("context.append_loop_event")
                    && event.and_then(|e| e.get("type")).and_then(Value::as_str) == Some("step.end")
                {
                    let step_models = std::mem::take(&mut usage_models);
                    let Some(ev_obj) = event else {
                        return;
                    };
                    let Some(u) = ev_obj.get("usage").and_then(Value::as_object) else {
                        return;
                    };
                    let sig = kimi_usage_sig(u);
                    let matched = step_models
                        .get(&sig)
                        .and_then(|q| q.first())
                        .cloned()
                        .flatten();
                    let rm = matched
                        .or_else(|| kimi_usable_model(ev_obj.get("model")))
                        .or_else(|| state.last_model.clone());
                    let msg_id = json_trimmed_non_empty(ev_obj.get("messageId")).map(str::to_owned);
                    let prov = if is_main { "agent-loop" } else { "subagent" }.to_owned();
                    (u, msg_id, prov, rm)
                } else {
                    return;
                };

                let (input, output, cache_read, cache_write) = kimi_usage_counts(usage_obj);
                if input == 0 && output == 0 && cache_read == 0 && cache_write == 0 {
                    return;
                }
                let identity = message_id.unwrap_or_else(|| sha256_hex_24(line));
                let at = parse_flexible_ts(record.get("time").or_else(|| record.get("timestamp")))
                    .unwrap_or(fallback_at);

                rows.push(UsageRowInput {
                    key: format!("kimi:{provider}:{identity}"),
                    source: "log".to_owned(),
                    agent_id: agent_id.to_owned(),
                    session_id: Some(item.session_id.clone()),
                    project: state.project.clone(),
                    model: raw_model
                        .as_deref()
                        .map(normalize_model)
                        .unwrap_or_default(),
                    at,
                    input,
                    output,
                    reasoning: None,
                    cache_read,
                    cache_write,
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
    )?;

    Ok((
        rows,
        FileCursorInput {
            id: item.file.clone(),
            agent_id: agent_id.to_owned(),
            size: summary.meta.size,
            mtime_ns: summary.meta.mtime_ns,
            offset: summary.offset,
            tail: summary.tail,
            state: serde_json::to_string(&state).ok(),
        },
    ))
}

pub(super) fn scan_kimi(
    store: &mut UsageStore,
    agent_id: &str,
    roots: &[String],
    home: &str,
    is_windows: bool,
    now_ms: i64,
) -> Result<(bool, bool), &'static str> {
    let mut found_any = false;
    let mut had_error = false;
    let mut seen_files = HashSet::new();
    let mut candidates = Vec::new();

    for raw_root in roots {
        let root = if basename_platform(raw_root, is_windows) == "sessions" {
            raw_root.clone()
        } else {
            let nested = join_platform(raw_root, "sessions", is_windows);
            if Path::new(&nested).exists() {
                nested
            } else {
                raw_root.clone()
            }
        };
        let workspaces = match fs::read_dir(&root) {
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
        for ws in workspaces.flatten() {
            let Ok(wft) = ws.file_type() else {
                continue;
            };
            if !may_be_dir(&wft) {
                continue;
            }
            let Ok(sessions) = fs::read_dir(ws.path()) else {
                continue;
            };
            for sess in sessions.flatten() {
                let Ok(sft) = sess.file_type() else {
                    continue;
                };
                if !may_be_dir(&sft) {
                    continue;
                }
                let sess_dir = sess.path();
                let sess_name = sess.file_name().to_string_lossy().into_owned();
                let project = read_kimi_session_project(&sess_dir);
                let agents_dir = sess_dir.join("agents");
                let mut found_in_agents = false;
                if let Ok(agents) = fs::read_dir(&agents_dir) {
                    for agent in agents.flatten() {
                        let Ok(aft) = agent.file_type() else {
                            continue;
                        };
                        if !may_be_dir(&aft) {
                            continue;
                        }
                        let wire = agent.path().join("wire.jsonl");
                        let Ok(meta) = fs::metadata(&wire) else {
                            continue;
                        };
                        if !meta.is_file() {
                            continue;
                        }
                        found_in_agents = true;
                        let wire_str = wire.to_string_lossy().into_owned();
                        let key = canonical_location_key(&wire_str, home, is_windows);
                        if seen_files.insert(key) {
                            candidates.push(KimiCandidate {
                                file: wire_str,
                                session_id: sess_name.clone(),
                                agent_name: agent.file_name().to_string_lossy().into_owned(),
                                project: project.clone(),
                                size: meta.len(),
                                mtime_ns: file_mtime_ns(&meta),
                            });
                        }
                    }
                }
                if !found_in_agents {
                    let direct_wire = sess_dir.join("wire.jsonl");
                    if let Ok(meta) = fs::metadata(&direct_wire)
                        && meta.is_file()
                    {
                        let wire_str = direct_wire.to_string_lossy().into_owned();
                        let key = canonical_location_key(&wire_str, home, is_windows);
                        if seen_files.insert(key) {
                            candidates.push(KimiCandidate {
                                file: wire_str,
                                session_id: sess_name,
                                agent_name: "main".to_owned(),
                                project,
                                size: meta.len(),
                                mtime_ns: file_mtime_ns(&meta),
                            });
                        }
                    }
                }
            }
        }
    }

    if !found_any {
        return Ok((false, had_error));
    }

    for item in candidates {
        let stored = store.cursor(&item.file)?;
        let cursor = stored.filter(|c| c.agent_id == agent_id);
        if cursor
            .as_ref()
            .is_some_and(|c| c.unchanged(item.size, item.mtime_ns))
        {
            continue;
        }
        match read_kimi_file(&item, agent_id, cursor.as_ref()) {
            Ok((rows, next_cursor)) => {
                store.write_batch(&rows, Some(&next_cursor), None, now_ms)?;
            }
            Err(_) => {
                had_error = true;
            }
        }
    }

    Ok((true, had_error))
}
