//! Lightweight read-only resource projections (`action: "resources"`) for `tasks` and
//! `workflows`, matching `native/desktop/preview/live-search.ts`,
//! `src/agent-host/workflow/views.ts`, and `src/agent-host/workflow/library.ts`.

use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use serde_json::{Map, Value, json};

use super::redact::{folder_basename, safe_id, safe_line};
use super::state::{
    ERR_NEEDS_HOST, check_cancelled, inspect_threads_schema, is_fake_agent_id,
    is_symlink_or_reparse, json_safe_nonneg_u64, open_threads_db, probe_rel_entry,
    validate_profile_root,
};

const MAX_RESOURCE_ITEMS: usize = 200;
const MAX_TITLE_UNITS: usize = 160;
const MAX_META_UNITS: usize = 120;
const WORKFLOW_ID_CHARS: usize = 64;

pub(super) fn handle_resources(
    profile: &Path,
    want_tasks: bool,
    want_workflows: bool,
    cancel: Option<&AtomicBool>,
) -> Result<Value, &'static str> {
    check_cancelled(cancel)?;
    if !validate_profile_root(profile)? {
        let mut reply = Map::new();
        reply.insert("action".to_owned(), Value::String("resources".to_owned()));
        if want_tasks {
            reply.insert("tasks".to_owned(), empty_bucket());
        }
        if want_workflows {
            reply.insert("workflows".to_owned(), empty_bucket());
        }
        return Ok(Value::Object(reply));
    }

    let workflows = if want_workflows {
        check_cancelled(cancel)?;
        Some(fetch_workflows(profile)?)
    } else {
        None
    };
    let tasks = if want_tasks {
        Some(fetch_tasks(profile, cancel)?)
    } else {
        None
    };

    let mut reply = Map::with_capacity(3);
    reply.insert("action".to_owned(), Value::String("resources".to_owned()));
    if let Some(bucket) = tasks {
        reply.insert("tasks".to_owned(), bucket);
    }
    if let Some(bucket) = workflows {
        reply.insert("workflows".to_owned(), bucket);
    }
    Ok(Value::Object(reply))
}

fn empty_bucket() -> Value {
    json!({
        "items": [],
        "truncated": false,
        "error": null,
    })
}

/// Supports empty workflow libraries (and folders containing only non-workflow helper files)
/// locally without starting Node. Whenever any valid workflow `.yaml`/`.yml` file exists on disk,
/// fails closed with `Err("needs_host")` because `kettu-host-core` has no YAML 1.2 parser crate
/// yet and full workflow projection also requires tool/MCP/skill validation and UI locale lookup.
fn fetch_workflows(profile: &Path) -> Result<Value, &'static str> {
    let Some((dir, meta)) = probe_rel_entry(profile, &["workflows"])? else {
        return Ok(empty_bucket());
    };
    if !meta.is_dir() {
        return Err(ERR_NEEDS_HOST);
    }
    let entries = fs::read_dir(&dir).map_err(|_| ERR_NEEDS_HOST)?;
    for entry in entries {
        let entry = entry.map_err(|_| ERR_NEEDS_HOST)?;
        let entry_meta = fs::symlink_metadata(entry.path()).map_err(|_| ERR_NEEDS_HOST)?;
        if is_symlink_or_reparse(&entry_meta) {
            return Err(ERR_NEEDS_HOST);
        }
        if entry_meta.is_file()
            && let Some(name) = entry.file_name().to_str()
            && is_workflow_yaml_filename(name)
        {
            return Err(ERR_NEEDS_HOST);
        }
    }
    Ok(empty_bucket())
}

/// Matches `fileStemId` in `src/agent-host/workflow/library.ts`: `.yaml`/`.yml` (case-insensitive)
/// with a lowercased stem matching `^[a-z0-9][a-z0-9-]*$` and length `<= WORKFLOW_ID_CHARS`.
fn is_workflow_yaml_filename(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let stem = lower
        .strip_suffix(".yaml")
        .or_else(|| lower.strip_suffix(".yml"));
    let Some(id) = stem else {
        return false;
    };
    if id.is_empty() || id.len() > WORKFLOW_ID_CHARS {
        return false;
    }
    let bytes = id.as_bytes();
    bytes[0].is_ascii_alphanumeric()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
}

