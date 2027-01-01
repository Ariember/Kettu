//! Permission policy resolution, role validation, structured step report
//! parsing, and prompt construction for native Rust workflow execution.
//!
//! Mirrors `src/shared/permission-modes.ts`, `src/agent-host/workflow/role-check.ts`,
//! `src/agent-host/workflow/ask-user.ts`, and `src/agent-host/workflow/prompts.ts`.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use crate::desktop::agents::catalog::{harness_of, is_agent_id};
use crate::desktop::workflows::format::{Workflow, WorkflowOutcome, WorkflowStep};
use crate::desktop::workflows::project::{MAX_DISPLAY_CHARS, safe_display, slice_utf16};
use crate::desktop::workflows::state::{
    KnownTools, StepPick, is_workflow_permission_mode, utf16_len,
};

use super::store::{LocalRole, find_local_role};
use super::{StepDeliverable, StepDocumentDraft};

const QUESTION_CHARS: usize = 2_000;
const REPORT_NOTE_CHARS: usize = 8_000;
const MAX_STEP_DELIVERABLES: usize = 20;
const DELIVERABLE_TITLE_CHARS: usize = 120;
const DELIVERABLE_DETAIL_CHARS: usize = 160;
const DELIVERABLE_PATH_CHARS: usize = 512;
const DELIVERABLE_URL_CHARS: usize = 2_048;
const REMOTE_REPORT_FENCE: &str = "kettu-step-report";
const WAIT_FIELD: &str = "waiting_for_user";
const ANTIGRAVITY_FULL_ACCESS: &str = "dangerously-skip-permissions";

// ---------------------------------------------------------------------------
// Permission ranking & narrowing (matching src/shared/permission-modes.ts)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TaskPermissionPolicy {
    pub(super) source: String, // "explicit" | "inherited"
    pub(super) level: Option<String>,
    pub(super) agent_id: Option<String>,
    pub(super) mode: Option<String>,
    pub(super) read_only: bool,
    pub(super) ceiling: Option<String>,
}

impl TaskPermissionPolicy {
    pub(super) fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("source".into(), Value::String(self.source.clone()));
        obj.insert(
            "level".into(),
            self.level
                .as_ref()
                .map_or(Value::Null, |v| Value::String(v.clone())),
        );
        if let Some(ref aid) = self.agent_id {
            obj.insert("agentId".into(), Value::String(aid.clone()));
        }
        if let Some(ref m) = self.mode {
            obj.insert("mode".into(), Value::String(m.clone()));
        }
        if self.read_only {
            obj.insert("readOnly".into(), Value::Bool(true));
        }
        if let Some(ref c) = self.ceiling {
            obj.insert("ceiling".into(), Value::String(c.clone()));
        }
        Value::Object(obj)
    }

    pub(super) fn from_json(val: &Value) -> Option<Self> {
        let obj = val.as_object()?;
        let source = obj.get("source").and_then(Value::as_str)?;
        if source != "explicit" && source != "inherited" {
            return None;
        }
        let level = match obj.get("level")? {
            Value::Null => None,
            Value::String(s) if is_workflow_permission_mode(s) => Some(s.clone()),
            _ => return None,
        };
        let agent_id = match obj.get("agentId") {
            None => None,
            Some(Value::String(s)) if is_agent_id(s) => Some(s.clone()),
            _ => return None,
        };
        let mode = match obj.get("mode") {
            None => None,
            Some(Value::String(s)) if !s.is_empty() && s.len() <= 128 => Some(s.clone()),
            _ => return None,
        };
        let read_only = obj
            .get("readOnly")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let ceiling = match obj.get("ceiling") {
            None => None,
            Some(Value::String(s)) if is_workflow_permission_mode(s) => Some(s.clone()),
            _ => return None,
        };
        Some(Self {
            source: source.to_owned(),
            level,
            agent_id,
            mode,
            read_only,
            ceiling,
        })
    }
}

/// Resolved agent-specific permission mode and access flags for a workflow step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedStepPermission {
    pub mode: Option<String>,
    pub permission_level: Option<String>,
    pub full_access: bool,
    pub read_only: bool,
}

fn workflow_permission_rank(mode: &str) -> Option<u8> {
    match mode {
        "ask" => Some(1),
        "accept-edits" => Some(2),
        "auto" => Some(3),
        "full-access" => Some(4),
        _ => None,
    }
}

fn workflow_permission_for_rank(rank: u8) -> &'static str {
    match rank {
        1 => "ask",
        2 => "accept-edits",
        3 => "auto",
        _ => "full-access",
    }
}

fn is_ranked_harness(harness: &str) -> bool {
    matches!(
        harness,
        "claude-code"
            | "codex"
            | "deepseek"
            | "codebuddy"
            | "antigravity"
            | "grok"
            | "pi"
            | "omp"
            | "droid"
    )
}

