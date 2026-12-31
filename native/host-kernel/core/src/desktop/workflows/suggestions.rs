//! Read-only local handlers for `workflows.suggestions` and
//! `workflows.suggestionFile`.
//!
//! Reads `<profile>/state/workflow-suggestions.json` (`version: 1`) and
//! `<profile>/workflow-cards/<hash>.yaml` with SHA-256 verification, matching
//! `src/agent-host/workflow/suggestions.ts` and
//! `native/desktop/preview/live-workflows.ts`.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};

use crate::desktop::agents::catalog::is_agent_id;

use super::format::parse_workflow;
use super::project::{
    MAX_DESC_CHARS, MAX_DISPLAY_CHARS, TASK_TEXT_CHARS, has_forbidden_control,
    has_forbidden_multiline, project_steps, safe_display, slice_utf16,
};
use super::state::{
    MAX_WORKFLOWS_JSON_BYTES, NEEDS_HOST, WORKFLOW_FILE_BYTES, WORKFLOW_ID_CHARS, is_valid_sha256,
    probe_safe_dir, read_checked_file_bytes, read_verified_snapshot_text, validate_profile_root,
};

const SUGGESTIONS_VERSION: u64 = 1;
const TASK_TITLE_CHARS: usize = 120;
const REASON_MAX: usize = 240;

pub(super) fn is_valid_suggestion_id(id: &str) -> bool {
    let Some(rest) = id.strip_prefix("wfs-") else {
        return false;
    };
    rest.len() == 12
        && rest
            .bytes()
            .all(|b| (b'a'..=b'z').contains(&b) || (b'2'..=b'7').contains(&b))
}

struct StoredSuggestions {
    records: BTreeMap<String, Value>,
}

fn load_suggestions_file(profile: &Path) -> Result<StoredSuggestions, &'static str> {
    if !validate_profile_root(profile)? {
        return Ok(StoredSuggestions {
            records: BTreeMap::new(),
        });
    }
    let state_dir = profile.join("state");
    if !probe_safe_dir(&state_dir)? {
        return Ok(StoredSuggestions {
            records: BTreeMap::new(),
        });
    }
    let path = state_dir.join("workflow-suggestions.json");
    let Some((bytes, _)) = read_checked_file_bytes(&path, MAX_WORKFLOWS_JSON_BYTES)? else {
        return Ok(StoredSuggestions {
            records: BTreeMap::new(),
        });
    };
    let text = String::from_utf8(bytes).map_err(|_| NEEDS_HOST)?;
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let root: Value = serde_json::from_str(trimmed).map_err(|_| NEEDS_HOST)?;
    let obj = root.as_object().ok_or(NEEDS_HOST)?;
    if obj.get("version").and_then(Value::as_u64) != Some(SUGGESTIONS_VERSION) {
        return Err(NEEDS_HOST);
    }
    let raw_suggestions = obj
        .get("suggestions")
        .and_then(Value::as_object)
        .ok_or(NEEDS_HOST)?;
    let mut records = BTreeMap::new();
    for (id, val) in raw_suggestions {
        if is_valid_suggestion_id(id) && val.is_object() {
            records.insert(id.clone(), val.clone());
        }
    }
    Ok(StoredSuggestions { records })
}

fn read_card_text(profile: &Path, hash: &str) -> Result<Option<String>, &'static str> {
    if !is_valid_sha256(hash) {
        return Ok(None);
    }
    let path = profile.join("workflow-cards").join(format!("{hash}.yaml"));
    read_verified_snapshot_text(&path, hash)
}

