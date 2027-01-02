//! Codex rollout JSONL/zstd discovery, running-total delta decoding, fork timeline replay,
//! and paginated continuation baseline resolution for local desktop usage sync.
//! Mirrors `native/host-kernel/src/usage_records/codex.rs` and `usage_stats/discovery.rs`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use memchr::memmem::Finder;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::super::db::{FileCursor, FileCursorInput, UsageRowInput, UsageStore};
use super::super::pricing::normalize_model;
use super::stream::{
    CursorCheck, DEFAULT_MAX_INFLATED, StreamEvent, file_mtime_ns, json_non_empty_str,
    json_non_neg_safe_int, parse_json_line, parse_rfc3339_ns, stream_log_lines,
};

const STATE_VERSION: u32 = 2;
const HEAD_BYTES: usize = 512;
const PAYLOAD_KEY: &[u8] = b"\"payload\":";
const CODEX_SESSION_LEVELS: usize = 3;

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

    fn is_zero(self) -> bool {
        self.input == 0 && self.cached == 0 && self.cache_write == 0 && self.output == 0
    }

    fn counts(self) -> bool {
        self.input != 0 || self.cached != 0 || self.output != 0
    }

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
    let parsed: RolloutState = serde_json::from_str(raw?).ok()?;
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

struct Envelope<'a> {
    kind: &'a [u8],
    event: Option<&'a [u8]>,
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
    Some(Envelope { kind, event })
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

fn is_uuid_36(s: &str) -> bool {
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
    is_uuid_36(id).then(|| id.to_ascii_lowercase())
}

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
    ParentResolution::Parent { id: id.to_owned() }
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
    let thread_id = raw_id.map(|raw| parse_uuid(raw).unwrap_or_else(|| raw.to_owned()));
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
    let history_base_id = raw_base.map(|raw| parse_uuid(raw).unwrap_or_else(|| raw.to_owned()));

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
                    reason: "it names itself as parent".to_owned(),
                };
            }
            Some(id) => {
                parent = ParentResolution::Parent { id };
            }
        }
    }

    let is_parent = matches!(parent, ParentResolution::Parent { .. });
    state.thread_id = thread_id;
    state.project = json_non_empty_str(payload.get("cwd")).map(str::to_owned);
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

fn to_row(
    key: String,
    delta: Tokens,
    model: String,
    at: i64,
    session_id: &str,
    project: Option<&str>,
    agent_id: &str,
) -> UsageRowInput {
    UsageRowInput {
        key,
        source: "log".to_owned(),
        agent_id: agent_id.to_owned(),
        session_id: Some(session_id.to_owned()),
        project: project.map(str::to_owned),
        model,
        at,
        input: delta
            .input
            .saturating_sub(delta.cached)
            .saturating_sub(delta.cache_write) as i64,
        output: delta.output as i64,
        reasoning: None,
        cache_read: delta.cached as i64,
        cache_write: delta.cache_write as i64,
        cache_write_1h: 0,
        turn: 0,
        model_turn: None,
        cost: None,
        copied: false,
        usage_unknown: false,
    }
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
    let normalized = normalize_model(s.trim());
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

enum StepSignal {
    Continue,
    NeedsBaseline,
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
                        .to_owned();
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

fn match_replay(tokens: &mut [TokenEvent], parent: &[String], replay: &mut ReplayState) {
    for event in tokens.iter_mut() {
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
                return;
            }
        }
    }
}

struct RolloutWork {
    rollout_id: String,
    agent_id: String,
    state: RolloutState,
    tokens: Vec<TokenEvent>,
    usage: Vec<UsageEvent>,
    size: u64,
    mtime_ns: i128,
    offset: u64,
    tail: Option<u32>,
}

// Keep the same cursor when Codex compresses or archives a rollout.
fn rollout_cursor_id(agent_id: &str, name: &str) -> String {
    if agent_id == "codex" {
        name.to_owned()
    } else {
        format!("{agent_id}:{name}")
    }
}