pub(super) fn mode_option_id_for(agent_id: &str) -> Option<&'static str> {
    let harness = harness_of(agent_id);
    if harness == "droid" {
        Some("autonomy_level")
    } else if is_ranked_harness(harness) {
        Some("mode")
    } else {
        None
    }
}

fn is_plan_mode(harness: &str, mode: &str) -> bool {
    mode == "plan" || (harness == "droid" && mode == "spec")
}

pub(crate) fn permission_mode_rank(harness: &str, mode: &str) -> Option<u8> {
    match harness {
        "claude-code" => match mode {
            "plan" | "default" | "dontAsk" => Some(1),
            "acceptEdits" => Some(2),
            "auto" => Some(3),
            "bypassPermissions" => Some(4),
            _ => None,
        },
        "codex" => match mode {
            "read-only" => Some(1),
            "workspace-write" => Some(2),
            "agent" | "danger-full-access-ask" => Some(3),
            "agent-full-access" => Some(4),
            _ => None,
        },
        "deepseek" => match mode {
            "plan" | "read-only" => Some(1),
            "workspace-write" => Some(2),
            "danger-full-access" => Some(4),
            _ => None,
        },
        "codebuddy" => match mode {
            "plan" | "default" | "dontAsk" => Some(1),
            "acceptEdits" => Some(2),
            "auto" => Some(3),
            "bypassPermissions" | "fullAccess" => Some(4),
            _ => None,
        },
        "antigravity" => match mode {
            "default" | "plan" => Some(1),
            "accept-edits" => Some(2),
            "auto" => Some(3),
            ANTIGRAVITY_FULL_ACCESS => Some(4),
            _ => None,
        },
        "grok" => match mode {
            "plan" | "default" => Some(1),
            "auto" => Some(3),
            "bypassPermissions" => Some(4),
            _ => None,
        },
        "pi" => match mode {
            "default" | "plan" => Some(1),
            "accept-edits" => Some(2),
            "auto" => Some(3),
            "full-access" => Some(4),
            _ => None,
        },
        "omp" => match mode {
            "default" | "plan" => Some(1),
            "auto" => Some(3),
            "full-access" => Some(4),
            _ => None,
        },
        "droid" => match mode {
            "spec" | "normal" => Some(1),
            "auto-low" | "auto-medium" => Some(2),
            "auto-high" => Some(3),
            _ => None,
        },
        _ => None,
    }
}

fn ranked_modes(harness: &str) -> &'static [&'static str] {
    match harness {
        "claude-code" => &[
            "default",
            "acceptEdits",
            "plan",
            "auto",
            "bypassPermissions",
        ],
        "codex" => &["read-only", "workspace-write", "agent", "agent-full-access"],
        "deepseek" => &["plan", "read-only", "workspace-write", "danger-full-access"],
        "codebuddy" => &[
            "default",
            "acceptEdits",
            "plan",
            "auto",
            "bypassPermissions",
        ],
        "antigravity" => &[
            "default",
            "accept-edits",
            "auto",
            "plan",
            ANTIGRAVITY_FULL_ACCESS,
        ],
        "grok" => &["default", "auto", "plan", "bypassPermissions"],
        "pi" => &["default", "accept-edits", "auto", "plan", "full-access"],
        "omp" => &["default", "auto", "plan", "full-access"],
        "droid" => &["normal", "auto-low", "auto-medium", "spec", "auto-high"],
        _ => &[],
    }
}

fn is_full_access_native(harness: &str, mode: &str) -> bool {
    matches!(
        (harness, mode),
        ("claude-code", "bypassPermissions")
            | ("codex", "agent-full-access" | "danger-full-access")
            | ("deepseek", "danger-full-access")
            | ("codebuddy", "bypassPermissions" | "fullAccess")
            | ("antigravity", ANTIGRAVITY_FULL_ACCESS)
            | ("grok", "bypassPermissions")
            | ("pi" | "omp", "full-access")
    )
}

fn widest_allowed_ranked_mode(
    harness: &str,
    ceiling: u8,
    allow_full_access: bool,
) -> Option<&'static str> {
    ranked_modes(harness)
        .iter()
        .copied()
        .filter(|m| {
            if is_plan_mode(harness, m) {
                return false;
            }
            let Some(rank) = permission_mode_rank(harness, m) else {
                return false;
            };
            rank <= ceiling && (allow_full_access || rank < 4)
        })
        .last()
}

