//! Session metadata projections: titles, output speed, prompt queues, pending
//! inter-session tasks, Swarm snapshots/workers, and persisted side-chat history.
//!
//! Matches `native/desktop/preview/protocol.ts`, `side.ts`, `live-sessions.ts`,
//! `src/agent-host/sessions/titles.ts`, `src/agent-host/threads/side-chat.ts`,
//! and `src/shared/swarm.ts`.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};
use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

use crate::desktop::agents::catalog::{harness_of, is_agent_id};
use crate::desktop::files::redact_log_text;

use super::{
    ERR_INVALID_DATA, SPEED_BASIS, is_js_whitespace, is_valid_sha256_hex, json_finite_nonneg_f64,
    json_finite_pos_f64, json_safe_nonneg_i64, json_safe_pos_i64, slice_utf16_safe,
    strip_legacy_bot_context, trim_js, utf16_len,
};

const MAX_PROMPT_UNITS: usize = 256 * 1024;
const TITLE_LENGTH_CHARS: usize = 60;

// Inter-session queue projection constants (matching src/shared/thread.ts & protocol.ts).
const PENDING_INTER_SESSION_SUMMARY_CHARS: usize = 240;
const MAX_WIRE_INTER_SESSION_TASKS: usize = 50;
const MAX_INTER_SESSION_TEXT_CHARS: usize = 240;
const MAX_INTER_SESSION_LABEL_CHARS: usize = 120;
const MAX_ENTRY_ID_CHARS: usize = 256;

// Swarm display projection constants (matching protocol.ts & src/shared/swarm.ts).
const DEFAULT_SWARM_CHANNEL: &str = "general";
const MAX_SWARM_TITLE: usize = 160;
const MAX_SWARM_GOAL: usize = 280;
const MAX_SWARM_NAME: usize = 64;
const MAX_SWARM_MODEL: usize = 80;
const MAX_SWARM_SUMMARY: usize = 240;
const MAX_SWARM_POST_TEXT: usize = 1_200;
const MAX_SWARM_MEMBERS: usize = 48;
const MAX_SWARM_POSTS: usize = 120;
const MAX_SWARM_CHANNELS: usize = 24;
const MAX_SWARM_STREAMS: usize = 24;
const MAX_SWARM_STREAM_MEMBERS: usize = 32;
const MAX_SWARM_MENTIONS: usize = 16;
const MAX_SWARM_REFS: usize = 16;

const SWARM_WORKER_COLORS: [&str; 4] = ["purple", "green", "cyan", "pink"];
const TZ_STEP_MS: i64 = 15 * 60_000;
const MIN_TZ_OFFSET_MS: i64 = -12 * 60 * 60_000;
const MAX_TZ_OFFSET_MS: i64 = 14 * 60 * 60_000;
const TZ_CLOCK_JITTER_MS: i64 = 60_000;
const TZ_MAX_ANCHOR_GAP_MS: i64 = 14 * 60_000;

// Side chat constants (matching src/agent-host/threads/side-chat.ts & preview/side.ts).
const SIDE_ENTRIES: usize = 50;
const SIDE_QUEUE_CAP: usize = 20;
const SIDE_TEXT_UNITS: usize = 16_000;
const SIDE_ANSWER_UNITS: usize = 32_000;
const SIDE_HISTORY_UNITS: isize = 128 * 1024;
const MAX_SIDE_MODEL_UNITS: usize = 256;
const MAX_SIDE_EFFORT_UNITS: usize = 64;
const MAX_SIDE_IMAGE_NAME_UNITS: usize = 256;
const SIDE_IMAGE_LIMIT: usize = 10;
const SIDE_THUMB_CHARS: usize = 256 * 1024;
const MAX_WIRE_THUMB_BUDGET: usize = 2 * 1024 * 1024;

// ---------------------------------------------------------------------------
// Title sanitization and fallback helpers
// ---------------------------------------------------------------------------

pub(super) fn is_bot_routine_title(raw: &str) -> bool {
    raw.trim_start_matches(is_js_whitespace)
        .starts_with("<kettu-bot-routine bot=\"")
}

