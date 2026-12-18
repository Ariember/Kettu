//! Live workflows state, host service responses, validation and actions for GPUI `--live`.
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

#[derive(Clone, Debug, Default)]
pub(super) struct ValidationReport {
    pub(super) checked: bool,
    pub(super) valid: bool,
    pub(super) syntax_error: Option<String>,
    pub(super) problems: Vec<WireWorkflowProblem>,
    pub(super) step_count: usize,
}

#[derive(Clone, Debug, Default)]
pub(super) struct StartDraft {
    pub(super) project_path: String,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MutationKind {
    Save,
    SetEnabled,
    Pin,
    Start,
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
    read_pending: Option<ReadPending>,
    validate_pending: Option<PendingSlot>,
    mutation_pending: Option<MutationPending>,
    workflows: Vec<WireWorkflowItem>,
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
    yaml_preview_open: bool,
    editor_yaml: String,
    editor_dirty: bool,
    validation: ValidationReport,
    start_draft: StartDraft,
    inputs: Option<WorkflowInputs>,
    syncing_inputs: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotPayload {
    workflows: Vec<WireWorkflowItem>,
    agents: Vec<WireWorkflowAgent>,
    projects: Vec<WireWorkflowProject>,
    #[serde(default)]
    default_yaml: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadPayload {
    workflow: WireWorkflowItem,
    text: Option<String>,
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
    agents: Option<Vec<WireWorkflowAgent>>,
    #[serde(default)]
    projects: Option<Vec<WireWorkflowProject>>,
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
    agents: Option<Vec<WireWorkflowAgent>>,
    #[serde(default)]
    projects: Option<Vec<WireWorkflowProject>>,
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

    pub(super) fn default_selectable_project_path(&self) -> String {
        self.projects
            .iter()
            .find(|p| !p.missing)
            .map(|p| p.path.clone())
            .unwrap_or_default()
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

    fn apply_snapshot(
        &mut self,
        workflows: Vec<WireWorkflowItem>,
        agents: Vec<WireWorkflowAgent>,
        projects: Vec<WireWorkflowProject>,
        default_yaml: Option<String>,
    ) {
        self.workflows = workflows;
        self.agents = agents;
        self.projects = projects;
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
        }
        if self.selected_id.is_none()
            && let Some(first) = self.workflows.first()
        {
            self.selected_id = Some(first.id.clone());
        }
        // Keep start draft selections grounded in real projects/agents.
        if !self.start_draft.project_path.is_empty()
            && !self
                .projects
                .iter()
                .any(|p| !p.missing && p.path == self.start_draft.project_path)
        {
            self.start_draft.project_path = self.default_selectable_project_path();
            self.start_draft.confirm_open = false;
        }
        if !self.start_draft.agent_id.is_empty()
            && !self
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
        self.read_pending = None;
        self.validate_pending = None;
        self.mutation_pending = None;
        self.loaded = false;
        self.dirty = false;
        self.load_error = None;
        self.action_error = None;
        self.read_error = None;
        self.start_draft.confirm_open = false;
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
                fx.reload_list = true;
                fx.changed = true;
            }
            return fx;
        }

        // Reject stale responses for a different row.
        if id != active {
            return fx;
        }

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
                        self.apply_snapshot(
                            snap.workflows,
                            snap.agents,
                            snap.projects,
                            snap.default_yaml,
                        );
                        if let Some(sel) = self.selected_id.clone()
                            && self.loaded_yaml_for.as_deref() != Some(sel.as_str())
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
                        if self.mode == WorkflowMode::Edit(wf_id) && !self.editor_dirty {
                            self.editor_yaml = read.text.unwrap_or_default();
                            fx.sync_editor_yaml = true;
                        }
                    }
                    _ => {
                        self.read_error = Some("request_failed".into());
                    }
                },
                Err(code) => {
                    self.read_error = Some(code);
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
            fx.changed = true;
            match pending.kind {
                MutationKind::Save => match result {
                    Ok(val) => match serde_json::from_value::<SavePayload>(val) {
                        Ok(saved) => {
                            if !saved.saved {
                                // Keep editor draft untouched and surface exact YAML problems.
                                self.validation = ValidationReport {
                                    checked: true,
                                    valid: false,
                                    syntax_error: saved.syntax_error,
                                    problems: saved.problems,
                                    step_count: 0,
                                };
                                self.action_error = Some("yaml_invalid".into());
                            } else if let Some(wf) = saved.workflow {
                                let wf_id = wf.id.clone();
                                let needs_approval =
                                    wf.approval == "pending" || wf.approval == "changed";
                                let has_problems = !saved.problems.is_empty();
                                self.validation = ValidationReport {
                                    checked: true,
                                    valid: !has_problems,
                                    syntax_error: None,
                                    problems: saved.problems,
                                    step_count: wf.step_count,
                                };
                                if saved.refreshed
                                    && let (Some(wfs), Some(agents), Some(projects)) =
                                        (saved.workflows, saved.agents, saved.projects)
                                {
                                    self.apply_snapshot(wfs, agents, projects, saved.default_yaml);
                                } else {
                                    self.upsert_workflow(wf);
                                    self.dirty = true;
                                    fx.reload_list = true;
                                }
                                self.selected_id = Some(wf_id.clone());
                                self.loaded_yaml_for = Some(wf_id);
                                self.loaded_yaml = saved.text;
                                self.editor_dirty = false;
                                self.action_error = None;
                                self.mode = WorkflowMode::Browse;
                                self.narrow_detail_open = true;
                                fx.notice = Some(if needs_approval {
                                    "saved_pending_approval"
                                } else {
                                    "saved"
                                });
                            } else {
                                self.action_error = Some("request_failed".into());
                            }
                        }
                        Err(_) => {
                            self.action_error = Some("request_failed".into());
                        }
                    },
                    Err(code) => {
                        // Preserve editor draft intact on host error.
                        self.action_error = Some(code);
                    }
                },
                MutationKind::SetEnabled | MutationKind::Pin => match result {
                    Ok(val) => match serde_json::from_value::<MutationRefreshPayload>(val) {
                        Ok(res) => {
                            self.action_error = None;
                            if res.refreshed
                                && let (Some(wfs), Some(agents), Some(projects)) =
                                    (res.workflows, res.agents, res.projects)
                            {
                                self.apply_snapshot(wfs, agents, projects, res.default_yaml);
                            } else {
                                self.upsert_workflow(res.workflow);
                                self.dirty = true;
                                fx.reload_list = true;
                            }
                        }
                        Err(_) => {
                            self.action_error = Some("request_failed".into());
                        }
                    },
                    Err(code) => {
                        self.action_error = Some(code);
                    }
                },
                MutationKind::Start => match result {
                    Ok(val) => match serde_json::from_value::<StartPayload>(val) {
                        Ok(started) if !started.task_id.trim().is_empty() => {
                            self.action_error = None;
                            self.start_draft.title.clear();
                            self.start_draft.text.clear();
                            self.start_draft.confirm_open = false;
                            self.mode = WorkflowMode::Browse;
                            fx.sync_start_inputs = true;
                            fx.open_task_id = Some(started.task_id);
                        }
                        _ => {
                            self.start_draft.confirm_open = false;
                            self.action_error = Some("request_failed".into());
                        }
                    },
                    Err(code) => {
                        self.start_draft.confirm_open = false;
                        self.action_error = Some(code);
                    }
                },
            }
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
            "Action blocked by host approval, read-only policy, or plan limits.",
            "该操作受主机审批、只读策略或套餐限额保护，未能执行。",
        ),
        "project_unavailable" | "invalid_path" => t.tr(
            "Choose an active, accessible local project folder.",
            "请选择一个可用且存在的本地项目文件夹。",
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
            "The workflow changed on disk. Refresh before retrying.",
            "工作流文件已发生变化，请刷新后重试。",
        ),
        _ => crate::host::live::label(code, t),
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
                    "Workflow saved. Approve it on the host before starting tasks.",
                    "工作流已保存。启动任务前需先在主机侧完成审批。",
                ),
                _ => self.theme.tr("Workflow saved.", "工作流已保存。"),
            };
            self.live_workflows.action_notice = Some(msg.to_string());
            self.notice(msg, cx);
        }
        if let Some(wf_id) = fx.open_read_for
            && self.page == Page::Marketplace
            && self.live_workflows.visible
        {
            self.request_live_workflow_read(wf_id, cx);
        }
        if fx.reload_list && self.page == Page::Marketplace && self.live_workflows.visible {
            self.ensure_live_workflows_loaded(cx);
        }
        if let Some(task_id) = fx.open_task_id {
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

    pub(super) fn select_live_workflow(&mut self, workflow_id: String, cx: &mut Context<Self>) {
        let same = self.live_workflows.selected_id.as_deref() == Some(workflow_id.as_str());
        self.live_workflows.selected_id = Some(workflow_id.clone());
        self.live_workflows.mode = WorkflowMode::Browse;
        self.live_workflows.narrow_detail_open = true;
        self.live_workflows.action_error = None;
        self.live_workflows.action_notice = None;
        self.live_workflows.start_draft.confirm_open = false;
        if !same || self.live_workflows.loaded_yaml_for.as_deref() != Some(workflow_id.as_str()) {
            self.live_workflows.loaded_yaml = None;
            self.live_workflows.loaded_yaml_for = None;
            self.live_workflows.read_error = None;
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
        let template = if self.live_workflows.default_yaml.trim().is_empty() {
            FALLBACK_DEFAULT_YAML.to_string()
        } else {
            self.live_workflows.default_yaml.clone()
        };
        self.live_workflows.mode = WorkflowMode::Create;
        self.live_workflows.narrow_detail_open = true;
        self.live_workflows.editor_yaml = template;
        self.live_workflows.editor_dirty = true;
        self.live_workflows.validation = ValidationReport::default();
        self.live_workflows.action_error = None;
        self.live_workflows.action_notice = None;
        self.sync_live_workflows_editor_input(window, cx);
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
        self.ensure_live_workflows_inputs(window, cx);
        if self.live_workflows.start_draft.project_path.is_empty() {
            self.live_workflows.start_draft.project_path =
                self.live_workflows.default_selectable_project_path();
        }
        if self.live_workflows.start_draft.agent_id.is_empty() {
            self.live_workflows.start_draft.agent_id =
                self.live_workflows.default_selectable_agent_id();
        }
        self.live_workflows.start_draft.confirm_open = false;
        self.live_workflows.mode = WorkflowMode::Start(workflow_id);
        self.live_workflows.narrow_detail_open = true;
        self.live_workflows.action_error = None;
        self.live_workflows.action_notice = None;
        self.sync_live_workflows_start_inputs(window, cx);
        cx.notify();
    }

    pub(super) fn request_live_workflow_start_confirm(&mut self, cx: &mut Context<Self>) {
        let WorkflowMode::Start(ref wf_id) = self.live_workflows.mode else {
            return;
        };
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
        let project_ok = self
            .live_workflows
            .projects
            .iter()
            .any(|p| !p.missing && p.path == self.live_workflows.start_draft.project_path);
        if !project_ok {
            self.live_workflows.action_error = Some("project_unavailable".into());
            cx.notify();
            return;
        }
        let agent_ok = self
            .live_workflows
            .agents
            .iter()
            .any(|a| a.selectable() && a.id == self.live_workflows.start_draft.agent_id);
        if !agent_ok {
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
        if !self.live_workflows.start_draft.confirm_open {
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
        let mut payload = Map::new();
        payload.insert("action".into(), json!("start"));
        payload.insert("workflowId".into(), json!(wf_id));
        payload.insert(
            "projectPath".into(),
            json!(self.live_workflows.start_draft.project_path.clone()),
        );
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
                kind: MutationKind::Start,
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
            "agents": [
                { "id": "codex", "name": "Codex", "state": "available" },
                { "id": "claude-code", "name": "Claude Code", "state": "auth_required" }
            ],
            "projects": [
                { "path": "/repo/kettu", "name": "Kettu", "missing": false }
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
    fn start_success_clears_draft_closes_view_and_requests_open_live_tasks() {
        let mut state = State {
            visible: true,
            bound_row: Some(0),
            mode: WorkflowMode::Start("feature-flow".into()),
            start_draft: StartDraft {
                project_path: "/repo/kettu".into(),
                agent_id: "codex".into(),
                title: "My Task".into(),
                text: "Ship feature".into(),
                confirm_open: true,
            },
            mutation_pending: Some(MutationPending {
                id: 0,
                token: 21,
                kind: MutationKind::Start,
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
    fn changed_push_event_marks_dirty_for_reload() {
        let mut state = State {
            loaded: true,
            ..Default::default()
        };
        let fx = state.apply_response(0, 0, 0, Ok(json!({ "event": "changed" })));
        assert!(fx.changed);
        assert!(fx.reload_list);
        assert!(state.dirty);
    }
}
