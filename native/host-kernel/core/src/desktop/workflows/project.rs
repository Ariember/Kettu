//! Credential-free wire projections matching `native/desktop/preview/live-workflows.ts`.
//!
//! Ensures host file paths (`file`), agent origin `sessionId`, and internal
//! fields never cross the desktop wire boundary.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use crate::desktop::agents::catalog::is_agent_id;

use super::diff::build_review_summary;
use super::format::{MAX_WORKFLOW_STEPS, Workflow, WorkflowAstView, WorkflowProblem, WorkflowStep};
use super::state::{
    AUTO_MODEL_ID_CHARS, LibraryRecord, STEP_HOST_CHARS, StepPick, WORKFLOW_FILE_BYTES,
    WorkflowOrigin, is_valid_sha256, is_workflow_permission_mode, sha256_hex,
};

pub(super) const MAX_DISPLAY_CHARS: usize = 160;
pub(super) const MAX_DESC_CHARS: usize = 480;
pub(super) const MAX_PROBLEM_AT_CHARS: usize = 120;
pub(super) const MAX_PROBLEM_MSG_CHARS: usize = 320;
pub(super) const MAX_PROBLEMS: usize = 40;
pub(super) const STEP_ID_MAX: usize = 64;
pub(super) const EFFORT_MAX: usize = 64;
pub(super) const LISTING_ID_MAX: usize = 128;
pub(super) const URL_MAX: usize = 2048;
pub(super) const FILE_NAME_MAX: usize = 255;
pub(super) const TASK_TEXT_CHARS: usize = 100_000;

pub(super) fn has_forbidden_control(value: &str) -> bool {
    value.bytes().any(|b| b < 0x20 || b == 0x7f)
}

pub(super) fn has_forbidden_multiline(value: &str) -> bool {
    value
        .bytes()
        .any(|b| (b < 0x20 && !matches!(b, 0x09 | 0x0a | 0x0d)) || b == 0x7f)
}

pub(super) fn strip_controls(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            let code = c as u32;
            if code < 0x20 || code == 0x7f { ' ' } else { c }
        })
        .collect()
}

pub(super) fn slice_utf16(value: &str, max_units: usize) -> String {
    let mut out = String::new();
    let mut units = 0usize;
    for ch in value.chars() {
        let len = ch.len_utf16();
        if units + len > max_units {
            break;
        }
        out.push(ch);
        units += len;
    }
    out
}

pub(super) fn safe_display(value: &str, max_units: usize) -> String {
    let stripped = strip_controls(value);
    let collapsed = stripped.split_whitespace().collect::<Vec<_>>().join(" ");
    slice_utf16(&collapsed, max_units)
}

pub(super) fn project_problems(problems: &[WorkflowProblem]) -> Vec<Value> {
    let mut out = Vec::new();
    for item in problems {
        if out.len() >= MAX_PROBLEMS {
            break;
        }
        let at_clean = safe_display(&item.at, MAX_PROBLEM_AT_CHARS);
        let at = if at_clean.is_empty() {
            "workflow".to_owned()
        } else {
            at_clean
        };
        let message = safe_display(&item.message, MAX_PROBLEM_MSG_CHARS);
        if !message.is_empty() {
            out.push(json!({ "at": at, "message": message }));
        }
    }
    out
}

fn project_step_pin(pin: &StepPick) -> Option<Value> {
    if !is_agent_id(&pin.agent_id) {
        return None;
    }
    let model = pin
        .model
        .as_deref()
        .map(|s| safe_display(s, AUTO_MODEL_ID_CHARS))
        .filter(|s| !s.is_empty());
    let effort = pin
        .effort
        .as_deref()
        .map(|s| safe_display(s, EFFORT_MAX))
        .filter(|s| !s.is_empty());
    let host = pin
        .host
        .as_ref()
        .and_then(|opt| opt.as_deref())
        .map(|s| safe_display(s, STEP_HOST_CHARS))
        .filter(|s| !s.is_empty());
    let project = pin
        .project
        .as_ref()
        .and_then(|opt| opt.as_deref())
        .map(|s| safe_display(s, 240))
        .filter(|s| !s.is_empty());
    let permission_mode = pin
        .permission_mode
        .as_ref()
        .and_then(|opt| opt.as_deref())
        .filter(|s| is_workflow_permission_mode(s));

    let mut obj = Map::new();
    obj.insert("agentId".into(), Value::String(pin.agent_id.clone()));
    obj.insert("model".into(), model.map_or(Value::Null, Value::String));
    obj.insert("effort".into(), effort.map_or(Value::Null, Value::String));
    if let Some(Some(fast)) = pin.fast {
        obj.insert("fast".into(), Value::Bool(fast));
    }
    if let Some(h) = host {
        obj.insert("host".into(), Value::String(h));
    }
    if let Some(p) = project {
        obj.insert("project".into(), Value::String(p));
    }
    if let Some(pm) = permission_mode {
        obj.insert("permissionMode".into(), Value::String(pm.to_owned()));
    }
    Some(Value::Object(obj))
}