/// Mirrors `isWorkflowStepSystemPromptTitle` in `src/shared/workflow-step-title.ts`.
pub(super) fn is_workflow_step_system_prompt_title(title: &str) -> bool {
    let trimmed = trim_js(title);
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("you are doing one ") {
        let rest = rest.strip_prefix("remote ").unwrap_or(rest);
        if rest.starts_with("step of a task that kettu runs through")
            || rest.starts_with("step of a task that oinas runs through")
            || rest.starts_with("step on host ")
        {
            return true;
        }
    }
    if let Some(rest) = lower.strip_prefix("the ") {
        let rest = rest.strip_prefix("remote ").unwrap_or(rest);
        if let Some(after_quote) = rest.strip_prefix("step \"") {
            if let Some(close) = after_quote.find('"') {
                if close > 0 {
                    let after_name = &after_quote[close + 1..];
                    if let Some(after_round) = after_name.strip_prefix(" starts again (round ") {
                        let digits = after_round.bytes().take_while(u8::is_ascii_digit).count();
                        if digits > 0 && after_round[digits..].starts_with(')') {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

fn strip_leading_step_number_prefix(prefix: &str) -> &str {
    let digits = prefix.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 {
        let after = &prefix[digits..];
        let trimmed = after.trim_start_matches(is_js_whitespace);
        if trimmed.len() < after.len() {
            return trim_js(trimmed);
        }
    }
    trim_js(prefix)
}

/// Mirrors `workflowStepFallbackTitle` in `src/shared/workflow-step-title.ts`.
pub(super) fn workflow_step_fallback_title(task: &Map<String, Value>) -> Option<String> {
    let field = |key: &str| {
        task.get(key)
            .and_then(Value::as_str)
            .map(trim_js)
            .filter(|s| !s.is_empty())
    };
    let scope = field("taskTitle")
        .or_else(|| field("workflowName"))
        .or_else(|| field("workflowShortName"))
        .unwrap_or("");
    let prefix = field("stepPrefix").unwrap_or("");
    let step = field("stepName")
        .or_else(|| {
            if prefix.is_empty() {
                None
            } else {
                let stripped = strip_leading_step_number_prefix(prefix);
                Some(if stripped.is_empty() {
                    prefix
                } else {
                    stripped
                })
            }
        })
        .or_else(|| field("stepId"))
        .unwrap_or("");
    if !scope.is_empty() && !step.is_empty() {
        if scope == step {
            Some(step.to_owned())
        } else {
            Some(format!("{scope} \u{00b7} {step}"))
        }
    } else if !step.is_empty() {
        Some(step.to_owned())
    } else if !scope.is_empty() {
        Some(scope.to_owned())
    } else {
        None
    }
}

fn starts_with_prompt_header(text: &str) -> bool {
    let s = text.trim_start_matches(is_js_whitespace);
    for tag in [
        "<kettu-bot-routine",
        "<kettu-external-trigger",
        "<kettu-webhook-request",
        "<kettu-webhook",
    ] {
        if let Some(rest) = s.strip_prefix(tag) {
            if rest.is_empty() || rest.chars().next().is_some_and(is_js_whitespace) {
                return true;
            }
        }
    }
    for tag in ["<kettu-bot-work-rules", "<kettu-bot-work"] {
        if let Some(rest) = s.strip_prefix(tag) {
            if rest.is_empty() || rest.starts_with('>') {
                return true;
            }
        }
    }
    false
}

fn strip_one_prompt_header(text: &str) -> Option<&str> {
    let s = text.trim_start_matches(is_js_whitespace);
    for name in [
        "kettu-bot-routine",
        "kettu-external-trigger",
        "kettu-webhook-request",
        "kettu-webhook",
    ] {
        let open = format!("<{name}");
        if let Some(after_open) = s.strip_prefix(&open) {
            if after_open.chars().next().is_some_and(is_js_whitespace) {
                let close = format!("</{name}>");
                if let Some(close_idx) = after_open.find(&close) {
                    let tail = &after_open[close_idx + close.len()..];
                    return Some(tail.trim_start_matches(is_js_whitespace));
                }
            }
        }
    }
    for name in ["kettu-bot-work-rules", "kettu-bot-work"] {
        let open = format!("<{name}>");
        if let Some(after_open) = s.strip_prefix(&open) {
            let close = format!("</{name}>");
            if let Some(close_idx) = after_open.find(&close) {
                let tail = &after_open[close_idx + close.len()..];
                return Some(tail.trim_start_matches(is_js_whitespace));
            }
        }
    }
    None
}

pub(super) fn strip_prompt_headers(text: &str) -> &str {
    let mut rest = text;
    while starts_with_prompt_header(rest) {
        let Some(next) = strip_one_prompt_header(rest) else {
            break;
        };
        if next.len() == rest.len() {
            break;
        }
        rest = next;
    }
    rest
}

fn starts_with_ahead_tag(text: &str) -> bool {
    let s = text.trim_start_matches(is_js_whitespace);
    for exact in [
        "<diagram-note>",
        "<kettu-guide>",
        "<kettu-memory>",
        "<kettu-workspace>",
        "<kettu-bot-context>",
        "<kettu-bot-mention>",
        "<kettu-plan>",
        "<kettu-tools>",
    ] {
        if s.starts_with(exact) {
            return true;
        }
    }
    for attr_tag in ["<kettu-bot-memory", "<kettu-role"] {
        if let Some(rest) = s.strip_prefix(attr_tag) {
            if rest.is_empty()
                || rest.starts_with('>')
                || rest.chars().next().is_some_and(is_js_whitespace)
            {
                return true;
            }
        }
    }
    false
}

fn strip_one_ahead_block(text: &str) -> Option<&str> {
    let s = text.trim_start_matches(is_js_whitespace);
    let simple_tags = [
        "kettu-guide",
        "diagram-note",
        "kettu-memory",
        "kettu-workspace",
        "kettu-bot-context",
        "kettu-bot-mention",
        "kettu-plan",
        "kettu-mcp",
        "kettu-tools",
    ];
    let mut after_close: Option<&str> = None;
    for tag in simple_tags {
        let open = format!("<{tag}>");
        if let Some(rest) = s.strip_prefix(&open) {
            let close = format!("</{tag}>");
            if let Some(idx) = rest.find(&close) {
                after_close = Some(&rest[idx + close.len()..]);
                break;
            }
        }
    }
    if after_close.is_none() {
        for tag in ["kettu-bot-memory", "kettu-role"] {
            let open_prefix = format!("<{tag}");
            if let Some(rest) = s.strip_prefix(&open_prefix) {
                let valid_open =
                    rest.starts_with('>') || rest.chars().next().is_some_and(is_js_whitespace);
                if valid_open {
                    if let Some(gt) = rest.find('>') {
                        let attrs = &rest[..gt];
                        if !attrs.contains('<') {
                            let body = &rest[gt + 1..];
                            let close = format!("</{tag}>");
                            if let Some(idx) = body.find(&close) {
                                after_close = Some(&body[idx + close.len()..]);
                                break;
                            }
                        }
                    }
                }
            }
        }
    }
    let mut cursor = after_close?;
    loop {
        let spaces = cursor
            .bytes()
            .take_while(|&b| b == b' ' || b == b'\t')
            .count();
        let after_spaces = &cursor[spaces..];
        if let Some(next) = after_spaces.strip_prefix("\r\n") {
            cursor = next;
        } else if let Some(next) = after_spaces.strip_prefix('\n') {
            cursor = next;
        } else {
            break;
        }
    }
    Some(cursor)
}

pub(super) fn without_ahead(text: &str) -> &str {
    if !text.contains("<kettu-") && !text.contains("<diagram-note>") {
        return text;
    }
    let mut rest = text;
    loop {
        let Some(next) = strip_one_ahead_block(rest) else {
            break;
        };
        if next.len() == rest.len() {
            break;
        }
        rest = next;
    }
    if rest.len() != text.len() && trim_js(rest).is_empty() {
        return "";
    }
    rest
}

pub(super) fn title_without_ahead(title: &str) -> String {
    let mut text = title;
    while starts_with_ahead_tag(text) || starts_with_prompt_header(text) {
        let rest = strip_prompt_headers(without_ahead(text));
        if rest == text {
            return String::new();
        }
        text = rest;
    }
    if text == title {
        title.to_owned()
    } else {
        trim_js(text).to_owned()
    }
}

pub(super) fn sanitized_title(title: &str) -> Option<String> {
    let cleaned = title_without_ahead(title);
    (!cleaned.is_empty()).then_some(cleaned)
}

/// Mirrors `sanitizeLabel` in `native/desktop/preview/live-sessions.ts`.
pub(super) fn sanitize_label(raw: &str, max_units: usize) -> Option<String> {
    let mut replaced = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_control() {
            replaced.push(' ');
        } else {
            replaced.push(ch);
        }
    }
    let trimmed = trim_js(&replaced);
    if trimmed.is_empty() {
        return None;
    }
    Some(slice_utf16_safe(trimmed, max_units).to_owned())
}

fn is_reserved_codex_title(title: &str) -> bool {
    let lower = trim_js(title).to_ascii_lowercase();
    lower == "root" || lower == "/root"
}

fn fallback_title_from_content(content: &[Value]) -> Option<String> {
    for item in content {
        let Some(obj) = item.as_object() else {
            continue;
        };
        if obj.get("type").and_then(Value::as_str) != Some("text") {
            continue;
        }
        let Some(raw) = obj.get("text").and_then(Value::as_str) else {
            continue;
        };
        let text = strip_prompt_headers(strip_legacy_bot_context(raw));
        let lines: Vec<&str> = text
            .split('\n')
            .map(trim_js)
            .filter(|line| !line.is_empty())
            .collect();
        let chosen = lines
            .iter()
            .copied()
            .find(|line| !line.starts_with('>'))
            .or_else(|| {
                lines.first().map(|first| {
                    first.trim_start_matches(|c: char| c == '>' || is_js_whitespace(c))
                })
            })
            .unwrap_or("");
        if chosen.is_empty() {
            continue;
        }
        let chars: Vec<char> = chosen.chars().collect();
        if chars.len() > TITLE_LENGTH_CHARS {
            let cut: String = chars[..TITLE_LENGTH_CHARS].iter().collect();
            return Some(cut.trim_end_matches(is_js_whitespace).to_owned());
        }
        return Some(chosen.to_owned());
    }
    None
}

/// Recovers a readable fallback title for a Codex session whose stale reserved title
/// was cleared, matching `SessionManager::storedSnapshot`.
pub(super) fn recoverable_codex_fallback_title(
    agent_id: &str,
    entries: &[Value],
) -> Option<String> {
    if harness_of(agent_id) != "codex" {
        return None;
    }
    let first_user = entries.iter().find(|entry| {
        entry.get("kind").and_then(Value::as_str) == Some("user")
            && entry.get("kettu") != Some(&Value::Bool(true))
    });
    let content = first_user
        .and_then(|e| e.get("content"))
        .and_then(Value::as_array)?;
    let recovered = fallback_title_from_content(content)?;
    (!is_reserved_codex_title(&recovered)).then_some(recovered)
}

// ---------------------------------------------------------------------------
// Output speed projection (matching src/shared/output-speed.ts & protocol.ts)
// ---------------------------------------------------------------------------

pub(super) fn display_speed_info(speed: &Map<String, Value>) -> (Option<f64>, Option<f64>) {
    let Some(turn) = speed.get("turn").and_then(Value::as_object) else {
        return (None, None);
    };
    let Some(last) = speed.get("last").and_then(Value::as_object) else {
        return (None, None);
    };
    let since_is_null = matches!(turn.get("since"), Some(Value::Null));
    let reqs = turn
        .get("requests")
        .and_then(json_safe_pos_i64)
        .unwrap_or(0);
    let ms = turn.get("ms").and_then(json_finite_pos_f64).unwrap_or(0.0);
    if !since_is_null || reqs <= 0 || ms <= 0.0 {
        return (None, None);
    }

    let basis_is_overall = speed.get("basis").and_then(Value::as_str) == Some(SPEED_BASIS);
    let turn_approx = turn
        .get("approx")
        .and_then(json_safe_nonneg_i64)
        .unwrap_or(0);
    let approx = !basis_is_overall && turn_approx == reqs;

    let output_rate = if !approx {
        turn.get("tokens")
            .and_then(json_finite_nonneg_f64)
            .map(|tokens| (tokens * 1000.0) / ms)
            .filter(|rate| rate.is_finite() && *rate > 0.0)
    } else {
        None
    };

    let first_token_ms = last.get("firstTokenMs").and_then(json_finite_nonneg_f64);
    (output_rate, first_token_ms)
}

// ---------------------------------------------------------------------------
// Prompt queue and pendingInterSession projections
// ---------------------------------------------------------------------------

fn queue_item_text(content: &[Value]) -> String {
    let mut parts = Vec::new();
    for item in content {
        let Some(obj) = item.as_object() else {
            continue;
        };
        match obj.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(t) = obj.get("text").and_then(Value::as_str) {
                    if !t.is_empty() {
                        parts.push(t.to_owned());
                    }
                }
            }
            Some("ref") => {
                let Some(ref_obj) = obj.get("ref").and_then(Value::as_object) else {
                    continue;
                };
                match ref_obj.get("kind").and_then(Value::as_str) {
                    Some("link") => {
                        if let Some(name) = ref_obj.get("name").and_then(Value::as_str) {
                            parts.push(name.to_owned());
                        }
                    }
                    Some("attachment") => {
                        if let Some(name) = ref_obj
                            .get("attachment")
                            .and_then(Value::as_object)
                            .and_then(|a| a.get("name"))
                            .and_then(Value::as_str)
                        {
                            parts.push(name.to_owned());
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    parts.join("\n")
}

/// Mirrors `mapSessionQueue(record.queue, true)` and `ReleasedQueues::pausedFor` on cold restart.
pub(super) fn map_session_queue(queue: &[Value]) -> Result<(Vec<Value>, bool), &'static str> {
    if queue.is_empty() {
        return Ok((Vec::new(), false));
    }
    let paused = queue.iter().any(|one| {
        one.as_object()
            .and_then(|o| o.get("from"))
            .and_then(Value::as_object)
            .and_then(|f| f.get("job"))
            .is_none_or(Value::is_null)
    });

    let mut items = Vec::with_capacity(queue.len());
    for raw in queue {
        let obj = raw.as_object().ok_or(ERR_INVALID_DATA)?;
        if obj.get("approval") == Some(&Value::Bool(true)) {
            continue;
        }
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .ok_or(ERR_INVALID_DATA)?;
        let content = obj
            .get("content")
            .and_then(Value::as_array)
            .ok_or(ERR_INVALID_DATA)?;
        let mut text = queue_item_text(content);
        if text.is_empty() {
            if let Some(ct) = obj
                .get("comments")
                .and_then(Value::as_object)
                .and_then(|c| c.get("text"))
                .and_then(Value::as_str)
            {
                text = ct.to_owned();
            }
        }
        let editable = obj.get("from").is_none_or(Value::is_null)
            && obj.get("device").is_none_or(Value::is_null)
            && obj.get("channel").is_none_or(Value::is_null)
            && obj.get("kettu") != Some(&Value::Bool(true))
            && obj.get("comments").is_none_or(Value::is_null)
            && content.len() == 1
            && content[0]
                .as_object()
                .and_then(|c| c.get("type"))
                .and_then(Value::as_str)
                == Some("text")
            && !text.is_empty()
            && utf16_len(&text) <= MAX_PROMPT_UNITS;

        let mut wire = Map::new();
        wire.insert("entry".to_owned(), Value::String(id.to_owned()));
        wire.insert("text".to_owned(), Value::String(text));
        if editable {
            wire.insert("editable".to_owned(), Value::Bool(true));
        }
        items.push(Value::Object(wire));
    }

    Ok((items, paused))
}

/// Mirrors `RunningTurns::takesBack(record)` in `src/agent-host/sessions/running-turns.ts`.
pub(super) fn pending_inter_session_takes_back(items: &[Value]) -> bool {
    items.iter().any(|item| {
        let Some(obj) = item.as_object() else {
            return true;
        };
        let has_steered = obj.get("steeredEntry").is_some_and(|v| {
            !v.is_null() && v != &Value::Bool(false) && v != &Value::String(String::new())
        });
        let has_unsent = obj.get("unsentEntry").is_some_and(|v| {
            !v.is_null() && v != &Value::Bool(false) && v != &Value::String(String::new())
        });
        let is_report = obj
            .get("from")
            .and_then(Value::as_object)
            .and_then(|f| f.get("ended"))
            .is_some_and(|v| !v.is_null());
        has_steered || (has_unsent && is_report)
    })
}

fn clean_single_line_wire(value: Option<&str>, limit: usize) -> String {
    let Some(raw) = value else {
        return String::new();
    };
    let mut collapsed = String::with_capacity(raw.len());
    let mut in_space = false;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !in_space && !collapsed.is_empty() {
                collapsed.push(' ');
                in_space = true;
            }
        } else {
            collapsed.push(ch);
            in_space = false;
        }
    }
    while collapsed.ends_with(' ') {
        collapsed.pop();
    }
    collapsed
        .chars()
        .filter(|&ch| {
            let code = ch as u32;
            code >= 0x20 && code != 0x7f && !(0x80..=0x9f).contains(&code)
        })
        .take(limit)
        .collect()
}

fn summarize_pending_inter_session_content(content: &[Value]) -> String {
    let mut parts: Vec<String> = Vec::new();
    for item in content {
        let Some(obj) = item.as_object() else {
            continue;
        };
        match obj.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(raw) = obj.get("text").and_then(Value::as_str) {
                    let t = trim_js(strip_legacy_bot_context(raw));
                    if !t.is_empty() {
                        parts.push(t.to_owned());
                    }
                }
            }
            Some("ref") => {
                let Some(ref_obj) = obj.get("ref").and_then(Value::as_object) else {
                    continue;
                };
                match ref_obj.get("kind").and_then(Value::as_str) {
                    Some("link") => {
                        let link = ref_obj
                            .get("name")
                            .and_then(Value::as_str)
                            .map(trim_js)
                            .filter(|s| !s.is_empty())
                            .or_else(|| {
                                ref_obj
                                    .get("uri")
                                    .and_then(Value::as_str)
                                    .map(trim_js)
                                    .filter(|s| !s.is_empty())
                            });
                        if let Some(l) = link {
                            parts.push(l.to_owned());
                        }
                    }
                    Some("attachment") => {
                        if let Some(name) = ref_obj
                            .get("attachment")
                            .and_then(Value::as_object)
                            .and_then(|a| a.get("name"))
                            .and_then(Value::as_str)
                            .map(trim_js)
                            .filter(|s| !s.is_empty())
                        {
                            parts.push(name.to_owned());
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    let joined = parts.join(" ");
    let mut collapsed = String::with_capacity(joined.len());
    let mut in_space = false;
    for ch in trim_js(&joined).chars() {
        if ch.is_whitespace() {
            if !in_space && !collapsed.is_empty() {
                collapsed.push(' ');
                in_space = true;
            }
        } else {
            collapsed.push(ch);
            in_space = false;
        }
    }
    while collapsed.ends_with(' ') {
        collapsed.pop();
    }
    if collapsed.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = collapsed.chars().collect();
    if chars.len() <= PENDING_INTER_SESSION_SUMMARY_CHARS {
        return collapsed;
    }
    let cut: String = chars[..PENDING_INTER_SESSION_SUMMARY_CHARS - 1]
        .iter()
        .collect();
    format!("{}\u{2026}", cut.trim_end_matches(is_js_whitespace))
}

fn is_legacy_bot_work_report(content: &[Value]) -> bool {
    let mut parts = Vec::new();
    for item in content {
        let Some(obj) = item.as_object() else {
            continue;
        };
        if obj.get("type").and_then(Value::as_str) == Some("text") {
            if let Some(t) = obj.get("text").and_then(Value::as_str) {
                parts.push(t);
            }
        }
    }
    let joined = parts.join("\n");
    let text = trim_js(&joined);
    const PREFIX: &str = "[Bot work report \u{2014} ";
    if !text.starts_with(PREFIX) {
        return false;
    }
    let first_line = text
        .split('\n')
        .next()
        .map(|l| trim_js(l.strip_suffix('\r').unwrap_or(l)))
        .unwrap_or("");
    let Some(rest) = first_line.strip_prefix(PREFIX) else {
        return false;
    };
    let Some(body) = rest.strip_suffix(']') else {
        return false;
    };
    !body.is_empty() && !body.contains(']')
}

/// Mirrors `toPendingInterSessionTasks` + `mapPendingInterSession`.
pub(super) fn map_pending_inter_session(
    items: &[Value],
    session_titles: &HashMap<String, Option<String>>,
) -> Result<Vec<Value>, &'static str> {
    let mut projected = Vec::new();
    for raw in items {
        let obj = raw.as_object().ok_or(ERR_INVALID_DATA)?;
        if obj.get("interSessionKind").and_then(Value::as_str) == Some("notification") {
            continue;
        }
        let from = obj.get("from").and_then(Value::as_object);
        if from.is_some_and(|f| {
            f.get("ended").is_some_and(|v| !v.is_null())
                || f.get("handoff").is_some_and(|v| !v.is_null())
                || f.get("event").is_some_and(|v| !v.is_null())
        }) {
            continue;
        }
        if obj.get("kettu") == Some(&Value::Bool(true)) {
            let content = obj
                .get("content")
                .and_then(Value::as_array)
                .ok_or(ERR_INVALID_DATA)?;
            if is_legacy_bot_work_report(content) {
                continue;
            }
        }
        let Some(id) = obj
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let content = obj
            .get("content")
            .and_then(Value::as_array)
            .ok_or(ERR_INVALID_DATA)?;
        let source_session_id = from
            .and_then(|f| f.get("sessionId"))
            .and_then(Value::as_str)
            .map(trim_js)
            .filter(|s| !s.is_empty());
        let raw_label = from
            .and_then(|f| f.get("bot"))
            .and_then(Value::as_object)
            .and_then(|b| b.get("name"))
            .and_then(Value::as_str)
            .map(trim_js)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                from.and_then(|f| f.get("title"))
                    .and_then(Value::as_str)
                    .map(trim_js)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .or_else(|| {
                source_session_id
                    .and_then(|sid| session_titles.get(sid))
                    .and_then(|opt| opt.as_deref())
                    .map(trim_js)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            });
        let raw_host = from
            .and_then(|f| f.get("hostName"))
            .and_then(Value::as_str)
            .map(trim_js)
            .filter(|s| !s.is_empty());

        let enqueued_at = obj
            .get("at")
            .and_then(Value::as_f64)
            .filter(|f| f.is_finite())
            .map(|f| f.trunc() as i64)
            .unwrap_or(0);
        let order = (projected.len() + 1) as u32;
        let summary = clean_single_line_wire(
            Some(&summarize_pending_inter_session_content(content)),
            MAX_INTER_SESSION_TEXT_CHARS,
        );
        let source_label = {
            let cleaned =
                clean_single_line_wire(raw_label.as_deref(), MAX_INTER_SESSION_LABEL_CHARS);
            if cleaned.is_empty() {
                Value::Null
            } else {
                Value::String(cleaned)
            }
        };
        let source_host_name = clean_single_line_wire(raw_host, MAX_INTER_SESSION_LABEL_CHARS);

        let mut wire = Map::new();
        wire.insert(
            "id".to_owned(),
            Value::String(slice_utf16_safe(id, MAX_ENTRY_ID_CHARS).to_owned()),
        );
        wire.insert("order".to_owned(), Value::from(order));
        wire.insert("summary".to_owned(), Value::String(summary));
        wire.insert("enqueuedAt".to_owned(), Value::from(enqueued_at));
        wire.insert("sourceLabel".to_owned(), source_label);
        if !source_host_name.is_empty() {
            wire.insert("sourceHostName".to_owned(), Value::String(source_host_name));
        }
        projected.push(Value::Object(wire));
        if projected.len() >= MAX_WIRE_INTER_SESSION_TASKS {
            break;
        }
    }
    Ok(projected)
}

// ---------------------------------------------------------------------------
// Swarm projection (matching protocol.ts::displaySwarm & src/shared/swarm.ts)
// ---------------------------------------------------------------------------

fn clip_chars(text: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return text.to_owned();
    }
    let prefix: String = chars[..max_chars].iter().collect();
    format!("{}\u{2026}", prefix.trim_end_matches(is_js_whitespace))
}

fn swarm_line(value: Option<&Value>, max_chars: usize) -> Option<String> {
    let raw = value?.as_str()?;
    let mut collapsed = String::with_capacity(raw.len());
    let mut in_space = false;
    for ch in raw.chars() {
        if ch.is_control() || is_js_whitespace(ch) {
            if !in_space && !collapsed.is_empty() {
                collapsed.push(' ');
                in_space = true;
            }
        } else {
            collapsed.push(ch);
            in_space = false;
        }
    }
    while collapsed.ends_with(' ') {
        collapsed.pop();
    }
    if collapsed.is_empty() {
        None
    } else {
        Some(clip_chars(&collapsed, max_chars))
    }
}

fn swarm_body(value: Option<&Value>, max_chars: usize) -> String {
    let Some(raw) = value.and_then(Value::as_str) else {
        return String::new();
    };
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let filtered: String = normalized
        .chars()
        .filter(|&ch| !ch.is_control() || ch == '\n' || ch == '\t')
        .collect();
    let trimmed = trim_js(&filtered);
    if trimmed.is_empty() {
        String::new()
    } else {
        clip_chars(trimmed, max_chars)
    }
}

fn parse_two_digits(s: &str) -> Option<u8> {
    let b = s.as_bytes();
    if b.len() == 2 && b[0].is_ascii_digit() && b[1].is_ascii_digit() {
        Some((b[0] - b'0') * 10 + (b[1] - b'0'))
    } else {
        None
    }
}

fn parse_four_digits(s: &str) -> Option<i32> {
    if s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit()) {
        s.parse::<i32>().ok()
    } else {
        None
    }
}

fn build_validated_utc_ms(
    year: i32,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
    second: u8,
    ms: u16,
) -> Option<i64> {
    let m = Month::try_from(month).ok()?;
    let date = Date::from_calendar_date(year, m, day).ok()?;
    let time = Time::from_hms_milli(hour, minute, second, ms).ok()?;
    let dt = PrimitiveDateTime::new(date, time).assume_utc();
    Some(dt.unix_timestamp() * 1000 + i64::from(ms))
}

fn parse_datetime_prefix(s: &str) -> Option<(i64, &str)> {
    let bytes = s.as_bytes();
    if !bytes.is_ascii() || bytes.len() < 16 {
        return None;
    }
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || (bytes[10] != b' ' && bytes[10] != b'T')
        || bytes[13] != b':'
    {
        return None;
    }
    let year = parse_four_digits(&s[0..4])?;
    let month = parse_two_digits(&s[5..7])?;
    let day = parse_two_digits(&s[8..10])?;
    let hour = parse_two_digits(&s[11..13])?;
    let minute = parse_two_digits(&s[14..16])?;
    let mut pos = 16usize;
    let mut second = 0u8;
    let mut ms = 0u16;
    if pos + 3 <= s.len() && bytes[pos] == b':' {
        second = parse_two_digits(&s[pos + 1..pos + 3])?;
        pos += 3;
        if pos < s.len() && bytes[pos] == b'.' {
            let frac_start = pos + 1;
            let frac_len = s[frac_start..]
                .bytes()
                .take_while(u8::is_ascii_digit)
                .count();
            if frac_len == 0 || frac_len > 9 {
                return None;
            }
            let frac = &s[frac_start..frac_start + frac_len];
            let mut padded = [b'0'; 3];
            for (dst, &src) in padded.iter_mut().zip(frac.as_bytes().iter().take(3)) {
                *dst = src;
            }
            ms = std::str::from_utf8(&padded).ok()?.parse::<u16>().ok()?;
            pos = frac_start + frac_len;
        }
    }
    let utc_ms = build_validated_utc_ms(year, month, day, hour, minute, second, ms)?;
    Some((utc_ms, &s[pos..]))
}

fn parse_naive_swarm_timestamp_as_utc(raw: Option<&str>) -> Option<i64> {
    let trimmed = trim_js(raw?);
    let (utc_ms, rest) = parse_datetime_prefix(trimmed)?;
    rest.is_empty().then_some(utc_ms)
}

fn parse_explicit_utc_timestamp(raw: Option<&str>) -> Option<i64> {
    let trimmed = trim_js(raw?);
    let (base_utc, rest) = parse_datetime_prefix(trimmed)?;
    if rest == "Z" || rest == "z" {
        return Some(base_utc);
    }
    let bytes = rest.as_bytes();
    if bytes.is_empty() || (bytes[0] != b'+' && bytes[0] != b'-') {
        return None;
    }
    let sign = if bytes[0] == b'-' { -1i64 } else { 1i64 };
    let (tz_h, tz_m) = if rest.len() == 6 && bytes[3] == b':' {
        (
            parse_two_digits(&rest[1..3])?,
            parse_two_digits(&rest[4..6])?,
        )
    } else if rest.len() == 5 {
        (
            parse_two_digits(&rest[1..3])?,
            parse_two_digits(&rest[3..5])?,
        )
    } else {
        return None;
    };
    if tz_h > 23 || tz_m > 59 {
        return None;
    }
    let offset_ms = sign * (i64::from(tz_h) * 60 + i64::from(tz_m)) * 60_000;
    Some(base_utc - offset_ms)
}

fn infer_swarm_naive_tz_offset_ms(sample_naive_utc_ms: i64, anchor_ms: i64) -> Option<i64> {
    let raw_diff = sample_naive_utc_ms - anchor_ms;
    let raw_offset = (raw_diff + TZ_CLOCK_JITTER_MS).div_euclid(TZ_STEP_MS) * TZ_STEP_MS;
    if !(MIN_TZ_OFFSET_MS..=MAX_TZ_OFFSET_MS).contains(&raw_offset) {
        return None;
    }
    let residual = sample_naive_utc_ms - raw_offset - anchor_ms;
    if (-TZ_CLOCK_JITTER_MS..=TZ_MAX_ANCHOR_GAP_MS).contains(&residual) {
        Some(raw_offset)
    } else {
        None
    }
}

fn is_short_clock(s: &str) -> bool {
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() != 2 && parts.len() != 3 {
        return false;
    }
    let h_ok = (1..=2).contains(&parts[0].len()) && parts[0].bytes().all(|b| b.is_ascii_digit());
    let m_ok = parts[1].len() == 2 && parts[1].bytes().all(|b| b.is_ascii_digit());
    let s_ok = parts
        .get(2)
        .is_none_or(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_digit()));
    h_ok && m_ok && s_ok
}

fn format_local_hhmm(epoch_ms: i64) -> Option<String> {
    let secs = epoch_ms.div_euclid(1000);
    let utc = OffsetDateTime::from_unix_timestamp(secs).ok()?;
    let local_offset = UtcOffset::local_offset_at(utc).unwrap_or(UtcOffset::UTC);
    let local = utc.to_offset(local_offset);
    Some(format!("{:02}:{:02}", local.hour(), local.minute()))
}

fn format_swarm_clock(raw: Option<&Value>, naive_offset_ms: Option<i64>) -> Option<String> {
    let trimmed = trim_js(raw?.as_str()?);
    if trimmed.is_empty() || utf16_len(trimmed) > 64 {
        return None;
    }
    if is_short_clock(trimmed) {
        return Some(slice_utf16_safe(trimmed, 5).to_owned());
    }
    let mut parsed_ms: Option<i64> = None;
    if let Some(offset) = naive_offset_ms {
        if let Some(naive) = parse_naive_swarm_timestamp_as_utc(Some(trimmed)) {
            parsed_ms = Some(naive - offset);
        }
    }
    if parsed_ms.is_none() {
        parsed_ms = parse_explicit_utc_timestamp(Some(trimmed));
    }
    if parsed_ms.is_none() {
        // Fallback: interpret naive datetime in local wall clock directly when no offset was inferred.
        if let Some((naive_utc, rest)) = parse_datetime_prefix(trimmed) {
            if rest.is_empty() {
                let secs = naive_utc.div_euclid(1000);
                if let Ok(dt) = OffsetDateTime::from_unix_timestamp(secs) {
                    return Some(format!("{:02}:{:02}", dt.hour(), dt.minute()));
                }
            }
        }
        return None;
    }
    format_local_hhmm(parsed_ms?)
}

fn project_swarm_worker(raw: &Value) -> Option<Value> {
    let obj = raw.as_object()?;
    let name = swarm_line(obj.get("name"), MAX_SWARM_NAME)?;
    let role = obj
        .get("role")
        .and_then(Value::as_str)
        .filter(|r| matches!(*r, "worker" | "verifier" | "monitor"))?;
    let killed = obj.get("killed").and_then(Value::as_bool)?;
    let direct_promptable = obj.get("directPromptable").and_then(Value::as_bool)?;
    let workspace_mode = obj
        .get("workspaceMode")
        .and_then(Value::as_str)
        .filter(|m| matches!(*m, "inherit" | "share" | "branch"))
        .unwrap_or("inherit");
    let model = match obj.get("model") {
        Some(Value::Null) | None => Value::Null,
        other => swarm_line(other, MAX_SWARM_MODEL).map_or(Value::Null, Value::String),
    };
    Some(json!({
        "name": name,
        "role": role,
        "model": model,
        "workspaceMode": workspace_mode,
        "killed": killed,
        "directPromptable": direct_promptable,
    }))
}

fn project_swarm_snapshot(raw: &Value) -> Option<Map<String, Value>> {
    let obj = raw.as_object()?;
    let status = obj
        .get("status")
        .and_then(Value::as_str)
        .filter(|s| matches!(*s, "active" | "idle" | "done"))?;
    let source = obj
        .get("source")
        .and_then(Value::as_str)
        .filter(|s| matches!(*s, "disk" | "acp_fallback"))?;
    let raw_members = obj.get("members").and_then(Value::as_array)?;
    let raw_posts = obj.get("posts").and_then(Value::as_array)?;
    let raw_channels = obj.get("channels").and_then(Value::as_array)?;
    let overview = obj.get("overview").and_then(Value::as_object)?;
    let raw_streams = overview.get("streams").and_then(Value::as_array)?;

    let mut valid_members: Vec<(String, String, Map<String, Value>)> = Vec::new();
    let mut seen_members: HashSet<String> = HashSet::new();
    for item in raw_members {
        let Some(mo) = item.as_object() else {
            continue;
        };
        let Some(name) = swarm_line(mo.get("name"), MAX_SWARM_NAME) else {
            continue;
        };
        let key = name.to_lowercase();
        if !seen_members.insert(key.clone()) {
            continue;
        }
        let Some(role) = mo
            .get("role")
            .and_then(Value::as_str)
            .filter(|r| matches!(*r, "coordinator" | "worker" | "verifier" | "monitor"))
        else {
            continue;
        };
        let Some(state) = mo
            .get("state")
            .and_then(Value::as_str)
            .filter(|s| matches!(*s, "working" | "waiting" | "stopped" | "killed"))
        else {
            continue;
        };
        let mut channels = Vec::new();
        if let Some(arr) = mo.get("channels").and_then(Value::as_array) {
            let mut seen_ch = HashSet::new();
            for ch in arr {
                if let Some(clean) = swarm_line(Some(ch), MAX_SWARM_NAME) {
                    if seen_ch.insert(clean.clone()) {
                        channels.push(Value::String(clean));
                        if channels.len() >= MAX_SWARM_CHANNELS {
                            break;
                        }
                    }
                }
            }
        }
        let workspace_mode = mo
            .get("workspaceMode")
            .and_then(Value::as_str)
            .filter(|m| matches!(*m, "inherit" | "share" | "branch"))
            .unwrap_or("inherit");
        let model = match mo.get("model") {
            Some(Value::Null) | None => Value::Null,
            other => swarm_line(other, MAX_SWARM_MODEL).map_or(Value::Null, Value::String),
        };
        let mut member = Map::new();
        member.insert("name".to_owned(), Value::String(name));
        member.insert("role".to_owned(), Value::String(role.to_owned()));
        member.insert("state".to_owned(), Value::String(state.to_owned()));
        if mo.get("quotaPaused") == Some(&Value::Bool(true)) {
            member.insert("quotaPaused".to_owned(), Value::Bool(true));
        }
        member.insert("model".to_owned(), model);
        member.insert(
            "workspaceMode".to_owned(),
            Value::String(workspace_mode.to_owned()),
        );
        member.insert("channels".to_owned(), Value::Array(channels));
        member.insert(
            "lastReadSeq".to_owned(),
            Value::from(
                mo.get("lastReadSeq")
                    .and_then(json_safe_nonneg_i64)
                    .unwrap_or(0),
            ),
        );
        member.insert(
            "lastPostSeq".to_owned(),
            Value::from(
                mo.get("lastPostSeq")
                    .and_then(json_safe_nonneg_i64)
                    .unwrap_or(0),
            ),
        );
        if let Some(summary) = swarm_line(mo.get("summary"), MAX_SWARM_SUMMARY) {
            member.insert("summary".to_owned(), Value::String(summary));
        }
        valid_members.push((key, role.to_owned(), member));
    }

    let mut color_map: HashMap<String, &'static str> = HashMap::new();
    let mut worker_idx = 0usize;
    for (key, role, _) in &valid_members {
        if color_map.contains_key(key) {
            continue;
        }
        if role == "coordinator" {
            color_map.insert(key.clone(), "blue");
        } else {
            color_map.insert(
                key.clone(),
                SWARM_WORKER_COLORS[worker_idx % SWARM_WORKER_COLORS.len()],
            );
            worker_idx += 1;
        }
    }

    let total_members = valid_members.len();
    let members: Vec<Value> = valid_members
        .into_iter()
        .take(MAX_SWARM_MEMBERS)
        .map(|(key, _, mut m)| {
            let color = color_map.get(&key).copied().unwrap_or("purple");
            m.insert("color".to_owned(), Value::String(color.to_owned()));
            Value::Object(m)
        })
        .collect();

    let mut sorted_posts: Vec<(i64, &Map<String, Value>)> = raw_posts
        .iter()
        .filter_map(|p| {
            let po = p.as_object()?;
            let seq = po.get("seq").and_then(json_safe_pos_i64)?;
            let kind = po.get("kind").and_then(Value::as_str)?;
            matches!(kind, "brief" | "done" | "stall" | "normal").then_some((seq, po))
        })
        .collect();
    sorted_posts.sort_by_key(|(seq, _)| *seq);

    let created_at_ms = parse_explicit_utc_timestamp(obj.get("createdAt").and_then(Value::as_str));
    let mut naive_offset_ms: Option<i64> = None;
    if let Some(anchor) = created_at_ms {
        for (_, po) in &sorted_posts {
            if let Some(naive) =
                parse_naive_swarm_timestamp_as_utc(po.get("time").and_then(Value::as_str))
            {
                naive_offset_ms = infer_swarm_naive_tz_offset_ms(naive, anchor);
                break;
            }
        }
    }

    let total_posts = sorted_posts.len();
    let tail_start = total_posts.saturating_sub(MAX_SWARM_POSTS);
    let mut posts = Vec::new();
    for (seq, po) in &sorted_posts[tail_start..] {
        let Some(agent) = swarm_line(po.get("agent"), MAX_SWARM_NAME) else {
            continue;
        };
        let channel = swarm_line(po.get("channel"), MAX_SWARM_NAME)
            .unwrap_or_else(|| DEFAULT_SWARM_CHANNEL.to_owned());
        let mut mentions = Vec::new();
        if let Some(arr) = po.get("mentions").and_then(Value::as_array) {
            let mut seen = HashSet::new();
            for m in arr {
                if let Some(clean) = swarm_line(Some(m), MAX_SWARM_NAME) {
                    if seen.insert(clean.clone()) {
                        mentions.push(Value::String(clean));
                        if mentions.len() >= MAX_SWARM_MENTIONS {
                            break;
                        }
                    }
                }
            }
        }
        let mut refs = Vec::new();
        if let Some(arr) = po.get("refs").and_then(Value::as_array) {
            let mut seen = HashSet::new();
            for r in arr {
                if let Some(n) = json_safe_pos_i64(r) {
                    if seen.insert(n) {
                        refs.push(Value::from(n));
                        if refs.len() >= MAX_SWARM_REFS {
                            break;
                        }
                    }
                }
            }
        }
        let kind = po.get("kind").and_then(Value::as_str).unwrap_or("normal");
        let mut post = Map::new();
        post.insert("seq".to_owned(), Value::from(*seq));
        post.insert("agent".to_owned(), Value::String(agent));
        post.insert(
            "text".to_owned(),
            Value::String(swarm_body(po.get("text"), MAX_SWARM_POST_TEXT)),
        );
        if let Some(at) = format_swarm_clock(po.get("time"), naive_offset_ms) {
            post.insert("at".to_owned(), Value::String(at));
        }
        post.insert("kind".to_owned(), Value::String(kind.to_owned()));
        post.insert("channel".to_owned(), Value::String(channel));
        post.insert("mentions".to_owned(), Value::Array(mentions));
        post.insert("refs".to_owned(), Value::Array(refs));
        posts.push(Value::Object(post));
    }

    let mut channels = Vec::new();
    let mut seen_channels = HashSet::new();
    for ch in raw_channels {
        if let Some(clean) = swarm_line(Some(ch), MAX_SWARM_NAME) {
            if seen_channels.insert(clean.clone()) {
                channels.push(Value::String(clean));
                if channels.len() >= MAX_SWARM_CHANNELS {
                    break;
                }
            }
        }
    }

    let mut streams = Vec::new();
    for stream in raw_streams {
        let Some(so) = stream.as_object() else {
            continue;
        };
        let Some(s_status) = so
            .get("status")
            .and_then(Value::as_str)
            .filter(|s| matches!(*s, "pending" | "active" | "done"))
        else {
            continue;
        };
        let Some(id) = swarm_line(so.get("id"), MAX_SWARM_NAME) else {
            continue;
        };
        let Some(title) = swarm_line(so.get("title"), MAX_SWARM_TITLE) else {
            continue;
        };
        let mut stream_members = Vec::new();
        if let Some(arr) = so.get("members").and_then(Value::as_array) {
            let mut seen = HashSet::new();
            for m in arr {
                if let Some(clean) = swarm_line(Some(m), MAX_SWARM_NAME) {
                    if seen.insert(clean.clone()) {
                        stream_members.push(Value::String(clean));
                        if stream_members.len() >= MAX_SWARM_STREAM_MEMBERS {
                            break;
                        }
                    }
                }
            }
        }
        let mut s_obj = Map::new();
        s_obj.insert("id".to_owned(), Value::String(id));
        s_obj.insert("title".to_owned(), Value::String(title));
        if let Some(goal) = swarm_line(so.get("goal"), MAX_SWARM_GOAL) {
            s_obj.insert("goal".to_owned(), Value::String(goal));
        }
        s_obj.insert("members".to_owned(), Value::Array(stream_members));
        s_obj.insert(
            "doneCount".to_owned(),
            Value::from(
                so.get("doneCount")
                    .and_then(json_safe_nonneg_i64)
                    .unwrap_or(0),
            ),
        );
        s_obj.insert(
            "totalCount".to_owned(),
            Value::from(
                so.get("totalCount")
                    .and_then(json_safe_nonneg_i64)
                    .unwrap_or(0),
            ),
        );
        s_obj.insert("status".to_owned(), Value::String(s_status.to_owned()));
        streams.push(Value::Object(s_obj));
        if streams.len() >= MAX_SWARM_STREAMS {
            break;
        }
    }

    let mut ov_out = Map::new();
    if let Some(goal) = swarm_line(overview.get("goal"), MAX_SWARM_GOAL) {
        ov_out.insert("goal".to_owned(), Value::String(goal));
    }
    ov_out.insert(
        "doneCount".to_owned(),
        Value::from(
            overview
                .get("doneCount")
                .and_then(json_safe_nonneg_i64)
                .unwrap_or(0),
        ),
    );
    ov_out.insert(
        "totalCount".to_owned(),
        Value::from(
            overview
                .get("totalCount")
                .and_then(json_safe_nonneg_i64)
                .unwrap_or(0),
        ),
    );
    ov_out.insert("streams".to_owned(), Value::Array(streams));

    let mut out = Map::new();
    out.insert(
        "title".to_owned(),
        Value::String(swarm_line(obj.get("title"), MAX_SWARM_TITLE).unwrap_or_default()),
    );
    out.insert("status".to_owned(), Value::String(status.to_owned()));
    out.insert("source".to_owned(), Value::String(source.to_owned()));
    out.insert("members".to_owned(), Value::Array(members));
    out.insert("totalMembers".to_owned(), Value::from(total_members));
    out.insert("posts".to_owned(), Value::Array(posts));
    out.insert("totalPosts".to_owned(), Value::from(total_posts));
    out.insert("channels".to_owned(), Value::Array(channels));
    out.insert("overview".to_owned(), Value::Object(ov_out));
    Some(out)
}

pub(super) fn display_swarm(
    raw_swarm: Option<&Value>,
    raw_worker: Option<&Value>,
) -> Option<Value> {
    let base = raw_swarm.and_then(project_swarm_snapshot);
    let worker = raw_worker.and_then(project_swarm_worker);

    match (base, worker) {
        (Some(mut snap), Some(w)) => {
            snap.insert("worker".to_owned(), w);
            Some(Value::Object(snap))
        }
        (Some(snap), None) => Some(Value::Object(snap)),
        (None, Some(w)) => {
            let killed = w.get("killed") == Some(&Value::Bool(true));
            Some(json!({
                "title": "",
                "status": if killed { "done" } else { "active" },
                "source": "disk",
                "members": [],
                "totalMembers": 0,
                "posts": [],
                "totalPosts": 0,
                "channels": [],
                "overview": { "doneCount": 0, "totalCount": 0, "streams": [] },
                "worker": w,
            }))
        }
        (None, None) => None,
    }
}

// ---------------------------------------------------------------------------
// Persisted side-chat projection (matching threads/side-chat.ts & preview/side.ts)
// ---------------------------------------------------------------------------

fn is_valid_side_id(s: &str) -> bool {
    !s.is_empty()
        && utf16_len(s) <= 256
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        && redact_log_text(s) == s
}

fn is_allowed_side_agent(agent_id: &str) -> bool {
    is_agent_id(agent_id) && harness_of(agent_id) != "fake-agent"
}

fn is_model_image_type(mime: &str) -> bool {
    matches!(
        mime,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp"
    )
}

fn is_valid_side_thumb(s: &str) -> bool {
    if utf16_len(s) > SIDE_THUMB_CHARS {
        return false;
    }
    let Some((prefix, body)) = s.split_once(";base64,") else {
        return false;
    };
    if !matches!(
        prefix,
        "data:image/webp" | "data:image/png" | "data:image/jpeg"
    ) {
        return false;
    }
    let trimmed = body.trim_end_matches('=');
    let pad = body.len() - trimmed.len();
    pad <= 2
        && !trimmed.is_empty()
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
}

fn side_display_text(raw: &str, max_units: usize) -> String {
    let safe = redact_log_text(raw);
    if utf16_len(&safe) <= max_units {
        return safe;
    }
    let cut = slice_utf16_safe(&safe, max_units.saturating_sub(1));
    format!("{cut}\u{2026}")
}

fn project_side_images(raw: Option<&Value>, thumb_budget: &mut usize) -> Option<Vec<Value>> {
    let arr = raw.and_then(Value::as_array)?;
    let mut out = Vec::new();
    for item in arr {
        if out.len() >= SIDE_IMAGE_LIMIT {
            break;
        }
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(id) = obj
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| is_valid_side_id(s))
        else {
            continue;
        };
        let Some(name_raw) = obj.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(mime_raw) = obj.get("mimeType").and_then(Value::as_str) else {
            continue;
        };
        let mime = mime_raw.to_ascii_lowercase();
        if !is_model_image_type(&mime) {
            continue;
        }
        let Some(size_f) = obj.get("size").and_then(json_finite_nonneg_f64) else {
            continue;
        };
        let Some(blob) = obj
            .get("blob")
            .and_then(Value::as_str)
            .filter(|h| is_valid_sha256_hex(h))
        else {
            continue;
        };
        let mut thumb = Value::Null;
        if let Some(t) = obj.get("thumb").and_then(Value::as_str) {
            let t_units = utf16_len(t);
            if is_valid_side_thumb(t) && t_units <= *thumb_budget {
                *thumb_budget -= t_units;
                thumb = Value::String(t.to_owned());
            }
        }
        let name = side_display_text(name_raw, MAX_SIDE_IMAGE_NAME_UNITS);
        let display_name = if name.is_empty() {
            "Image".to_owned()
        } else {
            name
        };
        out.push(json!({
            "id": id,
            "name": display_name,
            "mimeType": mime,
            "size": size_f.floor() as u64,
            "thumb": thumb,
            "blob": blob,
        }));
    }
    (!out.is_empty()).then_some(out)
}

fn project_side_steers(raw: Option<&Value>, thumb_budget: &mut usize) -> Option<Vec<Value>> {
    let arr = raw.and_then(Value::as_array)?;
    let mut out = Vec::new();
    for steer in arr.iter().take(SIDE_QUEUE_CAP) {
        let Some(obj) = steer.as_object() else {
            continue;
        };
        let Some(id) = obj
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| is_valid_side_id(s))
        else {
            continue;
        };
        let Some(q_raw) = obj.get("question").and_then(Value::as_str) else {
            continue;
        };
        if !matches!(obj.get("quote"), Some(Value::Null | Value::String(_))) {
            continue;
        }
        if !obj
            .get("at")
            .and_then(Value::as_f64)
            .is_some_and(f64::is_finite)
        {
            continue;
        }
        let quote = match obj.get("quote").and_then(Value::as_str) {
            Some(q) => Value::String(side_display_text(q, SIDE_TEXT_UNITS)),
            None => Value::Null,
        };
        let images = project_side_images(obj.get("images"), thumb_budget);
        let mut s = Map::new();
        s.insert("id".to_owned(), Value::String(id.to_owned()));
        s.insert(
            "question".to_owned(),
            Value::String(side_display_text(q_raw, SIDE_TEXT_UNITS)),
        );
        s.insert("quote".to_owned(), quote);
        if let Some(imgs) = images {
            s.insert("images".to_owned(), Value::Array(imgs));
        }
        out.push(Value::Object(s));
    }
    (!out.is_empty()).then_some(out)
}

pub(super) fn has_persisted_side_chat(chat: &Value) -> bool {
    chat.get("entries")
        .and_then(Value::as_array)
        .is_some_and(|entries| !entries.is_empty())
        || chat
            .get("answerAgent")
            .and_then(Value::as_str)
            .is_some_and(|a| !a.is_empty())
}

/// Projects `StoredSession.sideChat` into the GPUI `op: "side"` `chat` object,
/// settling interrupted `answering` entries to `stopped`.
pub(super) fn project_side_chat(raw_side_chat: Option<&Value>, own_agent_id: &str) -> Value {
    let Some(sc) = raw_side_chat.and_then(Value::as_object) else {
        return json!({
            "route": "none",
            "entries": [],
            "queue": [],
            "omitted": 0usize,
        });
    };
    let Some(raw_entries) = sc.get("entries").and_then(Value::as_array) else {
        return json!({
            "route": "none",
            "entries": [],
            "queue": [],
            "omitted": 0usize,
        });
    };

    // Parse stored entries per `parseSideChat` (dropping malformed rows, capping to last 50).
    let mut parsed_entries: Vec<&Map<String, Value>> = Vec::new();
    for item in raw_entries {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let ok = obj.get("id").and_then(Value::as_str).is_some()
            && obj.get("question").and_then(Value::as_str).is_some()
            && matches!(obj.get("quote"), Some(Value::Null | Value::String(_)))
            && obj.get("agentId").and_then(Value::as_str).is_some()
            && matches!(
                obj.get("route").and_then(Value::as_str),
                Some("claude" | "codex" | "fork" | "hidden")
            )
            && matches!(
                obj.get("status").and_then(Value::as_str),
                Some("answering" | "answered" | "failed" | "stopped")
            )
            && obj.get("answer").and_then(Value::as_str).is_some()
            && matches!(obj.get("error"), Some(Value::Null | Value::String(_)))
            && obj.get("askedAt").and_then(Value::as_f64).is_some()
            && matches!(
                obj.get("answeredAt"),
                Some(Value::Null) | Some(Value::Number(_))
            );
        if ok {
            parsed_entries.push(obj);
        }
    }
    let slice_start = parsed_entries.len().saturating_sub(SIDE_ENTRIES);
    let kept = &parsed_entries[slice_start..];

    let mut remaining = SIDE_HISTORY_UNITS;
    let mut thumb_budget = MAX_WIRE_THUMB_BUDGET;
    let mut projected_rev: Vec<Value> = Vec::new();

    for obj in kept.iter().rev() {
        let Some(id) = obj
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| is_valid_side_id(s))
        else {
            continue;
        };
        let Some(entry_agent) = obj.get("agentId").and_then(Value::as_str) else {
            continue;
        };
        if !is_allowed_side_agent(entry_agent) {
            continue;
        }
        let raw_status = obj
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("stopped");
        let status = if raw_status == "answering" {
            "stopped"
        } else {
            raw_status
        };
        let q_raw = obj.get("question").and_then(Value::as_str).unwrap_or("");
        let a_raw = obj.get("answer").and_then(Value::as_str).unwrap_or("");

        let q_text = side_display_text(q_raw, SIDE_TEXT_UNITS);
        let quote_val = obj
            .get("quote")
            .and_then(Value::as_str)
            .map(|q| side_display_text(q, SIDE_TEXT_UNITS));
        let a_text = side_display_text(a_raw, SIDE_ANSWER_UNITS);

        let cost = utf16_len(id)
            + utf16_len(&q_text)
            + quote_val.as_deref().map_or(0, utf16_len)
            + utf16_len(&a_text);
        remaining -= cost as isize;
        if remaining < 0 {
            break;
        }

        let images = project_side_images(obj.get("images"), &mut thumb_budget);
        let steers = project_side_steers(obj.get("steers"), &mut thumb_budget);

        let mut entry = Map::new();
        entry.insert("id".to_owned(), Value::String(id.to_owned()));
        entry.insert("question".to_owned(), Value::String(q_text));
        entry.insert(
            "quote".to_owned(),
            quote_val.map_or(Value::Null, Value::String),
        );
        if let Some(imgs) = images {
            entry.insert("images".to_owned(), Value::Array(imgs));
        }
        if entry_agent != own_agent_id {
            entry.insert("agentId".to_owned(), Value::String(entry_agent.to_owned()));
        }
        if let Some(m) = obj
            .get("model")
            .and_then(Value::as_str)
            .map(trim_js)
            .filter(|s| !s.is_empty())
        {
            entry.insert(
                "model".to_owned(),
                Value::String(side_display_text(m, MAX_SIDE_MODEL_UNITS)),
            );
        }
        if let Some(e) = obj
            .get("effort")
            .and_then(Value::as_str)
            .map(trim_js)
            .filter(|s| !s.is_empty())
        {
            entry.insert(
                "effort".to_owned(),
                Value::String(side_display_text(e, MAX_SIDE_EFFORT_UNITS)),
            );
        }
        if let Some(fast) = obj.get("fast").and_then(Value::as_bool) {
            entry.insert("fast".to_owned(), Value::Bool(fast));
        }
        entry.insert("status".to_owned(), Value::String(status.to_owned()));
        entry.insert("answer".to_owned(), Value::String(a_text));
        if let Some(st) = steers {
            entry.insert("steers".to_owned(), Value::Array(st));
        }
        if let (Some(asked_at), Some(answered_at)) = (
            obj.get("askedAt").and_then(json_safe_pos_i64),
            obj.get("answeredAt").and_then(json_safe_nonneg_i64),
        ) {
            if answered_at >= asked_at {
                entry.insert("elapsedMs".to_owned(), Value::from(answered_at - asked_at));
            }
        }
        if let Some(saw) = obj.get("saw").and_then(Value::as_object) {
            if saw.get("source").and_then(Value::as_str) == Some("fork")
                && saw
                    .get("compacted")
                    .and_then(json_safe_nonneg_i64)
                    .unwrap_or(0)
                    == 0
            {
                entry.insert("sawFork".to_owned(), Value::Bool(true));
            }
        }
        projected_rev.push(Value::Object(entry));
    }

    projected_rev.reverse();
    let omitted = kept.len().saturating_sub(projected_rev.len());

    let answer_agent = sc
        .get("answerAgent")
        .and_then(Value::as_str)
        .filter(|a| is_allowed_side_agent(a))
        .map(str::to_owned);

    let mut chat = Map::new();
    chat.insert("route".to_owned(), Value::String("none".to_owned()));
    if let Some(agent) = answer_agent {
        chat.insert("answerAgent".to_owned(), Value::String(agent));
    }
    chat.insert("entries".to_owned(), Value::Array(projected_rev));
    chat.insert("queue".to_owned(), Value::Array(Vec::new()));
    chat.insert("omitted".to_owned(), Value::from(omitted));
    Value::Object(chat)
}
