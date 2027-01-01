//! Parent task plan formatting and child-session step linking.
//!
//! Matches `LivePlanPanel::project` (`native/desktop/preview/live-plan-panel.ts`)
//! and `resolvePlanStepSessions` (`src/shared/plan-subagents.ts`).

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};

use super::{ERR_INVALID_DATA, json_safe_pos_i64, trim_js};

const SIMILARITY_FALLBACK_MIN: f64 = 0.35;

/// Lightweight child session metadata needed for plan step resolution.
#[derive(Debug, Clone)]
pub(super) struct PlanChildInfo {
    pub(super) id: String,
    pub(super) title: Option<String>,
    pub(super) description: Option<String>,
}

impl PlanChildInfo {
    fn match_text(&self) -> String {
        let mut parts = Vec::with_capacity(2);
        if let Some(title) = self.title.as_deref().filter(|s| !s.is_empty()) {
            parts.push(title);
        }
        if let Some(desc) = self.description.as_deref().filter(|s| !s.is_empty()) {
            parts.push(desc);
        }
        trim_js(&parts.join(" ")).to_owned()
    }
}

pub(super) fn format_plan_body(plan: &Map<String, Value>) -> Result<String, &'static str> {
    let items = plan
        .get("items")
        .and_then(Value::as_array)
        .ok_or(ERR_INVALID_DATA)?;
    let mut lines = Vec::with_capacity(items.len());
    for item in items {
        let obj = item.as_object().ok_or(ERR_INVALID_DATA)?;
        let status = obj
            .get("status")
            .and_then(Value::as_str)
            .ok_or(ERR_INVALID_DATA)?;
        let content = obj
            .get("content")
            .and_then(Value::as_str)
            .ok_or(ERR_INVALID_DATA)?;
        let mark = match status {
            "completed" => 'x',
            "in_progress" => '>',
            _ => ' ',
        };
        let mut flat = String::with_capacity(content.len());
        let mut in_break = false;
        for ch in content.chars() {
            if ch == '\r' || ch == '\n' {
                if !in_break {
                    flat.push(' ');
                    in_break = true;
                }
            } else {
                flat.push(ch);
                in_break = false;
            }
        }
        lines.push(format!("[{mark}] {flat}"));
    }
    Ok(lines.join("\n"))
}

pub(super) fn project_task_plan(
    plan: &Map<String, Value>,
    plan_current: bool,
    entries: &[Value],
    plan_children: &HashMap<String, PlanChildInfo>,
    last_turn_ended_at: Option<i64>,
) -> Result<Value, &'static str> {
    let body = format_plan_body(plan)?;
    let mut tp = Map::new();
    tp.insert("current".to_owned(), Value::Bool(plan_current));
    let updated_at = plan.get("updatedAt").and_then(json_safe_pos_i64);
    if let Some(at) = updated_at {
        tp.insert("updatedAt".to_owned(), Value::from(at));
    }
    if plan_current {
        if let Some(ended_at) = last_turn_ended_at {
            if ended_at >= updated_at.unwrap_or(0) {
                tp.insert("stoppedAt".to_owned(), Value::from(ended_at));
            }
        }
    }
    tp.insert("body".to_owned(), Value::String(body));

    if !plan_children.is_empty() {
        let linked = resolve_plan_step_sessions(plan, entries, plan_children)?;
        if linked.iter().any(|children| !children.is_empty()) {
            let steps: Vec<Value> = linked
                .into_iter()
                .map(|children| {
                    if children.is_empty() {
                        json!({})
                    } else {
                        json!({ "children": children })
                    }
                })
                .collect();
            tp.insert("steps".to_owned(), Value::Array(steps));
        }
    }

    Ok(Value::Object(tp))
}

fn is_human_turn_start(entry: &Value) -> bool {
    let Some(obj) = entry.as_object() else {
        return false;
    };
    obj.get("kind").and_then(Value::as_str) == Some("user")
        && obj.get("steered") != Some(&Value::Bool(true))
        && obj.get("from").is_none_or(Value::is_null)
        && obj.get("approval") != Some(&Value::Bool(true))
}