pub(super) fn explicit_task_permission(
    permission_mode: Option<&str>,
    agent_id: &str,
    explicit_mode: Option<&str>,
    codex_planning: bool,
) -> Option<TaskPermissionPolicy> {
    if let Some(pm) = permission_mode {
        if pm == "inherit" {
            return None;
        }
        if is_workflow_permission_mode(pm) {
            return Some(TaskPermissionPolicy {
                source: "explicit".to_owned(),
                level: Some(pm.to_owned()),
                agent_id: None,
                mode: None,
                read_only: false,
                ceiling: None,
            });
        }
        return None;
    }
    if codex_planning {
        return Some(TaskPermissionPolicy {
            source: "explicit".to_owned(),
            level: Some("ask".to_owned()),
            agent_id: None,
            mode: None,
            read_only: false,
            ceiling: None,
        });
    }
    let mode = explicit_mode?;
    let harness = harness_of(agent_id);
    if is_ranked_harness(harness) {
        if is_plan_mode(harness, mode) {
            return Some(TaskPermissionPolicy {
                source: "explicit".to_owned(),
                level: Some("ask".to_owned()),
                agent_id: Some(agent_id.to_owned()),
                mode: None,
                read_only: false,
                ceiling: None,
            });
        }
        let Some(rank) = permission_mode_rank(harness, mode) else {
            return Some(TaskPermissionPolicy {
                source: "explicit".to_owned(),
                level: Some("ask".to_owned()),
                agent_id: Some(agent_id.to_owned()),
                mode: None,
                read_only: false,
                ceiling: None,
            });
        };
        return Some(TaskPermissionPolicy {
            source: "explicit".to_owned(),
            level: Some(workflow_permission_for_rank(rank).to_owned()),
            agent_id: Some(agent_id.to_owned()),
            mode: Some(mode.to_owned()),
            read_only: false,
            ceiling: None,
        });
    }
    Some(TaskPermissionPolicy {
        source: "explicit".to_owned(),
        level: None,
        agent_id: Some(agent_id.to_owned()),
        mode: Some(mode.to_owned()),
        read_only: false,
        ceiling: None,
    })
}

fn step_permission_cap(cap: Option<&str>) -> Option<(&'static str, bool)> {
    match cap? {
        "read-only" => Some(("ask", true)),
        "ask" => Some(("ask", false)),
        "accept-edits" => Some(("accept-edits", false)),
        "auto" => Some(("auto", false)),
        _ => None,
    }
}