pub(super) fn project_steps(
    workflow: Option<&Workflow>,
    pins: &BTreeMap<String, StepPick>,
) -> Vec<Value> {
    let Some(wf) = workflow else {
        return Vec::new();
    };
    project_steps_slice(&wf.steps, pins)
}

pub(super) fn project_steps_slice(
    raw_steps: &[WorkflowStep],
    pins: &BTreeMap<String, StepPick>,
) -> Vec<Value> {
    let mut out = Vec::new();
    for step in raw_steps.iter().take(MAX_WORKFLOW_STEPS) {
        let id = safe_display(&step.id, STEP_ID_MAX);
        if id.is_empty() {
            continue;
        }
        let name_clean = safe_display(&step.name, 100);
        let name = if name_clean.is_empty() {
            id.clone()
        } else {
            name_clean
        };
        let outcomes: Vec<Value> = step
            .outcomes
            .iter()
            .filter_map(|o| {
                let oname = safe_display(&o.name, 80);
                if oname.is_empty() {
                    return None;
                }
                let to: Vec<String> =
                    o.to.iter()
                        .map(|t| safe_display(t, STEP_ID_MAX))
                        .filter(|t| !t.is_empty())
                        .collect();
                Some(json!({
                    "name": oname,
                    "to": to,
                    "end": o.end,
                }))
            })
            .collect();
        let role = step
            .role
            .as_deref()
            .map(|s| safe_display(s, 80))
            .filter(|s| !s.is_empty());
        let host = step
            .host
            .as_deref()
            .map(|s| safe_display(s, STEP_HOST_CHARS))
            .filter(|s| !s.is_empty());
        let review_of: Vec<String> = step
            .review_of
            .iter()
            .map(|r| safe_display(r, STEP_ID_MAX))
            .filter(|r| !r.is_empty())
            .collect();
        let hint = step
            .hint
            .as_deref()
            .map(|s| safe_display(s, 200))
            .filter(|s| !s.is_empty());
        let pin = if step.by == "agent" {
            pins.get(&id).and_then(project_step_pin)
        } else {
            None
        };
        out.push(json!({
            "id": id,
            "name": name,
            "mode": step.mode,
            "by": step.by,
            "handIn": step.hand_in,
            "youReview": step.you_review,
            "role": role,
            "host": host,
            "reviewOf": review_of,
            "hint": hint,
            "outcomes": outcomes,
            "pin": pin,
        }));
    }
    out
}

pub(super) struct PendingSummaryData {
    pub(super) hash: String,
    pub(super) version: Option<String>,
    pub(super) at: i64,
    pub(super) edited: Option<bool>,
    pub(super) keepable: bool,
}

impl PendingSummaryData {
    pub(super) fn to_wire(&self) -> Value {
        json!({
            "hash": self.hash,
            "version": self.version.as_deref().map(|v| safe_display(v, 64)).filter(|s| !s.is_empty()),
            "at": self.at.max(0),
            "edited": self.edited == Some(true),
            "keepable": self.keepable,
        })
    }
}

pub(super) struct EvaluatedEntry {
    pub(super) id: String,
    pub(super) source: String,
    pub(super) workflow: Option<Workflow>,
    pub(super) problems: Vec<WorkflowProblem>,
    pub(super) approval: &'static str, // "approved" | "pending" | "changed"
    pub(super) hash: String,
    pub(super) origin: Option<WorkflowOrigin>,
    pub(super) added_at: Option<i64>,
    pub(super) approved_at: Option<i64>,
    pub(super) changed_at: Option<i64>,
    pub(super) pins: BTreeMap<String, StepPick>,
    pub(super) enabled: bool,
    pub(super) edited: Option<bool>,
    pub(super) pending: Option<PendingSummaryData>,
    pub(super) kept: bool,
}

impl EvaluatedEntry {
    pub(super) fn usable(&self) -> bool {
        self.enabled
            && self.workflow.is_some()
            && self.problems.is_empty()
            && self.approval == "approved"
    }