fn fetch_tasks(profile: &Path, cancel: Option<&AtomicBool>) -> Result<Value, &'static str> {
    check_cancelled(cancel)?;
    let Some(conn) = open_threads_db(profile)? else {
        return Ok(empty_bucket());
    };
    let schema = inspect_threads_schema(&conn)?;
    if !schema.has_workflow_tasks {
        return Ok(empty_bucket());
    }

    let mut stmt = conn
        .prepare("SELECT json FROM workflow_tasks ORDER BY updated_at DESC")
        .map_err(|_| ERR_NEEDS_HOST)?;
    let mut rows = stmt.query([]).map_err(|_| ERR_NEEDS_HOST)?;

    let mut parsed_tasks: Vec<(u64, ProjectedTask)> = Vec::new();
    let mut seen_rows = 0usize;
    while let Some(row) = rows.next().map_err(|_| ERR_NEEDS_HOST)? {
        if seen_rows & 63 == 0 {
            check_cancelled(cancel)?;
        }
        seen_rows += 1;
        let raw_json: String = row.get(0).map_err(|_| ERR_NEEDS_HOST)?;
        let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&raw_json) else {
            // Matches ThreadDb::taskAll: unreadable task JSON rows are skipped.
            continue;
        };
        if let Some(projected) = project_task_record(&obj) {
            parsed_tasks.push((projected.updated_at, projected));
        }
    }

    // Match TaskEngine.list(): descending by updatedAt.
    parsed_tasks.sort_by(|a, b| b.0.cmp(&a.0));

    let mut items = Vec::with_capacity(parsed_tasks.len().min(MAX_RESOURCE_ITEMS));
    let mut seen = HashSet::new();
    let mut truncated = false;

    for (_, task) in parsed_tasks {
        if !seen.insert(task.id.clone()) {
            continue;
        }
        if items.len() == MAX_RESOURCE_ITEMS {
            truncated = true;
            break;
        }
        items.push(json!({
            "id": task.id,
            "title": task.title,
            "workflowName": task.workflow_name,
            "projectName": task.project_name,
            "branch": task.branch,
            "status": task.status,
            "running": task.running,
            "needsYou": task.needs_you,
            "error": task.error,
            "pinned": task.pinned,
            "updatedAt": task.updated_at,
        }));
    }

    Ok(json!({
        "items": items,
        "truncated": truncated,
        "error": null,
    }))
}

struct ProjectedTask {
    id: String,
    title: String,
    workflow_name: String,
    project_name: Option<String>,
    branch: Option<String>,
    status: &'static str,
    running: bool,
    needs_you: bool,
    error: bool,
    pinned: bool,
    updated_at: u64,
}

fn is_working_round_state(state: &str) -> bool {
    matches!(state, "starting" | "working" | "picking")
}