fn narrow_task_permission_policy(
    base: Option<TaskPermissionPolicy>,
    cap: Option<(&'static str, bool)>,
) -> Option<TaskPermissionPolicy> {
    let Some((cap_level, cap_read_only)) = cap else {
        return base;
    };
    let Some(mut policy) = base else {
        if cap_read_only {
            return Some(TaskPermissionPolicy {
                source: "explicit".to_owned(),
                level: Some("ask".to_owned()),
                agent_id: None,
                mode: None,
                read_only: true,
                ceiling: None,
            });
        }
        return Some(TaskPermissionPolicy {
            source: "explicit".to_owned(),
            level: None,
            agent_id: None,
            mode: None,
            read_only: false,
            ceiling: Some(cap_level.to_owned()),
        });
    };
    let cap_rank = workflow_permission_rank(cap_level).unwrap_or(1);
    let Some(base_level) = policy.level.as_deref() else {
        let next_ceiling = match policy.ceiling.as_deref() {
            Some(c) if workflow_permission_rank(c).unwrap_or(4) < cap_rank => c.to_owned(),
            _ => cap_level.to_owned(),
        };
        policy.ceiling = Some(next_ceiling);
        policy.read_only = policy.read_only || cap_read_only;
        return Some(policy);
    };
    let base_rank = workflow_permission_rank(base_level).unwrap_or(1);
    if cap_rank < base_rank {
        return Some(TaskPermissionPolicy {
            source: "explicit".to_owned(),
            level: Some(cap_level.to_owned()),
            agent_id: None,
            mode: None,
            read_only: cap_read_only,
            ceiling: None,
        });
    }
    if cap_rank == base_rank && cap_read_only {
        policy.read_only = true;
    }
    Some(policy)
}

pub(super) fn resolve_step_permission(
    task_policy: Option<&TaskPermissionPolicy>,
    pin_override: Option<&str>,
    step_cap_raw: Option<&str>,
    target_agent_id: &str,
    allow_full_access: bool,
) -> ResolvedStepPermission {
    let effective_policy = if let Some(ov) = pin_override.filter(|s| is_workflow_permission_mode(s))
    {
        Some(TaskPermissionPolicy {
            source: "explicit".to_owned(),
            level: Some(ov.to_owned()),
            agent_id: None,
            mode: None,
            read_only: false,
            ceiling: None,
        })
    } else {
        narrow_task_permission_policy(task_policy.cloned(), step_permission_cap(step_cap_raw))
    };

    let Some(policy) = effective_policy else {
        return ResolvedStepPermission {
            mode: None,
            permission_level: None,
            full_access: false,
            read_only: false,
        };
    };

    let target_harness = harness_of(target_agent_id);
    let source_harness = policy.agent_id.as_deref().map(harness_of);

    if is_ranked_harness(target_harness) {
        if policy.read_only {
            let mode = widest_allowed_ranked_mode(target_harness, 1, false).map(str::to_owned);
            return ResolvedStepPermission {
                mode,
                permission_level: Some("ask".to_owned()),
                full_access: false,
                read_only: true,
            };
        }
        if source_harness == Some(target_harness)
            && let Some(ref exact) = policy.mode
            && !is_plan_mode(target_harness, exact)
        {
            if let Some(rank) = permission_mode_rank(target_harness, exact) {
                let requires_full = is_full_access_native(target_harness, exact);
                if !requires_full || allow_full_access {
                    return ResolvedStepPermission {
                        mode: Some(exact.clone()),
                        permission_level: Some(workflow_permission_for_rank(rank).to_owned()),
                        full_access: requires_full,
                        read_only: false,
                    };
                }
                let clamped = widest_allowed_ranked_mode(target_harness, rank, allow_full_access);
                let eff_level = clamped
                    .and_then(|m| permission_mode_rank(target_harness, m))
                    .map(|r| workflow_permission_for_rank(r).to_owned());
                return ResolvedStepPermission {
                    mode: clamped.map(str::to_owned),
                    permission_level: eff_level,
                    full_access: false,
                    read_only: false,
                };
            }
            let fallback = widest_allowed_ranked_mode(target_harness, 1, allow_full_access);
            return ResolvedStepPermission {
                mode: fallback.map(str::to_owned),
                permission_level: Some("ask".to_owned()),
                full_access: false,
                read_only: false,
            };
        }

        let effective_level = policy.level.as_deref().or(policy.ceiling.as_deref());
        let Some(level) = effective_level else {
            return ResolvedStepPermission {
                mode: None,
                permission_level: None,
                full_access: false,
                read_only: false,
            };
        };
        let rank = workflow_permission_rank(level).unwrap_or(1);
        let mapped = widest_allowed_ranked_mode(target_harness, rank, allow_full_access);
        let full = mapped.is_some_and(|m| is_full_access_native(target_harness, m));
        let final_level = mapped
            .and_then(|m| permission_mode_rank(target_harness, m))
            .map(|r| workflow_permission_for_rank(r).to_owned())
            .or_else(|| Some(level.to_owned()));
        return ResolvedStepPermission {
            mode: mapped.map(str::to_owned),
            permission_level: final_level,
            full_access: full,
            read_only: false,
        };
    }

    // Unranked harness: only preserve exact same-harness mode without widening.
    if source_harness == Some(target_harness)
        && let Some(ref exact) = policy.mode
    {
        let disallows_full = !allow_full_access
            || policy.read_only
            || policy
                .ceiling
                .as_deref()
                .is_some_and(|c| c != "full-access")
            || policy.level.as_deref().is_some_and(|l| l != "full-access");
        if disallows_full && is_full_access_native(target_harness, exact) {
            return ResolvedStepPermission {
                mode: None,
                permission_level: policy.level.clone().or(policy.ceiling.clone()),
                full_access: false,
                read_only: policy.read_only,
            };
        }
        return ResolvedStepPermission {
            mode: Some(exact.clone()),
            permission_level: policy.level.clone().or(policy.ceiling.clone()),
            full_access: false,
            read_only: policy.read_only,
        };
    }

    ResolvedStepPermission {
        mode: None,
        permission_level: policy.level.or(policy.ceiling),
        full_access: false,
        read_only: policy.read_only,
    }
}

// ---------------------------------------------------------------------------
// Role validation & formatting (matching role-check.ts & roles/format.ts)
// ---------------------------------------------------------------------------

pub(super) fn check_local_roles(
    workflow: &Workflow,
    local_roles: &[LocalRole],
    known_agents: &[(String, String)],
) -> Value {
    let mut missing_by_role: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for step in &workflow.steps {
        if step.by != "agent" {
            continue;
        }
        let Some(ref role_ref) = step.role else {
            continue;
        };
        if find_local_role(role_ref, local_roles).is_none() {
            missing_by_role
                .entry(role_ref.clone())
                .or_default()
                .push(step.id.clone());
        }
    }

    let available_roles: Vec<Value> = local_roles
        .iter()
        .map(|r| {
            json!({
                "ref": safe_display(&r.ref_name, 80),
                "title": safe_display(&r.title, MAX_DISPLAY_CHARS),
            })
        })
        .collect();

    let mut missing_wire = Vec::new();
    for (role_ref, step_ids) in missing_by_role {
        let base_name = role_ref
            .split_once(':')
            .map_or(role_ref.as_str(), |(_, n)| n)
            .to_ascii_lowercase();
        let same_name_agent = known_agents
            .iter()
            .find(|(id, name)| {
                id.eq_ignore_ascii_case(&base_name) || name.eq_ignore_ascii_case(&base_name)
            })
            .map(|(_, name)| safe_display(name, 80));
        let steps_wire: Vec<Value> = step_ids
            .into_iter()
            .map(|id| json!({ "id": id, "hostId": Value::Null, "host": Value::Null }))
            .collect();
        missing_wire.push(json!({
            "role": safe_display(&role_ref, 80),
            "steps": steps_wire,
            "roles": available_roles,
            "sameNameAgent": same_name_agent,
        }));
    }

    json!({
        "action": "checkRoles",
        "missing": missing_wire,
        "unchecked": [],
    })
}

pub(super) fn role_unmet_tools(role: &LocalRole, known_tools: &KnownTools) -> Vec<String> {
    let mut missing = Vec::new();
    for skill in &role.skills {
        if !known_tools.skills.contains(skill) {
            missing.push(skill.clone());
        }
    }
    for mcp in &role.mcp {
        if !known_tools.mcp.contains(mcp) {
            missing.push(mcp.clone());
        }
    }
    missing
}

fn format_role_block(title: &str, instructions: &str) -> String {
    let safe_name: String = title
        .chars()
        .map(|c| {
            if matches!(c, '"' | '<' | '>' | '\r' | '\n') {
                ' '
            } else {
                c
            }
        })
        .collect();
    format!(
        "<kettu-role name=\"{}\">\n{}\n</kettu-role>",
        safe_name.trim(),
        instructions.trim()
    )
}

// ---------------------------------------------------------------------------
// Structured fenced report & waiting_for_user parser (ask-user.ts & prompts.ts)
// ---------------------------------------------------------------------------

/// Extracts the JSON body of the last fenced `kettu-step-report` block in `reply`.
fn last_report_block(reply: &str) -> Option<String> {
    let normalized = if reply.contains('\r') {
        reply.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        reply.to_owned()
    };
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut idx = 0usize;
    let mut last: Option<String> = None;

    while idx < lines.len() {
        let line = lines[idx];
        let ticks = line.bytes().take_while(|&b| b == b'`').count();
        if ticks >= 3 {
            let rest = &line[ticks..];
            if let Some(after) = rest.strip_prefix(REMOTE_REPORT_FENCE)
                && after.bytes().all(|b| b == b' ' || b == b'\t')
            {
                let start = idx + 1;
                let mut end = None;
                let mut j = start;
                while j < lines.len() {
                    let close_line = lines[j];
                    let close_ticks = close_line.bytes().take_while(|&b| b == b'`').count();
                    if close_ticks == ticks
                        && close_line[close_ticks..]
                            .bytes()
                            .all(|b| b == b' ' || b == b'\t')
                    {
                        end = Some(j);
                        break;
                    }
                    j += 1;
                }
                if let Some(close_idx) = end {
                    last = Some(lines[start..close_idx].join("\n"));
                    idx = close_idx + 1;
                    continue;
                }
            }
        }
        idx += 1;
    }
    last
}

pub(super) fn question_of(val: Option<&Value>) -> Option<String> {
    let text = val.and_then(Value::as_str)?.trim();
    if text.is_empty() {
        return None;
    }
    Some(slice_utf16(text, QUESTION_CHARS))
}

pub(super) fn question_in(reply: Option<&str>) -> Option<String> {
    let block = last_report_block(reply?)?;
    let parsed: Value = serde_json::from_str(block.trim()).ok()?;
    question_of(parsed.as_object()?.get(WAIT_FIELD))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ParsedStepReport {
    Ok {
        outcome: Option<String>,
        note: Option<String>,
        document: Option<StepDocumentDraft>,
        deliverables: Vec<StepDeliverable>,
    },
    Missing(String),
    Invalid(String),
}

fn is_valid_http_url_no_creds(url: &str) -> bool {
    if url.is_empty()
        || utf16_len(url) > DELIVERABLE_URL_CHARS
        || url
            .bytes()
            .any(|b| b < 0x20 || b == 0x7f || b.is_ascii_whitespace())
    {
        return false;
    }
    let rest = if url
        .get(..8)
        .is_some_and(|s| s.eq_ignore_ascii_case("https://"))
    {
        &url[8..]
    } else if url
        .get(..7)
        .is_some_and(|s| s.eq_ignore_ascii_case("http://"))
    {
        &url[7..]
    } else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    !authority.is_empty() && !authority.contains('@')
}

pub(super) fn parse_structured_step_report(reply: &str) -> ParsedStepReport {
    let Some(block) = last_report_block(reply) else {
        return ParsedStepReport::Missing(format!(
            "Missing `{REMOTE_REPORT_FENCE}` JSON block at the end of the reply."
        ));
    };
    let raw: Value = match serde_json::from_str(block.trim()) {
        Ok(v) => v,
        Err(err) => {
            return ParsedStepReport::Invalid(format!(
                "Invalid JSON in `{REMOTE_REPORT_FENCE}` block: {err}"
            ));
        }
    };
    let Some(obj) = raw.as_object() else {
        return ParsedStepReport::Invalid(format!(
            "The `{REMOTE_REPORT_FENCE}` JSON block must be an object."
        ));
    };
    parse_report_object(obj)
}

pub(super) fn parse_report_object(obj: &Map<String, Value>) -> ParsedStepReport {
    let outcome = match obj.get("outcome") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if utf16_len(s) <= 60 => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        _ => {
            return ParsedStepReport::Invalid(
                "outcome must be a string (up to 60 chars).".to_owned(),
            );
        }
    };

    let note = match obj.get("note") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(slice_utf16(s, REPORT_NOTE_CHARS)),
        _ => return ParsedStepReport::Invalid("note must be a string.".to_owned()),
    };

    let document = match obj.get("document") {
        None | Some(Value::Null) => None,
        Some(Value::Object(doc)) => {
            let title = doc
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let content = doc.get("content").and_then(Value::as_str).unwrap_or("");
            if title.is_empty() || content.trim().is_empty() {
                return ParsedStepReport::Invalid(
                    "document requires non-empty title and content strings.".to_owned(),
                );
            }
            Some(StepDocumentDraft {
                title: slice_utf16(title, DELIVERABLE_TITLE_CHARS),
                content: content.to_owned(),
            })
        }
        _ => {
            return ParsedStepReport::Invalid(
                "document must be an object with title and content.".to_owned(),
            );
        }
    };

    let mut deliverables = Vec::new();
    match obj.get("deliverables") {
        None | Some(Value::Null) => {}
        Some(Value::Array(items)) if items.len() <= MAX_STEP_DELIVERABLES => {
            for (idx, item) in items.iter().enumerate() {
                let Some(d) = item.as_object() else {
                    return ParsedStepReport::Invalid(format!(
                        "deliverables[{idx}] must be an object."
                    ));
                };
                let title = d
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if title.is_empty() || utf16_len(title) > DELIVERABLE_TITLE_CHARS {
                    return ParsedStepReport::Invalid(format!(
                        "deliverables[{idx}].title must be a non-empty string."
                    ));
                }
                let detail = d
                    .get("detail")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| slice_utf16(s, DELIVERABLE_DETAIL_CHARS));
                let file = d
                    .get("path")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let url = d
                    .get("url")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if file.is_some() == url.is_some() {
                    return ParsedStepReport::Invalid(format!(
                        "deliverables[{idx}] needs either path or url, not both."
                    ));
                }
                if let Some(u) = url {
                    if !is_valid_http_url_no_creds(u) {
                        return ParsedStepReport::Invalid(format!(
                            "deliverables[{idx}].url must be a valid http(s) URL."
                        ));
                    }
                    deliverables.push(StepDeliverable::Link {
                        title: title.to_owned(),
                        detail,
                        url: u.to_owned(),
                    });
                } else if let Some(p) = file {
                    if utf16_len(p) > DELIVERABLE_PATH_CHARS {
                        return ParsedStepReport::Invalid(format!(
                            "deliverables[{idx}].path is too long."
                        ));
                    }
                    deliverables.push(StepDeliverable::File {
                        title: title.to_owned(),
                        detail,
                        path: p.to_owned(),
                    });
                }
            }
        }
        _ => {
            return ParsedStepReport::Invalid(format!(
                "deliverables must be an array of at most {MAX_STEP_DELIVERABLES} items."
            ));
        }
    }

    ParsedStepReport::Ok {
        outcome,
        note,
        document,
        deliverables,
    }
}