/// Handles `{ action: "suggestions", sessionId }`.
///
/// `library_usable` checks whether a library workflow `(workflowId, hash)` is
/// currently approved & usable in the local library.
pub(super) fn handle_suggestions<F>(
    profile: &Path,
    session_id: &str,
    mut library_usable: F,
) -> Result<Value, &'static str>
where
    F: FnMut(&str, &str) -> Result<bool, &'static str>,
{
    let stored = load_suggestions_file(profile)?;
    let mut matched: Vec<(&str, &Value, i64)> = Vec::new();
    for (id, val) in &stored.records {
        let Some(rec_sid) = val.get("sessionId").and_then(Value::as_str) else {
            continue;
        };
        if rec_sid != session_id {
            continue;
        }
        let created_at = val.get("createdAt").and_then(Value::as_i64).unwrap_or(0);
        matched.push((id.as_str(), val, created_at));
    }
    matched.sort_by_key(|(_, _, created)| *created);

    let mut suggestions = Vec::new();
    let empty_pins = BTreeMap::new();

    for (id, rec, created_at) in matched {
        let Some(obj) = rec.as_object() else {
            continue;
        };
        let Some(rec_sid) = obj.get("sessionId").and_then(Value::as_str) else {
            continue;
        };
        if rec_sid.trim().is_empty() || has_forbidden_control(rec_sid) {
            continue;
        }
        let Some(hash) = obj.get("hash").and_then(Value::as_str) else {
            continue;
        };
        if !is_valid_sha256(hash) {
            continue;
        }
        let Some(agent_id) = obj.get("agentId").and_then(Value::as_str) else {
            continue;
        };
        if !is_agent_id(agent_id) {
            continue;
        }

        let Some(card_text) = read_card_text(profile, hash)? else {
            continue;
        };
        let parsed = parse_workflow(&card_text)?;
        let Some(workflow) = parsed.workflow else {
            continue;
        };

        let purpose = if obj.get("purpose").and_then(Value::as_str) == Some("save") {
            "save"
        } else {
            "start"
        };
        let source_obj = obj.get("source").and_then(Value::as_object);
        let source_kind = match source_obj
            .and_then(|s| s.get("kind"))
            .and_then(Value::as_str)
        {
            Some("marketplace") => "marketplace",
            Some("draft") => "draft",
            _ => "library",
        };
        let workflow_id = if source_kind == "library" {
            source_obj
                .and_then(|s| s.get("workflowId"))
                .and_then(Value::as_str)
                .map(|s| safe_display(s, WORKFLOW_ID_CHARS))
                .filter(|s| !s.is_empty())
        } else {
            None
        };

        let approves = if source_kind == "library" {
            if let Some(ref wf_id) = workflow_id {
                !library_usable(wf_id, hash)?
            } else {
                true
            }
        } else {
            true
        };

        let steps = project_steps(Some(&workflow), &empty_pins);
        let wf_name_clean = safe_display(&workflow.name, MAX_DISPLAY_CHARS);
        let workflow_name = if wf_name_clean.is_empty() {
            id.to_owned()
        } else {
            wf_name_clean
        };
        let workflow_description = safe_display(&workflow.description, MAX_DESC_CHARS);

        let mut tools = Vec::new();
        if let Some(raw_tools) = obj.get("tools").and_then(Value::as_array) {
            for t in raw_tools {
                let Some(tobj) = t.as_object() else {
                    continue;
                };
                let kind = if tobj.get("kind").and_then(Value::as_str) == Some("skill") {
                    "skill"
                } else {
                    "mcp"
                };
                let Some(ref_str) = tobj.get("ref").and_then(Value::as_str) else {
                    continue;
                };
                let clean_ref = safe_display(ref_str, 120);
                if clean_ref.is_empty() {
                    continue;
                }
                let title = tobj
                    .get("title")
                    .and_then(Value::as_str)
                    .map(|s| safe_display(s, MAX_DISPLAY_CHARS))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| clean_ref.clone());
                let description = tobj
                    .get("description")
                    .and_then(Value::as_str)
                    .map(|s| safe_display(s, MAX_DESC_CHARS))
                    .filter(|s| !s.is_empty());
                let setup = match tobj.get("setup").and_then(Value::as_str) {
                    Some("sign-in") => "sign-in",
                    Some("keys") => "keys",
                    _ => "none",
                };
                tools.push(json!({
                    "kind": kind,
                    "ref": clean_ref,
                    "title": title,
                    "description": description,
                    "setup": setup,
                }));
            }
        }

        let facts_obj = obj.get("facts").and_then(Value::as_object);
        let past_ms = facts_obj
            .and_then(|f| f.get("pastMs"))
            .and_then(Value::as_i64)
            .filter(|&n| n >= 0);
        let runs = facts_obj
            .and_then(|f| f.get("runs"))
            .and_then(Value::as_i64)
            .filter(|&n| n >= 0)
            .unwrap_or(0);
        let worktree = facts_obj
            .and_then(|f| f.get("worktree"))
            .and_then(Value::as_bool);

        let answer_obj = obj.get("answer").and_then(Value::as_object);
        let answer_kind = answer_obj
            .and_then(|a| a.get("kind"))
            .and_then(Value::as_str)
            .map(|s| safe_display(s, 32))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "waiting".to_owned());
        let started_task_id = if answer_kind == "started" {
            answer_obj
                .and_then(|a| a.get("taskId"))
                .and_then(Value::as_str)
                .map(|s| safe_display(s, 64))
                .filter(|s| !s.is_empty())
        } else {
            None
        };
        let saved_workflow_id = if answer_kind == "saved" {
            answer_obj
                .and_then(|a| a.get("workflowId"))
                .and_then(Value::as_str)
                .map(|s| safe_display(s, WORKFLOW_ID_CHARS))
                .filter(|s| !s.is_empty())
        } else {
            None
        };
        let revoked_reason = if answer_kind == "revoked" {
            answer_obj
                .and_then(|a| a.get("reason"))
                .and_then(Value::as_str)
                .map(|s| safe_display(s, REASON_MAX))
                .filter(|s| !s.is_empty())
        } else {
            None
        };

        let task = obj
            .get("task")
            .and_then(Value::as_str)
            .filter(|t| !has_forbidden_multiline(t))
            .map(|t| slice_utf16(t, TASK_TEXT_CHARS))
            .unwrap_or_default();
        let title = obj
            .get("title")
            .and_then(Value::as_str)
            .map(|s| safe_display(s, TASK_TITLE_CHARS))
            .filter(|s| !s.is_empty());

        suggestions.push(json!({
            "id": id,
            "sessionId": rec_sid,
            "purpose": purpose,
            "sourceKind": source_kind,
            "workflowId": workflow_id,
            "workflowName": workflow_name,
            "workflowDescription": workflow_description,
            "stepCount": steps.len(),
            "steps": steps,
            "hash": hash,
            "approves": approves,
            "task": task,
            "title": title,
            "agentId": agent_id,
            "tools": tools,
            "facts": {
                "pastMs": past_ms,
                "runs": runs,
                "worktree": worktree,
            },
            "answerKind": answer_kind,
            "startedTaskId": started_task_id,
            "savedWorkflowId": saved_workflow_id,
            "revokedReason": revoked_reason,
            "createdAt": created_at.max(0),
        }));
    }

    Ok(json!({
        "action": "suggestions",
        "sessionId": session_id,
        "suggestions": suggestions,
    }))
}

/// Handles `{ action: "suggestionFile", id }`.
pub(super) fn handle_suggestion_file(profile: &Path, id: &str) -> Result<Value, &'static str> {
    let stored = load_suggestions_file(profile)?;
    let Some(rec) = stored.records.get(id) else {
        return Err("not_found");
    };
    let Some(hash) = rec.get("hash").and_then(Value::as_str) else {
        return Err("not_found");
    };
    let Some(text) = read_card_text(profile, hash)? else {
        return Err("not_found");
    };
    if has_forbidden_multiline(&text) || text.len() > WORKFLOW_FILE_BYTES {
        return Err("request_failed");
    }
    Ok(json!({
        "action": "suggestionFile",
        "id": id,
        "text": text,
    }))
}
