//! Structured workflow security diff and review summary projection.
//!
//! Faithfully mirrors `src/shared/workflow-diff.ts` (`diffWorkflows`) and
//! `buildReviewSummary` in `native/desktop/preview/live-workflows.ts`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde_json::{Value, json};

use super::format::{
    MAX_TASK_STEPS, StepInputConfig, Workflow, WorkflowOutcome, WorkflowStep, is_local_host_alias,
};
use super::project::safe_display;
use super::state::StepPick;

const STEP_ID_MAX: usize = 64;

fn normalized_host(host: Option<&str>) -> Option<String> {
    let h = host?;
    if is_local_host_alias(Some(h)) {
        return None;
    }
    Some(h.trim().to_owned())
}

fn set_diff(next: &[String], prev: &[String]) -> Vec<String> {
    let prev_set: HashSet<&str> = prev.iter().map(String::as_str).collect();
    let mut out: BTreeSet<String> = BTreeSet::new();
    for item in next {
        if !prev_set.contains(item.as_str()) {
            out.insert(item.clone());
        }
    }
    out.into_iter().collect()
}

fn same_string_set(a: &[String], b: &[String]) -> bool {
    let sa: BTreeSet<&str> = a.iter().map(String::as_str).collect();
    let sb: BTreeSet<&str> = b.iter().map(String::as_str).collect();
    sa == sb
}

fn outcomes_equal(a: &[WorkflowOutcome], b: &[WorkflowOutcome]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter()
        .zip(b.iter())
        .all(|(x, y)| x.name == y.name && x.to == y.to && x.end == y.end && x.limit == y.limit)
}

fn input_equal(a: &Option<StepInputConfig>, b: &Option<StepInputConfig>) -> bool {
    a == b
}

fn all_tools(workflow: &Workflow) -> (Vec<String>, Vec<String>) {
    let mut mcp = BTreeSet::new();
    let mut skills = BTreeSet::new();
    for step in &workflow.steps {
        for item in &step.tools.mcp {
            mcp.insert(item.clone());
        }
        for item in &step.tools.skills {
            skills.insert(item.clone());
        }
    }
    (mcp.into_iter().collect(), skills.into_iter().collect())
}

struct StepDiff {
    id: String,
    prompt_changed: bool,
    review_gate_removed: bool,
    host_changed: bool,
}

fn diff_step(prev: &WorkflowStep, next: &WorkflowStep) -> Option<StepDiff> {
    let mut changed = false;
    let mut prompt_changed = false;

    if prev.name != next.name {
        changed = true;
    }
    if prev.prefix.as_deref().unwrap_or("") != next.prefix.as_deref().unwrap_or("") {
        changed = true;
    }
    if prev.prompt.trim() != next.prompt.trim() {
        changed = true;
        prompt_changed = true;
    }
    if prev.mode != next.mode {
        changed = true;
    }
    if prev.output != next.output {
        changed = true;
    }
    if !input_equal(&prev.input, &next.input) {
        changed = true;
    }
    if prev.by != next.by {
        changed = true;
    }
    if prev.hand_in != next.hand_in {
        changed = true;
    }
    if prev.you_review != next.you_review {
        changed = true;
    }
    if prev.interactive != next.interactive {
        changed = true;
    }
    if !outcomes_equal(&prev.outcomes, &next.outcomes) {
        changed = true;
    }

    let added_mcp = set_diff(&next.tools.mcp, &prev.tools.mcp);
    let removed_mcp = set_diff(&prev.tools.mcp, &next.tools.mcp);
    let added_skills = set_diff(&next.tools.skills, &prev.tools.skills);
    let removed_skills = set_diff(&prev.tools.skills, &next.tools.skills);
    if !added_mcp.is_empty()
        || !removed_mcp.is_empty()
        || !added_skills.is_empty()
        || !removed_skills.is_empty()
    {
        changed = true;
    }

    if prev.role.as_deref().unwrap_or("") != next.role.as_deref().unwrap_or("") {
        changed = true;
    }

    let prev_host = normalized_host(prev.host.as_deref());
    let next_host = normalized_host(next.host.as_deref());
    let host_changed = prev_host != next_host;
    if host_changed {
        changed = true;
    }

    if prev.project.as_deref().unwrap_or("") != next.project.as_deref().unwrap_or("") {
        changed = true;
    }
    if !same_string_set(&prev.review_of, &next.review_of) {
        changed = true;
    }
    if prev.hint.as_deref().unwrap_or("").trim() != next.hint.as_deref().unwrap_or("").trim() {
        changed = true;
    }

    if !changed {
        return None;
    }

    let prev_gate = prev.by == "you" || prev.you_review;
    let next_gate = next.by == "you" || next.you_review;

    Some(StepDiff {
        id: next.id.clone(),
        prompt_changed,
        review_gate_removed: prev_gate && !next_gate,
        host_changed,
    })
}

