//! Claude Code JSONL/zstd log discovery and incremental decoder for local desktop usage sync.
//! Mirrors `native/host-kernel/src/usage_records/claude.rs` and `usage_stats/discovery.rs`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use memchr::memmem::Finder;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::super::db::{
    FileCursor, FileCursorInput, ModelTotalInput, RunningTotalInput, SessionTotalsInput,
    UsageRowInput, UsageStore,
};
use super::super::locations::canonical_location_key;
use super::super::pricing::normalize_model;
use super::stream::unknown::{Observation, detect};
use super::stream::{
    CursorCheck, DEFAULT_MAX_INFLATED, StreamEvent, file_mtime_ns, json_non_empty_str,
    json_pos_safe_int, parse_iso_ms, parse_json_line, stream_log_lines,
};

const TOTAL_PREFIX: &[u8] = b"{\"type\":\"cost-state\"";
const START_SLACK_MS: i64 = 10 * 60_000;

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
    let val: Value = serde_json::from_str(raw?).ok()?;
    let obj = val.as_object()?;
    let first = obj.get("first")?.as_f64().filter(|v| v.is_finite())? as i64;
    let last = obj.get("last")?.as_f64().filter(|v| v.is_finite())? as i64;
    let project = obj
        .get("project")
        .and_then(Value::as_str)
        .map(str::to_owned);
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

fn parse_model_totals(line: &TotalLine) -> Option<Vec<ModelTotalInput>> {
    let obj = line.model_usage.as_ref()?.as_object()?;
    let mut out = Vec::with_capacity(obj.len());
    for (model, usage) in obj {
        let u = usage.as_object();
        out.push(ModelTotalInput {
            model: normalize_model(model),
            input: json_pos_safe_int(u.and_then(|m| m.get("inputTokens"))) as i64,
            output: json_pos_safe_int(u.and_then(|m| m.get("outputTokens"))) as i64,
            cache_read: json_pos_safe_int(u.and_then(|m| m.get("cacheReadInputTokens"))) as i64,
            cache_write: json_pos_safe_int(u.and_then(|m| m.get("cacheCreationInputTokens")))
                as i64,
            cache_write_1h: json_pos_safe_int(
                u.and_then(|m| m.get("cacheCreationEphemeral1hInputTokens")),
            ) as i64,
        });
    }
    Some(out)
}