    pub(super) fn to_wire(&self) -> Value {
        let problems = project_problems(&self.problems);
        let steps = project_steps(self.workflow.as_ref(), &self.pins);

        let origin_kind = self.origin.as_ref().map(WorkflowOrigin::kind);
        let (community_listing_id, community_handle, community_version, github_url, file_name) =
            match &self.origin {
                Some(WorkflowOrigin::Community {
                    listing_id,
                    version,
                    handle,
                    ..
                }) => (
                    Some(safe_display(listing_id, LISTING_ID_MAX)).filter(|s| !s.is_empty()),
                    Some(safe_display(handle, 80)).filter(|s| !s.is_empty()),
                    Some(safe_display(version, 64)).filter(|s| !s.is_empty()),
                    None,
                    None,
                ),
                Some(WorkflowOrigin::Github { url }) => (
                    None,
                    None,
                    None,
                    Some(safe_display(url, URL_MAX)).filter(|s| !s.is_empty()),
                    None,
                ),
                Some(WorkflowOrigin::File { name }) => (
                    None,
                    None,
                    None,
                    None,
                    Some(safe_display(name, FILE_NAME_MAX)).filter(|s| !s.is_empty()),
                ),
                _ => (None, None, None, None, None),
            };

        let wf = self.workflow.as_ref();
        let name = wf
            .map(|w| safe_display(&w.name, MAX_DISPLAY_CHARS))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.id.clone());
        let short_name = wf
            .and_then(|w| w.short_name.as_deref())
            .map(|s| safe_display(s, 40))
            .filter(|s| !s.is_empty());
        let description = wf
            .map(|w| safe_display(&w.description, MAX_DESC_CHARS))
            .unwrap_or_default();
        let when = wf
            .and_then(|w| w.when.as_deref())
            .map(|s| safe_display(s, MAX_DESC_CHARS))
            .filter(|s| !s.is_empty());
        let format = wf.map(|w| w.format);
        let hash = if is_valid_sha256(&self.hash) {
            Some(self.hash.clone())
        } else {
            None
        };

        json!({
            "id": self.id,
            "name": name,
            "shortName": short_name,
            "description": description,
            "when": when,
            "format": format,
            "source": self.source,
            "originKind": origin_kind,
            "communityListingId": community_listing_id,
            "communityHandle": community_handle,
            "communityVersion": community_version,
            "githubUrl": github_url,
            "fileName": file_name,
            "readOnly": false,
            "removable": true,
            "hash": hash,
            "approval": self.approval,
            "enabled": self.enabled,
            "usable": self.usable(),
            "edited": self.edited == Some(true),
            "kept": self.kept,
            "pending": self.pending.as_ref().map(PendingSummaryData::to_wire),
            "stepCount": steps.len(),
            "sendBackLimit": wf.map(|w| w.send_back_limit).filter(|&n| n >= 1),
            "maxRounds": wf.and_then(|w| w.max_rounds).filter(|&n| n >= 1),
            "maxDurationMinutes": wf.and_then(|w| w.max_duration_minutes).filter(|&n| n >= 1),
            "problems": problems,
            "steps": steps,
            "addedAt": self.added_at.filter(|&t| t >= 0),
            "approvedAt": self.approved_at.filter(|&t| t >= 0),
            "changedAt": self.changed_at.filter(|&t| t >= 0),
        })
    }
}

pub(super) struct ReviewReadEval {
    pub(super) text: Option<String>,
    pub(super) review_hash: Option<String>,
    pub(super) reviewable: bool,
    pub(super) review_blocked_reason: Option<&'static str>,
}

pub(super) fn evaluate_review_read(
    entry: &EvaluatedEntry,
    raw_text: Option<&str>,
) -> ReviewReadEval {
    let Some(text) = raw_text else {
        return ReviewReadEval {
            text: None,
            review_hash: None,
            reviewable: false,
            review_blocked_reason: Some("unreadable"),
        };
    };
    if text.trim().is_empty() || has_forbidden_multiline(text) {
        return ReviewReadEval {
            text: None,
            review_hash: None,
            reviewable: false,
            review_blocked_reason: Some("unreadable"),
        };
    }
    if text.len() > WORKFLOW_FILE_BYTES {
        return ReviewReadEval {
            text: None,
            review_hash: None,
            reviewable: false,
            review_blocked_reason: Some("truncated"),
        };
    }
    let entry_hash = if is_valid_sha256(&entry.hash) {
        Some(entry.hash.as_str())
    } else {
        None
    };
    if entry_hash.is_none_or(|h| sha256_hex(text.as_bytes()) != h) {
        return ReviewReadEval {
            text: Some(text.to_owned()),
            review_hash: None,
            reviewable: false,
            review_blocked_reason: Some("hash_mismatch"),
        };
    }
    if !entry.problems.is_empty() || entry.workflow.is_none() {
        return ReviewReadEval {
            text: Some(text.to_owned()),
            review_hash: None,
            reviewable: false,
            review_blocked_reason: Some("invalid"),
        };
    }
    ReviewReadEval {
        text: Some(text.to_owned()),
        review_hash: entry_hash.map(ToOwned::to_owned),
        reviewable: true,
        review_blocked_reason: None,
    }
}

