//! Pure-Rust read-only on-disk model request overview readers for `sessions.modelRequestsOverview`,
//! matching `src/agent-host/model-requests/{claude,codex,pi}.ts`.

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::desktop::agents::catalog::harness_of;
use crate::desktop::history::json_safe_nonneg_i64;

use super::store::SessionRecord;

const MAX_RECORD_FILE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;
const MAX_DIR_SCAN_ENTRIES: usize = 2_048;
const CLAUDE_FOLDER_LIMIT: usize = 200;
const DAY_MS: i64 = 86_400_000;

fn process_home() -> Option<String> {
    #[cfg(windows)]
    {
        if let Some(dir) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
            return dir.into_string().ok();
        }
        if let (Some(drive), Some(path)) = (
            std::env::var_os("HOMEDRIVE").filter(|v| !v.is_empty()),
            std::env::var_os("HOMEPATH").filter(|v| !v.is_empty()),
        ) {
            let mut full = drive;
            full.push(path);
            return full.into_string().ok();
        }
        None
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .and_then(|v| v.into_string().ok())
    }
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn is_safe_session_token(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 36 {
        return false;
    }
    for (i, &c) in b.iter().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if c != b'-' {
                return false;
            }
        } else if !c.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

fn parse_rfc3339_ms(raw: &str) -> Option<u64> {
    let s = raw.trim();
    let b = s.as_bytes();
    if !b.is_ascii()
        || b.len() < 19
        || b[4] != b'-'
        || b[7] != b'-'
        || (b[10] != b'T' && b[10] != b't' && b[10] != b' ')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let year: i64 = s[0..4].parse().ok()?;
    let month: i64 = s[5..7].parse().ok()?;
    let day: i64 = s[8..10].parse().ok()?;
    let hour: i64 = s[11..13].parse().ok()?;
    let min: i64 = s[14..16].parse().ok()?;
    let sec: i64 = s[17..19].parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&min)
        || !(0..=60).contains(&sec)
    {
        return None;
    }
    let mut idx = 19usize;
    let mut ms: i64 = 0;
    if idx < b.len() && b[idx] == b'.' {
        idx += 1;
        let frac_start = idx;
        while idx < b.len() && b[idx].is_ascii_digit() {
            idx += 1;
        }
        let frac = &s[frac_start..idx];
        if !frac.is_empty() {
            let d0 = frac.as_bytes()[0].saturating_sub(b'0') as i64;
            let d1 = frac
                .as_bytes()
                .get(1)
                .map_or(0, |c| c.saturating_sub(b'0') as i64);
            let d2 = frac
                .as_bytes()
                .get(2)
                .map_or(0, |c| c.saturating_sub(b'0') as i64);
            ms = d0 * 100 + d1 * 10 + d2;
        }
    }
    let offset_sec: i64 = if idx >= b.len() || b[idx] == b'Z' || b[idx] == b'z' {
        0
    } else if b[idx] == b'+' || b[idx] == b'-' {
        let sign = if b[idx] == b'+' { 1i64 } else { -1i64 };
        let rest = &s[idx + 1..];
        let (oh, om) = if rest.len() >= 5 && rest.as_bytes()[2] == b':' {
            (
                rest[0..2].parse::<i64>().ok()?,
                rest[3..5].parse::<i64>().ok()?,
            )
        } else if rest.len() >= 4 {
            (
                rest[0..2].parse::<i64>().ok()?,
                rest[2..4].parse::<i64>().ok()?,
            )
        } else {
            return None;
        };
        sign * (oh * 3600 + om * 60)
    } else {
        return None;
    };

    // Civil date to Unix days (Howard Hinnant algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m_adj = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * m_adj + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + hour * 3600 + min * 60 + sec - offset_sec;
    let total_ms = secs.checked_mul(1000)?.checked_add(ms)?;
    u64::try_from(total_ms).ok()
}

fn timestamp_ms(val: Option<&Value>) -> Option<u64> {
    let val = val?;
    if let Some(n) = json_safe_nonneg_i64(val) {
        return Some(n as u64);
    }
    val.as_str().and_then(parse_rfc3339_ms)
}