fn collect_plan_turn_child_ids(plan: &Map<String, Value>, entries: &[Value]) -> Vec<String> {
    let plan_id = plan.get("id").and_then(Value::as_str);
    let plan_pos = plan_id.and_then(|pid| {
        entries
            .iter()
            .position(|entry| entry.get("id").and_then(Value::as_str) == Some(pid))
    });

    let mut start = 0usize;
    if let Some(pos) = plan_pos {
        for idx in (0..pos).rev() {
            if is_human_turn_start(&entries[idx]) {
                start = idx + 1;
                break;
            }
        }
    }

    let all_done = plan
        .get("items")
        .and_then(Value::as_array)
        .is_some_and(|items| {
            items
                .iter()
                .all(|item| item.get("status").and_then(Value::as_str) == Some("completed"))
        });

    let mut end = entries.len();
    if all_done {
        if let Some(pos) = plan_pos {
            for (idx, entry) in entries.iter().enumerate().skip(pos + 1) {
                if is_human_turn_start(entry) {
                    end = idx;
                    break;
                }
            }
        }
    }

    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for entry in &entries[start..end] {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let kind = obj.get("kind").and_then(Value::as_str);
        if !matches!(kind, Some("subagent" | "session_started")) {
            continue;
        }
        let Some(child_id) = obj.get("sessionId").and_then(Value::as_str) else {
            continue;
        };
        if seen.insert(child_id.to_owned()) {
            ids.push(child_id.to_owned());
        }
    }
    ids
}

fn resolve_plan_step_sessions(
    plan: &Map<String, Value>,
    entries: &[Value],
    plan_children: &HashMap<String, PlanChildInfo>,
) -> Result<Vec<Vec<String>>, &'static str> {
    let items = plan
        .get("items")
        .and_then(Value::as_array)
        .ok_or(ERR_INVALID_DATA)?;
    let step_count = items.len();
    let mut resolved: Vec<Vec<String>> = vec![Vec::new(); step_count];

    let has_explicit_links = items.iter().any(|item| {
        item.get("sessionIds")
            .and_then(Value::as_array)
            .is_some_and(|ids| !ids.is_empty())
    });

    if has_explicit_links {
        for (idx, item) in items.iter().enumerate() {
            let Some(ids) = item.get("sessionIds").and_then(Value::as_array) else {
                continue;
            };
            let mut seen = HashSet::new();
            for raw_id in ids {
                let Some(id) = raw_id.as_str() else {
                    continue;
                };
                if !plan_children.contains_key(id) || !seen.insert(id) {
                    continue;
                }
                resolved[idx].push(id.to_owned());
            }
        }
        return Ok(resolved);
    }

    // Legacy fallback: match turn child sessions by high-confidence title/description similarity
    // against started or completed steps (never pending). Closed sessions have no actively running
    // children or observed live step timing windows on initial open.
    let candidate_ids = collect_plan_turn_child_ids(plan, entries);
    let candidates: Vec<&PlanChildInfo> = candidate_ids
        .iter()
        .filter_map(|id| plan_children.get(id))
        .collect();
    if candidates.is_empty() {
        return Ok(resolved);
    }

    for child in candidates {
        let text = child.match_text();
        if text.is_empty() {
            continue;
        }
        let mut best_index: Option<usize> = None;
        let mut best_score = 0.0f64;
        let mut tied = false;

        for (idx, item) in items.iter().enumerate() {
            let Some(obj) = item.as_object() else {
                continue;
            };
            if obj.get("status").and_then(Value::as_str) == Some("pending") {
                continue;
            }
            let Some(content) = obj.get("content").and_then(Value::as_str) else {
                continue;
            };
            let score = text_similarity(content, &text);
            if score > best_score {
                best_score = score;
                best_index = Some(idx);
                tied = false;
            } else if score == best_score && score > 0.0 {
                tied = true;
            }
        }

        if let Some(idx) = best_index {
            if !tied && best_score >= SIMILARITY_FALLBACK_MIN {
                resolved[idx].push(child.id.clone());
            }
        }
    }

    Ok(resolved)
}

fn is_step_separator(ch: char) -> bool {
    matches!(
        ch,
        ':' | '.' | ')' | '-' | '\u{2013}' | '\u{2014}' | '\u{3001}' | '\u{ff1a}'
    )
}

fn strip_leading_step_number(text: &str) -> &str {
    // Matches `/^(?:step\s+\d+\s*[:.)\-–—]\s*|\d+\s*[.)、:：\-–—]\s*)/i`.
    let bytes = text.as_bytes();
    if bytes.len() >= 5 && bytes[..4].eq_ignore_ascii_case(b"step") {
        let after_step = &text[4..];
        let trimmed_ws = after_step.trim_start_matches(char::is_whitespace);
        if trimmed_ws.len() < after_step.len() {
            let digit_end = trimmed_ws.bytes().take_while(u8::is_ascii_digit).count();
            if digit_end > 0 {
                let after_digits = trimmed_ws[digit_end..].trim_start_matches(char::is_whitespace);
                let mut chars = after_digits.chars();
                if let Some(sep) = chars.next() {
                    if matches!(sep, ':' | '.' | ')' | '-' | '\u{2013}' | '\u{2014}') {
                        return chars.as_str().trim_start_matches(char::is_whitespace);
                    }
                }
            }
        }
    }

    let digit_end = text.bytes().take_while(u8::is_ascii_digit).count();
    if digit_end > 0 {
        let after_digits = text[digit_end..].trim_start_matches(char::is_whitespace);
        let mut chars = after_digits.chars();
        if let Some(sep) = chars.next() {
            if is_step_separator(sep) {
                return chars.as_str().trim_start_matches(char::is_whitespace);
            }
        }
    }

    text
}