pub(super) fn project_pending_read(
    summary: &PendingSummaryData,
    raw_text: Option<&str>,
    pending_workflow: Option<&Workflow>,
    pending_problems: &[WorkflowProblem],
    current_entry: &EvaluatedEntry,
) -> Value {
    let problems = project_problems(pending_problems);
    let empty_pins = BTreeMap::new();
    let steps = project_steps(pending_workflow, &empty_pins);
    let diff_summary = pending_workflow.map(|pw| {
        build_review_summary(
            Some(pw),
            "changed",
            current_entry.workflow.as_ref(),
            &current_entry.pins,
        )
    });

    let (text_val, reviewable, blocked_reason) = match raw_text {
        None => (Value::Null, false, Some("unreadable")),
        Some(t) if t.trim().is_empty() || has_forbidden_multiline(t) => {
            (Value::Null, false, Some("unreadable"))
        }
        Some(t) if t.len() > WORKFLOW_FILE_BYTES => (Value::Null, false, Some("truncated")),
        Some(t) if sha256_hex(t.as_bytes()) != summary.hash => {
            (Value::String(t.to_owned()), false, Some("hash_mismatch"))
        }
        Some(t) if !problems.is_empty() || pending_workflow.is_none() => {
            (Value::String(t.to_owned()), false, Some("invalid"))
        }
        Some(t) => (Value::String(t.to_owned()), true, None),
    };

    json!({
        "hash": summary.hash,
        "version": summary.version.as_deref().map(|v| safe_display(v, 64)).filter(|s| !s.is_empty()),
        "at": summary.at.max(0),
        "edited": summary.edited == Some(true),
        "keepable": summary.keepable,
        "text": text_val,
        "reviewable": reviewable,
        "reviewBlockedReason": blocked_reason,
        "problems": problems,
        "stepCount": steps.len(),
        "steps": steps,
        "diffSummary": diff_summary,
    })
}

pub(super) fn project_ast_view(view: Option<&WorkflowAstView>) -> (Value, Vec<Value>) {
    let Some(v) = view else {
        return (Value::Null, Vec::new());
    };
    let ast_meta = json!({
        "name": safe_display(&v.name, MAX_DISPLAY_CHARS),
        "shortName": safe_display(&v.short_name, 40),
        "description": slice_utf16(&v.description, MAX_DESC_CHARS),
        "when": slice_utf16(&v.when, MAX_DESC_CHARS),
        "sendBackLimit": v.send_back_limit,
        "maxRounds": v.max_rounds,
        "maxDurationMinutes": v.max_duration_minutes,
        "localesCount": v.locales_count,
        "hasComments": v.has_comments,
    });
    let ast_steps: Vec<Value> = v
        .steps
        .iter()
        .take(MAX_WORKFLOW_STEPS)
        .map(|s| {
            let outcomes: Vec<Value> = s
                .outcomes
                .iter()
                .take(16)
                .map(|o| {
                    json!({
                        "name": safe_display(&o.name, 80),
                        "to": o.to.iter().take(MAX_WORKFLOW_STEPS).cloned().collect::<Vec<_>>(),
                        "end": o.end,
                        "limit": o.limit,
                    })
                })
                .collect();
            json!({
                "id": s.id,
                "name": safe_display(&s.name, MAX_DISPLAY_CHARS),
                "mode": s.mode,
                "output": s.output,
                "prompt": slice_utf16(&s.prompt, TASK_TEXT_CHARS),
                "role": safe_display(&s.role, MAX_DISPLAY_CHARS),
                "host": safe_display(&s.host, STEP_HOST_CHARS),
                "project": safe_display(&s.project, MAX_DESC_CHARS),
                "hint": safe_display(&s.hint, MAX_DISPLAY_CHARS),
                "youReview": s.you_review,
                "tools": {
                    "mcp": s.tools.mcp.iter().take(32).cloned().collect::<Vec<_>>(),
                    "skills": s.tools.skills.iter().take(32).cloned().collect::<Vec<_>>(),
                },
                "outcomes": outcomes,
            })
        })
        .collect();
    (ast_meta, ast_steps)
}

/// Computes `editedOf(record, read)` matching `src/agent-host/workflow/library.ts`.
pub(super) fn edited_of(record: &LibraryRecord, file_gone: bool, read_hash: &str) -> Option<bool> {
    if file_gone || record.pending.as_ref().is_some_and(|p| p.hash == read_hash) {
        return Some(false);
    }
    if let Some(ref installed) = record.installed {
        return Some(read_hash != installed);
    }
    let approved = record.approved.as_deref()?;
    if read_hash != approved {
        return Some(true);
    }
    if let Some(ref pending) = record.pending
        && record.approved_at.unwrap_or(0) > pending.at
    {
        return Some(true);
    }
    None
}