fn finalize_rollout(
    mut work: RolloutWork,
    name: &str,
) -> Option<(Vec<UsageRowInput>, FileCursorInput)> {
    let session_id = work
        .state
        .thread_id
        .as_deref()
        .unwrap_or(work.rollout_id.as_str())
        .to_owned();
    let project = work.state.project.clone();
    let mut rows = Vec::new();

    if !work.state.model.is_empty()
        && let Some(prev_unmodeled) = work.state.unmodeled.take()
    {
        for item in prev_unmodeled {
            rows.push(to_row(
                item.key,
                item.delta,
                work.state.model.clone(),
                item.at,
                &session_id,
                project.as_deref(),
                &work.agent_id,
            ));
        }
    }

    let mut still_unmodeled = work.state.unmodeled.take().unwrap_or_default();
    for ev in &mut work.tokens {
        if let Some(n) = ev.n
            && !ev.replay
        {
            let key = format!("codex:{}:{n}", work.rollout_id);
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
                &work.agent_id,
            ));
        }
    }
    for ev in work.usage {
        if !work.tokens.get(ev.trigger).is_some_and(|t| t.replay) {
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
                &work.agent_id,
            ));
        }
    }

    work.state.unmodeled = if still_unmodeled.is_empty() {
        None
    } else {
        Some(still_unmodeled)
    };
    let state_json = serde_json::to_string(&work.state).ok()?;
    let cursor = FileCursorInput {
        id: rollout_cursor_id(&work.agent_id, name),
        agent_id: work.agent_id,
        size: work.size,
        mtime_ns: work.mtime_ns,
        offset: work.offset,
        tail: work.tail,
        state: Some(state_json),
    };
    Some((rows, cursor))
}

struct TimelineResult {
    events: Vec<(i128, String)>,
    untimed: bool,
    high_water: Option<Tokens>,
}

fn scan_timeline(path: &str) -> std::io::Result<TimelineResult> {
    let mut events = Vec::new();
    let mut untimed = false;
    let mut high_water: Option<Tokens> = None;

    let mut add_line = |line: &[u8], strict: bool| {
        if !strict
            && let Some(env) = envelope(line)
            && (env.kind != b"event_msg" || env.event.is_some_and(|ev| ev != b"token_count"))
        {
            return;
        }
        let Some(Value::Object(value)) = parse_json_line::<Value>(line) else {
            return;
        };
        let at = value
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(parse_rfc3339_ns);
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
            untimed = true;
            return;
        };
        events.push((ns, sig));
        if let Some(total) = read_tokens(info.get("total_token_usage")) {
            high_water = Some(match high_water {
                Some(hw) => Tokens::highest(hw, total),
                None => total,
            });
        }
    };

    stream_log_lines(
        Path::new(path),
        None,
        DEFAULT_MAX_INFLATED,
        |event| match event {
            StreamEvent::Start { .. } => {}
            StreamEvent::Line { bytes, .. } => add_line(bytes, false),
            StreamEvent::IncompleteTail(tail) => add_line(tail, true),
        },
    )?;

    Ok(TimelineResult {
        events,
        untimed,
        high_water,
    })
}

enum RolloutOutcome {
    Done(Vec<UsageRowInput>, FileCursorInput),
    Defer,
    NeedsBaseline {
        thread_id: Option<String>,
        history_base_id: Option<String>,
    },
    NeedsReplay {
        parent_id: String,
        cutoff_ns: i128,
        work: RolloutWork,
    },
}