pub(super) fn holds_whole_report(reply: Option<&str>, interactive: bool) -> bool {
    if interactive || question_in(reply).is_some() {
        return false;
    }
    matches!(
        parse_structured_step_report(reply.unwrap_or("")),
        ParsedStepReport::Ok { .. }
    )
}

// ---------------------------------------------------------------------------
// Prompt builders (matching localStructuredStepPrompt & reminders in prompts.ts)
// ---------------------------------------------------------------------------

fn structured_how_text(step: &WorkflowStep) -> String {
    let outcomes: Vec<String> = step
        .outcomes
        .iter()
        .map(|o| format!("\"{}\"", o.name))
        .collect();
    let outcome_hint = if outcomes.is_empty() {
        "\"done\"".to_owned()
    } else {
        format!("<one of {}>", outcomes.join(", "))
    };
    let doc_field = if step.hand_in == "document" {
        ",\n  \"document\": { \"title\": \"Short document title\", \"content\": \"Full markdown document\" }"
    } else {
        ""
    };
    let interactive_guidance = if step.mode == "collab" || step.interactive {
        format!(
            " This step is interactive and supports multi-turn conversation with the user: reply normally whenever you need feedback, and only include the `{REMOTE_REPORT_FENCE}` block after the user confirms this step is done."
        )
    } else {
        String::new()
    };
    format!(
        "Oinas moves the task along the workflow. You never start, skip or end steps yourself.{interactive_guidance} \
When your step is done you can use report_step if available. After an accepted report, end your turn. \
For an inline document or when the tool is unavailable, end your reply with a fenced `{REMOTE_REPORT_FENCE}` JSON block so Oinas can verify and advance the workflow:\n\n\
```{REMOTE_REPORT_FENCE}\n{{\n  \"outcome\": {outcome_hint},\n  \"note\": \"What you did and how you verified it\"{doc_field}\n}}\n```\n\n\
When you cannot go on without the user, include `\"{WAIT_FIELD}\": \"your question\"` inside the `{REMOTE_REPORT_FENCE}` block and end your turn."
    )
}

