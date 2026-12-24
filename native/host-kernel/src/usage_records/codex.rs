//! Codex rollout JSONL/zstd usage decoder and parent timeline scanner.
//! Preserves v2 `RolloutState` cursor compatibility, fast-path byte envelope
//! filtering, running-total deltas, rate-limit repeat deduplication, remote
//! compaction `token_usage_record` pairing, unmodeled row backfills, in-Rust
//! fork replay matching, and paginated continuation baseline handoff.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

use memchr::memmem::Finder;
use napi_derive::napi;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::usage_records::common::{
    NativeUsageRow, UsageError, json_non_empty_str, json_non_neg_safe_int, normalize_model,
    parse_json_line, parse_rfc3339_ns,
};
use crate::usage_records::stream::{
    LogEnd, StreamEvent, parse_max_inflated, parse_optional_cursor, stream_log_lines,
};

const STATE_VERSION: u32 = 2;
const HEAD_BYTES: usize = 512;
const PAYLOAD_KEY: &[u8] = b"\"payload\":";

#[napi(object)]
#[derive(Debug, Clone, Default)]
pub struct NativeCodexTokens {
    pub input: f64,
    pub cached: f64,
    pub cache_write: f64,
    pub output: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Tokens {
    input: u64,
    cached: u64,
    cache_write: u64,
    output: u64,
}

impl Tokens {
    const ZERO: Self = Self {
        input: 0,
        cached: 0,
        cache_write: 0,
        output: 0,
    };

    fn from_napi(t: &NativeCodexTokens) -> Self {
        Self {
            input: t.input.max(0.0).trunc() as u64,
            cached: t.cached.max(0.0).trunc() as u64,
            cache_write: t.cache_write.max(0.0).trunc() as u64,
            output: t.output.max(0.0).trunc() as u64,
        }
    }

    fn into_napi(self) -> NativeCodexTokens {
        NativeCodexTokens {
            input: self.input as f64,
            cached: self.cached as f64,
            cache_write: self.cache_write as f64,
            output: self.output as f64,
        }
    }

    fn is_zero(self) -> bool {
        self.input == 0 && self.cached == 0 && self.cache_write == 0 && self.output == 0
    }

    /// Whether an event counts as a request; cc-switch leaves cache writes out of this test.
    fn counts(self) -> bool {
        self.input != 0 || self.cached != 0 || self.output != 0
    }

    /// Cache reads and writes are disjoint parts of the input.
    fn clamp(self) -> Self {
        let read = self.cached.min(self.input);
        let write = self.cache_write.min(self.input.saturating_sub(read));
        Self {
            input: self.input,
            cached: read,
            cache_write: write,
            output: self.output,
        }
    }

    fn difference(previous: Option<Self>, current: Self) -> Self {
        let Some(prev) = previous else {
            return current;
        };
        Self {
            input: current.input.saturating_sub(prev.input),
            cached: current.cached.saturating_sub(prev.cached),
            cache_write: current.cache_write.saturating_sub(prev.cache_write),
            output: current.output.saturating_sub(prev.output),
        }
    }