/// Builds the wire `WireReviewSummary` JSON matching `buildReviewSummary` in
/// `native/desktop/preview/live-workflows.ts`.
pub(super) fn build_review_summary(
    current_workflow: Option<&Workflow>,
    approval: &str,
    prev_workflow: Option<&Workflow>,
    pins: &BTreeMap<String, StepPick>,
) -> Value {
    let mut mcp_set = BTreeSet::new();
    let mut skill_set = BTreeSet::new();
    let mut host_set = BTreeSet::new();
    let mut agent_step_count = 0usize;
    let mut human_gate_count = 0usize;

    if let Some(wf) = current_workflow {
        for step in &wf.steps {
            if step.by == "agent" {
                agent_step_count += 1;
            }
            if step.by == "you" || step.you_review {
                human_gate_count += 1;
            }
            for item in &step.tools.mcp {
                let clean = safe_display(item, 80);
                if !clean.is_empty() {
                    mcp_set.insert(clean);
                }
            }
            for item in &step.tools.skills {
                let clean = safe_display(item, 80);
                if !clean.is_empty() {
                    skill_set.insert(clean);
                }
            }
            if let Some(ref host) = step.host
                && !is_local_host_alias(Some(host))
            {
                let clean = safe_display(host, 80);
                if !clean.is_empty() {
                    host_set.insert(clean);
                }
            }
        }
    }

    let changed = approval == "changed";
    let mut has_baseline = false;
    let mut risk_flags: Vec<&'static str> = Vec::new();
    let mut meta_changed: Vec<&'static str> = Vec::new();
    let mut steps_added: Vec<String> = Vec::new();
    let mut steps_removed: Vec<String> = Vec::new();
    let mut steps_modified: Vec<String> = Vec::new();
    let mut tools_added_mcp: Vec<String> = Vec::new();
    let mut tools_added_skills: Vec<String> = Vec::new();
    let mut pins_kept: Vec<String> = Vec::new();
    let mut pins_dropped: Vec<String> = Vec::new();

    if changed && let (Some(curr), Some(prev)) = (current_workflow, prev_workflow) {
        has_baseline = true;

        let valid_agent_steps: HashSet<&str> = curr
            .steps
            .iter()
            .filter(|s| s.by == "agent")
            .map(|s| s.id.as_str())
            .collect();
        for step_id in pins.keys() {
            let clean = safe_display(step_id, STEP_ID_MAX);
            if clean.is_empty() {
                continue;
            }
            if valid_agent_steps.contains(step_id.as_str()) {
                pins_kept.push(clean);
            } else {
                pins_dropped.push(clean);
            }
        }

        if prev.name != curr.name {
            meta_changed.push("name");
        }
        if prev.short_name.as_deref().unwrap_or("") != curr.short_name.as_deref().unwrap_or("") {
            meta_changed.push("short_name");
        }
        if prev.description.trim() != curr.description.trim() {
            meta_changed.push("description");
        }
        if prev.when.as_deref().unwrap_or("").trim() != curr.when.as_deref().unwrap_or("").trim() {
            meta_changed.push("when");
        }
        if prev.send_back_limit != curr.send_back_limit {
            meta_changed.push("send_back_limit");
        }
        if prev.parallel.unwrap_or(MAX_TASK_STEPS) != curr.parallel.unwrap_or(MAX_TASK_STEPS) {
            meta_changed.push("parallel");
        }
        if prev.max_rounds != curr.max_rounds {
            meta_changed.push("max_rounds");
        }
        if prev.max_duration_minutes != curr.max_duration_minutes {
            meta_changed.push("max_duration_minutes");
        }

        let prev_by_id: HashMap<&str, &WorkflowStep> =
            prev.steps.iter().map(|s| (s.id.as_str(), s)).collect();
        let next_by_id: HashMap<&str, &WorkflowStep> =
            curr.steps.iter().map(|s| (s.id.as_str(), s)).collect();

        let mut any_added_remote_host = false;
        let mut any_mod_review_removed = false;
        let mut any_mod_host_changed = false;
        let mut any_mod_prompt_changed = false;

        for step in &curr.steps {
            if let Some(old_step) = prev_by_id.get(step.id.as_str()) {
                if let Some(diff) = diff_step(old_step, step) {
                    if diff.review_gate_removed {
                        any_mod_review_removed = true;
                    }
                    if diff.host_changed {
                        any_mod_host_changed = true;
                    }
                    if diff.prompt_changed {
                        any_mod_prompt_changed = true;
                    }
                    let clean = safe_display(&diff.id, STEP_ID_MAX);
                    if !clean.is_empty() {
                        steps_modified.push(clean);
                    }
                }
            } else {
                if normalized_host(step.host.as_deref()).is_some() {
                    any_added_remote_host = true;
                }
                let clean = safe_display(&step.id, STEP_ID_MAX);
                if !clean.is_empty() {
                    steps_added.push(clean);
                }
            }
        }

        let mut any_removed_review_gate = false;
        for old_step in &prev.steps {
            if !next_by_id.contains_key(old_step.id.as_str()) {
                if old_step.by == "you" || old_step.you_review {
                    any_removed_review_gate = true;
                }
                let clean = safe_display(&old_step.id, STEP_ID_MAX);
                if !clean.is_empty() {
                    steps_removed.push(clean);
                }
            }
        }

        let (prev_mcp, prev_skills) = all_tools(prev);
        let (next_mcp, next_skills) = all_tools(curr);
        let raw_added_mcp = set_diff(&next_mcp, &prev_mcp);
        let raw_added_skills = set_diff(&next_skills, &prev_skills);
        tools_added_mcp = raw_added_mcp
            .iter()
            .map(|s| safe_display(s, 80))
            .filter(|s| !s.is_empty())
            .collect();
        tools_added_skills = raw_added_skills
            .iter()
            .map(|s| safe_display(s, 80))
            .filter(|s| !s.is_empty())
            .collect();

        if !raw_added_mcp.is_empty() || !raw_added_skills.is_empty() {
            risk_flags.push("new_tools");
        }
        if any_mod_review_removed || any_removed_review_gate {
            risk_flags.push("review_gate_removed");
        }
        if any_added_remote_host || any_mod_host_changed {
            risk_flags.push("remote_host_changed");
        }
        if any_mod_prompt_changed {
            risk_flags.push("prompt_changed");
        }
    }

    json!({
        "mcpTools": mcp_set.into_iter().collect::<Vec<_>>(),
        "skills": skill_set.into_iter().collect::<Vec<_>>(),
        "remoteHosts": host_set.into_iter().collect::<Vec<_>>(),
        "agentStepCount": agent_step_count,
        "humanGateCount": human_gate_count,
        "changed": changed,
        "hasBaseline": has_baseline,
        "riskFlags": risk_flags,
        "metaChanged": meta_changed,
        "stepsAdded": steps_added,
        "stepsRemoved": steps_removed,
        "stepsModified": steps_modified,
        "toolsAddedMcp": tools_added_mcp,
        "toolsAddedSkills": tools_added_skills,
        "pinsKept": pins_kept,
        "pinsDropped": pins_dropped,
    })
}
