//! Live workflows state, host service responses, validation, approval review, and actions for GPUI `--live`.
mod view;

use gpui::{AppContext as _, Context, Entity, Subscription, Window};
use gpui_component::input::{InputEvent, InputState, TextareaState};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::host::live::Availability;
use crate::ui::Theme;
use crate::{Page, Workbench};

const MAX_YAML_BYTES: usize = 256 * 1024;
const MAX_TASK_TEXT_CHARS: usize = 100_000;
const MAX_TASK_TITLE_CHARS: usize = 120;

const FALLBACK_DEFAULT_YAML: &str = "\
format: 2
name: New Workflow
short_name: Workflow
description: Describe what this workflow accomplishes.
steps:
  - id: plan
    name: Plan
    mode: review
    output: document
    prompt: |
      Analyze the requirement and outline the implementation plan.
    next: implement
  - id: implement
    name: Implement
    mode: auto
    prompt: |
      Implement the approved plan and verify the result.
    next: done
";

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireWorkflowAgent {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) state: Availability,
}

impl WireWorkflowAgent {
    pub(super) fn selectable(&self) -> bool {
        matches!(
            self.state,
            Availability::Available | Availability::Unchecked
        )
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireWorkflowProject {
    pub(super) path: String,
    pub(super) name: String,
    #[serde(default)]
    pub(super) missing: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireWorkflowProblem {
    pub(super) at: String,
    pub(super) message: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireStepPin {
    pub(super) agent_id: String,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireWorkflowOutcome {
    pub(super) name: String,
    #[serde(default)]
    pub(super) to: Vec<String>,
    pub(super) end: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireWorkflowStep {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) mode: String,
    pub(super) by: String,
    pub(super) hand_in: String,
    #[serde(default)]
    pub(super) you_review: bool,
    pub(super) role: Option<String>,
    pub(super) hint: Option<String>,
    #[serde(default)]
    pub(super) outcomes: Vec<WireWorkflowOutcome>,
    pub(super) pin: Option<WireStepPin>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireWorkflowItem {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) short_name: Option<String>,
    #[serde(default)]
    pub(super) description: String,
    pub(super) when: Option<String>,
    pub(super) format: Option<i64>,
    pub(super) source: String,
    #[serde(default)]
    pub(super) read_only: bool,
    #[serde(default)]
    pub(super) removable: bool,
    pub(super) plugin_name: Option<String>,
    pub(super) approval: String,
    #[serde(default = "default_true")]
    pub(super) enabled: bool,
    #[serde(default)]
    pub(super) usable: bool,
    #[serde(default)]
    pub(super) step_count: usize,
    pub(super) send_back_limit: Option<u64>,
    pub(super) max_rounds: Option<u64>,
    pub(super) max_duration_minutes: Option<u64>,
    #[serde(default)]
    pub(super) problems: Vec<WireWorkflowProblem>,
    #[serde(default)]
    pub(super) steps: Vec<WireWorkflowStep>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireReviewSummary {
    #[serde(default)]
    pub(super) mcp_tools: Vec<String>,
    #[serde(default)]
    pub(super) skills: Vec<String>,
    #[serde(default)]
    pub(super) remote_hosts: Vec<String>,
    #[serde(default)]
    pub(super) agent_step_count: usize,
    #[serde(default)]
    pub(super) human_gate_count: usize,
    #[serde(default)]
    pub(super) changed: bool,
    #[serde(default)]
    pub(super) has_baseline: bool,
    #[serde(default)]
    pub(super) risk_flags: Vec<String>,
    #[serde(default)]
    pub(super) meta_changed: Vec<String>,
    #[serde(default)]
    pub(super) steps_added: Vec<String>,
    #[serde(default)]
    pub(super) steps_removed: Vec<String>,
    #[serde(default)]
    pub(super) steps_modified: Vec<String>,
    #[serde(default)]
    pub(super) tools_added_mcp: Vec<String>,
    #[serde(default)]
    pub(super) tools_added_skills: Vec<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum WorkflowFilter {
    #[default]
    All,
    Usable,
    Pending,
    Disabled,
}

impl WorkflowFilter {
    pub(super) const ALL: [Self; 4] = [Self::All, Self::Usable, Self::Pending, Self::Disabled];

    pub(super) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::All => t.tr("All", "全部"),
            Self::Usable => t.tr("Ready", "可运行"),
            Self::Pending => t.tr("Needs approval", "待审批"),
            Self::Disabled => t.tr("Disabled", "已停用"),
        }
    }

    pub(super) fn matches(self, item: &WireWorkflowItem) -> bool {
        match self {
            Self::All => true,
            Self::Usable => item.usable,
            Self::Pending => item.approval == "pending" || item.approval == "changed",
            Self::Disabled => !item.enabled,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum WorkflowMode {
    #[default]
    Browse,
    Create,
    Edit(String),
    Start(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct UnsavedEditorDraft {
    pub(super) workflow_id: Option<String>,
    pub(super) yaml: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ReviewSnapshot {
    pub(super) workflow_id: String,
    pub(super) review_hash: Option<String>,
    pub(super) reviewable: bool,
    pub(super) blocked_reason: Option<String>,
    pub(super) summary: WireReviewSummary,
    pub(super) confirm_open: bool,
}

#[derive(Clone, Debug, Default)]
pub(super) struct ValidationReport {
    pub(super) checked: bool,
    pub(super) valid: bool,
    pub(super) syntax_error: Option<String>,
    pub(super) problems: Vec<WireWorkflowProblem>,
    pub(super) step_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum StartProjectGuard {
    Unavailable {
        path: String,
    },
    SwitchConflict {
        existing_path: String,
        incoming_path: String,
        incoming_draft_text: Option<String>,
    },
}

#[derive(Clone, Debug, Default)]
pub(super) struct StartDraft {
    pub(super) project_path: String,
    pub(super) project_guard: Option<StartProjectGuard>,
    pub(super) agent_id: String,
    pub(super) title: String,
    pub(super) text: String,
    pub(super) confirm_open: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingSlot {
    id: usize,
    token: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ReadPending {
    id: usize,
    token: u32,
    workflow_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum MutationKind {
    Save,
    Approve(String),
    Duplicate,
    Remove(String),
    SetEnabled,
    Pin,
    Start(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MutationPending {
    id: usize,
    token: u32,
    kind: MutationKind,
}

pub(super) struct WorkflowInputs {
    pub(super) search: Entity<InputState>,
    pub(super) yaml: Entity<TextareaState>,
    pub(super) start_title: Entity<InputState>,
    pub(super) start_text: Entity<TextareaState>,
    pub(super) last_zh: Option<bool>,
    _subscriptions: Vec<Subscription>,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) visible: bool,
    bound_row: Option<usize>,
    loaded: bool,
    dirty: bool,
    load_error: Option<String>,
    action_error: Option<String>,
    action_notice: Option<String>,
    list_pending: Option<PendingSlot>,
    options_pending: Option<PendingSlot>,
    read_pending: Option<ReadPending>,
    validate_pending: Option<PendingSlot>,
    mutation_pending: Option<MutationPending>,
    detached_mutations: Vec<MutationPending>,
    workflows: Vec<WireWorkflowItem>,
    options_loaded: bool,
    options_error: Option<String>,
    agents: Vec<WireWorkflowAgent>,
    projects: Vec<WireWorkflowProject>,
    default_yaml: String,
    filter: WorkflowFilter,
    selected_id: Option<String>,
    narrow_detail_open: bool,
    mode: WorkflowMode,
    loaded_yaml_for: Option<String>,
    loaded_yaml: Option<String>,
    read_error: Option<String>,
    review: Option<ReviewSnapshot>,
    confirm_remove_id: Option<String>,
    yaml_preview_open: bool,
    editor_yaml: String,
    editor_dirty: bool,
    stashed_draft: Option<UnsavedEditorDraft>,
    validation: ValidationReport,
    start_draft: StartDraft,
    inputs: Option<WorkflowInputs>,
    syncing_inputs: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotPayload {
    workflows: Vec<WireWorkflowItem>,
    #[serde(default)]
    default_yaml: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OptionsPayload {
    agents: Vec<WireWorkflowAgent>,
    projects: Vec<WireWorkflowProject>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadPayload {
    workflow: WireWorkflowItem,
    text: Option<String>,
    #[serde(default)]
    review_hash: Option<String>,
    #[serde(default)]
    reviewable: bool,
    #[serde(default)]
    review_blocked_reason: Option<String>,
    #[serde(default)]
    review_summary: WireReviewSummary,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ValidatePayload {
    valid: bool,
    syntax_error: Option<String>,
    #[serde(default)]
    problems: Vec<WireWorkflowProblem>,
    #[serde(default)]
    step_count: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavePayload {
    saved: bool,
    workflow: Option<WireWorkflowItem>,
    text: Option<String>,
    syntax_error: Option<String>,
    #[serde(default)]
    problems: Vec<WireWorkflowProblem>,
    #[serde(default)]
    refreshed: bool,
    #[serde(default)]
    workflows: Option<Vec<WireWorkflowItem>>,
    #[serde(default)]
    default_yaml: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DuplicatePayload {
    workflow: WireWorkflowItem,
    text: Option<String>,
    #[serde(default)]
    refreshed: bool,
    #[serde(default)]
    workflows: Option<Vec<WireWorkflowItem>>,
    #[serde(default)]
    default_yaml: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemovePayload {
    workflow_id: String,
    #[serde(default)]
    refreshed: bool,
    #[serde(default)]
    workflows: Option<Vec<WireWorkflowItem>>,
    #[serde(default)]
    default_yaml: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MutationRefreshPayload {
    workflow: WireWorkflowItem,
    #[serde(default)]
    refreshed: bool,
    #[serde(default)]
    workflows: Option<Vec<WireWorkflowItem>>,
    #[serde(default)]
    default_yaml: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartPayload {
    task_id: String,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ApplyEffects {
    changed: bool,
    reload_list: bool,
    sync_editor_yaml: bool,
    sync_start_inputs: bool,
    open_task_id: Option<String>,
    open_read_for: Option<String>,
    notice: Option<&'static str>,
}

impl State {
    pub(super) fn is_list_loading(&self) -> bool {
        self.list_pending.is_some()
    }

    pub(super) fn is_options_loading(&self) -> bool {
        self.options_pending.is_some()
    }

    pub(super) fn start_options_ready(&self) -> bool {
        self.options_loaded && !self.is_options_loading() && self.options_error.is_none()
    }

    pub(super) fn is_read_loading(&self) -> bool {
        self.read_pending.is_some()
    }

    pub(super) fn is_validating(&self) -> bool {
        self.validate_pending.is_some()
    }

    pub(super) fn is_mutating(&self) -> bool {
        self.mutation_pending.is_some()
    }

    pub(super) fn selected_workflow(&self) -> Option<&WireWorkflowItem> {
        let id = self.selected_id.as_deref()?;
        self.workflows.iter().find(|w| w.id == id)
    }

    pub(super) fn workflow_by_id(&self, id: &str) -> Option<&WireWorkflowItem> {
        self.workflows.iter().find(|w| w.id == id)
    }

    pub(super) fn review_for(&self, workflow_id: &str) -> Option<&ReviewSnapshot> {
        self.review
            .as_ref()
            .filter(|r| r.workflow_id == workflow_id)
    }

    pub(super) fn agent_name<'a>(&'a self, id: &'a str) -> &'a str {
        self.agents
            .iter()
            .find(|a| a.id == id)
            .map(|a| a.name.as_str())
            .unwrap_or(id)
    }

    pub(super) fn default_selectable_agent_id(&self) -> String {
        self.agents
            .iter()
            .find(|a| a.selectable())
            .map(|a| a.id.clone())
            .unwrap_or_default()
    }

    pub(super) fn is_project_active(&self, path: &str) -> bool {
        !path.is_empty() && self.projects.iter().any(|p| !p.missing && p.path == path)
    }

    pub(super) fn selected_project_valid(&self) -> bool {
        self.start_draft.project_guard.is_none()
            && self.is_project_active(&self.start_draft.project_path)
    }

    pub(super) fn selected_agent_valid(&self) -> bool {
        !self.start_draft.agent_id.is_empty()
            && self
                .agents
                .iter()
                .any(|a| a.selectable() && a.id == self.start_draft.agent_id)
    }

    pub(super) fn start_ready_to_confirm(&self) -> bool {
        self.start_options_ready() && self.selected_project_valid() && self.selected_agent_valid()
    }

    pub(super) fn project_label(&self, path: &str) -> String {
        if let Some(proj) = self.projects.iter().find(|p| p.path == path) {
            return proj.name.clone();
        }
        path.trim_end_matches(['/', '\\'])
            .rsplit(['/', '\\'])
            .next()
            .filter(|seg| !seg.is_empty())
            .unwrap_or(path)
            .to_owned()
    }

    fn has_written_start_task(&self) -> bool {
        !self.start_draft.title.trim().is_empty() || !self.start_draft.text.trim().is_empty()
    }

    fn validate_start_project(&mut self) {
        if !self.options_loaded {
            return;
        }
        if !self.start_draft.project_path.is_empty()
            && !self.is_project_active(&self.start_draft.project_path)
        {
            let invalid_path = std::mem::take(&mut self.start_draft.project_path);
            if !matches!(
                self.start_draft.project_guard,
                Some(StartProjectGuard::SwitchConflict { .. })
            ) {
                self.start_draft.project_guard =
                    Some(StartProjectGuard::Unavailable { path: invalid_path });
            }
            self.start_draft.confirm_open = false;
        }
        if self.start_draft.project_guard.is_some() {
            self.start_draft.confirm_open = false;
        }
    }

    fn apply_session_launch_context(&mut self, project_path: String, raw_draft: String) -> bool {
        let project_path = project_path.trim().to_owned();
        if project_path.is_empty() {
            return false;
        }
        let trimmed = raw_draft.trim();
        let safe_draft = (!trimmed.is_empty() && trimmed.chars().count() <= MAX_TASK_TEXT_CHARS)
            .then(|| trimmed.to_owned());

        if self.has_written_start_task() {
            if self.start_draft.project_path == project_path
                && self.start_draft.project_guard.is_none()
            {
                self.validate_start_project();
                return false;
            }
            self.start_draft.project_guard = Some(StartProjectGuard::SwitchConflict {
                existing_path: self.start_draft.project_path.clone(),
                incoming_path: project_path,
                incoming_draft_text: safe_draft,
            });
            self.start_draft.confirm_open = false;
            self.action_error = None;
            self.validate_start_project();
            return false;
        }

        self.start_draft.project_path = project_path;
        self.start_draft.project_guard = None;
        self.start_draft.confirm_open = false;
        self.action_error = None;
        self.validate_start_project();
        if let Some(draft) = safe_draft {
            self.start_draft.text = draft;
            return true;
        }
        false
    }

    fn select_start_project(&mut self, project_path: String) -> bool {
        if !self.is_project_active(&project_path) {
            return false;
        }
        self.start_draft.project_path = project_path;
        self.start_draft.project_guard = None;
        self.start_draft.confirm_open = false;
        self.action_error = None;
        true
    }

    fn resolve_project_conflict_with_incoming(&mut self) -> bool {
        if !self.options_loaded {
            return false;
        }
        let Some(StartProjectGuard::SwitchConflict {
            incoming_path,
            incoming_draft_text,
            ..
        }) = self.start_draft.project_guard.clone()
        else {
            return false;
        };
        if !self.is_project_active(&incoming_path) {
            return false;
        }
        self.start_draft.project_path = incoming_path;
        self.start_draft.project_guard = None;
        self.start_draft.confirm_open = false;
        self.action_error = None;
        self.start_draft.title.clear();
        self.start_draft.text = incoming_draft_text.unwrap_or_default();
        true
    }

    pub(super) fn next_selectable_agent_after(&self, current: Option<&str>) -> Option<String> {
        let selectable: Vec<&WireWorkflowAgent> =
            self.agents.iter().filter(|a| a.selectable()).collect();
        if selectable.is_empty() {
            return None;
        }
        match current {
            None => Some(selectable[0].id.clone()),
            Some(cur) => {
                let idx = selectable.iter().position(|a| a.id == cur);
                match idx {
                    Some(pos) if pos + 1 < selectable.len() => Some(selectable[pos + 1].id.clone()),
                    _ => None,
                }
            }
        }
    }

    fn has_active_dirty_draft(&self) -> bool {
        matches!(self.mode, WorkflowMode::Create | WorkflowMode::Edit(_))
            && self.editor_dirty
            && !self.editor_yaml.trim().is_empty()
    }

    fn stash_active_draft_if_dirty(&mut self) {
        if !self.has_active_dirty_draft() {
            return;
        }
        let workflow_id = match &self.mode {
            WorkflowMode::Create => None,
            WorkflowMode::Edit(id) => Some(id.clone()),
            _ => return,
        };
        self.stashed_draft = Some(UnsavedEditorDraft {
            workflow_id,
            yaml: self.editor_yaml.clone(),
        });
    }

    fn mark_review_stale(&mut self, workflow_id: Option<&str>) {
        if let Some(review) = &mut self.review
            && workflow_id.is_none_or(|id| review.workflow_id == id)
        {
            review.review_hash = None;
            review.reviewable = false;
            review.blocked_reason = Some("stale".into());
            review.confirm_open = false;
        }
    }

    fn open_or_restore_create_draft(&mut self) -> Option<&'static str> {
        if self.has_active_dirty_draft() {
            self.narrow_detail_open = true;
            self.action_error = None;
            return Some("draft_kept_active");
        }
        if let Some(draft) = self.stashed_draft.take() {
            self.mode = match draft.workflow_id {
                None => WorkflowMode::Create,
                Some(id) => WorkflowMode::Edit(id),
            };
            self.editor_yaml = draft.yaml;
            self.editor_dirty = true;
            self.narrow_detail_open = true;
            self.validation = ValidationReport::default();
            self.action_error = None;
            return Some("draft_restored");
        }
        let template = if self.default_yaml.trim().is_empty() {
            FALLBACK_DEFAULT_YAML.to_string()
        } else {
            self.default_yaml.clone()
        };
        self.mode = WorkflowMode::Create;
        self.narrow_detail_open = true;
        self.editor_yaml = template;
        self.editor_dirty = false;
        self.validation = ValidationReport::default();
        self.action_error = None;
        self.action_notice = None;
        None
    }

    fn apply_library_snapshot(
        &mut self,
        workflows: Vec<WireWorkflowItem>,
        default_yaml: Option<String>,
    ) {
        self.workflows = workflows;
        if let Some(yaml) = default_yaml
            && !yaml.trim().is_empty()
        {
            self.default_yaml = yaml;
        }
        if let Some(sel) = self.selected_id.as_deref()
            && !self.workflows.iter().any(|w| w.id == sel)
        {
            self.selected_id = None;
            self.loaded_yaml_for = None;
            self.loaded_yaml = None;
            self.read_error = None;
            self.review = None;
            self.confirm_remove_id = None;
        }
        if let Some(rem) = self.confirm_remove_id.as_deref()
            && !self.workflows.iter().any(|w| w.id == rem && w.removable)
        {
            self.confirm_remove_id = None;
        }
        if self.selected_id.is_none()
            && let Some(first) = self.workflows.first()
        {
            self.selected_id = Some(first.id.clone());
        }
    }

    fn apply_options(
        &mut self,
        agents: Vec<WireWorkflowAgent>,
        projects: Vec<WireWorkflowProject>,
    ) {
        self.agents = agents;
        self.projects = projects;
        self.options_loaded = true;
        self.options_error = None;
        // Validate the chosen project without ever silently defaulting or switching to another project.
        self.validate_start_project();
        if self.start_draft.agent_id.is_empty()
            || !self
                .agents
                .iter()
                .any(|a| a.selectable() && a.id == self.start_draft.agent_id)
        {
            self.start_draft.agent_id = self.default_selectable_agent_id();
            self.start_draft.confirm_open = false;
        }
    }

    fn upsert_workflow(&mut self, item: WireWorkflowItem) {
        if let Some(existing) = self.workflows.iter_mut().find(|w| w.id == item.id) {
            *existing = item;
        } else {
            self.workflows.push(item);
        }
    }

    fn switch_row(&mut self, row: usize) {
        if self.bound_row == Some(row) {
            return;
        }
        self.bound_row = Some(row);
        self.list_pending = None;
        self.options_pending = None;
        self.read_pending = None;
        self.validate_pending = None;
        // Preserve in-flight global writes so late completions still report feedback and refresh
        // the library without blocking the newly active row or clearing its newer pending slot.
        if let Some(pending) = self.mutation_pending.take() {
            if self.detached_mutations.len() >= 8 {
                self.detached_mutations.remove(0);
            }
            self.detached_mutations.push(pending);
        }
        self.loaded = false;
        self.options_loaded = false;
        self.options_error = None;
        self.dirty = false;
        self.load_error = None;
        self.action_error = None;
        self.read_error = None;
        self.start_draft.confirm_open = false;
        self.confirm_remove_id = None;
        if let Some(review) = &mut self.review {
            review.confirm_open = false;
        }
    }

    fn apply_mutation_result(
        &mut self,
        kind: MutationKind,
        result: Result<Value, String>,
        on_active_row: bool,
        detached: bool,
        fx: &mut ApplyEffects,
    ) {
        fx.changed = true;
        match kind {
            MutationKind::Save => match result {
                Ok(val) => match serde_json::from_value::<SavePayload>(val) {
                    Ok(saved) => {
                        if !saved.saved {
                            // Keep editor draft untouched and surface exact YAML problems.
                            if !detached {
                                self.validation = ValidationReport {
                                    checked: true,
                                    valid: false,
                                    syntax_error: saved.syntax_error,
                                    problems: saved.problems,
                                    step_count: 0,
                                };
                                self.action_error = Some("yaml_invalid".into());
                            }
                            if !on_active_row {
                                fx.notice = Some("save_failed");
                            }
                        } else if let Some(wf) = saved.workflow {
                            let wf_id = wf.id.clone();
                            let needs_approval =
                                wf.approval == "pending" || wf.approval == "changed";
                            let has_problems = !saved.problems.is_empty();
                            let step_count = wf.step_count;
                            if saved.refreshed
                                && let Some(wfs) = saved.workflows
                            {
                                self.apply_library_snapshot(wfs, saved.default_yaml);
                            } else {
                                self.upsert_workflow(wf);
                                self.dirty = true;
                                if on_active_row {
                                    fx.reload_list = true;
                                }
                            }
                            if detached {
                                if self.loaded_yaml_for.as_deref() == Some(wf_id.as_str()) {
                                    self.loaded_yaml_for = None;
                                    self.loaded_yaml = None;
                                }
                                self.mark_review_stale(Some(&wf_id));
                            } else {
                                self.validation = ValidationReport {
                                    checked: true,
                                    valid: !has_problems,
                                    syntax_error: None,
                                    problems: saved.problems,
                                    step_count,
                                };
                                self.selected_id = Some(wf_id.clone());
                                self.review = None;
                                self.action_error = None;
                                if saved
                                    .text
                                    .as_deref()
                                    .is_none_or(|text| text == self.editor_yaml.as_str())
                                {
                                    self.editor_dirty = false;
                                    self.stashed_draft = None;
                                    self.mode = WorkflowMode::Browse;
                                }
                                if on_active_row {
                                    self.loaded_yaml_for = Some(wf_id.clone());
                                    self.loaded_yaml = saved.text;
                                    self.narrow_detail_open = true;
                                    // Always re-read after save so approval review uses authoritative hash + diff.
                                    fx.open_read_for = Some(wf_id);
                                } else {
                                    self.loaded_yaml_for = None;
                                    self.loaded_yaml = None;
                                }
                            }
                            fx.notice = Some(if needs_approval {
                                "saved_pending_approval"
                            } else {
                                "saved"
                            });
                        } else {
                            if !detached {
                                self.action_error = Some("request_failed".into());
                            }
                            if !on_active_row {
                                fx.notice = Some("save_failed");
                            }
                        }
                    }
                    Err(_) => {
                        if !detached {
                            self.action_error = Some("request_failed".into());
                        }
                        if !on_active_row {
                            fx.notice = Some("save_failed");
                        }
                    }
                },
                Err(code) => {
                    // Preserve editor draft intact on host error.
                    if !detached {
                        self.action_error = Some(code);
                    }
                    if !on_active_row {
                        fx.notice = Some("save_failed");
                    }
                }
            },
            MutationKind::Approve(wf_id) => match result {
                Ok(val) => match serde_json::from_value::<MutationRefreshPayload>(val) {
                    Ok(res) => {
                        if !detached {
                            self.action_error = None;
                        }
                        if self.review.as_ref().is_some_and(|r| r.workflow_id == wf_id) {
                            self.review = None;
                        }
                        if res.refreshed
                            && let Some(wfs) = res.workflows
                        {
                            self.apply_library_snapshot(wfs, res.default_yaml);
                        } else {
                            self.upsert_workflow(res.workflow);
                            self.dirty = true;
                            if on_active_row {
                                fx.reload_list = true;
                            }
                        }
                        if on_active_row {
                            fx.open_read_for = Some(wf_id);
                        } else if self.loaded_yaml_for.as_deref() == Some(wf_id.as_str()) {
                            self.loaded_yaml_for = None;
                            self.loaded_yaml = None;
                        }
                        fx.notice = Some("approved");
                    }
                    Err(_) => {
                        self.mark_review_stale(Some(&wf_id));
                        if !detached {
                            self.action_error = Some("request_failed".into());
                        }
                        if !on_active_row {
                            fx.notice = Some("mutation_failed");
                        }
                    }
                },
                Err(code) => {
                    self.mark_review_stale(Some(&wf_id));
                    if on_active_row && code == "conflict" {
                        fx.open_read_for = Some(wf_id);
                    }
                    let is_conflict = code == "conflict";
                    if !detached {
                        self.action_error = Some(code);
                    }
                    if !on_active_row {
                        fx.notice = Some(if is_conflict {
                            "approve_conflict"
                        } else {
                            "mutation_failed"
                        });
                    }
                }
            },
            MutationKind::Duplicate => match result {
                Ok(val) => match serde_json::from_value::<DuplicatePayload>(val) {
                    Ok(dup) => {
                        let new_id = dup.workflow.id.clone();
                        if dup.refreshed
                            && let Some(wfs) = dup.workflows
                        {
                            self.apply_library_snapshot(wfs, dup.default_yaml);
                        } else {
                            self.upsert_workflow(dup.workflow);
                            self.dirty = true;
                            if on_active_row {
                                fx.reload_list = true;
                            }
                        }
                        if !detached {
                            self.selected_id = Some(new_id.clone());
                            self.review = None;
                            self.confirm_remove_id = None;
                            self.action_error = None;
                            self.mode = WorkflowMode::Browse;
                            if on_active_row {
                                self.loaded_yaml_for = Some(new_id.clone());
                                self.loaded_yaml = dup.text;
                                self.narrow_detail_open = true;
                                fx.open_read_for = Some(new_id);
                            } else {
                                self.loaded_yaml_for = None;
                                self.loaded_yaml = None;
                            }
                        }
                        fx.notice = Some("duplicated");
                    }
                    Err(_) => {
                        if !detached {
                            self.action_error = Some("request_failed".into());
                        }
                        if !on_active_row {
                            fx.notice = Some("mutation_failed");
                        }
                    }
                },
                Err(code) => {
                    if !detached {
                        self.action_error = Some(code);
                    }
                    if !on_active_row {
                        fx.notice = Some("mutation_failed");
                    }
                }
            },
            MutationKind::Remove(wf_id) => match result {
                Ok(val) => match serde_json::from_value::<RemovePayload>(val) {
                    Ok(rem) if rem.workflow_id == wf_id => {
                        if !detached {
                            self.confirm_remove_id = None;
                            self.action_error = None;
                        }
                        if self.loaded_yaml_for.as_deref() == Some(wf_id.as_str()) {
                            self.loaded_yaml_for = None;
                            self.loaded_yaml = None;
                            self.read_error = None;
                        }
                        if self.review.as_ref().is_some_and(|r| r.workflow_id == wf_id) {
                            self.review = None;
                        }
                        if self
                            .stashed_draft
                            .as_ref()
                            .is_some_and(|d| d.workflow_id.as_deref() == Some(wf_id.as_str()))
                        {
                            self.stashed_draft = None;
                        }
                        if rem.refreshed
                            && let Some(wfs) = rem.workflows
                        {
                            self.apply_library_snapshot(wfs, rem.default_yaml);
                        } else {
                            self.workflows.retain(|w| w.id != wf_id);
                            if self.selected_id.as_deref() == Some(wf_id.as_str()) {
                                self.selected_id = self.workflows.first().map(|w| w.id.clone());
                            }
                            self.dirty = true;
                            if on_active_row {
                                fx.reload_list = true;
                            }
                        }
                        if on_active_row
                            && let Some(sel) = self.selected_id.clone()
                            && self.loaded_yaml_for.as_deref() != Some(sel.as_str())
                        {
                            fx.open_read_for = Some(sel);
                        }
                        fx.notice = Some("removed");
                    }
                    _ => {
                        if !detached {
                            self.confirm_remove_id = None;
                            self.action_error = Some("request_failed".into());
                        }
                        if !on_active_row {
                            fx.notice = Some("mutation_failed");
                        }
                    }
                },
                Err(code) => {
                    if !detached {
                        self.confirm_remove_id = None;
                        self.action_error = Some(code);
                    }
                    if !on_active_row {
                        fx.notice = Some("mutation_failed");
                    }
                }
            },
            MutationKind::SetEnabled | MutationKind::Pin => match result {
                Ok(val) => match serde_json::from_value::<MutationRefreshPayload>(val) {
                    Ok(res) => {
                        if !detached {
                            self.action_error = None;
                        }
                        if res.refreshed
                            && let Some(wfs) = res.workflows
                        {
                            self.apply_library_snapshot(wfs, res.default_yaml);
                        } else {
                            self.upsert_workflow(res.workflow);
                            self.dirty = true;
                            if on_active_row {
                                fx.reload_list = true;
                            }
                        }
                        if !on_active_row {
                            fx.notice = Some("updated");
                        }
                    }
                    Err(_) => {
                        if !detached {
                            self.action_error = Some("request_failed".into());
                        }
                        if !on_active_row {
                            fx.notice = Some("mutation_failed");
                        }
                    }
                },
                Err(code) => {
                    if !detached {
                        self.action_error = Some(code);
                    }
                    if !on_active_row {
                        fx.notice = Some("mutation_failed");
                    }
                }
            },
            MutationKind::Start(started_project) => match result {
                Ok(val) => match serde_json::from_value::<StartPayload>(val) {
                    Ok(started) if !started.task_id.trim().is_empty() => {
                        if !detached {
                            self.action_error = None;
                            self.start_draft.confirm_open = false;
                            if self.start_draft.project_path == started_project
                                && self.start_draft.project_guard.is_none()
                            {
                                self.start_draft.title.clear();
                                self.start_draft.text.clear();
                                self.mode = WorkflowMode::Browse;
                                fx.sync_start_inputs = true;
                            }
                        }
                        if on_active_row {
                            fx.open_task_id = Some(started.task_id);
                        } else {
                            fx.notice = Some("started_in_background");
                        }
                    }
                    _ => {
                        if !detached {
                            self.start_draft.confirm_open = false;
                            self.action_error = Some("request_failed".into());
                        }
                        if !on_active_row {
                            fx.notice = Some("start_failed");
                        }
                    }
                },
                Err(code) => {
                    if !detached {
                        self.start_draft.confirm_open = false;
                        self.action_error = Some(code);
                    }
                    if !on_active_row {
                        fx.notice = Some("start_failed");
                    }
                }
            },
        }
    }

    fn apply_response(
        &mut self,
        id: usize,
        active: usize,
        token: u32,
        result: Result<Value, String>,
    ) -> ApplyEffects {
        let mut fx = ApplyEffects::default();

        // Push event (`token == 0`): host library changed.
        if token == 0 {
            if let Ok(val) = result
                && val.get("event").and_then(Value::as_str) == Some("changed")
            {
                self.dirty = true;
                self.mark_review_stale(None);
                fx.reload_list = true;
                fx.changed = true;
            }
            return fx;
        }

        let on_active_row = id == active;

        if let Some(pending) = self.list_pending
            && pending.id == id
            && pending.token == token
        {
            self.list_pending = None;
            fx.changed = true;
            match result {
                Ok(val) => match serde_json::from_value::<SnapshotPayload>(val) {
                    Ok(snap) => {
                        self.loaded = true;
                        self.dirty = false;
                        self.load_error = None;
                        self.apply_library_snapshot(snap.workflows, snap.default_yaml);
                        if self.mode == WorkflowMode::Create
                            && !self.editor_dirty
                            && !self.default_yaml.trim().is_empty()
                            && self.editor_yaml != self.default_yaml
                        {
                            self.editor_yaml = self.default_yaml.clone();
                            fx.sync_editor_yaml = true;
                        }
                        if on_active_row
                            && let Some(sel) = self.selected_id.clone()
                            && (self.loaded_yaml_for.as_deref() != Some(sel.as_str())
                                || self
                                    .review_for(&sel)
                                    .is_some_and(|r| r.blocked_reason.as_deref() == Some("stale")))
                        {
                            fx.open_read_for = Some(sel);
                        }
                    }
                    Err(_) => {
                        self.load_error = Some("request_failed".into());
                    }
                },
                Err(code) => {
                    self.load_error = Some(code);
                }
            }
            return fx;
        }

        if let Some(pending) = self.options_pending
            && pending.id == id
            && pending.token == token
        {
            self.options_pending = None;
            fx.changed = true;
            match result {
                Ok(val) => match serde_json::from_value::<OptionsPayload>(val) {
                    Ok(opts) => {
                        self.apply_options(opts.agents, opts.projects);
                    }
                    Err(_) => {
                        self.options_error = Some("request_failed".into());
                        self.start_draft.confirm_open = false;
                    }
                },
                Err(code) => {
                    self.options_error = Some(code);
                    self.start_draft.confirm_open = false;
                }
            }
            return fx;
        }

        if let Some(pending) = self.read_pending.clone()
            && pending.id == id
            && pending.token == token
        {
            self.read_pending = None;
            fx.changed = true;
            match result {
                Ok(val) => match serde_json::from_value::<ReadPayload>(val) {
                    Ok(read) if read.workflow.id == pending.workflow_id => {
                        self.read_error = None;
                        let wf_id = read.workflow.id.clone();
                        self.upsert_workflow(read.workflow);
                        self.loaded_yaml_for = Some(wf_id.clone());
                        self.loaded_yaml = read.text.clone();
                        self.review = Some(ReviewSnapshot {
                            workflow_id: wf_id.clone(),
                            review_hash: read.review_hash,
                            reviewable: read.reviewable,
                            blocked_reason: read.review_blocked_reason,
                            summary: read.review_summary,
                            confirm_open: false,
                        });
                        if self.mode == WorkflowMode::Edit(wf_id) && !self.editor_dirty {
                            self.editor_yaml = read.text.unwrap_or_default();
                            fx.sync_editor_yaml = true;
                        }
                    }
                    _ => {
                        self.read_error = Some("request_failed".into());
                        self.mark_review_stale(Some(&pending.workflow_id));
                    }
                },
                Err(code) => {
                    self.read_error = Some(code);
                    self.mark_review_stale(Some(&pending.workflow_id));
                }
            }
            return fx;
        }

        if let Some(pending) = self.validate_pending
            && pending.id == id
            && pending.token == token
        {
            self.validate_pending = None;
            fx.changed = true;
            match result {
                Ok(val) => match serde_json::from_value::<ValidatePayload>(val) {
                    Ok(report) => {
                        self.action_error = None;
                        self.validation = ValidationReport {
                            checked: true,
                            valid: report.valid,
                            syntax_error: report.syntax_error,
                            problems: report.problems,
                            step_count: report.step_count,
                        };
                    }
                    Err(_) => {
                        self.action_error = Some("request_failed".into());
                    }
                },
                Err(code) => {
                    self.action_error = Some(code);
                }
            }
            return fx;
        }

        if let Some(pending) = self.mutation_pending.clone()
            && pending.id == id
            && pending.token == token
        {
            self.mutation_pending = None;
            self.apply_mutation_result(pending.kind, result, on_active_row, false, &mut fx);
            return fx;
        }

        if let Some(pos) = self
            .detached_mutations
            .iter()
            .position(|pending| pending.id == id && pending.token == token)
        {
            let pending = self.detached_mutations.remove(pos);
            self.apply_mutation_result(pending.kind, result, false, true, &mut fx);
            return fx;
        }

        fx
    }
}

pub(super) fn workflows_error_label(code: &str, t: Theme) -> &'static str {
    match code {
        "yaml_invalid" => t.tr(
            "Fix the YAML syntax or validation issues below; your draft was kept.",
            "请先修复下方 YAML 语法或校验错误，草稿已完整保留。",
        ),
        "empty_text" | "missing_text" => t.tr(
            "Enter the required text before continuing.",
            "请先填写必填内容再继续。",
        ),
        "text_too_long" => t.tr(
            "Input exceeds the maximum allowed size.",
            "输入内容超过允许的最大长度。",
        ),
        "operation_restricted" => t.tr(
            "Action blocked by host approval, read-only policy, ownership, or plan limits.",
            "该操作受主机审批、只读/归属策略或套餐限额保护，未能执行。",
        ),
        "project_unavailable" | "invalid_path" => t.tr(
            "Choose an active, accessible local project folder.",
            "请选择一个可用且存在的本地项目文件夹。",
        ),
        "project_switch_conflict" => t.tr(
            "Project changed while an unsaved task draft was open. Choose the target project explicitly below.",
            "当前存在未发送的任务草稿且切换了项目，请在下方明确重选目标项目后再启动。",
        ),
        "agent_unavailable" => t.tr(
            "Selected agent is unavailable. Pick another ready agent.",
            "所选智能体当前不可用，请更换其他就绪智能体。",
        ),
        "auth_required" => t.tr(
            "Sign in with this agent's CLI before running a workflow.",
            "请先在该智能体命令行完成登录后再运行工作流。",
        ),
        "not_found" => t.tr(
            "This workflow is no longer available in the library.",
            "工作流库中已找不到该工作流。",
        ),
        "conflict" => t.tr(
            "The workflow changed or expired while being reviewed. Re-read the full YAML and review again before approving.",
            "审阅期间工作流已变更或过期，已拒绝批准。请重新读取完整 YAML 并再次审阅。",
        ),
        _ => crate::host::live::label(code, t),
    }
}

pub(super) fn review_blocked_label(reason: Option<&str>, t: Theme) -> &'static str {
    match reason {
        Some("truncated") => t.tr(
            "This YAML file exceeds the full-review display limit and cannot be shown completely. Approval is blocked.",
            "该 YAML 超出完整审阅展示上限，无法无截断展示全文，已拒绝批准。",
        ),
        Some("hash_mismatch") => t.tr(
            "The displayed YAML signature does not match the host hash. Reload and re-review before approving.",
            "展示内容与主机文件签名不一致，请重新读取后再审阅批准。",
        ),
        Some("stale") => t.tr(
            "This workflow changed since it was last read. Reload to inspect the latest YAML before approving.",
            "工作流内容已更新，之前的审阅已过期。请重新读取最新 YAML 后再批准。",
        ),
        Some("invalid") => t.tr(
            "This workflow has validation errors and cannot be approved until fixed.",
            "工作流存在校验错误，修复前无法批准。",
        ),
        _ => t.tr(
            "Unable to load the complete YAML for review. Reload before approving.",
            "无法完整读取工作流 YAML，请重新读取后再批准。",
        ),
    }
}

pub(super) fn risk_flag_label(flag: &str, t: Theme) -> &'static str {
    match flag {
        "new_tools" => t.tr(
            "Requests new MCP tools or skills",
            "新增了 MCP 工具或技能权限",
        ),
        "review_gate_removed" => t.tr("Removes a human review gate", "移除了人工审核关卡"),
        "remote_host_changed" => t.tr("Changes remote execution host", "变更了远端执行主机"),
        "prompt_changed" => t.tr("Modifies step instructions", "修改了步骤提示词"),
        _ => t.tr("Workflow definition changed", "工作流定义已变更"),
    }
}

pub(super) fn approval_label(approval: &str, t: Theme) -> &'static str {
    match approval {
        "approved" => t.tr("Approved", "已批准"),
        "official" => t.tr("Built-in", "内置"),
        "changed" => t.tr("Changed · needs re-approval", "已修改 · 需重审"),
        _ => t.tr("Pending approval", "待审批"),
    }
}

pub(super) fn source_label(source: &str, t: Theme) -> &'static str {
    match source {
        "user" => t.tr("Local", "本地"),
        "plugin" => t.tr("Plugin", "插件"),
        "community" => t.tr("Marketplace", "市场"),
        "github" => "GitHub",
        "file" => t.tr("Imported", "导入"),
        "agent" => t.tr("Agent", "智能体"),
        "official" => t.tr("Built-in", "内置"),
        _ => t.tr("Library", "工作流库"),
    }
}

pub(super) fn step_mode_label(mode: &str, by: &str, t: Theme) -> &'static str {
    if by == "you" || mode == "input" {
        return t.tr("User input", "人工输入");
    }
    match mode {
        "review" => t.tr("Agent · Review", "智能体 · 审核"),
        "collab" => t.tr("Agent · Collab", "智能体 · 协作"),
        _ => t.tr("Agent · Auto", "智能体 · 自动"),
    }
}

pub(super) fn availability_label(state: Availability, t: Theme) -> &'static str {
    match state {
        Availability::Available => t.tr("Ready", "就绪"),
        Availability::Unchecked => t.tr("Unchecked", "未检查"),
        Availability::AuthRequired => t.tr("Sign in required", "需登录"),
        Availability::Missing => t.tr("Not installed", "未安装"),
        Availability::Unavailable => t.tr("Unavailable", "不可用"),
    }
}

impl Workbench {
    /// Opens the live workflows page under `Page::Marketplace`.
    pub(crate) fn open_live_workflows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.live.is_none() {
            self.navigate(Page::Marketplace, window, cx);
            return;
        }
        self.navigate_subpage(
            Page::Marketplace,
            crate::actions::SubPage::Workflows,
            window,
            cx,
        );
        self.ensure_live_workflows_loaded(cx);
        cx.notify();
    }

    /// Opens the live workflows page from a new session, carrying its selected project and
    /// safely prefilling its draft text without overwriting an existing written task.
    pub(crate) fn open_live_workflows_from_session(
        &mut self,
        project_path: String,
        raw_draft: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_live_workflows(window, cx);
        if self.live.is_none() {
            return;
        }
        if matches!(
            self.live_workflows.mode,
            WorkflowMode::Create | WorkflowMode::Edit(_)
        ) {
            self.live_workflows.stash_active_draft_if_dirty();
            self.live_workflows.mode = WorkflowMode::Browse;
        }
        let sync_inputs = self
            .live_workflows
            .apply_session_launch_context(project_path, raw_draft);
        if sync_inputs && self.live_workflows.inputs.is_some() {
            self.sync_live_workflows_start_inputs(window, cx);
        }
        if matches!(self.live_workflows.mode, WorkflowMode::Start(_)) {
            self.ensure_live_workflows_options_loaded(cx);
        }
        cx.notify();
    }

    /// Command-palette entry for `NewWorkflow` in live mode: enters the YAML creator directly,
    /// restoring and announcing any unsaved draft so work is never lost.
    pub(crate) fn open_live_workflow_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_live_workflows(window, cx);
        if self.live.is_none() {
            return;
        }
        self.open_live_workflow_create(window, cx);
    }

    pub(crate) fn receive_workflows(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() {
            return;
        }
        let active = self.active;
        let fx = self
            .live_workflows
            .apply_response(id, active, token, result);
        if fx.sync_editor_yaml {
            self.sync_live_workflows_editor_input(window, cx);
        }
        if fx.sync_start_inputs {
            self.sync_live_workflows_start_inputs(window, cx);
        }
        if let Some(notice_key) = fx.notice {
            let msg = match notice_key {
                "saved_pending_approval" => self.theme.tr(
                    "Workflow saved. Review the full YAML below and confirm approval before starting tasks.",
                    "工作流已保存。请在下方审阅完整 YAML 并明确确认批准后再启动任务。",
                ),
                "approved" => self.theme.tr(
                    "Workflow approved. You can now review parameters and start tasks.",
                    "工作流已批准。现在可以配置参数并按需启动任务。",
                ),
                "duplicated" => self.theme.tr(
                    "Workflow copied to your local library. Review and approve it before starting tasks.",
                    "已复制工作流到本地库。请先编辑/审阅并批准后再启动任务。",
                ),
                "removed" => self.theme.tr("Workflow removed.", "工作流已移除。"),
                "updated" => self.theme.tr("Workflow updated.", "工作流状态已更新。"),
                "started_in_background" => self.theme.tr(
                    "Workflow task started. Open Tasks to monitor progress.",
                    "工作流任务已启动，可在任务页查看执行进度。",
                ),
                "save_failed" => self.theme.tr(
                    "Failed to save workflow. Your draft was kept.",
                    "保存工作流失败，编辑草稿已保留。",
                ),
                "approve_conflict" => self.theme.tr(
                    "Workflow changed before approval. Reload and review the full YAML again.",
                    "工作流在批准前已变更，请重新读取完整 YAML 后再次审阅。",
                ),
                "start_failed" => self.theme.tr(
                    "Failed to start workflow task.",
                    "启动工作流任务失败。",
                ),
                "mutation_failed" => self.theme.tr(
                    "Workflow action failed.",
                    "工作流操作未能完成。",
                ),
                _ => self.theme.tr("Workflow saved.", "工作流已保存。"),
            };
            if self.live_workflows.bound_row == Some(id) {
                self.live_workflows.action_notice = Some(msg.to_string());
            }
            self.notice(msg, cx);
        }
        if let Some(wf_id) = fx.open_read_for
            && self.active == id
            && self.page == Page::Marketplace
            && self.live_workflows.visible
        {
            self.request_live_workflow_read(wf_id, cx);
        }
        if fx.reload_list && self.page == Page::Marketplace && self.live_workflows.visible {
            self.ensure_live_workflows_loaded(cx);
        }
        if let Some(task_id) = fx.open_task_id
            && self.active == id
        {
            self.open_live_tasks(Some(task_id), window, cx);
            return;
        }
        if fx.changed {
            cx.notify();
        }
    }

    pub(super) fn ensure_live_workflows_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        if self.live_workflows.inputs.is_none() {
            let search = cx.new(|cx| InputState::new(window, cx));
            let yaml = cx.new(|cx| TextareaState::new(window, cx));
            let start_title = cx.new(|cx| InputState::new(window, cx));
            let start_text = cx.new(|cx| TextareaState::new(window, cx));

            let mut subs = Vec::with_capacity(4);
            subs.push(cx.subscribe(&search, |_, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            }));
            subs.push(cx.subscribe(&yaml, |this, entity, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) && !this.live_workflows.syncing_inputs {
                    this.live_workflows.editor_yaml = entity.read(cx).value().to_string();
                    this.live_workflows.editor_dirty = true;
                    this.live_workflows.action_error = None;
                    cx.notify();
                }
            }));
            subs.push(
                cx.subscribe(&start_title, |this, entity, ev: &InputEvent, cx| {
                    if matches!(ev, InputEvent::Change) && !this.live_workflows.syncing_inputs {
                        this.live_workflows.start_draft.title = entity.read(cx).value().to_string();
                        this.live_workflows.start_draft.confirm_open = false;
                        this.live_workflows.action_error = None;
                        cx.notify();
                    }
                }),
            );
            subs.push(
                cx.subscribe(&start_text, |this, entity, ev: &InputEvent, cx| {
                    if matches!(ev, InputEvent::Change) && !this.live_workflows.syncing_inputs {
                        this.live_workflows.start_draft.text = entity.read(cx).value().to_string();
                        this.live_workflows.start_draft.confirm_open = false;
                        this.live_workflows.action_error = None;
                        cx.notify();
                    }
                }),
            );

            self.live_workflows.inputs = Some(WorkflowInputs {
                search,
                yaml,
                start_title,
                start_text,
                last_zh: None,
                _subscriptions: subs,
            });
        }

        if let Some(inputs) = &mut self.live_workflows.inputs
            && inputs.last_zh != Some(t.zh)
        {
            inputs.last_zh = Some(t.zh);
            let search = inputs.search.clone();
            let yaml = inputs.yaml.clone();
            let start_title = inputs.start_title.clone();
            let start_text = inputs.start_text.clone();
            search.update(cx, |s, cx| {
                s.set_placeholder(t.tr("Search workflows…", "搜索工作流…"), window, cx);
            });
            yaml.update(cx, |s, cx| {
                s.set_placeholder(
                    t.tr(
                        "format: 2\nname: My Workflow\nsteps:\n  ...",
                        "format: 2\nname: 我的工作流\nsteps:\n  ...",
                    ),
                    window,
                    cx,
                );
            });
            start_title.update(cx, |s, cx| {
                s.set_placeholder(
                    t.tr("Optional task title", "可选任务标题（留空将自动生成）"),
                    window,
                    cx,
                );
            });
            start_text.update(cx, |s, cx| {
                s.set_placeholder(
                    t.tr(
                        "Describe the requirement or goal for this workflow task…",
                        "输入本次工作流任务的需求说明或目标…",
                    ),
                    window,
                    cx,
                );
            });
        }
    }

    fn sync_live_workflows_editor_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(inputs) = &self.live_workflows.inputs else {
            return;
        };
        let yaml_ent = inputs.yaml.clone();
        let text = self.live_workflows.editor_yaml.clone();
        self.live_workflows.syncing_inputs = true;
        yaml_ent.update(cx, |s, cx| s.set_value(text, window, cx));
        self.live_workflows.syncing_inputs = false;
    }

    fn sync_live_workflows_start_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(inputs) = &self.live_workflows.inputs else {
            return;
        };
        let title_ent = inputs.start_title.clone();
        let text_ent = inputs.start_text.clone();
        let title = self.live_workflows.start_draft.title.clone();
        let text = self.live_workflows.start_draft.text.clone();
        self.live_workflows.syncing_inputs = true;
        title_ent.update(cx, |s, cx| s.set_value(title, window, cx));
        text_ent.update(cx, |s, cx| s.set_value(text, window, cx));
        self.live_workflows.syncing_inputs = false;
    }

    pub(super) fn ensure_live_workflows_loaded(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let active = self.active;
        self.live_workflows.switch_row(active);
        if self.live_workflows.list_pending.is_some() {
            return;
        }
        if !self.live_workflows.dirty
            && (self.live_workflows.loaded || self.live_workflows.load_error.is_some())
        {
            if self.live_workflows.loaded
                && self.live_workflows.read_pending.is_none()
                && self.live_workflows.read_error.is_none()
                && let Some(sel) = self.live_workflows.selected_id.clone()
                && (self.live_workflows.loaded_yaml_for.as_deref() != Some(sel.as_str())
                    || self
                        .live_workflows
                        .review_for(&sel)
                        .is_some_and(|r| r.blocked_reason.as_deref() == Some("stale")))
            {
                self.request_live_workflow_read(sel, cx);
            }
            return;
        }
        self.request_live_workflows_list(cx);
    }

    pub(super) fn request_live_workflows_list(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        self.live_workflows.bound_row = Some(id);
        if let Some(token) = self.send_service("workflows", id, json!({ "action": "list" }), cx) {
            self.live_workflows.list_pending = Some(PendingSlot { id, token });
            self.live_workflows.dirty = false;
            self.live_workflows.load_error = None;
            cx.notify();
        }
    }

    pub(super) fn ensure_live_workflows_options_loaded(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let active = self.active;
        self.live_workflows.switch_row(active);
        if self.live_workflows.options_pending.is_some()
            || self.live_workflows.options_loaded
            || self.live_workflows.options_error.is_some()
        {
            return;
        }
        self.request_live_workflows_options(cx);
    }

    pub(super) fn request_live_workflows_options(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_workflows.is_options_loading()
        {
            return;
        }
        let id = self.active;
        self.live_workflows.bound_row = Some(id);
        if let Some(token) = self.send_service("workflows", id, json!({ "action": "options" }), cx)
        {
            self.live_workflows.options_pending = Some(PendingSlot { id, token });
            self.live_workflows.options_error = None;
            self.live_workflows.start_draft.confirm_open = false;
            cx.notify();
        }
    }

    pub(super) fn leave_live_workflow_submode(&mut self, cx: &mut Context<Self>) {
        self.live_workflows.stash_active_draft_if_dirty();
        self.live_workflows.mode = WorkflowMode::Browse;
        self.live_workflows.action_error = None;
        self.live_workflows.start_draft.confirm_open = false;
        self.live_workflows.confirm_remove_id = None;
        if let Some(review) = &mut self.live_workflows.review {
            review.confirm_open = false;
        }
        cx.notify();
    }

    pub(crate) fn live_workflows_history_detail_id(&self) -> Option<&str> {
        match &self.live_workflows.mode {
            WorkflowMode::Create => None,
            WorkflowMode::Edit(id) | WorkflowMode::Start(id) => Some(id.as_str()),
            WorkflowMode::Browse => self.live_workflows.selected_id.as_deref(),
        }
        .map(str::trim)
        .filter(|id| !id.is_empty())
    }

    pub(crate) fn live_workflows_history_title(&self, workflow_id: &str) -> Option<&str> {
        self.live_workflows
            .workflow_by_id(workflow_id)
            .map(|w| w.name.trim())
            .filter(|s| !s.is_empty())
    }

    pub(crate) fn live_workflows_history_status(
        &self,
        workflow_id: &str,
    ) -> crate::actions::DetailStatus {
        if self.live_workflows.loaded {
            if self.live_workflows.workflow_by_id(workflow_id).is_some() {
                crate::actions::DetailStatus::Available
            } else {
                crate::actions::DetailStatus::Missing
            }
        } else {
            crate::actions::DetailStatus::Unloaded
        }
    }

    pub(crate) fn live_workflows_has_unsaved_draft(&self, target_id: Option<&str>) -> bool {
        if !self.live_workflows.has_active_dirty_draft() {
            return false;
        }
        match &self.live_workflows.mode {
            WorkflowMode::Create => true,
            WorkflowMode::Edit(cur_id) => target_id != Some(cur_id.as_str()),
            WorkflowMode::Browse | WorkflowMode::Start(_) => false,
        }
    }

    pub(crate) fn restore_live_workflow_detail(
        &mut self,
        target_id: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if self.services_ready() {
            self.ensure_live_workflows_loaded(cx);
        }
        match target_id.map(str::trim).filter(|id| !id.is_empty()) {
            Some(workflow_id) => {
                if self.live_workflows.selected_id.as_deref() == Some(workflow_id)
                    || matches!(
                        &self.live_workflows.mode,
                        WorkflowMode::Edit(id) | WorkflowMode::Start(id) if id == workflow_id
                    )
                {
                    self.live_workflows.narrow_detail_open = true;
                    if self.live_workflows.loaded_yaml_for.as_deref() != Some(workflow_id)
                        && self.services_ready()
                    {
                        self.request_live_workflow_read(workflow_id.to_owned(), cx);
                    }
                    return;
                }
                self.apply_live_workflow_selection(workflow_id.to_owned(), cx);
            }
            None => {
                if self.live_workflows.mode != WorkflowMode::Browse {
                    self.live_workflows.mode = WorkflowMode::Browse;
                }
                self.live_workflows.narrow_detail_open = false;
            }
        }
    }

    pub(super) fn select_live_workflow(&mut self, workflow_id: String, cx: &mut Context<Self>) {
        let workflow_id = workflow_id.trim().to_owned();
        if workflow_id.is_empty() {
            return;
        }
        self.record_live_detail_transition(
            Page::Marketplace,
            crate::actions::SubPage::Workflows,
            Some(crate::actions::DetailTarget::Workflow(workflow_id.clone())),
        );
        self.apply_live_workflow_selection(workflow_id, cx);
    }

    fn apply_live_workflow_selection(&mut self, workflow_id: String, cx: &mut Context<Self>) {
        self.live_workflows.stash_active_draft_if_dirty();
        let same = self.live_workflows.selected_id.as_deref() == Some(workflow_id.as_str());
        self.live_workflows.selected_id = Some(workflow_id.clone());
        self.live_workflows.mode = WorkflowMode::Browse;
        self.live_workflows.narrow_detail_open = true;
        self.live_workflows.action_error = None;
        self.live_workflows.action_notice = None;
        self.live_workflows.start_draft.confirm_open = false;
        self.live_workflows.confirm_remove_id = None;
        if let Some(review) = &mut self.live_workflows.review {
            review.confirm_open = false;
        }
        if !same
            || self.live_workflows.loaded_yaml_for.as_deref() != Some(workflow_id.as_str())
            || self
                .live_workflows
                .review_for(&workflow_id)
                .is_none_or(|r| r.blocked_reason.as_deref() == Some("stale"))
        {
            self.live_workflows.loaded_yaml = None;
            self.live_workflows.loaded_yaml_for = None;
            self.live_workflows.read_error = None;
            self.live_workflows.review = None;
            self.request_live_workflow_read(workflow_id, cx);
        }
        cx.notify();
    }

    pub(super) fn request_live_workflow_read(
        &mut self,
        workflow_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "workflows",
            id,
            json!({ "action": "read", "workflowId": workflow_id }),
            cx,
        ) {
            self.live_workflows.read_pending = Some(ReadPending {
                id,
                token,
                workflow_id,
            });
            self.live_workflows.read_error = None;
            cx.notify();
        }
    }

    pub(super) fn open_live_workflow_create(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_live_workflows_inputs(window, cx);
        let notice_key = self.live_workflows.open_or_restore_create_draft();
        self.sync_live_workflows_editor_input(window, cx);
        if let Some(key) = notice_key {
            let msg = match key {
                "draft_kept_active" => self.theme.tr(
                    "Kept your unsaved workflow draft. Save or discard it before starting a blank one.",
                    "已保留当前未保存的工作流草稿，可继续编辑、保存或先放弃草稿。",
                ),
                _ => self.theme.tr(
                    "Restored your unsaved workflow draft.",
                    "已恢复之前未保存的工作流草稿。",
                ),
            };
            self.live_workflows.action_notice = Some(msg.to_string());
            self.notice(msg, cx);
        }
        cx.notify();
    }

    pub(super) fn discard_live_workflow_draft(
        &mut self,
        reset_to_create: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_live_workflows_inputs(window, cx);
        self.live_workflows.stashed_draft = None;
        self.live_workflows.editor_dirty = false;
        self.live_workflows.validation = ValidationReport::default();
        self.live_workflows.action_error = None;
        self.live_workflows.action_notice = None;
        if reset_to_create {
            let template = if self.live_workflows.default_yaml.trim().is_empty() {
                FALLBACK_DEFAULT_YAML.to_string()
            } else {
                self.live_workflows.default_yaml.clone()
            };
            self.live_workflows.mode = WorkflowMode::Create;
            self.live_workflows.editor_yaml = template;
            self.sync_live_workflows_editor_input(window, cx);
        } else {
            self.live_workflows.editor_yaml.clear();
            self.live_workflows.mode = WorkflowMode::Browse;
            self.sync_live_workflows_editor_input(window, cx);
        }
        cx.notify();
    }

    pub(super) fn open_live_workflow_edit(
        &mut self,
        workflow_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(wf) = self.live_workflows.workflow_by_id(&workflow_id) else {
            return;
        };
        if wf.read_only {
            self.live_workflows.action_error = Some("operation_restricted".into());
            cx.notify();
            return;
        }
        self.ensure_live_workflows_inputs(window, cx);
        if self.live_workflows.mode == WorkflowMode::Edit(workflow_id.clone())
            && self.live_workflows.editor_dirty
        {
            self.live_workflows.narrow_detail_open = true;
            cx.notify();
            return;
        }
        self.live_workflows.stash_active_draft_if_dirty();
        if self
            .live_workflows
            .stashed_draft
            .as_ref()
            .is_some_and(|d| d.workflow_id.as_deref() == Some(workflow_id.as_str()))
            && let Some(draft) = self.live_workflows.stashed_draft.take()
        {
            self.live_workflows.mode = WorkflowMode::Edit(workflow_id);
            self.live_workflows.narrow_detail_open = true;
            self.live_workflows.editor_yaml = draft.yaml;
            self.live_workflows.editor_dirty = true;
            self.live_workflows.validation = ValidationReport::default();
            self.live_workflows.action_error = None;
            let msg = self.theme.tr(
                "Restored your unsaved edits for this workflow.",
                "已恢复此工作流未保存的编辑草稿。",
            );
            self.live_workflows.action_notice = Some(msg.to_string());
            self.notice(msg, cx);
            self.sync_live_workflows_editor_input(window, cx);
            cx.notify();
            return;
        }
        let existing_yaml =
            if self.live_workflows.loaded_yaml_for.as_deref() == Some(workflow_id.as_str()) {
                self.live_workflows.loaded_yaml.clone()
            } else {
                None
            };
        self.live_workflows.mode = WorkflowMode::Edit(workflow_id.clone());
        self.live_workflows.narrow_detail_open = true;
        self.live_workflows.editor_yaml = existing_yaml.clone().unwrap_or_default();
        self.live_workflows.editor_dirty = false;
        self.live_workflows.validation = ValidationReport::default();
        self.live_workflows.action_error = None;
        self.live_workflows.action_notice = None;
        self.sync_live_workflows_editor_input(window, cx);
        if existing_yaml.is_none() {
            self.request_live_workflow_read(workflow_id, cx);
        }
        cx.notify();
    }

    pub(super) fn validate_live_workflow_draft(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_workflows.is_validating() {
            return;
        }
        let text = self.live_workflows.editor_yaml.clone();
        if text.trim().is_empty() {
            self.live_workflows.action_error = Some("empty_text".into());
            cx.notify();
            return;
        }
        if text.len() > MAX_YAML_BYTES {
            self.live_workflows.action_error = Some("text_too_long".into());
            cx.notify();
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "workflows",
            id,
            json!({ "action": "validate", "text": text }),
            cx,
        ) {
            self.live_workflows.validate_pending = Some(PendingSlot { id, token });
            self.live_workflows.action_error = None;
            cx.notify();
        }
    }

    pub(super) fn save_live_workflow_draft(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_workflows.is_mutating() {
            return;
        }
        let target_id = match &self.live_workflows.mode {
            WorkflowMode::Create => None,
            WorkflowMode::Edit(id) => Some(id.clone()),
            _ => return,
        };
        let text = self.live_workflows.editor_yaml.clone();
        if text.trim().is_empty() {
            self.live_workflows.action_error = Some("empty_text".into());
            cx.notify();
            return;
        }
        if text.len() > MAX_YAML_BYTES {
            self.live_workflows.action_error = Some("text_too_long".into());
            cx.notify();
            return;
        }
        let mut payload = Map::new();
        payload.insert("action".into(), json!("save"));
        if let Some(ref wf_id) = target_id {
            payload.insert("workflowId".into(), json!(wf_id));
        }
        payload.insert("text".into(), json!(text));
        let id = self.active;
        if let Some(token) = self.send_service("workflows", id, Value::Object(payload), cx) {
            self.live_workflows.action_error = None;
            self.live_workflows.action_notice = None;
            self.live_workflows.mutation_pending = Some(MutationPending {
                id,
                token,
                kind: MutationKind::Save,
            });
            cx.notify();
        }
    }

    pub(super) fn request_live_workflow_approve_confirm(
        &mut self,
        workflow_id: String,
        cx: &mut Context<Self>,
    ) {
        let Some(wf) = self.live_workflows.workflow_by_id(&workflow_id) else {
            self.live_workflows.action_error = Some("not_found".into());
            cx.notify();
            return;
        };
        if !wf.problems.is_empty() {
            self.live_workflows.action_error = Some("yaml_invalid".into());
            cx.notify();
            return;
        }
        let has_full_yaml = self.live_workflows.loaded_yaml_for.as_deref()
            == Some(workflow_id.as_str())
            && self
                .live_workflows
                .loaded_yaml
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty());
        if !has_full_yaml {
            self.live_workflows.action_error = Some("conflict".into());
            self.request_live_workflow_read(workflow_id, cx);
            cx.notify();
            return;
        }
        if let Some(review) = &mut self.live_workflows.review
            && review.workflow_id == workflow_id
            && review.reviewable
            && review.review_hash.is_some()
        {
            review.confirm_open = true;
            self.live_workflows.action_error = None;
            cx.notify();
            return;
        }
        self.live_workflows.action_error = Some("conflict".into());
        cx.notify();
    }

    pub(super) fn confirm_live_workflow_approve(
        &mut self,
        workflow_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_workflows.is_mutating() {
            return;
        }
        let hash = self
            .live_workflows
            .review_for(&workflow_id)
            .filter(|r| r.reviewable && r.confirm_open)
            .and_then(|r| r.review_hash.clone());
        let Some(hash) = hash else {
            self.live_workflows.action_error = Some("conflict".into());
            cx.notify();
            return;
        };
        let id = self.active;
        if let Some(token) = self.send_service(
            "workflows",
            id,
            json!({
                "action": "approve",
                "workflowId": workflow_id,
                "hash": hash,
                "confirmed": true,
            }),
            cx,
        ) {
            self.live_workflows.action_error = None;
            self.live_workflows.action_notice = None;
            self.live_workflows.mutation_pending = Some(MutationPending {
                id,
                token,
                kind: MutationKind::Approve(workflow_id),
            });
            cx.notify();
        }
    }

    pub(super) fn duplicate_live_workflow(&mut self, workflow_id: String, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_workflows.is_mutating() {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "workflows",
            id,
            json!({
                "action": "duplicate",
                "workflowId": workflow_id,
            }),
            cx,
        ) {
            self.live_workflows.action_error = None;
            self.live_workflows.action_notice = None;
            self.live_workflows.confirm_remove_id = None;
            self.live_workflows.mutation_pending = Some(MutationPending {
                id,
                token,
                kind: MutationKind::Duplicate,
            });
            cx.notify();
        }
    }

    pub(super) fn request_live_workflow_remove_confirm(
        &mut self,
        workflow_id: String,
        cx: &mut Context<Self>,
    ) {
        let Some(wf) = self.live_workflows.workflow_by_id(&workflow_id) else {
            return;
        };
        if !wf.removable {
            self.live_workflows.action_error = Some("operation_restricted".into());
            cx.notify();
            return;
        }
        self.live_workflows.action_error = None;
        self.live_workflows.confirm_remove_id = Some(workflow_id);
        cx.notify();
    }

    pub(super) fn confirm_live_workflow_remove(
        &mut self,
        workflow_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_workflows.is_mutating() {
            return;
        }
        if self.live_workflows.confirm_remove_id.as_deref() != Some(workflow_id.as_str()) {
            return;
        }
        let Some(wf) = self.live_workflows.workflow_by_id(&workflow_id) else {
            self.live_workflows.confirm_remove_id = None;
            cx.notify();
            return;
        };
        if !wf.removable {
            self.live_workflows.confirm_remove_id = None;
            self.live_workflows.action_error = Some("operation_restricted".into());
            cx.notify();
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "workflows",
            id,
            json!({
                "action": "remove",
                "workflowId": workflow_id,
                "confirmed": true,
            }),
            cx,
        ) {
            self.live_workflows.action_error = None;
            self.live_workflows.action_notice = None;
            self.live_workflows.mutation_pending = Some(MutationPending {
                id,
                token,
                kind: MutationKind::Remove(workflow_id),
            });
            cx.notify();
        }
    }

    pub(super) fn toggle_live_workflow_enabled(
        &mut self,
        workflow_id: String,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_workflows.is_mutating() {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "workflows",
            id,
            json!({
                "action": "setEnabled",
                "workflowId": workflow_id,
                "enabled": enabled,
            }),
            cx,
        ) {
            self.live_workflows.action_error = None;
            self.live_workflows.mutation_pending = Some(MutationPending {
                id,
                token,
                kind: MutationKind::SetEnabled,
            });
            cx.notify();
        }
    }

    pub(super) fn pin_live_workflow_step(
        &mut self,
        workflow_id: String,
        step_id: String,
        agent_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_workflows.is_mutating() {
            return;
        }
        let pick = match agent_id {
            Some(agent) => json!({ "agentId": agent, "model": Value::Null, "effort": Value::Null }),
            None => Value::Null,
        };
        let id = self.active;
        if let Some(token) = self.send_service(
            "workflows",
            id,
            json!({
                "action": "pin",
                "workflowId": workflow_id,
                "stepId": step_id,
                "pick": pick,
            }),
            cx,
        ) {
            self.live_workflows.action_error = None;
            self.live_workflows.mutation_pending = Some(MutationPending {
                id,
                token,
                kind: MutationKind::Pin,
            });
            cx.notify();
        }
    }

    pub(super) fn open_live_workflow_start(
        &mut self,
        workflow_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(wf) = self.live_workflows.workflow_by_id(&workflow_id) else {
            return;
        };
        if !wf.usable {
            self.live_workflows.action_error = Some("operation_restricted".into());
            cx.notify();
            return;
        }
        self.live_workflows.stash_active_draft_if_dirty();
        self.ensure_live_workflows_inputs(window, cx);
        self.live_workflows.validate_start_project();
        if self.live_workflows.start_draft.agent_id.is_empty() {
            self.live_workflows.start_draft.agent_id =
                self.live_workflows.default_selectable_agent_id();
        }
        self.live_workflows.start_draft.confirm_open = false;
        self.live_workflows.confirm_remove_id = None;
        self.live_workflows.mode = WorkflowMode::Start(workflow_id);
        self.live_workflows.narrow_detail_open = true;
        self.live_workflows.action_error = None;
        self.live_workflows.action_notice = None;
        self.sync_live_workflows_start_inputs(window, cx);
        self.ensure_live_workflows_options_loaded(cx);
        cx.notify();
    }

    pub(super) fn select_live_workflow_start_project(
        &mut self,
        project_path: String,
        cx: &mut Context<Self>,
    ) {
        if self.live_workflows.select_start_project(project_path) {
            cx.notify();
        }
    }

    pub(super) fn resolve_live_workflow_project_conflict_with_incoming(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_workflows.resolve_project_conflict_with_incoming() {
            self.sync_live_workflows_start_inputs(window, cx);
            cx.notify();
        }
    }

    pub(super) fn request_live_workflow_start_confirm(&mut self, cx: &mut Context<Self>) {
        let WorkflowMode::Start(ref wf_id) = self.live_workflows.mode else {
            return;
        };
        if !self.live_workflows.start_options_ready() {
            return;
        }
        let Some(wf) = self.live_workflows.workflow_by_id(wf_id) else {
            self.live_workflows.action_error = Some("not_found".into());
            cx.notify();
            return;
        };
        if !wf.usable {
            self.live_workflows.action_error = Some("operation_restricted".into());
            cx.notify();
            return;
        }
        if let Some(guard) = &self.live_workflows.start_draft.project_guard {
            self.live_workflows.action_error = Some(
                match guard {
                    StartProjectGuard::SwitchConflict { .. } => "project_switch_conflict",
                    StartProjectGuard::Unavailable { .. } => "project_unavailable",
                }
                .into(),
            );
            cx.notify();
            return;
        }
        if !self.live_workflows.selected_project_valid() {
            self.live_workflows.action_error = Some("project_unavailable".into());
            cx.notify();
            return;
        }
        if !self.live_workflows.selected_agent_valid() {
            self.live_workflows.action_error = Some("agent_unavailable".into());
            cx.notify();
            return;
        }
        let req_text = self.live_workflows.start_draft.text.trim();
        if req_text.is_empty() {
            self.live_workflows.action_error = Some("empty_text".into());
            cx.notify();
            return;
        }
        if req_text.chars().count() > MAX_TASK_TEXT_CHARS {
            self.live_workflows.action_error = Some("text_too_long".into());
            cx.notify();
            return;
        }
        if self.live_workflows.start_draft.title.trim().chars().count() > MAX_TASK_TITLE_CHARS {
            self.live_workflows.action_error = Some("text_too_long".into());
            cx.notify();
            return;
        }
        self.live_workflows.action_error = None;
        self.live_workflows.start_draft.confirm_open = true;
        cx.notify();
    }

    pub(super) fn confirm_live_workflow_start(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_workflows.is_mutating() {
            return;
        }
        if !self.live_workflows.start_draft.confirm_open
            || !self.live_workflows.start_options_ready()
        {
            return;
        }
        let WorkflowMode::Start(wf_id) = self.live_workflows.mode.clone() else {
            return;
        };
        let Some(wf) = self.live_workflows.workflow_by_id(&wf_id) else {
            self.live_workflows.action_error = Some("not_found".into());
            self.live_workflows.start_draft.confirm_open = false;
            cx.notify();
            return;
        };
        if !wf.usable {
            self.live_workflows.action_error = Some("operation_restricted".into());
            self.live_workflows.start_draft.confirm_open = false;
            cx.notify();
            return;
        }
        if !self.live_workflows.selected_project_valid() {
            self.live_workflows.action_error = Some(
                if matches!(
                    self.live_workflows.start_draft.project_guard,
                    Some(StartProjectGuard::SwitchConflict { .. })
                ) {
                    "project_switch_conflict"
                } else {
                    "project_unavailable"
                }
                .into(),
            );
            self.live_workflows.start_draft.confirm_open = false;
            cx.notify();
            return;
        }
        if !self.live_workflows.selected_agent_valid() {
            self.live_workflows.action_error = Some("agent_unavailable".into());
            self.live_workflows.start_draft.confirm_open = false;
            cx.notify();
            return;
        }
        let started_project = self.live_workflows.start_draft.project_path.clone();
        let mut payload = Map::new();
        payload.insert("action".into(), json!("start"));
        payload.insert("workflowId".into(), json!(wf_id));
        payload.insert("projectPath".into(), json!(started_project.clone()));
        payload.insert(
            "agentId".into(),
            json!(self.live_workflows.start_draft.agent_id.clone()),
        );
        payload.insert(
            "text".into(),
            json!(self.live_workflows.start_draft.text.trim().to_string()),
        );
        let title = self.live_workflows.start_draft.title.trim().to_string();
        if !title.is_empty() {
            payload.insert("title".into(), json!(title));
        }
        payload.insert("confirmed".into(), json!(true));

        let id = self.active;
        if let Some(token) = self.send_service("workflows", id, Value::Object(payload), cx) {
            self.live_workflows.action_error = None;
            self.live_workflows.mutation_pending = Some(MutationPending {
                id,
                token,
                kind: MutationKind::Start(started_project),
            });
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_snapshot() -> Value {
        json!({
            "action": "list",
            "workflows": [
                {
                    "id": "feature-flow",
                    "name": "Feature Flow",
                    "shortName": "Feature",
                    "description": "Plan and implement.",
                    "when": "For features",
                    "format": 2,
                    "source": "user",
                    "readOnly": false,
                    "removable": true,
                    "pluginName": null,
                    "approval": "approved",
                    "enabled": true,
                    "usable": true,
                    "stepCount": 1,
                    "sendBackLimit": 3,
                    "maxRounds": 20,
                    "maxDurationMinutes": 60,
                    "problems": [],
                    "steps": [
                        {
                            "id": "plan",
                            "name": "Plan",
                            "mode": "review",
                            "by": "agent",
                            "handIn": "document",
                            "youReview": true,
                            "role": null,
                            "hint": null,
                            "outcomes": [{ "name": "Done", "to": [], "end": "done" }],
                            "pin": null
                        }
                    ]
                }
            ],
            "defaultYaml": "format: 2\nname: Demo\nsteps: []\n"
        })
    }

    #[test]
    fn list_response_validates_row_and_token_and_ignores_stale() {
        let mut state = State::default();
        assert!(!state.visible);
        state.bound_row = Some(1);
        state.list_pending = Some(PendingSlot { id: 1, token: 9 });

        // Wrong row ignored.
        let fx = state.apply_response(0, 1, 9, Ok(sample_snapshot()));
        assert!(!fx.changed);
        assert!(!state.loaded);

        // Wrong token ignored.
        let fx = state.apply_response(1, 1, 8, Ok(sample_snapshot()));
        assert!(!fx.changed);
        assert!(!state.loaded);

        // Matching row and token loads snapshot.
        let fx = state.apply_response(1, 1, 9, Ok(sample_snapshot()));
        assert!(fx.changed);
        assert!(state.loaded);
        assert_eq!(state.workflows.len(), 1);
        assert_eq!(state.selected_id.as_deref(), Some("feature-flow"));
        assert_eq!(fx.open_read_for.as_deref(), Some("feature-flow"));
    }

    #[test]
    fn invalid_save_keeps_editor_draft_and_surfaces_problems() {
        let mut state = State {
            bound_row: Some(0),
            mode: WorkflowMode::Create,
            editor_yaml: "format: 2\nname: Draft\nsteps: []\n".into(),
            editor_dirty: true,
            mutation_pending: Some(MutationPending {
                id: 0,
                token: 12,
                kind: MutationKind::Save,
            }),
            ..Default::default()
        };

        let fx = state.apply_response(
            0,
            0,
            12,
            Ok(json!({
                "action": "save",
                "saved": false,
                "workflow": null,
                "text": null,
                "syntaxError": null,
                "problems": [{ "at": "steps", "message": "steps must not be empty" }]
            })),
        );
        assert!(fx.changed);
        assert_eq!(state.mode, WorkflowMode::Create);
        assert_eq!(state.editor_yaml, "format: 2\nname: Draft\nsteps: []\n");
        assert!(state.editor_dirty);
        assert_eq!(state.action_error.as_deref(), Some("yaml_invalid"));
        assert_eq!(state.validation.problems.len(), 1);
    }

    #[test]
    fn unsaved_draft_is_preserved_and_restored_on_new_workflow_command() {
        let mut state = State {
            mode: WorkflowMode::Edit("feature-flow".into()),
            editor_yaml: "format: 2\nname: Unsaved Work\n".into(),
            editor_dirty: true,
            ..Default::default()
        };

        // Triggering NewWorkflow while editing keeps the active dirty draft untouched.
        assert_eq!(
            state.open_or_restore_create_draft(),
            Some("draft_kept_active")
        );
        assert_eq!(state.mode, WorkflowMode::Edit("feature-flow".into()));
        assert_eq!(state.editor_yaml, "format: 2\nname: Unsaved Work\n");

        // Leaving editor stashes the draft; invoking NewWorkflow restores it with a notice.
        state.stash_active_draft_if_dirty();
        state.mode = WorkflowMode::Browse;
        state.editor_yaml.clear();
        state.editor_dirty = false;
        assert_eq!(state.open_or_restore_create_draft(), Some("draft_restored"));
        assert_eq!(state.mode, WorkflowMode::Edit("feature-flow".into()));
        assert_eq!(state.editor_yaml, "format: 2\nname: Unsaved Work\n");
        assert!(state.editor_dirty);
    }

    #[test]
    fn approval_conflict_and_changed_event_invalidate_review_and_retrigger_read() {
        let mut state = State {
            bound_row: Some(0),
            review: Some(ReviewSnapshot {
                workflow_id: "ship-feature".into(),
                review_hash: Some("a".repeat(64)),
                reviewable: true,
                blocked_reason: None,
                summary: WireReviewSummary::default(),
                confirm_open: true,
            }),
            mutation_pending: Some(MutationPending {
                id: 0,
                token: 31,
                kind: MutationKind::Approve("ship-feature".into()),
            }),
            ..Default::default()
        };

        let fx = state.apply_response(0, 0, 31, Err("conflict".into()));
        assert!(fx.changed);
        assert_eq!(fx.open_read_for.as_deref(), Some("ship-feature"));
        assert_eq!(state.action_error.as_deref(), Some("conflict"));
        let rev = state
            .review
            .as_ref()
            .expect("review snapshot kept as stale");
        assert!(!rev.reviewable);
        assert!(rev.review_hash.is_none());
        assert!(!rev.confirm_open);
        assert_eq!(rev.blocked_reason.as_deref(), Some("stale"));
    }

    #[test]
    fn truncated_read_blocks_approval_and_clears_hash() {
        let mut state = State {
            bound_row: Some(0),
            read_pending: Some(ReadPending {
                id: 0,
                token: 41,
                workflow_id: "feature-flow".into(),
            }),
            ..Default::default()
        };
        let fx = state.apply_response(
            0,
            0,
            41,
            Ok(json!({
                "action": "read",
                "workflow": {
                    "id": "feature-flow",
                    "name": "Feature Flow",
                    "shortName": null,
                    "description": "",
                    "when": null,
                    "format": 2,
                    "source": "user",
                    "readOnly": false,
                    "removable": true,
                    "pluginName": null,
                    "approval": "pending",
                    "enabled": true,
                    "usable": false,
                    "stepCount": 1,
                    "sendBackLimit": null,
                    "maxRounds": null,
                    "maxDurationMinutes": null,
                    "problems": [],
                    "steps": []
                },
                "text": null,
                "reviewHash": null,
                "reviewable": false,
                "reviewBlockedReason": "truncated",
                "reviewSummary": {}
            })),
        );
        assert!(fx.changed);
        let rev = state.review_for("feature-flow").expect("review stored");
        assert!(!rev.reviewable);
        assert!(rev.review_hash.is_none());
        assert_eq!(rev.blocked_reason.as_deref(), Some("truncated"));
    }

    #[test]
    fn start_success_clears_draft_closes_view_and_requests_open_live_tasks() {
        let mut state = State {
            visible: true,
            bound_row: Some(0),
            mode: WorkflowMode::Start("feature-flow".into()),
            start_draft: StartDraft {
                project_path: "/repo/kettu".into(),
                project_guard: None,
                agent_id: "codex".into(),
                title: "My Task".into(),
                text: "Ship feature".into(),
                confirm_open: true,
            },
            mutation_pending: Some(MutationPending {
                id: 0,
                token: 21,
                kind: MutationKind::Start("/repo/kettu".into()),
            }),
            ..Default::default()
        };

        let fx = state.apply_response(
            0,
            0,
            21,
            Ok(json!({
                "action": "start",
                "taskId": "t-0123456789ab",
                "workflowId": "feature-flow",
                "title": "My Task",
                "status": "running"
            })),
        );
        assert!(fx.changed);
        assert_eq!(fx.open_task_id.as_deref(), Some("t-0123456789ab"));
        assert!(state.visible);
        assert_eq!(state.mode, WorkflowMode::Browse);
        assert!(state.start_draft.text.is_empty());
        assert!(!state.start_draft.confirm_open);
    }

    #[test]
    fn changed_push_event_marks_dirty_for_reload_and_stales_review() {
        let mut state = State {
            loaded: true,
            review: Some(ReviewSnapshot {
                workflow_id: "feature-flow".into(),
                review_hash: Some("b".repeat(64)),
                reviewable: true,
                blocked_reason: None,
                summary: WireReviewSummary::default(),
                confirm_open: true,
            }),
            ..Default::default()
        };
        let fx = state.apply_response(0, 0, 0, Ok(json!({ "event": "changed" })));
        assert!(fx.changed);
        assert!(fx.reload_list);
        assert!(state.dirty);
        let rev = state.review.as_ref().expect("review kept as stale");
        assert!(!rev.reviewable);
        assert!(rev.review_hash.is_none());
        assert!(!rev.confirm_open);
    }

    #[test]
    fn list_loads_without_options_and_start_stays_gated_until_options_succeed() {
        let mut state = State {
            bound_row: Some(0),
            list_pending: Some(PendingSlot { id: 0, token: 5 }),
            ..Default::default()
        };
        let fx = state.apply_response(0, 0, 5, Ok(sample_snapshot()));
        assert!(fx.changed);
        assert!(state.loaded);
        assert!(!state.options_loaded);
        assert!(!state.start_options_ready());

        // Options failure surfaces error without fake defaults and keeps start disabled.
        state.options_pending = Some(PendingSlot { id: 0, token: 6 });
        let fx = state.apply_response(0, 0, 6, Err("request_failed".into()));
        assert!(fx.changed);
        assert!(!state.options_loaded);
        assert_eq!(state.options_error.as_deref(), Some("request_failed"));
        assert!(state.agents.is_empty());
        assert!(state.projects.is_empty());
        assert!(!state.start_options_ready());

        // Retry success populates real agents/projects without auto-picking project A.
        state.options_pending = Some(PendingSlot { id: 0, token: 7 });
        let fx = state.apply_response(
            0,
            0,
            7,
            Ok(json!({
                "action": "options",
                "agents": [
                    { "id": "codex", "name": "Codex", "state": "available" },
                    { "id": "claude-code", "name": "Claude Code", "state": "auth_required" }
                ],
                "projects": [
                    { "path": "/repo/project-a", "name": "Project A", "missing": false },
                    { "path": "/repo/project-b", "name": "Project B", "missing": false }
                ]
            })),
        );
        assert!(fx.changed);
        assert!(state.start_options_ready());
        assert!(state.start_draft.project_path.is_empty());
        assert!(!state.start_ready_to_confirm());
        assert_eq!(state.start_draft.agent_id, "codex");

        // Explicit project selection unlocks start readiness and survives subsequent refreshes.
        assert!(state.select_start_project("/repo/project-b".into()));
        assert!(state.start_ready_to_confirm());
        state.options_pending = Some(PendingSlot { id: 0, token: 8 });
        let _ = state.apply_response(
            0,
            0,
            8,
            Ok(json!({
                "action": "options",
                "agents": [{ "id": "codex", "name": "Codex", "state": "available" }],
                "projects": [
                    { "path": "/repo/project-a", "name": "Project A", "missing": false },
                    { "path": "/repo/project-b", "name": "Project B", "missing": false }
                ]
            })),
        );
        assert_eq!(state.start_draft.project_path, "/repo/project-b");
        assert!(state.start_ready_to_confirm());
    }

    #[test]
    fn session_handoff_carries_project_b_and_draft_without_falling_back_to_project_a() {
        let mut state = State {
            bound_row: Some(0),
            ..Default::default()
        };
        let synced = state.apply_session_launch_context(
            "/repo/project-b".into(),
            "  Add regression tests for auth  ".into(),
        );
        assert!(synced);
        assert_eq!(state.start_draft.project_path, "/repo/project-b");
        assert_eq!(state.start_draft.text, "Add regression tests for auth");
        assert!(state.start_draft.project_guard.is_none());

        state.options_pending = Some(PendingSlot { id: 0, token: 11 });
        let fx = state.apply_response(
            0,
            0,
            11,
            Ok(json!({
                "action": "options",
                "agents": [{ "id": "codex", "name": "Codex", "state": "available" }],
                "projects": [
                    { "path": "/repo/project-a", "name": "Project A", "missing": false },
                    { "path": "/repo/project-b", "name": "Project B", "missing": false }
                ]
            })),
        );
        assert!(fx.changed);
        assert_eq!(state.start_draft.project_path, "/repo/project-b");
        assert!(state.start_draft.project_guard.is_none());
        assert!(state.start_ready_to_confirm());
    }

    #[test]
    fn missing_session_project_blocks_start_and_requires_explicit_reselection() {
        let mut state = State {
            bound_row: Some(0),
            ..Default::default()
        };
        state.apply_session_launch_context("/repo/project-b".into(), "Ship parser fix".into());
        state.start_draft.confirm_open = true;

        state.options_pending = Some(PendingSlot { id: 0, token: 15 });
        let _ = state.apply_response(
            0,
            0,
            15,
            Ok(json!({
                "action": "options",
                "agents": [{ "id": "codex", "name": "Codex", "state": "available" }],
                "projects": [
                    { "path": "/repo/project-a", "name": "Project A", "missing": false },
                    { "path": "/repo/project-b", "name": "Project B", "missing": true }
                ]
            })),
        );
        assert!(state.start_draft.project_path.is_empty());
        assert!(!state.start_draft.confirm_open);
        assert_eq!(state.start_draft.text, "Ship parser fix");
        assert_eq!(
            state.start_draft.project_guard,
            Some(StartProjectGuard::Unavailable {
                path: "/repo/project-b".into(),
            })
        );
        assert!(!state.start_ready_to_confirm());

        // Selecting a missing project is rejected; selecting an active project clears the guard.
        assert!(!state.select_start_project("/repo/project-b".into()));
        assert!(state.select_start_project("/repo/project-a".into()));
        assert!(state.start_draft.project_guard.is_none());
        assert_eq!(state.start_draft.project_path, "/repo/project-a");
        assert!(state.start_ready_to_confirm());
    }

    #[test]
    fn switching_project_with_written_task_preserves_draft_and_blocks_until_resolved() {
        let mut state = State {
            bound_row: Some(0),
            options_loaded: true,
            agents: vec![WireWorkflowAgent {
                id: "codex".into(),
                name: "Codex".into(),
                state: Availability::Available,
            }],
            projects: vec![
                WireWorkflowProject {
                    path: "/repo/project-a".into(),
                    name: "Project A".into(),
                    missing: false,
                },
                WireWorkflowProject {
                    path: "/repo/project-b".into(),
                    name: "Project B".into(),
                    missing: false,
                },
            ],
            start_draft: StartDraft {
                project_path: "/repo/project-a".into(),
                project_guard: None,
                agent_id: "codex".into(),
                title: "Release notes".into(),
                text: "Draft changelog for A".into(),
                confirm_open: true,
            },
            ..Default::default()
        };

        let synced =
            state.apply_session_launch_context("/repo/project-b".into(), "Refactor B login".into());
        assert!(!synced);
        // Existing written task is preserved and never silently moved to Project B.
        assert_eq!(state.start_draft.project_path, "/repo/project-a");
        assert_eq!(state.start_draft.title, "Release notes");
        assert_eq!(state.start_draft.text, "Draft changelog for A");
        assert!(!state.start_draft.confirm_open);
        assert!(!state.start_ready_to_confirm());
        assert_eq!(
            state.start_draft.project_guard,
            Some(StartProjectGuard::SwitchConflict {
                existing_path: "/repo/project-a".into(),
                incoming_path: "/repo/project-b".into(),
                incoming_draft_text: Some("Refactor B login".into()),
            })
        );

        // User can explicitly switch to the incoming project & session draft.
        assert!(state.resolve_project_conflict_with_incoming());
        assert_eq!(state.start_draft.project_path, "/repo/project-b");
        assert!(state.start_draft.title.is_empty());
        assert_eq!(state.start_draft.text, "Refactor B login");
        assert!(state.start_draft.project_guard.is_none());
        assert!(state.start_ready_to_confirm());
    }

    #[test]
    fn a_to_b_to_a_releases_in_flight_list_options_validate_and_keeps_draft() {
        let mut state = State {
            bound_row: Some(0),
            mode: WorkflowMode::Create,
            editor_yaml: "format: 2\nname: Unsaved Draft\n".into(),
            editor_dirty: true,
            list_pending: Some(PendingSlot { id: 0, token: 1 }),
            options_pending: Some(PendingSlot { id: 0, token: 2 }),
            validate_pending: Some(PendingSlot { id: 0, token: 3 }),
            ..Default::default()
        };

        // User clicked row B (active = 1) while A's (id = 0) requests were in flight.
        let fx_list = state.apply_response(0, 1, 1, Ok(sample_snapshot()));
        assert!(fx_list.changed);
        assert!(!state.is_list_loading());
        assert!(state.loaded);
        assert!(fx_list.open_read_for.is_none());
        assert_eq!(state.editor_yaml, "format: 2\nname: Unsaved Draft\n");
        assert!(state.editor_dirty);

        let fx_opts = state.apply_response(0, 1, 2, Err("request_failed".into()));
        assert!(fx_opts.changed);
        assert!(!state.is_options_loading());
        assert_eq!(state.options_error.as_deref(), Some("request_failed"));
        assert_eq!(state.editor_yaml, "format: 2\nname: Unsaved Draft\n");
        assert!(state.editor_dirty);

        let fx_val = state.apply_response(0, 1, 3, Err("request_failed".into()));
        assert!(fx_val.changed);
        assert!(!state.is_validating());
        assert_eq!(state.action_error.as_deref(), Some("request_failed"));
        assert_eq!(state.editor_yaml, "format: 2\nname: Unsaved Draft\n");
        assert!(state.editor_dirty);

        // Switching back to row A finds all pending slots released and draft intact.
        state.switch_row(0);
        assert!(!state.is_list_loading());
        assert!(!state.is_options_loading());
        assert!(!state.is_validating());
        assert!(state.loaded);
        assert_eq!(state.editor_yaml, "format: 2\nname: Unsaved Draft\n");
    }

    #[test]
    fn off_row_save_approve_start_give_feedback_without_opening_a_target_on_b() {
        let mut state = State {
            bound_row: Some(0),
            mode: WorkflowMode::Start("feature-flow".into()),
            editor_yaml: "format: 2\nname: Draft\n".into(),
            editor_dirty: true,
            start_draft: StartDraft {
                project_path: "/repo/project-a".into(),
                project_guard: None,
                agent_id: "codex".into(),
                title: "Ship A".into(),
                text: "Run A workflow".into(),
                confirm_open: true,
            },
            mutation_pending: Some(MutationPending {
                id: 0,
                token: 30,
                kind: MutationKind::Start("/repo/project-a".into()),
            }),
            ..Default::default()
        };

        // A's Start settles while active row is B (1): releases pending, gives notice, never opens on B.
        let fx_start = state.apply_response(
            0,
            1,
            30,
            Ok(json!({
                "action": "start",
                "taskId": "t-a-001",
                "workflowId": "feature-flow",
                "title": "Ship A",
                "status": "running"
            })),
        );
        assert!(fx_start.changed);
        assert!(!state.is_mutating());
        assert!(fx_start.open_task_id.is_none());
        assert_eq!(fx_start.notice, Some("started_in_background"));
        assert!(state.start_draft.text.is_empty());
        assert_eq!(state.start_draft.project_path, "/repo/project-a");

        // A's Save fails while active row is B (1): releases pending, preserves editor draft, gives feedback.
        state.mutation_pending = Some(MutationPending {
            id: 0,
            token: 31,
            kind: MutationKind::Save,
        });
        let fx_save_err = state.apply_response(0, 1, 31, Err("request_failed".into()));
        assert!(fx_save_err.changed);
        assert!(!state.is_mutating());
        assert_eq!(fx_save_err.notice, Some("save_failed"));
        assert_eq!(state.editor_yaml, "format: 2\nname: Draft\n");
        assert!(state.editor_dirty);

        // A's Approve succeeds while active row is B (1): gives feedback, does not trigger read on B.
        state.mutation_pending = Some(MutationPending {
            id: 0,
            token: 32,
            kind: MutationKind::Approve("feature-flow".into()),
        });
        let fx_approve = state.apply_response(
            0,
            1,
            32,
            Ok(json!({
                "action": "approve",
                "workflow": sample_snapshot()["workflows"][0],
                "refreshed": true,
                "workflows": sample_snapshot()["workflows"],
                "defaultYaml": "format: 2\nname: Demo\nsteps: []\n"
            })),
        );
        assert!(fx_approve.changed);
        assert!(!state.is_mutating());
        assert_eq!(fx_approve.notice, Some("approved"));
        assert!(fx_approve.open_read_for.is_none());
    }

    #[test]
    fn late_a_responses_after_switch_to_b_never_clear_b_pending_or_cross_project_draft() {
        let mut state = State {
            bound_row: Some(0),
            list_pending: Some(PendingSlot { id: 0, token: 10 }),
            options_pending: Some(PendingSlot { id: 0, token: 11 }),
            mutation_pending: Some(MutationPending {
                id: 0,
                token: 12,
                kind: MutationKind::Start("/repo/project-a".into()),
            }),
            ..Default::default()
        };

        // User opens Workflows on row B (1), sets up Project B's task draft, and issues B's requests.
        state.switch_row(1);
        assert!(!state.is_mutating());
        assert!(
            state
                .apply_session_launch_context("/repo/project-b".into(), "Work on Project B".into())
        );
        state.list_pending = Some(PendingSlot { id: 1, token: 20 });
        state.options_pending = Some(PendingSlot { id: 1, token: 21 });
        state.mutation_pending = Some(MutationPending {
            id: 1,
            token: 22,
            kind: MutationKind::Save,
        });

        // Late list/options from A (0) must be ignored and must never clear B's newer pending slots.
        let fx_old_list = state.apply_response(0, 1, 10, Ok(sample_snapshot()));
        assert!(!fx_old_list.changed);
        assert_eq!(state.list_pending, Some(PendingSlot { id: 1, token: 20 }));

        let fx_old_opts = state.apply_response(0, 1, 11, Err("request_failed".into()));
        assert!(!fx_old_opts.changed);
        assert_eq!(
            state.options_pending,
            Some(PendingSlot { id: 1, token: 21 })
        );

        // Late detached Start from A (0) emits background feedback without clearing B's pending or Project B draft.
        let fx_old_start = state.apply_response(
            0,
            1,
            12,
            Ok(json!({
                "action": "start",
                "taskId": "t-a-late",
                "workflowId": "feature-flow",
                "title": "Old A Task",
                "status": "running"
            })),
        );
        assert!(fx_old_start.changed);
        assert!(fx_old_start.open_task_id.is_none());
        assert_eq!(fx_old_start.notice, Some("started_in_background"));
        assert_eq!(
            state.mutation_pending,
            Some(MutationPending {
                id: 1,
                token: 22,
                kind: MutationKind::Save,
            })
        );
        assert_eq!(state.start_draft.project_path, "/repo/project-b");
        assert_eq!(state.start_draft.text, "Work on Project B");
    }
}
