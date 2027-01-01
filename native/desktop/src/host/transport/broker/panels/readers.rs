//! Pure-Rust bounded on-disk readers for per-request model logs and overviews,
//! matching `src/agent-host/model-requests/{pages,claude,claude-transcript,codex,codex-rollout,pi,omp,cline,antigravity}.ts`.

use super::redact::preview_200;
use super::session::{
    SessionMeta, env_nonempty, is_safe_token, is_symlink_or_reparse, is_uuid, json_safe_nonneg_u64,
    path_if_safe_file, process_home, timestamp_ms,
};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub(super) const REQUESTS_PAGE: usize = 50;

const CHUNK: u64 = 1 << 18; // 256 KiB
const TURN_LIMIT: u64 = 8 << 20; // 8 MiB
const MAX_RECORD_FILE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_CLINE_JSON_BYTES: u64 = 64 * 1024 * 1024;
const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;
const MAX_DIR_SCAN_ENTRIES: usize = 2_048;
const CLAUDE_FOLDER_LIMIT: usize = 200;
const DAY_MS: i64 = 86_400_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct RequestTokens {
    pub(super) input: Option<u64>,
    pub(super) cache_read: Option<u64>,
    pub(super) cache_write: Option<u64>,
    pub(super) output: Option<u64>,
    pub(super) reasoning: Option<u64>,
}

impl RequestTokens {
    fn is_empty(&self) -> bool {
        self.input.is_none()
            && self.cache_read.is_none()
            && self.cache_write.is_none()
            && self.output.is_none()
            && self.reasoning.is_none()
    }

    fn add(&mut self, other: Self) {
        self.input = sum_opt_u64(self.input, other.input);
        self.cache_read = sum_opt_u64(self.cache_read, other.cache_read);
        self.cache_write = sum_opt_u64(self.cache_write, other.cache_write);
        self.output = sum_opt_u64(self.output, other.output);
        self.reasoning = sum_opt_u64(self.reasoning, other.reasoning);
    }

    pub(super) fn input_total(&self) -> Option<u64> {
        if self.input.is_none() && self.cache_read.is_none() && self.cache_write.is_none() {
            return None;
        }
        Some(
            self.input
                .unwrap_or(0)
                .saturating_add(self.cache_read.unwrap_or(0))
                .saturating_add(self.cache_write.unwrap_or(0)),
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RequestAction {
    pub(super) kind: &'static str,
    pub(super) label: String,
    pub(super) count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RequestPart {
    pub(super) kind: &'static str,
    pub(super) count: u64,
    pub(super) error: bool,
}

#[derive(Clone, Debug)]
pub(super) struct ModelRequest {
    pub(super) id: String,
    pub(super) turn_id: String,
    pub(super) sent_at: Option<i64>,
    pub(super) ended_at: Option<i64>,
    pub(super) model: Option<String>,
    pub(super) tokens: RequestTokens,
    pub(super) actions: Vec<RequestAction>,
    pub(super) sent: Vec<RequestPart>,
    pub(super) received: Vec<RequestPart>,
    pub(super) status: &'static str,
    pub(super) records: u64,
    pub(super) dropped: u64,
}

#[derive(Clone, Debug)]
pub(super) struct RequestTurn {
    pub(super) id: String,
    pub(super) index: Option<u64>,
    pub(super) prompt: String,
    pub(super) started_at: Option<i64>,
    pub(super) requests: Vec<ModelRequest>,
}

#[derive(Clone, Debug)]
pub(super) struct ModelRequestsPage {
    pub(super) source: &'static str,
    pub(super) turns: Vec<RequestTurn>,
    pub(super) before: Option<String>,
    pub(super) whole: bool,
    pub(super) latest: bool,
}

#[derive(Clone, Debug)]
pub(super) struct ModelRequestsOverview {
    pub(super) source: &'static str,
    pub(super) requests: Option<u64>,
    pub(super) cost_usd: Option<f64>,
    pub(super) tokens: Option<RequestTokens>,
    pub(super) turns: Option<HashMap<String, u64>>,
}

#[derive(Clone, Debug)]
pub(super) struct ContextDiskCategory {
    pub(super) name: &'static str,
    pub(super) tokens: u64,
}

#[derive(Clone, Debug)]
pub(super) struct ContextDiskSnapshot {
    pub(super) used: u64,
    pub(super) categories: Vec<ContextDiskCategory>,
}

pub(super) fn read_page(
    meta: &SessionMeta,
    before: Option<&str>,
) -> Result<Option<ModelRequestsPage>, &'static str> {
    if meta.acp_session_id.is_empty() {
        return Ok(None);
    }
    match meta.harness.as_str() {
        "claude-code" => read_claude_page(meta, before),
        "codex" => read_codex_page(meta, before),
        "pi" => read_pi_page(meta, before, "pi"),
        "omp" => read_pi_page(meta, before, "omp"),
        "cline" => read_cline_page(meta, before),
        "antigravity" => read_agy_page(meta, before),
        _ => Ok(None),
    }
}

pub(super) fn read_overview(
    meta: &SessionMeta,
) -> Result<Option<ModelRequestsOverview>, &'static str> {
    if meta.acp_session_id.is_empty() {
        return Ok(None);
    }
    match meta.harness.as_str() {
        "claude-code" => read_claude_overview(meta),
        "codex" => read_codex_overview(meta),
        "pi" => read_pi_overview(meta, "pi"),
        "omp" => read_pi_overview(meta, "omp"),
        "cline" => read_cline_overview(meta),
        "antigravity" => read_agy_overview(meta),
        _ => Ok(None),
    }
}

/// Computes an estimated context category snapshot from on-disk transcript shapes
/// and latest reported usage when available. Never exposes raw prompt text.
pub(super) fn read_context_disk_snapshot(meta: &SessionMeta) -> Option<ContextDiskSnapshot> {
    if meta.acp_session_id.is_empty() {
        return None;
    }
    match meta.harness.as_str() {
        "claude-code" => read_claude_context_snapshot(meta),
        "codex" => read_codex_context_snapshot(meta),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Shared backward page reader and helpers
// ---------------------------------------------------------------------------

struct RawLine {
    start: u64,
    bytes: Vec<u8>,
}

struct TranscriptLine {
    start: u64,
    record: Map<String, Value>,
}

trait PageRules {
    fn add(&mut self, line: &[u8]);
    fn enough(&self) -> bool;
    fn turn_start(&self, line: &[u8]) -> bool;
    fn request_end(&self, line: &[u8]) -> bool;
}

fn open_safe_regular_file(path: &Path, max_bytes: u64) -> Result<(File, u64), &'static str> {
    let meta = fs::symlink_metadata(path).map_err(|_| "not_found")?;
    if is_symlink_or_reparse(&meta) || !meta.is_file() {
        return Err("invalid_path");
    }
    let size = meta.len();
    if size > max_bytes {
        return Err("request_failed");
    }
    let file = File::open(path).map_err(|_| "request_failed")?;
    Ok((file, size))
}

fn parse_byte_cursor(before: Option<&str>, size: u64) -> Result<u64, &'static str> {
    match before {
        None => Ok(size),
        Some(raw) => {
            if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
                return Err("invalid_request");
            }
            let pos = raw.parse::<u64>().map_err(|_| "invalid_request")?;
            Ok(pos.min(size))
        }
    }
}

fn read_page_from(
    path: &Path,
    before: Option<&str>,
    rules: &mut dyn PageRules,
) -> Result<(Vec<TranscriptLine>, u64), &'static str> {
    let (mut file, size) = open_safe_regular_file(path, MAX_RECORD_FILE_BYTES)?;
    let end = parse_byte_cursor(before, size)?;
    if end == 0 {
        return Ok((Vec::new(), 0));
    }

    let mut lines: Vec<RawLine> = Vec::new();
    let mut rest: Vec<u8> = Vec::new();
    let mut at = end;
    let mut enough_at: Option<u64> = None;
    let mut cut: Option<u64> = None;
    let mut from_offset = 0u64;
    let mut finished = false;

    while at > 0 && !finished {
        let start = at.saturating_sub(CHUNK);
        let len = (at - start) as usize;
        let mut chunk = vec![0u8; len];
        file.seek(SeekFrom::Start(start))
            .map_err(|_| "request_failed")?;
        file.read_exact(&mut chunk).map_err(|_| "request_failed")?;

        let mut data = chunk;
        data.extend_from_slice(&rest);
        let mut stop = data.len();

        while stop > 0 {
            let newline = data[..stop].iter().rposition(|&b| b == b'\n');
            if newline.is_none() && start > 0 {
                break;
            }
            let slice_start = newline.map_or(0, |idx| idx + 1);
            let mut slice = &data[slice_start..stop];
            while matches!(slice.last(), Some(b'\r')) {
                slice = &slice[..slice.len() - 1];
            }
            let begin = start + slice_start as u64;
            if !slice.is_empty() && slice.len() <= MAX_LINE_BYTES {
                if let Some(ea) = enough_at {
                    if rules.turn_start(slice) {
                        lines.push(RawLine {
                            start: begin,
                            bytes: slice.to_vec(),
                        });
                        from_offset = begin;
                        finished = true;
                        break;
                    }
                    if rules.request_end(slice) {
                        cut = Some(begin + (stop - slice_start) as u64 + 1);
                    }
                    if ea.saturating_sub(begin) > TURN_LIMIT
                        && let Some(c) = cut
                    {
                        from_offset = c;
                        finished = true;
                        break;
                    }
                }
                lines.push(RawLine {
                    start: begin,
                    bytes: slice.to_vec(),
                });
                rules.add(slice);
                if enough_at.is_none() && rules.enough() {
                    enough_at = Some(begin);
                }
            }
            match newline {
                Some(idx) => stop = idx,
                None => {
                    stop = 0;
                    break;
                }
            }
        }
        if !finished {
            rest = data[..stop].to_vec();
            if rest.len() > MAX_LINE_BYTES {
                rest.clear();
            }
            at = start;
        }
    }

    lines.retain(|l| l.start >= from_offset);
    lines.reverse();

    let mut parsed = Vec::with_capacity(lines.len());
    for raw in lines {
        if let Ok(Value::Object(record)) = serde_json::from_slice::<Value>(&raw.bytes) {
            parsed.push(TranscriptLine {
                start: raw.start,
                record,
            });
        }
    }
    Ok((parsed, from_offset))
}

fn for_each_line_bounded(path: &Path, mut visit: impl FnMut(&str)) -> Result<(), &'static str> {
    let (file, _) = open_safe_regular_file(path, MAX_RECORD_FILE_BYTES)?;
    let mut reader = BufReader::new(file.take(MAX_RECORD_FILE_BYTES));
    let mut buf = Vec::with_capacity(4096);
    loop {
        buf.clear();
        let n = reader
            .read_until(b'\n', &mut buf)
            .map_err(|_| "request_failed")?;
        if n == 0 {
            break;
        }
        if buf.len() > MAX_LINE_BYTES {
            continue;
        }
        while matches!(buf.last(), Some(b'\n' | b'\r')) {
            buf.pop();
        }
        if buf.is_empty() {
            continue;
        }
        if let Ok(text) = std::str::from_utf8(&buf) {
            visit(text);
        }
    }
    Ok(())
}

fn sum_opt_u64(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (None, None) => None,
        (x, y) => Some(x.unwrap_or(0).saturating_add(y.unwrap_or(0))),
    }
}

fn u64_field(obj: &Map<String, Value>, key: &str) -> Option<u64> {
    obj.get(key).and_then(json_safe_nonneg_u64)
}