fn scan_rollout_once(
    file: &DiscoveredRollout,
    agent_id: &str,
    cursor: Option<&FileCursor>,
    baseline_resolved: bool,
    baseline: Option<Tokens>,
) -> std::io::Result<RolloutOutcome> {
    let parsed_state = restore_state(cursor.and_then(|c| c.state.as_deref()));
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

    let finders = WantedFinders::new();
    let mut state = RolloutState::new();
    let mut fallback_at_ms: i64 = 0;
    let mut tokens: Vec<TokenEvent> = Vec::new();
    let mut usage: Vec<UsageEvent> = Vec::new();
    let mut needs_baseline = false;

    let summary = stream_log_lines(Path::new(&file.path), check, DEFAULT_MAX_INFLATED, |ev| {
        if needs_baseline {
            return;
        }
        match ev {
            StreamEvent::Start { meta, resumed } => {
                fallback_at_ms = meta.fallback_at_ms;
                tokens.clear();
                usage.clear();
                state = if resumed {
                    parsed_state.clone().unwrap_or_else(RolloutState::new)
                } else {
                    RolloutState::new()
                };
            }
            StreamEvent::Line { bytes: line, end } => {
                if !finders.wanted(line) {
                    return;
                }
                let Some(Value::Object(obj)) = parse_json_line::<Value>(line) else {
                    return;
                };
                if let StepSignal::NeedsBaseline = process_record(
                    &obj,
                    end,
                    &mut state,
                    &mut tokens,
                    &mut usage,
                    &file.rollout_id,
                    file.leading_id.as_deref(),
                    fallback_at_ms,
                    baseline_resolved,
                    baseline,
                ) {
                    needs_baseline = true;
                }
            }
            StreamEvent::IncompleteTail(_) => {}
        }
    })?;

    if needs_baseline {
        return Ok(RolloutOutcome::NeedsBaseline {
            thread_id: state.thread_id,
            history_base_id: state.history_base_id,
        });
    }

    state.cut = summary.hit_inflate_limit.then_some(true);
    let billable = !usage.is_empty() || tokens.iter().any(|ev| ev.n.is_some());
    if billable && (!state.meta_seen || matches!(state.parent, ParentResolution::Deferred { .. })) {
        return Ok(RolloutOutcome::Defer);
    }

    let work = RolloutWork {
        rollout_id: file.rollout_id.clone(),
        agent_id: agent_id.to_owned(),
        state,
        tokens,
        usage,
        size: summary.meta.size,
        mtime_ns: summary.meta.mtime_ns,
        offset: summary.offset,
        tail: summary.tail,
    };

    if let ParentResolution::Parent { ref id } = work.state.parent
        && work.state.replay.as_ref().is_some_and(|r| r.open)
        && !work.tokens.is_empty()
    {
        let Some(cutoff_ns) = work
            .state
            .cutoff
            .as_deref()
            .and_then(|c| c.parse::<i128>().ok())
        else {
            return Ok(RolloutOutcome::Defer);
        };
        return Ok(RolloutOutcome::NeedsReplay {
            parent_id: id.clone(),
            cutoff_ns,
            work,
        });
    }

    match finalize_rollout(work, &file.name) {
        Some((rows, next_cursor)) => Ok(RolloutOutcome::Done(rows, next_cursor)),
        None => Ok(RolloutOutcome::Defer),
    }
}

#[derive(Clone)]
struct DiscoveredRollout {
    path: String,
    name: String,
    rollout_id: String,
    leading_id: Option<String>,
    compressed: bool,
    size: u64,
    mtime_ns: i128,
}

fn codex_trailing_id(name: &str) -> Option<String> {
    let stem = name.strip_suffix(".jsonl")?;
    let id = stem.get(stem.len().checked_sub(36)?..)?;
    is_uuid_36(id).then(|| id.to_ascii_lowercase())
}

fn codex_leading_id(name: &str) -> Option<String> {
    let stem = name.strip_suffix(".jsonl")?;
    let bytes = stem.as_bytes();
    if bytes.len() < 73 || bytes[bytes.len() - 37] != b'_' {
        return None;
    }
    let id = stem.get(bytes.len() - 73..bytes.len() - 37)?;
    is_uuid_36(id).then(|| id.to_ascii_lowercase())
}

fn codex_rollout_name(file_name: &str) -> Option<String> {
    let name = file_name.strip_suffix(".zst").unwrap_or(file_name);
    if name.starts_with("rollout-") && name.ends_with(".jsonl") && codex_trailing_id(name).is_some()
    {
        Some(name.to_owned())
    } else {
        None
    }
}

fn walk_codex_dir(dir: &Path, levels: usize, out: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let full = entry.path();
        let is_dir = if ft.is_symlink() {
            fs::metadata(&full).map(|m| m.is_dir()).unwrap_or(false)
        } else {
            ft.is_dir()
        };
        if !is_dir {
            if let Some(name) = entry.file_name().to_str()
                && codex_rollout_name(name).is_some()
            {
                out.push(full.to_string_lossy().into_owned());
            }
            continue;
        }
        if levels > 0 {
            walk_codex_dir(&full, levels - 1, out);
        }
    }
}

