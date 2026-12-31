//! Per-row model-requests inspector pagination and projection.
//!
//! Mirrors `native/desktop/preview/requests.ts` (`LiveRequestPages`, `liveRequestsPage`,
//! `promptPrefix`) and `native/desktop/src/requests.rs` (`RequestPage`).

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::{json_u64_opt, sanitize_diagnostic_text};

const REQUESTS_PAGE: usize = 50;

const ALLOWED_SOURCES: &[&str] = &[
    "claude",
    "codex",
    "opencode",
    "cline",
    "antigravity",
    "pi",
    "omp",
    "acp",
];

const ALLOWED_ACTION_KINDS: &[&str] = &[
    "thinking", "read", "search", "edit", "run", "web", "agent", "reply", "tool",
];

const ALLOWED_PART_KINDS: &[&str] = &[
    "prompt",
    "tool-result",
    "attachment",
    "thinking",
    "text",
    "tool-call",
];

// Never pass a free-form provider action label or its arguments through to GPUI.
const KNOWN_TOOLS: &[&str] = &[
    "manage_task",
    "update_steps",
    "update_plan",
    "set_plan",
    "list_dir",
    "read_file",
    "view_file",
    "write_to_file",
    "replace_file_content",
    "run_command",
    "exec_command",
    "write_stdin",
    "grep_search",
    "find_by_name",
    "apply_patch",
    "spawn_agent",
    "send_message",
    "Read",
    "Write",
    "Edit",
    "Bash",
    "Grep",
    "Glob",
    "Task",
    "Agent",
];

#[derive(Clone, Debug)]
struct Cursor {
    token: u32,
    before: Option<String>,
    first: Option<String>,
    source: String,
    ordinals: Option<HashMap<String, u64>>,
}

#[derive(Clone, Debug)]
struct LatestPage {
    token: u32,
    source: String,
    ids: HashSet<String>,
    acp_head: Option<String>,
}

/// One continuation state per attached row. Neither provider cursors nor raw turn IDs cross the wire.
#[derive(Clone, Debug, Default)]
pub(super) struct RequestPagesState {
    next: Option<Cursor>,
    overview: Option<Value>,
    latest: Option<LatestPage>,
}

fn slice_utf16(text: &str, max_units: usize) -> &str {
    let mut units = 0usize;
    for (idx, ch) in text.char_indices() {
        let len = ch.len_utf16();
        if units + len > max_units {
            return &text[..idx];
        }
        units += len;
    }
    text
}

/// Normalized excerpt key matching `promptPrefix` in `native/desktop/preview/requests.ts`.
pub(super) fn prompt_prefix(text: &str) -> String {
    let head = slice_utf16(text, 400);
    let collapsed = head.split_whitespace().collect::<Vec<_>>().join(" ");
    slice_utf16(&collapsed, 160).to_owned()
}

fn preview(text: &str) -> String {
    let scrubbed = sanitize_diagnostic_text(text).unwrap_or_default();
    scrubbed.chars().take(240).collect()
}