fn is_valid_task_id(id: &str) -> bool {
    id.len() == 14
        && id.starts_with("t-")
        && id[2..]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn project_task_record(raw: &Map<String, Value>) -> Option<ProjectedTask> {
    let raw_id = raw.get("id").and_then(Value::as_str)?;
    if !is_valid_task_id(raw_id) {
        return None;
    }
    if raw.get("archivedAt").is_some_and(|v| !v.is_null()) {
        return None;
    }
    let status = match raw.get("status").and_then(Value::as_str)? {
        "running" => "running",
        "done" => "done",
        "dropped" => "dropped",
        "cancelled" => "cancelled",
        _ => return None,
    };
    let updated_at = raw.get("updatedAt").and_then(json_safe_nonneg_u64)?;
    let rounds = raw.get("rounds").and_then(Value::as_array)?;
    let waiting = raw.get("waiting").and_then(Value::as_array)?;
    let lanes = raw.get("lanes").and_then(Value::as_array)?;
    if lanes.is_empty() {
        return None;
    }

    // Collect distinct agent IDs from rounds, matching summaryOf().
    let mut agents: Vec<&str> = Vec::new();
    for round in rounds {
        let Some(r_obj) = round.as_object() else {
            return None;
        };
        if let Some(agent_id) = r_obj
            .get("by")
            .and_then(Value::as_object)
            .and_then(|by| by.get("agentId"))
            .and_then(Value::as_str)
            && !agents.contains(&agent_id)
        {
            agents.push(agent_id);
        }
    }
    if !agents.is_empty() && agents.iter().all(|a| is_fake_agent_id(a)) {
        return None;
    }

    let id = safe_id(raw_id)?;
    let workflow_name = safe_line(
        raw.get("workflowName").and_then(Value::as_str)?,
        MAX_META_UNITS,
    );
    if workflow_name.is_empty() {
        return None;
    }
    let raw_title = raw.get("title").and_then(Value::as_str).unwrap_or("");
    let title_cleaned = safe_line(raw_title, MAX_TITLE_UNITS);
    let title = if title_cleaned.is_empty() {
        workflow_name.clone()
    } else {
        title_cleaned
    };

    let project_name = raw
        .get("projectPath")
        .and_then(Value::as_str)
        .and_then(|p| folder_basename(p, MAX_META_UNITS));

    let branch = lanes
        .iter()
        .filter_map(Value::as_object)
        .find(|lane| lane.get("id").and_then(Value::as_str) == Some("main"))
        .and_then(|lane| lane.get("worktree"))
        .and_then(Value::as_object)
        .and_then(|wt| wt.get("branch"))
        .and_then(Value::as_str)
        .map(|b| safe_line(b, MAX_META_UNITS))
        .filter(|b| !b.is_empty());

    let breaker_tripped = raw
        .get("circuitBreaker")
        .and_then(Value::as_object)
        .and_then(|cb| cb.get("tripped"))
        .is_some_and(|v| !v.is_null());

    let running = !breaker_tripped
        && rounds.iter().filter_map(Value::as_object).any(|round| {
            let state = round.get("state").and_then(Value::as_str).unwrap_or("");
            if state == "queued" {
                return true;
            }
            if !is_working_round_state(state) {
                return false;
            }
            let limited = round.get("limited").is_some_and(|v| !v.is_null());
            let awaiting_user = round.get("awaitingUser").and_then(Value::as_bool) == Some(true);
            let has_question = round.get("question").is_some_and(|v| !v.is_null());
            let paused = round.get("pausedByCircuitBreaker").and_then(Value::as_bool) == Some(true);
            !limited && !awaiting_user && !has_question && !paused
        });

    let (needs_you, error) = compute_needs(status, breaker_tripped, raw, rounds, waiting);
    let pinned = raw.get("pinnedAt").is_some_and(|v| !v.is_null());

    Some(ProjectedTask {
        id,
        title,
        workflow_name,
        project_name,
        branch,
        status,
        running,
        needs_you,
        error,
        pinned,
        updated_at,
    })
}

fn compute_needs(
    status: &str,
    breaker_tripped: bool,
    raw: &Map<String, Value>,
    rounds: &[Value],
    waiting: &[Value],
) -> (bool, bool) {
    if status != "running" {
        return (false, false);
    }
    let mut needs_you = breaker_tripped;
    let mut error = false;

    let ending = raw.get("ending").and_then(Value::as_object);
    let ending_round_id = ending
        .and_then(|e| e.get("roundId"))
        .and_then(Value::as_str);
    let agent_merges = ending
        .and_then(|e| e.get("byAgent"))
        .and_then(Value::as_bool)
        == Some(true)
        && ending_round_id.is_some_and(|rid| {
            rounds.iter().filter_map(Value::as_object).any(|r| {
                r.get("id").and_then(Value::as_str) == Some(rid)
                    && r.get("state")
                        .and_then(Value::as_str)
                        .is_some_and(is_working_round_state)
            })
        });
    let end_merge = ending.is_some_and(|e| {
        let has_conflicts = e
            .get("conflicts")
            .and_then(Value::as_array)
            .is_some_and(|c| !c.is_empty());
        let has_err = e.get("error").is_some_and(|v| !v.is_null());
        (has_conflicts || has_err) && !agent_merges
    });

    for round in rounds.iter().filter_map(Value::as_object) {
        if end_merge && round.get("id").and_then(Value::as_str) == ending_round_id {
            continue;
        }
        let state = round.get("state").and_then(Value::as_str).unwrap_or("");
        match state {
            "person" | "reviewing" => needs_you = true,
            "stuck" if round.get("stuck").is_some_and(|v| !v.is_null()) => {
                needs_you = true;
                error = true;
            }
            _ if is_working_round_state(state) => {
                let limited = round.get("limited").is_some_and(|v| !v.is_null());
                let asking = round.get("asking").and_then(Value::as_bool) == Some(true);
                let has_question = round
                    .get("question")
                    .and_then(Value::as_str)
                    .is_some_and(|q| !q.is_empty());
                let has_session = round
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty());
                if limited || ((asking || has_question) && has_session) {
                    needs_you = true;
                }
            }
            _ => {}
        }
    }

    for item in waiting.iter().filter_map(Value::as_object) {
        if let Some(blocked) = item.get("blocked").and_then(Value::as_object)
            && blocked.get("kind").and_then(Value::as_str) != Some("picking")
        {
            needs_you = true;
        }
    }

    if end_merge {
        needs_you = true;
        error = true;
    }

    (needs_you, error)
}