fn discover_codex_rollouts(roots: &[String]) -> (bool, bool, Vec<DiscoveredRollout>, Vec<usize>) {
    let mut found_any = false;
    let mut had_error = false;
    let mut files = Vec::new();

    for root in roots {
        let path = Path::new(root);
        match fs::read_dir(path) {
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
        let levels = if path.file_name().and_then(|n| n.to_str()) == Some("archived_sessions") {
            0
        } else {
            CODEX_SESSION_LEVELS
        };
        let mut raw_paths = Vec::new();
        walk_codex_dir(path, levels, &mut raw_paths);
        raw_paths.sort();
        let all: HashSet<String> = raw_paths.iter().cloned().collect();
        for file in raw_paths {
            if let Some(plain) = file.strip_suffix(".zst")
                && all.contains(plain)
            {
                continue;
            }
            let p = Path::new(&file);
            let Ok(meta) = fs::metadata(p) else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let Some(base) = p.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let Some(name) = codex_rollout_name(base) else {
                continue;
            };
            let Some(rollout_id) = codex_trailing_id(&name) else {
                continue;
            };
            let leading_id = codex_leading_id(&name);
            files.push(DiscoveredRollout {
                compressed: file.ends_with(".zst"),
                size: meta.len(),
                mtime_ns: file_mtime_ns(&meta),
                path: file,
                name,
                rollout_id,
                leading_id,
            });
        }
    }

    // One file per rollout name (plain beats compressed, then newer mtime_ns), sorted by path.
    let mut picked: HashMap<&str, (usize, bool, i128)> = HashMap::new();
    for (idx, file) in files.iter().enumerate() {
        match picked.get(file.name.as_str()) {
            None => {
                picked.insert(file.name.as_str(), (idx, file.compressed, file.mtime_ns));
            }
            Some(&(_, other_comp, other_mtime)) => {
                if (other_comp && !file.compressed)
                    || (other_comp == file.compressed && file.mtime_ns > other_mtime)
                {
                    picked.insert(file.name.as_str(), (idx, file.compressed, file.mtime_ns));
                }
            }
        }
    }
    let mut picked_indices: Vec<usize> = picked.into_values().map(|(idx, _, _)| idx).collect();
    picked_indices.sort_by(|&a, &b| files[a].path.cmp(&files[b].path));
    (found_any, had_error, files, picked_indices)
}

fn get_timeline<'a>(
    idx: usize,
    files: &[DiscoveredRollout],
    cache: &'a mut HashMap<usize, Option<TimelineResult>>,
) -> Option<&'a TimelineResult> {
    cache
        .entry(idx)
        .or_insert_with(|| scan_timeline(&files[idx].path).ok())
        .as_ref()
}