fn str_field<'a>(obj: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    obj.get(key).and_then(Value::as_str)
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn split_mcp_tool(name: &str) -> Option<(&str, &str)> {
    let rest = name.strip_prefix("mcp__")?;
    let sep = rest.find("__")?;
    if sep == 0 || sep + 2 >= rest.len() {
        return None;
    }
    Some((&rest[..sep], &rest[sep + 2..]))
}

struct SeenAction {
    kind: &'static str,
    label: String,
    tool: Option<String>,
}

fn summarize_actions(received: &[SeenAction]) -> Vec<RequestAction> {
    let mut out: Vec<(RequestAction, Option<String>)> = Vec::new();
    let mut by_key: HashMap<String, usize> = HashMap::new();
    for item in received {
        let key = item.tool.clone().unwrap_or_else(|| item.kind.to_owned());
        if let Some(&idx) = by_key.get(&key) {
            out[idx].0.count = out[idx].0.count.saturating_add(1);
            if let Some(tool) = &item.tool {
                out[idx].0.label = tool.clone();
            }
            continue;
        }
        let idx = out.len();
        by_key.insert(key, idx);
        out.push((
            RequestAction {
                kind: item.kind,
                label: item.label.clone(),
                count: 1,
            },
            item.tool.clone(),
        ));
    }
    let rank = |k: &str| match k {
        "thinking" => 0u8,
        "reply" => 2u8,
        _ => 1u8,
    };
    out.sort_by_key(|(a, _)| rank(a.kind));
    out.into_iter().map(|(a, _)| a).collect()
}