fn hand_in_text(step: &WorkflowStep) -> &'static str {
    match step.hand_in.as_str() {
        "document" => {
            "Include a `document` object (`title` and full markdown `content`) in your fenced report block, plus a brief `note`."
        }
        "outcome" => "Choose one of the listed outcomes and explain why in `note`.",
        _ => "Write a concise `note` summarizing what you did and how you verified it.",
    }
}

fn arrow_description(workflow: &Workflow, outcome: &WorkflowOutcome) -> String {
    if let Some(ref end) = outcome.end {
        return format!("ends the task as {end}");
    }
    let names: Vec<String> = outcome
        .to
        .iter()
        .map(|tid| {
            workflow
                .steps
                .iter()
                .find(|s| s.id == *tid)
                .map_or_else(|| tid.clone(), |s| format!("\"{}\"", s.name))
        })
        .collect();
    if names.is_empty() {
        "continues".to_owned()
    } else {
        format!("moves to {}", names.join(", "))
    }
}

pub(super) fn build_structured_step_prompt(
    task: &Map<String, Value>,
    workflow: &Workflow,
    step: &WorkflowStep,
    round: &Map<String, Value>,
    cwd: &str,
    role: Option<&LocalRole>,
    is_followup: bool,
) -> String {
    let mut sections = Vec::new();
    if let Some(r) = role {
        sections.push(format_role_block(&r.title, &r.instructions));
    }
    let round_n = round.get("n").and_then(Value::as_u64).unwrap_or(1);
    if is_followup {
        sections.push(format!(
            "The step \"{}\" starts again (round {round_n}).",
            step.name
        ));
    } else {
        sections.push(format!(
            "You are doing one step of a task that Oinas runs through the workflow \"{}\".",
            workflow.name
        ));
    }
    sections.push(structured_how_text(step));

    if !is_followup {
        let task_text = task.get("text").and_then(Value::as_str).unwrap_or("");
        sections.push(format!("## The task\n\n{task_text}"));
        let step_num = workflow
            .steps
            .iter()
            .position(|s| s.id == step.id)
            .map_or(1, |i| i + 1);
        sections.push(format!(
            "## Your step: {} (step {step_num} of {})\n\n{}",
            step.name,
            workflow.steps.len(),
            step.prompt.trim()
        ));
        sections.push(format!("## What you hand in\n\n{}", hand_in_text(step)));
        let outcomes_text = step
            .outcomes
            .iter()
            .map(|o| format!("- \"{}\" {}.", o.name, arrow_description(workflow, o)))
            .collect::<Vec<_>>()
            .join("\n");
        let review_note = if step.you_review {
            "\n\nThe user reviews what you hand in before the task goes on, and may send it back."
        } else {
            ""
        };
        sections.push(format!("## Outcomes\n\n{outcomes_text}{review_note}"));
    }

    // Earlier completed rounds summary.
    if let Some(rounds) = task.get("rounds").and_then(Value::as_array) {
        let mut earlier = Vec::new();
        for prev in rounds {
            if prev.get("state").and_then(Value::as_str) != Some("done") {
                continue;
            }
            let prev_step_id = prev.get("stepId").and_then(Value::as_str).unwrap_or("");
            let prev_name = workflow
                .steps
                .iter()
                .find(|s| s.id == prev_step_id)
                .map_or(prev_step_id, |s| s.name.as_str());
            let prev_outcome = prev
                .get("outcome")
                .and_then(Value::as_str)
                .unwrap_or("done");
            let prev_note = prev
                .get("note")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match prev_note {
                Some(n) => earlier.push(format!("- {prev_name} ({prev_outcome}): {n}")),
                None => earlier.push(format!("- {prev_name} ({prev_outcome})")),
            }
        }
        if !earlier.is_empty() {
            sections.push(format!("## Earlier steps\n\n{}", earlier.join("\n")));
        }
    }

    if !step.review_of.is_empty() {
        let names: Vec<String> = step
            .review_of
            .iter()
            .map(|id| {
                workflow
                    .steps
                    .iter()
                    .find(|s| s.id == *id)
                    .map_or_else(|| format!("\"{id}\""), |s| format!("\"{}\"", s.name))
            })
            .collect();
        sections.push(format!(
            "## What you review\n\nThe work of {}. Do not change it yourself.",
            names.join(", ")
        ));
    }

    if let Some(notes) = task.get("notes").and_then(Value::as_array)
        && !notes.is_empty()
    {
        let lines: Vec<String> = notes
            .iter()
            .filter_map(|n| n.get("text").and_then(Value::as_str))
            .map(|t| format!("- {t}"))
            .collect();
        if !lines.is_empty() {
            sections.push(format!("## Notes from the user\n\n{}", lines.join("\n")));
        }
    }

    if let Some(sb) = round.get("sentBack").and_then(Value::as_object) {
        let by = sb.get("by").and_then(Value::as_str).unwrap_or("agent");
        let count = sb.get("count").and_then(Value::as_i64).unwrap_or(1);
        let limit = sb.get("limit").and_then(Value::as_i64).unwrap_or(3);
        let note = sb
            .get("note")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Address the review feedback and report again.");
        sections.push(format!(
            "## Sent back\n\nSent back by {by} (attempt {count} of {limit}): {note}"
        ));
    }

    if let Some(retry_note) = round
        .get("retryNote")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        sections.push(format!("## Retry note\n\n{retry_note}"));
    }

    if let Some(ui) = round.get("userInput").and_then(Value::as_object) {
        let mut parts = Vec::new();
        if let Some(choice) = ui.get("choice").and_then(Value::as_str) {
            parts.push(format!("Choice: {choice}"));
        }
        if let Some(text) = ui
            .get("text")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            parts.push(text.to_owned());
        }
        if !parts.is_empty() {
            sections.push(format!("## From the user\n\n{}", parts.join("\n\n")));
        }
    }

    sections.push(format!(
        "## Where you work\n\nYou work in the folder `{cwd}`."
    ));
    sections.join("\n\n")
}

