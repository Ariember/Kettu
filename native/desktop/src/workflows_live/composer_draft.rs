//! Scoped per-(project, workflow) launch draft overrides for New Session Workflow mode,
//! matching upstream `src/shared/workflow-draft-overrides.ts`, `workflow-role-check.ts`,
//! `workflow-role-panel.tsx`, `workflow-auto-pool.ts`, and `new-session.tsx`.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::host::live::Availability;

use super::{
    RoleCheckReport, WireMissingRole, WireRoleCheckStep, WireRoleOption, WireStepPin,
    WireUncheckedRoles, WireWorkflowAgent, WireWorkflowItem, WireWorkflowStep,
};

pub(crate) const WORKFLOW_PERMISSION_MODES: [&str; 4] =
    ["ask", "accept-edits", "auto", "full-access"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum DraftStepModelMode {
    #[default]
    Default,
    Follow,
    Auto,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireAutoModelCandidate {
    pub(crate) agent_id: String,
    pub(crate) model: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ComposerWorktreeChoice {
    Disabled,
    New {
        base: String,
        branch: Option<String>,
    },
}

impl ComposerWorktreeChoice {
    pub(crate) fn to_wire_value(&self) -> Value {
        match self {
            Self::Disabled => json!(false),
            Self::New { base, branch } => {
                let mut obj = Map::new();
                let trimmed_base = base.trim();
                if !trimmed_base.is_empty() {
                    obj.insert("base".into(), json!(trimmed_base));
                }
                if let Some(branch_name) = branch.as_deref().map(str::trim).filter(|s| !s.is_empty())
                {
                    obj.insert("branch".into(), json!(branch_name));
                }
                Value::Object(obj)
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ComposerLaunchContext {
    pub(crate) workflow_id: String,
    pub(crate) project_path: String,
    pub(crate) agent_id: String,
    pub(crate) text: String,
    pub(crate) draft_model: Option<String>,
    pub(crate) draft_mode: Option<String>,
    pub(crate) worktree: ComposerWorktreeChoice,
    pub(crate) from_session_id: Option<String>,
    pub(crate) default_step_agent_auto: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ComposerWorkflowDraft {
    /// Temporary per-step role overrides for this launch: `Some(ref)` replaces the role,
    /// `None` clears the role so the step runs with an agent instead.
    pub(crate) step_roles: HashMap<String, Option<String>>,
    /// Temporary per-step agent/model/effort/host/permission pins for this launch.
    pub(crate) step_pins: HashMap<String, WireStepPin>,
    pub(crate) step_model_mode: DraftStepModelMode,
    /// `None` = inherit Settings pool; `Some(None)` = unrestricted (all allowed models);
    /// `Some(Some(list))` = restricted candidate pool for this launch.
    pub(crate) auto_pool_override: Option<Option<Vec<WireAutoModelCandidate>>>,
    /// Temporary workflow permission mode override (`ask`, `accept-edits`, `auto`, `full-access`).
    pub(crate) permission_mode: Option<String>,
    /// `None` = workflow default; `Some(None)` = cleared/unlimited; `Some(Some(n))` = custom cap.
    pub(crate) max_rounds: Option<Option<u32>>,
    pub(crate) max_duration_minutes: Option<Option<u32>>,
    /// Last role-check result merged with user's chosen replacements.
    pub(crate) role_check: Option<RoleCheckReport>,
    /// Exact `unchecked` list from the last role-check response seen by the user.
    pub(crate) last_unchecked_seen: Option<Vec<WireUncheckedRoles>>,
    /// Currently expanded Step Inspector inside the composer blueprint card.
    pub(crate) selected_step_id: Option<String>,
    /// Currently expanded missing-role selector in the composer role panel (keyed by role name).
    pub(crate) open_role_picker: Option<String>,
    /// Currently expanded "No role -> pick agent" menu in the composer role panel.
    pub(crate) open_role_agent_picker: Option<String>,
    /// Whether the inline Execution Settings / Auto Model Pool panel is expanded.
    pub(crate) settings_open: bool,
}

impl ComposerWorkflowDraft {
    pub(crate) fn uses_auto_mode(&self, default_step_agent_auto: bool) -> bool {
        self.step_model_mode == DraftStepModelMode::Auto
            || self.auto_pool_override.is_some()
            || (self.step_model_mode == DraftStepModelMode::Default && default_step_agent_auto)
    }

    pub(crate) fn effective_auto_pool<'a>(
        &'a self,
        host_pool: Option<&'a [WireAutoModelCandidate]>,
    ) -> Option<&'a [WireAutoModelCandidate]> {
        match &self.auto_pool_override {
            Some(override_pool) => override_pool.as_deref(),
            None => host_pool,
        }
    }

    pub(crate) fn custom_settings_count(&self, default_step_agent_auto: bool) -> usize {
        let mut count = 0;
        if self.uses_auto_mode(default_step_agent_auto) {
            count += 1;
        }
        if self.auto_pool_override.is_some() {
            count += 1;
        }
        if self.max_rounds.is_some() || self.max_duration_minutes.is_some() {
            count += 1;
        }
        if self.permission_mode.is_some() {
            count += 1;
        }
        count
    }

    pub(crate) fn set_step_roles(&mut self, steps: &[WireRoleCheckStep], role: Option<String>) {
        for step in steps {
            self.step_roles.insert(step.id.clone(), role.clone());
        }
    }

    pub(crate) fn set_step_pin(&mut self, step_id: String, pin: Option<WireStepPin>) {
        match pin {
            Some(p) => {
                self.step_pins.insert(step_id, p);
            }
            None => {
                self.step_pins.remove(&step_id);
            }
        }
    }

    pub(crate) fn set_step_model_mode(&mut self, mode: DraftStepModelMode) {
        self.step_model_mode = mode;
        if mode != DraftStepModelMode::Auto {
            self.auto_pool_override = None;
        }
    }

    pub(crate) fn toggle_auto_pool_candidate(
        &mut self,
        host_pool: Option<&[WireAutoModelCandidate]>,
        agent_id: String,
        model: String,
    ) {
        self.step_model_mode = DraftStepModelMode::Auto;
        let mut list = self
            .effective_auto_pool(host_pool)
            .map(|s| s.to_vec())
            .unwrap_or_default();
        if let Some(pos) = list
            .iter()
            .position(|c| c.agent_id == agent_id && c.model == model)
        {
            list.remove(pos);
        } else if list.len() < 64 {
            list.push(WireAutoModelCandidate { agent_id, model });
        }
        self.auto_pool_override = Some(Some(list));
    }

    pub(crate) fn remove_auto_pool_candidate(
        &mut self,
        host_pool: Option<&[WireAutoModelCandidate]>,
        agent_id: &str,
        model: &str,
    ) {
        let Some(current) = self.effective_auto_pool(host_pool) else {
            return;
        };
        let next: Vec<WireAutoModelCandidate> = current
            .iter()
            .filter(|c| !(c.agent_id == agent_id && c.model == model))
            .cloned()
            .collect();
        self.auto_pool_override = Some(Some(next));
    }

    pub(crate) fn switch_auto_pool_restricted(
        &mut self,
        restricted: bool,
        host_pool: Option<&[WireAutoModelCandidate]>,
    ) {
        self.step_model_mode = DraftStepModelMode::Auto;
        if !restricted {
            self.auto_pool_override = Some(None);
            return;
        }
        if self.effective_auto_pool(host_pool).is_some() {
            return;
        }
        if let Some(inherited) = host_pool.filter(|p| !p.is_empty()) {
            self.auto_pool_override = Some(Some(inherited.to_vec()));
        } else {
            self.auto_pool_override = Some(Some(Vec::new()));
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RoleFixChoice {
    Unchosen,
    NoRole,
    Role(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RoleFix {
    pub(crate) role: String,
    pub(crate) steps: Vec<WireRoleCheckStep>,
    pub(crate) roles: Vec<WireRoleOption>,
    pub(crate) same_name_agent: Option<String>,
    pub(crate) choice: RoleFixChoice,
}

/// Computes the missing-role rows displayed in the composer role panel, mirroring
/// upstream `roleFixes(check, workflow, stepRoles)` in `src/shared/workflow-draft-overrides.ts`.
pub(crate) fn role_fixes(
    check: &RoleCheckReport,
    workflow: &WireWorkflowItem,
    step_roles: &HashMap<String, Option<String>>,
) -> Vec<RoleFix> {
    let own: HashMap<&str, Option<&str>> = workflow
        .steps
        .iter()
        .map(|s| (s.id.as_str(), s.role.as_deref()))
        .collect();
    let mut out = Vec::new();
    for item in &check.missing {
        let steps: Vec<WireRoleCheckStep> = item
            .steps
            .iter()
            .filter(|s| {
                own.contains_key(s.id.as_str())
                    && (step_roles.contains_key(&s.id)
                        || own.get(s.id.as_str()).copied().flatten() == Some(item.role.as_str()))
            })
            .cloned()
            .collect();
        if steps.is_empty() {
            continue;
        }
        let open = steps.iter().any(|s| match step_roles.get(&s.id) {
            Some(None) => false,
            Some(Some(chosen)) => chosen == &item.role,
            None => own.get(s.id.as_str()).copied().flatten() == Some(item.role.as_str()),
        });
        let choice = if open {
            RoleFixChoice::Unchosen
        } else {
            match step_roles.get(&steps[0].id) {
                Some(Some(r)) => RoleFixChoice::Role(r.clone()),
                Some(None) => RoleFixChoice::NoRole,
                None => RoleFixChoice::Unchosen,
            }
        };
        out.push(RoleFix {
            role: item.role.clone(),
            steps,
            roles: item.roles.clone(),
            same_name_agent: item.same_name_agent.clone(),
            choice,
        });
    }
    out
}

/// Merges a fresh `tasks.checkRoles` response with missing roles the user already replaced
/// since the previous check, mirroring upstream `mergeRoleChecks` so resolved rows remain
/// visible and editable in the panel.
pub(crate) fn merge_role_checks(
    last: Option<&RoleCheckReport>,
    next: RoleCheckReport,
    step_roles: &HashMap<String, Option<String>>,
) -> RoleCheckReport {
    let missing_steps: HashSet<&str> = next
        .missing
        .iter()
        .flat_map(|item| item.steps.iter().map(|s| s.id.as_str()))
        .collect();
    let mut merged_missing: Vec<WireMissingRole> = last
        .into_iter()
        .flat_map(|prev| prev.missing.iter())
        .filter(|item| {
            !item.steps.is_empty()
                && item.steps.iter().all(|s| {
                    step_roles.contains_key(&s.id) && !missing_steps.contains(s.id.as_str())
                })
        })
        .cloned()
        .collect();
    merged_missing.extend(next.missing);
    RoleCheckReport {
        workflow_id: next.workflow_id,
        missing: merged_missing,
        unchecked: next.unchecked,
    }
}

/// Keeps only map entries whose step id belongs to `workflow.steps`.
pub(crate) fn filter_step_map_for_workflow<T: Clone>(
    map: &HashMap<String, T>,
    workflow: &WireWorkflowItem,
) -> HashMap<String, T> {
    if map.is_empty() {
        return HashMap::new();
    }
    let valid: HashSet<&str> = workflow.steps.iter().map(|s| s.id.as_str()).collect();
    map.iter()
        .filter(|(k, _)| valid.contains(k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// Returns the effective role name for a step after applying temporary `step_roles` overrides.
pub(crate) fn effective_step_role<'a>(
    step: &'a WireWorkflowStep,
    step_roles: &'a HashMap<String, Option<String>>,
) -> Option<&'a str> {
    match step_roles.get(&step.id) {
        Some(Some(r)) => Some(r.as_str()),
        Some(None) => None,
        None => step.role.as_deref().filter(|r| !r.is_empty()),
    }
}

/// Whether `tasks.checkRoles` needs to run before launching `workflow` with `draft`.
pub(crate) fn workflow_needs_role_check(
    workflow: &WireWorkflowItem,
    draft: &ComposerWorkflowDraft,
) -> bool {
    workflow
        .steps
        .iter()
        .any(|s| s.by == "agent" && effective_step_role(s, &draft.step_roles).is_some())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PoolCandidateStatus {
    Ok,
    Disabled,
    Removed,
    NotAllowed,
    ModelMissing,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct AutoPoolPreflight {
    pub(crate) usable_count: usize,
    pub(crate) pin_conflicts: Vec<String>,
    pub(crate) review_conflict: bool,
}

impl AutoPoolPreflight {
    pub(crate) fn has_warning(&self, pool: Option<&[WireAutoModelCandidate]>) -> bool {
        let Some(entries) = pool else {
            return false;
        };
        entries.is_empty()
            || self.usable_count == 0
            || !self.pin_conflicts.is_empty()
            || self.review_conflict
    }
}

pub(crate) fn candidate_pool_status(
    candidate: &WireAutoModelCandidate,
    agents: &[WireWorkflowAgent],
    custom_models: &[String],
) -> PoolCandidateStatus {
    let Some(agent) = agents.iter().find(|a| a.id == candidate.agent_id) else {
        return PoolCandidateStatus::Removed;
    };
    if matches!(agent.state, Availability::Missing) {
        return PoolCandidateStatus::Removed;
    }
    if matches!(
        agent.state,
        Availability::Unavailable | Availability::AuthRequired
    ) {
        return PoolCandidateStatus::Disabled;
    }
    if !agent.allowed_for_auto {
        return PoolCandidateStatus::NotAllowed;
    }
    let has_catalog = !agent.models.is_empty() || !custom_models.is_empty();
    if has_catalog
        && !agent.models.iter().any(|m| m.id == candidate.model)
        && !custom_models.iter().any(|m| m.trim() == candidate.model)
    {
        return PoolCandidateStatus::ModelMissing;
    }
    PoolCandidateStatus::Ok
}

/// Evaluates pre-launch availability and step-pin/cross-review conflicts for a restricted
/// Auto candidate pool, matching upstream `computeAutoPoolPreflight`.
pub(crate) fn compute_auto_pool_preflight<F>(
    pool: Option<&[WireAutoModelCandidate]>,
    agents: &[WireWorkflowAgent],
    custom_models_for: F,
    workflow: &WireWorkflowItem,
    draft_pins: &HashMap<String, WireStepPin>,
) -> AutoPoolPreflight
where
    F: Fn(&str) -> &[String],
{
    let Some(entries) = pool else {
        return AutoPoolPreflight {
            usable_count: usize::MAX,
            pin_conflicts: Vec::new(),
            review_conflict: false,
        };
    };
    let mut usable_count = 0;
    for cand in entries {
        if candidate_pool_status(cand, agents, custom_models_for(&cand.agent_id))
            == PoolCandidateStatus::Ok
        {
            usable_count += 1;
        }
    }
    let mut pin_conflicts = Vec::new();
    for step in &workflow.steps {
        if step.by != "agent" {
            continue;
        }
        let pin = draft_pins.get(&step.id).or(step.pin.as_ref());
        if let Some(p) = pin
            && let Some(model) = p.model.as_deref()
            && !entries
                .iter()
                .any(|c| c.agent_id == p.agent_id && c.model == model)
        {
            pin_conflicts.push(step.name.clone());
        }
    }
    let has_review = workflow
        .steps
        .iter()
        .any(|s| s.by == "agent" && !s.review_of.is_empty());
    let review_conflict = has_review && usable_count > 0 && usable_count < 2;
    AutoPoolPreflight {
        usable_count,
        pin_conflicts,
        review_conflict,
    }
}

pub(crate) fn pin_to_wire_value(pin: &WireStepPin) -> Value {
    let mut obj = Map::new();
    obj.insert("agentId".into(), json!(pin.agent_id));
    obj.insert("model".into(), json!(pin.model));
    obj.insert("effort".into(), json!(pin.effort));
    if let Some(host) = pin.host.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        obj.insert("host".into(), json!(host));
    }
    if let Some(project) = pin
        .project
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        obj.insert("project".into(), json!(project));
    }
    if let Some(pm) = &pin.permission_mode {
        obj.insert("permissionMode".into(), json!(pm));
    }
    Value::Object(obj)
}

pub(crate) fn build_composer_check_roles_payload(
    workflow: &WireWorkflowItem,
    draft: &ComposerWorkflowDraft,
) -> Value {
    let mut payload = Map::new();
    payload.insert("action".into(), json!("checkRoles"));
    payload.insert("workflowId".into(), json!(workflow.id));
    let filtered_pins = filter_step_map_for_workflow(&draft.step_pins, workflow);
    if !filtered_pins.is_empty() {
        let pins_obj: Map<String, Value> = filtered_pins
            .iter()
            .map(|(k, v)| (k.clone(), pin_to_wire_value(v)))
            .collect();
        payload.insert("stepOverrides".into(), Value::Object(pins_obj));
    }
    let filtered_roles = filter_step_map_for_workflow(&draft.step_roles, workflow);
    if !filtered_roles.is_empty() {
        let roles_obj: Map<String, Value> = filtered_roles
            .iter()
            .map(|(k, v)| (k.clone(), json!(v)))
            .collect();
        payload.insert("stepRoles".into(), Value::Object(roles_obj));
    }
    Value::Object(payload)
}

pub(crate) fn build_composer_start_payload(
    ctx: &ComposerLaunchContext,
    workflow: Option<&WireWorkflowItem>,
    draft: &ComposerWorkflowDraft,
    roles_checked: bool,
) -> Value {
    let mut payload = Map::new();
    payload.insert("action".into(), json!("start"));
    payload.insert("workflowId".into(), json!(ctx.workflow_id));
    payload.insert("projectPath".into(), json!(ctx.project_path));
    payload.insert("agentId".into(), json!(ctx.agent_id));
    payload.insert("text".into(), json!(ctx.text));

    let uses_auto = draft.uses_auto_mode(ctx.default_step_agent_auto);
    payload.insert("autoAgent".into(), json!(uses_auto));

    if uses_auto {
        let mut sm = Map::new();
        sm.insert("mode".into(), json!("auto"));
        if let Some(pool_override) = &draft.auto_pool_override {
            sm.insert("pool".into(), json!(pool_override));
        }
        payload.insert("stepModel".into(), Value::Object(sm));
    } else {
        payload.insert("stepModel".into(), json!({ "mode": "follow" }));
    }

    if let Some(model) = ctx
        .draft_model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        payload.insert("draftModel".into(), json!(model));
    }
    if let Some(pm) = draft.permission_mode.as_deref() {
        payload.insert("permissionMode".into(), json!(pm));
    } else if let Some(mode) = ctx
        .draft_mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        payload.insert("draftMode".into(), json!(mode));
    }

    if let Some(max_r) = draft.max_rounds {
        payload.insert("maxRounds".into(), json!(max_r));
    }
    if let Some(max_m) = draft.max_duration_minutes {
        payload.insert("maxDurationMinutes".into(), json!(max_m));
    }

    let filtered_pins = match workflow {
        Some(wf) => filter_step_map_for_workflow(&draft.step_pins, wf),
        None => draft.step_pins.clone(),
    };
    if !filtered_pins.is_empty() {
        let pins_obj: Map<String, Value> = filtered_pins
            .iter()
            .map(|(k, v)| (k.clone(), pin_to_wire_value(v)))
            .collect();
        payload.insert("stepOverrides".into(), Value::Object(pins_obj));
    }

    let filtered_roles = match workflow {
        Some(wf) => filter_step_map_for_workflow(&draft.step_roles, wf),
        None => draft.step_roles.clone(),
    };
    if !filtered_roles.is_empty() {
        let roles_obj: Map<String, Value> = filtered_roles
            .iter()
            .map(|(k, v)| (k.clone(), json!(v)))
            .collect();
        payload.insert("stepRoles".into(), Value::Object(roles_obj));
    }

    payload.insert("worktree".into(), ctx.worktree.to_wire_value());

    if let Some(sid) = ctx
        .from_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        payload.insert("from".into(), json!({ "sessionId": sid }));
    }

    if roles_checked {
        payload.insert("rolesChecked".into(), json!(true));
    }

    Value::Object(payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflows_live::WireWorkflowAgentModel;

    fn sample_workflow() -> WireWorkflowItem {
        serde_json::from_value(json!({
            "id": "review-flow",
            "name": "Review Flow",
            "shortName": "Review",
            "description": "Build and review",
            "when": null,
            "format": 2,
            "source": "user",
            "readOnly": false,
            "removable": true,
            "pluginName": null,
            "approval": "approved",
            "enabled": true,
            "usable": true,
            "stepCount": 2,
            "sendBackLimit": 3,
            "maxRounds": 10,
            "maxDurationMinutes": 60,
            "problems": [],
            "steps": [
                {
                    "id": "build",
                    "name": "Build",
                    "mode": "auto",
                    "by": "agent",
                    "handIn": "document",
                    "youReview": false,
                    "role": "builder",
                    "host": null,
                    "reviewOf": [],
                    "hint": "Write clean code",
                    "outcomes": [],
                    "pin": null
                },
                {
                    "id": "review",
                    "name": "Review",
                    "mode": "review",
                    "by": "agent",
                    "handIn": "document",
                    "youReview": true,
                    "role": "reviewer",
                    "host": null,
                    "reviewOf": ["build"],
                    "hint": null,
                    "outcomes": [],
                    "pin": null
                }
            ]
        }))
        .unwrap()
    }

    fn sample_agents() -> Vec<WireWorkflowAgent> {
        vec![
            WireWorkflowAgent {
                id: "codex".into(),
                name: "Codex".into(),
                state: Availability::Available,
                allowed_for_auto: true,
                by_default_for_auto: true,
                models: vec![
                    WireWorkflowAgentModel {
                        id: "gpt-5.4".into(),
                        name: "GPT-5.4".into(),
                        efforts: vec!["medium".into(), "high".into()],
                    },
                    WireWorkflowAgentModel {
                        id: "o3".into(),
                        name: "o3".into(),
                        efforts: vec!["high".into()],
                    },
                ],
                efforts: vec!["medium".into(), "high".into()],
                needs_read: false,
                read_failed: false,
            },
            WireWorkflowAgent {
                id: "claude-code".into(),
                name: "Claude Code".into(),
                state: Availability::Available,
                allowed_for_auto: false,
                by_default_for_auto: false,
                models: vec![WireWorkflowAgentModel {
                    id: "claude-sonnet-4".into(),
                    name: "Claude Sonnet 4".into(),
                    efforts: vec![],
                }],
                efforts: vec![],
                needs_read: false,
                read_failed: false,
            },
        ]
    }

    #[test]
    fn role_fixes_tracks_replacements_and_merges_across_recheck() {
        let wf = sample_workflow();
        let initial = RoleCheckReport {
            workflow_id: wf.id.clone(),
            missing: vec![
                WireMissingRole {
                    role: "builder".into(),
                    steps: vec![WireRoleCheckStep {
                        id: "build".into(),
                        host_id: None,
                        host: None,
                    }],
                    roles: vec![WireRoleOption {
                        role_ref: "dev".into(),
                        title: "Developer".into(),
                    }],
                    same_name_agent: None,
                },
                WireMissingRole {
                    role: "reviewer".into(),
                    steps: vec![WireRoleCheckStep {
                        id: "review".into(),
                        host_id: None,
                        host: None,
                    }],
                    roles: vec![WireRoleOption {
                        role_ref: "code-reviewer".into(),
                        title: "Code Reviewer".into(),
                    }],
                    same_name_agent: Some("codex".into()),
                },
            ],
            unchecked: Vec::new(),
        };

        let mut draft = ComposerWorkflowDraft::default();
        let fixes0 = role_fixes(&initial, &wf, &draft.step_roles);
        assert_eq!(fixes0.len(), 2);
        assert_eq!(fixes0[0].choice, RoleFixChoice::Unchosen);
        assert_eq!(fixes0[1].choice, RoleFixChoice::Unchosen);

        // Choose replacement role for builder, and "No role" for reviewer.
        draft.set_step_roles(&initial.missing[0].steps, Some("dev".into()));
        draft.set_step_roles(&initial.missing[1].steps, None);

        let fixes1 = role_fixes(&initial, &wf, &draft.step_roles);
        assert_eq!(fixes1[0].choice, RoleFixChoice::Role("dev".into()));
        assert_eq!(fixes1[1].choice, RoleFixChoice::NoRole);

        // Next check returns empty missing (both fixed), merged report preserves chosen rows.
        let next = RoleCheckReport {
            workflow_id: wf.id.clone(),
            missing: Vec::new(),
            unchecked: Vec::new(),
        };
        let merged = merge_role_checks(Some(&initial), next, &draft.step_roles);
        assert_eq!(merged.missing.len(), 2);
    }

    #[test]
    fn auto_pool_preflight_detects_empty_pin_conflict_and_review_conflict() {
        let wf = sample_workflow();
        let agents = sample_agents();
        let mut draft_pins = HashMap::new();
        draft_pins.insert(
            "build".to_string(),
            WireStepPin {
                agent_id: "codex".into(),
                model: Some("o3".into()),
                effort: Some("high".into()),
                host: None,
                project: None,
                permission_mode: None,
            },
        );

        let restricted_one = vec![WireAutoModelCandidate {
            agent_id: "codex".into(),
            model: "gpt-5.4".into(),
        }];
        let pre = compute_auto_pool_preflight(
            Some(&restricted_one),
            &agents,
            |_| &[],
            &wf,
            &draft_pins,
        );
        assert_eq!(pre.usable_count, 1);
        assert_eq!(pre.pin_conflicts, vec!["Build".to_string()]);
        assert!(pre.review_conflict);
        assert!(pre.has_warning(Some(&restricted_one)));

        let restricted_two = vec![
            WireAutoModelCandidate {
                agent_id: "codex".into(),
                model: "gpt-5.4".into(),
            },
            WireAutoModelCandidate {
                agent_id: "codex".into(),
                model: "o3".into(),
            },
        ];
        let pre2 = compute_auto_pool_preflight(
            Some(&restricted_two),
            &agents,
            |_| &[],
            &wf,
            &draft_pins,
        );
        assert_eq!(pre2.usable_count, 2);
        assert!(pre2.pin_conflicts.is_empty());
        assert!(!pre2.review_conflict);
        assert!(!pre2.has_warning(Some(&restricted_two)));

        // Disallowed agent is reported as NotAllowed and not counted as usable.
        let disallowed = WireAutoModelCandidate {
            agent_id: "claude-code".into(),
            model: "claude-sonnet-4".into(),
        };
        assert_eq!(
            candidate_pool_status(&disallowed, &agents, &[]),
            PoolCandidateStatus::NotAllowed
        );
    }

    #[test]
    fn composer_start_payload_includes_options_worktree_overrides_and_from() {
        let wf = sample_workflow();
        let mut draft = ComposerWorkflowDraft::default();
        draft.step_roles.insert("review".into(), Some("code-reviewer".into()));
        draft.step_roles.insert("stale-step".into(), Some("ignored".into()));
        draft.step_pins.insert(
            "build".into(),
            WireStepPin {
                agent_id: "codex".into(),
                model: Some("o3".into()),
                effort: Some("high".into()),
                host: Some("mac-studio".into()),
                project: None,
                permission_mode: Some("accept-edits".into()),
            },
        );
        draft.set_step_model_mode(DraftStepModelMode::Auto);
        draft.auto_pool_override = Some(Some(vec![WireAutoModelCandidate {
            agent_id: "codex".into(),
            model: "o3".into(),
        }]));
        draft.max_rounds = Some(Some(12));
        draft.max_duration_minutes = Some(Some(30));

        let ctx = ComposerLaunchContext {
            workflow_id: "review-flow".into(),
            project_path: "/repo".into(),
            agent_id: "codex".into(),
            text: "Implement feature".into(),
            draft_model: Some("o3".into()),
            draft_mode: Some("workspace-write".into()),
            worktree: ComposerWorktreeChoice::New {
                base: "main".into(),
                branch: Some("feat/wf".into()),
            },
            from_session_id: Some("sess-42".into()),
            default_step_agent_auto: false,
        };

        let payload = build_composer_start_payload(&ctx, Some(&wf), &draft, true);
        assert_eq!(payload["action"], "start");
        assert_eq!(payload["autoAgent"], true);
        assert_eq!(payload["draftModel"], "o3");
        assert_eq!(payload["draftMode"], "workspace-write");
        assert_eq!(payload["stepModel"]["mode"], "auto");
        assert_eq!(payload["stepModel"]["pool"][0]["model"], "o3");
        assert_eq!(payload["stepOverrides"]["build"]["model"], "o3");
        assert_eq!(payload["stepOverrides"]["build"]["host"], "mac-studio");
        assert_eq!(payload["stepOverrides"]["build"]["permissionMode"], "accept-edits");
        assert_eq!(payload["stepRoles"]["review"], "code-reviewer");
        assert!(payload["stepRoles"].get("stale-step").is_none());
        assert_eq!(payload["maxRounds"], 12);
        assert_eq!(payload["maxDurationMinutes"], 30);
        assert_eq!(payload["worktree"], json!({ "base": "main", "branch": "feat/wf" }));
        assert_eq!(payload["from"], json!({ "sessionId": "sess-42" }));
        assert_eq!(payload["rolesChecked"], true);

        // Disabled worktree sends explicit `false` (never omits or sends `{ kind: "new" }`).
        let ctx_local = ComposerLaunchContext {
            worktree: ComposerWorktreeChoice::Disabled,
            from_session_id: None,
            ..ctx
        };
        let payload_local = build_composer_start_payload(&ctx_local, Some(&wf), &draft, false);
        assert_eq!(payload_local["worktree"], json!(false));
        assert!(payload_local.get("from").is_none());
    }
}