fn opaque_id(input: &str) -> String {
    let digest = Sha256::digest(input.as_bytes());
    let mut hex = String::with_capacity(32);
    for byte in &digest[..16] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn row_key(turn_id: &str, req_id: &str) -> String {
    let serialized = serde_json::to_string(&[turn_id, req_id]).unwrap_or_default();
    opaque_id(&serialized)
}

fn is_valid_model_label(model: &str) -> bool {
    let len = model.len();
    (1..=80).contains(&len)
        && model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn parse_optional_u64(val: Option<&Value>) -> Result<Option<u64>, ()> {
    match val {
        None | Some(Value::Null) => Ok(None),
        Some(v) => json_u64_opt(Some(v)).map(Some).ok_or(()),
    }
}

fn parse_count(val: Option<&Value>) -> Result<u64, ()> {
    json_u64_opt(val).ok_or(())
}

fn project_tokens(raw: &Value) -> Result<Value, ()> {
    let obj = raw.as_object().ok_or(())?;
    Ok(json!({
        "input": parse_optional_u64(obj.get("input"))?,
        "cacheRead": parse_optional_u64(obj.get("cacheRead"))?,
        "cacheWrite": parse_optional_u64(obj.get("cacheWrite"))?,
        "output": parse_optional_u64(obj.get("output"))?,
        "reasoning": parse_optional_u64(obj.get("reasoning"))?,
    }))
}

fn project_live_parts(raw: Option<&Value>) -> Result<Vec<Value>, ()> {
    let arr = raw.and_then(Value::as_array).ok_or(())?;
    let mut order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, (String, u64, bool)> = HashMap::new();

    for item in arr {
        let obj = item.as_object().ok_or(())?;
        let raw_kind = obj.get("kind").and_then(Value::as_str).unwrap_or("");
        let label = if ALLOWED_PART_KINDS.contains(&raw_kind) {
            raw_kind
        } else {
            "other"
        };
        let error = obj.get("error").and_then(Value::as_bool) == Some(true);
        let item_count = match obj.get("count") {
            None | Some(Value::Null) => 1u64,
            Some(v) => parse_count(Some(v))?,
        };
        let key = if error {
            format!("{label}-error")
        } else {
            label.to_owned()
        };
        if let Some((_, count, _)) = groups.get_mut(&key) {
            *count = count.checked_add(item_count).ok_or(())?;
        } else {
            order.push(key.clone());
            groups.insert(key, (label.to_owned(), item_count, error));
        }
    }

    Ok(order
        .into_iter()
        .filter_map(|key| {
            groups.remove(&key).map(|(label, count, error)| {
                json!({
                    "label": label,
                    "count": count,
                    "error": error,
                    "preview": "",
                })
            })
        })
        .collect())
}

fn project_live_row(
    request: &Map<String, Value>,
    turn: &Map<String, Value>,
    turn_index: Option<u64>,
    turn_prompt: &str,
) -> Result<(String, Value), ()> {
    let req_id = request.get("id").and_then(Value::as_str).ok_or(())?;
    let req_turn_id = request.get("turnId").and_then(Value::as_str).ok_or(())?;
    let turn_id = turn
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or(req_turn_id);
    let status = request.get("status").and_then(Value::as_str).ok_or(())?;
    if !matches!(status, "done" | "running" | "failed") {
        return Err(());
    }
    let sent_at = parse_optional_u64(request.get("sentAt"))?;
    let ended_at = parse_optional_u64(request.get("endedAt"))?;
    let elapsed = match (sent_at, ended_at) {
        (Some(s), Some(e)) => Some(e.saturating_sub(s)),
        _ => None,
    };
    let records = parse_count(request.get("records"))?;
    let dropped = match request.get("dropped") {
        None | Some(Value::Null) => 0u64,
        Some(v) => parse_count(Some(v))?,
    };
    let tokens = project_tokens(request.get("tokens").ok_or(())?)?;
    let sent = project_live_parts(request.get("sent"))?;
    let received = project_live_parts(request.get("received"))?;
    let started_at = parse_optional_u64(turn.get("startedAt"))?;

    let actions_arr = request.get("actions").and_then(Value::as_array).ok_or(())?;
    let mut action_kinds: Vec<String> = Vec::new();
    let mut seen_kinds: HashSet<String> = HashSet::new();
    let mut main_tool: Option<String> = None;
    let mut calls: u64 = 0;
    let mut tools: u64 = 0;
    for action in actions_arr {
        let a = action.as_object().ok_or(())?;
        let raw_kind = a.get("kind").and_then(Value::as_str).unwrap_or("");
        let kind = if ALLOWED_ACTION_KINDS.contains(&raw_kind) {
            raw_kind
        } else {
            "tool"
        };
        if seen_kinds.insert(kind.to_owned()) {
            action_kinds.push(kind.to_owned());
        }
        if matches!(kind, "thinking" | "reply") {
            continue;
        }
        if calls == 0
            && let Some(label) = a.get("label").and_then(Value::as_str)
            && KNOWN_TOOLS.contains(&label)
        {
            main_tool = Some(label.to_owned());
        }
        calls += 1;
        let cnt = parse_count(a.get("count"))?;
        tools = tools.checked_add(cnt).ok_or(())?;
    }

    let model_prompt = request
        .get("model")
        .and_then(Value::as_str)
        .filter(|m| is_valid_model_label(m))
        .map(preview)
        .unwrap_or_default();

    let id = row_key(req_turn_id, req_id);
    let mut out = Map::new();
    out.insert("id".to_owned(), Value::String(id.clone()));
    out.insert("turn".to_owned(), Value::String(opaque_id(turn_id)));
    out.insert(
        "turnIndex".to_owned(),
        turn_index.map_or(Value::Null, Value::from),
    );
    out.insert(
        "turnPrompt".to_owned(),
        Value::String(turn_prompt.to_owned()),
    );
    out.insert(
        "startedAt".to_owned(),
        started_at.map_or(Value::Null, Value::from),
    );
    out.insert(
        "actions".to_owned(),
        Value::Array(action_kinds.into_iter().map(Value::String).collect()),
    );
    if let Some(tool_name) = main_tool {
        out.insert("toolName".to_owned(), Value::String(tool_name));
    }
    out.insert("singleTool".to_owned(), Value::Bool(calls == 1));
    out.insert("tools".to_owned(), Value::from(tools));
    out.insert("prompt".to_owned(), Value::String(model_prompt));
    out.insert(
        "sentAt".to_owned(),
        sent_at.map_or(Value::Null, Value::from),
    );
    out.insert(
        "elapsed".to_owned(),
        elapsed.map_or(Value::Null, Value::from),
    );
    out.insert("status".to_owned(), Value::String(status.to_owned()));
    out.insert("stop".to_owned(), Value::Null);
    out.insert("records".to_owned(), Value::from(records));
    out.insert("dropped".to_owned(), Value::from(dropped));
    out.insert("tokens".to_owned(), tokens);
    out.insert("sent".to_owned(), Value::Array(sent));
    out.insert("received".to_owned(), Value::Array(received));
    Ok((id, Value::Object(out)))
}

fn extract_ordinals(overview: Option<&Value>) -> Option<HashMap<String, u64>> {
    let turns = overview?.get("turns")?.as_object()?;
    let mut map = HashMap::with_capacity(turns.len());
    for (k, v) in turns {
        if let Some(n) = json_u64_opt(Some(v)) {
            map.insert(k.clone(), n);
        }
    }
    Some(map)
}

fn previous_page_before(page: &Map<String, Value>, cursor: Option<&Cursor>) -> Option<String> {
    let cur = cursor?;
    let first = cur.first.as_deref()?;
    if cur.before.is_some() {
        return None;
    }
    let before = page.get("before").and_then(Value::as_str)?;
    if page.get("source").and_then(Value::as_str) != Some(cur.source.as_str()) {
        return None;
    }
    let turns = page.get("turns").and_then(Value::as_array)?;
    let found = turns.iter().any(|t| {
        t.get("requests")
            .and_then(Value::as_array)
            .is_some_and(|reqs| {
                reqs.iter().any(|r| {
                    let tid = r.get("turnId").and_then(Value::as_str).unwrap_or("");
                    let rid = r.get("id").and_then(Value::as_str).unwrap_or("");
                    row_key(tid, rid) == first
                })
            })
    });
    if found { None } else { Some(before.to_owned()) }
}

struct ProjectedPage {
    source: String,
    row_ids: Vec<String>,
    rows: Vec<Value>,
    more: bool,
    split: bool,
    summary: Value,
    latest: bool,
}

fn project_live_requests_page(
    page: &Map<String, Value>,
    overview: Option<&Value>,
    visible_prompts: &HashSet<String>,
    cursor: Option<&Cursor>,
) -> Result<ProjectedPage, ()> {
    let source = page.get("source").and_then(Value::as_str).ok_or(())?;
    if !ALLOWED_SOURCES.contains(&source) {
        return Err(());
    }
    if let Some(cur) = cursor
        && cur.source != source
    {
        return Err(());
    }
    let turns = page.get("turns").and_then(Value::as_array).ok_or(())?;
    let overview_ordinals = extract_ordinals(overview);
    let ordinals = overview_ordinals
        .as_ref()
        .or_else(|| cursor.and_then(|c| c.ordinals.as_ref()));

    let mut rows: Vec<Value> = Vec::new();
    let mut row_ids: Vec<String> = Vec::new();
    let mut seeking = cursor.and_then(|c| c.first.as_deref());
    let mut split = false;

    'turns: for turn_val in turns.iter().rev() {
        let turn = turn_val.as_object().ok_or(())?;
        let turn_id = turn.get("id").and_then(Value::as_str).unwrap_or("");
        let index = match turn.get("index") {
            Some(v) if !v.is_null() => Some(parse_count(Some(v))?),
            _ => ordinals.and_then(|m| m.get(turn_id).copied()),
        };
        let prefix = prompt_prefix(turn.get("prompt").and_then(Value::as_str).unwrap_or(""));
        let prompt = if !prefix.is_empty() && visible_prompts.contains(&prefix) {
            preview(&prefix)
        } else {
            String::new()
        };
        let reqs = turn.get("requests").and_then(Value::as_array).ok_or(())?;
        for req_val in reqs.iter().rev() {
            let req = req_val.as_object().ok_or(())?;
            let rid = req.get("id").and_then(Value::as_str).ok_or(())?;
            let rtid = req.get("turnId").and_then(Value::as_str).ok_or(())?;
            if let Some(seek_id) = seeking {
                if row_key(rtid, rid) == seek_id {
                    seeking = None;
                }
                continue;
            }
            if rows.len() == REQUESTS_PAGE {
                split = true;
                break 'turns;
            }
            let (id, row) = project_live_row(req, turn, index, &prompt)?;
            row_ids.push(id);
            rows.push(row);
        }
    }

    if seeking.is_some() || (cursor.is_some() && rows.is_empty()) {
        return Err(());
    }

    rows.reverse();
    row_ids.reverse();

    let whole = page.get("whole").and_then(Value::as_bool) == Some(true);
    let summary = if source == "acp" && whole {
        json!({
            "requests": turns.len(),
            "tokens": Value::Null,
            "costUsd": Value::Null,
        })
    } else if let Some(ov) = overview.and_then(Value::as_object)
        && ov.get("source").and_then(Value::as_str) == Some(source)
    {
        let requests = parse_optional_u64(ov.get("requests"))?;
        let tokens = match ov.get("tokens") {
            None | Some(Value::Null) => Value::Null,
            Some(v) => project_tokens(v)?,
        };
        let cost = ov
            .get("costUsd")
            .and_then(Value::as_f64)
            .filter(|c| c.is_finite() && *c >= 0.0);
        json!({
            "requests": requests,
            "tokens": tokens,
            "costUsd": cost,
        })
    } else {
        Value::Null
    };

    let page_before_present = page
        .get("before")
        .is_some_and(|v| !v.is_null() && v.as_str().is_some());
    let latest = page.get("latest").and_then(Value::as_bool) == Some(true);

    Ok(ProjectedPage {
        source: source.to_owned(),
        row_ids,
        rows,
        more: split || page_before_present,
        split,
        summary,
        latest,
    })
}

impl RequestPagesState {
    /// Fetches and projects a model-requests page, returning `None` (`page: null` on the wire)
    /// whenever the cursor expired, the host has no page, or validation fails.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn read<F>(
        &mut self,
        session_id: &str,
        token: u32,
        older: Option<u32>,
        refresh: Option<u32>,
        visible_prompts: &HashSet<String>,
        running: bool,
        rpc: &mut F,
    ) -> Option<Value>
    where
        F: FnMut(&str, Value) -> Result<Value, &'static str>,
    {
        let mut cursor = match older {
            None => None,
            Some(older_tok) => {
                let next = self.next.as_ref()?;
                if next.token != older_tok {
                    return None;
                }
                Some(next.clone())
            }
        };

        let reuse = running
            && refresh.is_some()
            && self
                .latest
                .as_ref()
                .is_some_and(|l| Some(l.token) == refresh);

        let mut page_params = json!({ "sessionId": session_id });
        if let Some(before) = cursor.as_ref().and_then(|c| c.before.as_deref()) {
            page_params["before"] = Value::String(before.to_owned());
        }
        let mut host_page = rpc("sessions.modelRequests", page_params).ok()?;
        if host_page.is_null() {
            return None;
        }

        let (overview_val, overview_failed) = if cursor.is_some() {
            (None, false)
        } else if reuse && self.overview.is_some() {
            (self.overview.clone(), false)
        } else {
            match rpc(
                "sessions.modelRequestsOverview",
                json!({ "sessionId": session_id }),
            ) {
                Ok(val) if !val.is_null() => (Some(val), false),
                Ok(_) => (None, false),
                Err(_) => (None, true),
            }
        };

        if let Some(page_obj) = host_page.as_object()
            && let Some(before) = previous_page_before(page_obj, cursor.as_ref())
            && let Some(cur) = cursor.as_mut()
        {
            cur.before = Some(before.clone());
            host_page = rpc(
                "sessions.modelRequests",
                json!({ "sessionId": session_id, "before": before }),
            )
            .ok()?;
            if host_page.is_null() {
                return None;
            }
        }

        let page_obj = host_page.as_object()?;
        let page_source = page_obj.get("source").and_then(Value::as_str)?;
        let matching_overview = overview_val
            .as_ref()
            .filter(|ov| ov.get("source").and_then(Value::as_str) == Some(page_source));

        let projected = project_live_requests_page(
            page_obj,
            matching_overview,
            visible_prompts,
            cursor.as_ref(),
        )
        .ok()?;

        let page_before = page_obj
            .get("before")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if !projected.split
            && let Some(cur_before) = cursor.as_ref().and_then(|c| c.before.as_deref())
            && page_before.as_deref() == Some(cur_before)
        {
            return None;
        }

        let whole = page_obj.get("whole").and_then(Value::as_bool) == Some(true);
        let acp_head = if page_source == "acp" && whole {
            page_obj
                .get("turns")
                .and_then(Value::as_array)
                .and_then(|t| t.first())
                .and_then(|t| t.get("requests"))
                .and_then(Value::as_array)
                .and_then(|r| r.first())
                .and_then(Value::as_object)
                .and_then(|head| {
                    let tid = head.get("turnId")?.as_str()?;
                    let rid = head.get("id")?.as_str()?;
                    let dropped = json_u64_opt(head.get("dropped")).unwrap_or(0);
                    Some(format!("{}:{dropped}", row_key(tid, rid)))
                })
        } else {
            None
        };

        let first_row_id = projected.row_ids.first().cloned();
        let merge = refresh.is_some()
            && self.latest.as_ref().is_some_and(|latest| {
                Some(latest.token) == refresh
                    && (!whole || (acp_head.is_some() && acp_head == latest.acp_head))
                    && projected.more
                    && latest.source == projected.source
                    && first_row_id
                        .as_deref()
                        .is_some_and(|fid| latest.ids.contains(fid))
            });

        if cursor.is_none() {
            self.overview = matching_overview.map(|ov| {
                let mut cloned = ov.clone();
                if let Some(obj) = cloned.as_object_mut() {
                    obj.insert("system".to_owned(), Value::Null);
                }
                cloned
            });
            self.latest = Some(LatestPage {
                token,
                source: projected.source.clone(),
                ids: projected.row_ids.iter().cloned().collect(),
                acp_head,
            });
        } else if let Some(latest) = self.latest.as_mut() {
            latest.token = token;
        }

        if merge {
            if let Some(next) = self.next.as_mut() {
                next.token = token;
                if next.before.is_none() {
                    next.before = previous_page_before(page_obj, Some(next));
                }
            }
            return Some(json!({
                "source": projected.source,
                "rows": projected.rows,
                "more": self.next.is_some(),
                "summary": projected.summary,
                "latest": projected.latest,
                "merge": true,
                "overviewFailed": overview_failed,
            }));
        }

        self.next = if projected.more {
            let ordinals = extract_ordinals(matching_overview)
                .or_else(|| cursor.as_ref().and_then(|c| c.ordinals.clone()));
            Some(Cursor {
                token,
                source: projected.source.clone(),
                ordinals,
                before: if projected.split {
                    cursor.as_ref().and_then(|c| c.before.clone())
                } else {
                    page_before
                },
                first: if projected.split { first_row_id } else { None },
            })
        } else {
            None
        };

        Some(json!({
            "source": projected.source,
            "rows": projected.rows,
            "more": projected.more,
            "summary": projected.summary,
            "latest": projected.latest,
            "overviewFailed": overview_failed,
        }))
    }
}