pub(super) fn build_reminder_prompt(step: &WorkflowStep, failures: &[String]) -> String {
    let outcomes = step
        .outcomes
        .iter()
        .map(|o| format!("\"{}\"", o.name))
        .collect::<Vec<_>>()
        .join(", ");
    let header = if failures.is_empty() {
        "Your step is not reported yet.\n\n".to_owned()
    } else {
        let lines = failures
            .iter()
            .map(|f| format!("- {f}"))
            .collect::<Vec<_>>()
            .join("\n");
        format!("Oinas could not accept your report:\n{lines}\n\n")
    };
    let doc_hint = if step.hand_in == "document" {
        ",\n  \"document\": { \"title\": \"Document title\", \"content\": \"Full markdown\" }"
    } else {
        ""
    };
    format!(
        "{header}Finish any remaining work and end your reply with a fenced `{REMOTE_REPORT_FENCE}` JSON block:\n\n\
```{REMOTE_REPORT_FENCE}\n{{\n  \"outcome\": <one of {outcomes}>,\n  \"note\": \"Summary of what you did and checked\"{doc_hint}\n}}\n```\n\n\
If you wait for the user instead, include `\"{WAIT_FIELD}\"` in the block. Oinas stops the step for the user if this turn also ends without a valid report."
    )
}

