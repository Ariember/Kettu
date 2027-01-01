//! Stateful pagination, projection, and data minimization for `Request::Requests`,
//! matching `native/desktop/preview/requests.ts`.

use super::super::*;
use super::readers::{
    ModelRequest, ModelRequestsOverview, ModelRequestsPage, REQUESTS_PAGE, RequestPart,
    RequestTokens, RequestTurn,
};
use super::redact::{preview_240, prompt_prefix};
use super::session::{load_session_meta, visible_user_prompts};
use kettu_host_core::desktop::insights::{InsightsContext, InsightsState};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

const SOURCES: &[&str] = &[
    "claude",
    "codex",
    "opencode",
    "cline",
    "antigravity",
    "pi",
    "omp",
    "acp",
];

const ACTION_KINDS: &[&str] = &[
    "thinking", "read", "search", "edit", "run", "web", "agent", "reply", "tool",
];

const PART_KINDS: &[&str] = &[
    "prompt",
    "tool-result",
    "attachment",
    "thinking",
    "text",
    "tool-call",
];

// Never pass a free-form provider action label or its arguments through to the client.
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

fn opaque(value: &str) -> String {
    let digest = Sha256::digest(value.as_bytes());
    let mut out = String::with_capacity(32);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for &b in &digest[..16] {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub(super) fn row_key(request: &ModelRequest) -> String {
    let payload = json!([request.turn_id, request.id]).to_string();
    opaque(&payload)
}

fn is_safe_model_name(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= 80
        && model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn live_parts(items: &[RequestPart]) -> Vec<Value> {
    let mut order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, (&'static str, u64, bool)> = HashMap::new();
    for part in items {
        let label = if PART_KINDS.contains(&part.kind) {
            part.kind
        } else {
            "other"
        };
        let key = if part.error {
            format!("{label}-error")
        } else {
            label.to_owned()
        };
        if let Some(entry) = groups.get_mut(&key) {
            entry.1 = entry.1.saturating_add(part.count);
        } else {
            order.push(key.clone());
            groups.insert(key, (label, part.count, part.error));
        }
    }
    order
        .into_iter()
        .filter_map(|k| groups.remove(&k))
        .map(|(label, count, error)| {
            json!({
                "label": label,
                "count": count,
                "error": error,
                "preview": "",
            })
        })
        .collect()
}

fn action_summary(request: &ModelRequest) -> (Vec<&'static str>, Option<&str>, bool, u64) {
    let mut kinds: Vec<&'static str> = Vec::new();
    let mut seen: HashSet<&'static str> = HashSet::new();
    let mut main: Option<&str> = None;
    let mut calls: u64 = 0;
    let mut tools: u64 = 0;

    for action in &request.actions {
        let kind = if ACTION_KINDS.contains(&action.kind) {
            action.kind
        } else {
            "tool"
        };
        if seen.insert(kind) {
            kinds.push(kind);
        }
        if kind == "thinking" || kind == "reply" {
            continue;
        }
        if calls == 0 && KNOWN_TOOLS.contains(&action.label.as_str()) {
            main = Some(action.label.as_str());
        }
        calls += 1;
        tools = tools.saturating_add(action.count);
    }
    (kinds, main, calls == 1, tools)
}

fn live_tokens(tokens: &RequestTokens) -> Value {
    json!({
        "input": tokens.input,
        "cacheRead": tokens.cache_read,
        "cacheWrite": tokens.cache_write,
        "output": tokens.output,
        "reasoning": tokens.reasoning,
    })
}

fn live_row(
    request: &ModelRequest,
    turn: &RequestTurn,
    turn_index: Option<u64>,
    turn_prompt: &str,
) -> Result<Value, &'static str> {
    if !matches!(request.status, "done" | "running" | "failed") {
        return Err("request_failed");
    }
    let (actions, tool_name, single_tool, tools) = action_summary(request);
    let prompt = request
        .model
        .as_deref()
        .filter(|m| is_safe_model_name(m))
        .map(preview_240)
        .unwrap_or_default();
    let elapsed = match (request.sent_at, request.ended_at) {
        (Some(s), Some(e)) => Some(e.saturating_sub(s).max(0) as u64),
        _ => None,
    };
    let turn_hash_source = if turn.id.is_empty() {
        request.turn_id.as_str()
    } else {
        turn.id.as_str()
    };

    let mut row = serde_json::Map::new();
    row.insert("id".into(), Value::String(row_key(request)));
    row.insert("turn".into(), Value::String(opaque(turn_hash_source)));
    row.insert(
        "turnIndex".into(),
        turn_index.map_or(Value::Null, Value::from),
    );
    row.insert("turnPrompt".into(), Value::String(turn_prompt.to_owned()));
    row.insert(
        "startedAt".into(),
        turn.started_at.map_or(Value::Null, Value::from),
    );
    row.insert("actions".into(), json!(actions));
    if let Some(name) = tool_name {
        row.insert("toolName".into(), Value::String(name.to_owned()));
    }
    row.insert("singleTool".into(), Value::Bool(single_tool));
    row.insert("tools".into(), Value::from(tools));
    row.insert("prompt".into(), Value::String(prompt));
    row.insert(
        "sentAt".into(),
        request.sent_at.map_or(Value::Null, Value::from),
    );
    row.insert("elapsed".into(), elapsed.map_or(Value::Null, Value::from));
    row.insert("status".into(), Value::String(request.status.to_owned()));
    row.insert("stop".into(), Value::Null);
    row.insert("records".into(), Value::from(request.records));
    row.insert("dropped".into(), Value::from(request.dropped));
    row.insert("tokens".into(), live_tokens(&request.tokens));
    row.insert("sent".into(), Value::Array(live_parts(&request.sent)));
    row.insert(
        "received".into(),
        Value::Array(live_parts(&request.received)),
    );
    Ok(Value::Object(row))
}

#[derive(Clone, Debug)]
struct Cursor {
    token: u32,
    before: Option<String>,
    first: Option<String>,
    source: &'static str,
    ordinals: Option<HashMap<String, u64>>,
}

#[derive(Clone, Debug)]
struct LatestSnapshot {
    token: u32,
    source: &'static str,
    ids: HashSet<String>,
    acp_head: Option<String>,
}

#[derive(Default)]
pub(super) struct LiveRequestPages {
    next: Option<Cursor>,
    overview: Option<ModelRequestsOverview>,
    latest: Option<LatestSnapshot>,
}

fn previous_page(page: &ModelRequestsPage, cursor: Option<&Cursor>) -> Option<String> {
    let cursor = cursor?;
    let first = cursor.first.as_deref()?;
    if cursor.before.is_some() || cursor.source != page.source {
        return None;
    }
    let before = page.before.as_deref()?;
    let still_present = page
        .turns
        .iter()
        .any(|t| t.requests.iter().any(|r| row_key(r) == first));
    (!still_present).then(|| before.to_owned())
}

struct ProjectedPage {
    source: &'static str,
    rows: Vec<Value>,
    row_ids: Vec<String>,
    more: bool,
    split: bool,
    summary: Value,
    latest: bool,
}

fn project_live_page(
    page: &ModelRequestsPage,
    overview: Option<&ModelRequestsOverview>,
    visible_prompts: &HashSet<String>,
    cursor: Option<&Cursor>,
) -> Result<ProjectedPage, &'static str> {
    if !SOURCES.contains(&page.source) || cursor.is_some_and(|c| c.source != page.source) {
        return Err("request_failed");
    }
    let ordinals = overview
        .and_then(|o| o.turns.as_ref())
        .or_else(|| cursor.and_then(|c| c.ordinals.as_ref()));

    let mut rows: Vec<Value> = Vec::new();
    let mut row_ids: Vec<String> = Vec::new();
    let mut seeking = cursor.and_then(|c| c.first.as_deref());
    let mut split = false;

    'turns: for turn in page.turns.iter().rev() {
        let index = turn
            .index
            .or_else(|| ordinals.and_then(|m| m.get(&turn.id).copied()));
        let prefix = prompt_prefix(&turn.prompt);
        let prompt = if !prefix.is_empty() && visible_prompts.contains(&prefix) {
            preview_240(&prefix)
        } else {
            String::new()
        };
        for req in turn.requests.iter().rev() {
            if let Some(target) = seeking {
                if row_key(req) == target {
                    seeking = None;
                }
                continue;
            }
            if rows.len() == REQUESTS_PAGE {
                split = true;
                break 'turns;
            }
            let key = row_key(req);
            rows.push(live_row(req, turn, index, &prompt)?);
            row_ids.push(key);
        }
    }

    if seeking.is_some() || (cursor.is_some() && rows.is_empty()) {
        return Err("request_failed");
    }

    rows.reverse();
    row_ids.reverse();

    let summary = if page.source == "acp" && page.whole {
        json!({
            "requests": page.turns.len() as u64,
            "tokens": Value::Null,
            "costUsd": Value::Null,
        })
    } else if let Some(ov) = overview.filter(|o| o.source == page.source) {
        let cost = ov
            .cost_usd
            .filter(|c| c.is_finite() && *c >= 0.0)
            .map_or(Value::Null, Value::from);
        json!({
            "requests": ov.requests,
            "tokens": ov.tokens.as_ref().map(live_tokens),
            "costUsd": cost,
        })
    } else {
        Value::Null
    };

    Ok(ProjectedPage {
        source: page.source,
        rows,
        row_ids,
        more: split || page.before.is_some(),
        split,
        summary,
        latest: page.latest,
    })
}

impl LiveRequestPages {
    /// Reads and projects one wire page JSON value using caller-supplied fetchers.
    /// Keeps cursor/merge invariants identical to `LiveRequestPages.read` in `preview/requests.ts`.
    pub(super) fn read_value_with<FP, FO>(
        &mut self,
        token: u32,
        older: Option<u32>,
        refresh: Option<u32>,
        visible_prompts: &HashSet<String>,
        running: bool,
        mut fetch_page: FP,
        mut fetch_overview: FO,
    ) -> Result<Option<Value>, &'static str>
    where
        FP: FnMut(Option<&str>) -> Result<Option<ModelRequestsPage>, &'static str>,
        FO: FnMut() -> Result<Option<ModelRequestsOverview>, &'static str>,
    {
        let mut cursor = match older {
            None => None,
            Some(tok) => match &self.next {
                Some(c) if c.token == tok => Some(c.clone()),
                _ => return Err("conflict"),
            },
        };

        let reuse = running
            && refresh.is_some()
            && self
                .latest
                .as_ref()
                .is_some_and(|l| refresh == Some(l.token));

        let Some(mut page) = fetch_page(cursor.as_ref().and_then(|c| c.before.as_deref()))? else {
            return Ok(None);
        };

        let (overview_opt, overview_failed) = if cursor.is_some() {
            (None, false)
        } else if reuse && self.overview.is_some() {
            (self.overview.clone(), false)
        } else {
            match fetch_overview() {
                Ok(ov) => (ov, false),
                Err(_) => (None, true),
            }
        };

        // If a growing last turn pushed the split turn off the newest host page,
        // advance to the predecessor page automatically.
        if let Some(ref mut cur) = cursor
            && let Some(prev_before) = previous_page(&page, Some(cur))
        {
            cur.before = Some(prev_before);
            let Some(next_page) = fetch_page(cur.before.as_deref())? else {
                return Ok(None);
            };
            page = next_page;
        }

        let summary_opt = overview_opt.filter(|o| o.source == page.source);
        let projected = project_live_page(
            &page,
            summary_opt.as_ref(),
            visible_prompts,
            cursor.as_ref(),
        )?;

        if !projected.split
            && let Some(cur_before) = cursor.as_ref().and_then(|c| c.before.as_deref())
            && page.before.as_deref() == Some(cur_before)
        {
            return Err("request_failed");
        }

        let acp_head = if page.source == "acp" && page.whole {
            page.turns
                .first()
                .and_then(|t| t.requests.first())
                .map(|r| format!("{}:{}", row_key(r), r.dropped))
        } else {
            None
        };

        let merge = refresh.is_some()
            && self.latest.as_ref().is_some_and(|latest| {
                refresh == Some(latest.token)
                    && (!page.whole || (acp_head.is_some() && acp_head == latest.acp_head))
                    && projected.more
                    && latest.source == projected.source
                    && projected
                        .row_ids
                        .first()
                        .is_some_and(|id| latest.ids.contains(id))
            });

        if cursor.is_none() {
            self.overview = summary_opt.clone();
            self.latest = Some(LatestSnapshot {
                token,
                source: projected.source,
                ids: projected.row_ids.iter().cloned().collect(),
                acp_head,
            });
        } else if let Some(latest) = &mut self.latest {
            latest.token = token;
        }

        let final_more = if merge {
            if let Some(next) = &mut self.next {
                next.token = token;
                if next.before.is_none() {
                    next.before = previous_page(&page, Some(next));
                }
            }
            self.next.is_some()
        } else {
            self.next = if projected.more {
                Some(Cursor {
                    token,
                    source: projected.source,
                    ordinals: summary_opt
                        .and_then(|s| s.turns)
                        .or_else(|| cursor.as_ref().and_then(|c| c.ordinals.clone())),
                    before: if projected.split {
                        cursor.as_ref().and_then(|c| c.before.clone())
                    } else {
                        page.before.clone()
                    },
                    first: if projected.split {
                        projected.row_ids.first().cloned()
                    } else {
                        None
                    },
                })
            } else {
                None
            };
            projected.more
        };

        Ok(Some(json!({
            "source": projected.source,
            "rows": projected.rows,
            "more": final_more,
            "merge": merge,
            "summary": projected.summary,
            "overviewFailed": overview_failed,
            "latest": projected.latest,
        })))
    }

    pub(super) fn read_with<FP, FO>(
        &mut self,
        token: u32,
        older: Option<u32>,
        refresh: Option<u32>,
        visible_prompts: &HashSet<String>,
        running: bool,
        fetch_page: FP,
        fetch_overview: FO,
    ) -> Result<Option<crate::requests::RequestPage>, &'static str>
    where
        FP: FnMut(Option<&str>) -> Result<Option<ModelRequestsPage>, &'static str>,
        FO: FnMut() -> Result<Option<ModelRequestsOverview>, &'static str>,
    {
        let Some(wire_page) = self.read_value_with(
            token,
            older,
            refresh,
            visible_prompts,
            running,
            fetch_page,
            fetch_overview,
        )?
        else {
            return Ok(None);
        };
        let typed = serde_json::from_value::<crate::requests::RequestPage>(wire_page)
            .map_err(|_| "snapshot_failed")?;
        Ok(Some(typed))
    }
}

fn insights_overview_fallback(
    local: &Local,
    path: &Path,
    resume: &Resume,
    id: usize,
    session_id: &str,
) -> Result<Option<ModelRequestsOverview>, &'static str> {
    let registered = local.registered_agents();
    let locale = local.locale();
    let archived_lookup = |handle: &str| resume.archives.archived_session(handle);
    let turns = &local.turns;
    let is_live_session = |sid: &str| turns.owns(sid);
    let ctx = InsightsContext {
        profile: path,
        raw_settings: &local.raw,
        registered_settings: &registered,
        locale,
        row_id: id,
        bound_session: Some(session_id),
        active_sessions: &resume.sessions,
        archived_lookup: &archived_lookup,
        is_live_session: &is_live_session,
        now_ms: now_ms(),
    };
    let mut state = InsightsState::default();
    let reply = state.handle(&ctx, &json!({ "action": "modelRequestsOverview" }))?;
    if reply.get("available") != Some(&Value::Bool(true)) {
        return Ok(None);
    }
    let Some(ov) = reply.get("overview").and_then(Value::as_object) else {
        return Ok(None);
    };
    let source = match ov.get("source").and_then(Value::as_str) {
        Some("claude") => "claude",
        Some("codex") => "codex",
        Some("opencode") => "opencode",
        Some("cline") => "cline",
        Some("antigravity") => "antigravity",
        Some("pi") => "pi",
        Some("omp") => "omp",
        Some("acp") => "acp",
        _ => return Ok(None),
    };
    let tokens = ov
        .get("tokens")
        .and_then(Value::as_object)
        .map(|t| RequestTokens {
            input: t.get("input").and_then(Value::as_u64),
            cache_read: t.get("cacheRead").and_then(Value::as_u64),
            cache_write: t.get("cacheWrite").and_then(Value::as_u64),
            output: t.get("output").and_then(Value::as_u64),
            reasoning: t.get("reasoning").and_then(Value::as_u64),
        });
    Ok(Some(ModelRequestsOverview {
        source,
        requests: ov.get("requests").and_then(Value::as_u64),
        cost_usd: ov.get("costUsd").and_then(Value::as_f64),
        tokens,
        turns: None,
    }))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_requests(
    local: &Local,
    path: &Path,
    resume: &Resume,
    id: usize,
    epoch: u32,
    session_id: &str,
    token: u32,
    older: Option<u32>,
    refresh: Option<u32>,
    pages: &mut LiveRequestPages,
) -> Option<crate::requests::RequestPage> {
    let Ok(meta) = load_session_meta(path, session_id) else {
        return None;
    };
    if !meta.can_read_live_requests() {
        return None;
    }

    let visible = visible_user_prompts(local, path, resume, id, epoch, session_id);
    let running = local.turns.owns(session_id);

    let result = pages.read_with(
        token,
        older,
        refresh,
        &visible,
        running,
        |before| super::readers::read_page(&meta, before),
        || match super::readers::read_overview(&meta) {
            Ok(Some(ov)) => Ok(Some(ov)),
            Ok(None) => insights_overview_fallback(local, path, resume, id, session_id),
            Err(err) => Err(err),
        },
    );
    result.ok().flatten()
}