struct TotalsReader {
    session_id: String,
    agent_id: String,
    whole: bool,
    totals: Vec<RunningTotalInput>,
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
                total.until = Some(at);
            }
        }
        let next_state = match self.state.take() {
            Some(prev) => LogState {
                first: prev.first,
                last: at,
                project: project.map(str::to_owned).or(prev.project),
                copied: copied || prev.copied,
                counted: prev.counted,
            },
            None => LogState {
                first: at,
                last: at,
                project: project.map(str::to_owned),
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
            .filter(|v| v.is_finite())
            .map(|v| v.trunc() as i64);
        let carried = !state.counted
            && (state.copied
                || start.is_none()
                || state.first.saturating_sub(start.unwrap_or(0)) > START_SLACK_MS);
        self.totals.push(RunningTotalInput {
            seq: seq as i64,
            at: state.last,
            until: None,
            start,
            base: !own || carried,
            models,
        });
        if own {
            state.counted = true;
        }
    }

    fn result(&self) -> Option<SessionTotalsInput> {
        if !self.whole && self.totals.is_empty() && self.next.is_none() {
            return None;
        }
        Some(SessionTotalsInput {
            session_id: self.session_id.clone(),
            agent_id: self.agent_id.clone(),
            project: self.state.as_ref().and_then(|s| s.project.clone()),
            whole: self.whole,
            next: self.next,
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
    cache_write_1h: u64,
    row: UsageRowInput,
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

fn replaces(known: Option<&MessageEntry>, stopped: bool, output: u64, cache_write_1h: u64) -> bool {
    let Some(existing) = known else {
        return true;
    };
    if stopped != existing.stopped {
        return stopped;
    }
    if output != existing.output {
        return output > existing.output;
    }
    cache_write_1h > existing.cache_write_1h
}

fn session_of(file: &str) -> Option<String> {
    if file.contains("/subagents/") || file.contains("\\subagents\\") {
        return None;
    }
    let name = Path::new(file).file_name()?.to_str()?;
    let stem = name
        .strip_suffix(".jsonl.zst")
        .or_else(|| name.strip_suffix(".jsonl"))?;
    (!stem.is_empty()).then(|| stem.to_owned())
}

fn is_jsonl_file(entry: &fs::DirEntry, ft: &fs::FileType) -> bool {
    !ft.is_dir()
        && entry
            .file_name()
            .to_str()
            .is_some_and(|n| n.ends_with(".jsonl") || n.ends_with(".jsonl.zst"))
}

fn may_be_dir(ft: &fs::FileType) -> bool {
    ft.is_dir() || ft.is_symlink()
}

fn collect_project_logs(project: &Path, out: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(project) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let session = entry.path();
        if is_jsonl_file(&entry, &ft) {
            out.push(session.to_string_lossy().into_owned());
            continue;
        }
        if !may_be_dir(&ft) {
            continue;
        }
        let subagents = session.join("subagents");
        let Ok(children) = fs::read_dir(&subagents) else {
            continue;
        };
        for child in children.flatten() {
            let Ok(child_ft) = child.file_type() else {
                continue;
            };
            let child_path = child.path();
            if is_jsonl_file(&child, &child_ft) {
                out.push(child_path.to_string_lossy().into_owned());
            } else if child.file_name().to_str() == Some("workflows")
                && may_be_dir(&child_ft)
                && let Ok(workflows) = fs::read_dir(&child_path)
            {
                for wf in workflows.flatten() {
                    let Ok(wf_ft) = wf.file_type() else {
                        continue;
                    };
                    if !may_be_dir(&wf_ft) {
                        continue;
                    }
                    if let Ok(files) = fs::read_dir(wf.path()) {
                        for file in files.flatten() {
                            let Ok(file_ft) = file.file_type() else {
                                continue;
                            };
                            if is_jsonl_file(&file, &file_ft) {
                                out.push(file.path().to_string_lossy().into_owned());
                            }
                        }
                    }
                }
            }
        }
    }
}

fn read_claude_file(
    path: &str,
    agent_id: &str,
    cursor: Option<&FileCursor>,
) -> std::io::Result<(
    Vec<UsageRowInput>,
    FileCursorInput,
    Option<SessionTotalsInput>,
)> {
    let session_id = session_of(path);
    let check = cursor.and_then(|c| {
        (c.offset > 0)
            .then_some(c.tail)
            .flatten()
            .map(|tail| CursorCheck {
                offset: c.offset,
                tail,
            })
    });
    let finder = Finder::new(b"\"usage\"");
    let mut fallback_at_ms: i64 = 0;
    let mut entries: Vec<MessageEntry> = Vec::new();
    let mut index_by_id: HashMap<String, usize> = HashMap::new();
    let mut totals_reader: Option<TotalsReader> = None;

    let summary = stream_log_lines(
        Path::new(path),
        check,
        DEFAULT_MAX_INFLATED,
        |event| match event {
            StreamEvent::Start { meta, resumed } => {
                fallback_at_ms = meta.fallback_at_ms;
                entries.clear();
                index_by_id.clear();
                totals_reader = session_id.as_ref().map(|sid| {
                    TotalsReader::new(
                        sid.clone(),
                        agent_id.to_owned(),
                        !resumed,
                        cursor.and_then(|c| c.state.as_deref()),
                    )
                });
            }
            StreamEvent::Line { bytes: line, end } => {
                if line.starts_with(TOTAL_PREFIX) {
                    if let Some(reader) = totals_reader.as_mut() {
                        reader.total(line, end);
                    }
                    return;
                }
                if finder.find(line).is_none() {
                    return;
                }
                let Some(parsed) = parse_json_line::<ClaudeLine>(line) else {
                    return;
                };
                if parsed.kind.as_ref().and_then(Value::as_str) != Some("assistant") {
                    return;
                }
                let Some(message) = parsed.message else {
                    return;
                };
                if parsed.is_api_error.as_ref().and_then(Value::as_bool) == Some(true)
                    || message.model.as_ref().and_then(Value::as_str) == Some("<synthetic>")
                {
                    return;
                }
                let Some(Value::String(id)) = message.id else {
                    return;
                };
                let Some(usage) = message.usage else {
                    return;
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
                let cache_write_1h = usage
                    .cache_creation
                    .as_ref()
                    .and_then(Value::as_object)
                    .map(|obj| json_pos_safe_int(obj.get("ephemeral_1h_input_tokens")))
                    .unwrap_or(0);

                let existing_idx = index_by_id.get(&id).copied();
                let existing = existing_idx.map(|i| &entries[i]);
                let generated = existing.is_some_and(|e| e.generated)
                    || has_generated_output(message.content.as_ref());
                let explicit_unknown = existing.is_some_and(|e| e.explicit_unknown)
                    || [
                        message.usage_unknown,
                        usage.usage_unknown,
                        usage.unknown,
                        usage.estimated,
                    ]
                    .iter()
                    .any(|flag| flag.as_ref().and_then(Value::as_bool) == Some(true));
                if !replaces(existing, stopped, output, cache_write_1h) {
                    if let Some(idx) = existing_idx {
                        entries[idx].generated = generated;
                        entries[idx].explicit_unknown = explicit_unknown;
                    }
                    return;
                }

                let input = json_pos_safe_int(usage.input_tokens.as_ref());
                let cache_read = json_pos_safe_int(usage.cache_read_input_tokens.as_ref());
                let cache_write = json_pos_safe_int(usage.cache_creation_input_tokens.as_ref());
                let row_session = origin
                    .or_else(|| json_non_empty_str(parsed.session_id.as_ref()))
                    .map(str::to_owned);
                let model = json_non_empty_str(message.model.as_ref())
                    .map(normalize_model)
                    .unwrap_or_default();

                let row = UsageRowInput {
                    key: format!("claude:{id}"),
                    source: "log".to_owned(),
                    agent_id: agent_id.to_owned(),
                    session_id: row_session,
                    project: project.map(str::to_owned),
                    model,
                    at,
                    input: input as i64,
                    output: output as i64,
                    reasoning: None,
                    cache_read: cache_read as i64,
                    cache_write: cache_write as i64,
                    cache_write_1h: cache_write_1h as i64,
                    turn: 0,
                    model_turn: None,
                    cost: None,
                    copied: origin.is_some(),
                    usage_unknown: false,
                };
                let entry = MessageEntry {
                    stopped,
                    generated,
                    explicit_unknown,
                    terminal_output,
                    output,
                    cache_write_1h,
                    row,
                };
                if let Some(idx) = existing_idx {
                    entries[idx] = entry;
                } else {
                    let idx = entries.len();
                    entries.push(entry);
                    index_by_id.insert(id, idx);
                }
            }
            StreamEvent::IncompleteTail(_) => {}
        },
    )?;

    let is_unknown = |entry: &MessageEntry| {
        entry.explicit_unknown || (entry.output == 0 && (entry.generated || entry.terminal_output))
    };
    entries.retain(|entry| {
        let row = &entry.row;
        is_unknown(entry)
            || row.input != 0
            || row.output != 0
            || row.cache_read != 0
            || row.cache_write != 0
    });
    let flags = detect(&entries, |entry| Observation {
        model: &entry.row.model,
        at: entry.row.at,
        input: entry.row.input,
        cache_read: entry.row.cache_read,
        cache_write: entry.row.cache_write,
        unknown: is_unknown(entry),
    });
    let mut rows = Vec::with_capacity(entries.len());
    for (mut entry, flag) in entries.into_iter().zip(flags) {
        entry.row.usage_unknown = flag;
        rows.push(entry.row);
    }

    let next_cursor = FileCursorInput {
        id: path.to_owned(),
        agent_id: agent_id.to_owned(),
        size: summary.meta.size,
        mtime_ns: summary.meta.mtime_ns,
        offset: summary.offset,
        tail: summary.tail,
        state: totals_reader.as_ref().and_then(TotalsReader::stored),
    };
    let totals = totals_reader.as_ref().and_then(TotalsReader::result);
    Ok((rows, next_cursor, totals))
}

/// Scans all discovered Claude Code logs under `roots`, committing new/updated rows and cursors.
/// Returns `(found_any, had_error)`.
pub(super) fn scan_claude(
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
        let mut raw = Vec::new();
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if may_be_dir(&ft) {
                collect_project_logs(&entry.path(), &mut raw);
            }
        }
        for file in raw {
            let key = canonical_location_key(&file, home, is_windows);
            if !seen.insert(key) {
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
        match read_claude_file(&file, agent_id, cursor.as_ref()) {
            Ok((rows, next_cursor, totals)) => {
                store.write_batch(&rows, Some(&next_cursor), totals.as_ref(), now_ms)?;
            }
            Err(_) => {
                had_error = true;
            }
        }
    }

    Ok((true, had_error))
}