pub(super) fn normalize_plan_text(text: &str) -> String {
    let stripped = strip_leading_step_number(trim_js(text));
    let mut collapsed = String::with_capacity(stripped.len());
    let mut in_space = false;
    for ch in trim_js(stripped).chars() {
        if ch.is_whitespace() {
            if !in_space && !collapsed.is_empty() {
                collapsed.push(' ');
                in_space = true;
            }
        } else {
            for lower in ch.to_lowercase() {
                collapsed.push(lower);
            }
            in_space = false;
        }
    }
    while collapsed.ends_with(' ') {
        collapsed.pop();
    }
    collapsed
}

fn is_cjk_char(ch: char) -> bool {
    let c = ch as u32;
    matches!(
        c,
        0x3040..=0x309f // Hiragana
            | 0x30a0..=0x30ff // Katakana
            | 0x31f0..=0x31ff // Katakana Phonetic Extensions
            | 0x3400..=0x4dbf // CJK Unified Ideographs Extension A
            | 0x4e00..=0x9fff // CJK Unified Ideographs
            | 0xf900..=0xfaff // CJK Compatibility Ideographs
            | 0xac00..=0xd7af // Hangul Syllables
            | 0x1100..=0x11ff // Hangul Jamo
            | 0x3130..=0x318f // Hangul Compatibility Jamo
            | 0x20000..=0x2ebe0 // CJK Unified Ideographs Extensions B-F
    )
}

fn tokens_of(normalized: &str) -> HashSet<String> {
    let mut out = HashSet::new();

    // Latin alphanumeric tokens of length >= 2.
    let mut latin_start: Option<usize> = None;
    for (idx, ch) in normalized.char_indices() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            if latin_start.is_none() {
                latin_start = Some(idx);
            }
        } else if let Some(start) = latin_start.take() {
            if idx - start >= 2 {
                out.insert(normalized[start..idx].to_owned());
            }
        }
    }
    if let Some(start) = latin_start {
        if normalized.len() - start >= 2 {
            out.insert(normalized[start..].to_owned());
        }
    }

    // CJK runs -> whole run if <= 2 chars, else overlapping bigrams.
    let mut run: Vec<char> = Vec::new();
    let flush_cjk = |run: &mut Vec<char>, out: &mut HashSet<String>| {
        if run.is_empty() {
            return;
        }
        if run.len() <= 2 {
            out.insert(run.iter().collect());
        } else {
            for win in run.windows(2) {
                let mut bigram = String::with_capacity(8);
                bigram.push(win[0]);
                bigram.push(win[1]);
                out.insert(bigram);
            }
        }
        run.clear();
    };
    for ch in normalized.chars() {
        if is_cjk_char(ch) {
            run.push(ch);
        } else {
            flush_cjk(&mut run, &mut out);
        }
    }
    flush_cjk(&mut run, &mut out);

    out
}

pub(super) fn text_similarity(a: &str, b: &str) -> f64 {
    let na = normalize_plan_text(a);
    let nb = normalize_plan_text(b);
    if na.is_empty() || nb.is_empty() {
        return 0.0;
    }
    if na == nb {
        return 1.0;
    }

    let ta = tokens_of(&na);
    let tb = tokens_of(&nb);
    if ta.is_empty() || tb.is_empty() {
        return 0.0;
    }

    let shared = ta.iter().filter(|tok| tb.contains(*tok)).count();
    let dice = (2.0 * shared as f64) / ((ta.len() + tb.len()) as f64);

    let (shorter, longer) = if na.chars().count() <= nb.chars().count() {
        (&na, &nb)
    } else {
        (&nb, &na)
    };
    let shorter_units = super::utf16_len(shorter);
    let longer_units = super::utf16_len(longer);
    if shorter_units >= 3 && longer.contains(shorter.as_str()) {
        let contain = (0.5 + (0.45 * shorter_units as f64) / (longer_units as f64)).min(0.95);
        return dice.max(contain);
    }
    dice
}
