use std::collections::{BTreeMap, HashMap, HashSet};

use gpui::{App, Entity, Subscription};
use gpui_component::input::InputState;
use serde::Deserialize;
use serde_json::Value;
use time::{OffsetDateTime, UtcOffset};

use crate::ui::Theme;

use super::drafts::{ActiveInputs, DraftStore, resolve_active_inputs};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TaskStatus {
    Running,
    Done,
    Dropped,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StepState {
    NotReached,
    Waiting,
    Running,
    NeedsYou,
    Error,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum RoundState {
    Queued,
    Starting,
    Working,
    Picking,
    Reviewing,
    Person,
    Stuck,
    Done,
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum StuckReason {
    SendBackLimit,
    NoReport,
    NoPick,
    PicksRefused,
    SessionGone,
    StartFailed,
    MergeFailed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StepMode {
    Auto,
    Input,
    Collab,
    Review,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum StepBy {
    Agent,
    You,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum CircuitBreakerKind {
    MaxRounds,
    MaxDuration,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct StepPick {
    pub(super) agent_id: String,
    #[serde(default)]
    pub(super) model: Option<String>,
    #[serde(default)]
    pub(super) effort: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct SummaryEdge {
    pub(crate) from: String,
    pub(crate) outcome: String,
    pub(crate) label: Option<String>,
    pub(crate) to: Vec<String>,
    pub(crate) end: Option<String>,
    pub(crate) back: Option<bool>,
    pub(crate) taken: Option<usize>,
    pub(crate) limit: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct StepActivity {
    pub(crate) display_name: Option<String>,
    pub(crate) session_id: Option<String>,
    pub(crate) round_session_ids: Vec<String>,
    pub(crate) agent_id: Option<String>,
    pub(crate) round_started_at: Option<i64>,
    pub(crate) started_at: Option<i64>,
    pub(crate) ended_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TaskStepSummary {
    #[serde(flatten)]
    pub(crate) activity: StepActivity,
    pub(crate) id: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) prefix: Option<String>,
    #[serde(default)]
    pub(crate) mode: Option<StepMode>,
    pub(crate) state: StepState,
    #[serde(default)]
    pub(crate) question: Option<String>,
    pub(crate) rounds: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TaskSummary {
    pub(crate) edges: Option<Vec<SummaryEdge>>,
    pub(crate) send_back_limit: Option<usize>,
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) project_path: Option<String>,
    #[serde(default)]
    pub(crate) project_name: String,
    pub(crate) title: String,
    pub(crate) workflow_name: String,
    #[serde(default)]
    pub(crate) workflow_short_name: Option<String>,
    pub(crate) status: TaskStatus,
    pub(crate) step_total: usize,
    pub(crate) step_done: usize,
    pub(crate) needs_you: bool,
    #[serde(default)]
    pub(crate) need_kinds: Vec<String>,
    pub(crate) error: bool,
    #[serde(default)]
    pub(crate) running: bool,
    #[serde(default)]
    pub(crate) branch: Option<String>,
    pub(crate) pinned: bool,
    pub(crate) archived: bool,
    #[serde(default)]
    pub(crate) archived_at: Option<i64>,
    pub(crate) unread: bool,
    #[serde(default)]
    pub(crate) manual_unread: bool,
    #[serde(default)]
    pub(crate) from_session_id: Option<String>,
    #[serde(default)]
    pub(crate) created_at: i64,
    pub(crate) updated_at: i64,
    #[serde(default)]
    pub(crate) steps: Vec<TaskStepSummary>,
}

impl TaskSummary {
    pub(super) fn active_question(&self) -> Option<&str> {
        if self.status != TaskStatus::Running {
            return None;
        }
        self.steps.iter().find_map(|s| {
            s.question
                .as_deref()
                .map(str::trim)
                .filter(|q| !q.is_empty())
        })
    }

    pub(super) fn has_question_need(&self) -> bool {
        self.status == TaskStatus::Running
            && (self.need_kinds.iter().any(|k| k == "question") || self.active_question().is_some())
    }
}

/// Running Workflow task attributed to a Bot's chat or work session (`from.sessionId`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LinkedWorkflowTask<'a> {
    pub(crate) id: &'a str,
    pub(crate) title: &'a str,
    pub(crate) workflow_name: &'a str,
    pub(crate) project_name: &'a str,
    pub(crate) branch: Option<&'a str>,
    pub(crate) active_step_name: Option<&'a str>,
    pub(crate) step_done: usize,
    pub(crate) step_total: usize,
    pub(crate) running: bool,
    pub(crate) needs_you: bool,
    pub(crate) updated_at: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SidebarTask<'a> {
    pub(crate) id: &'a str,
    pub(crate) project_path: Option<&'a str>,
    pub(crate) title: &'a str,
    pub(crate) workflow_name: &'a str,
    pub(crate) active: bool,
    pub(crate) running: bool,
    pub(crate) needs_you: bool,
    pub(crate) error: bool,
    pub(crate) pinned: bool,
    pub(crate) unread: bool,
    pub(crate) step_done: usize,
    pub(crate) step_total: usize,
    pub(crate) created_at: i64,
    pub(crate) updated_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WorkflowOutcome {
    pub(super) name: String,
    pub(super) label: String,
    #[serde(default)]
    pub(super) to: Vec<String>,
    #[serde(default)]
    pub(super) end: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct StepInputConfig {
    #[serde(default)]
    pub(super) required: bool,
    #[serde(default)]
    pub(super) allow_attachments: Option<bool>,
    #[serde(default)]
    pub(super) choices: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WorkflowStep {
    pub(super) id: String,
    pub(super) name: String,
    #[serde(default)]
    pub(super) prefix: Option<String>,
    pub(super) mode: StepMode,
    pub(super) by: StepBy,
    #[serde(default)]
    pub(super) prompt: String,
    #[serde(default)]
    pub(super) outcomes: Vec<WorkflowOutcome>,
    #[serde(default)]
    pub(super) input: Option<StepInputConfig>,
    #[serde(default)]
    pub(super) host: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RoundDocument {
    pub(super) artifact_id: String,
    pub(super) version: u64,
    pub(super) title: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RoundSentBack {
    #[serde(default)]
    pub(super) note: Option<String>,
    #[serde(default)]
    pub(super) comment_count: usize,
    pub(super) count: usize,
    pub(super) limit: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RoundStuck {
    pub(super) reason: StuckReason,
    #[serde(default)]
    pub(super) detail: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RoundUserInput {
    #[serde(default)]
    pub(super) text: Option<String>,
    #[serde(default)]
    pub(super) choice: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RoundView {
    pub(super) id: String,
    pub(super) step_id: String,
    pub(super) n: usize,
    pub(super) state: RoundState,
    #[serde(default)]
    pub(super) queued_at: i64,
    #[serde(default)]
    pub(super) started_at: Option<i64>,
    #[serde(default)]
    pub(super) agent_id: Option<String>,
    #[serde(default)]
    pub(super) model: Option<String>,
    #[serde(default)]
    pub(super) effort: Option<String>,
    #[serde(default)]
    pub(super) session_id: Option<String>,
    #[serde(default)]
    pub(super) host_name: Option<String>,
    #[serde(default)]
    pub(super) outcome: Option<String>,
    #[serde(default)]
    pub(super) note: Option<String>,
    #[serde(default)]
    pub(super) document: Option<RoundDocument>,
    #[serde(default)]
    pub(super) sent_back: Option<RoundSentBack>,
    #[serde(default)]
    pub(super) stuck: Option<RoundStuck>,
    #[serde(default)]
    pub(super) asking: bool,
    #[serde(default)]
    pub(super) awaiting_user: bool,
    #[serde(default)]
    pub(super) question: Option<String>,
    #[serde(default)]
    pub(super) paused_by_circuit_breaker: bool,
    #[serde(default)]
    pub(super) user_input: Option<RoundUserInput>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TaskNote {
    pub(super) at: i64,
    pub(super) text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PoolIssue {
    pub(super) agent_id: String,
    #[serde(default)]
    pub(super) model: Option<String>,
    pub(super) why: String,
    #[serde(default)]
    pub(super) resets_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AutoModelCandidate {
    pub(super) agent_id: String,
    pub(super) model: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum TaskNeed {
    Review {
        #[serde(rename = "stepId")]
        step_id: String,
        #[serde(rename = "roundId")]
        round_id: String,
    },
    Person {
        #[serde(rename = "stepId")]
        step_id: String,
        #[serde(rename = "roundId")]
        round_id: String,
    },
    Asking {
        #[serde(rename = "stepId")]
        step_id: String,
        #[serde(rename = "roundId")]
        round_id: String,
        #[serde(rename = "sessionId")]
        session_id: String,
        #[serde(default, rename = "hostName")]
        host_name: Option<String>,
        #[serde(default)]
        question: Option<String>,
    },
    Blocked {
        #[serde(rename = "stepId")]
        step_id: String,
        #[serde(rename = "reasonKind")]
        reason_kind: String,
        #[serde(default, rename = "agentId")]
        agent_id: Option<String>,
        #[serde(default, rename = "resetsAt")]
        resets_at: Option<i64>,
        #[serde(default)]
        why: Option<String>,
        #[serde(default)]
        missing: Vec<String>,
        #[serde(default)]
        host: Option<String>,
        #[serde(default)]
        conflict: Option<String>,
        #[serde(default)]
        issues: Vec<PoolIssue>,
    },
    Stuck {
        #[serde(rename = "stepId")]
        step_id: String,
        #[serde(rename = "roundId")]
        round_id: String,
        reason: StuckReason,
        #[serde(default)]
        detail: Option<String>,
    },
    EndMerge {
        #[serde(rename = "stepId")]
        step_id: String,
        #[serde(default)]
        conflicts: Vec<String>,
        #[serde(default)]
        error: Option<String>,
    },
    CircuitBreaker {
        #[serde(rename = "stepId")]
        step_id: String,
        reason: CircuitBreakerKind,
        rounds: usize,
        #[serde(rename = "elapsedMs")]
        elapsed_ms: i64,
        limit: usize,
        #[serde(default, rename = "maxRounds")]
        max_rounds: Option<usize>,
        #[serde(default, rename = "maxDurationMinutes")]
        max_duration_minutes: Option<usize>,
    },
}

impl TaskNeed {
    pub(super) fn step_id(&self) -> &str {
        match self {
            Self::Review { step_id, .. }
            | Self::Person { step_id, .. }
            | Self::Asking { step_id, .. }
            | Self::Blocked { step_id, .. }
            | Self::Stuck { step_id, .. }
            | Self::EndMerge { step_id, .. }
            | Self::CircuitBreaker { step_id, .. } => step_id,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum TaskDeliverable {
    PullRequest {
        url: String,
    },
    Document {
        #[serde(rename = "artifactId")]
        artifact_id: String,
        version: u64,
        title: String,
    },
    File {
        title: String,
        #[serde(default)]
        detail: Option<String>,
    },
    Link {
        title: String,
        #[serde(default)]
        detail: Option<String>,
        url: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SavedWorkflowRef {
    pub(super) name: String,
    #[serde(default)]
    pub(super) usable: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TaskSaveWorkflowState {
    #[serde(default)]
    pub(super) eligible: bool,
    #[serde(default)]
    pub(super) can_publish: bool,
    #[serde(default)]
    pub(super) workflow_hash: Option<String>,
    #[serde(default)]
    pub(super) workflow_description: Option<String>,
    #[serde(default)]
    pub(super) saved: Option<SavedWorkflowRef>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CircuitBreakerInfo {
    #[serde(default)]
    pub(super) max_rounds: Option<u32>,
    #[serde(default)]
    pub(super) max_duration_minutes: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TaskView {
    #[serde(flatten)]
    pub(super) summary: TaskSummary,
    #[serde(default)]
    pub(super) text: String,
    #[serde(default)]
    pub(super) workflow_steps: Vec<WorkflowStep>,
    #[serde(default)]
    pub(super) pins: BTreeMap<String, StepPick>,
    #[serde(default)]
    pub(super) notes: Vec<TaskNote>,
    #[serde(default)]
    pub(super) rounds: Vec<RoundView>,
    #[serde(default)]
    pub(super) needs: Vec<TaskNeed>,
    #[serde(default)]
    pub(super) deliverables: Vec<TaskDeliverable>,
    #[serde(default)]
    pub(super) permission_level: Option<String>,
    #[serde(default)]
    pub(super) auto_pool: Option<Vec<AutoModelCandidate>>,
    #[serde(default)]
    pub(super) circuit_breaker: Option<CircuitBreakerInfo>,
    #[serde(default)]
    pub(super) circuit_breaker_tripped: bool,
    #[serde(default)]
    pub(super) save_workflow: TaskSaveWorkflowState,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ListFilter {
    #[default]
    All,
    Running,
    NeedsYou,
    Ended,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum DetailTab {
    #[default]
    Steps,
    Timeline,
    Needs,
    Deliverables,
    Pin,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum StepSubPane {
    #[default]
    Conversation,
    Details,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct StepSessionMessage {
    pub(super) id: String,
    pub(super) role: String,
    pub(super) text: String,
    #[serde(default)]
    pub(super) tool_name: Option<String>,
    #[serde(default)]
    pub(super) streaming: bool,
    #[serde(default)]
    pub(super) pending: bool,
    #[serde(default)]
    pub(super) at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StepSessionSnapshot {
    pub(super) task_id: String,
    pub(super) session_id: String,
    pub(super) title: String,
    pub(super) status: String,
    pub(super) archived: bool,
    pub(super) total_entries: usize,
    pub(super) entries: Vec<StepSessionMessage>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StepSessionRequestKind {
    Read,
    Prompt,
    Cancel,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PendingStepSession {
    pub(super) id: usize,
    pub(super) token: u32,
    pub(super) task_id: String,
    pub(super) session_id: String,
    pub(super) kind: StepSessionRequestKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TaskSession {
    pub(super) id: String,
    pub(super) agent_id: String,
    #[serde(default)]
    pub(super) title: Option<String>,
    pub(super) status: String,
    #[serde(default)]
    pub(super) permission_count: usize,
    #[serde(default)]
    pub(super) step_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ConfirmKind {
    Cancel,
    Delete,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ConfirmAction {
    pub(super) kind: ConfirmKind,
    pub(super) task_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ActionKind {
    ReviewApprove,
    ReviewSendBack,
    Answer,
    TriggerInput,
    Retry,
    Cancel,
    Delete,
    Pin,
    Note,
    Update,
    Archive,
    Restore,
    CompleteStep,
    RetriggerStep,
    ClearAsking,
    ReopenRound,
    RunLocal,
    ExtendSendBackLimit,
    ExtendCircuitBreaker,
    IgnorePlanLimits,
    SetAutoPool,
    AllowSharedReview,
    SaveWorkflow,
    PublishWorkflow,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PendingSessions {
    pub(super) id: usize,
    pub(super) token: u32,
    pub(super) task_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PendingList {
    pub(super) id: usize,
    pub(super) token: u32,
    pub(super) manual: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PendingDetail {
    pub(super) id: usize,
    pub(super) token: u32,
    pub(super) task_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PendingAction {
    pub(super) id: usize,
    pub(super) token: u32,
    pub(super) task_id: String,
    pub(super) step_id: Option<String>,
    pub(super) round_id: Option<String>,
    pub(super) from_retry_input: bool,
    pub(super) kind: ActionKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NoticeKind {
    Refreshed,
    ReviewApproved,
    ReviewSentBack,
    Answered,
    Retried,
    Cancelled,
    Deleted,
    PinSaved,
    NoteAdded,
    Updated,
    Archived,
    Restored,
    StepCompleted,
    StepRetriggered,
    AskingCleared,
    RoundReopened,
    RunLocalStarted,
    SendBackExtended,
    CircuitBreakerExtended,
    PlanLimitsIgnored,
    AutoPoolUpdated,
    SharedReviewAllowed,
    WorkflowSavedApproved,
    WorkflowSavedUnapproved,
    WorkflowPublishAsked,
    StepSessionStopped,
    Conflict,
    ActionFailed,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum ReceiveOutcome {
    Ignored,
    Updated {
        reload_detail: Option<String>,
        clear_inputs: bool,
        notice: Option<NoticeKind>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListResponse {
    revision: u64,
    tasks: Vec<TaskSummary>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TaskResponse {
    revision: u64,
    task: TaskView,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeleteResponse {
    revision: u64,
    task_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PublishWorkflowResponse {
    revision: u64,
    task_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionsResponse {
    task_id: String,
    sessions: Vec<TaskSession>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StepSessionResponse {
    revision: u64,
    task_id: String,
    session_id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    archived: bool,
    #[serde(default)]
    total_entries: usize,
    #[serde(default)]
    entries: Vec<StepSessionMessage>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CancelStepSessionResponse {
    revision: u64,
    task_id: String,
    session_id: String,
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "camelCase")]
enum PushEvent {
    Changed {
        revision: u64,
        task: Box<TaskView>,
    },
    Removed {
        revision: u64,
        #[serde(rename = "taskId")]
        task_id: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TaskArchiveUndoToast {
    pub(super) serial: u64,
    pub(super) task_id: String,
    pub(super) title: String,
}

#[derive(Default)]
pub(super) struct TaskArchiveUndoState {
    active: Option<TaskArchiveUndoToast>,
    next_serial: u64,
}

impl TaskArchiveUndoState {
    pub(super) fn active(&self) -> Option<&TaskArchiveUndoToast> {
        self.active.as_ref()
    }

    pub(super) fn push(&mut self, task_id: String, title: String) -> u64 {
        self.next_serial = self.next_serial.wrapping_add(1).max(1);
        let serial = self.next_serial;
        self.active = Some(TaskArchiveUndoToast {
            serial,
            task_id,
            title,
        });
        serial
    }

    pub(super) fn dismiss_serial(&mut self, serial: u64) -> bool {
        if self.active.as_ref().is_some_and(|t| t.serial == serial) {
            self.active = None;
            true
        } else {
            false
        }
    }

    pub(super) fn dismiss_task_id(&mut self, task_id: &str) -> bool {
        if self.active.as_ref().is_some_and(|t| t.task_id == task_id) {
            self.active = None;
            true
        } else {
            false
        }
    }
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) visible: bool,
    pub(super) loaded: bool,
    pub(super) list_attempted: bool,
    pub(super) last_revision: u64,
    pub(super) list_error: Option<String>,
    pub(super) detail_error: Option<String>,
    pub(super) action_error: Option<String>,
    pub(super) tasks: Vec<TaskSummary>,
    pub(super) selected_task_id: Option<String>,
    pub(super) detail: Option<TaskView>,
    pub(super) sessions: Vec<TaskSession>,
    pub(super) selected_step_id: Option<String>,
    pub(super) filter: ListFilter,
    pub(super) detail_tab: DetailTab,
    pub(super) step_sub_pane: StepSubPane,
    pub(super) step_session: Option<StepSessionSnapshot>,
    pub(super) step_session_error: Option<String>,
    pub(super) pending_step_session: Option<PendingStepSession>,
    pub(super) step_chat_input: Option<Entity<InputState>>,
    pub(super) confirm_action: Option<ConfirmAction>,
    pub(super) renaming_task_id: Option<String>,
    pub(super) rename_input: Option<Entity<InputState>>,
    pub(super) cb_extend_rounds: u32,
    pub(super) cb_extend_minutes: u32,
    pub(super) cb_note_input: Option<Entity<InputState>>,
    pub(super) pool_add_agent_id: Option<String>,
    pub(super) pool_model_input: Option<Entity<InputState>>,
    pub(super) input_choice: Option<String>,
    pub(super) pin_step_id: Option<String>,
    pub(super) pin_agent_id: Option<String>,
    pub(super) review_note_input: Option<Entity<InputState>>,
    pub(super) person_input: Option<Entity<InputState>>,
    pub(super) retry_note_input: Option<Entity<InputState>>,
    pub(super) step_action_input: Option<Entity<InputState>>,
    pub(super) task_note_input: Option<Entity<InputState>>,
    pub(super) pin_model_input: Option<Entity<InputState>>,
    pub(super) pin_effort_input: Option<Entity<InputState>>,
    pub(super) pending_list: Option<PendingList>,
    pub(super) pending_detail: Option<PendingDetail>,
    pub(super) pending_sessions: Option<PendingSessions>,
    pub(super) pending_action: Option<PendingAction>,
    pub(super) overview_batch: std::collections::VecDeque<(String, ActionKind)>,
    pub(super) archive_undo: TaskArchiveUndoState,
    pub(super) pending_archive_undo: Option<(String, String)>,
    pub(super) last_restored_project: Option<String>,
    pub(super) drafts: DraftStore,
    pub(super) active_inputs: ActiveInputs,
    pub(super) syncing_inputs: bool,
    pub(super) subscriptions: Vec<Subscription>,
}

impl State {
    pub(super) fn needs_initial_load(&self) -> bool {
        !self.loaded
            && !self.list_attempted
            && self.pending_list.is_none()
            && self.list_error.is_none()
    }

    pub(super) fn list_loading(&self) -> bool {
        self.pending_list.is_some()
    }

    pub(crate) fn is_loaded(&self) -> bool {
        self.loaded
    }

    pub(crate) fn is_list_loading(&self) -> bool {
        self.list_loading()
    }

    pub(crate) fn list_error_code(&self) -> Option<&str> {
        self.list_error.as_deref()
    }

    pub(crate) fn list_error_label(&self, t: Theme) -> Option<&'static str> {
        self.list_error.as_deref().map(|code| error_label(code, t))
    }

    pub(crate) fn selected_task_id(&self) -> Option<&str> {
        self.selected_task_id.as_deref()
    }

    pub(crate) fn sidebar_tasks(&self) -> Vec<SidebarTask<'_>> {
        let mut seen = HashSet::with_capacity(self.tasks.len());
        let mut out = Vec::with_capacity(self.tasks.len());
        for task in &self.tasks {
            if task.archived || task.id.is_empty() || !seen.insert(task.id.as_str()) {
                continue;
            }
            let active = task.status == TaskStatus::Running;
            out.push(SidebarTask {
                id: task.id.as_str(),
                project_path: task
                    .project_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|p| !p.is_empty()),
                title: task.title.as_str(),
                workflow_name: task.workflow_name.as_str(),
                active,
                running: active && task.running,
                needs_you: active && task.needs_you,
                error: active && task.error,
                pinned: task.pinned,
                unread: task.unread,
                step_done: task.step_done,
                step_total: task.step_total,
                created_at: task.created_at,
                updated_at: task.updated_at,
            });
        }
        out
    }

    /// Collects non-archived running Workflow tasks initiated from any session ID in
    /// `session_ids`, mirroring upstream `collectBotWorkflowTasks`.
    pub(crate) fn running_workflows_for_sessions(
        &self,
        session_ids: &HashSet<&str>,
    ) -> Vec<LinkedWorkflowTask<'_>> {
        if session_ids.is_empty() {
            return Vec::new();
        }
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for task in &self.tasks {
            if task.archived || task.status != TaskStatus::Running || task.id.is_empty() {
                continue;
            }
            let Some(from_sid) = task
                .from_session_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if !session_ids.contains(from_sid) || !seen.insert(task.id.as_str()) {
                continue;
            }
            let active_step_name = task
                .steps
                .iter()
                .find(|s| matches!(s.state, StepState::NeedsYou | StepState::Error))
                .or_else(|| task.steps.iter().find(|s| s.state == StepState::Running))
                .map(|s| s.name.as_str());
            out.push(LinkedWorkflowTask {
                id: task.id.as_str(),
                title: task.title.as_str(),
                workflow_name: task.workflow_name.as_str(),
                project_name: task.project_name.as_str(),
                branch: task
                    .branch
                    .as_deref()
                    .map(str::trim)
                    .filter(|b| !b.is_empty()),
                active_step_name,
                step_done: task.step_done,
                step_total: task.step_total,
                running: true,
                needs_you: task.needs_you,
                updated_at: task.updated_at,
            });
        }
        out
    }

    pub(crate) fn active_task_ids(&self) -> Vec<&str> {
        let mut active: Vec<&TaskSummary> = self
            .tasks
            .iter()
            .filter(|task| !task.archived && task.status == TaskStatus::Running)
            .collect();
        active.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| b.needs_you.cmp(&a.needs_you))
                .then_with(|| b.error.cmp(&a.error))
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.id.cmp(&b.id))
        });
        active.into_iter().map(|task| task.id.as_str()).collect()
    }

    pub(crate) fn attention_task_count_excluding(&self, covered_ids: &HashSet<&str>) -> usize {
        self.tasks
            .iter()
            .filter(|task| {
                !task.archived
                    && task.status == TaskStatus::Running
                    && (task.needs_you || task.error)
                    && !covered_ids.contains(task.id.as_str())
            })
            .count()
    }

    pub(crate) fn overview_tasks(&self) -> impl Iterator<Item = &TaskSummary> {
        self.tasks.iter().filter(|t| !t.archived)
    }

    pub(crate) fn archived_task_ids(&self) -> impl Iterator<Item = &str> {
        self.tasks
            .iter()
            .filter(|t| t.archived)
            .map(|t| t.id.as_str())
    }

    pub(crate) fn summary_by_id(&self, id: &str) -> Option<&TaskSummary> {
        self.tasks.iter().find(|task| task.id == id)
    }

    pub(crate) fn task_exists(&self, id: &str) -> bool {
        self.summary_by_id(id).is_some()
    }

    pub(crate) fn task_is_needs_you(&self, id: &str) -> bool {
        self.summary_by_id(id)
            .is_some_and(|t| !t.archived && t.status == TaskStatus::Running && t.needs_you)
    }

    pub(crate) fn task_has_question(&self, id: &str) -> bool {
        self.summary_by_id(id)
            .is_some_and(|t| !t.archived && t.has_question_need())
    }

    pub(crate) fn task_question(&self, id: &str) -> Option<&str> {
        self.summary_by_id(id)
            .filter(|t| !t.archived)
            .and_then(TaskSummary::active_question)
    }

    pub(crate) fn task_is_error(&self, id: &str) -> bool {
        self.summary_by_id(id)
            .is_some_and(|t| !t.archived && t.status == TaskStatus::Running && t.error)
    }

    pub(crate) fn task_is_pinned(&self, id: &str) -> bool {
        self.summary_by_id(id).is_some_and(|t| t.pinned)
    }

    pub(crate) fn task_is_unread(&self, id: &str) -> bool {
        self.summary_by_id(id).is_some_and(|t| t.unread)
    }

    pub(super) fn task_should_auto_mark_read(&self, id: &str) -> bool {
        self.summary_by_id(id)
            .is_some_and(|t| t.unread && !t.manual_unread)
    }

    pub(crate) fn task_title(&self, id: &str) -> Option<&str> {
        self.summary_by_id(id).map(|t| t.title.as_str())
    }

    pub(crate) fn task_workflow_name(&self, id: &str) -> Option<&str> {
        self.summary_by_id(id).map(|t| t.workflow_name.as_str())
    }

    pub(crate) fn task_project_name(&self, id: &str) -> Option<&str> {
        self.summary_by_id(id)
            .map(|t| t.project_name.as_str())
            .filter(|s| !s.trim().is_empty())
    }

    pub(crate) fn task_branch(&self, id: &str) -> Option<&str> {
        self.summary_by_id(id)
            .and_then(|t| t.branch.as_deref())
            .filter(|s| !s.trim().is_empty())
    }

    pub(crate) fn task_progress(&self, id: &str) -> Option<(usize, usize)> {
        self.summary_by_id(id).map(|t| (t.step_done, t.step_total))
    }

    pub(crate) fn task_updated_at(&self, id: &str) -> Option<i64> {
        self.summary_by_id(id).map(|t| t.updated_at)
    }

    pub(crate) fn task_status_label(&self, id: &str, t: Theme) -> Option<&'static str> {
        let task = self.summary_by_id(id)?;
        Some(match task.status {
            TaskStatus::Running if task.error => t.tr("Error", "异常"),
            TaskStatus::Running if task.has_question_need() => t.tr("Question", "等待回答"),
            TaskStatus::Running if task.needs_you => t.tr("Needs you", "等你处理"),
            TaskStatus::Running => t.tr("Running", "运行中"),
            TaskStatus::Done => t.tr("Done", "已完成"),
            TaskStatus::Dropped => t.tr("Dropped", "已放弃"),
            TaskStatus::Cancelled => t.tr("Cancelled", "已取消"),
        })
    }

    pub(crate) fn task_active_step_name(&self, id: &str) -> Option<&str> {
        let task = self.summary_by_id(id)?;
        task.steps
            .iter()
            .find(|s| s.state == StepState::Error)
            .or_else(|| task.steps.iter().find(|s| s.state == StepState::NeedsYou))
            .or_else(|| task.steps.iter().find(|s| s.state == StepState::Running))
            .or_else(|| task.steps.iter().rev().find(|s| s.state == StepState::Done))
            .or_else(|| task.steps.first())
            .map(|s| s.name.as_str())
    }

    pub(crate) fn task_steps_summary(&self, id: &str) -> Vec<(&str, &'static str, usize)> {
        let Some(task) = self.summary_by_id(id) else {
            return Vec::new();
        };
        task.steps
            .iter()
            .map(|s| {
                let state = match s.state {
                    StepState::Done => "done",
                    StepState::NeedsYou => "needs_you",
                    StepState::Error => "error",
                    StepState::Running => "running",
                    StepState::Waiting => "waiting",
                    StepState::NotReached => "not_reached",
                };
                (s.name.as_str(), state, s.rounds)
            })
            .collect()
    }

    pub(crate) fn has_unsent_draft(&self, cx: &App) -> bool {
        if self.drafts.has_any_draft() {
            return true;
        }
        let non_empty = |slot: &Option<Entity<InputState>>| {
            slot.as_ref()
                .is_some_and(|inp| !inp.read(cx).value().trim().is_empty())
        };
        (self.active_inputs.review.is_some() && non_empty(&self.review_note_input))
            || (self.active_inputs.person.is_some()
                && (non_empty(&self.person_input) || self.input_choice.is_some()))
            || (self.active_inputs.retry.is_some() && non_empty(&self.retry_note_input))
            || (self.active_inputs.step_action.is_some() && non_empty(&self.step_action_input))
            || (self.active_inputs.task_note.is_some() && non_empty(&self.task_note_input))
    }

    pub(super) fn desired_active_inputs(&self) -> ActiveInputs {
        let Some(view) = self.detail.as_ref() else {
            return ActiveInputs::default();
        };
        if self.selected_task_id.as_deref() != Some(view.summary.id.as_str()) {
            return ActiveInputs::default();
        }
        resolve_active_inputs(view, self.selected_step_id.as_deref(), self.detail_tab)
    }

    pub(super) fn reconcile_selection_on_reentry(&mut self) -> Option<String> {
        self.confirm_action = None;
        self.action_error = None;
        let selected = self.selected_task_id.clone()?;
        if self.loaded && !self.tasks.iter().any(|t| !t.archived && t.id == selected) {
            self.selected_task_id = None;
            self.detail = None;
            self.sessions.clear();
            self.selected_step_id = None;
            self.detail_error = None;
            self.pin_step_id = None;
            self.pin_agent_id = None;
            self.input_choice = None;
            return None;
        }
        let needs_detail = self
            .detail
            .as_ref()
            .is_none_or(|d| d.summary.id != selected);
        needs_detail.then_some(selected)
    }

    pub(super) fn detail_loading(&self) -> bool {
        self.pending_detail.is_some()
    }

    pub(crate) fn action_busy(&self) -> bool {
        self.pending_action.is_some()
    }

    pub(super) fn needs_you_count(&self) -> usize {
        self.tasks
            .iter()
            .filter(|t| !t.archived && t.status == TaskStatus::Running && t.needs_you)
            .count()
    }

    pub(super) fn running_count(&self) -> usize {
        self.tasks
            .iter()
            .filter(|t| !t.archived && t.status == TaskStatus::Running)
            .count()
    }

    pub(super) fn ended_count(&self) -> usize {
        self.tasks
            .iter()
            .filter(|t| !t.archived && t.status != TaskStatus::Running)
            .count()
    }

    pub(super) fn filtered_tasks(&self) -> Vec<&TaskSummary> {
        let mut out: Vec<&TaskSummary> = self
            .tasks
            .iter()
            .filter(|task| {
                if task.archived {
                    return false;
                }
                match self.filter {
                    ListFilter::All => true,
                    ListFilter::Running => task.status == TaskStatus::Running,
                    ListFilter::NeedsYou => task.status == TaskStatus::Running && task.needs_you,
                    ListFilter::Ended => task.status != TaskStatus::Running,
                }
            })
            .collect();
        out.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| b.needs_you.cmp(&a.needs_you))
                .then_with(|| {
                    (b.status == TaskStatus::Running).cmp(&(a.status == TaskStatus::Running))
                })
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.id.cmp(&b.id))
        });
        out
    }

    pub(super) fn effective_step_id<'a>(&'a self, view: &'a TaskView) -> Option<&'a str> {
        if let Some(selected) = self.selected_step_id.as_deref()
            && view.workflow_steps.iter().any(|s| s.id == selected)
        {
            return Some(selected);
        }
        default_step_id(view)
    }

    pub(super) fn reset_step_drafts(&mut self) {
        self.input_choice = None;
        self.confirm_action = None;
        self.action_error = None;
    }

    pub(super) fn upsert_summary(&mut self, summary: TaskSummary) {
        if let Some(existing) = self.tasks.iter_mut().find(|t| t.id == summary.id) {
            *existing = summary;
        } else {
            self.tasks.push(summary);
        }
    }

    pub(super) fn apply_view(&mut self, view: TaskView) {
        let id = view.summary.id.clone();
        self.upsert_summary(view.summary.clone());
        self.drafts.prune_for_view(&view);
        if self.selected_task_id.as_deref() == Some(id.as_str()) {
            let keep_step = self
                .selected_step_id
                .as_deref()
                .is_some_and(|sid| view.workflow_steps.iter().any(|s| s.id == sid));
            if !keep_step {
                let restored_step = self
                    .drafts
                    .saved_step(&id)
                    .filter(|sid| view.workflow_steps.iter().any(|s| s.id == *sid))
                    .map(str::to_owned);
                self.selected_step_id =
                    restored_step.or_else(|| default_step_id(&view).map(str::to_owned));
            }
            if let Some(pending) = &self.confirm_action
                && pending.task_id == id
            {
                let stale = match pending.kind {
                    ConfirmKind::Cancel => view.summary.status != TaskStatus::Running,
                    ConfirmKind::Delete => view.summary.status == TaskStatus::Running,
                };
                if stale {
                    self.confirm_action = None;
                }
            }
            self.detail = Some(view);
            self.detail_error = None;
        }
    }

    pub(super) fn apply_response(
        &mut self,
        id: usize,
        token: u32,
        active_row: usize,
        result: Result<Value, String>,
    ) -> ReceiveOutcome {
        if token == 0 {
            let Ok(value) = result else {
                return ReceiveOutcome::Ignored;
            };
            let Ok(event) = serde_json::from_value::<PushEvent>(value) else {
                return ReceiveOutcome::Ignored;
            };
            match event {
                PushEvent::Changed { revision, task } => {
                    if revision < self.last_revision {
                        return ReceiveOutcome::Ignored;
                    }
                    self.last_revision = revision;
                    self.loaded = true;
                    self.apply_view(*task);
                    return ReceiveOutcome::Updated {
                        reload_detail: None,
                        clear_inputs: false,
                        notice: None,
                    };
                }
                PushEvent::Removed { revision, task_id } => {
                    if revision < self.last_revision {
                        return ReceiveOutcome::Ignored;
                    }
                    self.last_revision = revision;
                    self.tasks.retain(|t| t.id != task_id);
                    self.drafts.remove_task(&task_id);
                    let was_selected = self.selected_task_id.as_deref() == Some(task_id.as_str());
                    if was_selected {
                        self.selected_task_id = None;
                        self.detail = None;
                        self.sessions.clear();
                        self.selected_step_id = None;
                        self.detail_error = None;
                        self.pin_step_id = None;
                        self.pin_agent_id = None;
                        self.reset_step_drafts();
                    }
                    return ReceiveOutcome::Updated {
                        reload_detail: None,
                        clear_inputs: was_selected,
                        notice: None,
                    };
                }
            }
        }

        // Strict row + token match: ignore stale responses after row switch or supersede.
        if self
            .pending_list
            .as_ref()
            .is_some_and(|p| p.id == id && p.token == token)
        {
            let pending = self.pending_list.take().unwrap();
            self.list_attempted = true;
            if id != active_row {
                return ReceiveOutcome::Ignored;
            }
            match result {
                Ok(value) => {
                    let Ok(resp) = serde_json::from_value::<ListResponse>(value) else {
                        self.list_error = Some("request_failed".into());
                        return ReceiveOutcome::Updated {
                            reload_detail: None,
                            clear_inputs: false,
                            notice: None,
                        };
                    };
                    if resp.revision < self.last_revision {
                        return ReceiveOutcome::Ignored;
                    }
                    self.last_revision = resp.revision;
                    self.loaded = true;
                    self.list_error = None;
                    self.tasks = resp.tasks;
                    let known: HashSet<&str> = self
                        .tasks
                        .iter()
                        .filter(|t| !t.archived)
                        .map(|t| t.id.as_str())
                        .collect();
                    let all_known: HashSet<&str> =
                        self.tasks.iter().map(|t| t.id.as_str()).collect();
                    self.drafts.prune_to_known_tasks(&known);
                    let mut lost_selected = false;
                    if let Some(sel) = self.selected_task_id.as_deref()
                        && !all_known.contains(sel)
                    {
                        self.detail = None;
                        self.sessions.clear();
                        self.confirm_action = None;
                        self.input_choice = None;
                        self.detail_error = Some("not_found".into());
                        lost_selected = true;
                    }
                    return ReceiveOutcome::Updated {
                        reload_detail: None,
                        clear_inputs: lost_selected,
                        notice: pending.manual.then_some(NoticeKind::Refreshed),
                    };
                }
                Err(code) => {
                    self.list_error = Some(code);
                    return ReceiveOutcome::Updated {
                        reload_detail: None,
                        clear_inputs: false,
                        notice: None,
                    };
                }
            }
        }

        if self
            .pending_detail
            .as_ref()
            .is_some_and(|p| p.id == id && p.token == token)
        {
            let pending = self.pending_detail.take().unwrap();
            if id != active_row
                || self.selected_task_id.as_deref() != Some(pending.task_id.as_str())
            {
                return ReceiveOutcome::Ignored;
            }
            match result {
                Ok(value) => {
                    let Ok(resp) = serde_json::from_value::<TaskResponse>(value) else {
                        self.detail_error = Some("request_failed".into());
                        return ReceiveOutcome::Updated {
                            reload_detail: None,
                            clear_inputs: false,
                            notice: None,
                        };
                    };
                    if resp.revision < self.last_revision {
                        return ReceiveOutcome::Ignored;
                    }
                    self.last_revision = resp.revision;
                    self.loaded = true;
                    self.apply_view(resp.task);
                    return ReceiveOutcome::Updated {
                        reload_detail: None,
                        clear_inputs: false,
                        notice: None,
                    };
                }
                Err(code) => {
                    let missing = code == "not_found";
                    if missing {
                        self.drafts.remove_task(&pending.task_id);
                        self.detail = None;
                        self.sessions.clear();
                        self.confirm_action = None;
                        self.input_choice = None;
                    }
                    self.detail_error = Some(code);
                    return ReceiveOutcome::Updated {
                        reload_detail: None,
                        clear_inputs: missing,
                        notice: None,
                    };
                }
            }
        }

        if self
            .pending_sessions
            .as_ref()
            .is_some_and(|p| p.id == id && p.token == token)
        {
            let pending = self.pending_sessions.take().unwrap();
            if id != active_row
                || self.selected_task_id.as_deref() != Some(pending.task_id.as_str())
            {
                return ReceiveOutcome::Ignored;
            }
            if let Ok(value) = result
                && let Ok(resp) = serde_json::from_value::<SessionsResponse>(value)
                && resp.task_id == pending.task_id
            {
                self.sessions = resp.sessions;
                return ReceiveOutcome::Updated {
                    reload_detail: None,
                    clear_inputs: false,
                    notice: None,
                };
            }
            return ReceiveOutcome::Ignored;
        }

        if self
            .pending_step_session
            .as_ref()
            .is_some_and(|p| p.id == id && p.token == token)
        {
            let pending = self.pending_step_session.take().unwrap();
            if id != active_row
                || self.selected_task_id.as_deref() != Some(pending.task_id.as_str())
            {
                return ReceiveOutcome::Ignored;
            }
            match pending.kind {
                StepSessionRequestKind::Read | StepSessionRequestKind::Prompt => match result {
                    Ok(value) => match serde_json::from_value::<StepSessionResponse>(value) {
                        Ok(resp)
                            if resp.task_id == pending.task_id
                                && resp.session_id == pending.session_id =>
                        {
                            if resp.revision >= self.last_revision {
                                self.last_revision = resp.revision;
                            }
                            self.step_session_error = None;
                            self.step_session = Some(StepSessionSnapshot {
                                task_id: resp.task_id,
                                session_id: resp.session_id,
                                title: resp.title,
                                status: resp.status,
                                archived: resp.archived,
                                total_entries: resp.total_entries,
                                entries: resp.entries,
                            });
                            return ReceiveOutcome::Updated {
                                reload_detail: (pending.kind == StepSessionRequestKind::Prompt)
                                    .then_some(pending.task_id),
                                clear_inputs: false,
                                notice: None,
                            };
                        }
                        _ => {
                            self.step_session_error = Some("request_failed".into());
                            return ReceiveOutcome::Updated {
                                reload_detail: None,
                                clear_inputs: false,
                                notice: None,
                            };
                        }
                    },
                    Err(code) => {
                        self.step_session_error = Some(code);
                        return ReceiveOutcome::Updated {
                            reload_detail: None,
                            clear_inputs: false,
                            notice: if pending.kind == StepSessionRequestKind::Prompt {
                                Some(NoticeKind::ActionFailed)
                            } else {
                                None
                            },
                        };
                    }
                },
                StepSessionRequestKind::Cancel => match result {
                    Ok(value) => {
                        if let Ok(resp) = serde_json::from_value::<CancelStepSessionResponse>(value)
                            && resp.task_id == pending.task_id
                            && resp.session_id == pending.session_id
                            && resp.revision >= self.last_revision
                        {
                            self.last_revision = resp.revision;
                        }
                        self.step_session_error = None;
                        return ReceiveOutcome::Updated {
                            reload_detail: Some(pending.task_id),
                            clear_inputs: false,
                            notice: Some(NoticeKind::StepSessionStopped),
                        };
                    }
                    Err(code) => {
                        self.step_session_error = Some(code);
                        return ReceiveOutcome::Updated {
                            reload_detail: None,
                            clear_inputs: false,
                            notice: Some(NoticeKind::ActionFailed),
                        };
                    }
                },
            }
        }

        if self
            .pending_action
            .as_ref()
            .is_some_and(|p| p.id == id && p.token == token)
        {
            let pending = self.pending_action.take().unwrap();
            if id != active_row {
                return ReceiveOutcome::Ignored;
            }
            match result {
                Ok(value) if pending.kind == ActionKind::Delete => {
                    let Ok(resp) = serde_json::from_value::<DeleteResponse>(value) else {
                        self.action_error = Some("request_failed".into());
                        return ReceiveOutcome::Updated {
                            reload_detail: None,
                            clear_inputs: false,
                            notice: Some(NoticeKind::ActionFailed),
                        };
                    };
                    if resp.revision >= self.last_revision {
                        self.last_revision = resp.revision;
                    }
                    self.tasks.retain(|t| t.id != resp.task_id);
                    self.drafts.remove_task(&resp.task_id);
                    let was_selected =
                        self.selected_task_id.as_deref() == Some(resp.task_id.as_str());
                    if was_selected {
                        self.selected_task_id = None;
                        self.detail = None;
                        self.sessions.clear();
                        self.selected_step_id = None;
                        self.detail_error = None;
                        self.pin_step_id = None;
                        self.pin_agent_id = None;
                    }
                    self.confirm_action = None;
                    self.action_error = None;
                    self.input_choice = None;
                    return ReceiveOutcome::Updated {
                        reload_detail: None,
                        clear_inputs: was_selected,
                        notice: Some(NoticeKind::Deleted),
                    };
                }
                Ok(value) if pending.kind == ActionKind::PublishWorkflow => {
                    let Ok(resp) = serde_json::from_value::<PublishWorkflowResponse>(value) else {
                        self.action_error = Some("request_failed".into());
                        return ReceiveOutcome::Updated {
                            reload_detail: None,
                            clear_inputs: false,
                            notice: Some(NoticeKind::ActionFailed),
                        };
                    };
                    if resp.revision >= self.last_revision {
                        self.last_revision = resp.revision;
                    }
                    let _ = resp.task_id;
                    self.action_error = None;
                    return ReceiveOutcome::Updated {
                        reload_detail: None,
                        clear_inputs: false,
                        notice: Some(NoticeKind::WorkflowPublishAsked),
                    };
                }
                Ok(value) => {
                    let Ok(resp) = serde_json::from_value::<TaskResponse>(value) else {
                        self.action_error = Some("request_failed".into());
                        return ReceiveOutcome::Updated {
                            reload_detail: None,
                            clear_inputs: false,
                            notice: Some(NoticeKind::ActionFailed),
                        };
                    };
                    if pending.kind == ActionKind::Archive && !resp.task.summary.archived {
                        self.action_error = Some("conflict".into());
                        return ReceiveOutcome::Updated {
                            reload_detail: None,
                            clear_inputs: false,
                            notice: Some(NoticeKind::ActionFailed),
                        };
                    }
                    if pending.kind == ActionKind::Restore && resp.task.summary.archived {
                        self.action_error = Some("conflict".into());
                        return ReceiveOutcome::Updated {
                            reload_detail: None,
                            clear_inputs: false,
                            notice: Some(NoticeKind::ActionFailed),
                        };
                    }
                    let archived_undo_meta = (pending.kind == ActionKind::Archive).then(|| {
                        (
                            resp.task.summary.id.clone(),
                            resp.task.summary.title.clone(),
                        )
                    });
                    let restored_project = (pending.kind == ActionKind::Restore)
                        .then(|| resp.task.summary.project_name.clone());
                    let saved_usable = resp
                        .task
                        .save_workflow
                        .saved
                        .as_ref()
                        .is_some_and(|s| s.usable);
                    self.drafts.clear_after_action(
                        &pending.task_id,
                        pending.kind,
                        pending.step_id.as_deref(),
                        pending.round_id.as_deref(),
                        pending.from_retry_input,
                    );
                    let mut cleared_selected_archive = false;
                    if resp.revision >= self.last_revision {
                        self.last_revision = resp.revision;
                        self.apply_view(resp.task);
                    }
                    if let Some((tid, title)) = archived_undo_meta {
                        self.pending_archive_undo = Some((tid.clone(), title));
                        if self.selected_task_id.as_deref() == Some(tid.as_str()) {
                            self.selected_task_id = None;
                            self.detail = None;
                            self.sessions.clear();
                            self.selected_step_id = None;
                            self.step_session = None;
                            self.step_session_error = None;
                            self.pending_step_session = None;
                            self.detail_error = None;
                            self.pin_step_id = None;
                            self.pin_agent_id = None;
                            cleared_selected_archive = true;
                        }
                    }
                    if let Some(proj) = restored_project {
                        self.archive_undo.dismiss_task_id(&pending.task_id);
                        self.last_restored_project = Some(proj);
                    }
                    self.action_error = None;
                    self.confirm_action = None;
                    if matches!(
                        pending.kind,
                        ActionKind::Answer | ActionKind::TriggerInput | ActionKind::Cancel
                    ) {
                        self.input_choice = None;
                    }
                    let notice = match pending.kind {
                        ActionKind::ReviewApprove => NoticeKind::ReviewApproved,
                        ActionKind::ReviewSendBack => NoticeKind::ReviewSentBack,
                        ActionKind::Answer | ActionKind::TriggerInput => NoticeKind::Answered,
                        ActionKind::Retry => NoticeKind::Retried,
                        ActionKind::Cancel => NoticeKind::Cancelled,
                        ActionKind::Delete => NoticeKind::Deleted,
                        ActionKind::Pin => NoticeKind::PinSaved,
                        ActionKind::Note => NoticeKind::NoteAdded,
                        ActionKind::Update => NoticeKind::Updated,
                        ActionKind::Archive => NoticeKind::Archived,
                        ActionKind::Restore => NoticeKind::Restored,
                        ActionKind::CompleteStep => NoticeKind::StepCompleted,
                        ActionKind::RetriggerStep => NoticeKind::StepRetriggered,
                        ActionKind::ClearAsking => NoticeKind::AskingCleared,
                        ActionKind::ReopenRound => NoticeKind::RoundReopened,
                        ActionKind::RunLocal => NoticeKind::RunLocalStarted,
                        ActionKind::ExtendSendBackLimit => NoticeKind::SendBackExtended,
                        ActionKind::ExtendCircuitBreaker => NoticeKind::CircuitBreakerExtended,
                        ActionKind::IgnorePlanLimits => NoticeKind::PlanLimitsIgnored,
                        ActionKind::SetAutoPool => NoticeKind::AutoPoolUpdated,
                        ActionKind::AllowSharedReview => NoticeKind::SharedReviewAllowed,
                        ActionKind::SaveWorkflow => {
                            if saved_usable {
                                NoticeKind::WorkflowSavedApproved
                            } else {
                                NoticeKind::WorkflowSavedUnapproved
                            }
                        }
                        ActionKind::PublishWorkflow => NoticeKind::WorkflowPublishAsked,
                    };
                    return ReceiveOutcome::Updated {
                        reload_detail: None,
                        clear_inputs: cleared_selected_archive
                            || !matches!(
                                pending.kind,
                                ActionKind::Pin
                                    | ActionKind::Update
                                    | ActionKind::Restore
                                    | ActionKind::ClearAsking
                                    | ActionKind::RunLocal
                                    | ActionKind::ExtendSendBackLimit
                                    | ActionKind::ExtendCircuitBreaker
                                    | ActionKind::IgnorePlanLimits
                                    | ActionKind::SetAutoPool
                                    | ActionKind::AllowSharedReview
                                    | ActionKind::SaveWorkflow
                                    | ActionKind::PublishWorkflow
                            ),
                        notice: Some(notice),
                    };
                }
                Err(code) => {
                    let is_conflict = code == "conflict";
                    self.action_error = Some(code);
                    if is_conflict {
                        self.confirm_action = None;
                    }
                    let reload_detail = if is_conflict
                        && self.selected_task_id.as_deref() == Some(pending.task_id.as_str())
                    {
                        Some(pending.task_id)
                    } else {
                        None
                    };
                    return ReceiveOutcome::Updated {
                        reload_detail,
                        clear_inputs: false,
                        notice: Some(if is_conflict {
                            NoticeKind::Conflict
                        } else {
                            NoticeKind::ActionFailed
                        }),
                    };
                }
            }
        }

        ReceiveOutcome::Ignored
    }
}

pub(super) fn default_step_id(view: &TaskView) -> Option<&str> {
    if let Some(need) = view.needs.first() {
        return Some(need.step_id());
    }
    if let Some(step) = view.summary.steps.iter().find(|s| {
        matches!(
            s.state,
            StepState::NeedsYou | StepState::Error | StepState::Running
        )
    }) {
        return Some(step.id.as_str());
    }
    if let Some(step) = view
        .summary
        .steps
        .iter()
        .rev()
        .find(|s| s.state == StepState::Done)
    {
        return Some(step.id.as_str());
    }
    view.workflow_steps.first().map(|s| s.id.as_str())
}

pub(super) fn latest_round_for_step<'a>(
    view: &'a TaskView,
    step_id: &str,
) -> Option<&'a RoundView> {
    view.rounds.iter().rev().find(|r| r.step_id == step_id)
}

pub(super) fn is_live_round_state(state: RoundState) -> bool {
    matches!(
        state,
        RoundState::Queued
            | RoundState::Starting
            | RoundState::Working
            | RoundState::Picking
            | RoundState::Reviewing
            | RoundState::Person
            | RoundState::Stuck
    )
}

pub(super) fn is_reopenable_round_state(state: RoundState) -> bool {
    matches!(
        state,
        RoundState::Stuck
            | RoundState::Working
            | RoundState::Picking
            | RoundState::Stopped
            | RoundState::Done
    )
}

pub(super) fn session_status_label(status: &str, t: Theme) -> &'static str {
    match status {
        "starting" => t.tr("Starting", "启动中"),
        "running" => t.tr("Running", "运行中"),
        "awaiting_permission" => t.tr("Waiting", "待确认"),
        "ready" => t.tr("Ready", "就绪"),
        "closed" => t.tr("Closed", "已关闭"),
        "failed" => t.tr("Failed", "失败"),
        "auth_required" => t.tr("Auth needed", "需登录"),
        _ => t.tr("Unknown", "未知"),
    }
}

pub(super) fn step_title<'a>(view: &'a TaskView, step_id: &'a str) -> &'a str {
    view.workflow_steps
        .iter()
        .find(|s| s.id == step_id)
        .map(|s| s.name.as_str())
        .or_else(|| {
            view.summary
                .steps
                .iter()
                .find(|s| s.id == step_id)
                .map(|s| s.name.as_str())
        })
        .unwrap_or(step_id)
}

pub(super) fn status_label(status: TaskStatus, t: Theme) -> &'static str {
    match status {
        TaskStatus::Running => t.tr("Running", "运行中"),
        TaskStatus::Done => t.tr("Done", "已完成"),
        TaskStatus::Dropped => t.tr("Stopped", "已中止"),
        TaskStatus::Cancelled => t.tr("Cancelled", "已取消"),
    }
}

pub(super) fn step_state_label(state: StepState, t: Theme) -> &'static str {
    match state {
        StepState::NotReached => t.tr("Not started", "未开始"),
        StepState::Waiting => t.tr("Waiting", "等待中"),
        StepState::Running => t.tr("Running", "执行中"),
        StepState::NeedsYou => t.tr("Needs you", "待处理"),
        StepState::Error => t.tr("Needs retry", "异常"),
        StepState::Done => t.tr("Done", "已完成"),
    }
}

pub(super) fn round_state_label(state: RoundState, t: Theme) -> &'static str {
    match state {
        RoundState::Queued => t.tr("Queued", "排队中"),
        RoundState::Starting => t.tr("Starting", "启动中"),
        RoundState::Working => t.tr("Working", "执行中"),
        RoundState::Picking => t.tr("Picking next", "选择下一步"),
        RoundState::Reviewing => t.tr("Awaiting review", "待评审"),
        RoundState::Person => t.tr("Awaiting your input", "等待输入"),
        RoundState::Stuck => t.tr("Stuck", "已阻塞"),
        RoundState::Done => t.tr("Done", "已完成"),
        RoundState::Stopped => t.tr("Stopped", "已停止"),
    }
}

pub(super) fn step_mode_label(mode: StepMode, t: Theme) -> &'static str {
    match mode {
        StepMode::Auto => t.tr("Auto", "自动"),
        StepMode::Input => t.tr("Input", "人工输入"),
        StepMode::Collab => t.tr("Collab", "协作"),
        StepMode::Review => t.tr("Review", "评审"),
    }
}

pub(super) fn stuck_reason_text(reason: StuckReason, t: Theme) -> &'static str {
    match reason {
        StuckReason::SendBackLimit => t.tr(
            "Send-back limit reached. Raise the limit to continue, or cancel the task.",
            "已达到打回次数上限。可调高打回上限继续执行，或取消任务。",
        ),
        StuckReason::NoReport => t.tr(
            "The step session ended without submitting a report.",
            "该步骤会话未提交结果即已结束。",
        ),
        StuckReason::NoPick => t.tr(
            "The step finished without choosing the next agent.",
            "该步骤完成后未选定下一步执行智能体。",
        ),
        StuckReason::PicksRefused => t.tr(
            "Three consecutive agent picks could not start.",
            "连续三次智能体选择均无法启动。",
        ),
        StuckReason::SessionGone => t.tr(
            "The step’s backing session was removed.",
            "该步骤关联的会话已不存在。",
        ),
        StuckReason::StartFailed => t.tr(
            "Failed to start the step’s agent session.",
            "启动步骤智能体会话失败。",
        ),
        StuckReason::MergeFailed => t.tr(
            "Merging parallel step branches failed.",
            "合并并行步骤分支失败。",
        ),
    }
}

pub(super) fn blocked_reason_text(need: &TaskNeed, t: Theme) -> String {
    let TaskNeed::Blocked {
        reason_kind,
        agent_id,
        resets_at,
        why,
        missing,
        host,
        conflict,
        ..
    } = need
    else {
        return String::new();
    };
    match reason_kind.as_str() {
        "limit" => {
            let who = agent_id.as_deref().unwrap_or(t.tr("Agent", "智能体"));
            if let Some(ts) = resets_at {
                let at = format_timestamp(*ts, t.zh);
                if t.zh {
                    format!(
                        "{who} 达到套餐限额，预计 {at} 恢复。可等待恢复、忽略本次限额或切换步骤 Pin。"
                    )
                } else {
                    format!(
                        "{who} reached its plan limit; resets around {at}. Wait, run anyway, or pin another agent."
                    )
                }
            } else if t.zh {
                format!("{who} 达到套餐限额，等待恢复、忽略本次限额或切换其他步骤 Pin。")
            } else {
                format!(
                    "{who} reached its plan limit; wait for reset, run anyway, or pin another agent."
                )
            }
        }
        "unusable" => {
            let who = agent_id.as_deref().unwrap_or(t.tr("Agent", "智能体"));
            let reason = why.as_deref().unwrap_or("unavailable");
            if t.zh {
                format!("{who} 当前不可用（{reason}）。")
            } else {
                format!("{who} is currently unusable ({reason}).")
            }
        }
        "tools" => {
            let list = missing.join(", ");
            if t.zh {
                format!("缺少必需工具或技能：{list}")
            } else {
                format!("Missing required tools or skills: {list}")
            }
        }
        "host_offline" | "host_unknown" => {
            let h = host.as_deref().unwrap_or(t.tr("remote host", "远端主机"));
            if t.zh {
                format!("目标主机不可达：{h}")
            } else {
                format!("Target host is unavailable: {h}")
            }
        }
        "pool_conflict" => {
            let kind = conflict.as_deref().unwrap_or("conflict");
            if t.zh {
                format!("模型候选池规则冲突（{kind}），请在 Pin 中调整步骤智能体。")
            } else {
                format!("Model pool conflict ({kind}); adjust the step pin to proceed.")
            }
        }
        "pool_unavailable" => t
            .tr(
                "No candidate in the Auto model pool can run this step right now.",
                "当前自动模型候选池中没有可执行该步骤的候选。",
            )
            .to_owned(),
        "no_agent" | "no_picker" => t
            .tr(
                "No agent is selected for this step yet. Pin an agent to continue.",
                "尚未为该步骤选定智能体，请先在 Pin 中指定执行智能体。",
            )
            .to_owned(),
        _ => t
            .tr(
                "This step is currently blocked and waiting to start.",
                "该步骤当前受阻，正在等待满足启动条件。",
            )
            .to_owned(),
    }
}

/// Groups workflow steps into sequential stages so parallel fan-out targets (`to.len() > 1`)
/// render side-by-side in the same stage, ignoring backward (send-back) edges.
pub(super) fn workflow_parallel_stages(steps: &[WorkflowStep]) -> Vec<Vec<usize>> {
    if steps.is_empty() {
        return Vec::new();
    }
    let idx_by_id: HashMap<&str, usize> = steps
        .iter()
        .enumerate()
        .map(|(i, s)| (s.id.as_str(), i))
        .collect();
    let mut depth = vec![0usize; steps.len()];
    let mut has_forward_edge = false;
    for (i, step) in steps.iter().enumerate() {
        for outcome in &step.outcomes {
            for target_id in &outcome.to {
                if let Some(&j) = idx_by_id.get(target_id.as_str())
                    && j > i
                {
                    has_forward_edge = true;
                    depth[j] = depth[j].max(depth[i] + 1);
                }
            }
        }
    }
    if !has_forward_edge {
        return (0..steps.len()).map(|i| vec![i]).collect();
    }
    let max_depth = depth.iter().copied().max().unwrap_or(0);
    let mut stages: Vec<Vec<usize>> = Vec::with_capacity(max_depth + 1);
    for d in 0..=max_depth {
        let group: Vec<usize> = (0..steps.len()).filter(|&i| depth[i] == d).collect();
        if !group.is_empty() {
            stages.push(group);
        }
    }
    stages
}

pub(super) fn error_label(code: &str, t: Theme) -> &'static str {
    match code {
        "empty_text" => t.tr(
            "Please enter the required note or input before submitting.",
            "提交前请先填写必填说明或输入内容。",
        ),
        "text_too_long" => t.tr(
            "The text exceeds the maximum allowed length.",
            "输入内容超出了允许的最大长度。",
        ),
        "conflict" => t.tr(
            "The task round or step state changed on the host. Synced latest state.",
            "任务轮次或步骤状态已在主机端变化，已同步最新状态。",
        ),
        "not_found" => t.tr(
            "This task or step no longer exists on the host.",
            "该任务或步骤在主机端已不存在。",
        ),
        "operation_restricted" => t.tr(
            "This operation is restricted and cannot bypass limits or permissions.",
            "该操作受限，不允许绕过限额或权限策略。",
        ),
        "auth_required" => t.tr(
            "Agent sign-in is required before continuing this step.",
            "请先完成智能体登录再继续该步骤。",
        ),
        "agent_unavailable" => t.tr(
            "The selected agent is unavailable on this computer.",
            "所选智能体在当前电脑上不可用。",
        ),
        "session_busy" => t.tr(
            "The step session is currently busy. Try again shortly.",
            "该步骤会话当前正忙，请稍后重试。",
        ),
        "invalid_request" | "unexpected_field" => t.tr(
            "The task request was rejected as invalid.",
            "任务请求参数无效，已被拒绝。",
        ),
        _ => t.tr(
            "Couldn’t sync tasks with the local host. Try again.",
            "未能与本机主机同步任务，请重试。",
        ),
    }
}

pub(super) fn format_timestamp(ms: i64, zh: bool) -> String {
    let Ok(utc) = OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000) else {
        return String::new();
    };
    let local = UtcOffset::current_local_offset()
        .map(|offset| utc.to_offset(offset))
        .unwrap_or(utc);
    let now = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
    if local.date() == now.date() {
        format!("{:02}:{:02}", local.hour(), local.minute())
    } else if zh {
        format!(
            "{}月{}日 {:02}:{:02}",
            local.month() as u8,
            local.day(),
            local.hour(),
            local.minute()
        )
    } else {
        format!(
            "{:02}-{:02} {:02}:{:02}",
            local.month() as u8,
            local.day(),
            local.hour(),
            local.minute()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_summary(id: &str, status: &str, needs_you: bool, updated_at: i64) -> Value {
        json!({
            "id": id,
            "projectName": "demo-repo",
            "title": format!("Task {id}"),
            "workflowId": "wf-1",
            "workflowName": "Delivery",
            "status": status,
            "stepTotal": 2,
            "stepDone": if status == "done" { 2 } else { 0 },
            "needsYou": needs_you,
            "needKinds": if needs_you { json!(["review"]) } else { json!([]) },
            "error": false,
            "running": status == "running",
            "agents": ["codex"],
            "pinned": false,
            "archived": false,
            "unread": needs_you,
            "createdAt": 1000,
            "updatedAt": updated_at,
            "steps": [
                { "id": "plan", "name": "Plan", "state": if needs_you { "needs_you" } else { "done" }, "rounds": 1 }
            ]
        })
    }

    fn sample_view(id: &str, status: &str) -> Value {
        let mut obj = sample_summary(id, status, status == "running", 2000);
        obj["text"] = json!("Ship task workbench");
        obj["workflowSteps"] = json!([
            {
                "id": "plan",
                "name": "Plan",
                "mode": "review",
                "by": "agent",
                "handIn": "document",
                "youReview": true,
                "prompt": "Draft plan",
                "outcomes": [{ "name": "done", "label": "Done", "to": [] }]
            }
        ]);
        obj["pins"] = json!({});
        obj["notes"] = json!([]);
        obj["rounds"] = json!([
            {
                "id": "r-1",
                "stepId": "plan",
                "n": 1,
                "state": if status == "running" { "reviewing" } else { "done" },
                "queuedAt": 1000,
                "asking": false,
                "awaitingUser": false,
                "pausedByCircuitBreaker": false
            }
        ]);
        obj["needs"] = if status == "running" {
            json!([{ "kind": "review", "stepId": "plan", "roundId": "r-1" }])
        } else {
            json!([])
        };
        obj["deliverables"] = json!([]);
        obj["circuitBreakerTripped"] = json!(false);
        obj
    }

    #[test]
    fn default_state_is_hidden_and_needs_initial_load() {
        let state = State::default();
        assert!(!state.visible);
        assert!(!state.loaded);
        assert!(state.needs_initial_load());
        assert!(state.tasks.is_empty());
    }

    #[test]
    fn stale_row_or_token_responses_are_ignored() {
        let mut state = State {
            pending_list: Some(PendingList {
                id: 0,
                token: 10,
                manual: false,
            }),
            ..Default::default()
        };
        // Wrong token ignored.
        let ignored = state.apply_response(
            0,
            99,
            0,
            Ok(json!({ "action": "list", "revision": 1, "tasks": [] })),
        );
        assert_eq!(ignored, ReceiveOutcome::Ignored);
        assert!(state.pending_list.is_some());

        // Switched active row drops stale response.
        let switched = state.apply_response(
            0,
            10,
            1,
            Ok(json!({ "action": "list", "revision": 2, "tasks": [sample_summary("t1", "running", true, 100)] })),
        );
        assert_eq!(switched, ReceiveOutcome::Ignored);
        assert!(!state.loaded);
        assert!(state.tasks.is_empty());
        assert!(!state.needs_initial_load());
    }

    #[test]
    fn initial_list_failure_and_bad_payload_stop_auto_reload_until_explicit_retry() {
        let mut state = State::default();
        assert!(state.needs_initial_load());

        // First load fails with host error: must NOT auto-request again on re-render.
        state.list_attempted = true;
        state.pending_list = Some(PendingList {
            id: 0,
            token: 1,
            manual: false,
        });
        let failed = state.apply_response(0, 1, 0, Err("request_failed".into()));
        assert!(matches!(failed, ReceiveOutcome::Updated { .. }));
        assert!(!state.loaded);
        assert_eq!(state.list_error.as_deref(), Some("request_failed"));
        assert!(!state.needs_initial_load());

        // Dismissing the banner error must still not trigger an automatic reload loop.
        state.list_error = None;
        assert!(!state.needs_initial_load());

        // Explicit retry receives malformed payload: records error and does NOT auto-loop.
        state.pending_list = Some(PendingList {
            id: 0,
            token: 2,
            manual: true,
        });
        let malformed = state.apply_response(0, 2, 0, Ok(json!({ "unexpected": true })));
        assert!(matches!(malformed, ReceiveOutcome::Updated { .. }));
        assert!(!state.loaded);
        assert_eq!(state.list_error.as_deref(), Some("request_failed"));
        assert!(!state.needs_initial_load());

        // Subsequent explicit retry succeeds and clears error.
        state.list_error = None;
        state.pending_list = Some(PendingList {
            id: 0,
            token: 3,
            manual: true,
        });
        let ok = state.apply_response(
            0,
            3,
            0,
            Ok(json!({
                "action": "list",
                "revision": 4,
                "tasks": [sample_summary("t1", "running", true, 100)]
            })),
        );
        assert_eq!(
            ok,
            ReceiveOutcome::Updated {
                reload_detail: None,
                clear_inputs: false,
                notice: Some(NoticeKind::Refreshed),
            }
        );
        assert!(state.loaded);
        assert!(state.list_error.is_none());
        assert_eq!(state.tasks.len(), 1);
    }

    #[test]
    fn detail_switch_drops_previous_task_response_and_push_removal_clears_selection() {
        let mut state = State {
            selected_task_id: Some("t2".into()),
            pending_detail: Some(PendingDetail {
                id: 0,
                token: 5,
                task_id: "t1".into(),
            }),
            ..Default::default()
        };
        let dropped = state.apply_response(
            0,
            5,
            0,
            Ok(json!({ "action": "get", "revision": 1, "task": sample_view("t1", "running") })),
        );
        assert_eq!(dropped, ReceiveOutcome::Ignored);
        assert!(state.detail.is_none());

        // Matching push event populates detail for selected task.
        let updated = state.apply_response(
            0,
            0,
            0,
            Ok(json!({ "event": "changed", "revision": 2, "task": sample_view("t2", "running") })),
        );
        assert!(matches!(updated, ReceiveOutcome::Updated { .. }));
        assert_eq!(
            state.detail.as_ref().map(|d| d.summary.id.as_str()),
            Some("t2")
        );

        // Push removal clears selection and detail.
        let removed = state.apply_response(
            0,
            0,
            0,
            Ok(json!({ "event": "removed", "revision": 3, "taskId": "t2" })),
        );
        assert!(matches!(
            removed,
            ReceiveOutcome::Updated {
                clear_inputs: true,
                ..
            }
        ));
        assert!(state.selected_task_id.is_none());
        assert!(state.detail.is_none());
    }

    #[test]
    fn action_conflict_triggers_detail_reload() {
        let mut state = State {
            selected_task_id: Some("t1".into()),
            pending_action: Some(PendingAction {
                id: 0,
                token: 7,
                task_id: "t1".into(),
                step_id: Some("plan".into()),
                round_id: Some("r-1".into()),
                from_retry_input: false,
                kind: ActionKind::ReviewApprove,
            }),
            ..Default::default()
        };
        let outcome = state.apply_response(0, 7, 0, Err("conflict".into()));
        assert_eq!(
            outcome,
            ReceiveOutcome::Updated {
                reload_detail: Some("t1".into()),
                clear_inputs: false,
                notice: Some(NoticeKind::Conflict),
            }
        );
        assert_eq!(state.action_error.as_deref(), Some("conflict"));
    }

    #[test]
    fn confirm_action_clears_when_task_status_changes_on_push() {
        let mut state = State {
            selected_task_id: Some("t1".into()),
            confirm_action: Some(ConfirmAction {
                kind: ConfirmKind::Cancel,
                task_id: "t1".into(),
            }),
            ..Default::default()
        };
        let outcome = state.apply_response(
            0,
            0,
            0,
            Ok(json!({ "event": "changed", "revision": 5, "task": sample_view("t1", "done") })),
        );
        assert!(matches!(outcome, ReceiveOutcome::Updated { .. }));
        assert!(state.confirm_action.is_none());
    }

    #[test]
    fn linked_sessions_drop_stale_task_response() {
        let mut state = State {
            selected_task_id: Some("t2".into()),
            pending_sessions: Some(PendingSessions {
                id: 0,
                token: 11,
                task_id: "t1".into(),
            }),
            ..Default::default()
        };
        let ignored = state.apply_response(
            0,
            11,
            0,
            Ok(json!({
                "action": "sessions",
                "revision": 1,
                "taskId": "t1",
                "sessions": [{ "id": "s1", "agentId": "codex", "status": "ready", "updatedAt": 1000 }]
            })),
        );
        assert_eq!(ignored, ReceiveOutcome::Ignored);
        assert!(state.sessions.is_empty());
    }

    #[test]
    fn delete_and_recovery_actions_update_state_cleanly() {
        let mut state = State {
            selected_task_id: Some("t1".into()),
            tasks: vec![serde_json::from_value(sample_view("t1", "done")).unwrap()],
            pending_action: Some(PendingAction {
                id: 0,
                token: 50,
                task_id: "t1".into(),
                step_id: None,
                round_id: None,
                from_retry_input: false,
                kind: ActionKind::Delete,
            }),
            ..Default::default()
        };
        let deleted = state.apply_response(
            0,
            50,
            0,
            Ok(json!({ "action": "delete", "revision": 12, "taskId": "t1" })),
        );
        assert_eq!(
            deleted,
            ReceiveOutcome::Updated {
                reload_detail: None,
                clear_inputs: true,
                notice: Some(NoticeKind::Deleted),
            }
        );
        assert!(state.tasks.is_empty());
        assert!(state.selected_task_id.is_none());

        state.pending_action = Some(PendingAction {
            id: 0,
            token: 51,
            task_id: "t2".into(),
            step_id: Some("plan".into()),
            round_id: None,
            from_retry_input: false,
            kind: ActionKind::ExtendCircuitBreaker,
        });
        let extended = state.apply_response(
            0,
            51,
            0,
            Ok(json!({ "action": "extendCircuitBreaker", "revision": 13, "task": sample_view("t2", "running") })),
        );
        assert_eq!(
            extended,
            ReceiveOutcome::Updated {
                reload_detail: None,
                clear_inputs: false,
                notice: Some(NoticeKind::CircuitBreakerExtended),
            }
        );
    }

    #[test]
    fn save_workflow_response_rejects_stale_row_and_updates_active_row() {
        let hash = "a".repeat(64);
        let mut saved_view = sample_view("t1", "done");
        saved_view["saveWorkflow"] = json!({
            "eligible": true,
            "workflowHash": hash,
            "saved": { "id": "wf-1", "name": "Delivery", "approval": "approved", "hash": hash, "usable": true }
        });

        let mut state = State {
            selected_task_id: Some("t1".into()),
            pending_action: Some(PendingAction {
                id: 0,
                token: 42,
                task_id: "t1".into(),
                step_id: None,
                round_id: None,
                from_retry_input: false,
                kind: ActionKind::SaveWorkflow,
            }),
            ..Default::default()
        };
        // Switched active row rejects stale saveWorkflow response.
        let ignored = state.apply_response(
            0,
            42,
            1,
            Ok(json!({ "action": "saveWorkflow", "revision": 9, "task": saved_view })),
        );
        assert_eq!(ignored, ReceiveOutcome::Ignored);
        assert!(state.detail.is_none());

        // Active row accepts usable response and records saved+approved state.
        state.pending_action = Some(PendingAction {
            id: 1,
            token: 43,
            task_id: "t1".into(),
            step_id: None,
            round_id: None,
            from_retry_input: false,
            kind: ActionKind::SaveWorkflow,
        });
        let accepted = state.apply_response(
            1,
            43,
            1,
            Ok(json!({ "action": "saveWorkflow", "revision": 10, "task": saved_view })),
        );
        assert_eq!(
            accepted,
            ReceiveOutcome::Updated {
                reload_detail: None,
                clear_inputs: false,
                notice: Some(NoticeKind::WorkflowSavedApproved),
            }
        );
        assert_eq!(
            state
                .detail
                .as_ref()
                .and_then(|d| d.save_workflow.saved.as_ref())
                .map(|s| (s.name.as_str(), s.usable)),
            Some(("Delivery", true))
        );

        // Saved-only (unapproved/unusable) read-back surfaces explicit unapproved notice.
        let mut unapproved_view = sample_view("t1", "done");
        unapproved_view["saveWorkflow"] = json!({
            "eligible": true,
            "workflowHash": hash,
            "saved": { "id": "wf-1", "name": "Delivery", "approval": "pending", "hash": hash, "usable": false }
        });
        state.pending_action = Some(PendingAction {
            id: 1,
            token: 44,
            task_id: "t1".into(),
            step_id: None,
            round_id: None,
            from_retry_input: false,
            kind: ActionKind::SaveWorkflow,
        });
        let saved_only = state.apply_response(
            1,
            44,
            1,
            Ok(json!({ "action": "saveWorkflow", "revision": 11, "task": unapproved_view })),
        );
        assert_eq!(
            saved_only,
            ReceiveOutcome::Updated {
                reload_detail: None,
                clear_inputs: false,
                notice: Some(NoticeKind::WorkflowSavedUnapproved),
            }
        );
    }

    #[test]
    fn overview_readonly_summary_queries_filter_active_and_deduplicate_covered_tasks() {
        let mut state = State::default();
        let make_task =
            |id: &str, status: TaskStatus, needs_you: bool, error: bool, archived: bool| {
                TaskSummary {
                    edges: None,
                    send_back_limit: None,
                    id: id.into(),
                    project_path: None,
                    project_name: "Orbit".into(),
                    title: format!("Task {id}"),
                    workflow_name: "Delivery".into(),
                    workflow_short_name: None,
                    status,
                    step_total: 2,
                    step_done: 1,
                    needs_you,
                    need_kinds: Vec::new(),
                    error,
                    running: status == TaskStatus::Running && !needs_you && !error,
                    branch: Some("main".into()),
                    pinned: id == "t-err",
                    archived,
                    archived_at: archived.then_some(100),
                    unread: needs_you,
                    manual_unread: false,
                    from_session_id: None,
                    created_at: 100,
                    updated_at: 100,
                    steps: vec![
                        TaskStepSummary {
                            activity: Default::default(),
                            id: "s1".into(),
                            name: "Build".into(),
                            prefix: None,
                            mode: None,
                            state: StepState::Done,
                            question: None,
                            rounds: 1,
                        },
                        TaskStepSummary {
                            activity: Default::default(),
                            id: "s2".into(),
                            name: "Review".into(),
                            prefix: None,
                            mode: None,
                            state: if error {
                                StepState::Error
                            } else if needs_you {
                                StepState::NeedsYou
                            } else {
                                StepState::Running
                            },
                            question: None,
                            rounds: 1,
                        },
                    ],
                }
            };
        state.tasks = vec![
            make_task("t-run", TaskStatus::Running, false, false, false),
            make_task("t-need", TaskStatus::Running, true, false, false),
            make_task("t-err", TaskStatus::Running, false, true, false),
            make_task("t-done", TaskStatus::Done, true, true, false),
            make_task("t-arch", TaskStatus::Running, true, false, true),
        ];

        assert_eq!(state.active_task_ids(), vec!["t-err", "t-need", "t-run"]);
        let empty = HashSet::new();
        assert_eq!(state.attention_task_count_excluding(&empty), 2);
        let covered = HashSet::from(["t-need"]);
        assert_eq!(state.attention_task_count_excluding(&covered), 1);
        assert_eq!(state.task_active_step_name("t-err"), Some("Review"));
        assert_eq!(state.task_progress("t-need"), Some((1, 2)));
        assert_eq!(
            state.task_steps_summary("t-need"),
            vec![("Build", "done", 1), ("Review", "needs_you", 1)]
        );
    }

    #[test]
    fn reentry_retains_valid_selection_and_clears_removed_task() {
        let mut state = State {
            loaded: true,
            selected_task_id: Some("t1".into()),
            confirm_action: Some(ConfirmAction {
                kind: ConfirmKind::Cancel,
                task_id: "t1".into(),
            }),
            ..Default::default()
        };
        let s1: TaskSummary =
            serde_json::from_value(sample_summary("t1", "running", true, 100)).unwrap();
        state.tasks.push(s1);

        // Re-entering with t1 still in list keeps selection and requests missing detail,
        // while never reusing a stale confirm bar.
        assert_eq!(state.reconcile_selection_on_reentry(), Some("t1".into()));
        assert_eq!(state.selected_task_id.as_deref(), Some("t1"));
        assert!(state.confirm_action.is_none());

        // When detail is already loaded for t1, re-entry does not force an extra reload.
        let v1: TaskView = serde_json::from_value(sample_view("t1", "running")).unwrap();
        state.detail = Some(v1);
        assert_eq!(state.reconcile_selection_on_reentry(), None);
        assert_eq!(state.selected_task_id.as_deref(), Some("t1"));

        // When t1 disappeared from loaded tasks, re-entry clears the dead selection.
        state.tasks.clear();
        assert_eq!(state.reconcile_selection_on_reentry(), None);
        assert!(state.selected_task_id.is_none());
        assert!(state.detail.is_none());
    }

    #[test]
    fn list_failures_keep_drafts_while_real_shrink_and_unrelated_removal_behave_accurately() {
        let mut state = State {
            selected_task_id: Some("t1".into()),
            ..Default::default()
        };
        let v1: TaskView = serde_json::from_value(sample_view("t1", "running")).unwrap();
        state.apply_view(v1);
        let active_t1 = state.desired_active_inputs();
        state.drafts.flush(
            &active_t1,
            &super::super::drafts::InputSnapshot {
                review_note: "Keep my review draft".into(),
                task_note: "Keep my note".into(),
                ..Default::default()
            },
        );
        state.drafts.flush(
            &ActiveInputs {
                task_note: Some("t2".into()),
                ..Default::default()
            },
            &super::super::drafts::InputSnapshot {
                task_note: "Other task draft".into(),
                ..Default::default()
            },
        );

        // Failed or malformed list response must not clear any drafts.
        state.pending_list = Some(PendingList {
            id: 0,
            token: 1,
            manual: true,
        });
        let err_out = state.apply_response(0, 1, 0, Err("request_failed".into()));
        assert!(matches!(
            err_out,
            ReceiveOutcome::Updated {
                clear_inputs: false,
                ..
            }
        ));
        assert_eq!(
            state.drafts.review_note("t1", "plan", "r-1"),
            "Keep my review draft"
        );
        assert_eq!(state.drafts.task_note("t2"), "Other task draft");

        state.pending_list = Some(PendingList {
            id: 0,
            token: 2,
            manual: true,
        });
        let bad_out = state.apply_response(0, 2, 0, Ok(json!({})));
        assert!(matches!(
            bad_out,
            ReceiveOutcome::Updated {
                clear_inputs: false,
                ..
            }
        ));
        assert_eq!(
            state.drafts.review_note("t1", "plan", "r-1"),
            "Keep my review draft"
        );

        // Push removal of unrelated task t2 keeps t1 selection and does not request clearing t1 inputs.
        let removed_other = state.apply_response(
            0,
            0,
            0,
            Ok(json!({ "event": "removed", "revision": 3, "taskId": "t2" })),
        );
        assert_eq!(
            removed_other,
            ReceiveOutcome::Updated {
                reload_detail: None,
                clear_inputs: false,
                notice: None,
            }
        );
        assert_eq!(state.drafts.task_note("t2"), "");
        assert_eq!(
            state.drafts.review_note("t1", "plan", "r-1"),
            "Keep my review draft"
        );

        // Successful Note action clears only t1's task_note and keeps review_note intact.
        state.pending_action = Some(PendingAction {
            id: 0,
            token: 4,
            task_id: "t1".into(),
            step_id: None,
            round_id: None,
            from_retry_input: false,
            kind: ActionKind::Note,
        });
        let note_ok = state.apply_response(
            0,
            4,
            0,
            Ok(json!({ "action": "note", "revision": 4, "task": sample_view("t1", "running") })),
        );
        assert_eq!(
            note_ok,
            ReceiveOutcome::Updated {
                reload_detail: None,
                clear_inputs: true,
                notice: Some(NoticeKind::NoteAdded),
            }
        );
        assert_eq!(state.drafts.task_note("t1"), "");
        assert_eq!(
            state.drafts.review_note("t1", "plan", "r-1"),
            "Keep my review draft"
        );

        // Failed Review action preserves review_note.
        state.pending_action = Some(PendingAction {
            id: 0,
            token: 5,
            task_id: "t1".into(),
            step_id: Some("plan".into()),
            round_id: Some("r-1".into()),
            from_retry_input: false,
            kind: ActionKind::ReviewSendBack,
        });
        let rev_fail = state.apply_response(0, 5, 0, Err("request_failed".into()));
        assert_eq!(
            rev_fail,
            ReceiveOutcome::Updated {
                reload_detail: None,
                clear_inputs: false,
                notice: Some(NoticeKind::ActionFailed),
            }
        );
        assert_eq!(
            state.drafts.review_note("t1", "plan", "r-1"),
            "Keep my review draft"
        );

        // Valid list shrink dropping t1 prunes t1 drafts and marks selected detail missing.
        state.pending_list = Some(PendingList {
            id: 0,
            token: 6,
            manual: true,
        });
        let shrink = state.apply_response(
            0,
            6,
            0,
            Ok(json!({ "action": "list", "revision": 5, "tasks": [] })),
        );
        assert_eq!(
            shrink,
            ReceiveOutcome::Updated {
                reload_detail: None,
                clear_inputs: true,
                notice: Some(NoticeKind::Refreshed),
            }
        );
        assert!(!state.drafts.has_any_draft());
        assert_eq!(state.detail_error.as_deref(), Some("not_found"));
    }

    #[test]
    fn sidebar_tasks_expose_project_path_and_skip_archived_or_removed() {
        let mut state = State {
            pending_list: Some(PendingList {
                id: 0,
                token: 1,
                manual: false,
            }),
            ..State::default()
        };
        let res = state.apply_response(
            0,
            1,
            0,
            Ok(json!({
                "action": "list",
                "revision": 1,
                "tasks": [
                    {
                        "id": "t-live",
                        "projectPath": "/work/app",
                        "projectName": "app",
                        "title": "Live task",
                        "workflowName": "Delivery",
                        "status": "running",
                        "stepTotal": 3,
                        "stepDone": 1,
                        "needsYou": false,
                        "error": false,
                        "running": true,
                        "pinned": false,
                        "archived": false,
                        "unread": true,
                        "createdAt": 100,
                        "updatedAt": 200
                    },
                    {
                        "id": "t-arch",
                        "projectPath": "/work/app",
                        "projectName": "app",
                        "title": "Archived task",
                        "workflowName": "Delivery",
                        "status": "done",
                        "stepTotal": 3,
                        "stepDone": 3,
                        "needsYou": false,
                        "error": false,
                        "running": false,
                        "pinned": true,
                        "archived": true,
                        "unread": false,
                        "createdAt": 50,
                        "updatedAt": 60
                    }
                ]
            })),
        );
        assert!(matches!(res, ReceiveOutcome::Updated { .. }));
        let items = state.sidebar_tasks();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, "t-live");
        assert_eq!(items[0].project_path, Some("/work/app"));
        assert!(items[0].running);
        assert_eq!(items[0].created_at, 100);

        let removed = state.apply_response(
            0,
            0,
            0,
            Ok(json!({ "event": "removed", "revision": 2, "taskId": "t-live" })),
        );
        assert!(matches!(removed, ReceiveOutcome::Updated { .. }));
        assert!(state.sidebar_tasks().is_empty());
    }

    #[test]
    fn running_workflows_for_sessions_matches_from_session_id_and_skips_archived_or_done() {
        let mut state = State {
            pending_list: Some(PendingList {
                id: 0,
                token: 1,
                manual: false,
            }),
            ..State::default()
        };
        let res = state.apply_response(
            0,
            1,
            0,
            Ok(json!({
                "action": "list",
                "revision": 1,
                "tasks": [
                    {
                        "id": "wf-bot-wait",
                        "projectPath": "/work/app",
                        "projectName": "app",
                        "title": "Release gate",
                        "workflowName": "Release",
                        "status": "running",
                        "stepTotal": 3,
                        "stepDone": 1,
                        "needsYou": true,
                        "error": false,
                        "running": true,
                        "branch": "release/v2",
                        "pinned": false,
                        "archived": false,
                        "unread": true,
                        "fromSessionId": "sess-bot-main",
                        "createdAt": 100,
                        "updatedAt": 250,
                        "steps": [
                            { "id": "s1", "name": "Build", "state": "done", "rounds": 1 },
                            { "id": "s2", "name": "Approve", "state": "needs_you", "rounds": 1 }
                        ]
                    },
                    {
                        "id": "wf-bot-done",
                        "projectName": "app",
                        "title": "Finished workflow",
                        "workflowName": "Release",
                        "status": "done",
                        "stepTotal": 2,
                        "stepDone": 2,
                        "needsYou": false,
                        "error": false,
                        "running": false,
                        "pinned": false,
                        "archived": false,
                        "unread": false,
                        "fromSessionId": "sess-bot-main",
                        "createdAt": 90,
                        "updatedAt": 120
                    },
                    {
                        "id": "wf-other-session",
                        "projectName": "app",
                        "title": "Unrelated workflow",
                        "workflowName": "QA",
                        "status": "running",
                        "stepTotal": 2,
                        "stepDone": 0,
                        "needsYou": true,
                        "error": false,
                        "running": true,
                        "pinned": false,
                        "archived": false,
                        "unread": false,
                        "fromSessionId": "sess-user-other",
                        "createdAt": 110,
                        "updatedAt": 300
                    }
                ]
            })),
        );
        assert!(matches!(res, ReceiveOutcome::Updated { .. }));
        let bot_sessions = HashSet::from(["sess-bot-main"]);
        let linked = state.running_workflows_for_sessions(&bot_sessions);
        assert_eq!(linked.len(), 1);
        assert_eq!(linked[0].id, "wf-bot-wait");
        assert_eq!(linked[0].active_step_name, Some("Approve"));
        assert_eq!(linked[0].branch, Some("release/v2"));
        assert!(linked[0].needs_you);
        assert!(linked[0].running);
    }

    #[test]
    fn deserializes_question_awaiting_user_and_need_kinds_with_defaults() {
        let mut raw = sample_view("t-q", "running");
        raw["needKinds"] = json!(["question"]);
        raw["steps"] = json!([
            {
                "id": "plan",
                "name": "Plan",
                "prefix": "01 Plan",
                "mode": "collab",
                "state": "needs_you",
                "question": "Which database should we target?",
                "rounds": 1
            }
        ]);
        raw["rounds"] = json!([
            {
                "id": "r-q-1",
                "stepId": "plan",
                "n": 1,
                "state": "working",
                "queuedAt": 1000,
                "sessionId": "sess-q-1",
                "asking": true,
                "awaitingUser": true,
                "question": "Which database should we target?",
                "pausedByCircuitBreaker": false
            },
            {
                "id": "r-legacy",
                "stepId": "plan",
                "n": 2,
                "state": "working",
                "queuedAt": 2000
            }
        ]);
        raw["needs"] = json!([
            {
                "kind": "asking",
                "stepId": "plan",
                "roundId": "r-q-1",
                "sessionId": "sess-q-1",
                "question": "Which database should we target?"
            },
            {
                "kind": "asking",
                "stepId": "plan",
                "roundId": "r-legacy",
                "sessionId": "sess-legacy"
            }
        ]);

        let view: TaskView = serde_json::from_value(raw).expect("question task view");
        assert_eq!(view.summary.need_kinds, vec!["question"]);
        assert_eq!(view.summary.steps[0].prefix.as_deref(), Some("01 Plan"));
        assert_eq!(view.summary.steps[0].mode, Some(StepMode::Collab));
        assert_eq!(
            view.summary.steps[0].question.as_deref(),
            Some("Which database should we target?")
        );
        assert!(view.summary.has_question_need());
        assert_eq!(
            view.summary.active_question(),
            Some("Which database should we target?")
        );

        assert!(view.rounds[0].asking);
        assert!(view.rounds[0].awaiting_user);
        assert_eq!(
            view.rounds[0].question.as_deref(),
            Some("Which database should we target?")
        );
        assert!(!view.rounds[1].asking);
        assert!(!view.rounds[1].awaiting_user);
        assert!(view.rounds[1].question.is_none());

        assert!(matches!(
            &view.needs[0],
            TaskNeed::Asking {
                question: Some(q),
                ..
            } if q == "Which database should we target?"
        ));
        assert!(matches!(
            &view.needs[1],
            TaskNeed::Asking { question: None, .. }
        ));

        let mut state = State::default();
        state.upsert_summary(view.summary.clone());
        assert!(state.task_has_question("t-q"));
        assert_eq!(
            state.task_question("t-q"),
            Some("Which database should we target?")
        );

        // Non-running or archived tasks do not surface active questions.
        let mut done_summary = view.summary;
        done_summary.status = TaskStatus::Done;
        state.upsert_summary(done_summary);
        assert!(!state.task_has_question("t-q"));
        assert!(state.task_question("t-q").is_none());
    }
}