/// Scans all discovered Codex rollouts under `roots` (`sessions` / `archived_sessions` / extra).
/// Returns `(found_any, had_error)`.
pub(super) fn scan_codex(
    store: &mut UsageStore,
    agent_id: &str,
    roots: &[String],
    now_ms: i64,
) -> Result<(bool, bool), &'static str> {
    let (found_any, mut had_error, files, picked_indices) = discover_codex_rollouts(roots);
    if !found_any {
        return Ok((false, had_error));
    }

    // Index all picked rollouts by rollout_id and leading_id for fork replay and continuations.
    let mut by_rollout_id: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut by_thread_key: HashMap<&str, Vec<usize>> = HashMap::new();
    for &idx in &picked_indices {
        let f = &files[idx];
        by_rollout_id
            .entry(f.rollout_id.as_str())
            .or_default()
            .push(idx);
        by_thread_key
            .entry(f.rollout_id.as_str())
            .or_default()
            .push(idx);
        if let Some(ref lid) = f.leading_id {
            by_thread_key.entry(lid.as_str()).or_default().push(idx);
        }
    }

    let mut timeline_cache: HashMap<usize, Option<TimelineResult>> = HashMap::new();

    for &idx in &picked_indices {
        let file = &files[idx];
        let cursor = match store.cursor(&rollout_cursor_id(agent_id, &file.name))? {
            Some(c) if c.agent_id == agent_id => Some(c),
            // Early native builds stored absolute paths. Resume those once, then write by name.
            _ => store.cursor(&file.path)?.filter(|c| c.agent_id == agent_id),
        };
        if cursor.as_ref().is_some_and(|c| {
            c.unchanged(file.size, file.mtime_ns) && restore_state(c.state.as_deref()).is_some()
        }) {
            continue;
        }

        let outcome = match scan_rollout_once(file, agent_id, cursor.as_ref(), false, None) {
            Ok(out) => out,
            Err(_) => {
                had_error = true;
                continue;
            }
        };

        let resolved = match outcome {
            RolloutOutcome::Done(rows, next_cursor) => Some((rows, next_cursor)),
            RolloutOutcome::Defer => None,
            RolloutOutcome::NeedsBaseline {
                thread_id,
                history_base_id,
            } => {
                let key = history_base_id
                    .as_deref()
                    .or(thread_id.as_deref())
                    .or(file.leading_id.as_deref());
                let mut best_hw: Option<Tokens> = None;
                if let Some(k) = key
                    && let Some(peers) = by_thread_key.get(k)
                {
                    for &peer_idx in peers {
                        if peer_idx == idx || files[peer_idx].path >= file.path {
                            continue;
                        }
                        if let Some(tl) = get_timeline(peer_idx, &files, &mut timeline_cache)
                            && let Some(hw) = tl.high_water
                        {
                            best_hw = Some(match best_hw {
                                Some(prev) => Tokens::highest(prev, hw),
                                None => hw,
                            });
                        }
                    }
                }
                match scan_rollout_once(file, agent_id, cursor.as_ref(), true, best_hw) {
                    Ok(RolloutOutcome::Done(rows, next_cursor)) => Some((rows, next_cursor)),
                    Ok(_) => None,
                    Err(_) => {
                        had_error = true;
                        None
                    }
                }
            }
            RolloutOutcome::NeedsReplay {
                parent_id,
                cutoff_ns,
                mut work,
            } => {
                let parent_indices = by_rollout_id.get(parent_id.as_str()).cloned();
                let mut parent_sigs: Option<Vec<String>> = None;
                if let Some(pidxs) = parent_indices
                    && !pidxs.is_empty()
                {
                    let mut combined: Vec<(i128, String)> = Vec::new();
                    let mut ok = true;
                    for pidx in pidxs {
                        match get_timeline(pidx, &files, &mut timeline_cache) {
                            Some(tl) if !tl.untimed => {
                                combined.extend(
                                    tl.events.iter().filter(|(at, _)| *at <= cutoff_ns).cloned(),
                                );
                            }
                            _ => {
                                ok = false;
                                break;
                            }
                        }
                    }
                    if ok {
                        combined.sort_by_key(|(at, _)| *at);
                        parent_sigs = Some(combined.into_iter().map(|(_, s)| s).collect());
                    }
                }
                if let Some(sigs) = parent_sigs
                    && let Some(replay) = work.state.replay.as_mut()
                    && replay.open
                {
                    match_replay(&mut work.tokens, &sigs, replay);
                    finalize_rollout(work, &file.name)
                } else {
                    None
                }
            }
        };

        if let Some((rows, next_cursor)) = resolved {
            store.write_batch(&rows, Some(&next_cursor), None, now_ms)?;
        }
    }

    Ok((true, had_error))
}

#[cfg(test)]
mod utf8_tests {
    use super::*;

    #[test]
    fn codex_rollout_id_parsers_handle_multibyte_utf8_names() {
        let trailing = format!("a{}.jsonl", "测试".repeat(10));
        let leading = format!("a{}_{}.jsonl", "测试".repeat(10), "记录".repeat(6));
        assert_eq!(codex_trailing_id(&trailing), None);
        assert_eq!(codex_leading_id(&leading), None);
    }
}