    fn highest(high: Self, current: Self) -> Self {
        Self {
            input: high.input.max(current.input),
            cached: high.cached.max(current.cached),
            cache_write: high.cache_write.max(current.cache_write),
            output: high.output.max(current.output),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum ParentResolution {
    None,
    Parent { id: String },
    Continuation,
    Deferred { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PendingUsage {
    key: String,
    usage: Tokens,
    at: i64,
    model: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UnmodeledRow {
    key: String,
    delta: Tokens,
    at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReplayState {
    open: bool,
    pos: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RolloutState {
    v: u32,
    meta_seen: bool,
    #[serde(default)]
    thread_id: Option<String>,
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    cutoff: Option<String>,
    parent: ParentResolution,
    #[serde(default)]
    history_base_id: Option<String>,
    #[serde(default)]
    model: String,
    #[serde(default)]
    n: u64,
    #[serde(default)]
    high_water: Option<Tokens>,
    #[serde(default)]
    by_source: BTreeMap<String, String>,
    #[serde(default)]
    previous: Option<String>,
    #[serde(default)]
    pending: Option<PendingUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unmodeled: Option<Vec<UnmodeledRow>>,
    #[serde(default)]
    replay: Option<ReplayState>,
    #[serde(default)]
    last_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cut: Option<bool>,
}

impl RolloutState {
    fn new() -> Self {
        Self {
            v: STATE_VERSION,
            meta_seen: false,
            thread_id: None,
            project: None,
            cutoff: None,
            parent: ParentResolution::None,
            history_base_id: None,
            model: String::new(),
            n: 0,
            high_water: None,
            by_source: BTreeMap::new(),
            previous: None,
            pending: None,
            unmodeled: None,
            replay: None,
            last_at: None,
            cut: None,
        }
    }
}

fn restore_state(raw: Option<&str>) -> Option<RolloutState> {
    let text = raw?;
    let parsed: RolloutState = serde_json::from_str(text).ok()?;
    if parsed.v != STATE_VERSION {
        return None;
    }
    if parsed
        .cutoff
        .as_deref()
        .is_some_and(|c| c.parse::<i128>().is_err())
    {
        return None;
    }
    Some(parsed)
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeCodexRolloutRequest {
    pub path: String,
    pub agent_id: String,
    pub rollout_id: String,
    pub leading_id: Option<String>,
    pub cursor_offset: Option<f64>,
    pub cursor_tail: Option<u32>,
    pub cursor_state: Option<String>,
    pub continuation_baseline_resolved: Option<bool>,
    pub continuation_baseline: Option<NativeCodexTokens>,
    pub max_inflated: Option<f64>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeCodexRolloutResult {
    /// `"ok"` | `"defer"` | `"needs_baseline"` | `"needs_replay"`
    pub status: String,
    pub rows: Vec<NativeUsageRow>,
    pub size: f64,
    pub mtime_ns: String,
    pub offset: f64,
    pub tail: Option<u32>,
    pub state_json: Option<String>,
    pub resumed: bool,
    pub defer_reason: Option<String>,
    /// Empty string entries represent `null` thread ids for fingerprint parity.
    pub defer_deps: Option<Vec<String>>,
    pub thread_id: Option<String>,
    pub history_base_id: Option<String>,
    pub parent_id: Option<String>,
    pub cutoff: Option<String>,
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeCodexTimelineRequest {
    pub path: String,
    pub max_inflated: Option<f64>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeCodexTimelineEvent {
    pub at_ns: String,
    pub sig: String,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeCodexTimelineResult {
    pub events: Vec<NativeCodexTimelineEvent>,
    pub max_at_ns: Option<String>,
    pub untimed: bool,
    pub high_water: Option<NativeCodexTokens>,
}

// ---------------------------------------------------------------------------
// Fast-path byte envelope & UUID helpers
// ---------------------------------------------------------------------------

struct Envelope<'a> {
    kind: &'a [u8],
    event: Option<&'a [u8]>,
    timestamp: Option<&'a [u8]>,
}

fn find_plain_json_string_field<'a>(haystack: &'a [u8], key: &[u8]) -> Option<&'a [u8]> {
    let pos = memchr::memmem::find(haystack, key)?;
    let rest = &haystack[pos + key.len()..];
    for (i, &b) in rest.iter().enumerate() {
        if b == b'\\' {
            return None;
        }
        if b == b'"' {
            return Some(&rest[..i]);
        }
    }
    None
}

fn envelope(line: &[u8]) -> Option<Envelope<'_>> {
    if line.first().copied() != Some(b'{') {
        return None;
    }
    let search_end = line.len().min(HEAD_BYTES + PAYLOAD_KEY.len() + 1);
    let payload_rel = memchr::memmem::find(&line[1..search_end], PAYLOAD_KEY)?;
    let payload = payload_rel + 1;
    if payload > HEAD_BYTES {
        return None;
    }
    let head = &line[1..payload];
    if memchr::memchr2(b'{', b'[', head).is_some() {
        return None;
    }
    let kind = find_plain_json_string_field(head, b"\"type\":\"")?;
    let timestamp = find_plain_json_string_field(head, b"\"timestamp\":\"");
    let start = payload + PAYLOAD_KEY.len();
    let tail_slice = &line[start..line.len().min(start + 64)];
    let event = tail_slice.strip_prefix(b"{\"type\":\"").and_then(|rest| {
        for (i, &b) in rest.iter().enumerate() {
            if b == b'\\' {
                return None;
            }
            if b == b'"' {
                return Some(&rest[..i]);
            }
        }
        None
    });
    Some(Envelope {
        kind,
        event,
        timestamp,
    })
}

struct WantedFinders {
    session_meta: Finder<'static>,
    turn_context: Finder<'static>,
    token_usage_record: Finder<'static>,
    token_count: Finder<'static>,
    thread_settings_applied: Finder<'static>,
}

impl WantedFinders {
    fn new() -> Self {
        Self {
            session_meta: Finder::new(b"\"session_meta\""),
            turn_context: Finder::new(b"\"turn_context\""),
            token_usage_record: Finder::new(b"\"token_usage_record\""),
            token_count: Finder::new(b"\"token_count\""),
            thread_settings_applied: Finder::new(b"\"thread_settings_applied\""),
        }
    }

    fn wanted(&self, line: &[u8]) -> bool {
        if let Some(env) = envelope(line) {
            if env.kind != b"event_msg" {
                return matches!(
                    env.kind,
                    b"session_meta" | b"turn_context" | b"token_usage_record"
                );
            }
            if let Some(ev) = env.event {
                return matches!(ev, b"token_count" | b"thread_settings_applied");
            }
        }
        self.token_count.find(line).is_some()
            || self.turn_context.find(line).is_some()
            || self.session_meta.find(line).is_some()
            || self.token_usage_record.find(line).is_some()
            || self.thread_settings_applied.find(line).is_some()
    }
}

fn is_uuid_hyphenated(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 36 {
        return false;
    }
    for (i, &ch) in b.iter().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if ch != b'-' {
                return false;
            }
        } else if !ch.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

fn parse_uuid(value: &str) -> Option<String> {
    let mut id = value;
    if id.len() >= 9 && id.as_bytes()[..9].eq_ignore_ascii_case(b"urn:uuid:") {
        id = &id[9..];
    } else if let Some(inner) = id.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
        id = inner;
    }
    if id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
        let formatted = format!(
            "{}-{}-{}-{}-{}",
            &id[0..8],
            &id[8..12],
            &id[12..16],
            &id[16..20],
            &id[20..32]
        );
        return Some(formatted.to_ascii_lowercase());
    }
    is_uuid_hyphenated(id).then(|| id.to_ascii_lowercase())
}

// ---------------------------------------------------------------------------
// JSON field & token extraction (exact parity with `codex.ts`)
// ---------------------------------------------------------------------------

/// First key that is present in its object (even when null), matching `codex.ts::field`.
fn first_present<'a>(candidates: &[(&'a Map<String, Value>, &str)]) -> Option<&'a Value> {
    for &(obj, key) in candidates {
        if let Some(val) = obj.get(key) {
            return Some(val);
        }
    }
    None
}

fn cached_field(usage: &Map<String, Value>) -> Option<&Value> {
    first_present(&[
        (usage, "cached_input_tokens"),
        (usage, "cache_read_input_tokens"),
    ])
}

const USAGE_FIELDS: &[&str] = &[
    "input_tokens",
    "cached_input_tokens",
    "cache_read_input_tokens",
    "output_tokens",
    "reasoning_output_tokens",
    "total_tokens",
];

fn read_tokens(value: Option<&Value>) -> Option<Tokens> {
    let usage = value?.as_object()?;
    if !USAGE_FIELDS.iter().any(|&k| usage.contains_key(k)) {
        return None;
    }
    Some(Tokens {
        input: json_non_neg_safe_int(usage.get("input_tokens")).unwrap_or(0),
        cached: json_non_neg_safe_int(cached_field(usage)).unwrap_or(0),
        cache_write: json_non_neg_safe_int(usage.get("cache_write_input_tokens")).unwrap_or(0),
        output: json_non_neg_safe_int(usage.get("output_tokens")).unwrap_or(0),
    })
}

fn counters(value: Option<&Value>) -> Option<String> {
    let usage = value?.as_object()?;
    let fields = [
        usage.get("input_tokens"),
        cached_field(usage),
        usage.get("output_tokens"),
        usage.get("reasoning_output_tokens"),
        usage.get("total_tokens"),
    ];
    let mut out = String::new();
    for (i, field) in fields.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        if let Some(n) = json_non_neg_safe_int(*field) {
            out.push_str(&n.to_string());
        }
    }
    Some(out)
}

fn signature(info: &Map<String, Value>) -> Option<String> {
    let total = counters(info.get("total_token_usage"));
    let last = counters(info.get("last_token_usage"));
    if total.is_none() && last.is_none() {
        return None;
    }
    Some(format!(
        "{}/{}",
        total.as_deref().unwrap_or("-"),
        last.as_deref().unwrap_or("-")
    ))
}

fn explicit_parent(payload: &Map<String, Value>) -> ParentResolution {
    let forked = json_non_empty_str(payload.get("forked_from_id"));
    let spawned = payload
        .get("source")
        .and_then(Value::as_object)
        .and_then(|s| s.get("subagent"))
        .and_then(Value::as_object)
        .and_then(|s| s.get("thread_spawn"))
        .and_then(Value::as_object)
        .and_then(|s| json_non_empty_str(s.get("parent_thread_id")));
    let Some(id) = forked.or(spawned) else {
        return ParentResolution::None;
    };
    if let (Some(f), Some(s)) = (forked, spawned)
        && f != s
    {
        return ParentResolution::Deferred {
            reason: format!("forked_from_id {f} and thread_spawn.parent_thread_id {s} disagree"),
        };
    }
    ParentResolution::Parent { id: id.to_string() }
}

fn read_meta(
    state: &mut RolloutState,
    value: &Map<String, Value>,
    rollout_id: &str,
    leading_id: Option<&str>,
) {
    state.meta_seen = true;
    let time = value
        .get("timestamp")
        .and_then(Value::as_str)
        .and_then(parse_rfc3339_ns);
    state.cutoff = time.map(|ns| ns.to_string());

    let empty = Map::new();
    let payload = value
        .get("payload")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let mut parent = explicit_parent(payload);

    let raw_id = json_non_empty_str(first_present(&[
        (payload, "id"),
        (payload, "thread_id"),
        (payload, "threadId"),
    ]));
    let thread_id = raw_id.map(|raw| parse_uuid(raw).unwrap_or_else(|| raw.to_string()));
    if let Some(ref tid) = thread_id
        && tid != rollout_id
        && leading_id != Some(tid.as_str())
    {
        parent = ParentResolution::Deferred {
            reason: format!("its name says {rollout_id} but its session_meta says {tid}"),
        };
    }

    let raw_base = payload
        .get("history_base")
        .and_then(Value::as_object)
        .and_then(|hb| json_non_empty_str(hb.get("thread_id")));
    let history_base_id = raw_base.map(|raw| parse_uuid(raw).unwrap_or_else(|| raw.to_string()));

    let continuation = if leading_id.is_some() && leading_id == thread_id.as_deref() {
        payload.get("history_mode").and_then(Value::as_str) == Some("paginated")
            || history_base_id.is_some()
            || matches!(parent, ParentResolution::Parent { .. })
    } else {
        history_base_id.is_some() && history_base_id == thread_id
    };
    if continuation {
        parent = ParentResolution::Continuation;
    }

    if let ParentResolution::Parent { id: raw_parent } = parent {
        match parse_uuid(&raw_parent) {
            None => {
                parent = ParentResolution::Deferred {
                    reason: format!("its parent id {raw_parent} is no UUID"),
                };
            }
            Some(id) if id == rollout_id => {
                parent = ParentResolution::Deferred {
                    reason: "it names itself as parent".to_string(),
                };
            }
            Some(id) => {
                parent = ParentResolution::Parent { id };
            }
        }
    }

    let is_parent = matches!(parent, ParentResolution::Parent { .. });
    state.thread_id = thread_id;
    state.project = json_non_empty_str(payload.get("cwd")).map(str::to_string);
    state.parent = parent;
    state.history_base_id = history_base_id;
    state.replay = if is_parent {
        Some(ReplayState { open: true, pos: 0 })
    } else {
        None
    };
}

struct TokenEvent {
    sig: String,
    delta: Tokens,
    n: Option<u64>,
    model: String,
    at: i64,
    replay: bool,
}

struct UsageEvent {
    key: String,
    delta: Tokens,
    model: String,
    at: i64,
    trigger: usize,
}

/// Single-use scan state held on a `NativeUsageReader` while JS resolves a
/// fork's parent signatures, avoiding re-reads and raw-event N-API round-trips.
pub(crate) struct PendingCodexReplay {
    rollout_id: String,
    agent_id: String,
    state: RolloutState,
    tokens: Vec<TokenEvent>,
    usage: Vec<UsageEvent>,
    size: u64,
    mtime_ns: i128,
    offset: u64,
    tail: Option<u32>,
    resumed: bool,
}

pub(crate) enum CodexRolloutOutcome {
    Done(NativeCodexRolloutResult),
    NeedsReplay {
        result: NativeCodexRolloutResult,
        pending: Box<PendingCodexReplay>,
    },
}

fn to_row(
    key: String,
    delta: Tokens,
    model: String,
    at: i64,
    session_id: &str,
    project: Option<&str>,
    agent_id: &str,
) -> NativeUsageRow {
    NativeUsageRow {
        key,
        source: "log".to_string(),
        agent_id: agent_id.to_string(),
        session_id: Some(session_id.to_string()),
        project: project.map(str::to_string),
        model,
        at: at as f64,
        input: delta
            .input
            .saturating_sub(delta.cached)
            .saturating_sub(delta.cache_write) as f64,
        output: delta.output as f64,
        reasoning: None,
        cache_read: delta.cached as f64,
        cache_write: delta.cache_write as f64,
        cache_write_hour: 0.0,
        turn: 0,
        cost: None,
        copied: None,
    }
}

fn empty_result(status: &str) -> NativeCodexRolloutResult {
    NativeCodexRolloutResult {
        status: status.to_string(),
        rows: Vec::new(),
        size: 0.0,
        mtime_ns: "0".to_string(),
        offset: 0.0,
        tail: None,
        state_json: None,
        resumed: false,
        defer_reason: None,
        defer_deps: None,
        thread_id: None,
        history_base_id: None,
        parent_id: None,
        cutoff: None,
    }
}

enum StepSignal {
    Continue,
    NeedsBaseline,
}

fn set_model(
    state: &mut RolloutState,
    tokens: &mut [TokenEvent],
    usage: &mut [UsageEvent],
    raw: Option<&Value>,
) {
    let Some(Value::String(s)) = raw else {
        return;
    };
    let normalized = normalize_model(Some(s.trim()));
    if normalized.is_empty() {
        return;
    }
    let was_empty = state.model.is_empty();
    state.model = normalized.clone();
    if !was_empty {
        return;
    }
    for event in tokens.iter_mut() {
        if event.model.is_empty() {
            event.model = normalized.clone();
        }
    }
    for event in usage.iter_mut() {
        if event.model.is_empty() {
            event.model = normalized.clone();
        }
    }
    if let Some(ref mut pending) = state.pending
        && pending.model.is_empty()
    {
        pending.model = normalized;
    }
}

#[allow(clippy::too_many_arguments)]
fn process_record(
    value: &Map<String, Value>,
    end: u64,
    state: &mut RolloutState,
    tokens: &mut Vec<TokenEvent>,
    usage: &mut Vec<UsageEvent>,
    rollout_id: &str,
    leading_id: Option<&str>,
    fallback_at: i64,
    baseline_resolved: bool,
    baseline: Option<Tokens>,
) -> StepSignal {
    let time = value
        .get("timestamp")
        .and_then(Value::as_str)
        .and_then(parse_rfc3339_ns);
    let at = match time {
        Some(ns) => {
            let ms = (ns / 1_000_000) as i64;
            state.last_at = Some(ms);
            ms
        }
        None => state.last_at.unwrap_or(fallback_at),
    };
    let payload = value.get("payload").and_then(Value::as_object);
    match value.get("type").and_then(Value::as_str) {
        Some("session_meta") => {
            if !state.meta_seen {
                read_meta(state, value, rollout_id, leading_id);
            }
            if let Some(p) = payload {
                let raw_model = if let Some(info) = p.get("info").and_then(Value::as_object) {
                    first_present(&[(p, "model"), (info, "model")])
                } else {
                    p.get("model")
                };
                set_model(state, tokens, usage, raw_model);
            }
        }
        Some("turn_context") => {
            if let Some(p) = payload {
                let raw_model = if p.contains_key("model") {
                    p.get("model")
                } else {
                    p.get("info")
                        .and_then(Value::as_object)
                        .and_then(|info| info.get("model"))
                };
                set_model(state, tokens, usage, raw_model);
            }
        }
        Some("token_usage_record") => {
            state.pending = None;
            if let Some(p) = payload
                && let Some(used) = read_tokens(p.get("usage"))
                && !used.is_zero()
            {
                let response_id = p.get("response_id").and_then(Value::as_str).unwrap_or("");
                let key = if !response_id.is_empty() {
                    format!("codex:usage:{response_id}")
                } else {
                    format!("codex:usage:{rollout_id}:{end}")
                };
                state.pending = Some(PendingUsage {
                    key,
                    usage: used,
                    at,
                    model: state.model.clone(),
                });
            }
        }
        Some("event_msg") => {
            let Some(p) = payload else {
                return StepSignal::Continue;
            };
            match p.get("type").and_then(Value::as_str) {
                Some("thread_settings_applied") => {
                    let raw_model = p
                        .get("thread_settings")
                        .and_then(Value::as_object)
                        .and_then(|ts| ts.get("model"));
                    set_model(state, tokens, usage, raw_model);
                }
                Some("token_count") => {
                    let Some(info) = p.get("info").and_then(Value::as_object) else {
                        return StepSignal::Continue;
                    };
                    let Some(sig) = signature(info) else {
                        return StepSignal::Continue;
                    };
                    let raw_model =
                        first_present(&[(info, "model"), (info, "model_name"), (p, "model")]);
                    set_model(state, tokens, usage, raw_model);

                    let source = p
                        .get("rate_limits")
                        .and_then(Value::as_object)
                        .and_then(|rl| json_non_empty_str(rl.get("limit_id")))
                        .unwrap_or("")
                        .to_string();
                    let total = read_tokens(info.get("total_token_usage"));
                    let last = read_tokens(info.get("last_token_usage"));
                    let pending = state.pending.take();

                    if let Some(pend) = pending
                        && let Some(last_tok) = last
                        && last_tok.is_zero()
                    {
                        let delta = pend.usage.clamp();
                        if delta.counts() {
                            usage.push(UsageEvent {
                                key: pend.key,
                                delta,
                                model: pend.model,
                                at: pend.at,
                                trigger: tokens.len(),
                            });
                        }
                    }

                    if total.is_none() && last.is_none() {
                        return StepSignal::Continue;
                    }

                    let repeat = total.is_some()
                        && (state.by_source.get(&source).map(String::as_str) == Some(sig.as_str())
                            || state.previous.as_deref() == Some(sig.as_str()));
                    if total.is_some() {
                        state.by_source.insert(source, sig.clone());
                    }
                    state.previous = Some(sig.clone());

                    let mut delta = Tokens::ZERO;
                    if !repeat && let Some(last_tok) = last {
                        delta = last_tok;
                    } else if !repeat && let Some(total_tok) = total {
                        if matches!(state.parent, ParentResolution::Continuation)
                            && state.high_water.is_none()
                        {
                            if !baseline_resolved {
                                return StepSignal::NeedsBaseline;
                            }
                            if let Some(base) = baseline
                                && total_tok.input >= base.input
                            {
                                state.high_water = Some(base);
                            }
                        }
                        delta = Tokens::difference(state.high_water, total_tok);
                    }

                    if let Some(total_tok) = total {
                        state.high_water = Some(match state.high_water {
                            Some(hw) => Tokens::highest(hw, total_tok),
                            None => total_tok,
                        });
                    }

                    let clamped = delta.clamp();
                    let counted = clamped.counts();
                    if counted {
                        state.n = state.n.saturating_add(1);
                    }
                    tokens.push(TokenEvent {
                        sig,
                        delta: clamped,
                        n: counted.then_some(state.n),
                        model: state.model.clone(),
                        at,
                        replay: false,
                    });
                }
                _ => {}
            }
        }
        _ => {}
    }
    StepSignal::Continue
}

/// Marks the fork's events that replay its parent's, in order, up to the first that does not.
fn match_replay(
    tokens: &mut [TokenEvent],
    parent: &[String],
    replay: &mut ReplayState,
    cancelled: &AtomicBool,
) -> std::result::Result<(), UsageError> {
    for (idx, event) in tokens.iter_mut().enumerate() {
        if idx & 0x3ff == 0 && cancelled.load(Ordering::Acquire) {
            return Err(UsageError::Cancelled);
        }
        let found = parent
            .get(replay.pos..)
            .and_then(|slice| slice.iter().position(|sig| sig == &event.sig));
        match found {
            Some(rel) => {
                replay.pos += rel + 1;
                event.replay = true;
            }
            None => {
                replay.open = false;
                return Ok(());
            }
        }
    }
    Ok(())
}

/// Shared row generation and unmodeled backfill used by both normal rollouts
/// and forks after replay matching.
fn finalize_rollout(
    mut pending: PendingCodexReplay,
) -> std::result::Result<NativeCodexRolloutResult, UsageError> {
    let session_id = pending
        .state
        .thread_id
        .as_deref()
        .unwrap_or(pending.rollout_id.as_str())
        .to_string();
    let project = pending.state.project.clone();
    let mut rows: Vec<NativeUsageRow> = Vec::new();

    if !pending.state.model.is_empty()
        && let Some(prev_unmodeled) = pending.state.unmodeled.take()
    {
        for item in prev_unmodeled {
            rows.push(to_row(
                item.key,
                item.delta,
                pending.state.model.clone(),
                item.at,
                &session_id,
                project.as_deref(),
                &pending.agent_id,
            ));
        }
    }

    let mut still_unmodeled = pending.state.unmodeled.take().unwrap_or_default();
    for ev in &mut pending.tokens {
        if let Some(n) = ev.n
            && !ev.replay
        {
            let key = format!("codex:{}:{n}", pending.rollout_id);
            let model = std::mem::take(&mut ev.model);
            if model.is_empty() {
                still_unmodeled.push(UnmodeledRow {
                    key: key.clone(),
                    delta: ev.delta,
                    at: ev.at,
                });
            }
            rows.push(to_row(
                key,
                ev.delta,
                model,
                ev.at,
                &session_id,
                project.as_deref(),
                &pending.agent_id,
            ));
        }
    }
    for ev in pending.usage {
        if !pending.tokens.get(ev.trigger).is_some_and(|t| t.replay) {
            if ev.model.is_empty() {
                still_unmodeled.push(UnmodeledRow {
                    key: ev.key.clone(),
                    delta: ev.delta,
                    at: ev.at,
                });
            }
            rows.push(to_row(
                ev.key,
                ev.delta,
                ev.model,
                ev.at,
                &session_id,
                project.as_deref(),
                &pending.agent_id,
            ));
        }
    }

    pending.state.unmodeled = if still_unmodeled.is_empty() {
        None
    } else {
        Some(still_unmodeled)
    };

    let state_json = serde_json::to_string(&pending.state)
        .map_err(|_| UsageError::Processing("Could not encode Codex rollout state"))?;

    Ok(NativeCodexRolloutResult {
        status: "ok".to_string(),
        rows,
        size: pending.size as f64,
        mtime_ns: pending.mtime_ns.to_string(),
        offset: pending.offset as f64,
        tail: pending.tail,
        state_json: Some(state_json),
        resumed: pending.resumed,
        defer_reason: None,
        defer_deps: None,
        thread_id: pending.state.thread_id,
        history_base_id: pending.state.history_base_id,
        parent_id: None,
        cutoff: pending.state.cutoff,
    })
}

pub(crate) fn finish_codex_replay_sync(
    mut pending: PendingCodexReplay,
    parent_signatures: Vec<String>,
    cancelled: &AtomicBool,
) -> std::result::Result<NativeCodexRolloutResult, UsageError> {
    if cancelled.load(Ordering::Acquire) {
        return Err(UsageError::Cancelled);
    }
    let Some(replay) = pending.state.replay.as_mut() else {
        return Err(UsageError::InvalidArg(
            "Invalid Codex fork replay state".to_string(),
        ));
    };
    if !replay.open {
        return Err(UsageError::InvalidArg(
            "Codex fork replay is already closed".to_string(),
        ));
    }
    match_replay(&mut pending.tokens, &parent_signatures, replay, cancelled)?;
    if cancelled.load(Ordering::Acquire) {
        return Err(UsageError::Cancelled);
    }
    finalize_rollout(pending)
}

pub(crate) fn scan_codex_rollout_sync(
    request: NativeCodexRolloutRequest,
    cancelled: &AtomicBool,
) -> std::result::Result<CodexRolloutOutcome, UsageError> {
    let parsed_state = restore_state(request.cursor_state.as_deref());
    let cursor = if parsed_state.is_some() {
        parse_optional_cursor(request.cursor_offset, request.cursor_tail)?
    } else {
        None
    };
    let max_inflated = parse_max_inflated(request.max_inflated)?;
    let baseline_resolved = request.continuation_baseline_resolved.unwrap_or(false);
    let baseline = request
        .continuation_baseline
        .as_ref()
        .map(Tokens::from_napi);

    let finders = WantedFinders::new();
    let mut state = RolloutState::new();
    let mut fallback_at_ms: i64 = 0;
    let mut tokens: Vec<TokenEvent> = Vec::new();
    let mut usage: Vec<UsageEvent> = Vec::new();

    let stream_res = match stream_log_lines(
        &request.path,
        cursor,
        max_inflated,
        LogEnd::CutAtLimit,
        cancelled,
        |event| match event {
            StreamEvent::Start { meta, resumed } => {
                fallback_at_ms = meta.fallback_at_ms;
                tokens.clear();
                usage.clear();
                state = if resumed {
                    parsed_state.clone().unwrap_or_else(RolloutState::new)
                } else {
                    RolloutState::new()
                };
                Ok(())
            }
            StreamEvent::Line { bytes: line, end } => {
                if !finders.wanted(line) {
                    return Ok(());
                }
                let Some(Value::Object(obj)) = parse_json_line::<Value>(line) else {
                    return Ok(());
                };
                if let StepSignal::NeedsBaseline = process_record(
                    &obj,
                    end,
                    &mut state,
                    &mut tokens,
                    &mut usage,
                    &request.rollout_id,
                    request.leading_id.as_deref(),
                    fallback_at_ms,
                    baseline_resolved,
                    baseline,
                ) {
                    return Err(UsageError::NeedsBaseline);
                }
                Ok(())
            }
            StreamEvent::IncompleteTail(_) => Ok(()),
        },
    ) {
        Ok(res) => res,
        Err(UsageError::NeedsBaseline) => {
            let mut res = empty_result("needs_baseline");
            res.thread_id = state.thread_id;
            res.history_base_id = state.history_base_id;
            return Ok(CodexRolloutOutcome::Done(res));
        }
        Err(err) => return Err(err),
    };

    state.cut = stream_res.cut.then_some(true);
    let billable = !usage.is_empty() || tokens.iter().any(|ev| ev.n.is_some());
    if billable && !state.meta_seen {
        let mut res = empty_result("defer");
        res.defer_reason = Some("it has usage but no session_meta".to_string());
        res.defer_deps = Some(Vec::new());
        return Ok(CodexRolloutOutcome::Done(res));
    }
    if billable && let ParentResolution::Deferred { ref reason } = state.parent {
        let mut res = empty_result("defer");
        res.defer_reason = Some(reason.clone());
        res.defer_deps = Some(vec![
            state.thread_id.clone().unwrap_or_default(),
            state.history_base_id.clone().unwrap_or_default(),
        ]);
        return Ok(CodexRolloutOutcome::Done(res));
    }

    let pending = PendingCodexReplay {
        rollout_id: request.rollout_id,
        agent_id: request.agent_id,
        state,
        tokens,
        usage,
        size: stream_res.meta.size,
        mtime_ns: stream_res.meta.mtime_ns,
        offset: stream_res.offset,
        tail: stream_res.tail,
        resumed: stream_res.resumed,
    };

    if let ParentResolution::Parent { ref id } = pending.state.parent
        && pending.state.replay.as_ref().is_some_and(|r| r.open)
        && !pending.tokens.is_empty()
    {
        let Some(ref cutoff) = pending.state.cutoff else {
            let mut res = empty_result("defer");
            res.defer_reason = Some("the fork has no session_meta time".to_string());
            res.defer_deps = Some(Vec::new());
            return Ok(CodexRolloutOutcome::Done(res));
        };
        let mut result = empty_result("needs_replay");
        result.parent_id = Some(id.clone());
        result.cutoff = Some(cutoff.clone());
        return Ok(CodexRolloutOutcome::NeedsReplay {
            result,
            pending: Box::new(pending),
        });
    }

    Ok(CodexRolloutOutcome::Done(finalize_rollout(pending)?))
}

// ---------------------------------------------------------------------------
// Parent timeline scanner (exact parity with `codex.ts::loadTimeline`)
// ---------------------------------------------------------------------------

struct TimelineAcc {
    events: Vec<NativeCodexTimelineEvent>,
    max_at: Option<i128>,
    untimed: bool,
    high_water: Option<Tokens>,
}

impl TimelineAcc {
    fn reach(&mut self, at: Option<i128>) {
        if let Some(ns) = at
            && self.max_at.is_none_or(|prev| ns > prev)
        {
            self.max_at = Some(ns);
        }
    }

    fn add_line(&mut self, line: &[u8], strict: bool) {
        if !strict
            && let Some(env) = envelope(line)
            && (env.kind != b"event_msg" || env.event.is_some_and(|ev| ev != b"token_count"))
        {
            let at = env
                .timestamp
                .and_then(|ts| std::str::from_utf8(ts).ok())
                .and_then(parse_rfc3339_ns);
            self.reach(at);
            return;
        }
        let Some(Value::Object(value)) = parse_json_line::<Value>(line) else {
            return;
        };
        let at = value
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(parse_rfc3339_ns);
        self.reach(at);
        let Some(payload) = value.get("payload").and_then(Value::as_object) else {
            return;
        };
        if value.get("type").and_then(Value::as_str) != Some("event_msg")
            || payload.get("type").and_then(Value::as_str) != Some("token_count")
        {
            return;
        }
        let Some(info) = payload.get("info").and_then(Value::as_object) else {
            return;
        };
        let Some(sig) = signature(info) else {
            return;
        };
        let Some(ns) = at else {
            self.untimed = true;
            return;
        };
        self.events.push(NativeCodexTimelineEvent {
            at_ns: ns.to_string(),
            sig,
        });
        if let Some(total) = read_tokens(info.get("total_token_usage")) {
            self.high_water = Some(match self.high_water {
                Some(hw) => Tokens::highest(hw, total),
                None => total,
            });
        }
    }
}

pub(crate) fn scan_codex_timeline_sync(
    request: NativeCodexTimelineRequest,
    cancelled: &AtomicBool,
) -> std::result::Result<NativeCodexTimelineResult, UsageError> {
    let max_inflated = parse_max_inflated(request.max_inflated)?;
    let mut acc = TimelineAcc {
        events: Vec::new(),
        max_at: None,
        untimed: false,
        high_water: None,
    };

    stream_log_lines(
        &request.path,
        None,
        max_inflated,
        LogEnd::IncludeTail,
        cancelled,
        |event| {
            match event {
                StreamEvent::Start { .. } => {}
                StreamEvent::Line { bytes, .. } => acc.add_line(bytes, false),
                StreamEvent::IncompleteTail(tail) => acc.add_line(tail, true),
            }
            Ok(())
        },
    )?;

    Ok(NativeCodexTimelineResult {
        events: acc.events,
        max_at_ns: acc.max_at.map(|ns| ns.to_string()),
        untimed: acc.untimed,
        high_water: acc.high_water.map(Tokens::into_napi),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(suffix: &str) -> std::path::PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!(
            "kettu-codex-test-{}-{}{suffix}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        p
    }

    #[test]
    fn handles_running_totals_repeat_dedup_unmodeled_backfill_and_zst_resume() {
        let rid = "11111111-1111-1111-1111-111111111111";
        let path = temp_file(".jsonl.zst");

        let meta = format!(
            r#"{{"timestamp":"2026-12-18T10:00:00.000Z","type":"session_meta","payload":{{"id":"{rid}","cwd":"/repo/codex"}}}}"#
        );
        // First token_count arrives before turn_context (unmodeled), with total only.
        let tc1 = r#"{"timestamp":"2026-12-18T10:00:01.000Z","type":"event_msg","payload":{"type":"token_count","rate_limits":{"limit_id":"lane-a"},"info":{"total_token_usage":{"input_tokens":1000,"cached_input_tokens":200,"output_tokens":100}}}}"#;
        // Repeated snapshot on another rate_limits lane must be deduplicated.
        let tc1_dup = r#"{"timestamp":"2026-12-18T10:00:02.000Z","type":"event_msg","payload":{"type":"token_count","rate_limits":{"limit_id":"lane-b"},"info":{"total_token_usage":{"input_tokens":1000,"cached_input_tokens":200,"output_tokens":100}}}}"#;
        // Second scan appends turn_context + remote compaction token_usage_record + zero last_token_usage.
        let turn_ctx = r#"{"timestamp":"2026-12-18T10:00:03.000Z","type":"turn_context","payload":{"model":"openai/gpt-5.4-2026-03-05"}}"#;
        let compaction = r#"{"timestamp":"2026-12-18T10:00:04.000Z","type":"token_usage_record","payload":{"response_id":"resp-9","usage":{"input_tokens":300,"cached_input_tokens":50,"output_tokens":40}}}"#;
        let tc2 = r#"{"timestamp":"2026-12-18T10:00:05.000Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1000,"cached_input_tokens":200,"output_tokens":100},"last_token_usage":{"input_tokens":0,"cached_input_tokens":0,"output_tokens":0}}}}"#;

        let part1 = format!("{meta}\n{tc1}\n{tc1_dup}\n");
        std::fs::write(
            &path,
            zstd::stream::encode_all(part1.as_bytes(), 0).unwrap(),
        )
        .unwrap();

        let cancelled = AtomicBool::new(false);
        let CodexRolloutOutcome::Done(r1) = scan_codex_rollout_sync(
            NativeCodexRolloutRequest {
                path: path.to_string_lossy().into_owned(),
                agent_id: "codex".to_string(),
                rollout_id: rid.to_string(),
                leading_id: None,
                cursor_offset: None,
                cursor_tail: None,
                cursor_state: None,
                continuation_baseline_resolved: None,
                continuation_baseline: None,
                max_inflated: None,
            },
            &cancelled,
        )
        .unwrap() else {
            panic!("expected normal Done result");
        };
        assert_eq!(r1.status, "ok");
        assert_eq!(r1.rows.len(), 1);
        assert_eq!(r1.rows[0].key, format!("codex:{rid}:1"));
        assert_eq!(r1.rows[0].model, "");
        assert_eq!(r1.rows[0].input, 800.0);
        assert_eq!(r1.rows[0].cache_read, 200.0);
        assert_eq!(r1.rows[0].output, 100.0);

        let full = format!("{part1}{turn_ctx}\n{compaction}\n{tc2}\n");
        std::fs::write(&path, zstd::stream::encode_all(full.as_bytes(), 0).unwrap()).unwrap();

        let CodexRolloutOutcome::Done(r2) = scan_codex_rollout_sync(
            NativeCodexRolloutRequest {
                path: path.to_string_lossy().into_owned(),
                agent_id: "codex".to_string(),
                rollout_id: rid.to_string(),
                leading_id: None,
                cursor_offset: Some(r1.offset),
                cursor_tail: r1.tail,
                cursor_state: r1.state_json,
                continuation_baseline_resolved: None,
                continuation_baseline: None,
                max_inflated: None,
            },
            &cancelled,
        )
        .unwrap() else {
            panic!("expected normal Done result on resume");
        };
        assert_eq!(r2.status, "ok");
        assert!(r2.resumed);
        // Row 0 is the backfilled unmodeled row; Row 1 is the remote compaction usage record.
        assert_eq!(r2.rows.len(), 2);
        assert_eq!(r2.rows[0].key, format!("codex:{rid}:1"));
        assert_eq!(r2.rows[0].model, "gpt-5.4");
        assert_eq!(r2.rows[1].key, "codex:usage:resp-9");
        assert_eq!(r2.rows[1].model, "gpt-5.4");
        assert_eq!(r2.rows[1].input, 250.0);
        assert_eq!(r2.rows[1].cache_read, 50.0);
        assert_eq!(r2.rows[1].output, 40.0);

        let tl = scan_codex_timeline_sync(
            NativeCodexTimelineRequest {
                path: path.to_string_lossy().into_owned(),
                max_inflated: None,
            },
            &cancelled,
        )
        .unwrap();
        assert!(!tl.untimed);
        assert_eq!(tl.events.len(), 3);
        assert_eq!(tl.high_water.as_ref().map(|t| t.input), Some(1000.0));

        // Non-ASCII / Chinese strings in parse_uuid never panic on char boundary slicing.
        assert_eq!(parse_uuid("中文项目标识测试"), None);
        assert_eq!(
            parse_uuid("URN:UUID:11111111111111111111111111111111"),
            Some("11111111-1111-1111-1111-111111111111".to_string())
        );

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn matches_fork_replay_and_backfills_unmodeled_in_rust() {
        let parent_id = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";
        let fork_id = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb";
        let path = temp_file(".jsonl");

        let meta = format!(
            r#"{{"timestamp":"2026-12-18T10:00:02.000000000Z","type":"session_meta","payload":{{"id":"{fork_id}","forked_from_id":"{parent_id}","cwd":"/repo/codex"}}}}"#
        );
        let replay_tc1 = r#"{"timestamp":"2026-12-18T10:00:02.001Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1000,"cached_input_tokens":200,"output_tokens":100}}}}"#;
        let replay_usage = r#"{"timestamp":"2026-12-18T10:00:02.002Z","type":"token_usage_record","payload":{"response_id":"resp-replayed","usage":{"input_tokens":200,"cached_input_tokens":0,"output_tokens":20}}}"#;
        let replay_tc2 = r#"{"timestamp":"2026-12-18T10:00:02.003Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1000,"cached_input_tokens":200,"output_tokens":100},"last_token_usage":{"input_tokens":0,"cached_input_tokens":0,"output_tokens":0}}}}"#;
        let new_unmodeled = r#"{"timestamp":"2026-12-18T10:00:03.000Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1500,"cached_input_tokens":300,"output_tokens":220},"last_token_usage":{"input_tokens":500,"cached_input_tokens":100,"output_tokens":120}}}}"#;
        let new_usage = r#"{"timestamp":"2026-12-18T10:00:04.000Z","type":"token_usage_record","payload":{"response_id":"resp-fork","usage":{"input_tokens":120,"cached_input_tokens":20,"output_tokens":10}}}"#;
        let new_zero_tc = r#"{"timestamp":"2026-12-18T10:00:04.500Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1500,"cached_input_tokens":300,"output_tokens":220},"last_token_usage":{"input_tokens":0,"cached_input_tokens":0,"output_tokens":0}}}}"#;
        let turn_ctx = r#"{"timestamp":"2026-12-18T10:00:05.000Z","type":"turn_context","payload":{"model":"gpt-5.4"}}"#;

        let parent_sigs = vec![
            "1000,200,100,,/-".to_string(),
            "1000,200,100,,/0,0,0,,".to_string(),
        ];

        // Scan 1: only first replayed event -> replay stays open at pos 1, 0 rows emitted.
        let part1 = format!("{meta}\n{replay_tc1}\n");
        std::fs::write(&path, &part1).unwrap();
        let cancelled = AtomicBool::new(false);
        let CodexRolloutOutcome::NeedsReplay {
            result: handoff1,
            pending: pending1,
        } = scan_codex_rollout_sync(
            NativeCodexRolloutRequest {
                path: path.to_string_lossy().into_owned(),
                agent_id: "codex".to_string(),
                rollout_id: fork_id.to_string(),
                leading_id: None,
                cursor_offset: None,
                cursor_tail: None,
                cursor_state: None,
                continuation_baseline_resolved: None,
                continuation_baseline: None,
                max_inflated: None,
            },
            &cancelled,
        )
        .unwrap()
        else {
            panic!("expected NeedsReplay on scan 1");
        };
        assert_eq!(handoff1.status, "needs_replay");
        assert_eq!(handoff1.parent_id.as_deref(), Some(parent_id));
        let done1 = finish_codex_replay_sync(*pending1, parent_sigs.clone(), &cancelled).unwrap();
        assert_eq!(done1.status, "ok");
        assert!(done1.rows.is_empty());

        // Scan 2: second replayed event (with replayed compaction usage) + new unmodeled fork turn + new compaction usage.
        let part2 = format!(
            "{part1}{replay_usage}\n{replay_tc2}\n{new_unmodeled}\n{new_usage}\n{new_zero_tc}\n"
        );
        std::fs::write(&path, &part2).unwrap();
        let CodexRolloutOutcome::NeedsReplay {
            pending: pending2, ..
        } = scan_codex_rollout_sync(
            NativeCodexRolloutRequest {
                path: path.to_string_lossy().into_owned(),
                agent_id: "codex".to_string(),
                rollout_id: fork_id.to_string(),
                leading_id: None,
                cursor_offset: Some(done1.offset),
                cursor_tail: done1.tail,
                cursor_state: done1.state_json,
                continuation_baseline_resolved: None,
                continuation_baseline: None,
                max_inflated: None,
            },
            &cancelled,
        )
        .unwrap()
        else {
            panic!("expected NeedsReplay on scan 2");
        };
        let done2 = finish_codex_replay_sync(*pending2, parent_sigs, &cancelled).unwrap();
        assert_eq!(done2.status, "ok");
        assert!(done2.resumed);
        // Replayed token + resp-replayed must be excluded; new unmodeled turn + resp-fork emitted.
        assert_eq!(done2.rows.len(), 2);
        assert_eq!(done2.rows[0].key, format!("codex:{fork_id}:2"));
        assert_eq!(done2.rows[0].model, "");
        assert_eq!(done2.rows[0].input, 400.0);
        assert_eq!(done2.rows[1].key, "codex:usage:resp-fork");
        assert_eq!(done2.rows[1].model, "");
        assert_eq!(done2.rows[1].input, 100.0);

        // Scan 3: turn_context arrives; replay is now closed so normal Done path backfills both unmodeled rows.
        let part3 = format!("{part2}{turn_ctx}\n");
        std::fs::write(&path, &part3).unwrap();
        let CodexRolloutOutcome::Done(done3) = scan_codex_rollout_sync(
            NativeCodexRolloutRequest {
                path: path.to_string_lossy().into_owned(),
                agent_id: "codex".to_string(),
                rollout_id: fork_id.to_string(),
                leading_id: None,
                cursor_offset: Some(done2.offset),
                cursor_tail: done2.tail,
                cursor_state: done2.state_json,
                continuation_baseline_resolved: None,
                continuation_baseline: None,
                max_inflated: None,
            },
            &cancelled,
        )
        .unwrap() else {
            panic!("expected Done on scan 3 once replay is closed");
        };
        assert_eq!(done3.status, "ok");
        assert_eq!(done3.rows.len(), 2);
        assert_eq!(done3.rows[0].key, format!("codex:{fork_id}:2"));
        assert_eq!(done3.rows[0].model, "gpt-5.4");
        assert_eq!(done3.rows[1].key, "codex:usage:resp-fork");
        assert_eq!(done3.rows[1].model, "gpt-5.4");

        let _ = std::fs::remove_file(&path);
    }
}
