//! Live review cards state, host service responses, and interaction handlers
//! for GPUI `--live` mode (`review` service).
use std::collections::{HashMap, HashSet};

use gpui::{AppContext as _, Context, Entity, Subscription, Window};
use gpui_component::input::{InputEvent, InputState};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::Workbench;

mod genui;
mod genui_chart;
mod genui_table;
mod html;
mod html_window;
mod media;
mod view;
pub(crate) use genui::GenUiCard;
use genui::{
    GenUiDraft, GenUiValue, collect_preview_state_map, collect_state_map, is_scope_active,
    is_submit_action_disabled,
};
pub(crate) use view::{RenderOpts, error_text, preview_excerpt, render_card};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReviewKind {
    Genui,
    Decision,
    SettingsChange,
    Memory,
    RoutineChange,
    BotChange,
    ProjectMcp,
    McpChange,
    ExtensionChange,
    Artifact,
    ControlAsk,
    SurfaceAccess,
    DeviceAccess,
    ComputerApp,
    ComputerSetup,
    BrowserOrigin,
    FileAccess,
    ProblemReport,
    ProjectHooks,
    BotTargetAccess,
    BotSshAccess,
    SshAccess,
    SshExec,
    SshAlert,
    MarketPublish,
    BotChannelReply,
    BotDelivery,
    BotWorkRequest,
    Git,
    Takeover,
    TaskDelivery,
    BotHandoff,
    BotHandoffResult,
    BotDispatch,
    BotReceipt,
    BotNotice,
    BotEvent,
    RemoteDelegation,
    PluginDenial,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReviewStatus {
    Pending,
    Applied,
    Undone,
    Declined,
    Expired,
    Ended,
    Failed,
    Info,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReviewRisk {
    Info,
    Caution,
    High,
    #[serde(other)]
    Unknown,
}

fn default_risk() -> ReviewRisk {
    ReviewRisk::Info
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReviewDecision {
    Pick,
    Revise,
    None,
    Change,
    Keep,
    Remember,
    Skip,
    Confirm,
    Decline,
    Stop,
    Use,
    All,
    Undo,
    Open,
    Save,
    Submit,
    Dismiss,
}

impl ReviewDecision {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Pick => "pick",
            Self::Revise => "revise",
            Self::None => "none",
            Self::Change => "change",
            Self::Keep => "keep",
            Self::Remember => "remember",
            Self::Skip => "skip",
            Self::Confirm => "confirm",
            Self::Decline => "decline",
            Self::Stop => "stop",
            Self::Use => "use",
            Self::All => "all",
            Self::Undo => "undo",
            Self::Open => "open",
            Self::Save => "save",
            Self::Submit => "submit",
            Self::Dismiss => "dismiss",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReviewActionStyle {
    Primary,
    Secondary,
    Danger,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReviewUnsupported {
    UnsupportedKind,
    IncompleteScope,
    LegacyClosed,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct ReviewAction {
    pub id: ReviewDecision,
    pub style: ReviewActionStyle,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct ReviewRow {
    pub label: String,
    pub value: String,
    pub oid: Option<String>,
    #[serde(default)]
    pub before: Option<String>,
    #[serde(default)]
    pub warning: Option<String>,
    #[serde(default)]
    pub mono: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReviewOption {
    pub id: String,
    pub letter: String,
    pub label: String,
    pub summary: String,
    #[serde(default)]
    pub then: String,
    #[serde(default)]
    pub recommended: bool,
    #[serde(default)]
    pub current: bool,
    #[serde(default)]
    pub preview_note: String,
    #[serde(default)]
    pub preview_kind: Option<String>,
    #[serde(default)]
    pub preview_dims: Option<String>,
    #[serde(default)]
    pub can_open_artifact: bool,
    #[serde(default)]
    pub can_load_media: bool,
    #[serde(default)]
    pub can_open_html: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DecisionVersion {
    pub version: u32,
    pub title: String,
    pub status: ReviewStatus,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub options: Vec<ReviewOption>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SshAccessConfig {
    pub requested_level: String,
    pub default_duration: u16,
    #[serde(default)]
    pub allow_read_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SshExecConfig {
    pub phase: String,
    #[serde(default)]
    pub can_canary: bool,
    #[serde(default)]
    pub default_canary: bool,
    #[serde(default)]
    pub canary_alias: String,
    #[serde(default)]
    pub target_aliases: Vec<String>,
    #[serde(default)]
    pub canary_failed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BotTargetProject {
    pub index: usize,
    pub name: String,
    #[serde(default)]
    pub existing: bool,
    #[serde(default)]
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BotTargetConfig {
    #[serde(default)]
    pub handoff: bool,
    #[serde(default)]
    pub register_only: bool,
    #[serde(default)]
    pub unregister_only: bool,
    #[serde(default)]
    pub requested_level: String,
    #[serde(default)]
    pub can_lower_to_read: bool,
    #[serde(default)]
    pub can_all_projects: bool,
    #[serde(default)]
    pub has_requested_project: bool,
    #[serde(default)]
    pub can_promote_project: bool,
    #[serde(default)]
    pub is_folder_migration: bool,
    #[serde(default)]
    pub migration_raises_level: bool,
    #[serde(default)]
    pub migration_target_level: Option<String>,
    #[serde(default)]
    pub existing_folder_level: Option<String>,
    #[serde(default)]
    pub projects: Vec<BotTargetProject>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BotDeliveryCheck {
    pub name: String,
    pub ok: bool,
    #[serde(default)]
    pub count: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BotDeliveryStep {
    pub kind: String,
    pub state: String,
    #[serde(default)]
    pub pr: Option<u64>,
    #[serde(default)]
    pub passed: Option<u64>,
    #[serde(default)]
    pub total: Option<u64>,
    #[serde(default)]
    pub into: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BotDeliveryConfig {
    #[serde(default)]
    pub base: Option<String>,
    #[serde(default)]
    pub waits: bool,
    #[serde(default)]
    pub can_hold: bool,
    #[serde(default)]
    pub held: bool,
    #[serde(default)]
    pub diff_summary: Option<String>,
    #[serde(default)]
    pub checks: Vec<BotDeliveryCheck>,
    #[serde(default)]
    pub checks_ms: Option<u64>,
    #[serde(default)]
    pub steps: Vec<BotDeliveryStep>,
    #[serde(default)]
    pub rule: Option<String>,
    #[serde(default)]
    pub no_rule: bool,
    #[serde(default)]
    pub stuck_step: Option<String>,
    #[serde(default)]
    pub stuck_failed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BotHandoffResultFile {
    pub index: usize,
    pub name: String,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub is_image: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BotHandoffResultConfig {
    pub bot_name: String,
    pub title: String,
    #[serde(default)]
    pub failed: bool,
    #[serde(default)]
    pub result: Option<String>,
    #[serde(default)]
    pub result_truncated: bool,
    #[serde(default)]
    pub took_ms: u64,
    #[serde(default)]
    pub files: Vec<BotHandoffResultFile>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BotLink {
    pub key: String,
    pub label: String,
    #[serde(default)]
    pub meta: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    pub kind: String,
    #[serde(default)]
    pub clickable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BotChannelReplyConfig {
    #[serde(default)]
    pub editable: bool,
    #[serde(default)]
    pub initial_text: String,
    #[serde(default)]
    pub max_chars: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkOption {
    pub id: String,
    pub label: String,
    pub kind: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub preferred: bool,
    #[serde(default)]
    pub note: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkQuestionOption {
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkQuestion {
    pub header: String,
    pub question: String,
    #[serde(default)]
    pub multi_select: bool,
    #[serde(default)]
    pub options: Vec<WorkQuestionOption>,
    #[serde(default)]
    pub allows_text: bool,
    #[serde(default)]
    pub secret: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkFormChoice {
    pub value: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkFormField {
    pub key: String,
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub required: bool,
    pub field_type: String,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub choices: Vec<WorkFormChoice>,
    #[serde(default)]
    pub default_text: Option<String>,
    #[serde(default)]
    pub default_bool: Option<bool>,
    #[serde(default)]
    pub default_choices: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkElicitation {
    pub kind: String,
    pub server: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub fields: Vec<WorkFormField>,
    #[serde(default)]
    pub origin: Option<String>,
    #[serde(default)]
    pub can_open: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FileAccessConfig {
    #[serde(default)]
    pub can_open_settings: bool,
    #[serde(default)]
    pub can_reopen: bool,
    #[serde(default)]
    pub is_mac_os: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MarketPublishConfig {
    pub action: String,
    #[serde(default)]
    pub can_choose_visibility: bool,
    pub default_visibility: String,
    #[serde(default)]
    pub initial_notes: Option<String>,
    #[serde(default)]
    pub suggested_handle: Option<String>,
    #[serde(default)]
    pub max_notes_chars: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ProjectMcpMode {
    Mcp,
    Settings,
    Instructions,
    FolderTrust,
    Notice,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ProjectMcpItemKind {
    Server,
    Hook,
    Plugin,
    Command,
    Env,
    Provider,
    #[serde(other)]
    Setting,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ProjectMcpAnswer {
    Use,
    All,
    Skip,
    Timeout,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectMcpItem {
    pub kind: ProjectMcpItemKind,
    pub name: String,
    #[serde(default)]
    pub target: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectMcpConfig {
    pub mode: ProjectMcpMode,
    #[serde(default)]
    pub decision: Option<ProjectMcpAnswer>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub items: Vec<ProjectMcpItem>,
    #[serde(default)]
    pub self_run: Vec<String>,
    #[serde(default)]
    pub device_name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Review {
    pub kind: ReviewKind,
    pub status: ReviewStatus,
    pub digest: String,
    #[serde(default = "default_risk")]
    pub risk: ReviewRisk,
    #[serde(default)]
    pub op: Option<String>,
    pub git_commit_count: Option<usize>,
    #[serde(default)]
    pub version: Option<u32>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub rows: Vec<ReviewRow>,
    #[serde(default)]
    pub options: Vec<ReviewOption>,
    #[serde(default)]
    pub decision_versions: Vec<DecisionVersion>,
    #[serde(default)]
    pub preview: Option<String>,
    #[serde(default)]
    pub warning: Option<String>,
    #[serde(default)]
    pub actions: Vec<ReviewAction>,
    #[serde(default)]
    pub unsupported: Option<ReviewUnsupported>,
    #[serde(default)]
    pub genui: Option<GenUiCard>,
    #[serde(default)]
    pub ssh_access: Option<SshAccessConfig>,
    #[serde(default)]
    pub ssh_exec: Option<SshExecConfig>,
    #[serde(default)]
    pub bot_target: Option<BotTargetConfig>,
    #[serde(default)]
    pub bot_channel_reply: Option<BotChannelReplyConfig>,
    #[serde(default)]
    pub bot_delivery: Option<BotDeliveryConfig>,
    #[serde(default)]
    pub bot_handoff_result: Option<BotHandoffResultConfig>,
    #[serde(default)]
    pub bot_links: Vec<BotLink>,
    #[serde(default)]
    pub work_options: Vec<WorkOption>,
    #[serde(default)]
    pub work_questions: Vec<WorkQuestion>,
    #[serde(default)]
    pub work_elicitation: Option<WorkElicitation>,
    #[serde(default)]
    pub file_access: Option<FileAccessConfig>,
    #[serde(default)]
    pub market_publish: Option<MarketPublishConfig>,
    #[serde(default)]
    pub project_mcp: Option<ProjectMcpConfig>,
    pub artifact: Option<Box<ArtifactConfig>>,
    pub memory: Option<Box<MemoryConfig>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct ArtifactConfig {
    pub key: String,
    pub version: Option<u64>,
    pub writes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct MemoryConfig {
    pub layer: String,
    pub title: String,
    pub step: bool,
}

impl Review {
    pub(crate) fn is_memory_step(&self) -> bool {
        self.kind == ReviewKind::Memory
            && matches!(self.status, ReviewStatus::Applied | ReviewStatus::Undone)
            && self.memory.as_ref().is_some_and(|m| m.step)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct InFlight {
    row_id: usize,
    anchor: String,
    digest: String,
    decision: ReviewDecision,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CardError {
    pub digest: String,
    pub code: String,
    pub decision: ReviewDecision,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AwaitingSync {
    pub digest: String,
    pub decision: ReviewDecision,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SelectedOption {
    digest: String,
    option_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NoteMode {
    Optional,
    Revise,
}

pub(super) struct NoteDraft {
    pub digest: String,
    pub mode: NoteMode,
    pub input: Entity<InputState>,
    pub missing_note: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct ReviewDecisionRequest {
    pub session_ix: usize,
    pub msg_ix: usize,
    pub anchor: String,
    pub digest: String,
    pub decision: ReviewDecision,
    pub option_id: Option<String>,
    pub note: Option<String>,
    pub action_id: Option<String>,
    pub state: Option<serde_json::Map<String, Value>>,
}

pub(crate) struct GenUiTextEdit {
    pub session_ix: usize,
    pub anchor: String,
    pub digest: String,
    pub key: String,
    pub initial: String,
    pub placeholder: String,
}

#[derive(Clone, Debug)]
pub(crate) struct CardTarget {
    pub session_ix: usize,
    pub anchor: String,
    pub digest: String,
}

impl CardTarget {
    fn is_valid(&self, active: usize) -> bool {
        self.session_ix == active && is_valid_hex64(&self.anchor) && is_valid_hex64(&self.digest)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct WorkFormChoiceEdit {
    pub key: String,
    pub value: String,
    pub multi: bool,
    pub defaults: Vec<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct WorkFormTextEdit {
    pub key: String,
    pub initial: Option<String>,
    pub placeholder: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PreviewInFlight {
    row_id: usize,
    anchor: String,
    digest: String,
    fallback_retry: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct GenUiPreviewOverlay {
    digest: String,
    genui: GenUiCard,
}

#[derive(Debug, PartialEq, Eq)]
enum PreviewOutcome {
    Handled,
    RetryBase { anchor: String, digest: String },
}

#[derive(Default)]
pub(super) struct GenUiTableUiState {
    pub active_filter: Option<usize>,
    pub sort_key: Option<String>,
    pub sort_desc: bool,
    pub sort_initialized: bool,
    pub search_input: Option<Entity<InputState>>,
    pub _search_sub: Option<Subscription>,
}

#[derive(Default)]
pub(super) struct WorkQuestionDraft {
    pub choices: Vec<usize>,
    pub text: Option<Entity<InputState>>,
}

#[derive(Default)]
pub(super) struct CardControls {
    pub digest: String,
    pub ssh_duration: Option<u16>,
    pub ssh_canary: Option<bool>,
    pub ssh_canary_alias: Option<String>,
    pub bot_level: Option<String>,
    pub bot_all_projects: Option<bool>,
    pub bot_project_indices: Option<Vec<usize>>,
    pub market_visibility: Option<String>,
    pub decision_view_version: Option<u32>,
    pub channel_text: Option<Entity<InputState>>,
    pub market_notes: Option<Entity<InputState>>,
    pub market_handle: Option<Entity<InputState>>,
    pub work_note_option_id: Option<String>,
    pub work_answers: HashMap<usize, WorkQuestionDraft>,
    pub work_form_text: HashMap<String, Entity<InputState>>,
    pub work_form_bool: HashMap<String, bool>,
    pub work_form_choices: HashMap<String, Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct MediaKey {
    row_id: usize,
    anchor: String,
    digest: String,
    option_id: String,
    version: Option<u32>,
}

#[derive(Clone, Debug)]
struct DecisionHtmlInFlight {
    row_id: usize,
    anchor: String,
    digest: String,
}

#[derive(Clone, Debug)]
struct FileAccessOpInFlight {
    row_id: usize,
    anchor: String,
    digest: String,
    op: &'static str,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewBotCreatePrefillAvatar {
    kind: String,
    #[serde(default)]
    preset: Option<String>,
    #[serde(default)]
    palette: Option<String>,
    #[serde(default)]
    text: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewBotCreatePrefillGrant {
    kind: String,
    #[serde(default)]
    host_id: Option<String>,
    #[serde(default)]
    host_name: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    level: Option<String>,
    #[serde(default)]
    server_id: Option<String>,
    #[serde(default)]
    server: Option<String>,
    #[serde(default)]
    tool: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewBotCreatePrefill {
    session_id: String,
    entry_id: String,
    name: String,
    handle: String,
    #[serde(default)]
    description: String,
    avatar: ReviewBotCreatePrefillAvatar,
    #[serde(default)]
    agent_id: String,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    role_markdown: String,
    #[serde(default)]
    grants: Vec<ReviewBotCreatePrefillGrant>,
    #[serde(default)]
    limits: crate::bots_live::LiveBotLimits,
    #[serde(default)]
    show_work_in_projects: bool,
    #[serde(default)]
    created_by: Option<crate::bots_live::LiveBotCreatedBy>,
}

impl ReviewBotCreatePrefill {
    fn into_bots_prefill(self) -> crate::bots_live::BotCreatePrefill {
        use crate::bots_live::{BotCreatePrefill, BotCreateProposal, BotLevel, LiveBotAvatar};

        let mut computer_grant_level = None;
        let mut project_grants = Vec::new();
        let mut folder_grants = Vec::new();
        let mut remote_computer_grants = Vec::new();
        let mut remote_project_grants = Vec::new();
        let mut remote_folder_grants = Vec::new();
        let mut ssh_grants = Vec::new();
        let mut mcp_tool_grants = Vec::new();

        for grant in self.grants {
            let level = grant
                .level
                .as_deref()
                .and_then(BotLevel::try_from_wire)
                .unwrap_or(BotLevel::Read);
            match grant.kind.as_str() {
                "computer" => {
                    if let Some(host_id) = grant.host_id.filter(|s| !s.is_empty()) {
                        let host_name = grant.host_name.unwrap_or_else(|| host_id.clone());
                        remote_computer_grants.push((host_id, host_name, level));
                    } else {
                        computer_grant_level = Some(level);
                    }
                }
                "project" => {
                    if let Some(path) = grant.path.filter(|s| !s.is_empty()) {
                        if let Some(host_id) = grant.host_id.filter(|s| !s.is_empty()) {
                            let host_name = grant.host_name.unwrap_or_else(|| host_id.clone());
                            let name = grant.name.unwrap_or_else(|| path.clone());
                            remote_project_grants.push((host_id, host_name, path, name, level));
                        } else {
                            project_grants.push((path, level));
                        }
                    }
                }
                "folder" => {
                    if let Some(path) = grant.path.filter(|s| !s.is_empty()) {
                        let name = grant.name.unwrap_or_else(|| path.clone());
                        if let Some(host_id) = grant.host_id.filter(|s| !s.is_empty()) {
                            let host_name = grant.host_name.unwrap_or_else(|| host_id.clone());
                            remote_folder_grants.push((host_id, host_name, path, name, level));
                        } else {
                            folder_grants.push((path, name, level));
                        }
                    }
                }
                "ssh" => {
                    if let Some(server_id) = grant.server_id.filter(|s| !s.is_empty()) {
                        let name = grant.name.unwrap_or_else(|| server_id.clone());
                        ssh_grants.push((server_id, name));
                    }
                }
                "mcp_tool" => {
                    if let (Some(server), Some(tool)) = (
                        grant.server.filter(|s| !s.is_empty()),
                        grant.tool.filter(|s| !s.is_empty()),
                    ) {
                        mcp_tool_grants.push((server, tool));
                    }
                }
                _ => {}
            }
        }

        let avatar = Some(LiveBotAvatar {
            kind: self.avatar.kind,
            preset: self.avatar.preset,
            palette: self.avatar.palette.unwrap_or_else(|| "fox".into()),
            text: self.avatar.text,
            ..LiveBotAvatar::default()
        });
        let agent_id = (!self.agent_id.trim().is_empty()).then_some(self.agent_id);

        BotCreatePrefill {
            name: self.name,
            handle: self.handle,
            description: self.description,
            avatar,
            agent_id,
            model: self.model,
            effort: self.effort,
            chat_level: None,
            computer_grant_level,
            project_grants,
            folder_grants,
            remote_computer_grants,
            remote_project_grants,
            remote_folder_grants,
            ssh_grants,
            mcp_tool_grants,
            limits: Some(self.limits),
            role_markdown: self.role_markdown,
            show_work_in_projects: Some(self.show_work_in_projects),
            sync_mode: None,
            created_by: self.created_by,
            proposal: Some(BotCreateProposal {
                session_id: self.session_id,
                entry_id: self.entry_id,
                host_id: None,
            }),
        }
    }
}

#[derive(Clone, Debug)]
struct BotLinkInFlight {
    row_id: usize,
    anchor: String,
    digest: String,
}

#[derive(Clone, Debug)]
struct ReportSaveInFlight {
    row_id: usize,
    anchor: String,
    digest: String,
}

#[derive(Debug, PartialEq, Eq)]
struct PendingReportSave {
    row_id: usize,
    anchor: String,
    digest: String,
    save_token: String,
    zip_base64: String,
    fallback_reason: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum ApplyOutcome {
    None,
    OpenArtifact(String),
    ReportSent(Option<String>),
    ReportSaveRequired(Box<PendingReportSave>),
}

#[derive(Default)]
pub(crate) struct State {
    remote_workspace: bool,
    cloud_report_ready: Option<bool>,
    in_flight: HashMap<u32, InFlight>,
    preview_in_flight: HashMap<u32, PreviewInFlight>,
    latest_preview_token: HashMap<(usize, String), u32>,
    media_in_flight: HashMap<u32, MediaKey>,
    decision_media: HashMap<MediaKey, media::MediaEntry>,
    decision_html_in_flight: HashMap<u32, DecisionHtmlInFlight>,
    decision_html_guard: Option<(usize, html_window::WindowGuard, gpui::Task<()>)>,
    file_access_in_flight: HashMap<u32, FileAccessOpInFlight>,
    bot_link_in_flight: HashMap<u32, BotLinkInFlight>,
    report_save_in_flight: HashMap<u32, ReportSaveInFlight>,
    report_cancel_tokens: HashSet<u32>,
    report_dialog_open: HashSet<(usize, String)>,
    errors: HashMap<(usize, String), CardError>,
    awaiting_sync: HashMap<(usize, String), AwaitingSync>,
    selected_options: HashMap<(usize, String), SelectedOption>,
    note_inputs: HashMap<(usize, String), NoteDraft>,
    card_controls: HashMap<(usize, String), CardControls>,
    genui_drafts: HashMap<(usize, String), GenUiDraft>,
    genui_previews: HashMap<(usize, String), GenUiPreviewOverlay>,
    active_tabs: HashMap<(usize, String, String), String>,
    table_views: HashMap<(usize, String, String), GenUiTableUiState>,
    chart_local_selected: HashMap<(usize, String, String), String>,
    expanded_previews: HashSet<(usize, String)>,
    collapsed_options: HashSet<(usize, String)>,
    html: html::HtmlState,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewResponse {
    ok: bool,
    anchor: String,
    decision: ReviewDecision,
    digest: String,
    #[serde(default)]
    open_artifact_id: Option<String>,
    #[serde(default)]
    report_outcome: Option<String>,
    #[serde(default)]
    report_id: Option<String>,
    #[serde(default)]
    save_token: Option<String>,
    #[serde(default)]
    zip_base64: Option<String>,
    #[serde(default)]
    fallback_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GenUiPreviewResponse {
    ok: bool,
    #[serde(default)]
    preview: bool,
    anchor: String,
    digest: String,
    genui: GenUiCard,
}

fn is_valid_hex64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl State {
    pub(crate) fn set_remote_workspace(&mut self, remote: bool) {
        self.remote_workspace = remote;
        self.cloud_report_ready = if remote { Some(false) } else { None };
        if remote {
            self.html.clear_all();
            self.decision_html_in_flight.clear();
            self.decision_html_guard = None;
            self.report_save_in_flight.clear();
            self.report_cancel_tokens.clear();
            self.report_dialog_open.clear();
        }
    }

    fn is_remote_workspace(&self) -> bool {
        self.remote_workspace
    }

    pub(super) fn cloud_report_ready(&self) -> Option<bool> {
        if self.remote_workspace {
            return Some(false);
        }
        self.cloud_report_ready
    }

    pub(super) fn needs_cloud_report_sync(&self) -> bool {
        !self.remote_workspace && self.cloud_report_ready.is_none()
    }

    pub(super) fn is_report_dialog_open(&self, row_id: usize, anchor: &str) -> bool {
        self.report_dialog_open
            .contains(&(row_id, anchor.to_owned()))
    }

    fn html_view_for(
        &self,
        row_id: usize,
        anchor: &str,
        digest: &str,
    ) -> Option<html::HtmlCardView> {
        self.html.view_for(row_id, anchor, digest)
    }

    fn has_other_active_html_op(&self, row_id: usize, anchor: Option<&str>, digest: &str) -> bool {
        self.html
            .has_other_active_blocking_op(row_id, anchor, digest)
    }

    fn apply_answer_html_response(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
    ) -> Option<ReviewDecision> {
        let (target, decision) = self.html.take_answering(token)?;
        if target.row_id != id {
            return None;
        }
        let key = (id, target.anchor.clone());
        match result {
            Ok(value) => {
                let Ok(resp) = serde_json::from_value::<html::AnswerHtmlResponse>(value) else {
                    self.errors.insert(
                        key,
                        CardError {
                            digest: target.digest,
                            code: "request_failed".into(),
                            decision,
                        },
                    );
                    return None;
                };
                if !resp.ok
                    || resp.anchor != target.anchor
                    || resp.digest != target.digest
                    || resp.decision != decision
                {
                    self.errors.insert(
                        key,
                        CardError {
                            digest: target.digest,
                            code: "conflict".into(),
                            decision,
                        },
                    );
                    return None;
                }
                self.errors.remove(&key);
                if decision != ReviewDecision::Save {
                    self.awaiting_sync.insert(
                        key,
                        AwaitingSync {
                            digest: target.digest,
                            decision,
                        },
                    );
                }
                Some(decision)
            }
            Err(code) => {
                self.awaiting_sync.remove(&key);
                self.errors.insert(
                    key,
                    CardError {
                        digest: target.digest,
                        code,
                        decision,
                    },
                );
                None
            }
        }
    }

    pub(crate) fn is_in_flight(&self, row_id: usize, anchor: &str, digest: &str) -> bool {
        self.in_flight
            .values()
            .any(|item| item.row_id == row_id && item.anchor == anchor && item.digest == digest)
            || self
                .report_save_in_flight
                .values()
                .any(|item| item.row_id == row_id && item.anchor == anchor && item.digest == digest)
    }

    pub(crate) fn error_for(
        &self,
        row_id: usize,
        anchor: &str,
        digest: &str,
    ) -> Option<&CardError> {
        self.errors
            .get(&(row_id, anchor.to_owned()))
            .filter(|item| item.digest == digest)
    }

    pub(crate) fn awaiting_for(
        &self,
        row_id: usize,
        anchor: &str,
        digest: &str,
    ) -> Option<ReviewDecision> {
        self.awaiting_sync
            .get(&(row_id, anchor.to_owned()))
            .filter(|item| item.digest == digest)
            .map(|item| item.decision)
    }

    pub(super) fn selected_option_for(
        &self,
        row_id: usize,
        anchor: &str,
        digest: &str,
    ) -> Option<&str> {
        self.selected_options
            .get(&(row_id, anchor.to_owned()))
            .filter(|item| item.digest == digest)
            .map(|item| item.option_id.as_str())
    }

    /// Resolves the effective selected decision option, matching upstream
    /// `resolveDecisionSelectedId`: explicit selection for this digest, else
    /// the recommended option, else the first option.
    pub(super) fn effective_selected_option<'a>(
        &'a self,
        row_id: usize,
        anchor: Option<&str>,
        review: &'a Review,
    ) -> Option<&'a str> {
        if let Some(id) = anchor.and_then(|a| self.selected_option_for(row_id, a, &review.digest))
            && review.options.iter().any(|opt| opt.id == id)
        {
            return Some(id);
        }
        review
            .options
            .iter()
            .find(|opt| opt.recommended)
            .or_else(|| review.options.first())
            .map(|opt| opt.id.as_str())
    }

    pub(super) fn note_for(&self, row_id: usize, anchor: &str, digest: &str) -> Option<&NoteDraft> {
        self.note_inputs
            .get(&(row_id, anchor.to_owned()))
            .filter(|item| item.digest == digest)
    }

    fn decision_media_for(
        &self,
        row_id: usize,
        anchor: &str,
        digest: &str,
        option_id: &str,
        version: Option<u32>,
    ) -> Option<&media::MediaEntry> {
        self.decision_media.get(&MediaKey {
            row_id,
            anchor: anchor.to_owned(),
            digest: digest.to_owned(),
            option_id: option_id.to_owned(),
            version,
        })
    }

    pub(super) fn controls_for(
        &self,
        row_id: usize,
        anchor: &str,
        digest: &str,
    ) -> Option<&CardControls> {
        self.card_controls
            .get(&(row_id, anchor.to_owned()))
            .filter(|item| item.digest == digest)
    }

    fn controls_mut(&mut self, row_id: usize, anchor: String, digest: String) -> &mut CardControls {
        let entry = self.card_controls.entry((row_id, anchor)).or_default();
        if entry.digest != digest {
            *entry = CardControls {
                digest,
                ..Default::default()
            };
        }
        entry
    }

    pub(super) fn genui_draft_for(
        &self,
        row_id: usize,
        anchor: &str,
        digest: &str,
    ) -> Option<&GenUiDraft> {
        self.genui_drafts
            .get(&(row_id, anchor.to_owned()))
            .filter(|item| item.digest == digest)
    }

    pub(super) fn genui_preview_for(
        &self,
        row_id: usize,
        anchor: &str,
        digest: &str,
    ) -> Option<&GenUiCard> {
        self.genui_previews
            .get(&(row_id, anchor.to_owned()))
            .filter(|item| item.digest == digest)
            .map(|item| &item.genui)
    }

    pub(super) fn genui_active_tab_for(
        &self,
        row_id: usize,
        anchor: &str,
        group_id: &str,
    ) -> Option<&str> {
        self.active_tabs
            .get(&(row_id, anchor.to_owned(), group_id.to_owned()))
            .map(String::as_str)
    }

    fn is_preview_token(&self, token: u32) -> bool {
        token != 0 && self.preview_in_flight.contains_key(&token)
    }

    fn apply_preview_response(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
    ) -> PreviewOutcome {
        let Some(pending) = self.preview_in_flight.remove(&token) else {
            return PreviewOutcome::Handled;
        };
        if pending.row_id != id {
            return PreviewOutcome::Handled;
        }
        let key = (id, pending.anchor.clone());
        if self.latest_preview_token.get(&key).copied() != Some(token) {
            return PreviewOutcome::Handled;
        }
        self.latest_preview_token.remove(&key);

        match result {
            Ok(value) => {
                let Ok(resp) = serde_json::from_value::<GenUiPreviewResponse>(value) else {
                    return PreviewOutcome::Handled;
                };
                if !resp.ok
                    || !resp.preview
                    || resp.anchor != pending.anchor
                    || resp.digest != pending.digest
                {
                    return PreviewOutcome::Handled;
                }
                self.errors.remove(&key);
                self.genui_previews.insert(
                    key,
                    GenUiPreviewOverlay {
                        digest: pending.digest,
                        genui: resp.genui,
                    },
                );
                PreviewOutcome::Handled
            }
            Err(code) => {
                if code == "unexpected_field" && !pending.fallback_retry {
                    return PreviewOutcome::RetryBase {
                        anchor: pending.anchor,
                        digest: pending.digest,
                    };
                }
                if matches!(
                    code.as_str(),
                    "conflict" | "operation_restricted" | "not_found"
                ) {
                    self.genui_previews.remove(&key);
                    self.errors.insert(
                        key,
                        CardError {
                            digest: pending.digest,
                            code,
                            decision: ReviewDecision::Save,
                        },
                    );
                }
                PreviewOutcome::Handled
            }
        }
    }

    pub(super) fn genui_table_view_for(
        &self,
        row_id: usize,
        anchor: &str,
        table_id: &str,
    ) -> Option<&GenUiTableUiState> {
        self.table_views
            .get(&(row_id, anchor.to_owned(), table_id.to_owned()))
    }

    pub(super) fn genui_chart_local_for(
        &self,
        row_id: usize,
        anchor: &str,
        chart_id: &str,
    ) -> Option<&str> {
        self.chart_local_selected
            .get(&(row_id, anchor.to_owned(), chart_id.to_owned()))
            .map(String::as_str)
            .filter(|s| !s.is_empty())
    }

    pub(crate) fn preview_expanded(&self, row_id: usize, anchor: &str) -> bool {
        self.expanded_previews
            .contains(&(row_id, anchor.to_owned()))
    }

    pub(super) fn options_expanded(&self, row_id: usize, anchor: &str, pending: bool) -> bool {
        let toggled = self
            .collapsed_options
            .contains(&(row_id, anchor.to_owned()));
        if pending { !toggled } else { toggled }
    }

    fn apply_response(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
    ) -> ApplyOutcome {
        if token == 0 {
            return ApplyOutcome::None;
        }
        let Some(pending) = self.in_flight.remove(&token) else {
            return ApplyOutcome::None;
        };
        if pending.row_id != id {
            return ApplyOutcome::None;
        }
        let key = (id, pending.anchor.clone());

        match result {
            Ok(value) => {
                let Ok(resp) = serde_json::from_value::<ReviewResponse>(value) else {
                    self.errors.insert(
                        key,
                        CardError {
                            digest: pending.digest,
                            code: "request_failed".into(),
                            decision: pending.decision,
                        },
                    );
                    return ApplyOutcome::None;
                };
                if !resp.ok
                    || resp.anchor != pending.anchor
                    || resp.digest != pending.digest
                    || resp.decision != pending.decision
                {
                    self.errors.insert(
                        key,
                        CardError {
                            digest: pending.digest,
                            code: "conflict".into(),
                            decision: pending.decision,
                        },
                    );
                    return ApplyOutcome::None;
                }
                if resp.report_outcome.as_deref() == Some("save_required") {
                    let Some(save_token) = resp.save_token.filter(|s| is_valid_hex64(s)) else {
                        self.errors.insert(
                            key,
                            CardError {
                                digest: pending.digest,
                                code: "request_failed".into(),
                                decision: pending.decision,
                            },
                        );
                        return ApplyOutcome::None;
                    };
                    let Some(zip_base64) = resp.zip_base64.filter(|s| !s.is_empty()) else {
                        self.errors.insert(
                            key,
                            CardError {
                                digest: pending.digest,
                                code: "request_failed".into(),
                                decision: pending.decision,
                            },
                        );
                        return ApplyOutcome::None;
                    };
                    self.errors.remove(&key);
                    return ApplyOutcome::ReportSaveRequired(Box::new(PendingReportSave {
                        row_id: id,
                        anchor: pending.anchor,
                        digest: pending.digest,
                        save_token,
                        zip_base64,
                        fallback_reason: resp.fallback_reason,
                    }));
                }
                self.errors.remove(&key);
                self.selected_options.remove(&key);
                self.note_inputs.remove(&key);
                self.card_controls.remove(&key);
                self.genui_drafts.remove(&key);
                self.genui_previews.remove(&key);
                self.latest_preview_token.remove(&key);
                if resp.decision == ReviewDecision::Open {
                    return resp
                        .open_artifact_id
                        .filter(|s| !s.trim().is_empty())
                        .map_or(ApplyOutcome::None, ApplyOutcome::OpenArtifact);
                }
                self.awaiting_sync.insert(
                    key,
                    AwaitingSync {
                        digest: pending.digest,
                        decision: pending.decision,
                    },
                );
                if resp.report_outcome.as_deref() == Some("sent") {
                    let valid_id = resp
                        .report_id
                        .filter(|s| crate::settings_live::system::diagnostics::valid_report_id(s));
                    return ApplyOutcome::ReportSent(valid_id);
                }
                ApplyOutcome::None
            }
            Err(code) => {
                self.awaiting_sync.remove(&key);
                self.errors.insert(
                    key,
                    CardError {
                        digest: pending.digest,
                        code,
                        decision: pending.decision,
                    },
                );
                ApplyOutcome::None
            }
        }
    }
}

impl Workbench {
    pub(crate) fn set_review_ssh_duration(
        &mut self,
        session_ix: usize,
        anchor: String,
        digest: String,
        minutes: u16,
        cx: &mut Context<Self>,
    ) {
        if !matches!(minutes, 15 | 30 | 0)
            || session_ix != self.active
            || !is_valid_hex64(&anchor)
            || !is_valid_hex64(&digest)
        {
            return;
        }
        self.live_review
            .controls_mut(session_ix, anchor, digest)
            .ssh_duration = Some(minutes);
        cx.notify();
    }

    pub(crate) fn set_review_ssh_canary(
        &mut self,
        session_ix: usize,
        anchor: String,
        digest: String,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        if session_ix != self.active || !is_valid_hex64(&anchor) || !is_valid_hex64(&digest) {
            return;
        }
        self.live_review
            .controls_mut(session_ix, anchor, digest)
            .ssh_canary = Some(enabled);
        cx.notify();
    }

    pub(crate) fn set_review_ssh_canary_alias(
        &mut self,
        session_ix: usize,
        anchor: String,
        digest: String,
        alias: String,
        cx: &mut Context<Self>,
    ) {
        if session_ix != self.active
            || !is_valid_hex64(&anchor)
            || !is_valid_hex64(&digest)
            || alias.trim().is_empty()
        {
            return;
        }
        self.live_review
            .controls_mut(session_ix, anchor, digest)
            .ssh_canary_alias = Some(alias);
        cx.notify();
    }

    pub(crate) fn set_review_bot_level(
        &mut self,
        session_ix: usize,
        anchor: String,
        digest: String,
        level: String,
        cx: &mut Context<Self>,
    ) {
        if session_ix != self.active || !is_valid_hex64(&anchor) || !is_valid_hex64(&digest) {
            return;
        }
        self.live_review
            .controls_mut(session_ix, anchor, digest)
            .bot_level = Some(level);
        cx.notify();
    }

    pub(crate) fn set_review_bot_all_projects(
        &mut self,
        session_ix: usize,
        anchor: String,
        digest: String,
        all: bool,
        cx: &mut Context<Self>,
    ) {
        if session_ix != self.active || !is_valid_hex64(&anchor) || !is_valid_hex64(&digest) {
            return;
        }
        self.live_review
            .controls_mut(session_ix, anchor, digest)
            .bot_all_projects = Some(all);
        cx.notify();
    }

    pub(crate) fn toggle_review_bot_project(
        &mut self,
        session_ix: usize,
        anchor: String,
        digest: String,
        index: usize,
        default_indices: Vec<usize>,
        cx: &mut Context<Self>,
    ) {
        if session_ix != self.active || !is_valid_hex64(&anchor) || !is_valid_hex64(&digest) {
            return;
        }
        let controls = self.live_review.controls_mut(session_ix, anchor, digest);
        controls.bot_all_projects = Some(false);
        let list = controls.bot_project_indices.get_or_insert(default_indices);
        if let Some(pos) = list.iter().position(|&v| v == index) {
            list.remove(pos);
        } else {
            list.push(index);
            list.sort_unstable();
        }
        cx.notify();
    }

    pub(crate) fn set_review_market_visibility(
        &mut self,
        session_ix: usize,
        anchor: String,
        digest: String,
        visibility: String,
        cx: &mut Context<Self>,
    ) {
        if !matches!(visibility.as_str(), "public" | "link" | "private")
            || session_ix != self.active
            || !is_valid_hex64(&anchor)
            || !is_valid_hex64(&digest)
        {
            return;
        }
        self.live_review
            .controls_mut(session_ix, anchor, digest)
            .market_visibility = Some(visibility);
        cx.notify();
    }

    pub(crate) fn set_review_decision_version(
        &mut self,
        session_ix: usize,
        anchor: String,
        digest: String,
        version: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        if session_ix != self.active || !is_valid_hex64(&anchor) || !is_valid_hex64(&digest) {
            return;
        }
        self.live_review
            .controls_mut(session_ix, anchor, digest)
            .decision_view_version = version;
        cx.notify();
    }

    pub(crate) fn open_review_channel_editor(
        &mut self,
        session_ix: usize,
        anchor: String,
        digest: String,
        initial: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if session_ix != self.active || !is_valid_hex64(&anchor) || !is_valid_hex64(&digest) {
            return;
        }
        let placeholder = self
            .theme
            .tr("Edit reply text…", "编辑发送给渠道的回复内容…");
        let controls = self.live_review.controls_mut(session_ix, anchor, digest);
        let input = controls
            .channel_text
            .get_or_insert_with(|| {
                cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(placeholder)
                        .default_value(initial)
                })
            })
            .clone();
        input.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    pub(crate) fn open_review_market_editor(
        &mut self,
        target: CardTarget,
        initial_notes: Option<String>,
        suggested_handle: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !target.is_valid(self.active) {
            return;
        }
        let notes_ph = self
            .theme
            .tr("Version notes (optional)…", "版本说明（可选）…");
        let handle_ph = self.theme.tr(
            "Publisher handle (lowercase, a-z, 0-9, -)",
            "发布者标识（小写字母/数字/-）",
        );
        let controls =
            self.live_review
                .controls_mut(target.session_ix, target.anchor, target.digest);
        let notes_input = controls
            .market_notes
            .get_or_insert_with(|| {
                cx.new(|cx| {
                    let mut st = InputState::new(window, cx).placeholder(notes_ph);
                    if let Some(val) = initial_notes {
                        st = st.default_value(val);
                    }
                    st
                })
            })
            .clone();
        if let Some(handle) = suggested_handle {
            controls.market_handle.get_or_insert_with(|| {
                cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(handle_ph)
                        .default_value(handle)
                })
            });
        }
        notes_input.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    pub(crate) fn open_review_work_note(
        &mut self,
        session_ix: usize,
        anchor: String,
        digest: String,
        option_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if session_ix != self.active || !is_valid_hex64(&anchor) || !is_valid_hex64(&digest) {
            return;
        }
        self.live_review
            .controls_mut(session_ix, anchor.clone(), digest.clone())
            .work_note_option_id = Some(option_id);
        self.open_review_note(session_ix, anchor, digest, NoteMode::Optional, window, cx);
    }

    pub(crate) fn toggle_work_question_choice(
        &mut self,
        target: CardTarget,
        q_idx: usize,
        choice_idx: usize,
        multi: bool,
        cx: &mut Context<Self>,
    ) {
        if !target.is_valid(self.active) {
            return;
        }
        let controls =
            self.live_review
                .controls_mut(target.session_ix, target.anchor, target.digest);
        let draft = controls.work_answers.entry(q_idx).or_default();
        if let Some(pos) = draft.choices.iter().position(|&c| c == choice_idx) {
            draft.choices.remove(pos);
        } else if multi {
            draft.choices.push(choice_idx);
            draft.choices.sort_unstable();
        } else {
            draft.choices = vec![choice_idx];
        }
        cx.notify();
    }

    pub(crate) fn open_work_question_text(
        &mut self,
        target: CardTarget,
        q_idx: usize,
        secret: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !target.is_valid(self.active) {
            return;
        }
        let ph = self.theme.tr("Type your answer…", "输入自定义回答…");
        let controls =
            self.live_review
                .controls_mut(target.session_ix, target.anchor, target.digest);
        let draft = controls.work_answers.entry(q_idx).or_default();
        let input = draft
            .text
            .get_or_insert_with(|| {
                cx.new(|cx| InputState::new(window, cx).masked(secret).placeholder(ph))
            })
            .clone();
        input.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    pub(crate) fn toggle_work_form_bool(
        &mut self,
        session_ix: usize,
        anchor: String,
        digest: String,
        key: String,
        default_val: bool,
        cx: &mut Context<Self>,
    ) {
        if session_ix != self.active || !is_valid_hex64(&anchor) || !is_valid_hex64(&digest) {
            return;
        }
        let controls = self.live_review.controls_mut(session_ix, anchor, digest);
        let cur = controls
            .work_form_bool
            .get(&key)
            .copied()
            .unwrap_or(default_val);
        controls.work_form_bool.insert(key, !cur);
        cx.notify();
    }

    pub(crate) fn toggle_work_form_choice(
        &mut self,
        target: CardTarget,
        edit: WorkFormChoiceEdit,
        cx: &mut Context<Self>,
    ) {
        if !target.is_valid(self.active) {
            return;
        }
        let controls =
            self.live_review
                .controls_mut(target.session_ix, target.anchor, target.digest);
        let list = controls
            .work_form_choices
            .entry(edit.key)
            .or_insert(edit.defaults);
        if let Some(pos) = list.iter().position(|v| v == &edit.value) {
            list.remove(pos);
        } else if edit.multi {
            list.push(edit.value);
        } else {
            *list = vec![edit.value];
        }
        cx.notify();
    }

    pub(crate) fn open_work_form_text(
        &mut self,
        target: CardTarget,
        edit: WorkFormTextEdit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !target.is_valid(self.active) {
            return;
        }
        let controls =
            self.live_review
                .controls_mut(target.session_ix, target.anchor, target.digest);
        let input = controls
            .work_form_text
            .entry(edit.key)
            .or_insert_with(|| {
                cx.new(|cx| {
                    let mut st = InputState::new(window, cx).placeholder(edit.placeholder);
                    if let Some(val) = edit.initial {
                        st = st.default_value(val);
                    }
                    st
                })
            })
            .clone();
        input.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    pub(crate) fn load_decision_media(
        &mut self,
        session_ix: usize,
        anchor: String,
        digest: String,
        option_id: String,
        version: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || session_ix != self.active
            || !is_valid_hex64(&anchor)
            || !is_valid_hex64(&digest)
            || option_id.trim().is_empty()
        {
            return;
        }
        let key = MediaKey {
            row_id: session_ix,
            anchor: anchor.clone(),
            digest: digest.clone(),
            option_id: option_id.clone(),
            version,
        };
        if matches!(
            self.live_review.decision_media.get(&key),
            Some(media::MediaEntry::Loading | media::MediaEntry::Loaded(_))
        ) {
            return;
        }
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("loadDecisionMedia"));
        payload.insert("anchor".into(), json!(anchor));
        payload.insert("digest".into(), json!(digest));
        payload.insert("optionId".into(), json!(option_id));
        if let Some(ver) = version {
            payload.insert("version".into(), json!(ver));
        }
        if let Some(token) = self.send_service("review", session_ix, Value::Object(payload), cx) {
            self.live_review
                .decision_media
                .insert(key.clone(), media::MediaEntry::Loading);
            self.live_review.media_in_flight.insert(token, key);
            cx.notify();
        }
    }

    pub(crate) fn open_decision_html_preview(
        &mut self,
        session_ix: usize,
        anchor: String,
        digest: String,
        option_id: String,
        version: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        if !html::supports_html_window_platform() || self.is_remote_workspace() {
            self.notice(
                self.theme.tr(
                    "This workspace cannot open an HTML preview window.",
                    "此工作区无法打开 HTML 预览窗口。",
                ),
                cx,
            );
            return;
        }
        if self.live.is_none()
            || !self.services_ready()
            || session_ix != self.active
            || !is_valid_hex64(&anchor)
            || !is_valid_hex64(&digest)
        {
            return;
        }
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("openDecisionHtml"));
        payload.insert("anchor".into(), json!(anchor));
        payload.insert("digest".into(), json!(digest));
        payload.insert("optionId".into(), json!(option_id));
        if let Some(ver) = version {
            payload.insert("version".into(), json!(ver));
        }
        payload.insert(
            "theme".into(),
            json!(if self.theme.dark { "dark" } else { "light" }),
        );
        payload.insert(
            "locale".into(),
            json!(if self.theme.zh { "zh" } else { "en" }),
        );
        if let Some(token) = self.send_service("review", session_ix, Value::Object(payload), cx) {
            self.live_review.decision_html_in_flight.insert(
                token,
                DecisionHtmlInFlight {
                    row_id: session_ix,
                    anchor,
                    digest,
                },
            );
            cx.notify();
        }
    }

    pub(crate) fn run_file_access_op(
        &mut self,
        session_ix: usize,
        anchor: String,
        digest: String,
        op: &'static str,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || session_ix != self.active
            || !is_valid_hex64(&anchor)
            || !is_valid_hex64(&digest)
        {
            return;
        }
        let payload = json!({
            "action": "fileAccessOp",
            "anchor": anchor,
            "digest": digest,
            "op": op,
        });
        if let Some(token) = self.send_service("review", session_ix, payload, cx) {
            self.live_review
                .errors
                .remove(&(session_ix, anchor.clone()));
            self.live_review.file_access_in_flight.insert(
                token,
                FileAccessOpInFlight {
                    row_id: session_ix,
                    anchor,
                    digest,
                    op,
                },
            );
            cx.notify();
        }
    }

    pub(crate) fn open_review_bot_link(
        &mut self,
        target: CardTarget,
        link_key: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || !target.is_valid(self.active)
            || link_key.trim().is_empty()
        {
            return;
        }
        let payload = json!({
            "action": "botLink",
            "anchor": target.anchor,
            "digest": target.digest,
            "target": link_key,
        });
        if let Some(token) = self.send_service("review", target.session_ix, payload, cx) {
            self.live_review
                .errors
                .remove(&(target.session_ix, target.anchor.clone()));
            self.live_review.bot_link_in_flight.insert(
                token,
                BotLinkInFlight {
                    row_id: target.session_ix,
                    anchor: target.anchor,
                    digest: target.digest,
                },
            );
            cx.notify();
        }
    }

    pub(crate) fn select_review_option(
        &mut self,
        session_ix: usize,
        anchor: String,
        digest: String,
        option_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || session_ix != self.active
            || !is_valid_hex64(&anchor)
            || !is_valid_hex64(&digest)
            || option_id.trim().is_empty()
        {
            return;
        }
        if self.live_review.is_in_flight(session_ix, &anchor, &digest) {
            return;
        }
        let key = (session_ix, anchor);
        self.live_review.errors.remove(&key);
        self.live_review
            .selected_options
            .insert(key, SelectedOption { digest, option_id });
        cx.notify();
    }

    pub(crate) fn open_review_note(
        &mut self,
        session_ix: usize,
        anchor: String,
        digest: String,
        mode: NoteMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || session_ix != self.active
            || !is_valid_hex64(&anchor)
            || !is_valid_hex64(&digest)
        {
            return;
        }
        if self.live_review.is_in_flight(session_ix, &anchor, &digest) {
            return;
        }
        let key = (session_ix, anchor);
        self.live_review.errors.remove(&key);
        let placeholder = match mode {
            NoteMode::Revise => self
                .theme
                .tr("Describe what to revise…", "请填写需要修改的具体说明…"),
            NoteMode::Optional => self.theme.tr("Optional note…", "可选备注…"),
        };
        if let Some(draft) = self
            .live_review
            .note_inputs
            .get_mut(&key)
            .filter(|draft| draft.digest == digest)
        {
            draft.mode = mode;
            draft.missing_note = false;
            let input = draft.input.clone();
            input.update(cx, |s, cx| s.focus(window, cx));
        } else {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            input.update(cx, |s, cx| s.focus(window, cx));
            self.live_review.note_inputs.insert(
                key,
                NoteDraft {
                    digest,
                    mode,
                    input,
                    missing_note: false,
                },
            );
        }
        cx.notify();
    }

    pub(crate) fn close_review_note(
        &mut self,
        session_ix: usize,
        anchor: &str,
        cx: &mut Context<Self>,
    ) {
        let key = (session_ix, anchor.to_owned());
        let removed = self.live_review.note_inputs.remove(&key).is_some();
        if let Some(controls) = self.live_review.card_controls.get_mut(&key) {
            controls.work_note_option_id = None;
        }
        if removed {
            cx.notify();
        }
    }

    pub(crate) fn handle_review_revise_click(
        &mut self,
        session_ix: usize,
        msg_ix: usize,
        anchor: String,
        digest: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(draft) = self.live_review.note_for(session_ix, &anchor, &digest) {
            let input = draft.input.clone();
            let (composing, raw_note) = {
                let state = input.read(cx);
                (state.is_composing(), state.value().to_string())
            };
            if composing {
                self.notice(
                    self.theme
                        .tr("Finish composing first.", "请先完成输入法组字。"),
                    cx,
                );
                return;
            }
            let trimmed = raw_note.trim().to_owned();
            if !trimmed.is_empty() {
                self.send_review_decision(
                    ReviewDecisionRequest {
                        session_ix,
                        msg_ix,
                        anchor,
                        digest,
                        decision: ReviewDecision::Revise,
                        option_id: None,
                        note: Some(trimmed),
                        action_id: None,
                        state: None,
                    },
                    cx,
                );
                return;
            }
            if let Some(d) = self
                .live_review
                .note_inputs
                .get_mut(&(session_ix, anchor.clone()))
                .filter(|d| d.digest == digest)
            {
                d.mode = NoteMode::Revise;
                d.missing_note = true;
            }
            input.update(cx, |s, cx| s.focus(window, cx));
            cx.notify();
            return;
        }
        self.open_review_note(session_ix, anchor, digest, NoteMode::Revise, window, cx);
    }

    pub(crate) fn submit_review_revise(
        &mut self,
        session_ix: usize,
        msg_ix: usize,
        anchor: String,
        digest: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = (session_ix, anchor.clone());
        let Some(draft) = self
            .live_review
            .note_inputs
            .get(&key)
            .filter(|d| d.digest == digest)
        else {
            return;
        };
        let input = draft.input.clone();
        let (composing, raw_note) = {
            let state = input.read(cx);
            (state.is_composing(), state.value().to_string())
        };
        if composing {
            self.notice(
                self.theme
                    .tr("Finish composing first.", "请先完成输入法组字。"),
                cx,
            );
            return;
        }
        let trimmed = raw_note.trim().to_owned();
        if trimmed.is_empty() {
            if let Some(draft) = self.live_review.note_inputs.get_mut(&key) {
                draft.missing_note = true;
            }
            input.update(cx, |s, cx| s.focus(window, cx));
            cx.notify();
            return;
        }
        self.send_review_decision(
            ReviewDecisionRequest {
                session_ix,
                msg_ix,
                anchor,
                digest,
                decision: ReviewDecision::Revise,
                option_id: None,
                note: Some(trimmed),
                action_id: None,
                state: None,
            },
            cx,
        );
    }

    pub(crate) fn set_genui_value(
        &mut self,
        session_ix: usize,
        anchor: String,
        digest: String,
        key: String,
        value: GenUiValue,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || session_ix != self.active
            || !is_valid_hex64(&anchor)
            || !is_valid_hex64(&digest)
            || key.trim().is_empty()
        {
            return;
        }
        if self.live_review.is_in_flight(session_ix, &anchor, &digest) {
            return;
        }
        let map_key = (session_ix, anchor.clone());
        self.live_review.errors.remove(&map_key);
        let entry = self
            .live_review
            .genui_drafts
            .entry(map_key)
            .or_insert_with(|| GenUiDraft {
                digest: digest.clone(),
                values: HashMap::new(),
                inputs: HashMap::new(),
                input_subs: HashMap::new(),
                dirty: false,
            });
        if entry.digest != digest {
            entry.digest = digest.clone();
            entry.values.clear();
            entry.inputs.clear();
            entry.input_subs.clear();
        }
        entry.values.insert(key, value);
        entry.dirty = true;
        self.request_genui_preview(session_ix, anchor, digest, false, cx);
        cx.notify();
    }

    pub(crate) fn open_genui_text_input(
        &mut self,
        edit: GenUiTextEdit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || edit.session_ix != self.active
            || !is_valid_hex64(&edit.anchor)
            || !is_valid_hex64(&edit.digest)
            || edit.key.trim().is_empty()
        {
            return;
        }
        if self
            .live_review
            .is_in_flight(edit.session_ix, &edit.anchor, &edit.digest)
        {
            return;
        }
        let session_ix = edit.session_ix;
        let anchor_owned = edit.anchor;
        let digest_owned = edit.digest;
        let map_key = (session_ix, anchor_owned.clone());
        self.live_review.errors.remove(&map_key);
        let existing_input = self
            .live_review
            .genui_drafts
            .get(&map_key)
            .filter(|d| d.digest == digest_owned)
            .and_then(|d| d.inputs.get(&edit.key))
            .cloned();
        if let Some(input) = existing_input {
            input.update(cx, |s, cx| s.focus(window, cx));
        } else {
            let placeholder = edit.placeholder;
            let initial = edit.initial;
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(initial)
            });
            let sub_anchor = anchor_owned.clone();
            let sub_digest = digest_owned.clone();
            let sub = cx.subscribe_in(
                &input,
                window,
                move |this, state, ev: &InputEvent, _, cx| {
                    if matches!(ev, InputEvent::Change) && !state.read(cx).is_composing() {
                        this.request_genui_preview(
                            session_ix,
                            sub_anchor.clone(),
                            sub_digest.clone(),
                            false,
                            cx,
                        );
                    }
                },
            );
            input.update(cx, |s, cx| s.focus(window, cx));
            let draft = self
                .live_review
                .genui_drafts
                .entry(map_key)
                .or_insert_with(|| GenUiDraft {
                    digest: digest_owned.clone(),
                    values: HashMap::new(),
                    inputs: HashMap::new(),
                    input_subs: HashMap::new(),
                    dirty: false,
                });
            if draft.digest != digest_owned {
                draft.digest = digest_owned;
                draft.values.clear();
                draft.inputs.clear();
                draft.input_subs.clear();
            }
            draft.inputs.insert(edit.key.clone(), input);
            draft.input_subs.insert(edit.key, sub);
            draft.dirty = true;
        }
        cx.notify();
    }

    pub(super) fn select_genui_tab(
        &mut self,
        session_ix: usize,
        view_anchor: String,
        group_id: String,
        tab_id: String,
        cx: &mut Context<Self>,
    ) {
        if session_ix != self.active || group_id.is_empty() || tab_id.is_empty() {
            return;
        }
        self.live_review
            .active_tabs
            .insert((session_ix, view_anchor, group_id), tab_id);
        cx.notify();
    }

    fn request_genui_preview(
        &mut self,
        session_ix: usize,
        anchor: String,
        digest: String,
        base_only: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || session_ix != self.active
            || !is_valid_hex64(&anchor)
            || !is_valid_hex64(&digest)
            || self.live_review.is_in_flight(session_ix, &anchor, &digest)
        {
            return;
        }
        let state_map = {
            let Some(base_genui) = self.sessions.get(session_ix).and_then(|s| {
                s.messages.iter().enumerate().find_map(|(msg_ix, msg)| {
                    if self
                        .host
                        .as_ref()
                        .and_then(|h| h.message_anchor(session_ix, msg_ix))
                        != Some(anchor.as_str())
                    {
                        return None;
                    }
                    match msg {
                        crate::Message::Tool {
                            info: Some(info), ..
                        } => info
                            .review
                            .as_ref()
                            .filter(|r| {
                                r.kind == ReviewKind::Genui
                                    && matches!(
                                        r.status,
                                        ReviewStatus::Pending | ReviewStatus::Info
                                    )
                                    && r.digest == digest
                            })
                            .and_then(|r| r.genui.as_ref()),
                        _ => None,
                    }
                })
            }) else {
                return;
            };
            if base_genui.mode != genui::GenUiMode::Spec || !base_genui.blocked_reasons.is_empty() {
                return;
            }
            let Some(draft) = self
                .live_review
                .genui_draft_for(session_ix, &anchor, &digest)
            else {
                return;
            };
            let source_card = if base_only {
                base_genui
            } else {
                self.live_review
                    .genui_preview_for(session_ix, &anchor, &digest)
                    .unwrap_or(base_genui)
            };
            collect_preview_state_map(source_card, draft, cx)
        };

        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("preview"));
        payload.insert("anchor".into(), json!(anchor));
        payload.insert("digest".into(), json!(digest));
        payload.insert("state".into(), Value::Object(state_map));

        if let Some(token) = self.send_service("review", session_ix, Value::Object(payload), cx) {
            self.live_review
                .latest_preview_token
                .insert((session_ix, anchor.clone()), token);
            self.live_review.preview_in_flight.insert(
                token,
                PreviewInFlight {
                    row_id: session_ix,
                    anchor,
                    digest,
                    fallback_retry: base_only,
                },
            );
        }
    }

    pub(super) fn set_genui_table_filter(
        &mut self,
        session_ix: usize,
        anchor: String,
        table_id: String,
        filter_idx: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        if session_ix != self.active {
            return;
        }
        let view = self
            .live_review
            .table_views
            .entry((session_ix, anchor, table_id))
            .or_default();
        view.active_filter = filter_idx;
        cx.notify();
    }

    pub(super) fn toggle_genui_table_sort(
        &mut self,
        session_ix: usize,
        anchor: String,
        table_id: String,
        col_key: String,
        default_sort: Option<(String, bool)>,
        cx: &mut Context<Self>,
    ) {
        if session_ix != self.active {
            return;
        }
        let view = self
            .live_review
            .table_views
            .entry((session_ix, anchor, table_id))
            .or_default();
        if !view.sort_initialized {
            if let Some((def_key, def_desc)) = default_sort {
                view.sort_key = Some(def_key);
                view.sort_desc = def_desc;
            }
            view.sort_initialized = true;
        }
        if view.sort_key.as_deref() == Some(col_key.as_str()) {
            view.sort_desc = !view.sort_desc;
        } else {
            view.sort_key = Some(col_key);
            view.sort_desc = false;
        }
        cx.notify();
    }

    pub(super) fn open_genui_table_search(
        &mut self,
        session_ix: usize,
        anchor: String,
        table_id: String,
        placeholder: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if session_ix != self.active {
            return;
        }
        let key = (session_ix, anchor, table_id);
        let view = self.live_review.table_views.entry(key).or_default();
        if let Some(existing) = view.search_input.as_ref() {
            let input = existing.clone();
            input.update(cx, |s, cx| s.focus(window, cx));
        } else {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            let sub = cx.subscribe_in(&input, window, |_, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
            input.update(cx, |s, cx| s.focus(window, cx));
            view.search_input = Some(input);
            view._search_sub = Some(sub);
        }
        cx.notify();
    }

    pub(super) fn clear_genui_table_search(
        &mut self,
        session_ix: usize,
        anchor: String,
        table_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if session_ix != self.active {
            return;
        }
        let key = (session_ix, anchor, table_id);
        if let Some(input) = self
            .live_review
            .table_views
            .get(&key)
            .and_then(|v| v.search_input.clone())
        {
            input.update(cx, |s, cx| {
                s.set_value("", window, cx);
                s.focus(window, cx);
            });
            cx.notify();
        }
    }

    pub(super) fn toggle_genui_chart_local(
        &mut self,
        session_ix: usize,
        anchor: String,
        chart_id: String,
        next_label: String,
        cx: &mut Context<Self>,
    ) {
        if session_ix != self.active {
            return;
        }
        let key = (session_ix, anchor, chart_id);
        if next_label.is_empty() {
            self.live_review.chart_local_selected.remove(&key);
        } else {
            self.live_review
                .chart_local_selected
                .insert(key, next_label);
        }
        cx.notify();
    }

    fn report_genui_input_error(&mut self, err: &str, cx: &mut Context<Self>) {
        let msg = match err {
            "composing" => self
                .theme
                .tr("Finish composing first.", "请先完成输入法组字。"),
            _ => self.theme.tr(
                "Input exceeds maximum length.",
                "输入内容超过最大长度限制。",
            ),
        };
        self.notice(msg, cx);
    }

    pub(crate) fn save_genui_draft(
        &mut self,
        session_ix: usize,
        msg_ix: usize,
        anchor: String,
        digest: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || session_ix != self.active
            || !is_valid_hex64(&anchor)
            || !is_valid_hex64(&digest)
            || self.live_review.is_in_flight(session_ix, &anchor, &digest)
        {
            return;
        }
        let state_res = {
            let Some(base_genui) = self
                .sessions
                .get(session_ix)
                .and_then(|s| s.messages.get(msg_ix))
                .and_then(|msg| match msg {
                    crate::Message::Tool {
                        info: Some(info), ..
                    } => info
                        .review
                        .as_ref()
                        .filter(|r| r.digest == digest)
                        .and_then(|r| r.genui.as_ref()),
                    _ => None,
                })
            else {
                return;
            };
            let genui = self
                .live_review
                .genui_preview_for(session_ix, &anchor, &digest)
                .unwrap_or(base_genui);
            if !genui.can_save || !genui.blocked_reasons.is_empty() {
                return;
            }
            let draft = self
                .live_review
                .genui_draft_for(session_ix, &anchor, &digest);
            collect_state_map(genui, draft, cx)
        };
        let state_map = match state_res {
            Ok(map) => map,
            Err(code) => {
                self.report_genui_input_error(code, cx);
                return;
            }
        };
        self.send_review_decision(
            ReviewDecisionRequest {
                session_ix,
                msg_ix,
                anchor,
                digest,
                decision: ReviewDecision::Save,
                option_id: None,
                note: None,
                action_id: None,
                state: Some(state_map),
            },
            cx,
        );
    }

    pub(crate) fn reset_genui_draft(
        &mut self,
        session_ix: usize,
        anchor: &str,
        cx: &mut Context<Self>,
    ) {
        let key = (session_ix, anchor.to_owned());
        let had_draft = self.live_review.genui_drafts.remove(&key).is_some();
        let had_preview = self.live_review.genui_previews.remove(&key).is_some();
        self.live_review.latest_preview_token.remove(&key);
        self.live_review.errors.remove(&key);
        if had_draft || had_preview {
            cx.notify();
        }
    }

    pub(crate) fn submit_genui(
        &mut self,
        session_ix: usize,
        msg_ix: usize,
        anchor: String,
        digest: String,
        action_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || session_ix != self.active
            || !is_valid_hex64(&anchor)
            || !is_valid_hex64(&digest)
            || action_id.trim().is_empty()
            || self.live_review.is_in_flight(session_ix, &anchor, &digest)
        {
            return;
        }
        let state_res = {
            let Some(base_genui) = self
                .sessions
                .get(session_ix)
                .and_then(|s| s.messages.get(msg_ix))
                .and_then(|msg| match msg {
                    crate::Message::Tool {
                        info: Some(info), ..
                    } => info
                        .review
                        .as_ref()
                        .filter(|r| r.digest == digest)
                        .and_then(|r| r.genui.as_ref()),
                    _ => None,
                })
            else {
                return;
            };
            let genui = self
                .live_review
                .genui_preview_for(session_ix, &anchor, &digest)
                .unwrap_or(base_genui);
            let draft = self
                .live_review
                .genui_draft_for(session_ix, &anchor, &digest);
            if !genui.blocked_reasons.is_empty()
                || !genui.submit_actions.iter().any(|a| {
                    a.action_id == action_id
                        && is_scope_active(
                            genui,
                            &a.tab_scope,
                            &self.live_review,
                            session_ix,
                            &anchor,
                        )
                        && !is_submit_action_disabled(a, genui, draft, cx)
                })
            {
                return;
            }
            collect_state_map(genui, draft, cx)
        };
        let state_map = match state_res {
            Ok(map) => map,
            Err(code) => {
                self.report_genui_input_error(code, cx);
                return;
            }
        };
        self.send_review_decision(
            ReviewDecisionRequest {
                session_ix,
                msg_ix,
                anchor,
                digest,
                decision: ReviewDecision::Submit,
                option_id: None,
                note: None,
                action_id: Some(action_id),
                state: Some(state_map),
            },
            cx,
        );
    }

    pub(crate) fn promote_genui_artifact(
        &mut self,
        session_ix: usize,
        msg_ix: usize,
        anchor: String,
        digest: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || session_ix != self.active
            || !is_valid_hex64(&anchor)
            || !is_valid_hex64(&digest)
            || self.live_review.is_in_flight(session_ix, &anchor, &digest)
        {
            return;
        }
        let current_anchor = self
            .host
            .as_ref()
            .and_then(|host| host.message_anchor(session_ix, msg_ix));
        if current_anchor != Some(anchor.as_str()) {
            return;
        }
        let can_promote = self
            .sessions
            .get(session_ix)
            .and_then(|s| s.messages.get(msg_ix))
            .is_some_and(|msg| match msg {
                crate::Message::Tool {
                    info: Some(info), ..
                } => info.review.as_ref().is_some_and(|review| {
                    review.kind == ReviewKind::Genui
                        && review.digest == digest
                        && review.genui.as_ref().is_some_and(|g| g.can_promote)
                }),
                _ => false,
            });
        if !can_promote {
            return;
        }
        let payload = json!({
            "action": "promoteGenUi",
            "anchor": anchor,
            "digest": digest,
        });
        if let Some(token) = self.send_service("review", session_ix, payload, cx) {
            self.live_review
                .errors
                .remove(&(session_ix, anchor.clone()));
            self.live_review.in_flight.insert(
                token,
                InFlight {
                    row_id: session_ix,
                    anchor,
                    digest,
                    decision: ReviewDecision::Open,
                },
            );
            cx.notify();
        }
    }

    pub(crate) fn toggle_review_preview(
        &mut self,
        session_ix: usize,
        anchor: String,
        cx: &mut Context<Self>,
    ) {
        let key = (session_ix, anchor);
        if !self.live_review.expanded_previews.remove(&key) {
            self.live_review.expanded_previews.insert(key);
        }
        cx.notify();
    }

    pub(crate) fn toggle_review_options(
        &mut self,
        session_ix: usize,
        anchor: String,
        cx: &mut Context<Self>,
    ) {
        let key = (session_ix, anchor);
        if !self.live_review.collapsed_options.remove(&key) {
            self.live_review.collapsed_options.insert(key);
        }
        cx.notify();
    }

    pub(crate) fn read_optional_review_note(
        &mut self,
        session_ix: usize,
        anchor: &str,
        digest: &str,
        cx: &mut Context<Self>,
    ) -> Option<Option<String>> {
        let Some(draft) = self.live_review.note_for(session_ix, anchor, digest) else {
            return Some(None);
        };
        let state = draft.input.read(cx);
        if state.is_composing() {
            self.notice(
                self.theme
                    .tr("Finish composing first.", "请先完成输入法组字。"),
                cx,
            );
            return None;
        }
        let trimmed = state.value().trim().to_owned();
        Some((!trimmed.is_empty()).then_some(trimmed))
    }

    pub(crate) fn send_review_decision(
        &mut self,
        req: ReviewDecisionRequest,
        cx: &mut Context<Self>,
    ) {
        let ReviewDecisionRequest {
            session_ix,
            msg_ix,
            anchor,
            digest,
            decision,
            option_id,
            note,
            action_id,
            state,
        } = req;
        if self.live.is_none()
            || !self.services_ready()
            || session_ix != self.active
            || session_ix >= self.sessions.len()
            || !is_valid_hex64(&anchor)
            || !is_valid_hex64(&digest)
        {
            return;
        }
        // Re-verify the real anchor and current review digest at the clicked row before sending.
        let current_anchor = self
            .host
            .as_ref()
            .and_then(|host| host.message_anchor(session_ix, msg_ix));
        if current_anchor != Some(anchor.as_str()) {
            return;
        }
        let review_snapshot = self
            .sessions
            .get(session_ix)
            .and_then(|s| s.messages.get(msg_ix))
            .and_then(|msg| match msg {
                crate::Message::Tool {
                    info: Some(info), ..
                } => info.review.clone(),
                _ => None,
            });
        let Some(review) = review_snapshot else {
            return;
        };
        let decision_option_open = review.kind == ReviewKind::Decision
            && decision == ReviewDecision::Open
            && option_id.as_deref().is_some_and(|id| {
                review
                    .options
                    .iter()
                    .any(|o| o.id == id && o.can_open_artifact)
            });
        let option_ok = decision != ReviewDecision::Pick
            || option_id.as_deref().is_some_and(|id| {
                review.options.iter().any(|o| o.id == id)
                    || review.work_options.iter().any(|o| o.id == id)
            });
        let note_ok = decision != ReviewDecision::Revise
            || note.as_deref().is_some_and(|n| !n.trim().is_empty());
        let genui_ok = match decision {
            ReviewDecision::Save => {
                let active_genui = self
                    .live_review
                    .genui_preview_for(session_ix, &anchor, &digest)
                    .or(review.genui.as_ref());
                active_genui.is_some_and(|g| g.can_save && g.blocked_reasons.is_empty())
                    && state.is_some()
            }
            ReviewDecision::Submit if review.kind == ReviewKind::BotWorkRequest => {
                !review.work_questions.is_empty()
                    || review
                        .work_elicitation
                        .as_ref()
                        .is_some_and(|e| e.kind == "form")
            }
            ReviewDecision::Submit => {
                let draft = self
                    .live_review
                    .genui_draft_for(session_ix, &anchor, &digest);
                let active_genui = self
                    .live_review
                    .genui_preview_for(session_ix, &anchor, &digest)
                    .or(review.genui.as_ref());
                state.is_some()
                    && active_genui.is_some_and(|g| {
                        g.blocked_reasons.is_empty()
                            && action_id.as_deref().is_some_and(|id| {
                                g.submit_actions.iter().any(|a| {
                                    a.action_id == id
                                        && is_scope_active(
                                            g,
                                            &a.tab_scope,
                                            &self.live_review,
                                            session_ix,
                                            &anchor,
                                        )
                                        && !is_submit_action_disabled(a, g, draft, cx)
                                })
                            })
                    })
            }
            _ => true,
        };
        let matches_action = review.digest == digest
            && option_ok
            && note_ok
            && genui_ok
            && (decision_option_open || review.actions.iter().any(|a| a.id == decision));
        if !matches_action {
            return;
        }
        if self.live_review.is_in_flight(session_ix, &anchor, &digest)
            || self.live_review.is_report_dialog_open(session_ix, &anchor)
        {
            return;
        }

        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("decide"));
        payload.insert("anchor".into(), json!(anchor));
        payload.insert("decision".into(), json!(decision.as_str()));
        payload.insert("digest".into(), json!(digest));
        if (decision == ReviewDecision::Pick || decision_option_open)
            && let Some(id) = option_id
        {
            payload.insert("optionId".into(), json!(id));
        }
        if matches!(
            decision,
            ReviewDecision::Pick | ReviewDecision::Revise | ReviewDecision::None
        ) && let Some(text) = note.filter(|s| !s.trim().is_empty())
        {
            payload.insert("note".into(), json!(text));
        }
        if decision == ReviewDecision::Submit
            && let Some(id) = action_id
        {
            payload.insert("actionId".into(), json!(id));
        }
        if matches!(decision, ReviewDecision::Save | ReviewDecision::Submit)
            && let Some(map) = state
        {
            payload.insert("state".into(), Value::Object(map));
        }

        // Attach per-card structured control selections (SSH, Bot target, Channel reply, Marketplace).
        let controls = self.live_review.controls_for(session_ix, &anchor, &digest);
        match review.kind {
            ReviewKind::SshAccess
                if matches!(decision, ReviewDecision::Confirm | ReviewDecision::Use) =>
            {
                let duration = controls
                    .and_then(|c| c.ssh_duration)
                    .or_else(|| review.ssh_access.as_ref().map(|cfg| cfg.default_duration));
                if let Some(d) = duration {
                    payload.insert("durationMinutes".into(), json!(d));
                }
            }
            ReviewKind::SshExec
                if decision == ReviewDecision::Confirm
                    && review
                        .ssh_exec
                        .as_ref()
                        .is_some_and(|cfg| cfg.phase == "pending_exec" && cfg.can_canary) =>
            {
                let cfg = review.ssh_exec.as_ref().unwrap();
                let canary = controls
                    .and_then(|c| c.ssh_canary)
                    .unwrap_or(cfg.default_canary);
                payload.insert("canary".into(), json!(canary));
                if canary {
                    let alias = controls
                        .and_then(|c| c.ssh_canary_alias.as_deref())
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&cfg.canary_alias);
                    if !alias.is_empty() {
                        payload.insert("canaryAlias".into(), json!(alias));
                    }
                }
            }
            ReviewKind::BotTargetAccess
                if matches!(
                    decision,
                    ReviewDecision::Use | ReviewDecision::All | ReviewDecision::Confirm
                ) && review.bot_target.as_ref().is_some_and(|cfg| !cfg.handoff) =>
            {
                let cfg = review.bot_target.as_ref().unwrap();
                if cfg.can_lower_to_read
                    && let Some(level) = controls.and_then(|c| c.bot_level.as_deref())
                {
                    payload.insert("level".into(), json!(level));
                }
                if !cfg.has_requested_project {
                    let all_projects = cfg.can_all_projects
                        && controls.and_then(|c| c.bot_all_projects).unwrap_or(false);
                    if all_projects {
                        payload.insert("projectMode".into(), json!("all_projects"));
                    } else {
                        let indices: Vec<usize> = controls
                            .and_then(|c| c.bot_project_indices.clone())
                            .unwrap_or_else(|| {
                                cfg.projects
                                    .iter()
                                    .filter(|p| p.selected)
                                    .map(|p| p.index)
                                    .collect()
                            });
                        payload.insert("projectMode".into(), json!("selected_projects"));
                        payload.insert("projectIndices".into(), json!(indices));
                    }
                }
            }
            ReviewKind::BotChannelReply if decision == ReviewDecision::Confirm => {
                if let Some(input) = controls.and_then(|c| c.channel_text.as_ref()) {
                    let st = input.read(cx);
                    if st.is_composing() {
                        self.notice(
                            self.theme
                                .tr("Finish composing first.", "请先完成输入法组字。"),
                            cx,
                        );
                        return;
                    }
                    payload.insert("text".into(), json!(st.value().to_string()));
                }
            }
            ReviewKind::MarketPublish if decision == ReviewDecision::Confirm => {
                if let Some(cfg) = review.market_publish.as_ref() {
                    if cfg.can_choose_visibility {
                        let vis = controls
                            .and_then(|c| c.market_visibility.as_deref())
                            .unwrap_or(&cfg.default_visibility);
                        payload.insert("visibility".into(), json!(vis));
                    }
                    if let Some(input) = controls.and_then(|c| c.market_notes.as_ref()) {
                        let st = input.read(cx);
                        if st.is_composing() {
                            self.notice(
                                self.theme
                                    .tr("Finish composing first.", "请先完成输入法组字。"),
                                cx,
                            );
                            return;
                        }
                        payload.insert("notes".into(), json!(st.value().to_string()));
                    }
                    if let Some(input) = controls.and_then(|c| c.market_handle.as_ref()) {
                        let st = input.read(cx);
                        if st.is_composing() {
                            self.notice(
                                self.theme
                                    .tr("Finish composing first.", "请先完成输入法组字。"),
                                cx,
                            );
                            return;
                        }
                        let trimmed = st.value().trim().to_owned();
                        if !trimmed.is_empty() {
                            payload.insert("handle".into(), json!(trimmed));
                        }
                    }
                }
            }
            ReviewKind::BotWorkRequest if decision == ReviewDecision::Submit => {
                if !review.work_questions.is_empty() {
                    let mut answers = Vec::new();
                    for (q_idx, q) in review.work_questions.iter().enumerate() {
                        let draft = controls.and_then(|c| c.work_answers.get(&q_idx));
                        let choices = draft.map(|d| d.choices.clone()).unwrap_or_default();
                        let text = if let Some(input) = draft.and_then(|d| d.text.as_ref()) {
                            let st = input.read(cx);
                            if st.is_composing() {
                                self.notice(
                                    self.theme
                                        .tr("Finish composing first.", "请先完成输入法组字。"),
                                    cx,
                                );
                                return;
                            }
                            let trimmed = st.value().trim().to_owned();
                            (!trimmed.is_empty()).then_some(trimmed)
                        } else {
                            None
                        };
                        if !choices.is_empty() || (q.allows_text && text.is_some()) {
                            let mut item = serde_json::Map::new();
                            item.insert("question".into(), json!(q_idx));
                            item.insert("choices".into(), json!(choices));
                            if let Some(t) = text {
                                item.insert("text".into(), json!(t));
                            }
                            answers.push(Value::Object(item));
                        }
                    }
                    payload.insert("answers".into(), Value::Array(answers));
                } else if let Some(elic) = review
                    .work_elicitation
                    .as_ref()
                    .filter(|e| e.kind == "form")
                {
                    let mut values = serde_json::Map::new();
                    for field in &elic.fields {
                        match field.field_type.as_str() {
                            "boolean" => {
                                let v = controls
                                    .and_then(|c| c.work_form_bool.get(&field.key).copied())
                                    .or(field.default_bool);
                                if let Some(b) = v {
                                    values.insert(field.key.clone(), json!(b));
                                } else if field.required {
                                    values.insert(field.key.clone(), json!(false));
                                }
                            }
                            "choice" => {
                                let picked = controls
                                    .and_then(|c| c.work_form_choices.get(&field.key))
                                    .and_then(|v| v.first().cloned())
                                    .or_else(|| field.default_text.clone());
                                if let Some(val) = picked {
                                    values.insert(field.key.clone(), json!(val));
                                }
                            }
                            "choices" => {
                                let picked = controls
                                    .and_then(|c| c.work_form_choices.get(&field.key).cloned())
                                    .unwrap_or_else(|| field.default_choices.clone());
                                if !picked.is_empty() || field.required {
                                    values.insert(field.key.clone(), json!(picked));
                                }
                            }
                            "number" | "integer" => {
                                let raw = if let Some(input) =
                                    controls.and_then(|c| c.work_form_text.get(&field.key))
                                {
                                    let st = input.read(cx);
                                    if st.is_composing() {
                                        self.notice(
                                            self.theme.tr(
                                                "Finish composing first.",
                                                "请先完成输入法组字。",
                                            ),
                                            cx,
                                        );
                                        return;
                                    }
                                    st.value().trim().to_owned()
                                } else {
                                    field.default_text.clone().unwrap_or_default()
                                };
                                if !raw.is_empty() {
                                    if field.field_type == "integer" {
                                        let Ok(n) = raw.parse::<i64>() else {
                                            self.notice(
                                                self.theme.tr(
                                                    "Enter a valid integer.",
                                                    "请输入有效整数。",
                                                ),
                                                cx,
                                            );
                                            return;
                                        };
                                        values.insert(field.key.clone(), json!(n));
                                    } else {
                                        let Ok(n) = raw.parse::<f64>() else {
                                            self.notice(
                                                self.theme.tr(
                                                    "Enter a valid number.",
                                                    "请输入有效数字。",
                                                ),
                                                cx,
                                            );
                                            return;
                                        };
                                        if !n.is_finite() {
                                            self.notice(
                                                self.theme.tr(
                                                    "Enter a finite number.",
                                                    "请输入有效数字。",
                                                ),
                                                cx,
                                            );
                                            return;
                                        }
                                        values.insert(field.key.clone(), json!(n));
                                    }
                                }
                            }
                            _ => {
                                let raw = if let Some(input) =
                                    controls.and_then(|c| c.work_form_text.get(&field.key))
                                {
                                    let st = input.read(cx);
                                    if st.is_composing() {
                                        self.notice(
                                            self.theme.tr(
                                                "Finish composing first.",
                                                "请先完成输入法组字。",
                                            ),
                                            cx,
                                        );
                                        return;
                                    }
                                    st.value().to_string()
                                } else {
                                    field.default_text.clone().unwrap_or_default()
                                };
                                if !raw.is_empty() || field.required {
                                    values.insert(field.key.clone(), json!(raw));
                                }
                            }
                        }
                    }
                    payload.insert("values".into(), Value::Object(values));
                }
            }
            _ => {}
        }

        if let Some(cancel) = self
            .live_review
            .html
            .cancel_active_for_card(session_ix, &anchor)
        {
            self.send_cancel_html(cancel, cx);
        }

        if let Some(token) = self.send_service("review", session_ix, Value::Object(payload), cx) {
            let key = (session_ix, anchor.clone());
            self.live_review.errors.remove(&key);
            self.live_review.in_flight.insert(
                token,
                InFlight {
                    row_id: session_ix,
                    anchor,
                    digest,
                    decision,
                },
            );
            cx.notify();
        }
    }

    fn find_openable_html_review(&self, session_ix: usize, anchor: &str, digest: &str) -> bool {
        if !html::supports_html_window_platform()
            || self.live.is_none()
            || !self.services_ready()
            || self.is_remote_workspace()
            || self.page != crate::Page::Chat
            || self.overlay == Some(crate::actions::Overlay::Settings)
            || session_ix != self.active
            || !is_valid_hex64(anchor)
            || !is_valid_hex64(digest)
        {
            return false;
        }
        self.sessions.get(session_ix).is_some_and(|session| {
            session.messages.iter().enumerate().any(|(msg_ix, msg)| {
                if self
                    .host
                    .as_ref()
                    .and_then(|host| host.message_anchor(session_ix, msg_ix))
                    != Some(anchor)
                {
                    return false;
                }
                match msg {
                    crate::Message::Tool {
                        info: Some(info), ..
                    } => info.review.as_ref().is_some_and(|review| {
                        review.digest == digest
                            && review.genui.as_ref().is_some_and(|genui| {
                                html::is_html_card_openable_for(
                                    review, genui, true, true, false, true,
                                )
                            })
                    }),
                    _ => false,
                }
            })
        })
    }

    fn send_cancel_html(&mut self, target: html::HtmlCancelTarget, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self.is_remote_workspace()
            || !is_valid_hex64(&target.anchor)
            || !is_valid_hex64(&target.digest)
            || !is_valid_hex64(&target.handle)
        {
            return;
        }
        let payload = json!({
            "action": "cancelHtml",
            "anchor": target.anchor,
            "digest": target.digest,
            "handle": target.handle,
        });
        if let Some(token) = self.send_service("review", target.row_id, payload, cx) {
            self.live_review.html.record_cancel_token(token);
        }
    }

    pub(crate) fn cancel_live_review_html(&mut self, cx: &mut Context<Self>) {
        let had_active = self.live_review.html.active_cancellable_target().is_some()
            || self.live_review.decision_html_guard.is_some()
            || !self.live_review.decision_html_in_flight.is_empty();
        if let Some(target) = self.live_review.html.cancel_active() {
            self.send_cancel_html(target, cx);
        }
        self.live_review.decision_html_in_flight.clear();
        self.live_review.decision_html_guard = None;
        if had_active {
            cx.notify();
        }
    }

    pub(crate) fn cancel_live_review_html_for_row(
        &mut self,
        row_id: usize,
        cx: &mut Context<Self>,
    ) {
        let had_active = self
            .live_review
            .html
            .active_cancellable_target()
            .is_some_and(|t| t.row_id == row_id)
            || self
                .live_review
                .decision_html_guard
                .as_ref()
                .is_some_and(|(r, ..)| *r == row_id);
        if let Some(target) = self.live_review.html.cancel_active_for_row(row_id) {
            self.send_cancel_html(target, cx);
        }
        self.live_review
            .decision_html_in_flight
            .retain(|_, v| v.row_id != row_id);
        if self
            .live_review
            .decision_html_guard
            .as_ref()
            .is_some_and(|(r, ..)| *r == row_id)
        {
            self.live_review.decision_html_guard = None;
        }
        if had_active {
            cx.notify();
        }
    }

    pub(crate) fn reconcile_live_review_html(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.live_review.html.active_cancellable_target().cloned() else {
            return;
        };
        if !self.find_openable_html_review(target.row_id, &target.anchor, &target.digest) {
            self.cancel_live_review_html(cx);
        }
    }

    pub(crate) fn open_html_genui(
        &mut self,
        session_ix: usize,
        msg_ix: usize,
        anchor: String,
        digest: String,
        cx: &mut Context<Self>,
    ) {
        if self.is_remote_workspace() {
            self.live_review.set_remote_workspace(true);
            cx.notify();
            return;
        }
        if !html::supports_html_window_platform()
            || self.live.is_none()
            || !self.services_ready()
            || self.page != crate::Page::Chat
            || self.overlay == Some(crate::actions::Overlay::Settings)
            || session_ix != self.active
            || !is_valid_hex64(&anchor)
            || !is_valid_hex64(&digest)
        {
            return;
        }
        if self.live_review.is_in_flight(session_ix, &anchor, &digest)
            || self.live_review.html.has_active_blocking_op()
        {
            return;
        }
        let current_anchor = self
            .host
            .as_ref()
            .and_then(|host| host.message_anchor(session_ix, msg_ix));
        if current_anchor != Some(anchor.as_str()) {
            return;
        }
        let card_openable = self
            .sessions
            .get(session_ix)
            .and_then(|s| s.messages.get(msg_ix))
            .is_some_and(|msg| match msg {
                crate::Message::Tool {
                    info: Some(info), ..
                } => info.review.as_ref().is_some_and(|review| {
                    review.digest == digest
                        && review.genui.as_ref().is_some_and(|genui| {
                            html::is_html_card_openable_for(review, genui, true, true, false, true)
                        })
                }),
                _ => false,
            });
        if !card_openable {
            return;
        }

        if let Some(cancel) = self.live_review.html.cancel_active() {
            self.send_cancel_html(cancel, cx);
        }

        let key = (session_ix, anchor.clone());
        self.live_review.errors.remove(&key);

        let payload = json!({
            "action": "openHtml",
            "anchor": anchor,
            "digest": digest,
            "theme": if self.theme.dark { "dark" } else { "light" },
            "locale": if self.theme.zh { "zh" } else { "en" },
        });
        if let Some(token) = self.send_service("review", session_ix, payload, cx) {
            self.live_review.html.begin_open(
                token,
                html::HtmlTarget {
                    row_id: session_ix,
                    anchor,
                    digest,
                },
            );
            cx.notify();
        }
    }

    fn handle_open_html_response(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(matched) = self.live_review.html.take_open_token(token) else {
            return;
        };
        match matched {
            html::HtmlOpenTokenMatch::Cancelled => {
                if let Ok(value) = result
                    && let Some(cancel) = html::extract_cancel_target(id, &value)
                {
                    self.send_cancel_html(cancel, cx);
                }
            }
            html::HtmlOpenTokenMatch::Active(target) => {
                if target.row_id != id {
                    if let Ok(value) = result
                        && let Some(cancel) = html::extract_cancel_target(id, &value)
                    {
                        self.send_cancel_html(cancel, cx);
                    }
                    return;
                }
                match result {
                    Err(code) => {
                        self.live_review.errors.insert(
                            (id, target.anchor),
                            CardError {
                                digest: target.digest,
                                code,
                                decision: ReviewDecision::Open,
                            },
                        );
                    }
                    Ok(value) => {
                        let cancel_hint = html::extract_cancel_target(id, &value);
                        let resp = match serde_json::from_value::<html::OpenHtmlResponse>(value) {
                            Ok(resp) => resp,
                            Err(_) => {
                                if let Some(cancel) = cancel_hint {
                                    self.send_cancel_html(cancel, cx);
                                }
                                self.live_review.errors.insert(
                                    (id, target.anchor),
                                    CardError {
                                        digest: target.digest,
                                        code: "request_failed".into(),
                                        decision: ReviewDecision::Open,
                                    },
                                );
                                return;
                            }
                        };
                        if let Err(code) = html::validate_open_html_response(&resp, &target) {
                            if is_valid_hex64(&resp.handle)
                                && is_valid_hex64(&resp.anchor)
                                && is_valid_hex64(&resp.digest)
                            {
                                self.send_cancel_html(
                                    html::HtmlCancelTarget {
                                        row_id: id,
                                        anchor: resp.anchor,
                                        digest: resp.digest,
                                        handle: resp.handle,
                                    },
                                    cx,
                                );
                            }
                            self.live_review.errors.insert(
                                (id, target.anchor),
                                CardError {
                                    digest: target.digest,
                                    code: code.into(),
                                    decision: ReviewDecision::Open,
                                },
                            );
                            return;
                        }
                        if !self.find_openable_html_review(
                            target.row_id,
                            &target.anchor,
                            &target.digest,
                        ) {
                            self.send_cancel_html(
                                html::HtmlCancelTarget {
                                    row_id: id,
                                    anchor: target.anchor,
                                    digest: target.digest,
                                    handle: resp.handle,
                                },
                                cx,
                            );
                            return;
                        }

                        let html::OpenHtmlResponse {
                            handle,
                            document,
                            bridge_token,
                            read_only,
                            ..
                        } = resp;
                        match html_window::open(document, bridge_token) {
                            Ok((guard, rx)) => {
                                let generation = self
                                    .live_review
                                    .html
                                    .enter_window_open(target, handle, read_only, guard, None);
                                let task = cx.spawn(async move |this, cx| {
                                    let mut outcome = rx.recv().await;
                                    while let Ok(Ok(message)) = &outcome
                                        && let Some(height) = html_window::resize_height(message)
                                    {
                                        if this
                                            .update(cx, |app, cx| {
                                                if app.live_review.html.resize(generation, height) {
                                                    cx.notify();
                                                }
                                            })
                                            .is_err()
                                        {
                                            return;
                                        }
                                        outcome = rx.recv().await;
                                    }
                                    let _ = this.update(cx, |app, cx| {
                                        app.finish_html_window(generation, outcome, cx);
                                    });
                                });
                                self.live_review.html.attach_window_task(generation, task);
                            }
                            Err(code) => {
                                self.send_cancel_html(
                                    html::HtmlCancelTarget {
                                        row_id: id,
                                        anchor: target.anchor.clone(),
                                        digest: target.digest.clone(),
                                        handle,
                                    },
                                    cx,
                                );
                                self.live_review.errors.insert(
                                    (id, target.anchor),
                                    CardError {
                                        digest: target.digest,
                                        code: code.into(),
                                        decision: ReviewDecision::Open,
                                    },
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    fn finish_html_window(
        &mut self,
        generation: u64,
        outcome: Result<Result<String, &'static str>, async_channel::RecvError>,
        cx: &mut Context<Self>,
    ) {
        let Some((target, handle, read_only)) = self.live_review.html.take_window_open(generation)
        else {
            return;
        };
        let cancel = html::HtmlCancelTarget {
            row_id: target.row_id,
            anchor: target.anchor.clone(),
            digest: target.digest.clone(),
            handle: handle.clone(),
        };
        if read_only {
            self.send_cancel_html(cancel, cx);
            cx.notify();
            return;
        }
        match outcome {
            Err(_) => {
                self.send_cancel_html(cancel, cx);
                if self.find_openable_html_review(target.row_id, &target.anchor, &target.digest) {
                    self.live_review.errors.insert(
                        (target.row_id, target.anchor),
                        CardError {
                            digest: target.digest,
                            code: "request_failed".into(),
                            decision: ReviewDecision::Open,
                        },
                    );
                }
            }
            Ok(Err(code)) => {
                self.send_cancel_html(cancel, cx);
                if self.find_openable_html_review(target.row_id, &target.anchor, &target.digest) {
                    self.live_review.errors.insert(
                        (target.row_id, target.anchor),
                        CardError {
                            digest: target.digest,
                            code: code.into(),
                            decision: ReviewDecision::Open,
                        },
                    );
                }
            }
            Ok(Ok(raw_json)) => match html::parse_window_result(&raw_json) {
                Ok(html::ParsedWindowResult::Cancel) => {
                    self.send_cancel_html(cancel, cx);
                }
                Err(parse_err) => {
                    self.send_cancel_html(cancel, cx);
                    if self.find_openable_html_review(target.row_id, &target.anchor, &target.digest)
                    {
                        self.live_review.errors.insert(
                            (target.row_id, target.anchor),
                            CardError {
                                digest: target.digest,
                                code: parse_err.error_code().into(),
                                decision: ReviewDecision::Open,
                            },
                        );
                    }
                }
                Ok(html::ParsedWindowResult::Action(action)) => {
                    let decision = action.decision();
                    if !self.find_openable_html_review(
                        target.row_id,
                        &target.anchor,
                        &target.digest,
                    ) {
                        self.send_cancel_html(cancel, cx);
                    } else {
                        let payload = json!({
                            "action": "answerHtml",
                            "anchor": target.anchor,
                            "digest": target.digest,
                            "handle": handle,
                            "result": action.to_result_json(),
                        });
                        if let Some(token) = self.send_service("review", target.row_id, payload, cx)
                        {
                            self.live_review
                                .errors
                                .remove(&(target.row_id, target.anchor.clone()));
                            self.live_review
                                .html
                                .begin_answering(token, target, decision);
                        } else {
                            self.send_cancel_html(cancel, cx);
                            self.live_review.errors.insert(
                                (target.row_id, target.anchor),
                                CardError {
                                    digest: target.digest,
                                    code: "request_failed".into(),
                                    decision,
                                },
                            );
                        }
                    }
                }
            },
        }
        cx.notify();
    }

    pub(super) fn sync_problem_report_cloud_status(&mut self, cx: &mut Context<Self>) {
        let next = if !self.settings.use_kettu_cloud || self.is_remote_workspace() {
            Some(false)
        } else if self.live_account_loaded() {
            Some(self.live_account_signed_in())
        } else {
            self.load_live_account(cx);
            None
        };
        if self.live_review.cloud_report_ready != next {
            self.live_review.cloud_report_ready = next;
            cx.notify();
        }
    }

    fn send_cancel_problem_report_save(
        &mut self,
        row_id: usize,
        anchor: String,
        digest: String,
        save_token: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_some()
            && self.services_ready()
            && let Some(tok) = self.send_service(
                "review",
                row_id,
                json!({
                    "action": "cancelProblemReportSave",
                    "anchor": anchor,
                    "digest": digest,
                    "saveToken": save_token,
                }),
                cx,
            )
        {
            self.live_review.report_cancel_tokens.insert(tok);
        }
    }

    fn save_problem_report_locally(&mut self, save: PendingReportSave, cx: &mut Context<Self>) {
        let PendingReportSave {
            row_id,
            anchor,
            digest,
            save_token,
            zip_base64,
            fallback_reason,
        } = save;
        if matches!(
            fallback_reason.as_deref(),
            Some("signed_out" | "unauthorized")
        ) {
            self.live_review.cloud_report_ready = Some(false);
        }
        let t = self.theme;
        let Some(home) = std::env::home_dir() else {
            self.send_cancel_problem_report_save(
                row_id,
                anchor.clone(),
                digest.clone(),
                save_token,
                cx,
            );
            self.live_review.errors.insert(
                (row_id, anchor),
                CardError {
                    digest,
                    code: "report_save_failed".into(),
                    decision: ReviewDecision::Confirm,
                },
            );
            cx.notify();
            return;
        };
        if let Some(reason) = fallback_reason.as_deref() {
            let hint = match reason {
                "network" => t.tr(
                    "Could not reach Kettu. Choose where to save the report locally.",
                    "无法连接 Kettu，请选择本地路径保存报告。",
                ),
                _ => t.tr(
                    "Not signed in to Kettu cloud. Choose where to save the report locally.",
                    "当前未登录 Kettu 云端，请选择本地路径保存报告。",
                ),
            };
            self.notice(hint, cx);
        }
        let dialog_key = (row_id, anchor.clone());
        self.live_review
            .report_dialog_open
            .insert(dialog_key.clone());
        let dialog = cx.prompt_for_new_path(&home, Some("kettu-report.zip"));
        cx.spawn(async move |this, cx| {
            enum SaveOutcome {
                Cancelled,
                Saved,
                Failed,
            }
            let outcome = match dialog.await {
                Ok(Ok(None)) => SaveOutcome::Cancelled,
                Ok(Ok(Some(mut path))) => {
                    if path.extension().is_none() {
                        path.set_extension("zip");
                    }
                    let ok = cx
                        .background_executor()
                        .spawn(async move {
                            crate::settings_live::system::diagnostics::save_report_zip(
                                &path,
                                &zip_base64,
                            )
                            .is_ok()
                        })
                        .await;
                    if ok {
                        SaveOutcome::Saved
                    } else {
                        SaveOutcome::Failed
                    }
                }
                _ => SaveOutcome::Failed,
            };
            let _ = this.update(cx, |this, cx| {
                this.live_review.report_dialog_open.remove(&dialog_key);
                match outcome {
                    SaveOutcome::Cancelled => {
                        this.send_cancel_problem_report_save(
                            row_id, anchor, digest, save_token, cx,
                        );
                        cx.notify();
                    }
                    SaveOutcome::Failed => {
                        this.send_cancel_problem_report_save(
                            row_id,
                            anchor.clone(),
                            digest.clone(),
                            save_token,
                            cx,
                        );
                        this.live_review.errors.insert(
                            (row_id, anchor),
                            CardError {
                                digest,
                                code: "report_save_failed".into(),
                                decision: ReviewDecision::Confirm,
                            },
                        );
                        this.notice(
                            t.tr(
                                "Could not save the report. Choose a new .zip file.",
                                "无法保存报告，请选择一个新的 .zip 文件。",
                            ),
                            cx,
                        );
                        cx.notify();
                    }
                    SaveOutcome::Saved => {
                        let payload = json!({
                            "action": "completeProblemReportSave",
                            "anchor": anchor,
                            "digest": digest,
                            "saveToken": save_token,
                        });
                        if let Some(tok) = this.send_service("review", row_id, payload, cx) {
                            this.live_review.errors.remove(&(row_id, anchor.clone()));
                            this.live_review.report_save_in_flight.insert(
                                tok,
                                ReportSaveInFlight {
                                    row_id,
                                    anchor,
                                    digest,
                                },
                            );
                        } else {
                            this.live_review.errors.insert(
                                (row_id, anchor),
                                CardError {
                                    digest,
                                    code: "request_failed".into(),
                                    decision: ReviewDecision::Confirm,
                                },
                            );
                        }
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn open_bot_create_from_review(
        &mut self,
        prefill: ReviewBotCreatePrefill,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if prefill.session_id.trim().is_empty() || prefill.entry_id.trim().is_empty() {
            return;
        }
        self.cancel_live_review_html(cx);
        self.open_live_bot_create_prefilled(prefill.into_bots_prefill(), window, cx);
    }

    pub(crate) fn receive_review(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if token == 0
            && let Ok(ref value) = result
            && value["event"].as_str() == Some("decisionRenderRequest")
        {
            self.handle_live_decision_render_push(value, cx);
            return;
        }
        if id >= self.sessions.len() {
            return;
        }
        if let Some(link_req) = self.live_review.bot_link_in_flight.remove(&token) {
            if link_req.row_id == id {
                match result {
                    Ok(value) if value["ok"] == true && value["botLink"] == true => {
                        if let Some(open_mem) = value.get("openMemory").filter(|v| v.is_object()) {
                            if self.active == id {
                                let layer = open_mem["layer"].as_str().unwrap_or("");
                                let entry_id = open_mem["entryId"]
                                    .as_str()
                                    .filter(|s| !s.trim().is_empty())
                                    .map(str::to_owned);
                                match layer {
                                    "global" => {
                                        if let Some(eid) = entry_id {
                                            self.cancel_live_review_html(cx);
                                            self.open_live_memory_entry_by_id(
                                                crate::memory_live::MemoryScope::Global,
                                                eid,
                                                cx,
                                            );
                                        }
                                    }
                                    "project" => {
                                        if let (Some(project), Some(eid)) = (
                                            open_mem["project"]
                                                .as_str()
                                                .filter(|s| !s.trim().is_empty())
                                                .map(str::to_owned),
                                            entry_id,
                                        ) {
                                            self.cancel_live_review_html(cx);
                                            self.open_live_memory_entry_by_id(
                                                crate::memory_live::MemoryScope::Project {
                                                    project,
                                                },
                                                eid,
                                                cx,
                                            );
                                        }
                                    }
                                    "bot" => {
                                        if let Some(bot_id) = open_mem["botId"]
                                            .as_str()
                                            .filter(|s| !s.trim().is_empty())
                                            .map(str::to_owned)
                                        {
                                            self.cancel_live_review_html(cx);
                                            self.open_bot_memory_section(&bot_id, window, cx);
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            cx.notify();
                            return;
                        }
                        if let Some(raw_prefill) =
                            value.get("editBotCreate").filter(|v| !v.is_null())
                        {
                            if let Ok(prefill) = serde_json::from_value::<ReviewBotCreatePrefill>(
                                raw_prefill.clone(),
                            ) && self.active == id
                            {
                                self.open_bot_create_from_review(prefill, window, cx);
                            }
                            cx.notify();
                            return;
                        }
                        if let Some(revealed) = value["revealedFile"]
                            .as_str()
                            .filter(|s| !s.trim().is_empty())
                        {
                            let msg = if self.theme.zh {
                                format!("已在文件管理器中定位 {revealed}。")
                            } else {
                                format!("Revealed {revealed} in file manager.")
                            };
                            self.notice(msg, cx);
                            cx.notify();
                            return;
                        }
                        let open_space_path = value["openBotSpacePath"]
                            .as_str()
                            .filter(|s| !s.trim().is_empty())
                            .map(str::to_owned);
                        let open_session_id = value["openSessionId"]
                            .as_str()
                            .filter(|s| !s.trim().is_empty())
                            .map(str::to_owned);
                        let open_bot_id = value["openBotId"]
                            .as_str()
                            .filter(|s| !s.trim().is_empty())
                            .map(str::to_owned);
                        let copied = value["copied"] == true;
                        if copied {
                            self.notice(
                                self.theme
                                    .tr("Copied as your own session.", "已复制为你的普通会话。"),
                                cx,
                            );
                        }
                        if self.active == id {
                            if let Some(sid) = open_session_id {
                                self.cancel_live_review_html(cx);
                                if !self.open_live_bot_session_in_thread(&sid, window, cx) {
                                    if let Some(bot_id) = open_bot_id {
                                        self.navigate(crate::Page::Bots, window, cx);
                                        self.select_live_bot(bot_id, window, cx);
                                        self.notice(
                                            self.theme.tr(
                                                "Opened the Bot page; this work session is not in the sidebar yet.",
                                                "已跳转到 Bot 页面；该工作会话尚未加载到侧栏列表。",
                                            ),
                                            cx,
                                        );
                                    } else if !copied {
                                        self.notice(
                                            self.theme.tr(
                                                "This work session is not loaded in the sidebar yet.",
                                                "该工作会话尚未加载到侧栏列表中。",
                                            ),
                                            cx,
                                        );
                                    }
                                }
                            } else if let Some(bot_id) = open_bot_id {
                                self.cancel_live_review_html(cx);
                                if let Some(space_path) = open_space_path {
                                    self.open_live_bot_space_file(bot_id, space_path, window, cx);
                                } else {
                                    self.navigate(crate::Page::Bots, window, cx);
                                    self.select_live_bot(bot_id, window, cx);
                                }
                            }
                        }
                    }
                    Ok(_) => {
                        self.live_review.errors.insert(
                            (id, link_req.anchor),
                            CardError {
                                digest: link_req.digest,
                                code: "request_failed".into(),
                                decision: ReviewDecision::Open,
                            },
                        );
                    }
                    Err(code) => {
                        self.live_review.errors.insert(
                            (id, link_req.anchor),
                            CardError {
                                digest: link_req.digest,
                                code,
                                decision: ReviewDecision::Open,
                            },
                        );
                    }
                }
            }
            cx.notify();
            return;
        }
        if self.live_review.report_cancel_tokens.remove(&token) {
            return;
        }
        if let Some(save_req) = self.live_review.report_save_in_flight.remove(&token) {
            if save_req.row_id == id {
                let key = (id, save_req.anchor.clone());
                match result {
                    Ok(value)
                        if value["ok"] == true
                            && value["anchor"].as_str() == Some(save_req.anchor.as_str())
                            && value["digest"].as_str() == Some(save_req.digest.as_str()) =>
                    {
                        self.live_review.errors.remove(&key);
                        self.live_review.awaiting_sync.insert(
                            key,
                            AwaitingSync {
                                digest: save_req.digest,
                                decision: ReviewDecision::Confirm,
                            },
                        );
                        self.notice(
                            self.theme.tr("Report saved locally.", "报告已保存到本地。"),
                            cx,
                        );
                    }
                    Ok(_) => {
                        self.live_review.errors.insert(
                            key,
                            CardError {
                                digest: save_req.digest,
                                code: "conflict".into(),
                                decision: ReviewDecision::Confirm,
                            },
                        );
                    }
                    Err(code) => {
                        self.live_review.errors.insert(
                            key,
                            CardError {
                                digest: save_req.digest,
                                code,
                                decision: ReviewDecision::Confirm,
                            },
                        );
                    }
                }
            }
            cx.notify();
            return;
        }
        if self.live_review.html.take_cancel_token(token) {
            return;
        }
        if self.live_review.html.is_open_or_cancelled_token(token) {
            self.handle_open_html_response(id, token, result, cx);
            cx.notify();
            return;
        }
        if self.live_review.html.is_answer_token(token) {
            if let Some(ReviewDecision::Save) = self
                .live_review
                .apply_answer_html_response(id, token, result)
            {
                self.notice(
                    self.theme
                        .tr("Interactive card draft saved.", "交互卡片草稿已保存。"),
                    cx,
                );
            }
            cx.notify();
            return;
        }
        if let Some(media_key) = self.live_review.media_in_flight.remove(&token) {
            if media_key.row_id == id {
                match result {
                    Ok(value)
                        if value["ok"] == true
                            && value["media"] == true
                            && value["mimeType"].is_string()
                            && value["dataBase64"].is_string() =>
                    {
                        let mime = value["mimeType"].as_str().unwrap_or_default().to_owned();
                        let b64 = value["dataBase64"].as_str().unwrap_or_default().to_owned();
                        let bg_key = media_key.clone();
                        cx.spawn(async move |this, cx| {
                            let decoded = cx
                                .background_executor()
                                .spawn(async move { media::decode_decision_image(&mime, &b64) })
                                .await;
                            let _ = this.update(cx, |app, cx| {
                                let entry = match decoded {
                                    Some(image) => media::MediaEntry::Loaded(image),
                                    None => media::MediaEntry::Failed("decode_failed".into()),
                                };
                                app.live_review.decision_media.insert(bg_key, entry);
                                cx.notify();
                            });
                        })
                        .detach();
                    }
                    Ok(_) => {
                        self.live_review.decision_media.insert(
                            media_key,
                            media::MediaEntry::Failed("request_failed".into()),
                        );
                    }
                    Err(code) => {
                        self.live_review
                            .decision_media
                            .insert(media_key, media::MediaEntry::Failed(code));
                    }
                }
            }
            cx.notify();
            return;
        }
        if let Some(dec_html) = self.live_review.decision_html_in_flight.remove(&token) {
            if dec_html.row_id == id {
                match result {
                    Ok(value)
                        if value["ok"] == true
                            && value["decisionHtml"] == true
                            && value["document"].is_string()
                            && value["bridgeToken"].is_string() =>
                    {
                        let doc = value["document"].as_str().unwrap_or_default().to_owned();
                        let bridge = value["bridgeToken"].as_str().unwrap_or_default().to_owned();
                        let title = self
                            .theme
                            .tr("Kettu · Interactive card", "Kettu · 交互卡片");
                        match html_window::open(doc, bridge) {
                            Ok((guard, rx)) => {
                                guard.show(title.into(), self.theme, cx);
                                let task = cx.spawn(async move |view, cx| {
                                    while let Ok(result) = rx.recv().await {
                                        if let Ok(message) = &result
                                            && html_window::resize_height(message).is_some()
                                        {
                                            continue;
                                        }
                                        let _ = view.update(cx, |this, cx| {
                                            this.live_review.decision_html_guard = None;
                                            if let Err(code) = result {
                                                this.live_review.errors.insert(
                                                    (id, dec_html.anchor),
                                                    CardError {
                                                        digest: dec_html.digest,
                                                        code: code.to_owned(),
                                                        decision: ReviewDecision::Open,
                                                    },
                                                );
                                            }
                                            cx.notify();
                                        });
                                        break;
                                    }
                                });
                                self.live_review.decision_html_guard = Some((id, guard, task));
                            }
                            Err(code) => {
                                self.live_review.errors.insert(
                                    (id, dec_html.anchor),
                                    CardError {
                                        digest: dec_html.digest,
                                        code: code.to_owned(),
                                        decision: ReviewDecision::Open,
                                    },
                                );
                            }
                        }
                    }
                    Ok(_) => {
                        self.live_review.errors.insert(
                            (id, dec_html.anchor),
                            CardError {
                                digest: dec_html.digest,
                                code: "request_failed".into(),
                                decision: ReviewDecision::Open,
                            },
                        );
                    }
                    Err(code) => {
                        self.live_review.errors.insert(
                            (id, dec_html.anchor),
                            CardError {
                                digest: dec_html.digest,
                                code,
                                decision: ReviewDecision::Open,
                            },
                        );
                    }
                }
            }
            cx.notify();
            return;
        }
        if let Some(fa_op) = self.live_review.file_access_in_flight.remove(&token) {
            if fa_op.row_id == id {
                match result {
                    Ok(value) if value["ok"] == true => {
                        let msg = if fa_op.op == "openSettings" {
                            self.theme.tr(
                                "Opened macOS Privacy & Security settings. Return and click Check access after enabling.",
                                "已打开 macOS 隐私与安全性设置。开启后返回点击“检查权限”。",
                            )
                        } else {
                            self.theme.tr(
                                "Requested Kettu reopen to apply Full Disk Access.",
                                "已请求重新打开 Kettu 使完全磁盘访问权限生效。",
                            )
                        };
                        self.notice(msg, cx);
                    }
                    Ok(_) => {
                        self.live_review.errors.insert(
                            (id, fa_op.anchor),
                            CardError {
                                digest: fa_op.digest,
                                code: "request_failed".into(),
                                decision: ReviewDecision::Confirm,
                            },
                        );
                    }
                    Err(code) => {
                        self.live_review.errors.insert(
                            (id, fa_op.anchor),
                            CardError {
                                digest: fa_op.digest,
                                code,
                                decision: ReviewDecision::Confirm,
                            },
                        );
                    }
                }
            }
            cx.notify();
            return;
        }
        if self.live_review.is_preview_token(token) {
            if let PreviewOutcome::RetryBase { anchor, digest } =
                self.live_review.apply_preview_response(id, token, result)
            {
                self.request_genui_preview(id, anchor, digest, true, cx);
            }
            cx.notify();
            return;
        }
        match self.live_review.apply_response(id, token, result) {
            ApplyOutcome::OpenArtifact(artifact_id) if self.active == id => {
                self.cancel_live_review_html(cx);
                self.page = crate::Page::Artifacts;
                self.open_live_artifact(artifact_id, cx);
            }
            ApplyOutcome::ReportSent(report_id) => {
                let msg = match report_id {
                    Some(code) => {
                        if self.theme.zh {
                            format!("问题报告已发送 ({code})。")
                        } else {
                            format!("Problem report sent ({code}).")
                        }
                    }
                    None => self
                        .theme
                        .tr("Problem report sent.", "问题报告已发送。")
                        .to_owned(),
                };
                self.notice(msg, cx);
            }
            ApplyOutcome::ReportSaveRequired(save) => {
                self.save_problem_report_locally(*save, cx);
            }
            ApplyOutcome::OpenArtifact(_) | ApplyOutcome::None => {}
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(ch: char) -> String {
        std::iter::repeat_n(ch, 64).collect()
    }

    #[test]
    fn review_deserializes_decision_blocking_and_unknown_variants_safely() {
        let digest = hex('a');
        let raw = json!({
            "kind": "decision",
            "status": "pending",
            "digest": digest,
            "risk": "caution",
            "op": "swipe",
            "version": 2,
            "summary": "v2 · 2 options",
            "rows": [{ "label": "Version", "value": "v2" }],
            "options": [
                {
                    "id": "opt-a",
                    "letter": "A",
                    "label": "Editorial split",
                    "summary": "Left copy, right visual",
                    "then": "Apply split tokens",
                    "recommended": true,
                    "previewNote": "Image preview (720×480) — visual media not rendered inline"
                },
                {
                    "id": "opt-b",
                    "letter": "B",
                    "label": "Centered card",
                    "summary": "Compact CTA",
                    "then": "Keep layout",
                    "current": true,
                    "previewNote": "Interactive HTML preview — visual media not rendered inline"
                }
            ],
            "warning": "Visual media not rendered inline",
            "actions": [
                { "id": "pick", "style": "primary" },
                { "id": "revise", "style": "secondary" },
                { "id": "none", "style": "secondary" }
            ]
        });
        let parsed: Review = serde_json::from_value(raw).expect("valid decision review");
        assert_eq!(parsed.kind, ReviewKind::Decision);
        assert_eq!(parsed.status, ReviewStatus::Pending);
        assert_eq!(parsed.version, Some(2));
        assert_eq!(parsed.options.len(), 2);
        assert!(parsed.options[0].recommended);
        assert!(parsed.options[1].current);
        assert_eq!(parsed.actions.len(), 3);
        assert_eq!(parsed.actions[0].id, ReviewDecision::Pick);

        let blocking = json!({
            "kind": "ssh_exec",
            "status": "pending",
            "digest": hex('c'),
            "risk": "high",
            "actions": [{ "id": "stop", "style": "danger" }],
            "unsupported": "unsupported_kind"
        });
        let parsed_blocking: Review = serde_json::from_value(blocking).expect("valid blocking");
        assert_eq!(parsed_blocking.kind, ReviewKind::SshExec);
        assert_eq!(parsed_blocking.actions[0].id, ReviewDecision::Stop);

        let future = json!({
            "kind": "future_kind",
            "status": "future_status",
            "digest": hex('b'),
            "unsupported": "future_reason"
        });
        let parsed_future: Review = serde_json::from_value(future).expect("unknown variants");
        assert_eq!(parsed_future.kind, ReviewKind::Unknown);
        assert_eq!(parsed_future.status, ReviewStatus::Unknown);
        assert_eq!(parsed_future.unsupported, Some(ReviewUnsupported::Unknown));

        let bot_delivery: Review = serde_json::from_value(json!({
            "kind": "bot_delivery",
            "status": "pending",
            "digest": hex('d'),
            "risk": "caution",
            "op": "choose",
            "summary": "Fixed flaky test",
            "botDelivery": {
                "base": "main",
                "waits": true,
                "diffSummary": "+12 -3 · 2 files",
                "checks": [{ "name": "vitest", "ok": true, "count": 42 }],
                "checksMs": 3200,
                "steps": [{ "kind": "push", "state": "done" }, { "kind": "pr", "state": "failed", "pr": 88 }],
                "noRule": true,
                "stuckStep": "pr",
                "stuckFailed": true
            },
            "botLinks": [
                { "key": "open_session", "label": "Fix test", "meta": "Kettu", "kind": "session", "clickable": true }
            ],
            "actions": [
                { "id": "confirm", "style": "primary" },
                { "id": "use", "style": "secondary" },
                { "id": "decline", "style": "danger" }
            ]
        }))
        .expect("bot_delivery review");
        assert_eq!(bot_delivery.kind, ReviewKind::BotDelivery);
        assert_eq!(
            bot_delivery
                .bot_delivery
                .as_ref()
                .and_then(|d| d.base.as_deref()),
            Some("main")
        );
        assert_eq!(bot_delivery.bot_links.len(), 1);
        assert!(bot_delivery.bot_links[0].clickable);

        let bot_receipt: Review = serde_json::from_value(json!({
            "kind": "bot_receipt",
            "status": "info",
            "digest": hex('e'),
            "botLinks": [
                { "key": "job:0", "label": "Run audit", "meta": "Kettu · Mac", "status": "running", "kind": "session", "clickable": true }
            ]
        }))
        .expect("bot_receipt review");
        assert_eq!(bot_receipt.kind, ReviewKind::BotReceipt);
        assert_eq!(bot_receipt.bot_links[0].key, "job:0");

        let bot_notice: Review = serde_json::from_value(json!({
            "kind": "bot_notice",
            "status": "info",
            "digest": hex('f'),
            "op": "webhook"
        }))
        .expect("bot_notice review");
        assert_eq!(bot_notice.kind, ReviewKind::BotNotice);

        let handoff_result: Review = serde_json::from_value(json!({
            "kind": "bot_handoff_result",
            "status": "applied",
            "digest": hex('9'),
            "op": "completed",
            "botHandoffResult": {
                "botName": "Ops Bot",
                "title": "Check staging",
                "failed": false,
                "result": "All checks passed.",
                "tookMs": 12_400,
                "files": [
                    { "index": 0, "name": "report.md", "bytes": 2048, "isImage": false },
                    { "index": 1, "name": "chart.png", "bytes": 4096, "isImage": true }
                ]
            },
            "botLinks": [
                { "key": "open_bot", "label": "Ops Bot", "kind": "bot", "clickable": true }
            ]
        }))
        .expect("bot_handoff_result review");
        assert_eq!(handoff_result.kind, ReviewKind::BotHandoffResult);
        let hr = handoff_result
            .bot_handoff_result
            .as_ref()
            .expect("handoff result payload");
        assert_eq!(hr.bot_name, "Ops Bot");
        assert_eq!(hr.files.len(), 2);
        assert!(hr.files[1].is_image);

        let prefill: ReviewBotCreatePrefill = serde_json::from_value(json!({
            "sessionId": "sess-1",
            "entryId": "entry-1",
            "name": "Audit Bot",
            "handle": "audit",
            "description": "Audits PRs",
            "avatar": { "kind": "preset", "preset": "owl", "palette": "indigo" },
            "agentId": "codex",
            "model": "gpt-5",
            "effort": "high",
            "roleMarkdown": "# Audit\nCheck diffs",
            "grants": [
                { "kind": "project", "path": "/repo", "name": "Repo", "level": "read" },
                { "kind": "computer", "level": "commands" },
                { "kind": "folder", "hostId": "host_r", "hostName": "Mac", "path": "/tmp/logs", "name": "logs", "level": "write" },
                { "kind": "ssh", "serverId": "srv-1", "name": "Prod" },
                { "kind": "mcp_tool", "server": "linear", "tool": "list_issues" }
            ],
            "limits": { "maxConcurrent": 1, "maxDaily": 10 },
            "showWorkInProjects": true,
            "createdBy": {
                "kind": "bot",
                "at": 1700000000000u64,
                "botId": "bot-lead",
                "botName": "Lead Bot",
                "sessionId": "sess-1",
                "request": "Add an audit bot"
            }
        }))
        .expect("valid bot create prefill");
        let shared = prefill.into_bots_prefill();
        assert_eq!(shared.name, "Audit Bot");
        assert_eq!(shared.project_grants.len(), 1);
        assert_eq!(
            shared.computer_grant_level,
            Some(crate::bots_live::BotLevel::Commands)
        );
        assert_eq!(shared.remote_folder_grants.len(), 1);
        assert_eq!(shared.ssh_grants.len(), 1);
        assert_eq!(shared.mcp_tool_grants.len(), 1);
        assert_eq!(shared.show_work_in_projects, Some(true));
        let prop = shared.proposal.as_ref().expect("proposal attached");
        assert_eq!(prop.session_id, "sess-1");
        assert_eq!(prop.entry_id, "entry-1");
        assert_eq!(prop.host_id, None);
        let cb = shared.created_by.as_ref().expect("createdBy attached");
        assert_eq!(cb.kind, "bot");
        assert_eq!(cb.bot_id.as_deref(), Some("bot-lead"));

        let (draft, name, handle, desc, _mono, role) =
            crate::bots_live::form_draft_from_prefill(&shared, "claude".into());
        assert_eq!(name, "Audit Bot");
        assert_eq!(handle, "audit");
        assert_eq!(desc, "Audits PRs");
        assert_eq!(role, "# Audit\nCheck diffs");
        assert_eq!(draft.agent_id, "codex");
        assert!(draft.proposal.is_some());
        assert!(draft.created_by.is_some());
    }

    #[test]
    fn state_verifies_token_row_digest_and_clears_selection_on_answer() {
        let anchor = hex('1');
        let digest = hex('2');
        let mut state = State::default();

        state.selected_options.insert(
            (0, anchor.clone()),
            SelectedOption {
                digest: digest.clone(),
                option_id: "opt-a".into(),
            },
        );
        assert_eq!(
            state.selected_option_for(0, &anchor, &digest),
            Some("opt-a")
        );
        assert_eq!(state.selected_option_for(0, &anchor, &hex('9')), None);

        state.in_flight.insert(
            7,
            InFlight {
                row_id: 0,
                anchor: anchor.clone(),
                digest: digest.clone(),
                decision: ReviewDecision::Pick,
            },
        );

        // Wrong row id must not apply or clear selection.
        assert_eq!(
            state.apply_response(
                1,
                7,
                Ok(json!({
                    "ok": true,
                    "anchor": anchor,
                    "decision": "pick",
                    "digest": digest,
                }))
            ),
            ApplyOutcome::None
        );
        assert!(state.awaiting_for(0, &anchor, &digest).is_none());
        assert_eq!(
            state.selected_option_for(0, &anchor, &digest),
            Some("opt-a")
        );

        // Valid response marks awaiting_sync and clears selected option.
        state.in_flight.insert(
            8,
            InFlight {
                row_id: 0,
                anchor: anchor.clone(),
                digest: digest.clone(),
                decision: ReviewDecision::Pick,
            },
        );
        assert_eq!(
            state.apply_response(
                0,
                8,
                Ok(json!({
                    "ok": true,
                    "anchor": anchor,
                    "decision": "pick",
                    "digest": digest,
                }))
            ),
            ApplyOutcome::None
        );
        assert_eq!(
            state.awaiting_for(0, &anchor, &digest),
            Some(ReviewDecision::Pick)
        );
        assert_eq!(state.selected_option_for(0, &anchor, &digest), None);

        // Host failure records error bound to digest and clears awaiting_sync.
        state.in_flight.insert(
            9,
            InFlight {
                row_id: 0,
                anchor: anchor.clone(),
                digest: digest.clone(),
                decision: ReviewDecision::Undo,
            },
        );
        assert_eq!(
            state.apply_response(0, 9, Err("conflict".into())),
            ApplyOutcome::None
        );
        assert_eq!(state.awaiting_for(0, &anchor, &digest), None);
        let err = state
            .error_for(0, &anchor, &digest)
            .expect("recorded error");
        assert_eq!(err.code, "conflict");
        assert_eq!(err.decision, ReviewDecision::Undo);
        assert!(state.error_for(0, &anchor, &hex('3')).is_none());

        // Open artifact returns open_artifact_id only when ok and bound fields match.
        state.in_flight.insert(
            10,
            InFlight {
                row_id: 0,
                anchor: anchor.clone(),
                digest: digest.clone(),
                decision: ReviewDecision::Open,
            },
        );
        let opened = state.apply_response(
            0,
            10,
            Ok(json!({
                "ok": true,
                "anchor": anchor,
                "decision": "open",
                "digest": digest,
                "openArtifactId": "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3",
            })),
        );
        assert_eq!(
            opened,
            ApplyOutcome::OpenArtifact("art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3".into())
        );

        // Problem report save_required must NOT enter awaiting_sync until saved locally.
        let save_token = hex('5');
        state.in_flight.insert(
            13,
            InFlight {
                row_id: 0,
                anchor: anchor.clone(),
                digest: digest.clone(),
                decision: ReviewDecision::Confirm,
            },
        );
        assert_eq!(
            state.apply_response(
                0,
                13,
                Ok(json!({
                    "ok": true,
                    "anchor": anchor,
                    "decision": "confirm",
                    "digest": digest,
                    "reportOutcome": "save_required",
                    "saveToken": save_token,
                    "zipBase64": "UEsDBA==",
                    "fallbackReason": "signed_out",
                }))
            ),
            ApplyOutcome::ReportSaveRequired(Box::new(PendingReportSave {
                row_id: 0,
                anchor: anchor.clone(),
                digest: digest.clone(),
                save_token,
                zip_base64: "UEsDBA==".into(),
                fallback_reason: Some("signed_out".into()),
            }))
        );
        assert_eq!(state.awaiting_for(0, &anchor, &digest), None);

        let valid_target = CardTarget {
            session_ix: 0,
            anchor: anchor.clone(),
            digest: digest.clone(),
        };
        assert!(valid_target.is_valid(0));
        assert!(!valid_target.is_valid(1));
        assert!(
            !CardTarget {
                session_ix: 0,
                anchor: "short".into(),
                digest: digest.clone(),
            }
            .is_valid(0)
        );

        // Problem report sent marks awaiting_sync and validates report ID format.
        state.in_flight.insert(
            14,
            InFlight {
                row_id: 0,
                anchor: anchor.clone(),
                digest: digest.clone(),
                decision: ReviewDecision::Confirm,
            },
        );
        assert_eq!(
            state.apply_response(
                0,
                14,
                Ok(json!({
                    "ok": true,
                    "anchor": anchor,
                    "decision": "confirm",
                    "digest": digest,
                    "reportOutcome": "sent",
                    "reportId": "KR-7F3K2Q",
                }))
            ),
            ApplyOutcome::ReportSent(Some("KR-7F3K2Q".into()))
        );
        assert_eq!(
            state.awaiting_for(0, &anchor, &digest),
            Some(ReviewDecision::Confirm)
        );
    }

    #[test]
    fn genui_deserializes_and_helpers_enforce_bounds_and_draft_cleanup() {
        let raw = json!({
            "kind": "genui",
            "status": "pending",
            "digest": hex('e'),
            "risk": "caution",
            "op": "spec",
            "summary": "Waiting for response",
            "rows": [{ "label": "Budget", "value": "$120" }],
            "actions": [
                { "id": "save", "style": "secondary" },
                { "id": "submit", "style": "primary" },
                { "id": "dismiss", "style": "secondary" }
            ],
            "genui": {
                "mode": "spec",
                "interaction": "blocking",
                "canSave": true,
                "fields": [
                    {
                        "key": "env",
                        "kind": "select",
                        "label": "Environment",
                        "options": [
                            { "value": "staging", "label": "Staging", "description": "Safe test" },
                            { "value": "prod", "label": "Production" }
                        ],
                        "value": "staging"
                    },
                    {
                        "key": "replicas",
                        "kind": "slider",
                        "label": "Replicas",
                        "min": 1,
                        "max": 4,
                        "step": 1,
                        "unit": "pods",
                        "value": 2
                    },
                    {
                        "key": "flags",
                        "kind": "checkbox_group",
                        "label": "Checks",
                        "options": [
                            { "value": "lint", "label": "Lint" },
                            { "value": "test", "label": "Tests" }
                        ],
                        "value": ["lint"]
                    }
                ],
                "submitActions": [
                    { "actionId": "apply", "label": "Apply plan", "variant": "primary" }
                ]
            }
        });

        let parsed: Review = serde_json::from_value(raw).expect("valid genui review");
        assert_eq!(parsed.kind, ReviewKind::Genui);
        let card = parsed.genui.as_ref().expect("genui payload");
        assert_eq!(card.mode, genui::GenUiMode::Spec);
        assert_eq!(card.interaction, genui::GenUiInteraction::Blocking);
        assert!(card.can_save);
        assert_eq!(card.fields.len(), 3);
        assert_eq!(card.submit_actions.len(), 1);

        let replicas = &card.fields[1];
        let bumped = genui::step_number(replicas, &replicas.value, 1).expect("bumped");
        assert_eq!(bumped.as_i64(), Some(3));
        let capped = genui::step_number(
            replicas,
            &GenUiValue::Number(serde_json::Number::from(4)),
            1,
        )
        .expect("capped");
        assert_eq!(capped.as_i64(), Some(4));
        assert_eq!(
            genui::format_field_answer(replicas, &GenUiValue::Number(bumped), false),
            "3 pods"
        );

        let toggled = genui::toggle_list_value(&card.fields[2].value, "test");
        assert_eq!(toggled, vec!["lint".to_owned(), "test".to_owned()]);
        let removed = genui::toggle_list_value(&GenUiValue::List(toggled), "lint");
        assert_eq!(removed, vec!["test".to_owned()]);

        let anchor = hex('a');
        let digest = hex('e');
        let mut state = State::default();
        state.genui_drafts.insert(
            (0, anchor.clone()),
            GenUiDraft {
                digest: digest.clone(),
                values: HashMap::from([("env".into(), GenUiValue::String("prod".into()))]),
                inputs: HashMap::new(),
                input_subs: HashMap::new(),
                dirty: true,
            },
        );
        assert!(state.genui_draft_for(0, &anchor, &digest).is_some());
        assert!(state.genui_draft_for(0, &anchor, &hex('f')).is_none());

        // Host error keeps draft intact so editable state is never lost.
        state.in_flight.insert(
            11,
            InFlight {
                row_id: 0,
                anchor: anchor.clone(),
                digest: digest.clone(),
                decision: ReviewDecision::Save,
            },
        );
        assert_eq!(
            state.apply_response(0, 11, Err("session_busy".into())),
            ApplyOutcome::None
        );
        assert!(state.genui_draft_for(0, &anchor, &digest).is_some());

        // Successful host reply clears local draft and awaits updated thread snapshot.
        state.in_flight.insert(
            12,
            InFlight {
                row_id: 0,
                anchor: anchor.clone(),
                digest: digest.clone(),
                decision: ReviewDecision::Submit,
            },
        );
        assert_eq!(
            state.apply_response(
                0,
                12,
                Ok(json!({
                    "ok": true,
                    "anchor": anchor,
                    "decision": "submit",
                    "digest": digest,
                }))
            ),
            ApplyOutcome::None
        );
        assert!(state.genui_draft_for(0, &anchor, &digest).is_none());
        assert_eq!(
            state.awaiting_for(0, &anchor, &digest),
            Some(ReviewDecision::Submit)
        );
    }

    #[test]
    fn genui_table_and_chart_deserialize_filter_sort_select_and_scale() {
        let raw = json!({
            "kind": "genui",
            "status": "pending",
            "digest": hex('d'),
            "risk": "caution",
            "op": "spec",
            "actions": [
                { "id": "save", "style": "secondary" },
                { "id": "submit", "style": "primary" },
                { "id": "dismiss", "style": "secondary" }
            ],
            "genui": {
                "mode": "spec",
                "interaction": "blocking",
                "canSave": true,
                "fields": [],
                "tables": [
                    {
                        "id": "svc_tbl",
                        "title": "Services",
                        "columns": [
                            { "key": "name", "label": "Service", "sortable": true },
                            { "key": "ms", "label": "Latency", "numeric": true, "sortable": true }
                        ],
                        "rows": [
                            { "id": "r1", "cells": { "name": "Node 10", "ms": 42.5, "env": "eu" } },
                            { "id": "r2", "cells": { "name": "Node 2", "ms": 12.0, "env": "us" } },
                            { "id": "r3", "cells": { "name": "Node 1", "ms": 99.0, "env": "eu" } }
                        ],
                        "searchable": true,
                        "filters": [
                            { "label": "EU", "key": "env", "value": "eu" }
                        ],
                        "selectable": "multi",
                        "bindSelection": "picked",
                        "defaultSort": { "key": "ms", "desc": true },
                        "value": []
                    }
                ],
                "charts": [
                    {
                        "id": "lat_chart",
                        "title": "Delta",
                        "chartType": "bar",
                        "unit": "ms",
                        "data": [
                            { "label": "Mon", "value": -5, "tone": "ok", "note": "Faster" },
                            { "label": "Tue", "value": 18, "tone": "fox", "note": "Spike" }
                        ],
                        "bindSelected": "day",
                        "value": ""
                    }
                ],
                "submitActions": [
                    {
                        "actionId": "apply",
                        "label": "Apply",
                        "variant": "primary",
                        "disabled": true,
                        "disabledWhen": { "key": "picked", "truthy": false }
                    }
                ]
            }
        });

        let parsed: Review = serde_json::from_value(raw).expect("valid table+chart genui");
        let card = parsed.genui.as_ref().expect("genui payload");
        assert_eq!(card.tables.len(), 1);
        assert_eq!(card.charts.len(), 1);
        let table = &card.tables[0];
        let chart = &card.charts[0];
        let submit = &card.submit_actions[0];

        // Initial submit is disabled because picked is empty.
        assert!(genui::is_submit_action_disabled_opt(
            submit, card, None, None
        ));

        // Filter + numeric sort + natural string sort.
        let eu_desc = genui_table::filter_and_sort_rows(table, Some(0), "", Some("ms"), true);
        let eu_ids: Vec<&str> = eu_desc.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(eu_ids, vec!["r3", "r1"]);

        let natural_asc = genui_table::filter_and_sort_rows(table, None, "", Some("name"), false);
        let nat_ids: Vec<&str> = natural_asc.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(nat_ids, vec!["r3", "r2", "r1"]);

        let searched = genui_table::filter_and_sort_rows(table, None, "node 2", None, false);
        assert_eq!(searched.len(), 1);
        assert_eq!(searched[0].id, "r2");

        // Single & multi selection + select-all visible preserving hidden selections.
        assert_eq!(
            genui_table::toggle_table_row_value(genui::GenUiTableSelectable::Single, &[], "r1"),
            GenUiValue::String("r1".into())
        );
        assert_eq!(
            genui_table::toggle_table_row_value(
                genui::GenUiTableSelectable::Single,
                &["r1".into()],
                "r1"
            ),
            GenUiValue::String(String::new())
        );
        let added =
            genui_table::toggle_all_visible_rows(&["r2".into()], &["r3".into(), "r1".into()]);
        assert_eq!(added, vec!["r2", "r3", "r1"]);
        let removed_visible =
            genui_table::toggle_all_visible_rows(&added, &["r3".into(), "r1".into()]);
        assert_eq!(removed_visible, vec!["r2"]);

        // Chart scale (mixed negative + positive, all-zero) and selection toggle.
        let scale = genui_chart::compute_chart_scale(&[-5.0, 18.0]);
        assert!(scale.has_negative && scale.has_positive);
        assert_eq!(scale.domain_min, -5.0);
        assert_eq!(scale.domain_max, 18.0);
        assert_eq!(scale.span, 23.0);

        let zero_scale = genui_chart::compute_chart_scale(&[0.0, 0.0]);
        assert!(!zero_scale.has_negative && !zero_scale.has_positive);
        assert_eq!(zero_scale.domain_max, 1.0);

        assert_eq!(genui_chart::toggle_chart_label(None, "Tue"), "Tue");
        assert_eq!(genui_chart::toggle_chart_label(Some("Tue"), "Tue"), "");

        // Draft updates enable submit button and populate human-readable answer summaries.
        let draft = GenUiDraft {
            digest: hex('d'),
            values: HashMap::from([
                ("picked".into(), GenUiValue::List(vec!["r2".into()])),
                ("day".into(), GenUiValue::String("Tue".into())),
            ]),
            inputs: HashMap::new(),
            input_subs: HashMap::new(),
            dirty: true,
        };
        assert!(!genui::is_submit_action_disabled_opt(
            submit,
            card,
            Some(&draft),
            None
        ));
        assert_eq!(
            genui_table::format_table_answer(table, Some(&draft), false),
            "Node 2"
        );
        assert_eq!(
            genui_chart::format_chart_answer(chart, Some(&draft), false),
            "Tue (18ms)"
        );
    }

    #[test]
    fn genui_tabs_scope_and_preview_overlay_preserve_drafts_and_enforce_stale_guards() {
        let anchor = hex('b');
        let digest = hex('c');
        let raw = json!({
            "kind": "genui",
            "status": "pending",
            "digest": digest,
            "risk": "caution",
            "op": "spec",
            "actions": [
                { "id": "save", "style": "secondary" },
                { "id": "submit", "style": "primary" },
                { "id": "dismiss", "style": "secondary" }
            ],
            "genui": {
                "mode": "spec",
                "interaction": "blocking",
                "subtitle": "Total 2 pods",
                "canSave": true,
                "tabGroups": [
                    {
                        "id": "main_tabs",
                        "defaultTab": "targets",
                        "tabs": [
                            { "id": "general", "label": "General" },
                            { "id": "targets", "label": "Targets" }
                        ]
                    }
                ],
                "infoRows": [
                    {
                        "label": "Effective pods",
                        "value": "2 pods",
                        "tabScope": [{ "groupId": "main_tabs", "tabId": "general" }]
                    }
                ],
                "fields": [
                    {
                        "key": "ha",
                        "kind": "switch",
                        "label": "Failover",
                        "value": false,
                        "tabScope": [{ "groupId": "main_tabs", "tabId": "general" }]
                    }
                ],
                "submitActions": [
                    {
                        "actionId": "apply_general",
                        "label": "Apply general",
                        "variant": "primary",
                        "tabScope": [{ "groupId": "main_tabs", "tabId": "general" }]
                    },
                    {
                        "actionId": "submit_all",
                        "label": "Submit all",
                        "variant": "primary"
                    }
                ]
            }
        });

        let parsed: Review = serde_json::from_value(raw).expect("valid tabbed genui");
        let card = parsed.genui.as_ref().expect("genui");
        let mut state = State::default();

        // Default tab follows spec defaultTab ("targets"), so general-scoped button is inactive
        // while footer button (empty tab_scope) remains active.
        assert_eq!(
            genui::active_tab_for(&card.tab_groups[0], &state, 0, &anchor),
            Some("targets")
        );
        assert!(!genui::is_scope_active(
            card,
            &card.submit_actions[0].tab_scope,
            &state,
            0,
            &anchor
        ));
        assert!(genui::is_scope_active(
            card,
            &card.submit_actions[1].tab_scope,
            &state,
            0,
            &anchor
        ));

        // Switching tab activates general scope while leaving local draft intact.
        state.genui_drafts.insert(
            (0, anchor.clone()),
            GenUiDraft {
                digest: digest.clone(),
                values: HashMap::from([("ha".into(), GenUiValue::Bool(true))]),
                inputs: HashMap::new(),
                input_subs: HashMap::new(),
                dirty: true,
            },
        );
        state
            .active_tabs
            .insert((0, anchor.clone(), "main_tabs".into()), "general".into());
        assert!(genui::is_scope_active(
            card,
            &card.submit_actions[0].tab_scope,
            &state,
            0,
            &anchor
        ));
        assert!(state.genui_draft_for(0, &anchor, &digest).is_some());

        // Preview response updates overlay when latest token + digest match, ignores stale token.
        state.latest_preview_token.insert((0, anchor.clone()), 21);
        state.preview_in_flight.insert(
            20,
            PreviewInFlight {
                row_id: 0,
                anchor: anchor.clone(),
                digest: digest.clone(),
                fallback_retry: false,
            },
        );
        state.preview_in_flight.insert(
            21,
            PreviewInFlight {
                row_id: 0,
                anchor: anchor.clone(),
                digest: digest.clone(),
                fallback_retry: false,
            },
        );
        let stale = state.apply_preview_response(
            0,
            20,
            Ok(json!({
                "ok": true,
                "preview": true,
                "anchor": anchor,
                "digest": digest,
                "genui": { "mode": "spec", "interaction": "blocking", "subtitle": "Stale" }
            })),
        );
        assert_eq!(stale, PreviewOutcome::Handled);
        assert!(state.genui_preview_for(0, &anchor, &digest).is_none());

        let fresh = state.apply_preview_response(
            0,
            21,
            Ok(json!({
                "ok": true,
                "preview": true,
                "anchor": anchor,
                "digest": digest,
                "genui": {
                    "mode": "spec",
                    "interaction": "blocking",
                    "subtitle": "Total 4 pods",
                    "canSave": true,
                    "infoRows": [{ "label": "Effective pods", "value": "4 pods" }]
                }
            })),
        );
        assert_eq!(fresh, PreviewOutcome::Handled);
        let overlay = state
            .genui_preview_for(0, &anchor, &digest)
            .expect("preview overlay installed");
        assert_eq!(overlay.subtitle.as_deref(), Some("Total 4 pods"));
        assert_eq!(overlay.info_rows[0].value, "4 pods");
        assert!(state.genui_preview_for(0, &anchor, &hex('9')).is_none());

        // unexpected_field on first preview requests a single base-only retry.
        state.latest_preview_token.insert((0, anchor.clone()), 22);
        state.preview_in_flight.insert(
            22,
            PreviewInFlight {
                row_id: 0,
                anchor: anchor.clone(),
                digest: digest.clone(),
                fallback_retry: false,
            },
        );
        assert_eq!(
            state.apply_preview_response(0, 22, Err("unexpected_field".into())),
            PreviewOutcome::RetryBase {
                anchor: anchor.clone(),
                digest: digest.clone(),
            }
        );

        // Conflict error clears stale preview overlay and records visible error.
        state.latest_preview_token.insert((0, anchor.clone()), 23);
        state.preview_in_flight.insert(
            23,
            PreviewInFlight {
                row_id: 0,
                anchor: anchor.clone(),
                digest: digest.clone(),
                fallback_retry: true,
            },
        );
        assert_eq!(
            state.apply_preview_response(0, 23, Err("conflict".into())),
            PreviewOutcome::Handled
        );
        assert!(state.genui_preview_for(0, &anchor, &digest).is_none());
        assert_eq!(
            state
                .error_for(0, &anchor, &digest)
                .map(|e| e.code.as_str()),
            Some("conflict")
        );
    }

    #[test]
    fn html_answer_state_enforces_token_digest_and_remote_workspace_reset() {
        let anchor = hex('4');
        let digest = hex('5');
        let target = html::HtmlTarget {
            row_id: 0,
            anchor: anchor.clone(),
            digest: digest.clone(),
        };
        let mut state = State::default();

        // Save response succeeds without permanently locking card into awaiting_sync.
        state
            .html
            .begin_answering(30, target.clone(), ReviewDecision::Save);
        assert_eq!(
            state.apply_answer_html_response(
                0,
                30,
                Ok(json!({
                    "ok": true,
                    "anchor": anchor,
                    "digest": digest,
                    "decision": "save",
                }))
            ),
            Some(ReviewDecision::Save)
        );
        assert!(state.awaiting_for(0, &anchor, &digest).is_none());
        assert!(state.error_for(0, &anchor, &digest).is_none());

        // Submit response with mismatched decision records visible conflict error.
        state
            .html
            .begin_answering(31, target.clone(), ReviewDecision::Submit);
        assert_eq!(
            state.apply_answer_html_response(
                0,
                31,
                Ok(json!({
                    "ok": true,
                    "anchor": anchor,
                    "digest": digest,
                    "decision": "dismiss",
                }))
            ),
            None
        );
        assert_eq!(
            state
                .error_for(0, &anchor, &digest)
                .map(|e| e.code.as_str()),
            Some("conflict")
        );

        // Valid submit response clears prior error and marks awaiting_sync.
        state
            .html
            .begin_answering(32, target.clone(), ReviewDecision::Submit);
        assert_eq!(
            state.apply_answer_html_response(
                0,
                32,
                Ok(json!({
                    "ok": true,
                    "anchor": anchor,
                    "digest": digest,
                    "decision": "submit",
                }))
            ),
            Some(ReviewDecision::Submit)
        );
        assert!(state.error_for(0, &anchor, &digest).is_none());
        assert_eq!(
            state.awaiting_for(0, &anchor, &digest),
            Some(ReviewDecision::Submit)
        );

        // Switching to remote workspace clears any active HTML state immediately.
        state
            .html
            .begin_answering(33, target, ReviewDecision::Dismiss);
        assert_eq!(
            state.html_view_for(0, &anchor, &digest),
            Some(html::HtmlCardView::Answering(ReviewDecision::Dismiss))
        );
        state.set_remote_workspace(true);
        assert!(state.is_remote_workspace());
        assert!(state.html_view_for(0, &anchor, &digest).is_none());
    }

    #[test]
    fn decision_default_selection_prefers_user_then_recommended_then_first() {
        let anchor = hex('7');
        let digest = hex('8');
        let review: Review = serde_json::from_value(json!({
            "kind": "decision",
            "status": "pending",
            "digest": digest,
            "options": [
                { "id": "opt-a", "letter": "A", "label": "Alpha", "summary": "First" },
                { "id": "opt-b", "letter": "B", "label": "Beta", "summary": "Second", "recommended": true }
            ]
        }))
        .expect("decision review");

        let mut state = State::default();
        assert_eq!(
            state.effective_selected_option(0, Some(&anchor), &review),
            Some("opt-b")
        );

        state.selected_options.insert(
            (0, anchor.clone()),
            SelectedOption {
                digest: digest.clone(),
                option_id: "opt-a".into(),
            },
        );
        assert_eq!(
            state.effective_selected_option(0, Some(&anchor), &review),
            Some("opt-a")
        );

        // Stale selection for a different digest falls back to recommended option.
        state.selected_options.insert(
            (0, anchor.clone()),
            SelectedOption {
                digest: hex('9'),
                option_id: "opt-a".into(),
            },
        );
        assert_eq!(
            state.effective_selected_option(0, Some(&anchor), &review),
            Some("opt-b")
        );

        // Without any recommended flag, falls back to first option.
        let no_rec: Review = serde_json::from_value(json!({
            "kind": "decision",
            "status": "pending",
            "digest": digest,
            "options": [
                { "id": "opt-a", "letter": "A", "label": "Alpha", "summary": "First" },
                { "id": "opt-b", "letter": "B", "label": "Beta", "summary": "Second" }
            ]
        }))
        .expect("decision review without recommended");
        assert_eq!(
            state.effective_selected_option(0, Some(&anchor), &no_rec),
            Some("opt-a")
        );
    }
}
