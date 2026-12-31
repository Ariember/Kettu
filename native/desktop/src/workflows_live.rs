//! Live workflows state, host service responses, validation, approval review, and actions for GPUI `--live`.
mod view;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use gpui::{
    AppContext as _, ClipboardItem, Context, Entity, PathPromptOptions, Subscription, Window,
};
use gpui_component::input::{InputEvent, InputState, TextareaState};
use serde::{Deserialize, Deserializer};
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
pub(crate) struct WireWorkflowStep {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) mode: String,
    pub(crate) by: String,
    pub(crate) hand_in: String,
    #[serde(default)]
    pub(crate) you_review: bool,
    pub(super) role: Option<String>,
    pub(super) hint: Option<String>,
    #[serde(default)]
    pub(super) outcomes: Vec<WireWorkflowOutcome>,
    pub(super) pin: Option<WireStepPin>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireAstOutcome {
    pub(super) name: String,
    #[serde(default)]
    pub(super) to: Vec<String>,
    #[serde(default)]
    pub(super) end: Option<String>,
    #[serde(default)]
    pub(super) limit: Option<u32>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireAstTools {
    #[serde(default)]
    pub(super) mcp: Vec<String>,
    #[serde(default)]
    pub(super) skills: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireAstStep {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) mode: String,
    pub(super) output: String,
    #[serde(default)]
    pub(super) prompt: String,
    #[serde(default)]
    pub(super) role: String,
    #[serde(default)]
    pub(super) host: String,
    #[serde(default)]
    pub(super) project: String,
    #[serde(default)]
    pub(super) hint: String,
    #[serde(default)]
    pub(super) you_review: bool,
    #[serde(default)]
    pub(super) tools: WireAstTools,
    #[serde(default)]
    pub(super) outcomes: Vec<WireAstOutcome>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireAstMeta {
    #[serde(default)]
    pub(super) name: String,
    #[serde(default)]
    pub(super) short_name: String,
    #[serde(default)]
    pub(super) description: String,
    #[serde(default)]
    pub(super) when: String,
    #[serde(default)]
    pub(super) send_back_limit: u32,
    #[serde(default)]
    pub(super) max_rounds: Option<u32>,
    #[serde(default)]
    pub(super) max_duration_minutes: Option<u32>,
    #[serde(default)]
    pub(super) locales_count: usize,
    #[serde(default)]
    pub(super) has_comments: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum YamlDiffKind {
    Context,
    Removed,
    Added,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct YamlDiffLine {
    pub(super) kind: YamlDiffKind,
    pub(super) old_line: Option<usize>,
    pub(super) new_line: Option<usize>,
    pub(super) text: String,
}

/// Computes a bounded LCS line diff between two YAML texts for approval/update review.
pub(super) fn compute_yaml_diff_lines(before: &str, after: &str) -> Vec<YamlDiffLine> {
    let a: Vec<&str> = before.lines().collect();
    let b: Vec<&str> = after.lines().collect();
    let n = a.len();
    let m = b.len();
    if n == 0 && m == 0 {
        return Vec::new();
    }
    // Keep DP table strictly bounded so very large files never block the UI thread.
    if n.saturating_mul(m) > 200_000 {
        let mut out = Vec::with_capacity(n + m);
        for (i, line) in a.iter().enumerate() {
            out.push(YamlDiffLine {
                kind: YamlDiffKind::Removed,
                old_line: Some(i + 1),
                new_line: None,
                text: (*line).to_owned(),
            });
        }
        for (j, line) in b.iter().enumerate() {
            out.push(YamlDiffLine {
                kind: YamlDiffKind::Added,
                old_line: None,
                new_line: Some(j + 1),
                text: (*line).to_owned(),
            });
        }
        return out;
    }
    let cols = m + 1;
    let mut dp = vec![0u32; (n + 1) * cols];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i * cols + j] = if a[i] == b[j] {
                dp[(i + 1) * cols + (j + 1)] + 1
            } else {
                dp[(i + 1) * cols + j].max(dp[i * cols + (j + 1)])
            };
        }
    }
    let mut out = Vec::with_capacity(n + m);
    let (mut i, mut j) = (0usize, 0usize);
    while i < n && j < m {
        if a[i] == b[j] {
            out.push(YamlDiffLine {
                kind: YamlDiffKind::Context,
                old_line: Some(i + 1),
                new_line: Some(j + 1),
                text: a[i].to_owned(),
            });
            i += 1;
            j += 1;
        } else if dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)] {
            out.push(YamlDiffLine {
                kind: YamlDiffKind::Removed,
                old_line: Some(i + 1),
                new_line: None,
                text: a[i].to_owned(),
            });
            i += 1;
        } else {
            out.push(YamlDiffLine {
                kind: YamlDiffKind::Added,
                old_line: None,
                new_line: Some(j + 1),
                text: b[j].to_owned(),
            });
            j += 1;
        }
    }
    while i < n {
        out.push(YamlDiffLine {
            kind: YamlDiffKind::Removed,
            old_line: Some(i + 1),
            new_line: None,
            text: a[i].to_owned(),
        });
        i += 1;
    }
    while j < m {
        out.push(YamlDiffLine {
            kind: YamlDiffKind::Added,
            old_line: None,
            new_line: Some(j + 1),
            text: b[j].to_owned(),
        });
        j += 1;
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DagStage {
    pub(super) step_indices: Vec<usize>,
}

/// Groups workflow AST steps into topological DAG layers (parallel fan-outs share a stage),
/// ignoring back-edges (`target_idx <= src_idx`) so cycles stay acyclic for visual layout.
pub(super) fn compute_workflow_dag_stages(steps: &[WireAstStep]) -> Vec<DagStage> {
    if steps.is_empty() {
        return Vec::new();
    }
    let index_by_id: HashMap<&str, usize> = steps
        .iter()
        .enumerate()
        .map(|(i, s)| (s.id.as_str(), i))
        .collect();
    let mut layer = vec![0usize; steps.len()];
    for (src_idx, step) in steps.iter().enumerate() {
        let mut forward_targets: Vec<usize> = Vec::new();
        for outcome in &step.outcomes {
            for target_id in &outcome.to {
                if let Some(&dst_idx) = index_by_id.get(target_id.as_str())
                    && dst_idx > src_idx
                    && !forward_targets.contains(&dst_idx)
                {
                    forward_targets.push(dst_idx);
                }
            }
        }
        for dst_idx in forward_targets {
            let candidate = layer[src_idx] + 1;
            if candidate > layer[dst_idx] {
                layer[dst_idx] = candidate;
            }
        }
    }
    let max_layer = layer.iter().copied().max().unwrap_or(0);
    let mut stages: Vec<DagStage> = (0..=max_layer)
        .map(|_| DagStage {
            step_indices: Vec::new(),
        })
        .collect();
    for (idx, l) in layer.into_iter().enumerate() {
        stages[l].step_indices.push(idx);
    }
    stages.retain(|s| !s.step_indices.is_empty());
    stages
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WirePendingVersionSummary {
    pub(super) hash: String,
    #[serde(default)]
    pub(super) version: Option<String>,
    #[serde(default)]
    pub(super) edited: bool,
    #[serde(default)]
    pub(super) keepable: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WirePendingVersionRead {
    pub(super) hash: String,
    #[serde(default)]
    pub(super) version: Option<String>,
    #[serde(default)]
    pub(super) edited: bool,
    #[serde(default)]
    pub(super) keepable: bool,
    #[serde(default)]
    pub(super) text: Option<String>,
    #[serde(default)]
    pub(super) reviewable: bool,
    #[serde(default)]
    pub(super) review_blocked_reason: Option<String>,
    #[serde(default)]
    pub(super) problems: Vec<WireWorkflowProblem>,
    #[serde(default)]
    pub(super) step_count: usize,
    #[serde(default)]
    pub(super) diff_summary: Option<WireReviewSummary>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireCommunityWorkflowPreview {
    pub(super) name: String,
    #[serde(default)]
    pub(super) short_name: Option<String>,
    #[serde(default)]
    pub(super) description: String,
    #[serde(default)]
    pub(super) when: Option<String>,
    #[serde(default)]
    pub(super) step_count: usize,
    #[serde(default)]
    pub(super) send_back_limit: Option<u64>,
    #[serde(default)]
    pub(super) max_rounds: Option<u64>,
    #[serde(default)]
    pub(super) max_duration_minutes: Option<u64>,
    #[serde(default)]
    pub(super) steps: Vec<WireWorkflowStep>,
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
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct CommunityWorkflowView {
    pub(super) listing_id: String,
    pub(super) loading: bool,
    pub(super) error: Option<String>,
    pub(super) version: Option<String>,
    pub(super) problem: Option<String>,
    pub(super) workflow: Option<WireCommunityWorkflowPreview>,
    pub(super) installed_workflow_id: Option<String>,
    pub(super) installed_version: Option<String>,
    pub(super) taken_down: bool,
}

fn deserialize_workflow_source<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let value = String::deserialize(deserializer)?;
    match value.as_str() {
        "user" | "community" | "github" | "file" | "agent" | "official" => Ok(value),
        _ => Err(serde::de::Error::custom("unsupported workflow source")),
    }
}

fn deserialize_workflow_origin_kind<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<String>::deserialize(deserializer)?;
    match value.as_deref() {
        None | Some("github" | "file" | "agent" | "community") => Ok(value),
        _ => Err(serde::de::Error::custom("unsupported workflow origin")),
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireWorkflowItem {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) short_name: Option<String>,
    #[serde(default)]
    pub(crate) description: String,
    pub(crate) when: Option<String>,
    pub(super) format: Option<i64>,
    #[serde(deserialize_with = "deserialize_workflow_source")]
    pub(super) source: String,
    #[serde(default, deserialize_with = "deserialize_workflow_origin_kind")]
    pub(super) origin_kind: Option<String>,
    #[serde(default)]
    pub(super) community_listing_id: Option<String>,
    #[serde(default)]
    pub(super) community_handle: Option<String>,
    #[serde(default)]
    pub(super) community_version: Option<String>,
    #[serde(default)]
    pub(super) github_url: Option<String>,
    #[serde(default)]
    pub(super) file_name: Option<String>,
    #[serde(default)]
    pub(crate) read_only: bool,
    #[serde(default)]
    pub(super) removable: bool,
    #[serde(default)]
    pub(super) hash: Option<String>,
    pub(super) approval: String,
    #[serde(default = "default_true")]
    pub(super) enabled: bool,
    #[serde(default)]
    pub(crate) usable: bool,
    #[serde(default)]
    pub(super) edited: bool,
    #[serde(default)]
    pub(super) kept: bool,
    #[serde(default)]
    pub(super) pending: Option<WirePendingVersionSummary>,
    #[serde(default)]
    pub(crate) step_count: usize,
    pub(super) send_back_limit: Option<u64>,
    pub(super) max_rounds: Option<u64>,
    pub(super) max_duration_minutes: Option<u64>,
    #[serde(default)]
    pub(super) problems: Vec<WireWorkflowProblem>,
    #[serde(default)]
    pub(crate) steps: Vec<WireWorkflowStep>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireRoleCheckStep {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) host: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireMissingRole {
    pub(crate) role: String,
    #[serde(default)]
    pub(crate) steps: Vec<WireRoleCheckStep>,
    #[serde(default)]
    pub(crate) same_name_agent: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireUncheckedRoles {
    #[serde(default)]
    pub(crate) host: Option<String>,
    pub(crate) why: String,
    #[serde(default)]
    pub(crate) steps: Vec<WireRoleCheckStep>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RoleCheckReport {
    pub(crate) workflow_id: String,
    pub(crate) missing: Vec<WireMissingRole>,
    pub(crate) unchecked: Vec<WireUncheckedRoles>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct UndoApproveNotice {
    pub(super) workflow_id: String,
    pub(super) copy_id: String,
    pub(super) name: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireWorkflowSuggestion {
    pub(crate) id: String,
    pub(crate) session_id: String,
    pub(crate) purpose: String,
    pub(crate) workflow_name: String,
    #[serde(default)]
    pub(crate) workflow_description: String,
    #[serde(default)]
    pub(crate) step_count: usize,
    pub(crate) approves: bool,
    #[serde(default)]
    pub(crate) task: String,
    pub(crate) agent_id: String,
    pub(crate) answer_kind: String,
    #[serde(default)]
    pub(crate) started_task_id: Option<String>,
    #[serde(default)]
    pub(crate) saved_workflow_id: Option<String>,
    #[serde(default)]
    pub(crate) revoked_reason: Option<String>,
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
    #[serde(default)]
    pub(super) pins_kept: Vec<String>,
    #[serde(default)]
    pub(super) pins_dropped: Vec<String>,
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
    Add,
    Community(String),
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
    pub(super) approved_text: Option<String>,
    pub(super) review_hash: Option<String>,
    pub(super) reviewable: bool,
    pub(super) blocked_reason: Option<String>,
    pub(super) pending: Option<WirePendingVersionRead>,
    pub(super) summary: WireReviewSummary,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum EditorViewMode {
    #[default]
    Split,
    Visual,
    Yaml,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum EditorInspectorTab {
    #[default]
    Step,
    Workflow,
}

#[derive(Clone, Debug, Default)]
pub(super) struct ValidationReport {
    pub(super) checked: bool,
    pub(super) valid: bool,
    pub(super) syntax_error: Option<String>,
    pub(super) problems: Vec<WireWorkflowProblem>,
    pub(super) step_count: usize,
    pub(super) format: Option<u8>,
    pub(super) steps: Vec<WireWorkflowStep>,
    pub(super) ast_meta: Option<WireAstMeta>,
    pub(super) ast_steps: Vec<WireAstStep>,
}

pub(super) struct AstEditRequest {
    pub(super) op: &'static str,
    pub(super) step_id: Option<String>,
    pub(super) mode: Option<&'static str>,
    pub(super) direction: Option<i8>,
    pub(super) name: Option<String>,
    pub(super) target_node_id: Option<String>,
    pub(super) step_patch: Option<Value>,
    pub(super) meta_patch: Option<Value>,
}

impl AstEditRequest {
    pub(super) fn add_step(
        after_step_id: Option<String>,
        mode: &'static str,
        name: String,
    ) -> Self {
        Self {
            op: "addStep",
            step_id: after_step_id,
            mode: Some(mode),
            direction: None,
            name: Some(name),
            target_node_id: None,
            step_patch: None,
            meta_patch: None,
        }
    }

    pub(super) fn add_parallel_split(step_id: String) -> Self {
        Self {
            op: "addParallelSplit",
            step_id: Some(step_id),
            mode: None,
            direction: None,
            name: None,
            target_node_id: None,
            step_patch: None,
            meta_patch: None,
        }
    }

    pub(super) fn move_step(step_id: String, direction: i8) -> Self {
        Self {
            op: "moveStep",
            step_id: Some(step_id),
            mode: None,
            direction: Some(direction),
            name: None,
            target_node_id: None,
            step_patch: None,
            meta_patch: None,
        }
    }

    pub(super) fn remove_step(step_id: String) -> Self {
        Self {
            op: "removeStep",
            step_id: Some(step_id),
            mode: None,
            direction: None,
            name: None,
            target_node_id: None,
            step_patch: None,
            meta_patch: None,
        }
    }

    pub(super) fn upgrade_to_v2() -> Self {
        Self {
            op: "upgradeToV2",
            step_id: None,
            mode: None,
            direction: None,
            name: None,
            target_node_id: None,
            step_patch: None,
            meta_patch: None,
        }
    }

    pub(super) fn patch_step(step_id: String, patch: Value) -> Self {
        Self {
            op: "patchStep",
            step_id: Some(step_id),
            mode: None,
            direction: None,
            name: None,
            target_node_id: None,
            step_patch: Some(patch),
            meta_patch: None,
        }
    }

    pub(super) fn patch_meta(patch: Value) -> Self {
        Self {
            op: "patchMeta",
            step_id: None,
            mode: None,
            direction: None,
            name: None,
            target_node_id: None,
            step_patch: None,
            meta_patch: Some(patch),
        }
    }

    pub(super) fn connect_steps(step_id: String, target_node_id: String) -> Self {
        Self {
            op: "connectSteps",
            step_id: Some(step_id),
            mode: None,
            direction: None,
            name: None,
            target_node_id: Some(target_node_id),
            step_patch: None,
            meta_patch: None,
        }
    }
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
    pub(super) permission_mode: Option<String>,
    pub(super) step_model_auto: bool,
    pub(super) max_rounds: Option<u32>,
    pub(super) max_duration_minutes: Option<u32>,
    pub(super) worktree_enabled: bool,
    pub(super) ignore_plan_limits: bool,
    pub(super) role_check: Option<RoleCheckReport>,
    pub(super) roles_checked_for: Option<String>,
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
struct PlanPending {
    id: usize,
    token: u32,
    plan_id: String,
    composer_project: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RoleCheckPending {
    id: usize,
    token: u32,
    workflow_id: String,
    auto_start: bool,
    composer: Option<ComposerPendingStart>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SuggestionsPending {
    id: usize,
    token: u32,
    session_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SuggestionFilePending {
    id: usize,
    token: u32,
    suggestion_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CommunityPending {
    id: usize,
    token: u32,
    listing_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ComposerPendingStart {
    pub(crate) workflow_id: String,
    pub(crate) project_path: String,
    pub(crate) from_session_id: Option<String>,
    pub(crate) agent_id: String,
    pub(crate) text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum MutationKind {
    Add,
    AddCommunity {
        listing_id: String,
        update: bool,
    },
    Save,
    Update(String),
    Approve(String),
    KeepMine(String),
    UndoApprove(String),
    Duplicate,
    Remove(String),
    SetEnabled,
    Pin,
    Start {
        project: String,
        composer: Option<ComposerPendingStart>,
    },
    AnswerSuggestion(String),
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
    pub(super) add_url: Entity<InputState>,
    pub(super) add_file_name: Entity<InputState>,
    pub(super) add_file_yaml: Entity<TextareaState>,
    pub(super) ai_plan_prompt: Entity<InputState>,
    pub(super) step_name: Entity<InputState>,
    pub(super) step_id: Entity<InputState>,
    pub(super) step_prompt: Entity<TextareaState>,
    pub(super) step_role: Entity<InputState>,
    pub(super) step_host: Entity<InputState>,
    pub(super) step_project: Entity<InputState>,
    pub(super) step_hint: Entity<InputState>,
    pub(super) step_tool_tag: Entity<InputState>,
    pub(super) meta_name: Entity<InputState>,
    pub(super) meta_short_name: Entity<InputState>,
    pub(super) meta_description: Entity<InputState>,
    pub(super) meta_when: Entity<InputState>,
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
    undo_approve: Option<UndoApproveNotice>,
    /// Set when an external install (e.g. Marketplace `add.installWorkflow`) invalidated the list
    /// while another list request was in flight or before the Workflows tab was opened.
    pending_install_refresh: bool,
    list_pending: Option<PendingSlot>,
    options_pending: Option<PendingSlot>,
    read_pending: Option<ReadPending>,
    validate_pending: Option<PendingSlot>,
    ast_edit_pending: Option<PendingSlot>,
    plan_pending: Option<PlanPending>,
    role_check_pending: Option<RoleCheckPending>,
    suggestions_pending: Option<SuggestionsPending>,
    suggestion_file_pending: Option<SuggestionFilePending>,
    community_pending: Option<CommunityPending>,
    mutation_pending: Option<MutationPending>,
    detached_mutations: Vec<MutationPending>,
    plan_seq: u64,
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
    add_tab_file: bool,
    community: Option<CommunityWorkflowView>,
    loaded_yaml_for: Option<String>,
    loaded_yaml: Option<String>,
    read_error: Option<String>,
    review: Option<ReviewSnapshot>,
    review_show_full_yaml: bool,
    confirm_remove_id: Option<String>,
    yaml_preview_open: bool,
    editor_yaml: String,
    editor_dirty: bool,
    editor_view_mode: EditorViewMode,
    editor_inspector_tab: EditorInspectorTab,
    editor_selected_step_id: Option<String>,
    yaml_undo_stack: Vec<String>,
    yaml_redo_stack: Vec<String>,
    pending_run_after_save: bool,
    stashed_draft: Option<UnsavedEditorDraft>,
    validation: ValidationReport,
    last_plan_summary: Option<String>,
    last_plan_yaml: Option<String>,
    last_plan_owner: Option<(usize, String)>,
    start_draft: StartDraft,
    suggestions_by_session: HashMap<String, Vec<WireWorkflowSuggestion>>,
    suggestions_loaded_sessions: HashSet<String>,
    suggestion_permission_modes: HashMap<String, &'static str>,
    suggestion_file_preview: Option<(String, String)>,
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
    approved_text: Option<String>,
    #[serde(default)]
    review_hash: Option<String>,
    #[serde(default)]
    reviewable: bool,
    #[serde(default)]
    review_blocked_reason: Option<String>,
    #[serde(default)]
    pending: Option<WirePendingVersionRead>,
    #[serde(default)]
    review_summary: WireReviewSummary,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlanPayload {
    yaml: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    problems: Vec<WireWorkflowProblem>,
    #[serde(default)]
    valid: bool,
    #[serde(default)]
    step_count: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RoleCheckPayload {
    #[serde(default)]
    missing: Vec<WireMissingRole>,
    #[serde(default)]
    unchecked: Vec<WireUncheckedRoles>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SuggestionsPayload {
    session_id: String,
    #[serde(default)]
    suggestions: Vec<WireWorkflowSuggestion>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SuggestionFilePayload {
    id: String,
    text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AnswerSuggestionPayload {
    suggestion: WireWorkflowSuggestion,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommunityWorkflowPayload {
    id: String,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    problem: Option<String>,
    #[serde(default)]
    workflow: Option<WireCommunityWorkflowPreview>,
    #[serde(default)]
    installed_workflow_id: Option<String>,
    #[serde(default)]
    installed_version: Option<String>,
    #[serde(default)]
    taken_down: bool,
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
    #[serde(default)]
    format: Option<u8>,
    #[serde(default)]
    steps: Vec<WireWorkflowStep>,
    #[serde(default)]
    ast_meta: Option<WireAstMeta>,
    #[serde(default)]
    ast_steps: Vec<WireAstStep>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EditAstPayload {
    text: String,
    #[serde(default)]
    changed: bool,
    #[serde(default)]
    selected_step_id: Option<String>,
    valid: bool,
    syntax_error: Option<String>,
    #[serde(default)]
    problems: Vec<WireWorkflowProblem>,
    #[serde(default)]
    step_count: usize,
    #[serde(default)]
    format: Option<u8>,
    #[serde(default)]
    steps: Vec<WireWorkflowStep>,
    #[serde(default)]
    ast_meta: Option<WireAstMeta>,
    #[serde(default)]
    ast_steps: Vec<WireAstStep>,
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
    replaced_copy: Option<String>,
    #[serde(default)]
    changed: bool,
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
    sync_inspector_inputs: bool,
    sync_start_inputs: bool,
    open_task_id: Option<String>,
    submitted_composer: Option<ComposerPendingStart>,
    open_read_for: Option<String>,
    open_start_for: Option<String>,
    validate_editor_yaml: bool,
    proceed_start_after_roles: bool,
    composer_start: Option<ComposerPendingStart>,
    notice: Option<&'static str>,
}

impl State {
    pub(crate) fn is_loaded(&self) -> bool {
        self.loaded
    }

    pub(crate) fn usable_workflows(&self) -> Vec<&WireWorkflowItem> {
        self.workflows.iter().filter(|w| w.usable).collect()
    }

    pub(crate) fn is_planning(&self) -> bool {
        self.plan_pending.is_some()
    }

    pub(super) fn is_ast_editing(&self) -> bool {
        self.ast_edit_pending.is_some()
    }

    pub(super) fn push_editor_undo(&mut self) {
        if self
            .yaml_undo_stack
            .last()
            .is_some_and(|last| last == &self.editor_yaml)
        {
            return;
        }
        if self.yaml_undo_stack.len() >= 64 {
            self.yaml_undo_stack.remove(0);
        }
        self.yaml_undo_stack.push(self.editor_yaml.clone());
        self.yaml_redo_stack.clear();
    }

    pub(super) fn clear_editor_history(&mut self) {
        self.yaml_undo_stack.clear();
        self.yaml_redo_stack.clear();
        self.editor_selected_step_id = None;
    }

    pub(crate) fn is_checking_roles(&self) -> bool {
        self.role_check_pending.is_some()
    }

    pub(crate) fn composer_role_check(&self, workflow_id: &str) -> Option<&RoleCheckReport> {
        self.start_draft
            .role_check
            .as_ref()
            .filter(|r| r.workflow_id == workflow_id)
    }

    pub(crate) fn composer_roles_seen(&self, workflow_id: &str) -> bool {
        self.start_draft.roles_checked_for.as_deref() == Some(workflow_id)
    }

    pub(crate) fn last_plan_summary(&self) -> Option<&str> {
        self.last_plan_summary.as_deref()
    }

    pub(crate) fn last_plan_yaml(&self) -> Option<&str> {
        self.last_plan_yaml.as_deref()
    }

    pub(crate) fn owns_composer_plan(&self, id: usize, project: &str) -> bool {
        self.last_plan_owner
            .as_ref()
            .is_some_and(|(row, path)| *row == id && path == project && !project.is_empty())
    }

    pub(crate) fn planning_for_composer(&self, id: usize, project: &str) -> bool {
        self.plan_pending.as_ref().is_some_and(|pending| {
            pending.id == id && pending.composer_project.as_deref() == Some(project)
        })
    }

    pub(crate) fn session_suggestions(&self, session_id: &str) -> &[WireWorkflowSuggestion] {
        self.suggestions_by_session
            .get(session_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub(super) fn other_session_suggestions(
        &self,
        exclude_session_id: Option<&str>,
    ) -> Vec<&WireWorkflowSuggestion> {
        let mut items: Vec<&WireWorkflowSuggestion> = self
            .suggestions_by_session
            .iter()
            .filter(|(sid, _)| exclude_session_id != Some(sid.as_str()))
            .flat_map(|(_, list)| list.iter())
            .collect();
        items.sort_by(|a, b| {
            a.session_id
                .cmp(&b.session_id)
                .then_with(|| a.id.cmp(&b.id))
        });
        items
    }

    pub(super) fn is_suggestion_file_loading(&self, suggestion_id: &str) -> bool {
        self.suggestion_file_pending
            .as_ref()
            .is_some_and(|p| p.suggestion_id == suggestion_id)
    }

    pub(super) fn suggestion_file_for(&self, suggestion_id: &str) -> Option<&str> {
        self.suggestion_file_preview
            .as_ref()
            .filter(|(id, _)| id == suggestion_id)
            .map(|(_, text)| text.as_str())
    }

    pub(super) fn is_answering_suggestion(&self, suggestion_id: &str) -> bool {
        self.mutation_pending.as_ref().is_some_and(
            |p| matches!(&p.kind, MutationKind::AnswerSuggestion(id) if id == suggestion_id),
        )
    }

    pub(super) fn suggestion_permission_mode(&self, suggestion_id: &str) -> Option<&'static str> {
        self.suggestion_permission_modes.get(suggestion_id).copied()
    }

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

    pub(crate) fn is_mutating(&self) -> bool {
        self.mutation_pending.is_some()
    }

    pub(crate) fn composer_busy(&self, row: usize) -> bool {
        self.is_planning()
            || self.is_mutating()
            || self.is_checking_roles()
            || self.detached_mutations.iter().any(|pending| {
                pending.id == row
                    && matches!(
                        pending.kind,
                        MutationKind::Start {
                            composer: Some(_),
                            ..
                        }
                    )
            })
    }

    pub(super) fn selected_workflow(&self) -> Option<&WireWorkflowItem> {
        let id = self.selected_id.as_deref()?;
        self.workflows.iter().find(|w| w.id == id)
    }

    pub(crate) fn workflow_by_id(&self, id: &str) -> Option<&WireWorkflowItem> {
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

    pub(crate) fn default_selectable_agent_id(&self) -> String {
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
            self.action_error = None;
            self.validate_start_project();
            return false;
        }

        self.start_draft.project_path = project_path;
        self.start_draft.project_guard = None;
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
        let preserve_pending_selection = self.dirty && self.pending_install_refresh;
        if !preserve_pending_selection
            && let Some(sel) = self.selected_id.as_deref()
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
        // Only invalidate the cached review snapshot when the selected workflow's own hash or
        // pending-version hash actually changed (never force re-review for unrelated library edits).
        if let Some(review) = &self.review
            && let Some(wf) = self
                .workflows
                .iter()
                .find(|w| w.id == review.workflow_id)
                .cloned()
        {
            let main_changed =
                wf.hash.is_some() && review.review_hash.as_deref() != wf.hash.as_deref();
            let pending_changed = wf.pending.as_ref().map(|p| p.hash.as_str())
                != review.pending.as_ref().map(|p| p.hash.as_str());
            if main_changed || pending_changed {
                let id = wf.id;
                self.mark_review_stale(Some(&id));
            }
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
        }
    }

    fn upsert_suggestion(&mut self, item: WireWorkflowSuggestion) {
        let list = self
            .suggestions_by_session
            .entry(item.session_id.clone())
            .or_default();
        if let Some(existing) = list.iter_mut().find(|s| s.id == item.id) {
            *existing = item;
        } else {
            list.push(item);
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
        self.suggestions_pending = None;
        self.suggestion_file_pending = None;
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
        self.confirm_remove_id = None;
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
                                    format: None,
                                    steps: Vec::new(),
                                    ast_meta: None,
                                    ast_steps: Vec::new(),
                                };
                                self.action_error = Some("yaml_invalid".into());
                                self.pending_run_after_save = false;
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
                                let wf_steps = self
                                    .workflow_by_id(&wf_id)
                                    .map(|w| w.steps.clone())
                                    .unwrap_or_default();
                                let wf_format = self
                                    .workflow_by_id(&wf_id)
                                    .and_then(|w| w.format)
                                    .and_then(|v| u8::try_from(v).ok());
                                let wf_usable =
                                    self.workflow_by_id(&wf_id).is_some_and(|w| w.usable);
                                let run_after = std::mem::take(&mut self.pending_run_after_save);
                                self.validation = ValidationReport {
                                    checked: true,
                                    valid: !has_problems,
                                    syntax_error: None,
                                    problems: saved.problems,
                                    step_count,
                                    format: wf_format,
                                    steps: wf_steps,
                                    ast_meta: None,
                                    ast_steps: Vec::new(),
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
                                    if run_after && wf_usable {
                                        fx.open_start_for = Some(wf_id);
                                    } else {
                                        // Always re-read after save so approval review uses authoritative hash + diff.
                                        fx.open_read_for = Some(wf_id);
                                    }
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
                        self.pending_run_after_save = false;
                    }
                    if !on_active_row {
                        fx.notice = Some("save_failed");
                    }
                }
            },
            MutationKind::Add => match result {
                Ok(val) => match serde_json::from_value::<MutationRefreshPayload>(val) {
                    Ok(res) => {
                        let new_id = res.workflow.id.clone();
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
                        if !detached {
                            self.selected_id = Some(new_id.clone());
                            self.review = None;
                            self.action_error = None;
                            self.mode = WorkflowMode::Browse;
                            if on_active_row {
                                self.narrow_detail_open = true;
                                fx.open_read_for = Some(new_id);
                            }
                        }
                        fx.notice = Some("added");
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
            MutationKind::AddCommunity { listing_id, update } => match result {
                Ok(val) => match serde_json::from_value::<MutationRefreshPayload>(val) {
                    Ok(res) => {
                        let new_id = res.workflow.id.clone();
                        let new_ver = res.workflow.community_version.clone();
                        let approved_now = res.workflow.approval == "approved";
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
                        if let Some(comm) = &mut self.community
                            && comm.listing_id == listing_id
                        {
                            comm.installed_workflow_id = Some(new_id.clone());
                            comm.installed_version = new_ver;
                        }
                        if !detached {
                            self.selected_id = Some(new_id.clone());
                            self.review = None;
                            self.action_error = None;
                            self.mode = WorkflowMode::Browse;
                            if on_active_row {
                                self.narrow_detail_open = true;
                                fx.open_read_for = Some(new_id);
                            }
                        }
                        fx.notice = Some(if update {
                            "community_updated"
                        } else if approved_now {
                            "community_installed_approved"
                        } else {
                            "community_installed"
                        });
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
            MutationKind::Update(wf_id) => match result {
                Ok(val) => match serde_json::from_value::<MutationRefreshPayload>(val) {
                    Ok(res) => {
                        let changed = res.changed;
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
                        }
                        fx.notice = Some(if changed {
                            "update_changed"
                        } else {
                            "update_same"
                        });
                    }
                    Err(_) => {
                        if !detached {
                            self.action_error = Some("request_failed".into());
                        }
                    }
                },
                Err(code) => {
                    if !detached {
                        self.action_error = Some(code);
                    }
                }
            },
            MutationKind::Approve(wf_id) => match result {
                Ok(val) => match serde_json::from_value::<MutationRefreshPayload>(val) {
                    Ok(res) => {
                        let wf_name = res.workflow.name.clone();
                        let replaced_copy = res.replaced_copy;
                        if !detached {
                            self.action_error = None;
                            self.undo_approve = replaced_copy.map(|copy_id| UndoApproveNotice {
                                workflow_id: wf_id.clone(),
                                copy_id,
                                name: wf_name,
                            });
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
            MutationKind::KeepMine(wf_id) => match result {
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
                        }
                        fx.notice = Some("kept_mine");
                    }
                    Err(_) => {
                        if !detached {
                            self.action_error = Some("request_failed".into());
                        }
                    }
                },
                Err(code) => {
                    if !detached {
                        self.action_error = Some(code);
                    }
                }
            },
            MutationKind::UndoApprove(wf_id) => match result {
                Ok(val) => match serde_json::from_value::<MutationRefreshPayload>(val) {
                    Ok(res) => {
                        if !detached {
                            self.action_error = None;
                            self.undo_approve = None;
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
                        }
                        fx.notice = Some("undone_approve");
                    }
                    Err(_) => {
                        if !detached {
                            self.action_error = Some("request_failed".into());
                        }
                    }
                },
                Err(code) => {
                    if !detached {
                        self.action_error = Some(code);
                    }
                }
            },
            MutationKind::AnswerSuggestion(sugg_id) => match result {
                Ok(val) => match serde_json::from_value::<AnswerSuggestionPayload>(val) {
                    Ok(res) => {
                        let s = res.suggestion;
                        if s.answer_kind != "waiting" && s.answer_kind != "failed" {
                            self.suggestion_permission_modes.remove(&sugg_id);
                        }
                        if let Some(task_id) = s.started_task_id.clone() {
                            if on_active_row {
                                fx.open_task_id = Some(task_id);
                            } else {
                                fx.notice = Some("started_in_background");
                            }
                        } else if s.saved_workflow_id.is_some() {
                            self.dirty = true;
                            if on_active_row {
                                fx.reload_list = true;
                            }
                            fx.notice = Some("suggestion_saved");
                        } else if s.answer_kind == "declined" {
                            fx.notice = Some("suggestion_declined");
                        } else if s.answer_kind == "revoked" {
                            fx.notice = Some("suggestion_revoked");
                        }
                        self.upsert_suggestion(s);
                        if !detached {
                            self.action_error = None;
                        }
                    }
                    Err(_) => {
                        if !detached {
                            self.action_error = Some("request_failed".into());
                        }
                    }
                },
                Err(code) => {
                    if !detached {
                        self.action_error = Some(code);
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
            MutationKind::Start { project, composer } => match result {
                Ok(val) => match serde_json::from_value::<StartPayload>(val) {
                    Ok(started) if !started.task_id.trim().is_empty() => {
                        if !detached {
                            self.action_error = None;
                            if composer.is_none()
                                && self.start_draft.project_path == project
                                && self.start_draft.project_guard.is_none()
                            {
                                self.start_draft.title.clear();
                                self.start_draft.text.clear();
                                self.mode = WorkflowMode::Browse;
                                fx.sync_start_inputs = true;
                            }
                        }
                        if on_active_row {
                            fx.submitted_composer = composer;
                            fx.open_task_id = Some(started.task_id);
                        } else {
                            fx.notice = Some("started_in_background");
                        }
                    }
                    _ => {
                        if !detached {
                            self.action_error = Some("request_failed".into());
                        }
                        if !on_active_row || composer.is_some() {
                            fx.notice = Some("start_failed");
                        }
                    }
                },
                Err(code) => {
                    if !detached {
                        self.action_error = Some(code);
                    }
                    if !on_active_row || composer.is_some() {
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

        // Push events (`token == 0`): host library changed or suggestion updated.
        if token == 0 {
            if let Ok(val) = result {
                match val.get("event").and_then(Value::as_str) {
                    Some("changed") => {
                        if self.review.as_ref().is_some_and(|review| {
                            self.selected_id.as_ref() != Some(&review.workflow_id)
                                || self.loaded_yaml_for.as_ref() != Some(&review.workflow_id)
                        }) {
                            self.mark_review_stale(None);
                        }
                        self.dirty = true;
                        fx.reload_list = true;
                        fx.changed = true;
                    }
                    Some("suggestion") => {
                        if let Some(raw) = val.get("suggestion").cloned()
                            && let Ok(s) = serde_json::from_value::<WireWorkflowSuggestion>(raw)
                        {
                            self.upsert_suggestion(s);
                            fx.changed = true;
                        }
                    }
                    _ => {}
                }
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
            // If an install, mutation, or `workflows.changed` arrived while this list request was
            // in flight, keep `dirty` set and re-trigger `list` so stale data never hides new items.
            let stale_during_fetch = self.dirty;
            match result {
                Ok(val) => match serde_json::from_value::<SnapshotPayload>(val) {
                    Ok(snap) => {
                        self.loaded = true;
                        self.dirty = stale_during_fetch;
                        self.load_error = None;
                        if !stale_during_fetch {
                            self.pending_install_refresh = false;
                        }
                        self.apply_library_snapshot(snap.workflows, snap.default_yaml);
                        if stale_during_fetch {
                            fx.reload_list = true;
                        }
                        if self.mode == WorkflowMode::Create
                            && !self.editor_dirty
                            && !self.default_yaml.trim().is_empty()
                            && self.editor_yaml != self.default_yaml
                        {
                            self.editor_yaml = self.default_yaml.clone();
                            fx.sync_editor_yaml = true;
                        }
                        if !stale_during_fetch
                            && on_active_row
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
                    }
                },
                Err(code) => {
                    self.options_error = Some(code);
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
                            approved_text: read.approved_text,
                            review_hash: read.review_hash,
                            reviewable: read.reviewable,
                            blocked_reason: read.review_blocked_reason,
                            pending: read.pending,
                            summary: read.review_summary,
                        });
                        if self.mode == WorkflowMode::Edit(wf_id) && !self.editor_dirty {
                            self.editor_yaml = read.text.unwrap_or_default();
                            self.clear_editor_history();
                            fx.sync_editor_yaml = true;
                            fx.validate_editor_yaml = true;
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
                        if self
                            .editor_selected_step_id
                            .as_deref()
                            .is_none_or(|sid| !report.steps.iter().any(|s| s.id == sid))
                        {
                            self.editor_selected_step_id =
                                report.steps.first().map(|s| s.id.clone());
                        }
                        self.validation = ValidationReport {
                            checked: true,
                            valid: report.valid,
                            syntax_error: report.syntax_error,
                            problems: report.problems,
                            step_count: report.step_count,
                            format: report.format,
                            steps: report.steps,
                            ast_meta: report.ast_meta,
                            ast_steps: report.ast_steps,
                        };
                        fx.sync_inspector_inputs = true;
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

        if let Some(pending) = self.ast_edit_pending
            && pending.id == id
            && pending.token == token
        {
            self.ast_edit_pending = None;
            fx.changed = true;
            match result {
                Ok(val) => match serde_json::from_value::<EditAstPayload>(val) {
                    Ok(edited) => {
                        self.action_error = None;
                        if edited.changed
                            && matches!(self.mode, WorkflowMode::Create | WorkflowMode::Edit(_))
                        {
                            self.push_editor_undo();
                            self.editor_yaml = edited.text;
                            self.editor_dirty = true;
                            fx.sync_editor_yaml = true;
                        }
                        if let Some(sid) = edited.selected_step_id {
                            self.editor_selected_step_id = Some(sid);
                        } else if self
                            .editor_selected_step_id
                            .as_deref()
                            .is_none_or(|sid| !edited.steps.iter().any(|s| s.id == sid))
                        {
                            self.editor_selected_step_id =
                                edited.steps.first().map(|s| s.id.clone());
                        }
                        self.validation = ValidationReport {
                            checked: true,
                            valid: edited.valid,
                            syntax_error: edited.syntax_error,
                            problems: edited.problems,
                            step_count: edited.step_count,
                            format: edited.format,
                            steps: edited.steps,
                            ast_meta: edited.ast_meta,
                            ast_steps: edited.ast_steps,
                        };
                        fx.sync_inspector_inputs = true;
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

        if let Some(pending) = self.plan_pending.clone()
            && pending.id == id
            && pending.token == token
        {
            self.plan_pending = None;
            let from_composer = pending.composer_project.is_some();
            fx.changed = true;
            match result {
                Ok(val) => match serde_json::from_value::<PlanPayload>(val) {
                    Ok(plan) => {
                        self.action_error = None;
                        self.last_plan_summary = (!plan.summary.is_empty()).then_some(plan.summary);
                        self.last_plan_yaml = Some(plan.yaml.clone());
                        self.last_plan_owner = pending.composer_project.map(|path| (id, path));
                        if self.last_plan_owner.is_none()
                            && matches!(self.mode, WorkflowMode::Create | WorkflowMode::Edit(_))
                        {
                            self.push_editor_undo();
                            self.editor_yaml = plan.yaml;
                            self.editor_dirty = true;
                            self.validation = ValidationReport {
                                checked: true,
                                valid: plan.valid,
                                syntax_error: None,
                                problems: plan.problems,
                                step_count: plan.step_count,
                                format: None,
                                steps: Vec::new(),
                                ast_meta: None,
                                ast_steps: Vec::new(),
                            };
                            fx.sync_editor_yaml = true;
                            fx.validate_editor_yaml = true;
                        }
                        fx.notice = Some("planned");
                    }
                    Err(_) => {
                        self.action_error = Some("request_failed".into());
                    }
                },
                Err(code) => {
                    self.action_error = Some(code);
                }
            }
            if self.action_error.is_some() && from_composer {
                fx.notice = Some("plan_failed");
            }
            return fx;
        }

        if let Some(pending) = self.role_check_pending.clone()
            && pending.id == id
            && pending.token == token
        {
            self.role_check_pending = None;
            fx.changed = true;
            match result {
                Ok(val) => match serde_json::from_value::<RoleCheckPayload>(val) {
                    Ok(checked) => {
                        self.action_error = None;
                        let has_missing = !checked.missing.is_empty();
                        let has_unchecked = !checked.unchecked.is_empty();
                        if has_missing || has_unchecked {
                            self.start_draft.role_check = Some(RoleCheckReport {
                                workflow_id: pending.workflow_id.clone(),
                                missing: checked.missing,
                                unchecked: checked.unchecked,
                            });
                            if !has_missing {
                                self.start_draft.roles_checked_for = Some(pending.workflow_id);
                            }
                            fx.notice = Some(if has_missing {
                                "roles_missing"
                            } else {
                                "roles_unchecked"
                            });
                        } else {
                            self.start_draft.role_check = None;
                            self.start_draft.roles_checked_for = Some(pending.workflow_id);
                            if pending.auto_start && on_active_row {
                                fx.proceed_start_after_roles = true;
                            }
                        }
                    }
                    Err(_) => {
                        self.action_error = Some("request_failed".into());
                    }
                },
                Err(code) => {
                    // Older host without tasks.checkRoles: proceed with start directly.
                    if code == "unsupported_op"
                        && pending.auto_start
                        && on_active_row
                        && pending.composer.is_none()
                    {
                        self.start_draft.roles_checked_for = Some(pending.workflow_id);
                        fx.proceed_start_after_roles = true;
                    } else {
                        self.action_error = Some(code);
                    }
                }
            }
            if fx.proceed_start_after_roles {
                fx.composer_start = pending.composer;
            } else if self.action_error.is_some() && pending.composer.is_some() {
                fx.notice = Some("roles_failed");
            }
            return fx;
        }

        if let Some(pending) = self.suggestions_pending.clone()
            && pending.id == id
            && pending.token == token
        {
            self.suggestions_pending = None;
            self.suggestions_loaded_sessions
                .insert(pending.session_id.clone());
            fx.changed = true;
            if let Ok(val) = result
                && let Ok(payload) = serde_json::from_value::<SuggestionsPayload>(val)
                && payload.session_id == pending.session_id
            {
                self.suggestions_by_session
                    .insert(payload.session_id, payload.suggestions);
            }
            return fx;
        }

        if let Some(pending) = self.suggestion_file_pending.clone()
            && pending.id == id
            && pending.token == token
        {
            self.suggestion_file_pending = None;
            fx.changed = true;
            if let Ok(val) = result
                && let Ok(payload) = serde_json::from_value::<SuggestionFilePayload>(val)
                && payload.id == pending.suggestion_id
            {
                self.suggestion_file_preview = Some((payload.id, payload.text));
            }
            return fx;
        }

        if let Some(pending) = self.community_pending.clone()
            && pending.id == id
            && pending.token == token
        {
            self.community_pending = None;
            fx.changed = true;
            match result {
                Ok(val) => match serde_json::from_value::<CommunityWorkflowPayload>(val) {
                    Ok(payload) if payload.id == pending.listing_id => {
                        self.community = Some(CommunityWorkflowView {
                            listing_id: payload.id,
                            loading: false,
                            error: None,
                            version: payload.version,
                            problem: payload.problem,
                            workflow: payload.workflow,
                            installed_workflow_id: payload.installed_workflow_id,
                            installed_version: payload.installed_version,
                            taken_down: payload.taken_down,
                        });
                    }
                    _ => {
                        self.community = Some(CommunityWorkflowView {
                            listing_id: pending.listing_id,
                            loading: false,
                            error: Some("request_failed".into()),
                            ..Default::default()
                        });
                    }
                },
                Err(code) => {
                    self.community = Some(CommunityWorkflowView {
                        listing_id: pending.listing_id,
                        loading: false,
                        error: Some(code),
                        ..Default::default()
                    });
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
        "community" => t.tr("Marketplace", "市场"),
        "github" => "GitHub",
        "file" => t.tr("Imported", "导入"),
        "agent" => t.tr("Agent", "智能体"),
        "official" => t.tr("Built-in", "内置"),
        _ => t.tr("Library", "工作流库"),
    }
}

pub(crate) fn step_mode_label(mode: &str, by: &str, t: Theme) -> &'static str {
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
        if fx.sync_inspector_inputs {
            self.sync_live_workflow_inspector_inputs(window, cx);
        }
        if fx.sync_start_inputs {
            self.sync_live_workflows_start_inputs(window, cx);
        }
        if let Some(notice_key) = fx.notice {
            let msg = match notice_key {
                "saved_pending_approval" => self.theme.tr(
                    "Workflow saved. Review the YAML below and approve when ready.",
                    "工作流已保存，可在下方审阅 YAML 并批准。",
                ),
                "added" => self.theme.tr(
                    "Workflow imported. Review its YAML below before approving.",
                    "工作流已导入，请在下方审阅完整 YAML 后批准。",
                ),
                "community_installed_approved" => self.theme.tr(
                    "Community workflow installed and approved.",
                    "社区工作流已安装并批准，可立即运行。",
                ),
                "community_installed" => self.theme.tr(
                    "Community workflow installed. Review its YAML below before approving.",
                    "社区工作流已安装，请在下方审阅完整 YAML 后批准。",
                ),
                "community_updated" => self.theme.tr(
                    "Community workflow update fetched. Compare and approve the new version below.",
                    "社区工作流新版本已拉取，请在下方对比并批准新版本。",
                ),
                "planned" => self
                    .theme
                    .tr("AI workflow draft updated.", "AI 工作流草稿已生成并更新。"),
                "plan_failed" => self.theme.tr(
                    "Could not plan the workflow. Your draft was kept.",
                    "工作流规划失败，已保留草稿。",
                ),
                "roles_failed" => self.theme.tr(
                    "Could not check workflow roles. The task was not started.",
                    "无法检查工作流角色，任务未启动。",
                ),
                "update_changed" => self.theme.tr(
                    "New workflow version fetched. Review it below before approving.",
                    "已获取工作流新版本，请在下方对比并批准。",
                ),
                "update_same" => self.theme.tr(
                    "Workflow is already up to date.",
                    "当前工作流已是最新版本。",
                ),
                "approved" => self.theme.tr(
                    "Workflow approved and ready to run.",
                    "工作流已批准，可随时启动任务。",
                ),
                "kept_mine" => self.theme.tr(
                    "Kept your local workflow version.",
                    "已保留你的本地工作流版本。",
                ),
                "undone_approve" => self.theme.tr(
                    "Restored your previous workflow version.",
                    "已撤销批准并恢复你之前的版本。",
                ),
                "roles_missing" => self.theme.tr(
                    "Some workflow steps name roles that are missing on this computer.",
                    "部分步骤引用的角色在本机缺失，请先检查提示。",
                ),
                "roles_unchecked" => self.theme.tr(
                    "Could not verify roles on all computers. Click Start again to continue.",
                    "未能检查全部计算机上的角色，确认后再次点击启动即可继续。",
                ),
                "duplicated" => self.theme.tr(
                    "Workflow copied to your local library.",
                    "已复制工作流到本地库。",
                ),
                "removed" => self.theme.tr("Workflow removed.", "工作流已移除。"),
                "updated" => self.theme.tr("Workflow updated.", "工作流状态已更新。"),
                "started_in_background" => self.theme.tr(
                    "Workflow task started. Open Tasks to monitor progress.",
                    "工作流任务已启动，可在任务页查看执行进度。",
                ),
                "suggestion_saved" => self.theme.tr(
                    "Suggested workflow saved to your library.",
                    "建议的工作流已保存到工作流库。",
                ),
                "suggestion_declined" => self
                    .theme
                    .tr("Workflow suggestion dismissed.", "已忽略该工作流建议。"),
                "suggestion_revoked" => self
                    .theme
                    .tr("Workflow suggestion revoked.", "已撤销该工作流建议。"),
                "save_failed" => self.theme.tr(
                    "Failed to save workflow. Your draft was kept.",
                    "保存工作流失败，编辑草稿已保留。",
                ),
                "approve_conflict" => self.theme.tr(
                    "Workflow changed before approval. Reload and review the full YAML again.",
                    "工作流在批准前已变更，请重新读取完整 YAML 后再次审阅。",
                ),
                "start_failed" => self
                    .theme
                    .tr("Failed to start workflow task.", "启动工作流任务失败。"),
                "mutation_failed" => self
                    .theme
                    .tr("Workflow action failed.", "工作流操作未能完成。"),
                _ => self.theme.tr("Workflow saved.", "工作流已保存。"),
            };
            if self.live_workflows.bound_row == Some(id) {
                self.live_workflows.action_notice = Some(msg.to_string());
            }
            self.notice(msg, cx);
        }
        if let Some(wf_id) = fx.open_start_for
            && self.active == id
        {
            self.open_live_workflow_start(wf_id, window, cx);
            return;
        }
        if let Some(wf_id) = fx.open_read_for
            && self.active == id
            && self.page == Page::Marketplace
            && self.live_workflows.visible
        {
            self.request_live_workflow_read(wf_id, cx);
        }
        if fx.validate_editor_yaml && self.active == id {
            self.validate_live_workflow_draft(cx);
        }
        if fx.reload_list && !self.is_remote_workspace() {
            self.live_settings.system.extensions.invalidate();
        }
        if fx.reload_list
            && (self.live_workflows.pending_install_refresh
                || (self.page == Page::Chat && self.is_workflow_text_only(active))
                || (self.page == Page::Marketplace && self.live_workflows.visible))
        {
            self.ensure_live_workflows_loaded(cx);
        }
        if fx.proceed_start_after_roles && self.active == id {
            if let Some(pending) = fx.composer_start {
                if self.is_current_workflow_request(&pending, cx) {
                    self.start_workflow_from_composer(pending, true, cx);
                } else {
                    self.notice(
                        self.theme.tr(
                            "The draft changed during the role check. Submit it again to start.",
                            "检查角色期间草稿已更改，请重新提交以启动任务。",
                        ),
                        cx,
                    );
                }
            } else {
                self.send_live_workflow_start(true, cx);
            }
            return;
        }
        if let Some(task_id) = fx.open_task_id
            && self.active == id
        {
            if let Some(submitted) = fx.submitted_composer {
                if !self.is_current_workflow_request(&submitted, cx) {
                    self.notice(
                        self.theme.tr(
                            "Workflow task started. Open Tasks to monitor progress.",
                            "工作流任务已启动，可在任务页查看执行进度。",
                        ),
                        cx,
                    );
                    return;
                }
                self.clear_started_workflow_draft(window, cx);
            }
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
            let add_url = cx.new(|cx| InputState::new(window, cx));
            let add_file_name = cx.new(|cx| InputState::new(window, cx));
            let add_file_yaml = cx.new(|cx| TextareaState::new(window, cx));
            let ai_plan_prompt = cx.new(|cx| InputState::new(window, cx));
            let step_name = cx.new(|cx| InputState::new(window, cx));
            let step_id = cx.new(|cx| InputState::new(window, cx));
            let step_prompt = cx.new(|cx| TextareaState::new(window, cx));
            let step_role = cx.new(|cx| InputState::new(window, cx));
            let step_host = cx.new(|cx| InputState::new(window, cx));
            let step_project = cx.new(|cx| InputState::new(window, cx));
            let step_hint = cx.new(|cx| InputState::new(window, cx));
            let step_tool_tag = cx.new(|cx| InputState::new(window, cx));
            let meta_name = cx.new(|cx| InputState::new(window, cx));
            let meta_short_name = cx.new(|cx| InputState::new(window, cx));
            let meta_description = cx.new(|cx| InputState::new(window, cx));
            let meta_when = cx.new(|cx| InputState::new(window, cx));

            let mut subs = Vec::with_capacity(20);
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
                        this.live_workflows.action_error = None;
                        cx.notify();
                    }
                }),
            );
            subs.push(
                cx.subscribe(&start_text, |this, entity, ev: &InputEvent, cx| {
                    if matches!(ev, InputEvent::Change) && !this.live_workflows.syncing_inputs {
                        this.live_workflows.start_draft.text = entity.read(cx).value().to_string();
                        this.live_workflows.action_error = None;
                        cx.notify();
                    }
                }),
            );
            for ent in [
                &add_url,
                &add_file_name,
                &ai_plan_prompt,
                &step_name,
                &step_id,
                &step_role,
                &step_host,
                &step_project,
                &step_hint,
                &step_tool_tag,
                &meta_name,
                &meta_short_name,
                &meta_description,
                &meta_when,
            ] {
                subs.push(cx.subscribe(ent, |_, _, ev: &InputEvent, cx| {
                    if matches!(ev, InputEvent::Change) {
                        cx.notify();
                    }
                }));
            }
            for ent in [&add_file_yaml, &step_prompt] {
                subs.push(cx.subscribe(ent, |_, _, ev: &InputEvent, cx| {
                    if matches!(ev, InputEvent::Change) {
                        cx.notify();
                    }
                }));
            }

            self.live_workflows.inputs = Some(WorkflowInputs {
                search,
                yaml,
                start_title,
                start_text,
                add_url,
                add_file_name,
                add_file_yaml,
                ai_plan_prompt,
                step_name,
                step_id,
                step_prompt,
                step_role,
                step_host,
                step_project,
                step_hint,
                step_tool_tag,
                meta_name,
                meta_short_name,
                meta_description,
                meta_when,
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
            let add_url = inputs.add_url.clone();
            let add_file_name = inputs.add_file_name.clone();
            let add_file_yaml = inputs.add_file_yaml.clone();
            let ai_plan_prompt = inputs.ai_plan_prompt.clone();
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
            add_url.update(cx, |s, cx| {
                s.set_placeholder(
                    t.tr(
                        "https://github.com/owner/repo/blob/main/workflow.yaml",
                        "输入 GitHub 或 YAML 工作流链接…",
                    ),
                    window,
                    cx,
                );
            });
            add_file_name.update(cx, |s, cx| {
                s.set_placeholder(
                    t.tr("my-workflow.yaml", "文件名，例如 my-workflow.yaml"),
                    window,
                    cx,
                );
            });
            add_file_yaml.update(cx, |s, cx| {
                s.set_placeholder(
                    t.tr("Paste workflow YAML content…", "粘贴工作流 YAML 内容…"),
                    window,
                    cx,
                );
            });
            ai_plan_prompt.update(cx, |s, cx| {
                s.set_placeholder(
                    t.tr(
                        "Ask AI to generate or refine this workflow…",
                        "描述需求，让 AI 生成或修改当前工作流…",
                    ),
                    window,
                    cx,
                );
            });
            inputs.step_name.clone().update(cx, |s, cx| {
                s.set_placeholder(t.tr("Step display name", "步骤名称"), window, cx);
            });
            inputs.step_id.clone().update(cx, |s, cx| {
                s.set_placeholder(
                    t.tr(
                        "step-id (lowercase, hyphens)",
                        "步骤 ID（小写字母与连字符）",
                    ),
                    window,
                    cx,
                );
            });
            inputs.step_prompt.clone().update(cx, |s, cx| {
                s.set_placeholder(
                    t.tr("Instructions for this step…", "填写该步骤的执行指令…"),
                    window,
                    cx,
                );
            });
            inputs.step_role.clone().update(cx, |s, cx| {
                s.set_placeholder(
                    t.tr("Optional role (e.g. reviewer)", "可选角色（如 reviewer）"),
                    window,
                    cx,
                );
            });
            inputs.step_host.clone().update(cx, |s, cx| {
                s.set_placeholder(
                    t.tr(
                        "Optional host alias (blank = local)",
                        "可选主机别名（留空为本机）",
                    ),
                    window,
                    cx,
                );
            });
            inputs.step_project.clone().update(cx, |s, cx| {
                s.set_placeholder(
                    t.tr("Optional project override", "可选覆盖项目路径"),
                    window,
                    cx,
                );
            });
            inputs.step_hint.clone().update(cx, |s, cx| {
                s.set_placeholder(t.tr("Optional model hint", "可选模型偏好提示"), window, cx);
            });
            inputs.step_tool_tag.clone().update(cx, |s, cx| {
                s.set_placeholder(
                    t.tr("MCP server or skill name…", "输入 MCP 或技能名称…"),
                    window,
                    cx,
                );
            });
            inputs.meta_name.clone().update(cx, |s, cx| {
                s.set_placeholder(t.tr("Workflow name", "工作流名称"), window, cx);
            });
            inputs.meta_short_name.clone().update(cx, |s, cx| {
                s.set_placeholder(t.tr("Short label", "简称"), window, cx);
            });
            inputs.meta_description.clone().update(cx, |s, cx| {
                s.set_placeholder(t.tr("Short description", "简要说明"), window, cx);
            });
            inputs.meta_when.clone().update(cx, |s, cx| {
                s.set_placeholder(
                    t.tr("When should agents use this workflow?", "适用场景（when）"),
                    window,
                    cx,
                );
            });
        }
    }

    pub(super) fn sync_live_workflow_inspector_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(inputs) = &self.live_workflows.inputs else {
            return;
        };
        let step_name_ent = inputs.step_name.clone();
        let step_id_ent = inputs.step_id.clone();
        let step_prompt_ent = inputs.step_prompt.clone();
        let step_role_ent = inputs.step_role.clone();
        let step_host_ent = inputs.step_host.clone();
        let step_project_ent = inputs.step_project.clone();
        let step_hint_ent = inputs.step_hint.clone();
        let meta_name_ent = inputs.meta_name.clone();
        let meta_short_ent = inputs.meta_short_name.clone();
        let meta_desc_ent = inputs.meta_description.clone();
        let meta_when_ent = inputs.meta_when.clone();

        let selected_step = self
            .live_workflows
            .editor_selected_step_id
            .as_deref()
            .and_then(|sid| {
                self.live_workflows
                    .validation
                    .ast_steps
                    .iter()
                    .find(|s| s.id == sid)
            })
            .or_else(|| self.live_workflows.validation.ast_steps.first())
            .cloned();
        let ast_meta = self.live_workflows.validation.ast_meta.clone();

        self.live_workflows.syncing_inputs = true;
        if let Some(step) = selected_step {
            step_name_ent.update(cx, |s, cx| s.set_value(step.name, window, cx));
            step_id_ent.update(cx, |s, cx| s.set_value(step.id, window, cx));
            step_prompt_ent.update(cx, |s, cx| s.set_value(step.prompt, window, cx));
            step_role_ent.update(cx, |s, cx| s.set_value(step.role, window, cx));
            step_host_ent.update(cx, |s, cx| s.set_value(step.host, window, cx));
            step_project_ent.update(cx, |s, cx| s.set_value(step.project, window, cx));
            step_hint_ent.update(cx, |s, cx| s.set_value(step.hint, window, cx));
        }
        if let Some(meta) = ast_meta {
            meta_name_ent.update(cx, |s, cx| s.set_value(meta.name, window, cx));
            meta_short_ent.update(cx, |s, cx| s.set_value(meta.short_name, window, cx));
            meta_desc_ent.update(cx, |s, cx| s.set_value(meta.description, window, cx));
            meta_when_ent.update(cx, |s, cx| s.set_value(meta.when, window, cx));
        }
        self.live_workflows.syncing_inputs = false;
    }

    pub(super) fn select_live_workflow_editor_step(
        &mut self,
        step_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.live_workflows.editor_selected_step_id = Some(step_id);
        self.sync_live_workflow_inspector_inputs(window, cx);
        cx.notify();
    }

    pub(super) fn apply_live_workflow_step_form(
        &mut self,
        step_id: String,
        cx: &mut Context<Self>,
    ) {
        let Some(inputs) = &self.live_workflows.inputs else {
            return;
        };
        let next_name = inputs.step_name.read(cx).value().trim().to_owned();
        let next_id = inputs.step_id.read(cx).value().trim().to_owned();
        let next_prompt = inputs.step_prompt.read(cx).value().to_string();
        let next_role = inputs.step_role.read(cx).value().trim().to_owned();
        let next_host = inputs.step_host.read(cx).value().trim().to_owned();
        let next_project = inputs.step_project.read(cx).value().trim().to_owned();
        let next_hint = inputs.step_hint.read(cx).value().trim().to_owned();

        let mut patch = Map::new();
        if !next_name.is_empty() {
            patch.insert("name".into(), json!(next_name));
        }
        if !next_id.is_empty() && next_id != step_id {
            patch.insert("id".into(), json!(next_id));
        }
        patch.insert("prompt".into(), json!(next_prompt));
        patch.insert("role".into(), json!(next_role));
        patch.insert("host".into(), json!(next_host));
        patch.insert("project".into(), json!(next_project));
        patch.insert("hint".into(), json!(next_hint));

        self.request_live_workflow_ast_edit(
            AstEditRequest::patch_step(step_id, Value::Object(patch)),
            cx,
        );
    }

    pub(super) fn add_live_workflow_step_tool(
        &mut self,
        step_id: String,
        kind: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(inputs) = &self.live_workflows.inputs else {
            return;
        };
        let raw = inputs.step_tool_tag.read(cx).value().trim().to_owned();
        if raw.is_empty() {
            return;
        }
        let Some(step) = self
            .live_workflows
            .validation
            .ast_steps
            .iter()
            .find(|s| s.id == step_id)
            .cloned()
        else {
            return;
        };
        let mut mcp = step.tools.mcp;
        let mut skills = step.tools.skills;
        if kind == "mcp" {
            if !mcp.contains(&raw) {
                mcp.push(raw);
            }
        } else if !skills.contains(&raw) {
            skills.push(raw);
        }
        let tag_ent = inputs.step_tool_tag.clone();
        tag_ent.update(cx, |s, cx| s.set_value(String::new(), window, cx));
        self.request_live_workflow_ast_edit(
            AstEditRequest::patch_step(
                step_id,
                json!({ "tools": { "mcp": mcp, "skills": skills } }),
            ),
            cx,
        );
    }

    pub(super) fn apply_live_workflow_meta_form(&mut self, cx: &mut Context<Self>) {
        let Some(inputs) = &self.live_workflows.inputs else {
            return;
        };
        let name = inputs.meta_name.read(cx).value().trim().to_owned();
        let short_name = inputs.meta_short_name.read(cx).value().trim().to_owned();
        let description = inputs.meta_description.read(cx).value().trim().to_owned();
        let when = inputs.meta_when.read(cx).value().trim().to_owned();
        let mut patch = Map::new();
        if !name.is_empty() {
            patch.insert("name".into(), json!(name));
        }
        patch.insert("shortName".into(), json!(short_name));
        patch.insert("description".into(), json!(description));
        patch.insert("when".into(), json!(when));
        self.request_live_workflow_ast_edit(AstEditRequest::patch_meta(Value::Object(patch)), cx);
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

    /// Invalidates cached workflow library state after an out-of-band install (such as Marketplace
    /// `add.installWorkflow`) and forces a fresh `list` so opening the library immediately displays
    /// and selects the newly installed workflow instead of serving a stale cached snapshot.
    pub(crate) fn refresh_live_workflows_after_install(
        &mut self,
        installed_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let active = self.active;
        self.live_workflows.switch_row(active);
        self.live_workflows.dirty = true;
        self.live_workflows.pending_install_refresh = true;
        self.live_workflows.load_error = None;
        if let Some(wf_id) = installed_id
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
        {
            self.live_workflows.selected_id = Some(wf_id);
            self.live_workflows.mode = WorkflowMode::Browse;
            self.live_workflows.narrow_detail_open = true;
            self.live_workflows.loaded_yaml_for = None;
            self.live_workflows.loaded_yaml = None;
            self.live_workflows.read_error = None;
            self.live_workflows.review = None;
            self.live_workflows.review_show_full_yaml = false;
        }
        if self.live_workflows.list_pending.is_none() {
            self.request_live_workflows_list(cx);
        }
    }

    pub(crate) fn ensure_live_workflows_loaded(&mut self, cx: &mut Context<Self>) {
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
            self.live_workflows.suggestions_loaded_sessions.clear();
            cx.notify();
        }
    }

    pub(crate) fn ensure_live_workflows_options_loaded(&mut self, cx: &mut Context<Self>) {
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
            cx.notify();
        }
    }

    pub(super) fn leave_live_workflow_submode(&mut self, cx: &mut Context<Self>) {
        self.live_workflows.stash_active_draft_if_dirty();
        self.live_workflows.mode = WorkflowMode::Browse;
        self.live_workflows.action_error = None;
        self.live_workflows.confirm_remove_id = None;
        cx.notify();
    }

    pub(crate) fn live_workflows_history_detail_id(&self) -> Option<&str> {
        match &self.live_workflows.mode {
            WorkflowMode::Create | WorkflowMode::Add | WorkflowMode::Community(_) => None,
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
            WorkflowMode::Browse
            | WorkflowMode::Add
            | WorkflowMode::Community(_)
            | WorkflowMode::Start(_) => false,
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
        self.live_workflows.confirm_remove_id = None;
        if !same {
            self.live_workflows.review_show_full_yaml = false;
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
        self.live_workflows.clear_editor_history();
        self.sync_live_workflows_editor_input(window, cx);
        self.validate_live_workflow_draft(cx);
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
            self.validate_live_workflow_draft(cx);
        } else {
            self.live_workflows.editor_yaml.clear();
            self.live_workflows.mode = WorkflowMode::Browse;
            self.sync_live_workflows_editor_input(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn open_live_workflow_edit(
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
            self.validate_live_workflow_draft(cx);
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
        } else {
            self.validate_live_workflow_draft(cx);
        }
        cx.notify();
    }

    pub(super) fn undo_live_workflow_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prev) = self.live_workflows.yaml_undo_stack.pop() else {
            return;
        };
        if self.live_workflows.yaml_redo_stack.len() >= 64 {
            self.live_workflows.yaml_redo_stack.remove(0);
        }
        self.live_workflows
            .yaml_redo_stack
            .push(self.live_workflows.editor_yaml.clone());
        self.live_workflows.editor_yaml = prev;
        self.live_workflows.editor_dirty = true;
        self.sync_live_workflows_editor_input(window, cx);
        self.validate_live_workflow_draft(cx);
        cx.notify();
    }

    pub(super) fn redo_live_workflow_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(next) = self.live_workflows.yaml_redo_stack.pop() else {
            return;
        };
        if self.live_workflows.yaml_undo_stack.len() >= 64 {
            self.live_workflows.yaml_undo_stack.remove(0);
        }
        self.live_workflows
            .yaml_undo_stack
            .push(self.live_workflows.editor_yaml.clone());
        self.live_workflows.editor_yaml = next;
        self.live_workflows.editor_dirty = true;
        self.sync_live_workflows_editor_input(window, cx);
        self.validate_live_workflow_draft(cx);
        cx.notify();
    }

    pub(super) fn request_live_workflow_ast_edit(
        &mut self,
        req: AstEditRequest,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_workflows.is_ast_editing()
            || self.live_workflows.is_mutating()
        {
            return;
        }
        let text = self.live_workflows.editor_yaml.clone();
        if text.trim().is_empty() {
            return;
        }
        let mut payload = Map::new();
        payload.insert("action".into(), json!("editAst"));
        payload.insert("text".into(), json!(text));
        payload.insert("op".into(), json!(req.op));
        if let Some(sid) = req.step_id {
            payload.insert("stepId".into(), json!(sid));
        }
        if let Some(m) = req.mode {
            payload.insert("mode".into(), json!(m));
        }
        if let Some(dir) = req.direction {
            payload.insert("direction".into(), json!(dir));
        }
        if let Some(name) = req.name {
            payload.insert("name".into(), json!(name));
        }
        if let Some(target) = req.target_node_id {
            payload.insert("targetNodeId".into(), json!(target));
        }
        if let Some(patch) = req.step_patch {
            payload.insert("stepPatch".into(), patch);
        }
        if let Some(patch) = req.meta_patch {
            payload.insert("metaPatch".into(), patch);
        }
        let id = self.active;
        if let Some(token) = self.send_service("workflows", id, Value::Object(payload), cx) {
            self.live_workflows.ast_edit_pending = Some(PendingSlot { id, token });
            self.live_workflows.action_error = None;
            cx.notify();
        }
    }

    pub(super) fn copy_live_workflow_yaml(&mut self, text: String, cx: &mut Context<Self>) {
        if text.is_empty() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        let msg = self
            .theme
            .tr("Copied workflow YAML.", "已复制工作流 YAML。");
        self.live_workflows.action_notice = Some(msg.to_owned());
        self.notice(msg, cx);
        cx.notify();
    }

    pub(super) fn export_live_workflow_yaml(
        &mut self,
        suggested_name: String,
        text: String,
        cx: &mut Context<Self>,
    ) {
        if text.trim().is_empty() {
            return;
        }
        let safe_stem: String = suggested_name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        let file_name = if safe_stem.trim_matches('-').is_empty() {
            "workflow.yaml".to_owned()
        } else {
            format!("{}.yaml", safe_stem.trim_matches('-'))
        };
        let home = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let dialog = cx.prompt_for_new_path(&home, Some(&file_name));
        cx.spawn(async move |this, cx| {
            let result = match dialog.await {
                Ok(Ok(Some(path))) => {
                    cx.background_executor()
                        .spawn(async move { std::fs::write(&path, text.as_bytes()) })
                        .await
                }
                Ok(Ok(None)) => return,
                _ => Err(std::io::Error::other("File dialog unavailable")),
            };
            let _ = this.update(cx, |app, cx| match result {
                Ok(()) => {
                    let msg = app
                        .theme
                        .tr("Exported workflow YAML file.", "已导出工作流 YAML 文件。");
                    app.live_workflows.action_notice = Some(msg.to_owned());
                    app.notice(msg, cx);
                    cx.notify();
                }
                Err(_) => {
                    app.notice(
                        app.theme.tr(
                            "Could not export the workflow YAML file.",
                            "导出工作流 YAML 文件失败。",
                        ),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    pub(super) fn pick_live_workflow_import_file(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_live_workflows_inputs(window, cx);
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        let inputs_name = self
            .live_workflows
            .inputs
            .as_ref()
            .map(|i| i.add_file_name.clone());
        let inputs_yaml = self
            .live_workflows
            .inputs
            .as_ref()
            .map(|i| i.add_file_yaml.clone());
        cx.spawn_in(window, async move |this, cx| {
            let path = match rx.await {
                Ok(Ok(Some(mut paths))) => paths.pop(),
                _ => None,
            };
            let Some(path) = path else {
                return;
            };
            let read_res = cx
                .background_executor()
                .spawn(async move {
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().trim().to_owned())
                        .filter(|n| !n.is_empty())
                        .unwrap_or_else(|| "imported-workflow.yaml".to_owned());
                    let bytes = std::fs::read(&path)?;
                    if bytes.len() > MAX_YAML_BYTES {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "too_large",
                        ));
                    }
                    let text = String::from_utf8(bytes).map_err(|_| {
                        std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid_utf8")
                    })?;
                    Ok::<(String, String), std::io::Error>((name, text))
                })
                .await;
            let _ = this.update_in(cx, |app, window, cx| match read_res {
                Ok((name, text)) => {
                    app.live_workflows.add_tab_file = true;
                    app.live_workflows.action_error = None;
                    if let Some(ent) = inputs_name {
                        ent.update(cx, |s, cx| s.set_value(name, window, cx));
                    }
                    if let Some(ent) = inputs_yaml {
                        ent.update(cx, |s, cx| s.set_value(text, window, cx));
                    }
                    cx.notify();
                }
                Err(_) => {
                    app.notice(
                        app.theme.tr(
                            "Could not read the selected YAML file (must be UTF-8 and <= 256 KB).",
                            "无法读取所选 YAML 文件（需为 UTF-8 且不超过 256 KB）。",
                        ),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    pub(super) fn plan_live_workflow_preset(
        &mut self,
        instruction: &'static str,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_workflows.is_planning() {
            return;
        }
        let current_yaml = self.live_workflows.editor_yaml.trim().to_owned();
        let current_yaml = (!current_yaml.is_empty()).then_some(current_yaml);
        self.send_live_workflow_plan(instruction.to_owned(), current_yaml, None, cx);
    }

    pub(super) fn save_live_workflow_as_copy(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_workflows.is_mutating() {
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
            json!({
                "action": "save",
                "text": text,
                "approve": true,
            }),
            cx,
        ) {
            self.live_workflows.action_error = None;
            self.live_workflows.action_notice = None;
            self.live_workflows.pending_run_after_save = false;
            self.live_workflows.mutation_pending = Some(MutationPending {
                id,
                token,
                kind: MutationKind::Save,
            });
            cx.notify();
        }
    }

    pub(super) fn run_live_workflow_from_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let WorkflowMode::Edit(id) = self.live_workflows.mode.clone()
            && !self.live_workflows.editor_dirty
            && self
                .live_workflows
                .workflow_by_id(&id)
                .is_some_and(|w| w.usable)
        {
            self.open_live_workflow_start(id, window, cx);
            return;
        }
        self.live_workflows.pending_run_after_save = true;
        self.save_live_workflow_draft(true, cx);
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

    pub(super) fn open_live_workflow_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_live_workflows_inputs(window, cx);
        self.live_workflows.stash_active_draft_if_dirty();
        self.live_workflows.mode = WorkflowMode::Add;
        self.live_workflows.action_error = None;
        self.live_workflows.action_notice = None;
        cx.notify();
    }

    pub(super) fn submit_live_workflow_add(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_workflows.is_mutating() {
            return;
        }
        let Some(inputs) = &self.live_workflows.inputs else {
            return;
        };
        let payload = if self.live_workflows.add_tab_file {
            let mut name = inputs.add_file_name.read(cx).value().trim().to_owned();
            if name.is_empty() {
                name = "imported-workflow.yaml".to_owned();
            } else if !name.ends_with(".yaml") && !name.ends_with(".yml") {
                name.push_str(".yaml");
            }
            let text = inputs.add_file_yaml.read(cx).value().to_string();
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
            json!({
                "action": "add",
                "kind": "file",
                "name": name,
                "text": text,
            })
        } else {
            let url = inputs.add_url.read(cx).value().trim().to_owned();
            if url.is_empty() {
                self.live_workflows.action_error = Some("invalid_request".into());
                cx.notify();
                return;
            }
            json!({
                "action": "add",
                "kind": "url",
                "url": url,
            })
        };
        let id = self.active;
        if let Some(token) = self.send_service("workflows", id, payload, cx) {
            self.live_workflows.action_error = None;
            self.live_workflows.action_notice = None;
            self.live_workflows.mutation_pending = Some(MutationPending {
                id,
                token,
                kind: MutationKind::Add,
            });
            cx.notify();
        }
    }

    pub(super) fn plan_live_workflow_in_editor(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_workflows.is_planning() {
            return;
        }
        let prompt = self
            .live_workflows
            .inputs
            .as_ref()
            .map(|i| i.ai_plan_prompt.read(cx).value().trim().to_owned())
            .unwrap_or_default();
        if prompt.is_empty() {
            self.live_workflows.action_error = Some("empty_text".into());
            cx.notify();
            return;
        }
        let current_yaml = self.live_workflows.editor_yaml.trim().to_owned();
        let current_yaml = (!current_yaml.is_empty()).then_some(current_yaml);
        self.send_live_workflow_plan(prompt, current_yaml, None, cx);
    }

    pub(crate) fn plan_workflow_from_composer(
        &mut self,
        prompt: String,
        project_path: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_workflows.is_planning() {
            return;
        }
        let current_yaml = self
            .live_workflows
            .owns_composer_plan(self.active, &project_path)
            .then(|| self.live_workflows.last_plan_yaml.clone())
            .flatten();
        self.send_live_workflow_plan(prompt, current_yaml, Some(project_path), cx);
    }

    fn send_live_workflow_plan(
        &mut self,
        prompt: String,
        current_yaml: Option<String>,
        project_path: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.live_workflows.plan_seq += 1;
        let plan_id = format!("wfplan-{}", self.live_workflows.plan_seq);
        let mut payload = Map::new();
        payload.insert("action".into(), json!("plan"));
        payload.insert("planId".into(), json!(plan_id.clone()));
        payload.insert("prompt".into(), json!(prompt));
        if let Some(yaml) = current_yaml {
            payload.insert("currentYaml".into(), json!(yaml));
        }
        if let Some(proj) = &project_path {
            payload.insert("projectPath".into(), json!(proj));
        }
        let agent_id = self.live_workflows.default_selectable_agent_id();
        if !agent_id.is_empty() {
            payload.insert("agentId".into(), json!(agent_id));
        }
        let id = self.active;
        if let Some(token) = self.send_service("workflows", id, Value::Object(payload), cx) {
            self.live_workflows.action_error = None;
            self.live_workflows.plan_pending = Some(PlanPending {
                id,
                token,
                plan_id,
                composer_project: project_path,
            });
            cx.notify();
        }
    }

    pub(crate) fn cancel_live_workflow_plan(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = self.live_workflows.plan_pending.take() else {
            return;
        };
        if self.live.is_some() && self.services_ready() {
            let id = self.active;
            let _ = self.send_service(
                "workflows",
                id,
                json!({
                    "action": "cancelPlan",
                    "planId": pending.plan_id,
                }),
                cx,
            );
        }
        cx.notify();
    }

    pub(super) fn save_live_workflow_draft(&mut self, approve: bool, cx: &mut Context<Self>) {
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
        if approve {
            payload.insert("approve".into(), json!(true));
        }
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

    /// Directly approves the currently shown workflow YAML or waiting pending version by exact SHA-256 hash
    /// (matches upstream: no extra second confirmation dialog once the review card is displayed).
    pub(super) fn approve_live_workflow(
        &mut self,
        workflow_id: String,
        target_hash: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_workflows.is_mutating() {
            return;
        }
        let hash = target_hash.or_else(|| {
            self.live_workflows
                .review_for(&workflow_id)
                .filter(|r| r.reviewable)
                .and_then(|r| r.review_hash.clone())
        });
        let Some(hash) = hash else {
            self.live_workflows.action_error = Some("conflict".into());
            self.request_live_workflow_read(workflow_id, cx);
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

    pub(super) fn keep_my_live_workflow(
        &mut self,
        workflow_id: String,
        hash: String,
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
                "action": "keepMine",
                "workflowId": workflow_id,
                "hash": hash,
            }),
            cx,
        ) {
            self.live_workflows.action_error = None;
            self.live_workflows.action_notice = None;
            self.live_workflows.mutation_pending = Some(MutationPending {
                id,
                token,
                kind: MutationKind::KeepMine(workflow_id),
            });
            cx.notify();
        }
    }

    pub(super) fn undo_live_workflow_approve(
        &mut self,
        workflow_id: String,
        copy_id: String,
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
                "action": "undoApprove",
                "workflowId": workflow_id,
                "copyId": copy_id,
            }),
            cx,
        ) {
            self.live_workflows.action_error = None;
            self.live_workflows.action_notice = None;
            self.live_workflows.mutation_pending = Some(MutationPending {
                id,
                token,
                kind: MutationKind::UndoApprove(workflow_id),
            });
            cx.notify();
        }
    }

    /// Opens a Kettu Marketplace community workflow detail view (`market.communityWorkflow`).
    /// Main thread can wire Marketplace workflow listing clicks directly to this entry point.
    pub(crate) fn open_live_community_workflow(
        &mut self,
        listing_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_live_workflows(window, cx);
        if self.live.is_none() {
            return;
        }
        self.live_workflows.stash_active_draft_if_dirty();
        self.live_workflows.mode = WorkflowMode::Community(listing_id.clone());
        self.live_workflows.narrow_detail_open = true;
        self.live_workflows.action_error = None;
        self.live_workflows.action_notice = None;
        self.request_live_community_workflow(listing_id, cx);
    }

    pub(super) fn request_live_community_workflow(
        &mut self,
        listing_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        self.live_workflows.bound_row = Some(id);
        self.live_workflows.community = Some(CommunityWorkflowView {
            listing_id: listing_id.clone(),
            loading: true,
            ..Default::default()
        });
        if let Some(token) = self.send_service(
            "workflows",
            id,
            json!({
                "action": "communityWorkflow",
                "id": listing_id,
            }),
            cx,
        ) {
            self.live_workflows.community_pending = Some(CommunityPending {
                id,
                token,
                listing_id,
            });
            cx.notify();
        }
    }

    /// Installs a community workflow listing (`market.addCommunityWorkflow`). When `approve` is
    /// true, approves the first install in one step (matching upstream).
    pub(crate) fn install_live_community_workflow(
        &mut self,
        listing_id: String,
        approve: bool,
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
                "action": "addCommunityWorkflow",
                "id": listing_id,
                "approve": approve,
                "update": false,
            }),
            cx,
        ) {
            self.live_workflows.bound_row = Some(id);
            self.live_workflows.action_error = None;
            self.live_workflows.mutation_pending = Some(MutationPending {
                id,
                token,
                kind: MutationKind::AddCommunity {
                    listing_id,
                    update: false,
                },
            });
            cx.notify();
        }
    }

    /// Fetches a newer version of an installed community workflow (`market.addCommunityWorkflow`
    /// without auto-approval) so the user can compare and approve it in `VersionApproval`.
    pub(crate) fn upgrade_live_community_workflow(
        &mut self,
        listing_id: String,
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
                "action": "addCommunityWorkflow",
                "id": listing_id,
                "approve": false,
                "update": true,
            }),
            cx,
        ) {
            self.live_workflows.bound_row = Some(id);
            self.live_workflows.action_error = None;
            self.live_workflows.mutation_pending = Some(MutationPending {
                id,
                token,
                kind: MutationKind::AddCommunity {
                    listing_id,
                    update: true,
                },
            });
            cx.notify();
        }
    }

    pub(super) fn check_live_workflow_update(
        &mut self,
        workflow_id: String,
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
                "action": "update",
                "workflowId": workflow_id,
            }),
            cx,
        ) {
            self.live_workflows.action_error = None;
            self.live_workflows.mutation_pending = Some(MutationPending {
                id,
                token,
                kind: MutationKind::Update(workflow_id),
            });
            cx.notify();
        }
    }

    pub(super) fn live_session_id_for(&self, session_ix: usize) -> Option<String> {
        let session = self.sessions.get(session_ix)?;
        if !session.session_available() {
            return None;
        }
        session.live.session_key().map(str::to_owned)
    }

    pub(super) fn ensure_workflow_suggestions_loaded(
        &mut self,
        session_id: &str,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || self
                .live_workflows
                .suggestions_loaded_sessions
                .contains(session_id)
            || self
                .live_workflows
                .suggestions_pending
                .as_ref()
                .is_some_and(|p| p.session_id == session_id)
        {
            return;
        }
        self.request_workflow_suggestions(session_id.to_owned(), cx);
    }

    /// Loads workflow suggestion cards for a session (`workflows.suggestions`).
    pub(crate) fn request_workflow_suggestions(
        &mut self,
        session_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "workflows",
            id,
            json!({
                "action": "suggestions",
                "sessionId": session_id,
            }),
            cx,
        ) {
            self.live_workflows.suggestions_pending = Some(SuggestionsPending {
                id,
                token,
                session_id,
            });
            cx.notify();
        }
    }

    /// Reads the YAML file drawn by a workflow suggestion card (`workflows.suggestionFile`).
    pub(crate) fn request_workflow_suggestion_file(
        &mut self,
        suggestion_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "workflows",
            id,
            json!({
                "action": "suggestionFile",
                "id": suggestion_id,
            }),
            cx,
        ) {
            self.live_workflows.suggestion_file_pending = Some(SuggestionFilePending {
                id,
                token,
                suggestion_id,
            });
            cx.notify();
        }
    }

    pub(super) fn close_workflow_suggestion_file_preview(&mut self, cx: &mut Context<Self>) {
        if self.live_workflows.suggestion_file_preview.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn set_workflow_suggestion_permission_mode(
        &mut self,
        suggestion_id: String,
        mode: Option<&'static str>,
        cx: &mut Context<Self>,
    ) {
        match mode {
            Some(m) => {
                self.live_workflows
                    .suggestion_permission_modes
                    .insert(suggestion_id, m);
            }
            None => {
                self.live_workflows
                    .suggestion_permission_modes
                    .remove(&suggestion_id);
            }
        }
        cx.notify();
    }

    /// Answers a workflow suggestion card (`workflows.answerSuggestion`).
    pub(crate) fn answer_workflow_suggestion(
        &mut self,
        suggestion_id: String,
        answer: &'static str,
        permission_mode: Option<&'static str>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_workflows.is_mutating() {
            return;
        }
        let mut payload = Map::new();
        payload.insert("action".into(), json!("answerSuggestion"));
        payload.insert("id".into(), json!(suggestion_id.clone()));
        payload.insert("answer".into(), json!(answer));
        if let Some(pm) = permission_mode {
            payload.insert("permissionMode".into(), json!(pm));
        }
        let id = self.active;
        if let Some(token) = self.send_service("workflows", id, Value::Object(payload), cx) {
            self.live_workflows.action_error = None;
            self.live_workflows.mutation_pending = Some(MutationPending {
                id,
                token,
                kind: MutationKind::AnswerSuggestion(suggestion_id),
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

    pub(crate) fn open_live_workflow_plan_in_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self
            .live_workflows
            .owns_composer_plan(self.active, &self.sessions[self.active].project)
        {
            self.open_live_workflow_new(window, cx);
            return;
        }
        let Some(yaml) = self.live_workflows.last_plan_yaml.clone() else {
            self.open_live_workflow_new(window, cx);
            return;
        };
        self.open_live_workflows(window, cx);
        if self.live.is_none() {
            return;
        }
        self.ensure_live_workflows_inputs(window, cx);
        self.live_workflows.stash_active_draft_if_dirty();
        self.live_workflows.mode = WorkflowMode::Create;
        self.live_workflows.narrow_detail_open = true;
        self.live_workflows.editor_yaml = yaml;
        self.live_workflows.editor_dirty = true;
        self.live_workflows.validation = ValidationReport::default();
        self.live_workflows.action_error = None;
        self.sync_live_workflows_editor_input(window, cx);
        cx.notify();
    }

    pub(crate) fn open_live_workflow_start(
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

    /// Directly starts the selected workflow task (matches upstream: runs `tasks.checkRoles` first
    /// when any agent step names a role, and launches directly without an extra confirmation dialog).
    pub(super) fn start_live_workflow_task(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_workflows.is_mutating()
            || self.live_workflows.is_checking_roles()
        {
            return;
        }
        let WorkflowMode::Start(wf_id) = self.live_workflows.mode.clone() else {
            return;
        };
        if !self.live_workflows.start_options_ready() {
            return;
        }
        let Some(wf) = self.live_workflows.workflow_by_id(&wf_id).cloned() else {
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

        let has_roles = wf
            .steps
            .iter()
            .any(|s| s.by == "agent" && s.role.as_deref().is_some_and(|r| !r.is_empty()));
        let already_checked =
            self.live_workflows.start_draft.roles_checked_for.as_deref() == Some(wf_id.as_str());
        if has_roles && !already_checked {
            let id = self.active;
            if let Some(token) = self.send_service(
                "workflows",
                id,
                json!({
                    "action": "checkRoles",
                    "workflowId": wf_id,
                }),
                cx,
            ) {
                self.live_workflows.action_error = None;
                self.live_workflows.role_check_pending = Some(RoleCheckPending {
                    id,
                    token,
                    workflow_id: wf_id,
                    auto_start: true,
                    composer: None,
                });
                cx.notify();
            }
            return;
        }

        self.send_live_workflow_start(already_checked, cx);
    }

    fn send_live_workflow_start(&mut self, roles_checked: bool, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_workflows.is_mutating() {
            return;
        }
        let WorkflowMode::Start(wf_id) = self.live_workflows.mode.clone() else {
            return;
        };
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
        if let Some(pm) = self.live_workflows.start_draft.permission_mode.clone() {
            payload.insert("permissionMode".into(), json!(pm));
        }
        if self.live_workflows.start_draft.step_model_auto {
            payload.insert("stepModel".into(), json!({ "mode": "auto" }));
        }
        if let Some(max_r) = self.live_workflows.start_draft.max_rounds {
            payload.insert("maxRounds".into(), json!(max_r));
        }
        if let Some(max_m) = self.live_workflows.start_draft.max_duration_minutes {
            payload.insert("maxDurationMinutes".into(), json!(max_m));
        }
        if self.live_workflows.start_draft.worktree_enabled {
            payload.insert("worktree".into(), json!({ "kind": "new" }));
        }
        if self.live_workflows.start_draft.ignore_plan_limits {
            payload.insert("ignorePlanLimits".into(), json!(true));
        }
        if roles_checked {
            payload.insert("rolesChecked".into(), json!(true));
        }

        let id = self.active;
        if let Some(token) = self.send_service("workflows", id, Value::Object(payload), cx) {
            self.live_workflows.action_error = None;
            self.live_workflows.mutation_pending = Some(MutationPending {
                id,
                token,
                kind: MutationKind::Start {
                    project: started_project,
                    composer: None,
                },
            });
            cx.notify();
        }
    }

    /// Submits a live library workflow from the composer, running `tasks.checkRoles`
    /// first when any agent step names a role (matching upstream `workflow-role-check.ts`).
    /// Keep the draft until a matching task start is acknowledged by the host.
    pub(crate) fn submit_workflow_from_composer(
        &mut self,
        workflow_id: String,
        project_path: String,
        agent_id: String,
        text: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_workflows.is_mutating()
            || self.live_workflows.is_checking_roles()
        {
            return;
        }
        let has_roles = self
            .live_workflows
            .workflow_by_id(&workflow_id)
            .is_some_and(|wf| {
                wf.steps
                    .iter()
                    .any(|s| s.by == "agent" && s.role.as_deref().is_some_and(|r| !r.is_empty()))
            });
        let already_seen = self.live_workflows.composer_roles_seen(&workflow_id);
        let has_missing = self
            .live_workflows
            .composer_role_check(&workflow_id)
            .is_some_and(|rc| !rc.missing.is_empty());

        let pending = ComposerPendingStart {
            workflow_id,
            project_path,
            from_session_id: self.live_session_id_for(self.active),
            agent_id,
            text,
        };
        if has_roles && (!already_seen || has_missing) {
            let id = self.active;
            if let Some(token) = self.send_service(
                "workflows",
                id,
                json!({
                    "action": "checkRoles",
                    "workflowId": pending.workflow_id,
                }),
                cx,
            ) {
                self.live_workflows.bound_row = Some(id);
                self.live_workflows.action_error = None;
                self.live_workflows.role_check_pending = Some(RoleCheckPending {
                    id,
                    token,
                    workflow_id: pending.workflow_id.clone(),
                    auto_start: true,
                    composer: Some(pending),
                });
                cx.notify();
            }
            return;
        }

        self.start_workflow_from_composer(pending, already_seen, cx);
    }

    /// Launches a live library workflow directly from the composer.
    fn start_workflow_from_composer(
        &mut self,
        pending: ComposerPendingStart,
        roles_checked: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_workflows.is_mutating() {
            return;
        }
        let id = self.active;
        let mut payload = Map::new();
        payload.insert("action".into(), json!("start"));
        payload.insert("workflowId".into(), json!(pending.workflow_id));
        payload.insert("projectPath".into(), json!(pending.project_path));
        payload.insert("agentId".into(), json!(pending.agent_id));
        payload.insert("text".into(), json!(pending.text.trim()));
        if let Some(session_id) = &pending.from_session_id {
            payload.insert("from".into(), json!({ "sessionId": session_id }));
        }
        if roles_checked {
            payload.insert("rolesChecked".into(), json!(true));
        }
        if let Some(token) = self.send_service("workflows", id, Value::Object(payload), cx) {
            self.live_workflows.bound_row = Some(id);
            self.live_workflows.action_error = None;
            self.live_workflows.mutation_pending = Some(MutationPending {
                id,
                token,
                kind: MutationKind::Start {
                    project: pending.project_path.clone(),
                    composer: Some(pending),
                },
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
                approved_text: None,
                review_hash: Some("a".repeat(64)),
                reviewable: true,
                blocked_reason: None,
                pending: None,
                summary: WireReviewSummary::default(),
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
                ..Default::default()
            },
            mutation_pending: Some(MutationPending {
                id: 0,
                token: 21,
                kind: MutationKind::Start {
                    project: "/repo/kettu".into(),
                    composer: None,
                },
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
    }

    #[test]
    fn changed_push_event_marks_dirty_for_reload_and_stales_review() {
        let mut state = State {
            loaded: true,
            review: Some(ReviewSnapshot {
                workflow_id: "feature-flow".into(),
                approved_text: None,
                review_hash: Some("b".repeat(64)),
                reviewable: true,
                blocked_reason: None,
                pending: None,
                summary: WireReviewSummary::default(),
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
                ..Default::default()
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
                ..Default::default()
            },
            mutation_pending: Some(MutationPending {
                id: 0,
                token: 30,
                kind: MutationKind::Start {
                    project: "/repo/project-a".into(),
                    composer: None,
                },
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
    fn returning_to_a_workflow_draft_waits_for_its_detached_start() {
        let mut state = State {
            bound_row: Some(0),
            mutation_pending: Some(MutationPending {
                id: 0,
                token: 12,
                kind: MutationKind::Start {
                    project: "/one".into(),
                    composer: Some(ComposerPendingStart {
                        workflow_id: "build".into(),
                        project_path: "/one".into(),
                        from_session_id: None,
                        agent_id: "codex".into(),
                        text: "Draft".into(),
                    }),
                },
            }),
            ..Default::default()
        };
        state.switch_row(1);
        assert!(!state.composer_busy(1));
        state.switch_row(0);
        assert!(state.composer_busy(0));
        let fx = state.apply_response(0, 0, 12, Err("timeout".into()));
        assert_eq!(fx.notice, Some("start_failed"));
        assert!(!state.composer_busy(0));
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
                kind: MutationKind::Start {
                    project: "/repo/project-a".into(),
                    composer: None,
                },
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

    #[test]
    fn plan_keep_mine_undo_approve_and_role_check_update_state() {
        let mut state = State {
            bound_row: Some(0),
            mode: WorkflowMode::Create,
            plan_pending: Some(PlanPending {
                id: 0,
                token: 60,
                plan_id: "wfplan-1".into(),
                composer_project: None,
            }),
            ..Default::default()
        };
        let fx_plan = state.apply_response(
            0,
            0,
            60,
            Ok(json!({
                "action": "plan",
                "yaml": "format: 2\nname: Planned Flow\nsteps:\n  - id: s1\n    name: Build\n    mode: auto\n    by: agent\n    handIn: code\n",
                "summary": "Generated 1-step build workflow",
                "valid": true,
                "problems": [],
                "stepCount": 1
            })),
        );
        assert!(fx_plan.changed);
        assert!(fx_plan.sync_editor_yaml);
        assert_eq!(
            state.last_plan_summary(),
            Some("Generated 1-step build workflow")
        );
        assert!(state.editor_dirty);
        assert!(state.validation.valid);

        // Approve returning replacedCopy populates undo_approve banner.
        state.mutation_pending = Some(MutationPending {
            id: 0,
            token: 61,
            kind: MutationKind::Approve("feature-flow".into()),
        });
        let fx_approve = state.apply_response(
            0,
            0,
            61,
            Ok(json!({
                "action": "approve",
                "workflow": sample_snapshot()["workflows"][0],
                "replacedCopy": "feature-flow-copy",
                "refreshed": true,
                "workflows": sample_snapshot()["workflows"],
                "defaultYaml": "format: 2\nname: Demo\nsteps: []\n"
            })),
        );
        assert!(fx_approve.changed);
        assert_eq!(
            state.undo_approve.as_ref().map(|u| u.copy_id.as_str()),
            Some("feature-flow-copy")
        );

        // Undo approve clears undo banner.
        state.mutation_pending = Some(MutationPending {
            id: 0,
            token: 62,
            kind: MutationKind::UndoApprove("feature-flow".into()),
        });
        let fx_undo = state.apply_response(
            0,
            0,
            62,
            Ok(json!({
                "action": "undoApprove",
                "workflow": sample_snapshot()["workflows"][0],
                "refreshed": true,
                "workflows": sample_snapshot()["workflows"],
                "defaultYaml": "format: 2\nname: Demo\nsteps: []\n"
            })),
        );
        assert!(fx_undo.changed);
        assert!(state.undo_approve.is_none());

        // Role check with no missing/unchecked triggers auto-start.
        state.role_check_pending = Some(RoleCheckPending {
            id: 0,
            token: 63,
            workflow_id: "feature-flow".into(),
            auto_start: true,
            composer: None,
        });
        let fx_roles = state.apply_response(
            0,
            0,
            63,
            Ok(json!({
                "action": "checkRoles",
                "missing": [],
                "unchecked": []
            })),
        );
        assert!(fx_roles.changed);
        assert!(fx_roles.proceed_start_after_roles);
        assert_eq!(
            state.start_draft.roles_checked_for.as_deref(),
            Some("feature-flow")
        );
    }

    #[test]
    fn suggestions_push_and_list_update_session_cards() {
        let mut state = State {
            bound_row: Some(0),
            suggestions_pending: Some(SuggestionsPending {
                id: 0,
                token: 70,
                session_id: "sess-1".into(),
            }),
            ..Default::default()
        };
        let card = json!({
            "id": "sug-1",
            "sessionId": "sess-1",
            "purpose": "run",
            "workflowName": "Release Flow",
            "workflowDescription": "Ship release",
            "stepCount": 2,
            "approves": false,
            "task": "Prepare release",
            "agentId": "codex",
            "answerKind": "pending",
            "startedTaskId": null,
            "savedWorkflowId": null
        });
        let fx_list = state.apply_response(
            0,
            0,
            70,
            Ok(json!({
                "action": "suggestions",
                "sessionId": "sess-1",
                "suggestions": [card]
            })),
        );
        assert!(fx_list.changed);
        assert!(state.suggestions_loaded_sessions.contains("sess-1"));
        assert_eq!(state.session_suggestions("sess-1").len(), 1);
        assert_eq!(state.session_suggestions("sess-1")[0].id, "sug-1");

        // Reading the suggestion YAML file stores preview text by suggestion id.
        state.suggestion_file_pending = Some(SuggestionFilePending {
            id: 0,
            token: 71,
            suggestion_id: "sug-1".into(),
        });
        assert!(state.is_suggestion_file_loading("sug-1"));
        let fx_file = state.apply_response(
            0,
            0,
            71,
            Ok(json!({
                "action": "suggestionFile",
                "id": "sug-1",
                "text": "format: 2\nname: Release Flow\nsteps: []\n"
            })),
        );
        assert!(fx_file.changed);
        assert!(!state.is_suggestion_file_loading("sug-1"));
        assert_eq!(
            state.suggestion_file_for("sug-1"),
            Some("format: 2\nname: Release Flow\nsteps: []\n")
        );

        // Answering start opens the started task and clears temporary permission mode selection.
        state
            .suggestion_permission_modes
            .insert("sug-1".into(), "auto");
        assert_eq!(state.suggestion_permission_mode("sug-1"), Some("auto"));
        state.mutation_pending = Some(MutationPending {
            id: 0,
            token: 72,
            kind: MutationKind::AnswerSuggestion("sug-1".into()),
        });
        assert!(state.is_answering_suggestion("sug-1"));
        let fx_answer = state.apply_response(
            0,
            0,
            72,
            Ok(json!({
                "action": "answerSuggestion",
                "suggestion": {
                    "id": "sug-1",
                    "sessionId": "sess-1",
                    "purpose": "start",
                    "workflowName": "Release Flow",
                    "workflowDescription": "Ship release",
                    "stepCount": 2,
                    "approves": false,
                    "task": "Prepare release",
                    "agentId": "codex",
                    "answerKind": "started",
                    "startedTaskId": "t-99",
                    "savedWorkflowId": null
                }
            })),
        );
        assert!(fx_answer.changed);
        assert_eq!(fx_answer.open_task_id.as_deref(), Some("t-99"));
        assert_eq!(state.suggestion_permission_mode("sug-1"), None);
        assert_eq!(
            state.session_suggestions("sess-1")[0]
                .started_task_id
                .as_deref(),
            Some("t-99")
        );

        // Push for another session shows up in other_session_suggestions; answering save reloads library.
        let fx_push = state.apply_response(
            0,
            0,
            0,
            Ok(json!({
                "event": "suggestion",
                "suggestion": {
                    "id": "sug-2",
                    "sessionId": "sess-2",
                    "purpose": "save",
                    "workflowName": "Audit Flow",
                    "workflowDescription": "Audit repo",
                    "stepCount": 3,
                    "approves": true,
                    "task": "",
                    "agentId": "codex",
                    "answerKind": "waiting",
                    "startedTaskId": null,
                    "savedWorkflowId": null
                }
            })),
        );
        assert!(fx_push.changed);
        let others = state.other_session_suggestions(Some("sess-1"));
        assert_eq!(others.len(), 1);
        assert_eq!(others[0].id, "sug-2");

        state.mutation_pending = Some(MutationPending {
            id: 0,
            token: 73,
            kind: MutationKind::AnswerSuggestion("sug-2".into()),
        });
        let fx_save = state.apply_response(
            0,
            0,
            73,
            Ok(json!({
                "action": "answerSuggestion",
                "suggestion": {
                    "id": "sug-2",
                    "sessionId": "sess-2",
                    "purpose": "save",
                    "workflowName": "Audit Flow",
                    "workflowDescription": "Audit repo",
                    "stepCount": 3,
                    "approves": true,
                    "task": "",
                    "agentId": "codex",
                    "answerKind": "saved",
                    "startedTaskId": null,
                    "savedWorkflowId": "audit-flow"
                }
            })),
        );
        assert!(fx_save.changed);
        assert!(fx_save.reload_list);
        assert_eq!(fx_save.notice, Some("suggestion_saved"));
    }

    #[test]
    fn community_workflow_preview_install_and_upgrade_update_state() {
        let mut state = State {
            bound_row: Some(0),
            mode: WorkflowMode::Community("listing-1".into()),
            community_pending: Some(CommunityPending {
                id: 0,
                token: 80,
                listing_id: "listing-1".into(),
            }),
            ..Default::default()
        };
        let fx_prev = state.apply_response(
            0,
            0,
            80,
            Ok(json!({
                "action": "communityWorkflow",
                "id": "listing-1",
                "version": "2.1.0",
                "problem": null,
                "workflow": {
                    "name": "Community Ship",
                    "description": "Community release flow",
                    "stepCount": 1,
                    "steps": [
                        { "id": "plan", "name": "Plan", "mode": "review", "by": "agent", "handIn": "document", "youReview": true, "role": null, "hint": null, "outcomes": [], "pin": null }
                    ],
                    "mcpTools": ["github"],
                    "skills": [],
                    "remoteHosts": [],
                    "agentStepCount": 1,
                    "humanGateCount": 1
                },
                "installedWorkflowId": null,
                "installedVersion": null,
                "takenDown": false
            })),
        );
        assert!(fx_prev.changed);
        let comm = state.community.as_ref().expect("community view populated");
        assert_eq!(comm.version.as_deref(), Some("2.1.0"));
        assert_eq!(comm.workflow.as_ref().map(|w| w.step_count), Some(1));

        // First install with approve: switches to Browse and selects installed workflow.
        state.mutation_pending = Some(MutationPending {
            id: 0,
            token: 81,
            kind: MutationKind::AddCommunity {
                listing_id: "listing-1".into(),
                update: false,
            },
        });
        let fx_inst = state.apply_response(
            0,
            0,
            81,
            Ok(json!({
                "action": "addCommunityWorkflow",
                "id": "listing-1",
                "update": false,
                "workflow": sample_snapshot()["workflows"][0],
                "refreshed": true,
                "workflows": sample_snapshot()["workflows"],
                "defaultYaml": "format: 2\nname: Demo\nsteps: []\n"
            })),
        );
        assert!(fx_inst.changed);
        assert_eq!(state.mode, WorkflowMode::Browse);
        assert_eq!(fx_inst.notice, Some("community_installed_approved"));
        assert_eq!(state.selected_id.as_deref(), Some("feature-flow"));
    }

    #[test]
    fn ast_edit_populates_undo_stack_steps_and_selection() {
        let mut state = State {
            mode: WorkflowMode::Create,
            editor_yaml: "format: 2\nname: Demo\nsteps: []\n".into(),
            ast_edit_pending: Some(PendingSlot { id: 0, token: 91 }),
            ..State::default()
        };
        let fx = state.apply_response(
            0,
            0,
            91,
            Ok(json!({
                "action": "editAst",
                "text": "format: 2\nname: Demo\nsteps:\n  - id: plan\n",
                "changed": true,
                "selectedStepId": "plan",
                "valid": true,
                "syntaxError": null,
                "problems": [],
                "stepCount": 1,
                "format": 2,
                "steps": [
                    { "id": "plan", "name": "Plan", "mode": "auto", "by": "agent", "handIn": "note", "youReview": false, "role": null, "hint": null, "outcomes": [], "pin": null }
                ]
            })),
        );
        assert!(fx.changed);
        assert!(fx.sync_editor_yaml);
        assert!(state.editor_dirty);
        assert_eq!(state.yaml_undo_stack.len(), 1);
        assert_eq!(state.editor_selected_step_id.as_deref(), Some("plan"));
        assert_eq!(state.validation.steps.len(), 1);
        assert_eq!(state.validation.format, Some(2));

        // YAML line diff & DAG topological stages (parallel split + back-edge).
        let diff = compute_yaml_diff_lines(
            "format: 2\nname: Old\n",
            "format: 2\nname: New\nmode: auto\n",
        );
        assert!(
            diff.iter()
                .any(|l| l.kind == YamlDiffKind::Context && l.text == "format: 2")
        );
        assert!(
            diff.iter()
                .any(|l| l.kind == YamlDiffKind::Removed && l.text == "name: Old")
        );
        assert!(
            diff.iter()
                .any(|l| l.kind == YamlDiffKind::Added && l.text == "name: New")
        );
        assert!(
            diff.iter()
                .any(|l| l.kind == YamlDiffKind::Added && l.text == "mode: auto")
        );

        let ast_steps = vec![
            WireAstStep {
                id: "plan".into(),
                name: "Plan".into(),
                mode: "auto".into(),
                output: "note".into(),
                prompt: String::new(),
                role: String::new(),
                host: String::new(),
                project: String::new(),
                hint: String::new(),
                you_review: false,
                tools: WireAstTools::default(),
                outcomes: vec![WireAstOutcome {
                    name: "Done".into(),
                    to: vec!["fe".into(), "be".into()],
                    end: None,
                    limit: None,
                }],
            },
            WireAstStep {
                id: "fe".into(),
                name: "Frontend".into(),
                mode: "auto".into(),
                output: "note".into(),
                prompt: String::new(),
                role: String::new(),
                host: String::new(),
                project: String::new(),
                hint: String::new(),
                you_review: false,
                tools: WireAstTools::default(),
                outcomes: vec![WireAstOutcome {
                    name: "Done".into(),
                    to: vec!["merge".into()],
                    end: None,
                    limit: None,
                }],
            },
            WireAstStep {
                id: "be".into(),
                name: "Backend".into(),
                mode: "auto".into(),
                output: "note".into(),
                prompt: String::new(),
                role: String::new(),
                host: String::new(),
                project: String::new(),
                hint: String::new(),
                you_review: false,
                tools: WireAstTools::default(),
                outcomes: vec![WireAstOutcome {
                    name: "Done".into(),
                    to: vec!["merge".into()],
                    end: None,
                    limit: None,
                }],
            },
            WireAstStep {
                id: "merge".into(),
                name: "Verify".into(),
                mode: "review".into(),
                output: "document".into(),
                prompt: String::new(),
                role: String::new(),
                host: String::new(),
                project: String::new(),
                hint: String::new(),
                you_review: true,
                tools: WireAstTools::default(),
                outcomes: vec![
                    WireAstOutcome {
                        name: "Fix".into(),
                        to: vec!["plan".into()],
                        end: None,
                        limit: Some(2),
                    },
                    WireAstOutcome {
                        name: "Ship".into(),
                        to: vec![],
                        end: Some("done".into()),
                        limit: None,
                    },
                ],
            },
        ];
        let stages = compute_workflow_dag_stages(&ast_steps);
        assert_eq!(stages.len(), 3);
        assert_eq!(stages[0].step_indices, vec![0]);
        assert_eq!(stages[1].step_indices, vec![1, 2]);
        assert_eq!(stages[2].step_indices, vec![3]);
    }

    #[test]
    fn install_refresh_requeues_stale_in_flight_list_and_keeps_new_selection() {
        let mut state = State {
            bound_row: Some(0),
            loaded: true,
            dirty: true,
            pending_install_refresh: true,
            selected_id: Some("market-new".into()),
            list_pending: Some(PendingSlot { id: 0, token: 70 }),
            ..Default::default()
        };

        // Pre-install list response arrives without `market-new`: must keep selected_id & reload.
        let fx_stale = state.apply_response(
            0,
            0,
            70,
            Ok(json!({
                "action": "list",
                "workflows": [
                    {
                        "id": "existing-flow",
                        "name": "Existing",
                        "shortName": null,
                        "description": "",
                        "when": null,
                        "format": 2,
                        "source": "user",
                        "readOnly": false,
                        "removable": true,
                        "hash": "a".repeat(64),
                        "approval": "approved",
                        "enabled": true,
                        "usable": true,
                        "stepCount": 1,
                        "sendBackLimit": null,
                        "maxRounds": null,
                        "maxDurationMinutes": null,
                        "problems": [],
                        "steps": []
                    }
                ],
                "defaultYaml": "format: 2\n"
            })),
        );
        assert!(fx_stale.reload_list);
        assert!(state.dirty);
        assert!(state.pending_install_refresh);
        assert_eq!(state.selected_id.as_deref(), Some("market-new"));
        assert_eq!(fx_stale.open_read_for, None);

        // Second fresh list arrives containing `market-new`: clears flags and triggers read.
        state.dirty = false;
        state.list_pending = Some(PendingSlot { id: 0, token: 71 });
        let fx_fresh = state.apply_response(
            0,
            0,
            71,
            Ok(json!({
                "action": "list",
                "workflows": [
                    {
                        "id": "market-new",
                        "name": "Market New",
                        "shortName": null,
                        "description": "",
                        "when": null,
                        "format": 2,
                        "source": "github",
                        "readOnly": false,
                        "removable": true,
                        "hash": "b".repeat(64),
                        "approval": "pending",
                        "enabled": true,
                        "usable": false,
                        "stepCount": 1,
                        "sendBackLimit": null,
                        "maxRounds": null,
                        "maxDurationMinutes": null,
                        "problems": [],
                        "steps": []
                    }
                ],
                "defaultYaml": "format: 2\n"
            })),
        );
        assert!(!fx_fresh.reload_list);
        assert!(!state.dirty);
        assert!(!state.pending_install_refresh);
        assert_eq!(state.selected_id.as_deref(), Some("market-new"));
        assert_eq!(fx_fresh.open_read_for.as_deref(), Some("market-new"));
    }

    #[test]
    fn changed_push_preserves_review_when_selected_hash_is_unchanged() {
        let same_hash = "c".repeat(64);
        let new_hash = "d".repeat(64);
        let mut state = State {
            bound_row: Some(0),
            loaded: true,
            selected_id: Some("ship-feature".into()),
            loaded_yaml_for: Some("ship-feature".into()),
            loaded_yaml: Some("format: 2\n".into()),
            review: Some(ReviewSnapshot {
                workflow_id: "ship-feature".into(),
                approved_text: None,
                review_hash: Some(same_hash.clone()),
                reviewable: true,
                blocked_reason: None,
                pending: None,
                summary: WireReviewSummary::default(),
            }),
            ..Default::default()
        };

        // Unrelated `workflows.changed` push marks list dirty without wiping review.
        let fx_push = state.apply_response(0, 0, 0, Ok(json!({ "event": "changed" })));
        assert!(fx_push.reload_list);
        assert!(
            state
                .review_for("ship-feature")
                .is_some_and(|r| r.reviewable)
        );

        // Refreshed list has the same hash -> review stays valid with no forced re-read.
        state.dirty = false;
        state.list_pending = Some(PendingSlot { id: 0, token: 80 });
        let fx_same = state.apply_response(
            0,
            0,
            80,
            Ok(json!({
                "action": "list",
                "workflows": [
                    {
                        "id": "ship-feature",
                        "name": "Ship Feature",
                        "shortName": null,
                        "description": "",
                        "when": null,
                        "format": 2,
                        "source": "user",
                        "readOnly": false,
                        "removable": true,
                        "hash": same_hash,
                        "approval": "pending",
                        "enabled": true,
                        "usable": false,
                        "stepCount": 1,
                        "sendBackLimit": null,
                        "maxRounds": null,
                        "maxDurationMinutes": null,
                        "problems": [],
                        "steps": []
                    }
                ]
            })),
        );
        assert!(
            state
                .review_for("ship-feature")
                .is_some_and(|r| r.reviewable)
        );
        assert_eq!(fx_same.open_read_for, None);

        // Refreshed list with a different hash marks review stale and triggers fresh read.
        state.list_pending = Some(PendingSlot { id: 0, token: 81 });
        let fx_diff = state.apply_response(
            0,
            0,
            81,
            Ok(json!({
                "action": "list",
                "workflows": [
                    {
                        "id": "ship-feature",
                        "name": "Ship Feature",
                        "shortName": null,
                        "description": "",
                        "when": null,
                        "format": 2,
                        "source": "user",
                        "readOnly": false,
                        "removable": true,
                        "hash": new_hash,
                        "approval": "pending",
                        "enabled": true,
                        "usable": false,
                        "stepCount": 1,
                        "sendBackLimit": null,
                        "maxRounds": null,
                        "maxDurationMinutes": null,
                        "problems": [],
                        "steps": []
                    }
                ]
            })),
        );
        assert_eq!(
            state
                .review_for("ship-feature")
                .and_then(|r| r.blocked_reason.as_deref()),
            Some("stale")
        );
        assert_eq!(fx_diff.open_read_for.as_deref(), Some("ship-feature"));
    }

    #[test]
    fn wire_workflow_item_rejects_legacy_plugin_sources_and_accepts_valid_origins() {
        let base = |source: &str, origin_kind: Option<&str>| {
            json!({
                "id": "wf-check",
                "name": "Workflow Check",
                "shortName": null,
                "description": "",
                "when": null,
                "format": 2,
                "source": source,
                "originKind": origin_kind,
                "readOnly": source == "official",
                "removable": source != "official",
                "approval": "approved",
                "enabled": true,
                "usable": true,
                "stepCount": 0,
                "sendBackLimit": null,
                "maxRounds": null,
                "maxDurationMinutes": null,
                "problems": [],
                "steps": []
            })
        };

        for (source, origin) in [
            ("user", None),
            ("community", Some("community")),
            ("github", Some("github")),
            ("file", Some("file")),
            ("agent", Some("agent")),
            ("official", None),
        ] {
            let item: WireWorkflowItem = serde_json::from_value(base(source, origin))
                .expect("valid workflow source/origin should deserialize");
            assert_eq!(item.source, source);
            assert_eq!(item.origin_kind.as_deref(), origin);
        }

        // Legacy plugin source or forged plugin origin must be rejected on deserialization.
        assert!(serde_json::from_value::<WireWorkflowItem>(base("plugin", None)).is_err());
        assert!(serde_json::from_value::<WireWorkflowItem>(base("user", Some("plugin"))).is_err());
    }
}