fn preview_text(text: &str) -> String {
    let mut out = String::new();
    let mut in_space = false;
    let mut count = 0usize;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() {
                in_space = true;
            }
            continue;
        }
        if in_space {
            if count >= 200 {
                break;
            }
            out.push(' ');
            count += 1;
            in_space = false;
        }
        if count >= 200 {
            break;
        }
        out.push(ch);
        count += 1;
    }
    out
}

fn for_each_line_bounded<R: Read>(
    reader: R,
    mut visit: impl FnMut(&str),
) -> Result<(), &'static str> {
    let mut buf_reader = BufReader::new(reader.take(MAX_RECORD_FILE_BYTES));
    let mut line = Vec::with_capacity(4096);
    loop {
        line.clear();
        let n = buf_reader
            .read_until(b'\n', &mut line)
            .map_err(|_| "request_failed")?;
        if n == 0 {
            break;
        }
        if line.len() > MAX_LINE_BYTES {
            continue;
        }
        while matches!(line.last(), Some(b'\n' | b'\r')) {
            line.pop();
        }
        if line.is_empty() {
            continue;
        }
        if let Ok(text) = std::str::from_utf8(&line) {
            visit(text);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Claude Code transcripts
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

fn find_claude_transcript(projects_root: &Path, cwd: &str, session_id: &str) -> Option<PathBuf> {
    if !is_safe_session_token(session_id) || !projects_root.is_dir() {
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
        let candidate = projects_root.join(&folder).join(&filename);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    // Bounded fallback scan of project subdirectories.
    let entries = fs::read_dir(projects_root).ok()?;
    for entry in entries.flatten().take(MAX_DIR_SCAN_ENTRIES) {
        let candidate = entry.path().join(&filename);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn sum_opt_u64(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (None, None) => None,
        (x, y) => Some(x.unwrap_or(0).saturating_add(y.unwrap_or(0))),
    }
}

#[derive(Default, Clone, Copy)]
struct TokenTotals {
    input: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
    cache_write_1h: Option<u64>,
    output: Option<u64>,
    reasoning: Option<u64>,
}

impl TokenTotals {
    fn add(&mut self, other: Self) {
        self.input = sum_opt_u64(self.input, other.input);
        self.cache_read = sum_opt_u64(self.cache_read, other.cache_read);
        self.cache_write = sum_opt_u64(self.cache_write, other.cache_write);
        self.cache_write_1h = sum_opt_u64(self.cache_write_1h, other.cache_write_1h);
        self.output = sum_opt_u64(self.output, other.output);
        self.reasoning = sum_opt_u64(self.reasoning, other.reasoning);
    }

    fn to_json(self) -> Value {
        json!({
            "input": self.input,
            "cacheRead": self.cache_read,
            "cacheWrite": self.cache_write,
            "cacheWrite1h": self.cache_write_1h,
            "output": self.output,
            "reasoning": self.reasoning,
        })
    }
}

fn u64_field(obj: &Map<String, Value>, key: &str) -> Option<u64> {
    obj.get(key)
        .and_then(json_safe_nonneg_i64)
        .map(|n| n as u64)
}

fn claude_tokens(usage: &Map<String, Value>) -> TokenTotals {
    let creation = usage.get("cache_creation").and_then(Value::as_object);
    let details = usage
        .get("output_tokens_details")
        .and_then(Value::as_object);
    TokenTotals {
        input: u64_field(usage, "input_tokens"),
        cache_read: u64_field(usage, "cache_read_input_tokens"),
        cache_write: u64_field(usage, "cache_creation_input_tokens"),
        cache_write_1h: creation.and_then(|c| u64_field(c, "ephemeral_1h_input_tokens")),
        output: u64_field(usage, "output_tokens"),
        reasoning: details.and_then(|d| u64_field(d, "thinking_tokens")),
    }
}

fn split_mcp_tool(name: &str) -> Option<(&str, &str)> {
    let rest = name.strip_prefix("mcp__")?;
    let sep = rest.find("__")?;
    if sep == 0 || sep + 2 >= rest.len() {
        return None;
    }
    Some((&rest[..sep], &rest[sep + 2..]))
}

fn summarize_claude_shapes(shapes: &[(Option<u64>, Map<String, Value>)]) -> Value {
    let Some((_, latest)) = shapes.last() else {
        return Value::Null;
    };
    let tool_names = |shape: &Map<String, Value>| -> Vec<String> {
        shape
            .get("tools")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|t| t.get("name").and_then(Value::as_str))
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };

    let latest_tools = tool_names(latest);
    let mut builtin_tools = Vec::new();
    let mut mcp_groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for name in &latest_tools {
        if let Some((server, tool)) = split_mcp_tool(name) {
            mcp_groups
                .entry(server.to_owned())
                .or_default()
                .push(tool.to_owned());
        } else {
            builtin_tools.push(name.clone());
        }
    }
    let mut groups = Vec::new();
    if !builtin_tools.is_empty() {
        groups.push(json!({
            "kind": "builtin",
            "name": "builtin",
            "tools": builtin_tools,
        }));
    }
    for (name, tools) in mcp_groups {
        groups.push(json!({
            "kind": "mcp",
            "name": name,
            "tools": tools,
        }));
    }

    let mut changes = Vec::new();
    for win in shapes.windows(2) {
        let before: HashSet<String> = tool_names(&win[0].1).into_iter().collect();
        let after_vec = tool_names(&win[1].1);
        let after: HashSet<String> = after_vec.iter().cloned().collect();
        let added: Vec<String> = after_vec
            .into_iter()
            .filter(|n| !before.contains(n))
            .collect();
        let removed: Vec<String> = tool_names(&win[0].1)
            .into_iter()
            .filter(|n| !after.contains(n))
            .collect();
        if !added.is_empty() || !removed.is_empty() {
            changes.push(json!({
                "at": win[1].0,
                "added": added,
                "removed": removed,
            }));
        }
    }

    let blocks: Vec<Value> = latest
        .get("system")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|b| {
                    let text = b.get("text").and_then(Value::as_str).unwrap_or("");
                    json!({
                        "preview": preview_text(text),
                        "chars": text.encode_utf16().count() as u64,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    json!({
        "kind": "system",
        "blocks": blocks,
        "groups": groups,
        "toolCount": latest_tools.len() as u64,
        "changes": changes,
    })
}

fn summarize_claude_file(path: &Path, sidechain: bool) -> Result<Value, &'static str> {
    let file = File::open(path).map_err(|_| "request_failed")?;
    let mut requests = 0u64;
    let mut responses = 0u64;
    let mut cost_usd: Option<f64> = None;
    let mut shapes: Vec<(Option<u64>, Map<String, Value>)> = Vec::new();
    let mut counted: HashSet<String> = HashSet::new();
    let mut tokens: Option<TokenTotals> = None;

    for_each_line_bounded(file, |line| {
        if line.starts_with("{\"type\":\"api-request\",\"") {
            requests += 1;
        } else if line.starts_with("{\"type\":\"api-request-shape\"")
            || line.starts_with("{\"type\":\"cost-state\"")
        {
            if let Ok(Value::Object(rec)) = serde_json::from_str::<Value>(line) {
                match rec.get("type").and_then(Value::as_str) {
                    Some("cost-state") => {
                        if let Some(c) = rec.get("totalCostUSD").and_then(Value::as_f64)
                            && c.is_finite()
                            && c >= 0.0
                        {
                            cost_usd = Some(c);
                        }
                    }
                    Some("api-request-shape") => {
                        if let Some(shape) = rec.get("shape").and_then(Value::as_object) {
                            shapes.push((timestamp_ms(rec.get("timestamp")), shape.clone()));
                        }
                    }
                    _ => {}
                }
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
            if msg.get("model").and_then(Value::as_str) == Some("<synthetic>") {
                return;
            }
            let Some(id) = msg.get("id").and_then(Value::as_str) else {
                return;
            };
            if !counted.insert(id.to_owned()) {
                return;
            }
            if let Some(usage) = msg.get("usage").and_then(Value::as_object) {
                let t = claude_tokens(usage);
                match &mut tokens {
                    Some(acc) => acc.add(t),
                    None => tokens = Some(t),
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

    Ok(json!({
        "source": "claude",
        "requests": req_count,
        "costUsd": cost_usd,
        "tokens": tokens.map(TokenTotals::to_json),
        "system": summarize_claude_shapes(&shapes),
        "turnCount": Value::Null,
    }))
}

// ---------------------------------------------------------------------------
// Codex rollouts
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

fn match_rollout_in_dir(dir: &Path, id_lower: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    let jsonl_suffix = format!("{id_lower}.jsonl");
    let zst_suffix = format!("{id_lower}.jsonl.zst");
    let mut zst_match = None;
    for entry in entries.flatten().take(MAX_DIR_SCAN_ENTRIES) {
        let name = entry.file_name();
        let Some(s) = name.to_str() else {
            continue;
        };
        if !s.starts_with("rollout-") {
            continue;
        }
        if s.ends_with(&jsonl_suffix) {
            return Some(entry.path());
        }
        if zst_match.is_none() && s.ends_with(&zst_suffix) {
            zst_match = Some(entry.path());
        }
    }
    zst_match
}

fn find_codex_rollout(codex_home: &Path, thread_id: &str) -> Option<PathBuf> {
    if !is_uuid(thread_id) {
        return None;
    }
    let id_lower = thread_id.to_ascii_lowercase();
    let sessions = codex_home.join("sessions");
    if let Some(at) = uuidv7_ms(&id_lower) {
        for offset in [0i64, -DAY_MS, DAY_MS] {
            let (y, m, d) = unix_ms_to_ymd_utc(at + offset);
            let folder = sessions
                .join(format!("{y:04}"))
                .join(format!("{m:02}"))
                .join(format!("{d:02}"));
            if let Some(found) = match_rollout_in_dir(&folder, &id_lower) {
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
                            if let Some(found) = match_rollout_in_dir(&d.path(), &id_lower) {
                                return Some(found);
                            }
                        }
                    }
                }
            }
        }
    }
    match_rollout_in_dir(&codex_home.join("archived_sessions"), &id_lower)
}

fn codex_tokens(usage: &Map<String, Value>) -> TokenTotals {
    let input = u64_field(usage, "input_tokens");
    let cached = u64_field(usage, "cached_input_tokens");
    let written = u64_field(usage, "cache_write_input_tokens");
    TokenTotals {
        input: input.map(|i| {
            i.saturating_sub(cached.unwrap_or(0))
                .saturating_sub(written.unwrap_or(0))
        }),
        cache_read: cached,
        cache_write: written,
        cache_write_1h: None,
        output: u64_field(usage, "output_tokens"),
        reasoning: u64_field(usage, "reasoning_output_tokens"),
    }
}

fn is_rollout_type(line: &str, ty: &str) -> bool {
    let end = line.floor_char_boundary(line.len().min(160));
    let head = &line[..end];
    head.contains(&format!("\"type\":\"{ty}\""))
}

fn summarize_codex_system(
    base: Option<&str>,
    developer: Option<&str>,
    tools: &[(Option<u64>, Vec<Map<String, Value>>)],
) -> Value {
    let latest = tools.last();
    if base.is_none() && developer.is_none() && latest.is_none() {
        return Value::Null;
    }
    let extract_names = |namespaces: &[Map<String, Value>]| -> Vec<String> {
        let mut out = Vec::new();
        for ns in namespaces {
            let ns_name = ns.get("name").and_then(Value::as_str).unwrap_or("");
            if let Some(arr) = ns.get("tools").and_then(Value::as_array) {
                for tool in arr {
                    let tname = tool.get("name").and_then(Value::as_str).unwrap_or("");
                    out.push(format!("{ns_name}/{tname}"));
                }
            }
        }
        out
    };

    let mut groups = Vec::new();
    let mut tool_count = 0u64;
    if let Some((_, namespaces)) = latest {
        for ns in namespaces {
            let raw_name = ns.get("name").and_then(Value::as_str).unwrap_or("tools");
            let (kind, name) = if raw_name == "functions" {
                ("builtin", "builtin".to_owned())
            } else if let Some(mcp_name) = raw_name.strip_prefix("mcp__") {
                ("mcp", mcp_name.to_owned())
            } else {
                ("other", raw_name.to_owned())
            };
            let list: Vec<String> = ns
                .get("tools")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .map(|t| {
                            t.get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned()
                        })
                        .collect()
                })
                .unwrap_or_default();
            tool_count += list.len() as u64;
            groups.push(json!({
                "kind": kind,
                "name": name,
                "tools": list,
            }));
        }
    }

    let mut changes = Vec::new();
    for win in tools.windows(2) {
        let before_vec = extract_names(&win[0].1);
        let after_vec = extract_names(&win[1].1);
        let before: HashSet<&str> = before_vec.iter().map(String::as_str).collect();
        let after: HashSet<&str> = after_vec.iter().map(String::as_str).collect();
        let strip = |n: &str| n.rsplit('/').next().unwrap_or(n).to_owned();
        let added: Vec<String> = after_vec
            .iter()
            .filter(|n| !before.contains(n.as_str()))
            .map(|n| strip(n))
            .collect();
        let removed: Vec<String> = before_vec
            .iter()
            .filter(|n| !after.contains(n.as_str()))
            .map(|n| strip(n))
            .collect();
        if !added.is_empty() || !removed.is_empty() {
            changes.push(json!({
                "at": win[1].0,
                "added": added,
                "removed": removed,
            }));
        }
    }

    let mut blocks = Vec::new();
    for text in [base, developer].into_iter().flatten() {
        if !text.is_empty() {
            blocks.push(json!({
                "preview": preview_text(text),
                "chars": text.encode_utf16().count() as u64,
            }));
        }
    }

    json!({
        "kind": "instructions",
        "blocks": blocks,
        "groups": groups,
        "toolCount": latest.map(|_| tool_count),
        "changes": changes,
    })
}

fn summarize_codex_reader<R: Read>(reader: R) -> Result<Value, &'static str> {
    let mut requests = 0u64;
    let mut counts = 0u64;
    let mut last_total: Option<String> = None;
    let mut tokens: Option<TokenTotals> = None;
    let mut count_tokens: Option<TokenTotals> = None;
    let mut base: Option<String> = None;
    let mut developer: Option<String> = None;
    let mut tools: Vec<(Option<u64>, Vec<Map<String, Value>>)> = Vec::new();
    let mut turns: HashSet<String> = HashSet::new();

    for_each_line_bounded(reader, |line| {
        if is_rollout_type(line, "token_usage_record") {
            requests += 1;
            if let Ok(Value::Object(rec)) = serde_json::from_str::<Value>(line)
                && let Some(total) = rec
                    .get("payload")
                    .and_then(|p| p.get("thread_token_usage"))
                    .and_then(Value::as_object)
            {
                tokens = Some(codex_tokens(total));
            }
        } else if is_rollout_type(line, "turn_context") {
            if let Ok(Value::Object(rec)) = serde_json::from_str::<Value>(line)
                && let Some(p) = rec.get("payload").and_then(Value::as_object)
            {
                if let Some(id) = p.get("turn_id").and_then(Value::as_str)
                    && !id.is_empty()
                {
                    turns.insert(id.to_owned());
                }
                if let Some(dev) = p
                    .get("collaboration_mode")
                    .and_then(|c| c.get("settings"))
                    .and_then(|s| s.get("developer_instructions"))
                    .and_then(Value::as_str)
                {
                    developer = Some(dev.to_owned());
                }
            }
        } else if is_rollout_type(line, "session_meta") {
            if let Ok(Value::Object(rec)) = serde_json::from_str::<Value>(line)
                && let Some(text) = rec
                    .get("payload")
                    .and_then(|p| p.get("base_instructions"))
                    .and_then(|b| b.get("text"))
                    .and_then(Value::as_str)
            {
                base = Some(text.to_owned());
            }
        } else if is_rollout_type(line, "token_count") {
            if let Ok(Value::Object(rec)) = serde_json::from_str::<Value>(line)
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
        } else if line.contains("\"additional_tools\"") && is_rollout_type(line, "response_item") {
            if let Ok(Value::Object(rec)) = serde_json::from_str::<Value>(line)
                && let Some(p) = rec.get("payload").and_then(Value::as_object)
                && p.get("type").and_then(Value::as_str) == Some("additional_tools")
            {
                let at = timestamp_ms(rec.get("timestamp"));
                let namespaces: Vec<Map<String, Value>> = p
                    .get("tools")
                    .and_then(Value::as_array)
                    .map(|arr| arr.iter().filter_map(|v| v.as_object().cloned()).collect())
                    .unwrap_or_default();
                tools.push((at, namespaces));
            }
        } else if base.is_none() && line.contains("model.base_instructions") {
            if let Ok(Value::Object(rec)) = serde_json::from_str::<Value>(line)
                && let Some(p) = rec.get("payload").and_then(Value::as_object)
                && p.get("type").and_then(Value::as_str) == Some("message")
                && let Some(content) = p.get("content").and_then(Value::as_array)
            {
                let joined: Vec<&str> = content
                    .iter()
                    .filter_map(|c| c.get("text").and_then(Value::as_str))
                    .collect();
                if !joined.is_empty() {
                    base = Some(joined.join(" "));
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

    Ok(json!({
        "source": "codex",
        "requests": req_count,
        "costUsd": Value::Null,
        "tokens": tokens.or(count_tokens).map(TokenTotals::to_json),
        "system": summarize_codex_system(base.as_deref(), developer.as_deref(), &tools),
        "turnCount": turns.len() as u64,
    }))
}

fn summarize_codex_file(path: &Path) -> Result<Value, &'static str> {
    let file = File::open(path).map_err(|_| "request_failed")?;
    let is_zst = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("zst"));
    if is_zst {
        let mut decoder = zstd::stream::read::Decoder::new(file).map_err(|_| "request_failed")?;
        decoder.window_log_max(24).map_err(|_| "request_failed")?;
        summarize_codex_reader(decoder)
    } else {
        summarize_codex_reader(file)
    }
}

// ---------------------------------------------------------------------------
// Pi / OMP session JSONL
// ---------------------------------------------------------------------------

fn find_pi_session_file(config_dir: Option<&str>, acp_session_id: &str) -> Option<PathBuf> {
    if !is_safe_session_token(acp_session_id) {
        return None;
    }
    let home = process_home()?;
    let base = match config_dir {
        Some(d) => PathBuf::from(d),
        None => env_nonempty("PI_CODING_AGENT_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(&home).join(".pi").join("agent")),
    };
    let sessions_dir = base.join("sessions");
    if !sessions_dir.is_dir() {
        return None;
    }
    let suffix = format!("{acp_session_id}.jsonl");
    let entries = fs::read_dir(&sessions_dir).ok()?;
    for entry in entries.flatten().take(MAX_DIR_SCAN_ENTRIES) {
        let p = entry.path();
        if p.is_file()
            && p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(&suffix))
        {
            return Some(p);
        }
        if p.is_dir()
            && let Ok(sub) = fs::read_dir(&p)
        {
            for child in sub.flatten().take(MAX_DIR_SCAN_ENTRIES) {
                let cp = child.path();
                if cp.is_file()
                    && cp
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.ends_with(&suffix))
                {
                    return Some(cp);
                }
            }
        }
    }
    None
}

fn summarize_pi_file(path: &Path) -> Result<Value, &'static str> {
    let file = File::open(path).map_err(|_| "request_failed")?;
    let mut requests = 0u64;
    let mut cost_sum = 0.0f64;
    let mut has_cost = false;
    let mut tokens: Option<TokenTotals> = None;

    for_each_line_bounded(file, |line| {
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
        if msg.get("role").and_then(Value::as_str) != Some("assistant") {
            return;
        }
        requests += 1;
        if let Some(usage) = msg.get("usage").and_then(Value::as_object) {
            let t = TokenTotals {
                input: u64_field(usage, "input").or_else(|| u64_field(usage, "inputTokens")),
                cache_read: u64_field(usage, "cacheRead")
                    .or_else(|| u64_field(usage, "cacheReadTokens")),
                cache_write: u64_field(usage, "cacheWrite")
                    .or_else(|| u64_field(usage, "cacheWriteTokens")),
                cache_write_1h: None,
                output: u64_field(usage, "output").or_else(|| u64_field(usage, "outputTokens")),
                reasoning: u64_field(usage, "reasoning")
                    .or_else(|| u64_field(usage, "thinkingTokens")),
            };
            match &mut tokens {
                Some(acc) => acc.add(t),
                None => tokens = Some(t),
            }
            let c = usage
                .get("cost")
                .and_then(|c| c.get("total").or(Some(c)))
                .and_then(Value::as_f64);
            if let Some(amount) = c
                && amount.is_finite()
                && amount >= 0.0
            {
                cost_sum += amount;
                has_cost = true;
            }
        }
    })?;

    Ok(json!({
        "source": "pi",
        "requests": (requests > 0).then_some(requests),
        "costUsd": has_cost.then_some(cost_sum),
        "tokens": tokens.map(TokenTotals::to_json),
        "system": Value::Null,
        "turnCount": Value::Null,
    }))
}

/// Reads an on-disk `ModelRequestsOverview` for `record` when supported and present.
/// Returns `Ok(None)` cleanly when no readable transcript file exists on disk.
pub(crate) fn read_overview(
    record: &SessionRecord,
    parent_acp_session_id: Option<&str>,
) -> Result<Option<Value>, &'static str> {
    if record.acp_session_id.is_empty() {
        return Ok(None);
    }
    let harness = harness_of(&record.agent_id);
    match harness {
        "claude-code" => {
            let root = if let Some(dir) = record.config_dir.as_deref() {
                PathBuf::from(dir).join("projects")
            } else if let Some(dir) = env_nonempty("CLAUDE_CONFIG_DIR") {
                PathBuf::from(dir).join("projects")
            } else if let Some(home) = process_home() {
                PathBuf::from(home).join(".claude").join("projects")
            } else {
                return Ok(None);
            };
            let file = if let Some(parent_id) = parent_acp_session_id {
                if !is_safe_session_token(&record.acp_session_id) {
                    return Ok(None);
                }
                let Some(parent_file) = find_claude_transcript(&root, record.work_dir(), parent_id)
                else {
                    return Ok(None);
                };
                let parent_dir = parent_file.with_extension("");
                let sub = parent_dir
                    .join("subagents")
                    .join(format!("agent-{}.jsonl", record.acp_session_id));
                sub.is_file().then_some(sub)
            } else {
                find_claude_transcript(&root, record.work_dir(), &record.acp_session_id)
            };
            let Some(file) = file else {
                return Ok(None);
            };
            summarize_claude_file(&file, parent_acp_session_id.is_some()).map(Some)
        }
        "codex" => {
            let home = if let Some(dir) = record.config_dir.as_deref() {
                PathBuf::from(dir)
            } else if let Some(dir) = env_nonempty("CODEX_HOME") {
                PathBuf::from(dir)
            } else if let Some(home) = process_home() {
                PathBuf::from(home).join(".codex")
            } else {
                return Ok(None);
            };
            let Some(file) = find_codex_rollout(&home, &record.acp_session_id) else {
                return Ok(None);
            };
            summarize_codex_file(&file).map(Some)
        }
        "pi" | "omp" => {
            let Some(file) =
                find_pi_session_file(record.config_dir.as_deref(), &record.acp_session_id)
            else {
                return Ok(None);
            };
            summarize_pi_file(&file).map(Some)
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
pub(crate) fn summarize_claude_for_test(
    path: &Path,
    sidechain: bool,
) -> Result<Value, &'static str> {
    summarize_claude_file(path, sidechain)
}

#[cfg(test)]
pub(crate) fn summarize_codex_for_test(path: &Path) -> Result<Value, &'static str> {
    summarize_codex_file(path)
}

#[cfg(test)]
mod utf8_tests {
    use super::*;

    #[test]
    fn parse_rfc3339_ms_rejects_multibyte_utf8_without_panicking() {
        assert_eq!(parse_rfc3339_ms("2026-01-01T12:34:中文"), None);
        assert_eq!(parse_rfc3339_ms("2026-01-01T12:34:56+中文"), None);
    }
}