fn strip_xml_tag_block(text: &str, open_tag: &str, close_tag: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(open_tag) {
        out.push_str(&rest[..start]);
        let after = &rest[start + open_tag.len()..];
        if let Some(end) = after.find(close_tag) {
            out.push(' ');
            rest = &after[end + close_tag.len()..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn strip_html_tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_tag = false;
    for ch in text.chars() {
        match ch {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

fn without_kettu_tags(text: &str) -> String {
    let mut s = text.to_owned();
    for tag in [
        "kettu-bot-context",
        "kettu-context",
        "kettu-skill",
        "kettu-reminder",
        "kettu-memory",
        "kettu-inter-session",
    ] {
        let open = format!("<{tag}");
        let close = format!("</{tag}>");
        s = strip_xml_tag_block(&s, &open, &close);
    }
    s
}

// ---------------------------------------------------------------------------
// Claude Code reader
// ---------------------------------------------------------------------------

fn java_hash_base36(value: &str) -> String {
    let mut hash: i32 = 0;
    for unit in value.encode_utf16() {
        hash = hash
            .wrapping_shl(5)
            .wrapping_sub(hash)
            .wrapping_add(unit as i32);
    }
    let mut n: u64 = (hash as i64).unsigned_abs();
    if n == 0 {
        return "0".to_owned();
    }
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut chars = Vec::new();
    while n > 0 {
        chars.push(DIGITS[(n % 36) as usize] as char);
        n /= 36;
    }
    chars.into_iter().rev().collect()
}

fn claude_project_folder(cwd: &str) -> String {
    let encoded: String = cwd
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    if encoded.len() <= CLAUDE_FOLDER_LIMIT {
        encoded
    } else {
        format!(
            "{}-{}",
            &encoded[..CLAUDE_FOLDER_LIMIT],
            java_hash_base36(cwd)
        )
    }
}

fn find_claude_transcript_in(projects_root: &Path, cwd: &str, session_id: &str) -> Option<PathBuf> {
    if !is_safe_token(session_id) || !projects_root.is_dir() {
        return None;
    }
    let mut folders = Vec::with_capacity(2);
    if !cwd.is_empty() {
        folders.push(claude_project_folder(cwd));
        if let Ok(canon) = fs::canonicalize(cwd)
            && let Some(canon_str) = canon.to_str()
        {
            let f = claude_project_folder(canon_str);
            if !folders.contains(&f) {
                folders.push(f);
            }
        }
    }
    let filename = format!("{session_id}.jsonl");
    for folder in folders {
        if let Some(p) = path_if_safe_file(projects_root.join(&folder).join(&filename)) {
            return Some(p);
        }
    }
    let entries = fs::read_dir(projects_root).ok()?;
    for entry in entries.flatten().take(MAX_DIR_SCAN_ENTRIES) {
        if let Some(p) = path_if_safe_file(entry.path().join(&filename)) {
            return Some(p);
        }
    }
    None
}

fn locate_claude_file(meta: &SessionMeta) -> Option<PathBuf> {
    let root = if let Some(dir) = meta.config_dir.as_deref() {
        PathBuf::from(dir).join("projects")
    } else if let Some(dir) = env_nonempty("CLAUDE_CONFIG_DIR") {
        PathBuf::from(dir).join("projects")
    } else if let Some(home) = process_home() {
        PathBuf::from(home).join(".claude").join("projects")
    } else {
        return None;
    };
    if let Some(parent_id) = meta.parent_acp_session_id.as_deref() {
        if !is_safe_token(&meta.acp_session_id) {
            return None;
        }
        let parent_file = find_claude_transcript_in(&root, &meta.cwd, parent_id)?;
        let parent_dir = parent_file.with_extension("");
        let sub = parent_dir
            .join("subagents")
            .join(format!("agent-{}.jsonl", meta.acp_session_id));
        path_if_safe_file(sub)
    } else {
        find_claude_transcript_in(&root, &meta.cwd, &meta.acp_session_id)
    }
}

fn claude_text_of(content: Option<&Value>) -> String {
    let Some(content) = content else {
        return String::new();
    };
    if let Some(s) = content.as_str() {
        return s.to_owned();
    }
    let Some(arr) = content.as_array() else {
        return String::new();
    };
    let mut parts = Vec::new();
    for block in arr {
        let Some(b) = block.as_object() else {
            continue;
        };
        if let Some(t) = str_field(b, "text") {
            if !t.is_empty() {
                parts.push(t);
            }
        } else if str_field(b, "type") == Some("image") {
            parts.push("[image]");
        }
    }
    parts.join(" ")
}

fn is_claude_prompt(rec: &Map<String, Value>) -> bool {
    if str_field(rec, "type") != Some("user")
        || rec.get("isMeta") == Some(&Value::Bool(true))
        || rec.get("isCompactSummary") == Some(&Value::Bool(true))
        || rec.contains_key("toolUseResult")
    {
        return false;
    }
    let Some(content) = rec.get("message").and_then(|m| m.get("content")) else {
        return false;
    };
    if content.is_string() {
        return true;
    }
    content.as_array().is_some_and(|blocks| {
        !blocks.is_empty()
            && blocks
                .iter()
                .all(|b| b.get("type").and_then(Value::as_str) != Some("tool_result"))
    })
}

fn claude_prompt_preview(text: &str) -> String {
    if let Some(s) = text.find("<summary>")
        && let Some(e) = text[s + "<summary>".len()..].find("</summary>")
    {
        let inner = &text[s + "<summary>".len()..s + "<summary>".len() + e];
        return preview_200(&strip_html_tags(inner));
    }
    preview_200(&strip_html_tags(text))
}

fn claude_tokens(usage: &Map<String, Value>) -> RequestTokens {
    let details = usage
        .get("output_tokens_details")
        .and_then(Value::as_object);
    RequestTokens {
        input: u64_field(usage, "input_tokens"),
        cache_read: u64_field(usage, "cache_read_input_tokens"),
        cache_write: u64_field(usage, "cache_creation_input_tokens"),
        output: u64_field(usage, "output_tokens"),
        reasoning: details.and_then(|d| u64_field(d, "thinking_tokens")),
    }
}

fn claude_tool_action(name: &str) -> (&'static str, String) {
    match name {
        "Read" => ("read", name.to_owned()),
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => ("edit", name.to_owned()),
        "Bash" => ("run", name.to_owned()),
        "Grep" | "Glob" => ("search", name.to_owned()),
        "WebFetch" | "WebSearch" => ("web", name.to_owned()),
        "Agent" | "Task" => ("agent", name.to_owned()),
        _ => {
            let label = split_mcp_tool(name).map(|(_, tool)| tool).unwrap_or(name);
            ("tool", label.to_owned())
        }
    }
}

fn claude_sent_parts(rec: &Map<String, Value>) -> Vec<RequestPart> {
    if str_field(rec, "type") == Some("attachment") {
        return vec![RequestPart {
            kind: "attachment",
            count: 1,
            error: false,
        }];
    }
    if str_field(rec, "type") != Some("user") {
        return Vec::new();
    }
    if is_claude_prompt(rec) {
        return vec![RequestPart {
            kind: "prompt",
            count: 1,
            error: false,
        }];
    }
    let Some(content) = rec.get("message").and_then(|m| m.get("content")) else {
        return Vec::new();
    };
    if content.is_string() {
        return vec![RequestPart {
            kind: "other",
            count: 1,
            error: false,
        }];
    }
    let mut parts = Vec::new();
    if let Some(arr) = content.as_array() {
        for block in arr {
            let Some(b) = block.as_object() else {
                continue;
            };
            if str_field(b, "type") == Some("tool_result") {
                parts.push(RequestPart {
                    kind: "tool-result",
                    count: 1,
                    error: b.get("is_error") == Some(&Value::Bool(true)),
                });
            } else {
                parts.push(RequestPart {
                    kind: "other",
                    count: 1,
                    error: false,
                });
            }
        }
    }
    parts
}

struct ClaudeRules {
    requests: usize,
    responses: usize,
}

impl PageRules for ClaudeRules {
    fn add(&mut self, line: &[u8]) {
        if line.starts_with(br#"{"type":"api-request",""#) {
            self.requests += 1;
        } else if contains_bytes(line, br#""type":"assistant""#)
            && contains_bytes(line, br#""stop_reason":""#)
        {
            self.responses += 1;
        }
    }

    fn enough(&self) -> bool {
        self.requests >= REQUESTS_PAGE
            || (self.requests == 0 && self.responses >= REQUESTS_PAGE * 2)
    }

    fn turn_start(&self, line: &[u8]) -> bool {
        if !contains_bytes(line, br#""type":"user""#) || contains_bytes(line, br#""toolUseResult""#)
        {
            return false;
        }
        serde_json::from_slice::<Value>(line)
            .ok()
            .and_then(|v| v.as_object().map(is_claude_prompt))
            .unwrap_or(false)
    }

    fn request_end(&self, line: &[u8]) -> bool {
        contains_bytes(line, br#""type":"assistant""#)
    }
}

fn parse_claude_lines(lines: &[TranscriptLine]) -> Vec<RequestTurn> {
    struct Building {
        turn_idx: usize,
        req_idx: usize,
        received_actions: Vec<SeenAction>,
    }

    let mut turns: Vec<RequestTurn> = Vec::new();
    let mut turn_by_id: HashMap<String, usize> = HashMap::new();
    let mut cur_turn: Option<usize> = None;
    let mut pending_sent: Vec<(Vec<RequestPart>, u64)> = Vec::new();
    let mut building: HashMap<String, Building> = HashMap::new();
    let mut by_message: HashMap<String, String> = HashMap::new();
    let mut last_req_id: Option<String> = None;

    let ensure_turn = |id: String,
                       turns: &mut Vec<RequestTurn>,
                       turn_by_id: &mut HashMap<String, usize>|
     -> usize {
        if let Some(&idx) = turn_by_id.get(&id) {
            return idx;
        }
        let idx = turns.len();
        turn_by_id.insert(id.clone(), idx);
        turns.push(RequestTurn {
            id,
            index: None,
            prompt: String::new(),
            started_at: None,
            requests: Vec::new(),
        });
        idx
    };

    let open_request = |req_id: String,
                        sent_at: Option<i64>,
                        cur_turn: &mut Option<usize>,
                        turns: &mut Vec<RequestTurn>,
                        turn_by_id: &mut HashMap<String, usize>,
                        pending_sent: &mut Vec<(Vec<RequestPart>, u64)>,
                        building: &mut HashMap<String, Building>,
                        last_req_id: &mut Option<String>| {
        let t_idx =
            cur_turn.unwrap_or_else(|| ensure_turn(format!("before:{req_id}"), turns, turn_by_id));
        *cur_turn = Some(t_idx);
        let turn_id = turns[t_idx].id.clone();
        let mut sent = Vec::new();
        let mut records = 0u64;
        for (parts, count) in pending_sent.drain(..) {
            sent.extend(parts);
            records = records.saturating_add(count);
        }
        let req_idx = turns[t_idx].requests.len();
        turns[t_idx].requests.push(ModelRequest {
            id: req_id.clone(),
            turn_id,
            sent_at,
            ended_at: None,
            model: None,
            tokens: RequestTokens::default(),
            actions: Vec::new(),
            sent,
            received: Vec::new(),
            status: "running",
            records,
            dropped: 0,
        });
        building.insert(
            req_id.clone(),
            Building {
                turn_idx: t_idx,
                req_idx,
                received_actions: Vec::new(),
            },
        );
        *last_req_id = Some(req_id);
    };

    for line in lines {
        let r = &line.record;
        match str_field(r, "type") {
            Some("user") | Some("attachment") => {
                if str_field(r, "type") == Some("user") {
                    if is_claude_prompt(r) {
                        let id = str_field(r, "promptId")
                            .or_else(|| str_field(r, "uuid"))
                            .map(str::to_owned)
                            .unwrap_or_else(|| format!("prompt:{}", line.start));
                        let idx = ensure_turn(id, &mut turns, &mut turn_by_id);
                        cur_turn = Some(idx);
                        turns[idx].index = r
                            .get("turnPosition")
                            .and_then(|tp| tp.get("turnIndex"))
                            .and_then(json_safe_nonneg_u64);
                        let content = r.get("message").and_then(|m| m.get("content"));
                        turns[idx].prompt = claude_prompt_preview(&claude_text_of(content));
                        turns[idx].started_at = timestamp_ms(r.get("timestamp"));
                    } else if cur_turn.is_none()
                        && let Some(pid) = str_field(r, "promptId")
                    {
                        cur_turn = Some(ensure_turn(pid.to_owned(), &mut turns, &mut turn_by_id));
                    }
                }
                pending_sent.push((claude_sent_parts(r), 1));
            }
            Some("api-request") => {
                let Some(id) = str_field(r, "id") else {
                    continue;
                };
                open_request(
                    id.to_owned(),
                    timestamp_ms(r.get("timestamp")),
                    &mut cur_turn,
                    &mut turns,
                    &mut turn_by_id,
                    &mut pending_sent,
                    &mut building,
                    &mut last_req_id,
                );
                if let Some(b) = building.get(id) {
                    let req = &mut turns[b.turn_idx].requests[b.req_idx];
                    req.records = req.records.saturating_add(1);
                    req.model = r
                        .get("params")
                        .and_then(|p| p.get("model"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                }
            }
            Some("assistant") => {
                let Some(message) = r.get("message").and_then(Value::as_object) else {
                    continue;
                };
                let ref_id = str_field(r, "requestRef");
                let msg_id = str_field(message, "id")
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("line:{}", line.start));
                let model = str_field(message, "model");

                let req_key = if let Some(rf) = ref_id.filter(|k| building.contains_key(*k)) {
                    rf.to_owned()
                } else if ref_id.is_none()
                    && model == Some("<synthetic>")
                    && let Some(last) = &last_req_id
                {
                    last.clone()
                } else if let Some(existing) = by_message.get(&msg_id) {
                    existing.clone()
                } else {
                    open_request(
                        msg_id.clone(),
                        None,
                        &mut cur_turn,
                        &mut turns,
                        &mut turn_by_id,
                        &mut pending_sent,
                        &mut building,
                        &mut last_req_id,
                    );
                    msg_id.clone()
                };
                by_message.insert(msg_id, req_key.clone());

                if let Some(b) = building.get_mut(&req_key) {
                    let req = &mut turns[b.turn_idx].requests[b.req_idx];
                    req.records = req.records.saturating_add(1);
                    if model == Some("<synthetic>") {
                        req.status = "failed";
                    } else {
                        if let Some(m) = model {
                            req.model = Some(m.to_owned());
                        }
                        req.status = "done";
                    }
                    if model != Some("<synthetic>")
                        && let Some(usage) = message.get("usage").and_then(Value::as_object)
                    {
                        req.tokens = claude_tokens(usage);
                    }
                    if let Some(ts) = timestamp_ms(r.get("timestamp")) {
                        req.ended_at = Some(ts);
                    }
                    if let Some(blocks) = message.get("content").and_then(Value::as_array) {
                        for block in blocks {
                            let Some(c) = block.as_object() else {
                                continue;
                            };
                            match str_field(c, "type") {
                                Some("thinking" | "redacted_thinking") => {
                                    req.received.push(RequestPart {
                                        kind: "thinking",
                                        count: 1,
                                        error: false,
                                    });
                                    b.received_actions.push(SeenAction {
                                        kind: "thinking",
                                        label: "Thinking".to_owned(),
                                        tool: None,
                                    });
                                }
                                Some("text") if model != Some("<synthetic>") => {
                                    req.received.push(RequestPart {
                                        kind: "text",
                                        count: 1,
                                        error: false,
                                    });
                                    b.received_actions.push(SeenAction {
                                        kind: "reply",
                                        label: "Reply".to_owned(),
                                        tool: None,
                                    });
                                }
                                Some("tool_use" | "server_tool_use") => {
                                    let name = str_field(c, "name").unwrap_or("tool");
                                    let (kind, label) = claude_tool_action(name);
                                    req.received.push(RequestPart {
                                        kind: "tool-call",
                                        count: 1,
                                        error: false,
                                    });
                                    b.received_actions.push(SeenAction {
                                        kind,
                                        label,
                                        tool: Some(name.to_owned()),
                                    });
                                }
                                _ => {}
                            }
                        }
                    }
                    req.actions = summarize_actions(&b.received_actions);
                    last_req_id = Some(req_key);
                }
            }
            Some("system") if str_field(r, "subtype") == Some("api_error") => {
                if let Some(last) = &last_req_id
                    && let Some(b) = building.get(last)
                {
                    let req = &mut turns[b.turn_idx].requests[b.req_idx];
                    req.records = req.records.saturating_add(1);
                    if req.status != "done" {
                        req.status = "failed";
                    }
                }
            }
            _ => {}
        }
    }

    turns
}

fn read_claude_page(
    meta: &SessionMeta,
    before: Option<&str>,
) -> Result<Option<ModelRequestsPage>, &'static str> {
    let Some(file) = locate_claude_file(meta) else {
        return Ok(None);
    };
    let mut rules = ClaudeRules {
        requests: 0,
        responses: 0,
    };
    let (lines, from) = read_page_from(&file, before, &mut rules)?;
    let turns = parse_claude_lines(&lines);
    Ok(Some(ModelRequestsPage {
        source: "claude",
        turns,
        before: (from > 0).then(|| from.to_string()),
        whole: false,
        latest: false,
    }))
}

fn read_claude_overview(meta: &SessionMeta) -> Result<Option<ModelRequestsOverview>, &'static str> {
    let Some(file) = locate_claude_file(meta) else {
        return Ok(None);
    };
    let sidechain = meta.parent_acp_session_id.is_some();
    let mut requests = 0u64;
    let mut responses = 0u64;
    let mut cost_usd: Option<f64> = None;
    let mut counted: HashSet<String> = HashSet::new();
    let mut tokens: Option<RequestTokens> = None;

    for_each_line_bounded(&file, |line| {
        if line.starts_with("{\"type\":\"api-request\",\"") {
            requests += 1;
        } else if line.starts_with("{\"type\":\"cost-state\"") {
            if let Ok(Value::Object(rec)) = serde_json::from_str::<Value>(line)
                && str_field(&rec, "type") == Some("cost-state")
                && let Some(c) = rec.get("totalCostUSD").and_then(Value::as_f64)
                && c.is_finite()
                && c >= 0.0
            {
                cost_usd = Some(c);
            }
        } else if line.contains("\"type\":\"assistant\"") {
            if line.contains("\"stop_reason\":\"") {
                responses += 1;
            }
            if !line.contains("\"usage\"") {
                return;
            }
            let Ok(Value::Object(rec)) = serde_json::from_str::<Value>(line) else {
                return;
            };
            if rec.get("isSidechain") == Some(&Value::Bool(true)) && !sidechain {
                return;
            }
            let Some(msg) = rec.get("message").and_then(Value::as_object) else {
                return;
            };
            if str_field(msg, "model") == Some("<synthetic>") {
                return;
            }
            let Some(id) = str_field(msg, "id") else {
                return;
            };
            if !counted.insert(id.to_owned()) {
                return;
            }
            if let Some(usage) = msg.get("usage").and_then(Value::as_object) {
                let t = claude_tokens(usage);
                if !t.is_empty() {
                    match &mut tokens {
                        Some(acc) => acc.add(t),
                        None => tokens = Some(t),
                    }
                }
            }
        }
    })?;

    let req_count = if requests > 0 {
        Some(requests)
    } else if responses > 0 {
        Some(responses)
    } else {
        None
    };

    Ok(Some(ModelRequestsOverview {
        source: "claude",
        requests: req_count,
        cost_usd,
        tokens,
        turns: None,
    }))
}

fn read_claude_context_snapshot(meta: &SessionMeta) -> Option<ContextDiskSnapshot> {
    let file = locate_claude_file(meta)?;
    let mut system_bytes = 0usize;
    let mut sys_tool_bytes = 0usize;
    let mut mcp_tool_bytes = 0usize;
    let mut last_input: Option<u64> = None;

    for_each_line_bounded(&file, |line| {
        if line.starts_with("{\"type\":\"api-request-shape\"") {
            if let Ok(Value::Object(rec)) = serde_json::from_str::<Value>(line)
                && let Some(shape) = rec.get("shape").and_then(Value::as_object)
            {
                system_bytes = shape
                    .get("system")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|b| b.get("text").and_then(Value::as_str))
                            .map(str::len)
                            .sum()
                    })
                    .unwrap_or(0);
                let mut sys_t = 0usize;
                let mut mcp_t = 0usize;
                if let Some(tools) = shape.get("tools").and_then(Value::as_array) {
                    for tool in tools {
                        let est = serde_json::to_string(tool).map_or(0, |s| s.len());
                        let name = tool.get("name").and_then(Value::as_str).unwrap_or("");
                        if split_mcp_tool(name).is_some() {
                            mcp_t = mcp_t.saturating_add(est);
                        } else {
                            sys_t = sys_t.saturating_add(est);
                        }
                    }
                }
                sys_tool_bytes = sys_t;
                mcp_tool_bytes = mcp_t;
            }
        } else if line.contains("\"type\":\"assistant\"") && line.contains("\"usage\"") {
            if let Ok(Value::Object(rec)) = serde_json::from_str::<Value>(line)
                && let Some(msg) = rec.get("message").and_then(Value::as_object)
                && str_field(msg, "model") != Some("<synthetic>")
                && let Some(usage) = msg.get("usage").and_then(Value::as_object)
            {
                let t = claude_tokens(usage);
                if let Some(total) = t.input_total()
                    && total > 0
                {
                    last_input = Some(total);
                }
            }
        }
    })
    .ok()?;

    let used = last_input?;
    let sys_prompt = (system_bytes.div_ceil(4) as u64).min(used);
    let rem1 = used.saturating_sub(sys_prompt);
    let sys_tools = (sys_tool_bytes.div_ceil(4) as u64).min(rem1);
    let rem2 = rem1.saturating_sub(sys_tools);
    let mcp_tools = (mcp_tool_bytes.div_ceil(4) as u64).min(rem2);
    let messages = rem2.saturating_sub(mcp_tools);

    let mut categories = Vec::new();
    if sys_prompt > 0 {
        categories.push(ContextDiskCategory {
            name: "System prompt",
            tokens: sys_prompt,
        });
    }
    if sys_tools > 0 {
        categories.push(ContextDiskCategory {
            name: "System tools",
            tokens: sys_tools,
        });
    }
    if mcp_tools > 0 {
        categories.push(ContextDiskCategory {
            name: "MCP tools",
            tokens: mcp_tools,
        });
    }
    if messages > 0 {
        categories.push(ContextDiskCategory {
            name: "Messages",
            tokens: messages,
        });
    }
    (!categories.is_empty()).then_some(ContextDiskSnapshot { used, categories })
}

// ---------------------------------------------------------------------------
// Codex rollout reader
// ---------------------------------------------------------------------------

fn uuidv7_ms(thread_id: &str) -> Option<i64> {
    let hex: String = thread_id.chars().filter(|&c| c != '-').take(12).collect();
    if hex.len() != 12 {
        return None;
    }
    let ms = i64::from_str_radix(&hex, 16).ok()?;
    (ms > 0).then_some(ms)
}

fn unix_ms_to_ymd_utc(ms: i64) -> (i64, u32, u32) {
    let days = ms.div_euclid(DAY_MS) + 719_468;
    let era = days.div_euclid(146_097);
    let doe = (days - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

fn match_codex_jsonl_in_dir(dir: &Path, id_lower: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    let jsonl_suffix = format!("{id_lower}.jsonl");
    for entry in entries.flatten().take(MAX_DIR_SCAN_ENTRIES) {
        let name = entry.file_name();
        let Some(s) = name.to_str() else {
            continue;
        };
        if s.starts_with("rollout-") && s.ends_with(&jsonl_suffix) {
            return path_if_safe_file(entry.path());
        }
    }
    None
}

fn locate_codex_jsonl(meta: &SessionMeta) -> Option<PathBuf> {
    if !is_uuid(&meta.acp_session_id) {
        return None;
    }
    let home = if let Some(dir) = meta.config_dir.as_deref() {
        PathBuf::from(dir)
    } else if let Some(dir) = env_nonempty("CODEX_HOME") {
        PathBuf::from(dir)
    } else if let Some(h) = process_home() {
        PathBuf::from(h).join(".codex")
    } else {
        return None;
    };
    let id_lower = meta.acp_session_id.to_ascii_lowercase();
    let sessions = home.join("sessions");
    if let Some(at) = uuidv7_ms(&id_lower) {
        for offset in [0i64, -DAY_MS, DAY_MS] {
            let (y, m, d) = unix_ms_to_ymd_utc(at + offset);
            let folder = sessions
                .join(format!("{y:04}"))
                .join(format!("{m:02}"))
                .join(format!("{d:02}"));
            if let Some(found) = match_codex_jsonl_in_dir(&folder, &id_lower) {
                return Some(found);
            }
        }
    }
    if let Ok(years) = fs::read_dir(&sessions) {
        for y in years.flatten().take(16) {
            if let Ok(months) = fs::read_dir(y.path()) {
                for m in months.flatten().take(16) {
                    if let Ok(days) = fs::read_dir(m.path()) {
                        for d in days.flatten().take(32) {
                            if let Some(found) = match_codex_jsonl_in_dir(&d.path(), &id_lower) {
                                return Some(found);
                            }
                        }
                    }
                }
            }
        }
    }
    match_codex_jsonl_in_dir(&home.join("archived_sessions"), &id_lower)
}

fn is_rollout_type_bytes(line: &[u8], ty: &[u8]) -> bool {
    let head = &line[..line.len().min(160)];
    let mut pat = Vec::with_capacity(ty.len() + 10);
    pat.extend_from_slice(br#""type":""#);
    pat.extend_from_slice(ty);
    pat.push(b'"');
    contains_bytes(head, &pat)
}

fn is_rollout_type_str(line: &str, ty: &str) -> bool {
    is_rollout_type_bytes(line.as_bytes(), ty.as_bytes())
}

struct CodexRules {
    records: usize,
    counts: usize,
}

impl PageRules for CodexRules {
    fn add(&mut self, line: &[u8]) {
        if is_rollout_type_bytes(line, b"token_usage_record") {
            self.records += 1;
        } else if is_rollout_type_bytes(line, b"token_count") {
            self.counts += 1;
        }
    }

    fn enough(&self) -> bool {
        self.records >= REQUESTS_PAGE || (self.records == 0 && self.counts >= REQUESTS_PAGE * 2)
    }

    fn turn_start(&self, line: &[u8]) -> bool {
        is_rollout_type_bytes(line, b"turn_context")
    }

    fn request_end(&self, line: &[u8]) -> bool {
        is_rollout_type_bytes(line, b"token_usage_record")
            || (self.records == 0 && is_rollout_type_bytes(line, b"token_count"))
    }
}

fn codex_tokens(usage: &Map<String, Value>) -> RequestTokens {
    let input = u64_field(usage, "input_tokens");
    let cached = u64_field(usage, "cached_input_tokens");
    let written = u64_field(usage, "cache_write_input_tokens");
    RequestTokens {
        input: input.map(|i| {
            i.saturating_sub(cached.unwrap_or(0))
                .saturating_sub(written.unwrap_or(0))
        }),
        cache_read: cached,
        cache_write: written,
        output: u64_field(usage, "output_tokens"),
        reasoning: u64_field(usage, "reasoning_output_tokens"),
    }
}

fn codex_text_of(content: Option<&Value>) -> String {
    let Some(content) = content else {
        return String::new();
    };
    if let Some(s) = content.as_str() {
        return s.to_owned();
    }
    let Some(arr) = content.as_array() else {
        return String::new();
    };
    let mut parts = Vec::new();
    for item in arr {
        if let Some(t) = item.get("text").and_then(Value::as_str)
            && !t.is_empty()
        {
            parts.push(t);
        }
    }
    parts.join(" ")
}

fn codex_action(name: &str) -> (&'static str, String) {
    match name {
        "shell" | "exec_command" | "container.exec" | "local_shell" | "exec" => {
            ("run", name.to_owned())
        }
        "apply_patch" => ("edit", name.to_owned()),
        "web_search" => ("web", name.to_owned()),
        "view_image" => ("read", name.to_owned()),
        _ => ("tool", name.to_owned()),
    }
}

fn parse_codex_lines(lines: &[TranscriptLine]) -> Vec<RequestTurn> {
    let mut turns: Vec<RequestTurn> = Vec::new();
    let mut turn_by_id: HashMap<String, usize> = HashMap::new();
    let by_usage_record = lines
        .iter()
        .any(|l| str_field(&l.record, "type") == Some("token_usage_record"));
    let mut cur_turn: Option<usize> = None;
    let mut model: Option<String> = None;
    let mut sent_parts: Vec<RequestPart> = Vec::new();
    let mut sent_records: u64 = 0;
    let mut recv_parts: Vec<RequestPart> = Vec::new();
    let mut recv_actions: Vec<SeenAction> = Vec::new();
    let mut recv_records: u64 = 0;
    let mut last_at: Option<i64> = None;
    let mut last_total: Option<String> = None;

    let ensure_turn = |id: String,
                       turns: &mut Vec<RequestTurn>,
                       turn_by_id: &mut HashMap<String, usize>|
     -> usize {
        if let Some(&idx) = turn_by_id.get(&id) {
            return idx;
        }
        let idx = turns.len();
        turn_by_id.insert(id.clone(), idx);
        turns.push(RequestTurn {
            id,
            index: None,
            prompt: String::new(),
            started_at: None,
            requests: Vec::new(),
        });
        idx
    };

    let close_request = |req_id: String,
                         turn_id_opt: Option<&str>,
                         tokens: RequestTokens,
                         at: Option<i64>,
                         has_closing_line: bool,
                         running: bool,
                         cur_turn: &Option<usize>,
                         model: &Option<String>,
                         turns: &mut Vec<RequestTurn>,
                         turn_by_id: &mut HashMap<String, usize>,
                         sent_parts: &mut Vec<RequestPart>,
                         sent_records: &mut u64,
                         recv_parts: &mut Vec<RequestPart>,
                         recv_actions: &mut Vec<SeenAction>,
                         recv_records: &mut u64,
                         last_at: &mut Option<i64>| {
        let t_idx = if let Some(tid) = turn_id_opt {
            ensure_turn(tid.to_owned(), turns, turn_by_id)
        } else if let Some(idx) = *cur_turn {
            idx
        } else {
            ensure_turn(format!("before:{req_id}"), turns, turn_by_id)
        };
        let turn_id = turns[t_idx].id.clone();
        let records = (*sent_records)
            .saturating_add(*recv_records)
            .saturating_add(u64::from(has_closing_line));
        turns[t_idx].requests.push(ModelRequest {
            id: req_id,
            turn_id,
            sent_at: *last_at,
            ended_at: if running { None } else { at },
            model: model.clone(),
            tokens,
            actions: summarize_actions(recv_actions),
            sent: std::mem::take(sent_parts),
            received: std::mem::take(recv_parts),
            status: if running { "running" } else { "done" },
            records,
            dropped: 0,
        });
        recv_actions.clear();
        *sent_records = 0;
        *recv_records = 0;
        *last_at = at;
    };

    for line in lines {
        let r = &line.record;
        let payload = r.get("payload").and_then(Value::as_object);
        let at = timestamp_ms(r.get("timestamp"));
        let p_type = payload.and_then(|p| str_field(p, "type"));

        match str_field(r, "type") {
            Some("turn_context") => {
                if let Some(p) = payload {
                    if let Some(id) = str_field(p, "turn_id") {
                        let idx = ensure_turn(id.to_owned(), &mut turns, &mut turn_by_id);
                        cur_turn = Some(idx);
                        if turns[idx].started_at.is_none() {
                            turns[idx].started_at = at;
                        }
                    }
                    let collab_model = p
                        .get("collaboration_mode")
                        .and_then(|c| c.get("settings"))
                        .and_then(|s| s.get("model"))
                        .and_then(Value::as_str);
                    if let Some(m) = str_field(p, "model").or(collab_model) {
                        model = Some(m.to_owned());
                    }
                }
            }
            Some("event_msg") => {
                let Some(p) = payload else { continue };
                match p_type {
                    Some("task_started") => {
                        if let Some(id) = str_field(p, "turn_id") {
                            let idx = ensure_turn(id.to_owned(), &mut turns, &mut turn_by_id);
                            cur_turn = Some(idx);
                            if turns[idx].started_at.is_none() {
                                turns[idx].started_at = at;
                            }
                        }
                        last_at = at;
                    }
                    Some("user_message") => {
                        if let Some(idx) = cur_turn
                            && turns[idx].prompt.is_empty()
                        {
                            turns[idx].prompt = preview_200(str_field(p, "message").unwrap_or(""));
                        }
                    }
                    Some("item_completed") => {
                        if let Some(idx) = cur_turn
                            && turns[idx].prompt.is_empty()
                            && let Some(item) = p.get("item").and_then(Value::as_object)
                            && str_field(item, "type") == Some("UserMessage")
                        {
                            turns[idx].prompt = preview_200(&codex_text_of(item.get("content")));
                        }
                    }
                    Some("token_count") if !by_usage_record => {
                        let Some(info) = p.get("info").and_then(Value::as_object) else {
                            continue;
                        };
                        let Some(last) = info.get("last_token_usage").and_then(Value::as_object)
                        else {
                            continue;
                        };
                        let total = info
                            .get("total_token_usage")
                            .and_then(|v| serde_json::to_string(v).ok())
                            .unwrap_or_else(|| "null".to_owned());
                        if last_total.as_deref() == Some(total.as_str()) {
                            continue;
                        }
                        last_total = Some(total);
                        close_request(
                            format!("count:{}", line.start),
                            None,
                            codex_tokens(last),
                            at,
                            true,
                            false,
                            &cur_turn,
                            &model,
                            &mut turns,
                            &mut turn_by_id,
                            &mut sent_parts,
                            &mut sent_records,
                            &mut recv_parts,
                            &mut recv_actions,
                            &mut recv_records,
                            &mut last_at,
                        );
                    }
                    _ => {}
                }
            }
            Some("token_usage_record") => {
                let Some(p) = payload else { continue };
                let id = str_field(p, "response_id")
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("usage:{}", line.start));
                let usage = p.get("usage").and_then(Value::as_object);
                let tokens = usage.map(codex_tokens).unwrap_or_default();
                close_request(
                    id,
                    str_field(p, "turn_id"),
                    tokens,
                    at,
                    true,
                    false,
                    &cur_turn,
                    &model,
                    &mut turns,
                    &mut turn_by_id,
                    &mut sent_parts,
                    &mut sent_records,
                    &mut recv_parts,
                    &mut recv_actions,
                    &mut recv_records,
                    &mut last_at,
                );
            }
            Some("response_item") => {
                let Some(p) = payload else { continue };
                if cur_turn.is_none()
                    && let Some(item_turn) = p
                        .get("internal_chat_message_metadata_passthrough")
                        .and_then(|m| m.get("turn_id"))
                        .and_then(Value::as_str)
                {
                    cur_turn = Some(ensure_turn(
                        item_turn.to_owned(),
                        &mut turns,
                        &mut turn_by_id,
                    ));
                }
                match p_type {
                    Some("message") => {
                        let role = str_field(p, "role");
                        if role == Some("assistant") {
                            recv_parts.push(RequestPart {
                                kind: "text",
                                count: 1,
                                error: false,
                            });
                            recv_actions.push(SeenAction {
                                kind: "reply",
                                label: "Reply".to_owned(),
                                tool: None,
                            });
                            recv_records = recv_records.saturating_add(1);
                        } else {
                            let text = codex_text_of(p.get("content"));
                            let is_prompt =
                                role == Some("user") && !text.trim_start().starts_with('<');
                            sent_parts.push(RequestPart {
                                kind: if is_prompt { "prompt" } else { "other" },
                                count: 1,
                                error: false,
                            });
                            sent_records = sent_records.saturating_add(1);
                            last_at = at;
                        }
                    }
                    Some("function_call_output" | "custom_tool_call_output") => {
                        sent_parts.push(RequestPart {
                            kind: "tool-result",
                            count: 1,
                            error: false,
                        });
                        sent_records = sent_records.saturating_add(1);
                        last_at = at;
                    }
                    Some("additional_tools" | "configuration_update") => {
                        sent_parts.push(RequestPart {
                            kind: "other",
                            count: 1,
                            error: false,
                        });
                        sent_records = sent_records.saturating_add(1);
                    }
                    Some("reasoning") => {
                        recv_parts.push(RequestPart {
                            kind: "thinking",
                            count: 1,
                            error: false,
                        });
                        recv_actions.push(SeenAction {
                            kind: "thinking",
                            label: "Thinking".to_owned(),
                            tool: None,
                        });
                        recv_records = recv_records.saturating_add(1);
                    }
                    Some(
                        "function_call" | "custom_tool_call" | "local_shell_call"
                        | "web_search_call",
                    ) => {
                        let name = str_field(p, "name").unwrap_or(match p_type {
                            Some("local_shell_call") => "local_shell",
                            Some("web_search_call") => "web_search",
                            _ => "tool",
                        });
                        let (kind, label) = codex_action(name);
                        recv_parts.push(RequestPart {
                            kind: "tool-call",
                            count: 1,
                            error: false,
                        });
                        recv_actions.push(SeenAction {
                            kind,
                            label,
                            tool: Some(name.to_owned()),
                        });
                        recv_records = recv_records.saturating_add(1);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    if recv_records > 0 {
        let start = lines.last().map_or(0, |l| l.start);
        close_request(
            format!("running:{start}"),
            None,
            RequestTokens::default(),
            None,
            false,
            true,
            &cur_turn,
            &model,
            &mut turns,
            &mut turn_by_id,
            &mut sent_parts,
            &mut sent_records,
            &mut recv_parts,
            &mut recv_actions,
            &mut recv_records,
            &mut last_at,
        );
    }

    turns
}

fn read_codex_page(
    meta: &SessionMeta,
    before: Option<&str>,
) -> Result<Option<ModelRequestsPage>, &'static str> {
    let Some(file) = locate_codex_jsonl(meta) else {
        return Ok(None);
    };
    let mut rules = CodexRules {
        records: 0,
        counts: 0,
    };
    let (lines, from) = read_page_from(&file, before, &mut rules)?;
    let turns = parse_codex_lines(&lines);
    Ok(Some(ModelRequestsPage {
        source: "codex",
        turns,
        before: (from > 0).then(|| from.to_string()),
        whole: false,
        latest: false,
    }))
}

fn read_codex_overview(meta: &SessionMeta) -> Result<Option<ModelRequestsOverview>, &'static str> {
    let Some(file) = locate_codex_jsonl(meta) else {
        return Ok(None);
    };
    let mut requests = 0u64;
    let mut counts = 0u64;
    let mut last_total: Option<String> = None;
    let mut tokens: Option<RequestTokens> = None;
    let mut count_tokens: Option<RequestTokens> = None;
    let mut turns: HashMap<String, u64> = HashMap::new();
    let mut turn_count = 0u64;

    for_each_line_bounded(&file, |line| {
        if is_rollout_type_str(line, "token_usage_record") {
            requests += 1;
            if let Ok(Value::Object(rec)) = serde_json::from_str::<Value>(line)
                && let Some(total) = rec
                    .get("payload")
                    .and_then(|p| p.get("thread_token_usage"))
                    .and_then(Value::as_object)
            {
                tokens = Some(codex_tokens(total));
            }
        } else if is_rollout_type_str(line, "turn_context") {
            if let Ok(Value::Object(rec)) = serde_json::from_str::<Value>(line)
                && let Some(id) = rec
                    .get("payload")
                    .and_then(|p| p.get("turn_id"))
                    .and_then(Value::as_str)
                && !id.is_empty()
                && !turns.contains_key(id)
            {
                turn_count += 1;
                turns.insert(id.to_owned(), turn_count);
            }
        } else if is_rollout_type_str(line, "token_count")
            && let Ok(Value::Object(rec)) = serde_json::from_str::<Value>(line)
            && let Some(info) = rec
                .get("payload")
                .and_then(|p| p.get("info"))
                .and_then(Value::as_object)
            && info.get("last_token_usage").is_some_and(|v| !v.is_null())
        {
            let total_val = info.get("total_token_usage");
            let total_str = total_val
                .and_then(|v| serde_json::to_string(v).ok())
                .unwrap_or_else(|| "null".to_owned());
            if last_total.as_deref() != Some(total_str.as_str()) {
                last_total = Some(total_str);
                counts += 1;
                if let Some(to) = total_val.and_then(Value::as_object) {
                    count_tokens = Some(codex_tokens(to));
                }
            }
        }
    })?;

    let req_count = if requests > 0 {
        Some(requests)
    } else if counts > 0 {
        Some(counts)
    } else {
        None
    };

    Ok(Some(ModelRequestsOverview {
        source: "codex",
        requests: req_count,
        cost_usd: None,
        tokens: tokens.or(count_tokens),
        turns: (!turns.is_empty()).then_some(turns),
    }))
}

fn read_codex_context_snapshot(meta: &SessionMeta) -> Option<ContextDiskSnapshot> {
    let file = locate_codex_jsonl(meta)?;
    let mut base_bytes = 0usize;
    let mut dev_bytes = 0usize;
    let mut sys_tool_bytes = 0usize;
    let mut mcp_tool_bytes = 0usize;
    let mut last_input: Option<u64> = None;

    for_each_line_bounded(&file, |line| {
        if is_rollout_type_str(line, "session_meta") {
            if let Ok(Value::Object(rec)) = serde_json::from_str::<Value>(line)
                && let Some(text) = rec
                    .get("payload")
                    .and_then(|p| p.get("base_instructions"))
                    .and_then(|b| b.get("text"))
                    .and_then(Value::as_str)
            {
                base_bytes = text.len();
            }
        } else if is_rollout_type_str(line, "turn_context") {
            if let Ok(Value::Object(rec)) = serde_json::from_str::<Value>(line)
                && let Some(dev) = rec
                    .get("payload")
                    .and_then(|p| p.get("collaboration_mode"))
                    .and_then(|c| c.get("settings"))
                    .and_then(|s| s.get("developer_instructions"))
                    .and_then(Value::as_str)
            {
                dev_bytes = dev.len();
            }
        } else if line.contains("\"additional_tools\"")
            && is_rollout_type_str(line, "response_item")
        {
            if let Ok(Value::Object(rec)) = serde_json::from_str::<Value>(line)
                && let Some(p) = rec.get("payload").and_then(Value::as_object)
                && str_field(p, "type") == Some("additional_tools")
                && let Some(namespaces) = p.get("tools").and_then(Value::as_array)
            {
                let mut sys_t = 0usize;
                let mut mcp_t = 0usize;
                for ns in namespaces {
                    let ns_name = ns.get("name").and_then(Value::as_str).unwrap_or("");
                    let est = serde_json::to_string(ns).map_or(0, |s| s.len());
                    if ns_name.starts_with("mcp__") {
                        mcp_t = mcp_t.saturating_add(est);
                    } else {
                        sys_t = sys_t.saturating_add(est);
                    }
                }
                sys_tool_bytes = sys_t;
                mcp_tool_bytes = mcp_t;
            }
        } else if is_rollout_type_str(line, "token_usage_record") {
            if let Ok(Value::Object(rec)) = serde_json::from_str::<Value>(line)
                && let Some(usage) = rec
                    .get("payload")
                    .and_then(|p| p.get("usage"))
                    .and_then(Value::as_object)
                && let Some(total) = codex_tokens(usage).input_total()
                && total > 0
            {
                last_input = Some(total);
            }
        } else if is_rollout_type_str(line, "token_count")
            && let Ok(Value::Object(rec)) = serde_json::from_str::<Value>(line)
            && let Some(usage) = rec
                .get("payload")
                .and_then(|p| p.get("info"))
                .and_then(|i| i.get("last_token_usage"))
                .and_then(Value::as_object)
            && let Some(total) = codex_tokens(usage).input_total()
            && total > 0
        {
            last_input = Some(total);
        }
    })
    .ok()?;

    let used = last_input?;
    let sys_prompt = (base_bytes.saturating_add(dev_bytes).div_ceil(4) as u64).min(used);
    let rem1 = used.saturating_sub(sys_prompt);
    let sys_tools = (sys_tool_bytes.div_ceil(4) as u64).min(rem1);
    let rem2 = rem1.saturating_sub(sys_tools);
    let mcp_tools = (mcp_tool_bytes.div_ceil(4) as u64).min(rem2);
    let messages = rem2.saturating_sub(mcp_tools);

    let mut categories = Vec::new();
    if sys_prompt > 0 {
        categories.push(ContextDiskCategory {
            name: "System prompt",
            tokens: sys_prompt,
        });
    }
    if sys_tools > 0 {
        categories.push(ContextDiskCategory {
            name: "System tools",
            tokens: sys_tools,
        });
    }
    if mcp_tools > 0 {
        categories.push(ContextDiskCategory {
            name: "MCP tools",
            tokens: mcp_tools,
        });
    }
    if messages > 0 {
        categories.push(ContextDiskCategory {
            name: "Messages",
            tokens: messages,
        });
    }
    (!categories.is_empty()).then_some(ContextDiskSnapshot { used, categories })
}

// ---------------------------------------------------------------------------
// Pi / OMP session JSONL reader
// ---------------------------------------------------------------------------

fn locate_pi_file(meta: &SessionMeta, source: &'static str) -> Option<PathBuf> {
    if !is_safe_token(&meta.acp_session_id) {
        return None;
    }
    let home = process_home()?;
    let base = match meta.config_dir.as_deref() {
        Some(d) => PathBuf::from(d),
        None if source == "omp" => env_nonempty("OMP_CODING_AGENT_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(&home).join(".omp").join("agent")),
        None => env_nonempty("PI_CODING_AGENT_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(&home).join(".pi").join("agent")),
    };
    let sessions_dir = base.join("sessions");
    if !sessions_dir.is_dir() {
        return None;
    }
    let suffix = format!("{}.jsonl", meta.acp_session_id);
    let entries = fs::read_dir(&sessions_dir).ok()?;
    for entry in entries.flatten().take(MAX_DIR_SCAN_ENTRIES) {
        let p = entry.path();
        if p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with(&suffix))
            && let Some(safe) = path_if_safe_file(p.clone())
        {
            return Some(safe);
        }
        if p.is_dir()
            && let Ok(sub) = fs::read_dir(&p)
        {
            for child in sub.flatten().take(MAX_DIR_SCAN_ENTRIES) {
                let cp = child.path();
                if cp
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.ends_with(&suffix))
                    && let Some(safe) = path_if_safe_file(cp)
                {
                    return Some(safe);
                }
            }
        }
    }
    None
}

struct PiRules {
    requests: usize,
}

impl PageRules for PiRules {
    fn add(&mut self, line: &[u8]) {
        if contains_bytes(line, br#""assistant""#) || contains_bytes(line, br#""model_usage""#) {
            self.requests += 1;
        }
    }

    fn enough(&self) -> bool {
        self.requests >= REQUESTS_PAGE
    }

    fn turn_start(&self, line: &[u8]) -> bool {
        contains_bytes(line, br#""user""#)
            && serde_json::from_slice::<Value>(line)
                .ok()
                .and_then(|v| {
                    let obj = v.as_object()?;
                    if str_field(obj, "type") != Some("message") {
                        return None;
                    }
                    Some(
                        obj.get("message")
                            .and_then(|m| m.get("role"))
                            .and_then(Value::as_str)
                            == Some("user"),
                    )
                })
                .unwrap_or(false)
    }

    fn request_end(&self, line: &[u8]) -> bool {
        contains_bytes(line, br#""assistant""#) || contains_bytes(line, br#""model_usage""#)
    }
}

fn pi_tokens(usage: &Map<String, Value>) -> RequestTokens {
    RequestTokens {
        input: u64_field(usage, "input").or_else(|| u64_field(usage, "inputTokens")),
        cache_read: u64_field(usage, "cacheRead").or_else(|| u64_field(usage, "cacheReadTokens")),
        cache_write: u64_field(usage, "cacheWrite")
            .or_else(|| u64_field(usage, "cacheWriteTokens")),
        output: u64_field(usage, "output").or_else(|| u64_field(usage, "outputTokens")),
        reasoning: u64_field(usage, "reasoning").or_else(|| u64_field(usage, "thinkingTokens")),
    }
}

fn pi_tool_action(name: &str) -> (&'static str, String) {
    match name {
        "read" => ("read", name.to_owned()),
        "write" | "edit" => ("edit", name.to_owned()),
        "bash" | "powershell" | "codemode" => ("run", name.to_owned()),
        "grep" | "find" | "ls" | "tool_search" => ("search", name.to_owned()),
        _ => {
            let label = split_mcp_tool(name).map(|(_, tool)| tool).unwrap_or(name);
            ("tool", label.to_owned())
        }
    }
}

fn pi_user_prompt(content: Option<&Value>) -> String {
    let Some(content) = content else {
        return String::new();
    };
    if let Some(s) = content.as_str() {
        return preview_200(&without_kettu_tags(s));
    }
    let Some(arr) = content.as_array() else {
        return String::new();
    };
    let mut texts = Vec::new();
    let mut has_image = false;
    for item in arr {
        let Some(b) = item.as_object() else { continue };
        match str_field(b, "type") {
            Some("text") => {
                if let Some(t) = str_field(b, "text") {
                    let cleaned = without_kettu_tags(t);
                    if !cleaned.trim().is_empty() {
                        texts.push(cleaned);
                    }
                }
            }
            Some("image") => has_image = true,
            _ => {}
        }
    }
    if !texts.is_empty() {
        preview_200(&texts.join(" "))
    } else if has_image {
        "[image]".to_owned()
    } else {
        String::new()
    }
}

fn parse_pi_lines(lines: &[TranscriptLine]) -> Vec<RequestTurn> {
    let mut turns: Vec<RequestTurn> = Vec::new();
    let mut cur_turn: Option<usize> = None;
    let mut sent_parts: Vec<RequestPart> = Vec::new();
    let mut sent_records: u64 = 0;

    let ensure_turn = |turns: &mut Vec<RequestTurn>, cur_turn: &mut Option<usize>, id: String| {
        if let Some(idx) = *cur_turn {
            return idx;
        }
        let idx = turns.len();
        turns.push(RequestTurn {
            id,
            index: None,
            prompt: String::new(),
            started_at: None,
            requests: Vec::new(),
        });
        *cur_turn = Some(idx);
        idx
    };

    for line in lines {
        let r = &line.record;
        let ty = str_field(r, "type").unwrap_or("");
        match ty {
            "compaction" | "branch_summary" | "custom_message" => {
                sent_parts.push(RequestPart {
                    kind: "other",
                    count: 1,
                    error: false,
                });
                sent_records = sent_records.saturating_add(1);
            }
            "message" => {
                let Some(msg) = r.get("message").and_then(Value::as_object) else {
                    continue;
                };
                match str_field(msg, "role") {
                    Some("user") => {
                        let id = str_field(r, "id")
                            .map(str::to_owned)
                            .unwrap_or_else(|| format!("turn:{}", line.start));
                        let idx = turns.len();
                        turns.push(RequestTurn {
                            id,
                            index: None,
                            prompt: pi_user_prompt(msg.get("content")),
                            started_at: timestamp_ms(msg.get("timestamp"))
                                .or_else(|| timestamp_ms(r.get("timestamp"))),
                            requests: Vec::new(),
                        });
                        cur_turn = Some(idx);
                        sent_parts.push(RequestPart {
                            kind: "prompt",
                            count: 1,
                            error: false,
                        });
                        sent_records = sent_records.saturating_add(1);
                    }
                    Some("toolResult") => {
                        sent_parts.push(RequestPart {
                            kind: "tool-result",
                            count: 1,
                            error: msg.get("isError") == Some(&Value::Bool(true)),
                        });
                        sent_records = sent_records.saturating_add(1);
                    }
                    Some("bashExecution") => {
                        sent_parts.push(RequestPart {
                            kind: "other",
                            count: 1,
                            error: msg
                                .get("exitCode")
                                .and_then(Value::as_i64)
                                .is_some_and(|c| c != 0),
                        });
                        sent_records = sent_records.saturating_add(1);
                    }
                    Some("assistant") => {
                        let req_id = str_field(r, "id")
                            .map(str::to_owned)
                            .unwrap_or_else(|| format!("req:{}", line.start));
                        let t_idx =
                            ensure_turn(&mut turns, &mut cur_turn, format!("before:{req_id}"));
                        let turn_id = turns[t_idx].id.clone();

                        let ended_at = timestamp_ms(msg.get("timestamp"))
                            .or_else(|| timestamp_ms(r.get("timestamp")));
                        let duration = u64_field(msg, "durationMs");
                        let sent_at = match (ended_at, duration) {
                            (Some(end), Some(dur)) => Some(end.saturating_sub(dur as i64)),
                            _ => None,
                        };
                        let tokens = msg
                            .get("usage")
                            .and_then(Value::as_object)
                            .map(pi_tokens)
                            .unwrap_or_default();
                        let model = str_field(msg, "model").map(str::to_owned);
                        let mut received = Vec::new();
                        let mut seen_actions = Vec::new();
                        if let Some(arr) = msg.get("content").and_then(Value::as_array) {
                            for item in arr {
                                let Some(b) = item.as_object() else { continue };
                                match str_field(b, "type") {
                                    Some("thinking") => {
                                        received.push(RequestPart {
                                            kind: "thinking",
                                            count: 1,
                                            error: false,
                                        });
                                        seen_actions.push(SeenAction {
                                            kind: "thinking",
                                            label: "Thinking".to_owned(),
                                            tool: None,
                                        });
                                    }
                                    Some("text") => {
                                        received.push(RequestPart {
                                            kind: "text",
                                            count: 1,
                                            error: false,
                                        });
                                        seen_actions.push(SeenAction {
                                            kind: "reply",
                                            label: "Reply".to_owned(),
                                            tool: None,
                                        });
                                    }
                                    Some("toolCall" | "tool_use") => {
                                        let name = str_field(b, "name").unwrap_or("tool");
                                        let (kind, label) = pi_tool_action(name);
                                        received.push(RequestPart {
                                            kind: "tool-call",
                                            count: 1,
                                            error: false,
                                        });
                                        seen_actions.push(SeenAction {
                                            kind,
                                            label,
                                            tool: Some(name.to_owned()),
                                        });
                                    }
                                    _ => {}
                                }
                            }
                        }
                        let stop = str_field(msg, "stopReason");
                        let status = if stop == Some("error") || msg.contains_key("errorMessage") {
                            "failed"
                        } else {
                            "done"
                        };
                        turns[t_idx].requests.push(ModelRequest {
                            id: req_id,
                            turn_id,
                            sent_at,
                            ended_at,
                            model,
                            tokens,
                            actions: summarize_actions(&seen_actions),
                            sent: std::mem::take(&mut sent_parts),
                            received,
                            status,
                            records: sent_records.saturating_add(1),
                            dropped: 0,
                        });
                        sent_records = 0;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    turns
}

fn read_pi_page(
    meta: &SessionMeta,
    before: Option<&str>,
    source: &'static str,
) -> Result<Option<ModelRequestsPage>, &'static str> {
    let Some(file) = locate_pi_file(meta, source) else {
        return Ok(None);
    };
    let mut rules = PiRules { requests: 0 };
    let (lines, from) = read_page_from(&file, before, &mut rules)?;
    let turns = parse_pi_lines(&lines);
    Ok(Some(ModelRequestsPage {
        source,
        turns,
        before: (from > 0).then(|| from.to_string()),
        whole: false,
        latest: false,
    }))
}

fn read_pi_overview(
    meta: &SessionMeta,
    source: &'static str,
) -> Result<Option<ModelRequestsOverview>, &'static str> {
    let Some(file) = locate_pi_file(meta, source) else {
        return Ok(None);
    };
    let mut requests = 0u64;
    let mut cost_sum = 0.0f64;
    let mut has_cost = false;
    let mut tokens: Option<RequestTokens> = None;

    for_each_line_bounded(&file, |line| {
        if !line.contains("\"assistant\"") || !line.contains("\"usage\"") {
            return;
        }
        let Ok(Value::Object(rec)) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let msg = rec
            .get("message")
            .and_then(Value::as_object)
            .unwrap_or(&rec);
        if str_field(msg, "role") != Some("assistant") {
            return;
        }
        requests += 1;
        if let Some(usage) = msg.get("usage").and_then(Value::as_object) {
            let t = pi_tokens(usage);
            if !t.is_empty() {
                match &mut tokens {
                    Some(acc) => acc.add(t),
                    None => tokens = Some(t),
                }
            }
            if let Some(amount) = usage
                .get("cost")
                .and_then(|c| c.get("total").or(Some(c)))
                .and_then(Value::as_f64)
                && amount.is_finite()
                && amount >= 0.0
            {
                cost_sum += amount;
                has_cost = true;
            }
        }
    })?;

    Ok(Some(ModelRequestsOverview {
        source,
        requests: (requests > 0).then_some(requests),
        cost_usd: has_cost.then_some(cost_sum),
        tokens,
        turns: None,
    }))
}

// ---------------------------------------------------------------------------
// Cline messages.json reader
// ---------------------------------------------------------------------------

fn locate_cline_file(meta: &SessionMeta) -> Option<PathBuf> {
    if !is_safe_token(&meta.acp_session_id) {
        return None;
    }
    let sessions = if let Some(dir) = meta.config_dir.as_deref() {
        PathBuf::from(dir).join("data").join("sessions")
    } else if let Some(dir) = env_nonempty("CLINE_SESSION_DATA_DIR") {
        PathBuf::from(dir)
    } else if let Some(dir) = env_nonempty("CLINE_DATA_DIR") {
        PathBuf::from(dir).join("sessions")
    } else if let Some(dir) = env_nonempty("CLINE_DIR") {
        PathBuf::from(dir).join("data").join("sessions")
    } else if let Some(home) = process_home() {
        PathBuf::from(home)
            .join(".cline")
            .join("data")
            .join("sessions")
    } else {
        return None;
    };
    let candidate = sessions
        .join(&meta.acp_session_id)
        .join(format!("{}.messages.json", meta.acp_session_id));
    path_if_safe_file(candidate)
}

fn cline_tool_kind(name: &str) -> &'static str {
    match name {
        "read_files" => "read",
        "search_codebase" => "search",
        "editor" | "apply_patch" => "edit",
        "run_commands" => "run",
        "fetch_web_content" | "web_search" => "web",
        "spawn_agent" => "agent",
        _ => "tool",
    }
}

fn cline_tokens(metrics: &Map<String, Value>) -> RequestTokens {
    let read = u64_field(metrics, "cacheReadTokens");
    let written = u64_field(metrics, "cacheWriteTokens");
    let input = u64_field(metrics, "inputTokens");
    let cached = read.unwrap_or(0).saturating_add(written.unwrap_or(0));
    RequestTokens {
        input: input.map(|i| if i >= cached { i - cached } else { i }),
        cache_read: read,
        cache_write: written,
        output: u64_field(metrics, "outputTokens"),
        reasoning: None,
    }
}

fn cline_user_text(raw: &str) -> String {
    let stripped = strip_xml_tag_block(raw, "<mode_notice>", "</mode_notice>");
    let no_user_tag = strip_html_tags(&stripped);
    without_kettu_tags(&no_user_tag)
}

fn parse_cline_turns(messages: &[Value]) -> Vec<RequestTurn> {
    let mut turns: Vec<RequestTurn> = Vec::new();
    let mut cur_turn: Option<usize> = None;
    let mut sent_messages: Vec<(usize, &Map<String, Value>)> = Vec::new();

    for (index, item) in messages.iter().enumerate() {
        let Some(msg) = item.as_object() else {
            continue;
        };
        match str_field(msg, "role") {
            Some("user") => {
                let is_prompt = msg
                    .get("content")
                    .and_then(Value::as_array)
                    .is_some_and(|arr| {
                        arr.iter()
                            .any(|b| b.get("type").and_then(Value::as_str) == Some("text"))
                    });
                if is_prompt {
                    let prompt = msg
                        .get("content")
                        .and_then(Value::as_array)
                        .and_then(|arr| {
                            arr.iter().find_map(|b| {
                                let bo = b.as_object()?;
                                if str_field(bo, "type") == Some("text") {
                                    let t = str_field(bo, "text").unwrap_or("");
                                    (!t.starts_with("<file_content ")).then_some(t)
                                } else {
                                    None
                                }
                            })
                        })
                        .map(|t| preview_200(&cline_user_text(t)))
                        .unwrap_or_default();
                    let idx = turns.len();
                    turns.push(RequestTurn {
                        id: str_field(msg, "id")
                            .map(str::to_owned)
                            .unwrap_or_else(|| format!("turn-{index}")),
                        index: Some((idx + 1) as u64),
                        prompt,
                        started_at: timestamp_ms(msg.get("ts")),
                        requests: Vec::new(),
                    });
                    cur_turn = Some(idx);
                }
                sent_messages.push((index, msg));
            }
            Some("assistant") => {
                let t_idx = match cur_turn {
                    Some(idx) => idx,
                    None => {
                        let idx = turns.len();
                        turns.push(RequestTurn {
                            id: format!("turn-{index}"),
                            index: Some((idx + 1) as u64),
                            prompt: String::new(),
                            started_at: None,
                            requests: Vec::new(),
                        });
                        cur_turn = Some(idx);
                        idx
                    }
                };
                let mut seen_actions = Vec::new();
                let mut received = Vec::new();
                if let Some(arr) = msg.get("content").and_then(Value::as_array) {
                    for part in arr {
                        let Some(b) = part.as_object() else { continue };
                        match str_field(b, "type") {
                            Some("thinking") => {
                                seen_actions.push(SeenAction {
                                    kind: "thinking",
                                    label: "Thinking".to_owned(),
                                    tool: None,
                                });
                                received.push(RequestPart {
                                    kind: "thinking",
                                    count: 1,
                                    error: false,
                                });
                            }
                            Some("text") => {
                                seen_actions.push(SeenAction {
                                    kind: "reply",
                                    label: "Reply".to_owned(),
                                    tool: None,
                                });
                                received.push(RequestPart {
                                    kind: "text",
                                    count: 1,
                                    error: false,
                                });
                            }
                            Some("tool_use") => {
                                let name = str_field(b, "name").unwrap_or("tool");
                                let tool = name.find("__").map(|p| &name[p + 2..]).unwrap_or(name);
                                seen_actions.push(SeenAction {
                                    kind: cline_tool_kind(name),
                                    label: tool.to_owned(),
                                    tool: Some(tool.to_owned()),
                                });
                                received.push(RequestPart {
                                    kind: "tool-call",
                                    count: 1,
                                    error: false,
                                });
                            }
                            _ => {}
                        }
                    }
                }
                let first_idx = sent_messages.first().map_or(index, |(i, _)| *i);
                let sent_at = sent_messages
                    .last()
                    .and_then(|(_, m)| timestamp_ms(m.get("ts")));
                let mut sent = Vec::new();
                for (_, sm) in sent_messages.drain(..) {
                    if let Some(arr) = sm.get("content").and_then(Value::as_array) {
                        for part in arr {
                            let Some(b) = part.as_object() else { continue };
                            match str_field(b, "type") {
                                Some("tool_result") => sent.push(RequestPart {
                                    kind: "tool-result",
                                    count: 1,
                                    error: b.get("is_error") == Some(&Value::Bool(true)),
                                }),
                                Some("text") => {
                                    let t = str_field(b, "text").unwrap_or("");
                                    sent.push(RequestPart {
                                        kind: if t.starts_with("<file_content path=\"") {
                                            "attachment"
                                        } else {
                                            "prompt"
                                        },
                                        count: 1,
                                        error: false,
                                    });
                                }
                                Some("image") => sent.push(RequestPart {
                                    kind: "attachment",
                                    count: 1,
                                    error: false,
                                }),
                                _ => {}
                            }
                        }
                    }
                }
                let turn_id = turns[t_idx].id.clone();
                turns[t_idx].requests.push(ModelRequest {
                    id: str_field(msg, "id")
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("request-{index}")),
                    turn_id,
                    sent_at,
                    ended_at: timestamp_ms(msg.get("ts")),
                    model: msg
                        .get("modelInfo")
                        .and_then(|mi| mi.get("id"))
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    tokens: msg
                        .get("metrics")
                        .and_then(Value::as_object)
                        .map(cline_tokens)
                        .unwrap_or_default(),
                    actions: summarize_actions(&seen_actions),
                    sent,
                    received,
                    status: "done",
                    records: (index.saturating_sub(first_idx) + 1) as u64,
                    dropped: 0,
                });
            }
            _ => {}
        }
    }

    turns
}

fn read_cline_json(meta: &SessionMeta) -> Result<Option<Value>, &'static str> {
    let Some(file) = locate_cline_file(meta) else {
        return Ok(None);
    };
    let (mut f, _) = open_safe_regular_file(&file, MAX_CLINE_JSON_BYTES)?;
    let mut bytes = Vec::new();
    f.read_to_end(&mut bytes).map_err(|_| "request_failed")?;
    let Ok(val) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(None);
    };
    Ok(Some(val))
}

fn read_cline_page(
    meta: &SessionMeta,
    before: Option<&str>,
) -> Result<Option<ModelRequestsPage>, &'static str> {
    let Some(record) = read_cline_json(meta)? else {
        return Ok(None);
    };
    let Some(messages) = record.get("messages").and_then(Value::as_array) else {
        return Ok(None);
    };
    let all_turns = parse_cline_turns(messages);
    let end = match before {
        None => all_turns.len(),
        Some(raw) => raw.parse::<usize>().unwrap_or(0).min(all_turns.len()),
    };
    let mut start = end;
    let mut reqs = 0usize;
    while start > 0 && reqs < REQUESTS_PAGE {
        start -= 1;
        reqs += all_turns[start].requests.len();
    }
    Ok(Some(ModelRequestsPage {
        source: "cline",
        turns: all_turns[start..end].to_vec(),
        before: (start > 0).then(|| start.to_string()),
        whole: false,
        latest: false,
    }))
}

fn read_cline_overview(meta: &SessionMeta) -> Result<Option<ModelRequestsOverview>, &'static str> {
    let Some(record) = read_cline_json(meta)? else {
        return Ok(None);
    };
    let Some(messages) = record.get("messages").and_then(Value::as_array) else {
        return Ok(None);
    };
    let turns = parse_cline_turns(messages);
    let mut req_count = 0u64;
    let mut tokens: Option<RequestTokens> = None;
    for t in &turns {
        for r in &t.requests {
            req_count += 1;
            if !r.tokens.is_empty() {
                match &mut tokens {
                    Some(acc) => acc.add(r.tokens),
                    None => tokens = Some(r.tokens),
                }
            }
        }
    }
    let mut cost: Option<f64> = None;
    for m in messages {
        if let Some(spent) = m
            .get("metrics")
            .and_then(|mt| mt.get("cost"))
            .and_then(Value::as_f64)
            && spent.is_finite()
            && spent >= 0.0
        {
            cost = Some(cost.unwrap_or(0.0) + spent);
        }
    }
    Ok(Some(ModelRequestsOverview {
        source: "cline",
        requests: (req_count > 0).then_some(req_count),
        cost_usd: cost,
        tokens,
        turns: None,
    }))
}

// ---------------------------------------------------------------------------
// Antigravity (agy) transcript.jsonl reader
// ---------------------------------------------------------------------------

fn locate_agy_transcript(meta: &SessionMeta) -> Option<PathBuf> {
    if !is_safe_token(&meta.acp_session_id) {
        return None;
    }
    let app_dir = if let Some(dir) = meta.config_dir.as_deref() {
        PathBuf::from(dir)
    } else if let Some(dir) = env_nonempty("AGY_APP_DATA_DIR") {
        PathBuf::from(dir)
    } else if let Some(home) = process_home() {
        PathBuf::from(home).join(".gemini").join("antigravity-cli")
    } else {
        return None;
    };
    let logs_dir = app_dir
        .join("brain")
        .join(&meta.acp_session_id)
        .join(".system_generated")
        .join("logs");
    path_if_safe_file(logs_dir.join("transcript.jsonl"))
        .or_else(|| path_if_safe_file(logs_dir.join("transcript_full.jsonl")))
}

struct AgyRules {
    requests: usize,
}

impl PageRules for AgyRules {
    fn add(&mut self, line: &[u8]) {
        if contains_bytes(line, br#""PLANNER_RESPONSE""#) {
            self.requests += 1;
        }
    }

    fn enough(&self) -> bool {
        self.requests >= REQUESTS_PAGE
    }

    fn turn_start(&self, line: &[u8]) -> bool {
        contains_bytes(line, br#""USER_INPUT""#)
    }

    fn request_end(&self, line: &[u8]) -> bool {
        contains_bytes(line, br#""PLANNER_RESPONSE""#)
    }
}

fn agy_tool_action(name: &str) -> (&'static str, String) {
    let kind = match name {
        "read_file" | "view_file" | "view_file_outline" | "view_code_item" | "list_dir" => "read",
        "find_by_name" | "grep_search" | "code_search" => "search",
        "edit_file"
        | "write_file"
        | "write_to_file"
        | "replace_file_content"
        | "multi_replace_file_content" => "edit",
        "run_command" | "command_status" | "send_command_input" => "run",
        "search_web" | "read_url_content" => "web",
        "invoke_subagent" | "manage_subagents" | "send_message" | "swarm" => "agent",
        _ => "tool",
    };
    let label = if let Some(rest) = name.strip_prefix("mcp_")
        && let Some(sep) = rest.find('_')
        && sep + 1 < rest.len()
    {
        &rest[sep + 1..]
    } else {
        name
    };
    (kind, label.to_owned())
}

fn clean_agy_prompt(raw: &str) -> String {
    let no_meta = strip_xml_tag_block(raw, "<ADDITIONAL_METADATA>", "</ADDITIONAL_METADATA>");
    let no_req = no_meta
        .replace("<USER_REQUEST>", " ")
        .replace("</USER_REQUEST>", " ");
    without_kettu_tags(&no_req)
}

fn agy_tokens(rec: &Map<String, Value>) -> RequestTokens {
    RequestTokens {
        input: u64_field(rec, "input_tokens"),
        cache_read: u64_field(rec, "cache_read_tokens"),
        cache_write: u64_field(rec, "cache_write_tokens")
            .or_else(|| u64_field(rec, "cache_creation_tokens")),
        output: u64_field(rec, "output_tokens"),
        reasoning: u64_field(rec, "thinking_tokens"),
    }
}

fn parse_agy_lines(lines: &[TranscriptLine]) -> Vec<RequestTurn> {
    let mut turns: Vec<RequestTurn> = Vec::new();
    let mut cur_turn: Option<usize> = None;
    let mut sent_parts: Vec<RequestPart> = Vec::new();
    let mut sent_records: u64 = 0;
    let mut last_sent_at: Option<i64> = None;

    for line in lines {
        let r = &line.record;
        let at = timestamp_ms(r.get("created_at")).or_else(|| timestamp_ms(r.get("timestamp")));
        match str_field(r, "type") {
            Some("USER_INPUT") => {
                let raw_content = str_field(r, "content").unwrap_or("");
                let cleaned = clean_agy_prompt(raw_content);
                let step = u64_field(r, "step_index");
                let id = step
                    .map(|s| format!("step-{s}"))
                    .unwrap_or_else(|| format!("turn-{}", line.start));
                let idx = turns.len();
                turns.push(RequestTurn {
                    id,
                    index: None,
                    prompt: preview_200(if cleaned.trim().is_empty() {
                        raw_content
                    } else {
                        &cleaned
                    }),
                    started_at: at,
                    requests: Vec::new(),
                });
                cur_turn = Some(idx);
                if !cleaned.is_empty() || !raw_content.is_empty() {
                    sent_parts.push(RequestPart {
                        kind: "prompt",
                        count: 1,
                        error: false,
                    });
                }
                if let Some(media) = r.get("media").and_then(Value::as_array) {
                    for _ in media {
                        sent_parts.push(RequestPart {
                            kind: "attachment",
                            count: 1,
                            error: false,
                        });
                    }
                }
                sent_records = sent_records.saturating_add(1);
                last_sent_at = at;
            }
            Some("GENERIC") => {
                let is_error = str_field(r, "status") == Some("ERROR")
                    || r.get("error").is_some_and(|v| !v.is_null());
                sent_parts.push(RequestPart {
                    kind: "tool-result",
                    count: 1,
                    error: is_error,
                });
                sent_records = sent_records.saturating_add(1);
                last_sent_at = at;
            }
            Some("SYSTEM_MESSAGE") => {
                sent_parts.push(RequestPart {
                    kind: "attachment",
                    count: 1,
                    error: false,
                });
                sent_records = sent_records.saturating_add(1);
            }
            Some("PLANNER_RESPONSE") => {
                let step = u64_field(r, "step_index");
                let req_id = step
                    .map(|s| format!("step-{s}"))
                    .unwrap_or_else(|| format!("req-{}", line.start));
                let t_idx = match cur_turn {
                    Some(idx) => idx,
                    None => {
                        let idx = turns.len();
                        turns.push(RequestTurn {
                            id: format!("before:{req_id}"),
                            index: None,
                            prompt: String::new(),
                            started_at: None,
                            requests: Vec::new(),
                        });
                        cur_turn = Some(idx);
                        idx
                    }
                };
                let mut seen_actions = Vec::new();
                let mut received = Vec::new();
                if str_field(r, "thinking").is_some_and(|s| !s.is_empty()) {
                    seen_actions.push(SeenAction {
                        kind: "thinking",
                        label: "Thinking".to_owned(),
                        tool: None,
                    });
                    received.push(RequestPart {
                        kind: "thinking",
                        count: 1,
                        error: false,
                    });
                }
                if let Some(calls) = r.get("tool_calls").and_then(Value::as_array) {
                    for call in calls {
                        let Some(c) = call.as_object() else { continue };
                        let name = str_field(c, "name").unwrap_or("tool");
                        let (kind, label) = agy_tool_action(name);
                        seen_actions.push(SeenAction {
                            kind,
                            label: label.clone(),
                            tool: Some(label),
                        });
                        received.push(RequestPart {
                            kind: "tool-call",
                            count: 1,
                            error: false,
                        });
                    }
                }
                if str_field(r, "content").is_some_and(|s| !s.is_empty()) {
                    seen_actions.push(SeenAction {
                        kind: "reply",
                        label: "Reply".to_owned(),
                        tool: None,
                    });
                    received.push(RequestPart {
                        kind: "text",
                        count: 1,
                        error: false,
                    });
                }
                let status = match str_field(r, "status") {
                    Some("ERROR" | "FAILED") => "failed",
                    Some("RUNNING" | "PENDING") => "running",
                    _ => "done",
                };
                let turn_id = turns[t_idx].id.clone();
                turns[t_idx].requests.push(ModelRequest {
                    id: req_id,
                    turn_id,
                    sent_at: last_sent_at,
                    ended_at: at,
                    model: str_field(r, "model").map(str::to_owned),
                    tokens: agy_tokens(r),
                    actions: summarize_actions(&seen_actions),
                    sent: std::mem::take(&mut sent_parts),
                    received,
                    status,
                    records: sent_records.saturating_add(1),
                    dropped: 0,
                });
                sent_records = 0;
                last_sent_at = at;
            }
            _ => {}
        }
    }

    turns
}

fn read_agy_page(
    meta: &SessionMeta,
    before: Option<&str>,
) -> Result<Option<ModelRequestsPage>, &'static str> {
    let Some(file) = locate_agy_transcript(meta) else {
        return Ok(None);
    };
    let mut rules = AgyRules { requests: 0 };
    let (lines, from) = read_page_from(&file, before, &mut rules)?;
    let turns = parse_agy_lines(&lines);
    Ok(Some(ModelRequestsPage {
        source: "antigravity",
        turns,
        before: (from > 0).then(|| from.to_string()),
        whole: false,
        latest: false,
    }))
}

fn read_agy_overview(meta: &SessionMeta) -> Result<Option<ModelRequestsOverview>, &'static str> {
    let Some(file) = locate_agy_transcript(meta) else {
        return Ok(None);
    };
    let mut requests = 0u64;
    let mut tokens: Option<RequestTokens> = None;
    let mut turns: HashMap<String, u64> = HashMap::new();
    let mut turn_count = 0u64;

    for_each_line_bounded(&file, |line| {
        if line.contains("\"USER_INPUT\"") {
            if let Ok(Value::Object(rec)) = serde_json::from_str::<Value>(line)
                && str_field(&rec, "type") == Some("USER_INPUT")
                && let Some(step) = u64_field(&rec, "step_index")
            {
                let id = format!("step-{step}");
                if !turns.contains_key(&id) {
                    turn_count += 1;
                    turns.insert(id, turn_count);
                }
            }
        } else if line.contains("\"PLANNER_RESPONSE\"")
            && let Ok(Value::Object(rec)) = serde_json::from_str::<Value>(line)
            && str_field(&rec, "type") == Some("PLANNER_RESPONSE")
        {
            requests += 1;
            let t = agy_tokens(&rec);
            if !t.is_empty() {
                match &mut tokens {
                    Some(acc) => acc.add(t),
                    None => tokens = Some(t),
                }
            }
        }
    })?;

    Ok(Some(ModelRequestsOverview {
        source: "antigravity",
        requests: (requests > 0).then_some(requests),
        cost_usd: None,
        tokens,
        turns: (!turns.is_empty()).then_some(turns),
    }))
}
