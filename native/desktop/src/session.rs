use crate::{Pane, layout::Panel, ui::Theme};
use gpui::{ListAlignment, ListState, px};

pub(crate) const FAKE_AGENT: &str = "FakeAgentMark";

/// Only display metadata and usage summaries cross the preview boundary.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostInfo {
    pub(crate) status: Option<crate::host::live::Status>,
    #[serde(default)]
    pub(crate) subagent_can_cancel: bool,
    #[serde(default)]
    pub(crate) full_access: bool,
    #[serde(default)]
    pub(crate) mode_look: Option<crate::host::live::ModeLook>,
    title: Option<String>,
    created_at: Option<i64>,
    pub(crate) updated_at: Option<i64>,
    pub(crate) thinking_tokens: Option<u64>,
    pub(crate) output_rate: Option<f64>,
    pub(crate) first_token_ms: Option<f64>,
    pub(crate) turn_started_at: Option<i64>,
    pub(crate) suggestion: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<String>,
    pub(crate) mode: Option<String>,
    pub(crate) collaboration: Option<crate::host::live::options::Collaboration>,
    context_percent: Option<u8>,
    pub(crate) context_used: Option<u64>,
    pub(crate) context_size: Option<u64>,
    pub(crate) context: Option<ContextReport>,
    pub(crate) usage: Option<SessionUsage>,
    pub(crate) plan: Option<UsagePlan>,
    pub(crate) task_plan: Option<TaskPlan>,
    #[serde(default)]
    pub(crate) cache_expiry: Option<PromptCacheExpiry>,
    #[serde(default)]
    pub(crate) cache_drop: Option<PromptCacheDrop>,
    #[serde(default)]
    pub(crate) interruption: Option<crate::recovery_live::Interruption>,
    #[serde(default)]
    pub(crate) swarm_supported: bool,
    #[serde(default)]
    pub(crate) swarm: Option<SwarmSnapshot>,
    #[serde(default)]
    pub(crate) background_digest: Option<String>,
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct PlanStepDetails {
    pub(crate) started_at: Option<i64>,
    pub(crate) duration_ms: Option<u64>,
    pub(crate) children: Vec<String>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TaskPlan {
    pub(crate) current: bool,
    pub(crate) updated_at: Option<i64>,
    pub(crate) stopped_at: Option<i64>,
    #[serde(default)]
    pub(crate) steps: Vec<PlanStepDetails>,
    body: String,
    #[serde(skip)]
    pub(crate) progress: Option<std::sync::Arc<crate::board::PlanProgress>>,
}

impl HostInfo {
    pub(crate) fn generation_details(&self, zh: bool) -> Option<String> {
        let mut parts = Vec::new();
        if let Some(n) = self.thinking_tokens.filter(|n| *n > 0) {
            parts.push(if zh {
                format!("思考约 {n} tokens")
            } else {
                format!("~{n} thinking tokens")
            });
        }
        if let Some(rate) = self.output_rate.filter(|v| v.is_finite() && *v > 0.) {
            parts.push(format!("{rate:.1} tok/s"));
        }
        if let Some(ms) = self.first_token_ms.filter(|v| v.is_finite() && *v >= 0.) {
            parts.push(if zh {
                format!("首个 token {ms:.0} ms")
            } else {
                format!("First token {ms:.0} ms")
            });
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }
}

impl HostInfo {
    pub(crate) fn effective_mode_look(&self) -> crate::host::live::ModeLook {
        if self.full_access {
            crate::host::live::ModeLook::Full
        } else {
            self.mode_look.unwrap_or(crate::host::live::ModeLook::Asks)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PromptCacheExpiry {
    pub(crate) used: u64,
    pub(crate) last_request_at: i64,
    pub(crate) expires_at: i64,
    pub(crate) estimate: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub(crate) enum SummaryCache {
    #[default]
    Unknown,
    None,
    #[serde(rename_all = "camelCase")]
    Known {
        last_request_at: i64,
        ttl: i64,
        expires_at: i64,
        estimate: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CacheDropReason {
    ModelChanged,
    Compacted,
    Expired,
}

fn deserialize_cache_drop_reason<'de, D>(
    deserializer: D,
) -> Result<Option<CacheDropReason>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = <Option<String> as serde::Deserialize>::deserialize(deserializer)?;
    Ok(match raw.as_deref() {
        Some("model_changed") => Some(CacheDropReason::ModelChanged),
        Some("compacted") => Some(CacheDropReason::Compacted),
        Some("expired") => Some(CacheDropReason::Expired),
        _ => None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PromptCacheDrop {
    pub(crate) at: i64,
    pub(crate) baseline_share: f64,
    pub(crate) current_share: f64,
    pub(crate) baseline_cache_read: u64,
    pub(crate) current_cache_read: u64,
    pub(crate) current_total_input: u64,
    pub(crate) missed_tokens: u64,
    #[serde(default, deserialize_with = "deserialize_cache_drop_reason")]
    pub(crate) reason: Option<CacheDropReason>,
    #[serde(default)]
    pub(crate) extra_cost_usd: Option<f64>,
}

impl PromptCacheDrop {
    pub(crate) fn is_valid(&self) -> bool {
        self.at > 0
            && self.baseline_share.is_finite()
            && (0.0..=1.0).contains(&self.baseline_share)
            && self.current_share.is_finite()
            && (0.0..=1.0).contains(&self.current_share)
            && self.baseline_cache_read > 0
            && self.current_total_input > 0
            && self.current_cache_read <= self.current_total_input
            && self.missed_tokens <= self.current_total_input
    }

    pub(crate) fn valid_extra_cost_usd(&self) -> Option<f64> {
        self.extra_cost_usd
            .filter(|cost| cost.is_finite() && (0.01..=1_000_000.0).contains(cost))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SwarmStatus {
    Active,
    #[default]
    Idle,
    Done,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SwarmSource {
    #[default]
    Disk,
    AcpFallback,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SwarmMemberRole {
    Coordinator,
    #[default]
    Worker,
    Verifier,
    Monitor,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SwarmMemberState {
    Working,
    #[default]
    Waiting,
    Stopped,
    Killed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SwarmWorkspaceMode {
    #[default]
    Inherit,
    Share,
    Branch,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SwarmPostKind {
    Brief,
    Done,
    Stall,
    #[default]
    Normal,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SwarmWorkstreamStatus {
    #[default]
    Pending,
    Active,
    Done,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SwarmMemberColor {
    Blue,
    #[default]
    Purple,
    Green,
    Cyan,
    Pink,
}

impl SwarmMemberColor {
    pub(crate) fn token(self) -> &'static str {
        match self {
            Self::Blue => "swarm-member-blue",
            Self::Purple => "swarm-member-purple",
            Self::Green => "swarm-member-green",
            Self::Cyan => "swarm-member-cyan",
            Self::Pink => "swarm-member-pink",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SwarmMember {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) role: SwarmMemberRole,
    #[serde(default)]
    pub(crate) state: SwarmMemberState,
    #[serde(default)]
    pub(crate) quota_paused: bool,
    pub(crate) model: Option<String>,
    #[serde(default)]
    pub(crate) workspace_mode: SwarmWorkspaceMode,
    #[serde(default)]
    pub(crate) last_post_seq: u64,
    pub(crate) summary: Option<String>,
    #[serde(default)]
    pub(crate) color: SwarmMemberColor,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SwarmPost {
    pub(crate) seq: u64,
    pub(crate) agent: String,
    #[serde(default)]
    pub(crate) text: String,
    pub(crate) at: Option<String>,
    #[serde(default)]
    pub(crate) kind: SwarmPostKind,
    #[serde(default)]
    pub(crate) channel: String,
    #[serde(default)]
    pub(crate) mentions: Vec<String>,
    #[serde(default)]
    pub(crate) refs: Vec<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SwarmWorkstream {
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) done_count: usize,
    #[serde(default)]
    pub(crate) total_count: usize,
    #[serde(default)]
    pub(crate) status: SwarmWorkstreamStatus,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SwarmOverview {
    pub(crate) goal: Option<String>,
    #[serde(default)]
    pub(crate) done_count: usize,
    #[serde(default)]
    pub(crate) total_count: usize,
    #[serde(default)]
    pub(crate) streams: Vec<SwarmWorkstream>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SwarmWorkerInfo {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) role: SwarmMemberRole,
    pub(crate) model: Option<String>,
    #[serde(default)]
    pub(crate) workspace_mode: SwarmWorkspaceMode,
    #[serde(default)]
    pub(crate) killed: bool,
    #[serde(default)]
    pub(crate) direct_promptable: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SwarmSnapshot {
    #[serde(default)]
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) status: SwarmStatus,
    #[serde(default)]
    pub(crate) source: SwarmSource,
    #[serde(default)]
    pub(crate) members: Vec<SwarmMember>,
    #[serde(default)]
    pub(crate) total_members: usize,
    #[serde(default)]
    pub(crate) posts: Vec<SwarmPost>,
    #[serde(default)]
    pub(crate) total_posts: usize,
    #[serde(default)]
    pub(crate) channels: Vec<String>,
    #[serde(default)]
    pub(crate) overview: SwarmOverview,
    pub(crate) worker: Option<SwarmWorkerInfo>,
}

impl SwarmSnapshot {
    pub(crate) fn all_workers_killed(&self) -> bool {
        let mut has_worker = false;
        for m in &self.members {
            if m.role != SwarmMemberRole::Coordinator {
                has_worker = true;
                if m.state != SwarmMemberState::Killed {
                    return false;
                }
            }
        }
        has_worker
    }

    pub(crate) fn active_count(&self) -> usize {
        let ended_by_kill = self.all_workers_killed();
        self.members
            .iter()
            .filter(|m| {
                m.state == SwarmMemberState::Working
                    && !(ended_by_kill && m.role == SwarmMemberRole::Coordinator)
            })
            .count()
    }

    pub(crate) fn live_member_count(&self) -> usize {
        self.members
            .iter()
            .filter(|m| m.state != SwarmMemberState::Killed)
            .count()
    }

    pub(crate) fn is_active(&self) -> bool {
        self.status == SwarmStatus::Active
            || self.active_count() > 0
            || self
                .worker
                .as_ref()
                .is_some_and(|w| !w.killed && self.members.is_empty())
    }
}

#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize)]
pub(crate) struct ContextReport {
    #[serde(default)]
    pub(crate) stale: bool,
    pub(crate) loading: bool,
    pub(crate) error: bool,
    pub(crate) categories: Vec<ContextCategory>,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize)]
pub(crate) struct ContextCategory {
    pub(crate) name: String,
    pub(crate) tokens: u64,
    pub(crate) share: Option<f64>,
    #[serde(default)]
    pub(crate) items: Vec<ContextItem>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
pub(crate) struct ContextItem {
    pub(crate) name: String,
    pub(crate) detail: Option<String>,
    pub(crate) tokens: String,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SessionUsage {
    pub(crate) tokens: Option<TokenTotals>,
    pub(crate) cost: Option<UsageCost>,
    pub(crate) last_request: Option<LastRequest>,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TokenTotals {
    pub(crate) total: u64,
    pub(crate) input: u64,
    pub(crate) output: u64,
    pub(crate) thought: Option<u64>,
    pub(crate) cache_read: Option<u64>,
    pub(crate) cache_write: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize)]
pub(crate) struct UsageCost {
    pub(crate) amount: f64,
    pub(crate) currency: String,
    pub(crate) estimated: bool,
    pub(crate) partial: bool,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LastRequest {
    pub(crate) at: i64,
    pub(crate) input: Option<u64>,
    pub(crate) output: Option<u64>,
    pub(crate) cache_read: Option<u64>,
    pub(crate) cache_write: Option<u64>,
    pub(crate) ms: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize)]
pub(crate) struct UsagePlan {
    pub(crate) label: Option<String>,
    pub(crate) limits: Vec<PlanLimit>,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlanLimit {
    pub(crate) window: String,
    pub(crate) label: String,
    pub(crate) used_percent: Option<f64>,
    pub(crate) resets_at: Option<i64>,
    pub(crate) state: String,
    pub(crate) amount: Option<LimitAmount>,
    pub(crate) models: Vec<String>,
    pub(crate) kind: Option<String>,
    pub(crate) count: Option<u64>,
    pub(crate) scope: Option<String>,
    pub(crate) provider: Option<String>,
    pub(crate) holding: bool,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize)]
pub(crate) struct LimitAmount {
    pub(crate) used: f64,
    pub(crate) total: f64,
    pub(crate) unit: String,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub(crate) struct FileChange {
    pub path: String,
    pub created: bool,
    pub additions: usize,
    pub deletions: usize,
    pub preview: String,
}

#[derive(Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct McpDisplay {
    pub kettu_tool: Option<String>,
    pub memory_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ImageDrawing {
    Drawing,
    Failed,
    Refused,
    Timeout,
    Connection,
    Quota,
}

#[derive(Debug, Default, PartialEq, Eq, serde::Deserialize)]
pub(crate) struct ToolInfo {
    pub kind: String,
    pub status: String,
    #[serde(rename = "mcpDisplay")]
    pub mcp_display: Option<Box<McpDisplay>>,
    #[serde(skip)]
    pub started_at: Option<u64>,
    #[serde(skip)]
    pub ended_at: Option<u64>,
    pub path: Option<String>,
    pub changes: Vec<FileChange>,
    #[serde(default)]
    pub images: Vec<crate::thread::images::Picture>,
    #[serde(default, rename = "generatedImages")]
    pub generated_images: bool,
    pub drawing: Option<ImageDrawing>,
    #[serde(default)]
    pub review: Option<crate::review_live::Review>,
}

impl ToolInfo {
    pub(crate) fn drawing_placeholder(&self) -> Option<ImageDrawing> {
        if self.kind != "other"
            || !self.images.is_empty()
            || self.review.is_some()
            || self.mcp_display.is_some()
        {
            return None;
        }
        match (self.status.as_str(), self.drawing?) {
            ("in_progress", ImageDrawing::Drawing) => Some(ImageDrawing::Drawing),
            ("failed", reason) if reason != ImageDrawing::Drawing => Some(reason),
            _ => None,
        }
    }

    pub fn display_kind(&self) -> &str {
        if self.kind == "execute" && self.mcp_display.is_some() {
            "other"
        } else {
            &self.kind
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Message {
    User(String),
    Assistant(String),
    Marker {
        text: String,
        round_break: bool,
    },
    Subagent {
        session_id: String,
    },
    Tool {
        title: String,
        body: String,
        info: Option<std::sync::Arc<ToolInfo>>,
        expanded: bool,
    },
    Permission {
        title: String,
        detail: String,
        approved: Option<bool>,
    },
    Deck,
}

/// Only the original sample sessions own these artifacts. User titles and
/// copies of the conversation history cannot establish ownership.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExampleArtifact {
    RetentionDeck,
    WeeklyReport,
    ExportMatrix,
    DaylightCases,
}

pub(crate) struct Session {
    pub title: String,
    pub(crate) live: crate::host::live::Slot,
    pub(crate) started_at: Option<time::OffsetDateTime>,
    pub(crate) host_info: HostInfo,
    pub(crate) side_chat: crate::sidechat::State,
    pub(crate) reading_context: bool,
    pub(crate) generated_title: Option<String>,
    pub project: String,
    pub(crate) worktree: Option<crate::composer::worktree::SessionWorktree>,
    pub agent: &'static str,
    pub pinned: bool,
    pub running: bool,
    pub unread: bool,
    pub waiting: bool,
    pub progress: Option<(usize, usize)>,
    pub(crate) header: crate::shell::header::SessionHeader,
    pub branch: bool,
    pub context_percent: Option<u8>,
    pub suggestion: Option<(&'static str, &'static str)>,
    pub messages: Vec<Message>,
    pub(crate) reply_cards: crate::thread::ReplyMemory,
    example_artifact: Option<ExampleArtifact>,
    pub list: ListState,
    pub draft: String,
    pub queue: crate::queue::Queue,
    pub inter_session_queue: crate::composer::inter_session_queue::InterSessionQueueState,
    pub stash: crate::composer::stash::Stash,
    pub panel: Panel,
    pub archived: bool,
    generation: u64,
    pub history_revision: u64,
    pub tail_revision: u64,
}

impl Session {
    pub(crate) fn new(
        project: String,
        title: impl Into<String>,
        agent: &'static str,
        messages: Vec<Message>,
    ) -> Self {
        // Short conversations start below the header. Tail following takes
        // over only when measured content is taller than the viewport.
        let list = ListState::new(messages.len(), ListAlignment::Top, px(540.));
        list.set_follow_mode(gpui::FollowMode::Tail);
        let waiting = messages.iter().any(Message::pending);
        Self {
            title: title.into(),
            live: Default::default(),
            started_at: (!messages.is_empty()).then(time::OffsetDateTime::now_utc),
            generated_title: None,
            host_info: HostInfo::default(),
            side_chat: crate::sidechat::State::default(),
            reading_context: false,
            project,
            worktree: None,
            agent,
            pinned: false,
            running: false,
            unread: false,
            waiting,
            progress: None,
            header: Default::default(),
            branch: false,
            context_percent: None,
            suggestion: None,
            list,
            messages,
            reply_cards: Default::default(),
            example_artifact: None,
            draft: String::new(),
            queue: Default::default(),
            inter_session_queue: Default::default(),
            stash: Default::default(),
            panel: Panel::default(),
            archived: false,
            generation: 0,
            history_revision: 0,
            tail_revision: 0,
        }
    }

    /// A saved conversation can have an empty or still unopened local replica.
    pub(crate) fn is_draft(&self) -> bool {
        self.messages.is_empty() && self.live.is_draft()
    }

    /// True while a new session is being created/opened or its agent process is still booting.
    pub(crate) fn is_starting(&self) -> bool {
        !self.archived
            && self.live.error.is_none()
            && (self.live.is_launching()
                || self.host_info.status == Some(crate::host::live::Status::Starting))
    }

    pub(crate) fn is_preparing_worktree(&self) -> bool {
        self.live.is_launching_worktree()
            || self
                .worktree
                .as_ref()
                .is_some_and(|w| matches!(w.state.as_str(), "creating" | "setup"))
    }

    /// Active working directory for Files, Git, and Terminal panes.
    /// Keeps `self.project` for sidebar grouping and new-session defaults.
    /// Non-ready or corrupted worktrees return `None` and never fall back to `self.project`.
    pub(crate) fn workspace_folder(&self) -> Option<&str> {
        if let Some(worktree) = &self.worktree {
            return worktree.ready_folder();
        }
        let project = self.project.trim();
        (!project.is_empty()).then_some(project)
    }

    pub(crate) fn subagent_read_only(&self) -> bool {
        self.live.source.origin.as_deref() == Some("subagent")
            && !self
                .host_info
                .swarm
                .as_ref()
                .and_then(|swarm| swarm.worker.as_ref())
                .is_some_and(|worker| worker.direct_promptable && !worker.killed && !self.archived)
    }

    pub(crate) fn has_swarm(&self) -> bool {
        self.host_info.swarm.is_some()
    }

    pub(crate) fn supports_swarm(&self) -> bool {
        self.host_info.swarm_supported
            || self.agent == "AntigravityMark"
            || self.live.agent_id.starts_with("antigravity")
    }

    fn with_example_artifact(mut self, artifact: ExampleArtifact) -> Self {
        self.example_artifact = Some(artifact);
        self
    }

    pub(crate) fn example_artifact(&self) -> Option<ExampleArtifact> {
        let artifact = self.example_artifact?;
        if self.archived
            || self.messages.is_empty()
            || (artifact == ExampleArtifact::RetentionDeck
                && !self.messages.contains(&Message::Deck))
        {
            return None;
        }
        Some(artifact)
    }

    pub(crate) fn begin_context_read(&mut self) {
        self.reading_context = true;
        self.host_info.context.get_or_insert_default().loading = true;
    }

    pub(crate) fn finish_context_read(&mut self, failed: bool) {
        if self.reading_context {
            self.reading_context = false;
            let report = self.host_info.context.get_or_insert_default();
            report.loading = false;
            report.error = failed;
        }
    }

    pub(crate) fn same_sidebar_info(&self, next: &HostInfo) -> bool {
        // A summary can update the displayed title between thread frames.
        let old = &self.host_info;
        (self.generated_title.is_some()
            || next
                .title
                .as_deref()
                .is_none_or(|title| title == self.title || title.trim().is_empty()))
            && old.status == next.status
            && old.created_at == next.created_at
            && old.updated_at == next.updated_at
            && old.model == next.model
            && old.plan == next.plan
            && old.cache_expiry == next.cache_expiry
            && old.interruption.is_some() == next.interruption.is_some()
    }

    pub(crate) fn apply_host_info(&mut self, mut info: HostInfo) {
        if self.reading_context && info.context.is_none() {
            info.context = self.host_info.context.take();
        }
        if let Some(title) = info
            .title
            .as_deref()
            .filter(|title| !title.trim().is_empty())
        {
            // A local rename wins, but clearing it restores the latest host title.
            if let Some(original) = self.generated_title.as_mut() {
                title.clone_into(original);
            } else {
                title.clone_into(&mut self.title);
            }
        }
        if !self.messages.is_empty()
            && let Some(created) = info.created_at
        {
            match time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(created) * 1_000_000) {
                Ok(start) => self.started_at = Some(start),
                Err(error) => eprintln!("Ignoring invalid host creation time: {error}"),
            }
        }
        // Streaming frames repeat the latest plan. Share the parsed steps between the header and board.
        if let Some(plan) = &mut info.task_plan {
            plan.progress = match self.host_info.task_plan.as_mut() {
                Some(old) if old.body == plan.body => old.progress.take(),
                _ => crate::board::PlanProgress::parse(&plan.body).map(std::sync::Arc::new),
            };
        }
        self.context_percent = info.context_percent;
        self.host_info = info;
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn set_fixture_plan(&mut self, body: &str) {
        self.host_info.task_plan = Some(TaskPlan {
            current: true,
            updated_at: None,
            stopped_at: None,
            steps: Vec::new(),
            body: body.into(),
            progress: crate::board::PlanProgress::parse(body).map(std::sync::Arc::new),
        });
    }

    pub(crate) fn blank(project: String, t: Theme) -> Self {
        Self::new(
            project,
            t.tr("New session", "新建会话"),
            "ClaudeMark",
            Vec::new(),
        )
    }

    pub(crate) fn invalidate_message_history(&mut self) {
        self.history_revision = self.history_revision.wrapping_add(1);
    }

    /// Call before rewriting or extending a suffix. Appends are tracked by length.
    pub(crate) fn invalidate_messages(&mut self, from: usize) {
        if from < self.messages.len().saturating_sub(1) {
            self.invalidate_message_history();
        } else if from < self.messages.len() {
            self.tail_revision = self.tail_revision.wrapping_add(1);
        }
    }

    /// A reveal from a following list must first release the tail anchor.
    pub(crate) fn reveal(&self, index: usize) {
        if index < self.messages.len() {
            self.list.pause_following_tail();
            if self.messages[index].pending() {
                // A review can be taller than a stacked pane's viewport.
                // Always reveal its heading and the operation being approved.
                self.list.scroll_to(gpui::ListOffset {
                    item_ix: index,
                    offset_in_item: px(0.),
                });
            } else {
                self.list.scroll_to_reveal_item(index);
            }
        }
    }

    pub(crate) fn append(&mut self, messages: impl IntoIterator<Item = Message>) {
        let before = self.messages.len();
        self.messages.extend(messages);
        self.waiting |= self.messages[before..].iter().any(Message::pending);
        self.list
            .splice(before..before, self.messages.len() - before);
    }

    pub(crate) fn start(&mut self, text: String) -> u64 {
        if self.messages.is_empty() {
            self.started_at = Some(time::OffsetDateTime::now_utc());
            self.title = text
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(64)
                .collect();
        }
        self.generation += 1;
        self.suggestion = None;
        self.context_percent = None;
        self.progress = None;
        self.running = true;
        self.append([Message::User(text)]);
        self.generation
    }

    pub(crate) fn stream(&mut self, generation: u64, text: &str, finished: bool) -> bool {
        if generation != self.generation || !self.running {
            return false;
        }
        if let Some(Message::Assistant(body)) = self.messages.last_mut() {
            body.push_str(text);
            let end = self.messages.len();
            self.invalidate_messages(end - 1);
            self.list.remeasure_items(end - 1..end);
        } else {
            self.append([Message::Assistant(text.to_owned())]);
        }
        self.running = !finished;
        true
    }

    pub(crate) fn answer(&mut self, index: usize, allow: bool) -> bool {
        let Some(Message::Permission {
            approved: choice @ None,
            ..
        }) = self.messages.get_mut(index)
        else {
            return false;
        };
        *choice = Some(allow);
        self.invalidate_messages(index);
        self.waiting = self.messages.iter().any(Message::pending);
        self.list.remeasure_items(index..index + 1);
        true
    }

    pub(crate) fn cancel(&mut self) {
        self.generation += 1;
        self.running = false;
        for message in &mut self.messages {
            if let Message::Permission {
                approved: choice @ None,
                ..
            } = message
            {
                *choice = Some(false);
            }
        }
        if self.waiting {
            self.invalidate_messages(0);
            self.list.remeasure();
        }
        self.waiting = false;
    }
}

impl Message {
    pub(crate) fn pending(&self) -> bool {
        matches!(self, Self::Permission { approved: None, .. })
    }
}

// A deterministic workbench for comparing the two clients without opening a user's projects.
pub(crate) fn examples(t: Theme) -> Vec<Session> {
    use Message::*;
    let claude = "ClaudeMark";
    let codex = "CodexMark";
    let habit = "habit-tracker";
    let notes = "notes-api";
    let tool = |title: &str, body: &str| Tool {
        title: title.into(),
        body: body.into(),
        info: None,
        expanded: false,
    };
    let ask = |title: &str, detail: &str| Permission {
        title: title.into(),
        detail: detail.into(),
        approved: None,
    };
    let mut sessions = vec![
        Session::new(habit.into(), t.tr("Streak calendar day count","连续打卡日历天数"), claude, vec![
            User(t.tr("Review the streak calendar across month boundaries.","检查跨月时连续打卡天数的计算方式。").into()),
            tool("Read  src/calendar.ts","export const dayKey = (d: Date) => d.toISOString().slice(0, 10)"),
            Assistant(t.tr("The calendar uses a **UTC date**. A late check-in can land on tomorrow's local day. Convert the timestamp before comparing calendar dates.","日历使用 **UTC 日期**，晚间打卡可能会算到次日。比较日历日期之前，应先把时间戳换算为当地时间。").into()),
            ask(t.tr("Allow this edit?","允许此次编辑？"),"src/calendar.ts"),
        ]),
        Session::new(habit.into(), t.tr("Audit timezone edge cases","检查时区边界情况"),codex,vec![
            User(t.tr("What should we test around daylight saving time?","夏令时切换前后需要测试哪些情况？").into()),
            Assistant(t.tr("### Calendar cases\n\n- Two events on the same local day count once.\n- A 23-hour day still counts.\n- A repeated hour never creates another day.\n\nUse the local date as the key.","### 日历边界\n\n- 同一当地日期的两次打卡只计一次。\n- 只有 23 小时的一天也要计入。\n- 重复的小时不会产生新的一天。\n\n以当地日期作为键。").into()),
        ]).with_example_artifact(ExampleArtifact::DaylightCases),
        Session::new(habit.into(),t.tr("Q4 retention review deck","第四季度留存率复盘演示文稿"),claude,vec![
            User(t.tr("Turn the Q4 habit report into a short review deck.","把第四季度的习惯报告整理成一份简短的复盘演示文稿。").into()),
            tool("Read  src/report.ts","const retention = checkIns / opportunities"),
            Deck,
            Assistant(t.tr("I drafted **Q4 Retention Deck** right beside the session. You can step through every slide, leave inline comments, export to **PowerPoint** or **PDF**, or publish a link on \x60kettu.page\x60.","我在会话旁边起草了**第四季度留存率演示文稿**。你可以逐页浏览幻灯片、添加行内评论，导出为 **PowerPoint** 或 **PDF**，也可以在 \x60kettu.page\x60 上发布链接。").into()),
        ]).with_example_artifact(ExampleArtifact::RetentionDeck),
        Session::new(habit.into(),t.tr("Weekly habit report","每周习惯报告"),claude,vec![
            User(t.tr("How was this week?","本周的打卡情况如何？").into()),
            Assistant(t.tr("## Weekly habit report\n\n**28 of 35** check-ins hit · +16% vs last week\n\n| Habit | Completion |\n| --- | ---: |\n| Read 20 pages | 100% |\n| Deep work | 100% |\n\nLongest streak: **24 days**.","## 每周习惯报告\n\n已完成 **28 / 35** 次打卡，较上周增长 16%。\n\n| 习惯 | 完成率 |\n| --- | ---: |\n| 阅读 20 页 | 100% |\n| 深度工作 | 100% |\n\n最长连续打卡 **24 天**。").into())]).with_example_artifact(ExampleArtifact::WeeklyReport),
        Session::new(notes.into(),t.tr("POST /notes validation & errors","POST /notes 校验和错误处理"),codex,vec![
            User(t.tr("Check the validation tests.","检查校验测试。").into()),
            tool("Read  tests/notes.test.ts","expect(response.status).toBe(400)"),
            ask(t.tr("Allow this command?","允许运行此命令？"),"pnpm test notes"),
        ]),
        Session::new(notes.into(),t.tr("Sliding-window rate limiter","滑动窗口限流器"),"OpenCodeMark",vec![
            User(t.tr("Show me the window filter.","展示窗口过滤逻辑。").into()),
            Assistant("~~~ts\nconst active = requests.filter(time => time > now - interval)\n~~~".into())]),
        Session::new(habit.into(),t.tr("CSV & JSON export for reports","将报告导出为 CSV 和 JSON"),codex,vec![
            User(t.tr("Which formats should we support?","应该支持哪些格式？").into()),
            Assistant(t.tr("Use **CSV** for a spreadsheet and **JSON** to preserve nested entries.","用 **CSV** 生成表格，用 **JSON** 保留嵌套条目。").into())]).with_example_artifact(ExampleArtifact::ExportMatrix),
    ];
    // The sample workbench already has two tools open behind the deck.
    for tab in [Pane::Files, Pane::Git, Pane::Deck] {
        sessions[2].panel.select(Some(tab));
    }
    sessions[2].branch = true;
    sessions[2].context_percent = Some(14);
    sessions[2].suggestion = Some((
        "Export this report as a 5-slide team deck",
        "将这份报告导出为 5 页团队演示文稿",
    ));
    sessions[1].suggestion = Some((
        "Write a DST boundary test suite in tests/calendar.test.ts",
        "在 tests/calendar.test.ts 中编写夏令时边界测试套件",
    ));
    sessions[6].suggestion = Some((
        "Add unit tests for nested JSON and UTF-8 CSV headers",
        "为嵌套 JSON 与 UTF-8 CSV 表头补充单元测试",
    ));
    sessions[5].unread = true;
    sessions[6].pinned = true;
    sessions[6].progress = Some((5, 6));
    sessions
}

pub(crate) fn large_history(t: Theme) -> Session {
    let messages = (1_usize..=5000)
        .map(|i| {
            if i % 2 == 1 {
                Message::User(format!("{} {}", t.tr("Report", "报告"), i.div_ceil(2)))
            } else {
                Message::Assistant(format!(
                    "**{} {}**\n\n{}",
                    t.tr("Week", "周"),
                    i / 2,
                    t.tr(
                        "28 of 35 check-ins hit. Longest streak: 24 days.",
                        "已完成 28 / 35 次打卡。最长连续打卡 24 天。"
                    )
                ))
            }
        })
        .collect();
    Session::new(
        "habit-tracker".into(),
        t.tr("Weekly habit reports", "每周习惯报告"),
        "ClaudeMark",
        messages,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn generation_details_use_only_reported_measurements() {
        let info: HostInfo = serde_json::from_value(serde_json::json!({
            "thinkingTokens": 32, "outputRate": 24.5, "firstTokenMs": 155
        }))
        .unwrap();
        assert_eq!(
            info.generation_details(false).as_deref(),
            Some("~32 thinking tokens · 24.5 tok/s · First token 155 ms")
        );
        assert!(info.generation_details(true).unwrap().contains("思考约 32"));
        assert_eq!(HostInfo::default().generation_details(true), None);
    }

    fn empty() -> Session {
        Session::new("example".into(), "", "ClaudeMark", vec![])
    }

    #[test]
    fn cancel_invalidates_in_flight_chunks() {
        let mut s = empty();
        let first = s.start("first".into());
        assert!(s.stream(first, "partial", false));
        s.cancel();
        let second = s.start("second".into());
        assert!(!s.stream(first, "late", true));
        assert!(s.running);
        assert!(s.stream(second, "世界", true));
        assert!(!s.stream(second, "duplicate", true));
        assert_eq!(s.messages.last(), Some(&Message::Assistant("世界".into())));
        assert_eq!(s.list.item_count(), 4);
    }

    #[test]
    fn jumping_to_a_pending_card_anchors_the_requested_operation() {
        let mut s = empty();
        s.append((0..3).map(|n| Message::Permission {
            title: format!("request {n}"),
            detail: "line\n".repeat(120),
            approved: None,
        }));
        s.reveal(1);
        assert_eq!(s.list.logical_scroll_top().item_ix, 1);
        assert_eq!(s.list.logical_scroll_top().offset_in_item, px(0.));
        assert!(!s.list.is_following_tail());
    }

    #[test]
    fn host_refresh_preserves_local_title_and_conversation_start() {
        let mut session = empty();
        session.start("first message".into());
        let info: HostInfo = serde_json::from_value(serde_json::json!({
            "title":"Host title", "createdAt": 2_300, "updatedAt": 3000, "contextPercent":34,
            "model":"Fake Balanced", "mode":"Ask", "effort":"Medium",
            "turnStartedAt": 2700, "suggestion":"Run tests", "contextUsed":344, "contextSize":1000
        }))
        .unwrap();
        session.apply_host_info(info);
        assert_eq!(session.title, "Host title");
        assert_eq!(
            session.started_at.unwrap().unix_timestamp_nanos(),
            2_300_000_000
        );
        assert_eq!(session.context_percent, Some(34));
        assert_eq!(session.host_info.updated_at, Some(3000));
        assert_eq!(session.host_info.turn_started_at, Some(2700));
        assert_eq!(session.host_info.context_used, Some(344));
        assert_eq!(session.host_info.context_size, Some(1000));
        assert_eq!(session.host_info.suggestion.as_deref(), Some("Run tests"));
        session.generated_title = Some(session.title.clone());
        session.title = "My label".into();
        session.apply_host_info(HostInfo {
            title: Some("Updated host title".into()),
            ..Default::default()
        });
        assert_eq!(session.title, "My label");
        assert_eq!(
            session.generated_title.as_deref(),
            Some("Updated host title")
        );
        assert_eq!(session.context_percent, None);
        assert_eq!(
            session.started_at.unwrap().unix_timestamp_nanos(),
            2_300_000_000
        );
    }

    #[test]
    fn a_context_read_retains_the_last_report_until_a_new_one_arrives() {
        let mut s = empty();
        s.host_info.context = Some(ContextReport {
            categories: vec![ContextCategory {
                name: "Tools".into(),
                tokens: 76,
                share: None,
                items: Vec::new(),
            }],
            ..Default::default()
        });
        s.begin_context_read();
        s.apply_host_info(HostInfo::default());
        assert!(s.host_info.context.as_ref().unwrap().loading);
        s.finish_context_read(true);
        let report = s.host_info.context.as_ref().unwrap();
        assert!(report.error && !report.loading);
        assert_eq!(report.categories[0].tokens, 76);
        s.begin_context_read();
        s.apply_host_info(HostInfo {
            context: Some(ContextReport::default()),
            ..Default::default()
        });
        s.finish_context_read(false);
        assert!(!s.reading_context);
        assert_eq!(s.host_info.context, Some(ContextReport::default()));
    }

    #[test]
    fn usage_snapshots_distinguish_missing_totals_from_zero_and_clear_stale_limits() {
        let mut session = empty();
        let info = serde_json::from_value(serde_json::json!({
            "context":{"loading":false,"error":true,"categories":[
                {"name":"Messages","tokens":76},
                {"name":"Memory files","tokens":900,"items":[
                    {"name":"Project","detail":"CLAUDE.md","tokens":"900"}
                ]}
            ]},
            "usage":{
                "tokens":{"total":76,"input":36,"output":0,"cacheRead":40},
                "cost":{"amount":0.001,"currency":"USD","estimated":true,"partial":true},
                "lastRequest":{"at":1204,"input":0,"cacheRead":40,"output":null}
            },
            "plan":{"label":"Example", "limits":[{
                "window":"five_hour","label":"5h","state":"ok","models":[],
                "usedPercent":21.5,"resetsAt":5000,"kind":"five_hour","count":null,
                "amount":{"used":43,"total":200,"unit":"requests"},"holding":true
            }]}
        }))
        .unwrap();
        session.apply_host_info(info);
        let usage = session.host_info.usage.as_ref().unwrap();
        let tokens = usage.tokens.as_ref().unwrap();
        assert_eq!(
            (tokens.input, tokens.output, tokens.cache_read),
            (36, 0, Some(40))
        );
        assert_eq!(tokens.cache_write, None);
        assert!(usage.cost.as_ref().unwrap().partial);
        let last = usage.last_request.as_ref().unwrap();
        assert_eq!(
            (last.input, last.output, last.cache_read),
            (Some(0), None, Some(40))
        );
        let limit = &session.host_info.plan.as_ref().unwrap().limits[0];
        assert_eq!(
            (limit.used_percent, limit.resets_at),
            (Some(21.5), Some(5000))
        );
        assert_eq!(limit.amount.as_ref().unwrap().total, 200.);
        let context = session.host_info.context.as_ref().unwrap();
        assert!(context.error);
        assert_eq!(context.categories[0].tokens, 76);
        assert!(context.categories[0].items.is_empty());
        let item = &context.categories[1].items[0];
        assert_eq!(item.name, "Project");
        assert_eq!(item.detail.as_deref(), Some("CLAUDE.md"));
        assert_eq!(item.tokens, "900");

        session.apply_host_info(serde_json::from_str("{}").unwrap());
        assert!(session.host_info.usage.is_none());
        assert!(session.host_info.plan.is_none());
        assert!(session.host_info.context.is_none());
        assert!(session.host_info.swarm.is_none());
        assert!(!session.host_info.swarm_supported);
    }

    #[test]
    fn host_info_deserializes_optional_swarm_snapshot_and_clears_when_absent() {
        let mut session = empty();
        let info: HostInfo = serde_json::from_value(serde_json::json!({
            "title": "Coordinator",
            "swarmSupported": true,
            "swarm": {
                "title": "Refactor auth",
                "status": "active",
                "source": "disk",
                "totalMembers": 2,
                "totalPosts": 1,
                "channels": ["general"],
                "members": [
                    {
                        "name": "coordinator",
                        "role": "coordinator",
                        "state": "waiting",
                        "model": "gemini-4-neon",
                        "workspaceMode": "inherit",
                        "channels": ["general"],
                        "lastReadSeq": 1,
                        "lastPostSeq": 1,
                        "color": "blue"
                    },
                    {
                        "name": "auditor",
                        "role": "verifier",
                        "state": "working",
                        "quotaPaused": false,
                        "model": "claude-sonnet",
                        "workspaceMode": "share",
                        "channels": ["general"],
                        "lastReadSeq": 1,
                        "lastPostSeq": 0,
                        "summary": "Audit token bounds",
                        "color": "purple"
                    }
                ],
                "posts": [
                    {
                        "seq": 1,
                        "agent": "coordinator",
                        "text": "@auditor check token bounds",
                        "at": "10:15",
                        "kind": "brief",
                        "channel": "general",
                        "mentions": ["auditor"],
                        "refs": []
                    }
                ],
                "overview": {
                    "goal": "Ship safe auth",
                    "doneCount": 0,
                    "totalCount": 1,
                    "streams": [
                        {
                            "id": "auditor",
                            "title": "Audit token bounds",
                            "members": ["auditor"],
                            "doneCount": 0,
                            "totalCount": 1,
                            "status": "active"
                        }
                    ]
                }
            }
        }))
        .unwrap();
        session.apply_host_info(info);
        assert!(session.has_swarm());
        assert!(session.supports_swarm());
        let swarm = session.host_info.swarm.as_ref().unwrap();
        assert_eq!(swarm.title, "Refactor auth");
        assert_eq!(swarm.active_count(), 1);
        assert_eq!(swarm.live_member_count(), 2);
        assert!(swarm.is_active());
        assert_eq!(swarm.members[1].color.token(), "swarm-member-purple");
        assert_eq!(swarm.posts[0].kind, SwarmPostKind::Brief);
        assert_eq!(
            swarm.overview.streams[0].status,
            SwarmWorkstreamStatus::Active
        );

        session.apply_host_info(serde_json::from_str("{}").unwrap());
        assert!(!session.has_swarm());
        assert!(!session.host_info.swarm_supported);
    }

    #[test]
    fn permission_answers_are_independent_and_final() {
        let mut s = empty();
        let request = Message::Permission {
            title: "edit".into(),
            detail: "example.rs".into(),
            approved: None,
        };
        s.append([request.clone(), request]);
        assert!(s.waiting);
        assert!(s.answer(1, false));
        assert!(s.waiting);
        assert!(!s.answer(1, true));
        assert!(s.answer(0, true));
        assert!(!s.waiting);
        assert!(!s.answer(2, true));
    }

    #[test]
    fn workspace_folder_uses_ready_worktree_cwd_or_path_and_never_falls_back_when_unready() {
        let mut session = Session::new("/repo/main".into(), "Work", "CodexMark", Vec::new());
        assert_eq!(session.workspace_folder(), Some("/repo/main"));

        let empty_project = Session::new("   ".into(), "Scratch", "CodexMark", Vec::new());
        assert_eq!(empty_project.workspace_folder(), None);

        // Ready single-repo worktree resolves to its own path, distinct from Session.project.
        session.worktree = Some(crate::composer::worktree::SessionWorktree {
            branch: "kettu/feat".into(),
            path: "/wt/feat".into(),
            cwd: None,
            base: "main".into(),
            state: "ready".into(),
        });
        assert_eq!(session.workspace_folder(), Some("/wt/feat"));

        // Ready task-folder worktree prefers `cwd` over container `path` and `project`.
        session.worktree = Some(crate::composer::worktree::SessionWorktree {
            branch: "kettu/task".into(),
            path: "/wt/task-root".into(),
            cwd: Some("/wt/task-root/packages/app".into()),
            base: "main".into(),
            state: "ready".into(),
        });
        assert_eq!(session.project, "/repo/main");
        assert_eq!(
            session.workspace_folder(),
            Some("/wt/task-root/packages/app")
        );

        // `cwd` equal to `path` (with trailing slash) and Win32 mixed-separator/case-folded
        // paths (drive and UNC) are allowed lexically without disk I/O.
        for (path, cwd) in [
            ("/wt/task-root", "/wt/task-root/"),
            (r"C:\wt\Task", "c:/wt/task/packages/app"),
            (r"C:\wt\Task", "c:/wt/task/"),
            (r"\\SERVER\Share\wt", "//server/share/WT/app"),
        ] {
            session.worktree = Some(crate::composer::worktree::SessionWorktree {
                branch: "kettu/task".into(),
                path: path.into(),
                cwd: Some(cwd.into()),
                base: "main".into(),
                state: "ready".into(),
            });
            assert_eq!(session.workspace_folder(), Some(cwd));
        }

        // Non-ready states never silently fall back to `/repo/main`.
        for state in [
            "creating",
            "setup",
            "setup-failed",
            "missing",
            "removed",
            "gone",
            "unknown",
        ] {
            session.worktree = Some(crate::composer::worktree::SessionWorktree {
                branch: "kettu/pending".into(),
                path: "/wt/pending".into(),
                cwd: Some("/wt/pending/app".into()),
                base: "main".into(),
                state: state.into(),
            });
            assert_eq!(
                session.workspace_folder(),
                None,
                "state `{state}` must not fall back to main project"
            );
        }

        // Corrupted, escaped, prefix-colliding, traversal, or bare-root worktree metadata
        // returns None even when state says ready and never falls back to `self.project`.
        for (branch, path, cwd) in [
            ("", "/wt/corrupt", None),
            ("kettu/corrupt", "", None),
            ("kettu/corrupt", "relative/wt", None),
            ("kettu/corrupt", "/wt/corrupt", Some("   ")),
            ("kettu/escape", "/wt/task-root", Some("/repo/main")),
            (
                "kettu/prefix",
                "/wt/task-root",
                Some("/wt/task-root-sibling/app"),
            ),
            (
                "kettu/traverse",
                "/wt/task-root",
                Some("/wt/task-root/../repo/main"),
            ),
            ("kettu/relative", "/wt/task-root", Some("packages/app")),
            ("kettu/bare-root", "/", Some("/repo/main")),
            (
                "kettu/win-prefix",
                r"C:\wt\Task",
                Some(r"C:\wt\Task-sibling\app"),
            ),
            ("kettu/win-drive", r"C:\wt\Task", Some(r"D:\wt\Task\app")),
            ("kettu/win-root", r"C:\", Some(r"C:\repo\main")),
            (
                "kettu/unc-share",
                r"\\SERVER\Share\wt",
                Some(r"\\server\other\wt\app"),
            ),
        ] {
            session.worktree = Some(crate::composer::worktree::SessionWorktree {
                branch: branch.into(),
                path: path.into(),
                cwd: cwd.map(str::to_owned),
                base: "main".into(),
                state: "ready".into(),
            });
            assert_eq!(session.workspace_folder(), None);
        }
    }

    #[test]
    fn host_info_deserializes_cache_drop_and_ignores_unknown_reason() {
        let info: HostInfo = serde_json::from_value(serde_json::json!({
            "cacheDrop": {
                "at": 1_700_000_000_123_i64,
                "baselineShare": 0.9,
                "currentShare": 0.2,
                "baselineCacheRead": 45_000,
                "currentCacheRead": 10_000,
                "currentTotalInput": 50_000,
                "missedTokens": 40_000,
                "reason": "model_changed",
                "extraCostUsd": 0.12
            }
        }))
        .unwrap();
        let drop = info.cache_drop.unwrap();
        assert!(drop.is_valid());
        assert_eq!(drop.reason, Some(CacheDropReason::ModelChanged));
        assert_eq!(drop.valid_extra_cost_usd(), Some(0.12));

        let unknown: HostInfo = serde_json::from_value(serde_json::json!({
            "cacheDrop": {
                "at": 1_700_000_000_999_i64,
                "baselineShare": 0.85,
                "currentShare": 0.3,
                "baselineCacheRead": 30_000,
                "currentCacheRead": 9_000,
                "currentTotalInput": 30_000,
                "missedTokens": 21_000,
                "reason": "future_unrecognized_reason",
                "extraCostUsd": 0.002
            }
        }))
        .unwrap();
        let drop = unknown.cache_drop.unwrap();
        assert!(drop.is_valid());
        assert_eq!(drop.reason, None);
        assert_eq!(drop.valid_extra_cost_usd(), None);

        let cleared: HostInfo = serde_json::from_value(serde_json::json!({})).unwrap();
        assert_eq!(cleared.cache_drop, None);
    }
}