pub(super) fn build_resume_prompt(interactive: bool) -> String {
    if interactive {
        format!(
            "Oinas restarted while you worked on this interactive step. Check where you stopped and continue your reply or discussion with the user. Only end your reply with a fenced `{REMOTE_REPORT_FENCE}` JSON block once the user confirms this step is done."
        )
    } else {
        format!(
            "Oinas restarted while you worked on this step. Check where you stopped, finish the step and end your reply with a fenced `{REMOTE_REPORT_FENCE}` JSON block."
        )
    }
}

pub(super) fn build_carry_on_prompt(interactive: bool) -> String {
    if interactive {
        format!(
            "Carry on with this interactive step from where you stopped and continue collaborating with the user; end your reply with a fenced `{REMOTE_REPORT_FENCE}` JSON block only after the user confirms this step is done."
        )
    } else {
        format!(
            "Carry on with the step from where you stopped, then end your reply with a fenced `{REMOTE_REPORT_FENCE}` JSON block."
        )
    }
}

pub(super) fn resolve_step_permission_mode(
    task_permission_mode: Option<&str>,
    pin_permission_mode: Option<&str>,
    step_permission_cap: Option<&str>,
    target_agent_id: &str,
    allow_full_access: bool,
) -> ResolvedStepPermission {
    let task_policy = task_permission_mode
        .and_then(|pm| explicit_task_permission(Some(pm), target_agent_id, None, false));
    resolve_step_permission(
        task_policy.as_ref(),
        pin_permission_mode,
        step_permission_cap,
        target_agent_id,
        allow_full_access,
    )
}

pub(super) fn enforces_cross_review(task: &Map<String, Value>, step: &WorkflowStep) -> bool {
    if step.review_of.is_empty() {
        return false;
    }
    !task
        .get("allowSharedReviewSteps")
        .and_then(Value::as_array)
        .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(step.id.as_str())))
}

/// Checks whether a pick is explicitly pinned in `step_overrides` or `pins` or `workflow_pins`.
pub(super) fn effective_step_pin<'a>(
    step_id: &str,
    task_pins: &'a BTreeMap<String, StepPick>,
    workflow_pins: &'a BTreeMap<String, StepPick>,
    ignored_wf_pins: &[String],
) -> Option<(&'a StepPick, &'static str)> {
    if let Some(p) = task_pins.get(step_id) {
        return Some((p, "task_pin"));
    }
    if !ignored_wf_pins.iter().any(|s| s == step_id)
        && let Some(p) = workflow_pins.get(step_id)
    {
        return Some((p, "workflow_pin"));
    }
    None
}
