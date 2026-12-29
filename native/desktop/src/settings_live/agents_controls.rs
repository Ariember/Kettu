//! Live wire models and request/response state for extended Settings > Agents controls:
//! proxy status/test, credential recovery, shared account checks, native providers,
//! reset credits, Claude/Codebuddy settings, single-model pinning, agent ordering,
//! session listing, and report drafting.
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use gpui::{AppContext as _, Context, Entity, PathPromptOptions, Subscription, Window};
use gpui_component::input::{InputEvent, InputState, TextareaState};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Page, Theme, Workbench,
    actions::Overlay,
    catalog::{InstalledFilter, MarketSpace, MarketSubView},
    settings::SectionId,
    settings_live::LiveSettingsLimit,
};

use super::{LiveAgentsOverview, localize_agent_error};

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveProxyHealth {
    pub(crate) state: String,
    pub(crate) proxy_url: Option<String>,
    pub(crate) source: Option<String>,
    pub(crate) scope: Option<String>,
    #[serde(default)]
    pub(crate) affected_agents: Vec<String>,
    pub(crate) error_code: Option<String>,
    #[serde(default)]
    pub(crate) checked_at: i64,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveProxyTestResult {
    pub(crate) status: String,
    pub(crate) proxy_url: Option<String>,
    pub(crate) source: Option<String>,
    pub(crate) latency_ms: Option<u64>,
    pub(crate) error_code: Option<String>,
    pub(crate) issue: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum LiveProxyTestOutcome {
    Testing,
    Result(LiveProxyTestResult),
    Error(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct LiveProxyTestState {
    pub(crate) reset_key: String,
    pub(crate) outcome: LiveProxyTestOutcome,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LivePlanResetCredit {
    pub(crate) id: String,
    pub(crate) until: Option<i64>,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LivePlanResets {
    pub(crate) count: usize,
    pub(crate) each: Option<Vec<LivePlanResetCredit>>,
    #[serde(default)]
    pub(crate) observed_at: i64,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveProviderBalance {
    pub(crate) label: String,
    pub(crate) amount: f64,
    pub(crate) currency: String,
    pub(crate) expires_at: Option<i64>,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveAgentBalance {
    pub(crate) state: String,
    #[serde(default)]
    pub(crate) balances: Vec<LiveProviderBalance>,
    #[serde(default)]
    pub(crate) observed_at: i64,
    pub(crate) error: Option<String>,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveAgentProviderMethod {
    #[serde(rename = "type")]
    pub(crate) kind: String,
    pub(crate) label: String,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveAgentProviderAccount {
    pub(crate) id: Option<String>,
    pub(crate) label: String,
    pub(crate) method: String,
    #[serde(default)]
    pub(crate) needs_auth: bool,
    #[serde(default)]
    pub(crate) active: bool,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveAgentProviderUsage {
    pub(crate) state: String,
    #[serde(default)]
    pub(crate) limits: Vec<LiveSettingsLimit>,
    #[serde(default)]
    pub(crate) balances: Vec<LiveProviderBalance>,
    #[serde(default)]
    pub(crate) observed_at: i64,
    pub(crate) error: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveAgentProvider {
    pub(crate) id: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) methods: Vec<LiveAgentProviderMethod>,
    #[serde(default)]
    pub(crate) accounts: Vec<LiveAgentProviderAccount>,
    #[serde(default)]
    pub(crate) can_set_key: bool,
    pub(crate) login_key: Option<String>,
    pub(crate) usage: Option<LiveAgentProviderUsage>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveAgentModelProvider {
    pub(crate) id: String,
    pub(crate) models: usize,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveHarnessCapability {
    pub(crate) id: String,
    pub(crate) status: String,
    #[serde(default)]
    pub(crate) gap_reason: Option<String>,
    #[serde(default)]
    pub(crate) note: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveHarnessCapabilitySummary {
    pub(crate) supported: usize,
    pub(crate) partial: usize,
    pub(crate) unavailable: usize,
    pub(crate) total: usize,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveAgentPanel {
    pub(crate) agent_id: String,
    #[serde(default)]
    pub(crate) config_created: bool,
    pub(crate) config_folder: Option<String>,
    pub(crate) gateway: Option<LiveGateway>,
    #[serde(default)]
    pub(crate) credential_expired: bool,
    #[serde(default)]
    pub(crate) can_clear_credentials: bool,
    #[serde(default)]
    pub(crate) shares_sign_in: bool,
    #[serde(default)]
    pub(crate) takes_claude_settings: bool,
    #[serde(default)]
    pub(crate) takes_codebuddy_settings: bool,
    #[serde(default)]
    pub(crate) can_list_sessions: bool,
    #[serde(default)]
    pub(crate) proxy_affected: bool,
    pub(crate) proxy_health: Option<LiveProxyHealth>,
    pub(crate) providers: Option<Vec<LiveAgentProvider>>,
    pub(crate) model_providers: Option<Vec<LiveAgentModelProvider>>,
    pub(crate) resets: Option<LivePlanResets>,
    pub(crate) resets_error: Option<String>,
    pub(crate) balance: Option<LiveAgentBalance>,
    #[serde(default)]
    pub(crate) capabilities: Vec<LiveHarnessCapability>,
    #[serde(default)]
    pub(crate) capabilities_summary: Option<LiveHarnessCapabilitySummary>,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveClaudeCompactRow {
    pub(crate) model: String,
    pub(crate) name: Option<String>,
    pub(crate) window: Option<u64>,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveClaudeSettings {
    pub(crate) agent_id: String,
    pub(crate) status: String,
    pub(crate) prompt_cache_ttl: Option<String>,
    pub(crate) default_window: Option<u64>,
    #[serde(default)]
    pub(crate) compact: Vec<LiveClaudeCompactRow>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum LiveClaudeSettingsLoad {
    Loading,
    Ready(LiveClaudeSettings),
    Unsupported,
    Failed(String),
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveCodebuddySettings {
    pub(crate) agent_id: String,
    pub(crate) status: String,
    pub(crate) site: String,
    pub(crate) other_site: Option<String>,
    #[serde(default)]
    pub(crate) shell_overrides: Vec<String>,
    #[serde(default)]
    pub(crate) key_only: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum LiveCodebuddySettingsLoad {
    Loading,
    Ready(LiveCodebuddySettings),
    Unsupported,
    Failed(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum LiveSharedAccountState {
    Checking,
    Detected(String),
    Clear,
    Error(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct LiveSpendResetDialog {
    pub(crate) agent_id: String,
    pub(crate) account_label: String,
    pub(crate) credits: Vec<LivePlanResetCredit>,
    pub(crate) selected_credit_id: String,
    pub(crate) request_id: String,
    pub(crate) busy: bool,
    pub(crate) error: Option<String>,
}

pub(crate) struct LiveProviderKeyDraft {
    pub(crate) agent_id: String,
    pub(crate) provider_id: String,
    pub(crate) provider_name: String,
    pub(crate) input: Entity<InputState>,
    pub(crate) error: Option<String>,
    _watch: Subscription,
}

pub(crate) struct LiveAgentEnvDraft {
    pub(crate) input: Entity<InputState>,
    _watch: Subscription,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveImportableSession {
    pub(crate) session_id: String,
    pub(crate) title: String,
    pub(crate) updated_at: Option<String>,
    pub(crate) cwd: Option<String>,
    pub(crate) message_count: Option<u64>,
    #[serde(default)]
    pub(crate) imported: bool,
    #[serde(default)]
    pub(crate) held: bool,
    pub(crate) model: Option<String>,
    pub(crate) first_prompt: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveAgentSessionsPage {
    pub(crate) agent_id: String,
    #[serde(default)]
    pub(crate) sessions: Vec<LiveImportableSession>,
    pub(crate) next_cursor: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum LiveAgentSessionsLoad {
    Loading,
    Ready(LiveAgentSessionsPage),
    Unsupported,
    Failed(String),
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveDraftReport {
    pub(crate) draft: Option<String>,
    pub(crate) agent: Option<String>,
    pub(crate) fallback_from: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum LiveDraftReportLoad {
    Loading,
    Ready(LiveDraftReport),
    Failed(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct LiveDraftReportContext {
    pub(crate) origin: Option<String>,
    pub(crate) session_id: Option<String>,
    pub(crate) agent_id: Option<String>,
    pub(crate) agent_name: Option<String>,
    pub(crate) error: Option<String>,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveHarnessProgram {
    pub(crate) harness_id: String,
    pub(crate) command: Option<String>,
    #[serde(default)]
    pub(crate) on_path: bool,
    #[serde(default)]
    pub(crate) can_choose: bool,
    #[serde(default)]
    pub(crate) custom_program: bool,
    #[serde(default)]
    pub(crate) kettu_copy: bool,
    pub(crate) path: Option<String>,
    pub(crate) override_path: Option<String>,
    pub(crate) moved_to: Option<String>,
    pub(crate) found_path: Option<String>,
    pub(crate) missing_path: Option<String>,
    pub(crate) version: Option<String>,
    pub(crate) method: Option<String>,
    pub(crate) env_variable: Option<String>,
    pub(crate) problem_kind: Option<String>,
    pub(crate) problem_reason: Option<String>,
    pub(crate) unused_command: Option<String>,
    pub(crate) unused_version: Option<String>,
    pub(crate) unused_why_kind: Option<String>,
    pub(crate) unused_why_detail: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveGateway {
    pub(crate) address: String,
    pub(crate) file: Option<String>,
    pub(crate) checked_at: Option<i64>,
    pub(crate) trouble: Option<String>,
    pub(crate) revision: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GatewayModels {
    #[serde(default)]
    pub(crate) refresh_failed: bool,
    pub(crate) models: Vec<GatewayModel>,
    pub(crate) new_models: crate::providers_live::NewModelsPolicy,
}

#[derive(Deserialize)]
pub(crate) struct GatewayModel {
    pub(crate) maker: String,
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) enabled: bool,
    pub(crate) context: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AgentModelRow {
    pub(crate) no_levels: bool,
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) model_id: String,
    pub(crate) compact_key: Option<String>,
    pub(crate) source_id: String,
    pub(crate) source: String,
    pub(crate) upstream: String,
    pub(crate) context: String,
    pub(crate) efforts: Vec<crate::settings_live::LiveSettingsChoice>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ModelReadings {
    pub(crate) signed_out: bool,
    pub(crate) default_model: Option<String>,
    pub(crate) readings: HashMap<String, ModelQuota>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ModelQuota {
    pub(crate) exhausted: bool,
    pub(crate) resets_at: Option<i64>,
    pub(crate) left: Option<f64>,
}

#[derive(Deserialize)]
pub(crate) struct VerifyAccount {
    pub(crate) verify: bool,
    pub(crate) help: bool,
    pub(crate) fallback: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AgentModelRows {
    pub(crate) rows: Vec<AgentModelRow>,
    pub(crate) verify_account: Option<VerifyAccount>,
    #[serde(default)]
    pub(crate) stored_mode_danger: bool,
    #[serde(default)]
    pub(crate) implicit_models: Vec<String>,
    pub(crate) aliases: HashMap<String, String>,
    pub(crate) official_disabled: bool,
    pub(crate) cleared: Vec<crate::settings_live::LiveSettingsChoice>,
    pub(crate) observed_at: Option<i64>,
    pub(crate) withheld: bool,
    pub(crate) writes: bool,
    pub(crate) refresh: Option<String>,
    pub(crate) quotas: HashMap<String, ModelReadings>,
}

impl AgentModelRows {
    pub(crate) fn shown<'a>(&'a self, value: &'a str) -> &'a str {
        self.aliases.get(value).map_or(value, String::as_str)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DshPlugin {
    pub(crate) name: Option<String>,
    pub(crate) title: Option<String>,
    pub(crate) version: Option<String>,
    pub(crate) description: Option<String>,
    pub(crate) client_ui: bool,
    pub(crate) status: Option<String>,
    #[serde(default)]
    pub(crate) profiles: Vec<String>,
}

#[derive(Deserialize)]
pub(crate) struct DshWarning {
    pub(crate) plugin: Option<String>,
    pub(crate) message: Option<String>,
    pub(crate) kind: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DshDiagnostics {
    pub(crate) profile: String,
    pub(crate) supports_presets: bool,
    pub(crate) profile_exists: bool,
    pub(crate) active: Vec<DshPlugin>,
    pub(crate) others: Vec<DshPlugin>,
    pub(crate) warnings: Vec<DshWarning>,
}

#[derive(Default)]
pub(crate) struct AgentPageState {
    verify_token: Option<(u32, String)>,
    last_limit_error: Option<String>,
    observed: Option<i64>,
    pub(crate) panel_failed: Option<String>,
    pub(crate) role_menu_open: bool,
    pub(crate) role_provider: Option<String>,
    role_key: Option<(usize, Option<u64>, Vec<crate::roles_live::RoleSuggests>)>,
    role_token: Option<u32>,
    pub(crate) role_lines: Vec<Option<String>>,
    pub(crate) role_failed: bool,
    pub(crate) visible_models: usize,
    pub(crate) provider_limit: Option<(String, crate::providers_live::ModelFilter, usize)>,
    pub(crate) sync_pages: Option<(String, [usize; 2])>,
    pub(crate) models: Option<AgentModelRows>,
    pub(crate) model_error: Option<String>,
    model_key: Option<(String, usize, Option<u64>)>,
    model_token: Option<(u32, String, &'static str)>,
    pub(crate) gateway: Option<GatewayModels>,
    pub(crate) gateway_error: Option<String>,
    pub(crate) gateway_closed: bool,
    pub(crate) gateway_limit: usize,
    gateway_key: Option<(String, usize, u64)>,
    gateway_token: Option<(u32, String, &'static str)>,
    pub(crate) dsh: Option<DshDiagnostics>,
    pub(crate) dsh_error: Option<String>,
    pub(crate) dsh_key: Option<(usize, String)>,
    pub(crate) dsh_token: Option<u32>,
    pub(crate) trash_folder: bool,
    pub(crate) remove_error: Option<String>,
    pub(crate) remove_fallback: bool,
    pub(crate) remove_token: Option<(u32, String, bool, usize)>,
}

impl AgentPageState {
    pub(crate) fn opening_verification(&self) -> bool {
        self.verify_token.is_some()
    }

    pub(crate) fn models_for(&self, id: &str) -> Option<&AgentModelRows> {
        self.model_key
            .as_ref()
            .filter(|(agent, _, _)| agent == id)?;
        self.models.as_ref()
    }

    pub(crate) fn reading_models(&self, id: &str) -> bool {
        self.model_token
            .as_ref()
            .is_some_and(|(_, agent, _)| agent == id)
    }

    pub(crate) fn gateway_busy(&self) -> bool {
        self.gateway_token.is_some()
    }

    pub(crate) fn viewing_gateway(&self, id: &str) -> bool {
        self.gateway_key
            .as_ref()
            .is_some_and(|(agent, _, _)| agent == id)
    }

    pub(crate) fn clear_removal(&mut self) {
        self.trash_folder = false;
        self.remove_error = None;
        self.remove_fallback = false;
    }
}

#[derive(Default)]
pub(crate) struct LiveAgentControlsState {
    pub(crate) page: AgentPageState,
    pub(crate) proxy_health: Option<LiveProxyHealth>,
    pub(crate) proxy_status_token: Option<u32>,
    pub(crate) proxy_test: HashMap<String, LiveProxyTestState>,
    pub(crate) proxy_test_token: Option<(u32, String, String)>,
    pub(crate) panels: HashMap<String, LiveAgentPanel>,
    pub(crate) panel_token: Option<(u32, String)>,
    pub(crate) clear_credentials_token: Option<(u32, String)>,
    pub(crate) credentials_cleared_for: Option<String>,
    pub(crate) post_clear_terminal: Option<(String, String)>,
    pub(crate) shared_account: HashMap<String, LiveSharedAccountState>,
    pub(crate) shared_account_token: Option<(u32, String, bool)>,
    pub(crate) provider_action_token: Option<(u32, String, String)>,
    pub(crate) provider_action_error: HashMap<String, String>,
    pub(crate) provider_key_draft: Option<LiveProviderKeyDraft>,
    pub(crate) spend_reset: Option<LiveSpendResetDialog>,
    pub(crate) spend_reset_token: Option<(u32, String)>,
    pub(crate) claude_settings: HashMap<String, LiveClaudeSettingsLoad>,
    pub(crate) claude_settings_token: Option<(u32, String)>,
    pub(crate) claude_saving: Option<(u32, String)>,
    pub(crate) claude_error: HashMap<String, String>,
    pub(crate) codebuddy_settings: HashMap<String, LiveCodebuddySettingsLoad>,
    pub(crate) codebuddy_settings_token: Option<(u32, String)>,
    pub(crate) codebuddy_saving: Option<(u32, String)>,
    pub(crate) codebuddy_error: HashMap<String, String>,
    pub(crate) sessions: HashMap<String, LiveAgentSessionsLoad>,
    pub(crate) sessions_all_folders: HashMap<String, bool>,
    pub(crate) sessions_token: Option<(u32, String)>,
    pub(crate) sessions_loading_more: Option<(u32, String)>,
    pub(crate) draft_report: Option<LiveDraftReportLoad>,
    pub(crate) draft_report_token: Option<u32>,
    pub(crate) draft_report_panel_open: bool,
    pub(crate) draft_report_context: Option<LiveDraftReportContext>,
    pub(crate) draft_report_input: Option<Entity<TextareaState>>,
    pub(crate) draft_report_observe: Option<Subscription>,
    pub(crate) draft_report_pending_fill: Option<String>,
    pub(crate) draft_report_user_edited: bool,
    pub(crate) draft_report_applied: Option<String>,
    pub(crate) reveal_place_token: Option<u32>,
    pub(crate) expanded_official_account: Option<String>,
    pub(crate) env_drafts: HashMap<(String, String), LiveAgentEnvDraft>,
    pub(crate) env_saving: Option<(u32, String, String)>,
    pub(crate) env_errors: HashMap<(String, String), String>,
    pub(crate) capabilities_collapsed: HashSet<String>,
    pub(crate) custom_model_adding_for: Option<String>,
    pub(crate) custom_model_input: Option<Entity<InputState>>,
    pub(crate) custom_model_watch: Option<Subscription>,
    pub(crate) custom_model_error: Option<String>,
    pub(crate) agent_programs: HashMap<String, LiveHarnessProgram>,
    pub(crate) agent_program_queued: RefCell<Option<String>>,
    pub(crate) agent_program_token: Option<(u32, String)>,
    pub(crate) agent_binary_saving: Option<(u32, String, &'static str)>,
    pub(crate) agent_binary_dialog: Option<(String, usize)>,
    pub(crate) agent_binary_error: HashMap<String, String>,
    pub(crate) preview_custom_programs: HashMap<String, String>,
}

impl LiveAgentControlsState {
    pub(crate) fn clear(&mut self) {
        self.page = AgentPageState::default();
        self.proxy_health = None;
        self.proxy_status_token = None;
        self.proxy_test.clear();
        self.proxy_test_token = None;
        self.panels.clear();
        self.panel_token = None;
        self.clear_credentials_token = None;
        self.credentials_cleared_for = None;
        self.post_clear_terminal = None;
        self.shared_account.clear();
        self.shared_account_token = None;
        self.provider_action_token = None;
        self.provider_action_error.clear();
        self.provider_key_draft = None;
        self.spend_reset = None;
        self.spend_reset_token = None;
        self.claude_settings.clear();
        self.claude_settings_token = None;
        self.claude_saving = None;
        self.claude_error.clear();
        self.codebuddy_settings.clear();
        self.codebuddy_settings_token = None;
        self.codebuddy_saving = None;
        self.codebuddy_error.clear();
        self.sessions.clear();
        self.sessions_all_folders.clear();
        self.sessions_token = None;
        self.sessions_loading_more = None;
        self.draft_report = None;
        self.draft_report_token = None;
        self.draft_report_panel_open = false;
        self.draft_report_context = None;
        self.draft_report_input = None;
        self.draft_report_observe = None;
        self.draft_report_pending_fill = None;
        self.draft_report_user_edited = false;
        self.draft_report_applied = None;
        self.reveal_place_token = None;
        self.expanded_official_account = None;
        self.env_drafts.clear();
        self.env_saving = None;
        self.env_errors.clear();
        self.capabilities_collapsed.clear();
        self.custom_model_adding_for = None;
        self.custom_model_input = None;
        self.custom_model_watch = None;
        self.custom_model_error = None;
        self.agent_programs.clear();
        *self.agent_program_queued.borrow_mut() = None;
        self.agent_program_token = None;
        self.agent_binary_saving = None;
        self.agent_binary_dialog = None;
        self.agent_binary_error.clear();
    }

    /// Drops transient detail-page drafts (including masked secret inputs) when leaving an agent.
    pub(crate) fn clear_agent_detail_ephemeral(&mut self) {
        self.page.clear_removal();
        self.page.visible_models = 0;
        self.page.panel_failed = None;
        self.expanded_official_account = None;
        self.env_drafts.clear();
        self.env_errors.clear();
        self.custom_model_adding_for = None;
        self.custom_model_input = None;
        self.custom_model_watch = None;
        self.custom_model_error = None;
    }

    pub(crate) fn binary_busy_for(&self, harness_id: &str) -> bool {
        self.agent_binary_saving
            .as_ref()
            .is_some_and(|(_, id, _)| id == harness_id)
            || self
                .agent_binary_dialog
                .as_ref()
                .is_some_and(|(id, _)| id == harness_id)
    }

    pub(crate) fn finish_binary_dialog(&mut self, harness_id: &str, epoch: usize) -> bool {
        self.agent_binary_dialog
            .take_if(|(id, ep)| id == harness_id && *ep == epoch)
            .is_some()
    }

    pub(crate) fn merge_sessions_page(
        &mut self,
        agent_id: String,
        mut page: LiveAgentSessionsPage,
        append: bool,
    ) {
        if append
            && let Some(LiveAgentSessionsLoad::Ready(existing)) = self.sessions.get_mut(&agent_id)
        {
            for item in page.sessions.drain(..) {
                if !existing
                    .sessions
                    .iter()
                    .any(|cur| cur.session_id == item.session_id)
                {
                    existing.sessions.push(item);
                }
            }
            existing.next_cursor = page.next_cursor;
            return;
        }
        self.sessions
            .insert(agent_id, LiveAgentSessionsLoad::Ready(page));
    }

    pub(crate) fn take_draft_fill(&mut self, current_value: &str) -> Option<String> {
        let pending = self.draft_report_pending_fill.take()?;
        if self.draft_report_user_edited {
            return None;
        }
        if current_value.trim().is_empty()
            || self.draft_report_applied.as_deref() == Some(current_value)
        {
            self.draft_report_applied = Some(pending.clone());
            Some(pending)
        } else {
            self.draft_report_user_edited = true;
            None
        }
    }

    pub(crate) fn proxy_test_for(
        &self,
        key: &str,
        reset_key: &str,
    ) -> Option<&LiveProxyTestOutcome> {
        self.proxy_test
            .get(key)
            .filter(|state| state.reset_key == reset_key)
            .map(|state| &state.outcome)
    }

    pub(crate) fn begin_spend_reset(
        &mut self,
        agent_id: String,
        account_label: String,
        credits: Vec<LivePlanResetCredit>,
    ) -> bool {
        let Some(first) = credits.first() else {
            return false;
        };
        let selected_credit_id = first.id.clone();
        self.spend_reset = Some(LiveSpendResetDialog {
            agent_id,
            account_label,
            credits,
            selected_credit_id,
            request_id: generate_request_id(),
            busy: false,
            error: None,
        });
        true
    }
}

pub(crate) fn generate_request_id() -> String {
    let a = fastrand::u32(..);
    let b = fastrand::u16(..);
    let c = (fastrand::u16(..) & 0x0fff) | 0x4000;
    let d = (fastrand::u16(..) & 0x3fff) | 0x8000;
    let e = fastrand::u64(..) & 0x0000_ffff_ffff_ffff;
    format!("{a:08x}-{b:04x}-{c:04x}-{d:04x}-{e:012x}")
}

pub(crate) fn proxy_error_reason(code: Option<&str>, t: Theme) -> &'static str {
    match code {
        Some("ECONNREFUSED") => t.tr("connection refused", "连接被拒绝"),
        Some("ETIMEDOUT") => t.tr("timed out", "连接超时"),
        Some("ENOTFOUND" | "EAI_AGAIN") => t.tr("host not found", "无法解析主机名"),
        Some("EHOSTUNREACH" | "ENETUNREACH") => t.tr("network unreachable", "网络不可达"),
        _ => t.tr("unreachable", "无法连接"),
    }
}

pub(crate) fn spend_reset_notice(code: &str, account: &str, t: Theme) -> String {
    match code {
        "reset" => {
            if t.zh {
                format!("已为 {account} 重置限额窗口。")
            } else {
                format!("Reset limit windows for {account}.")
            }
        }
        "nothing_to_reset" => t
            .tr(
                "No limit window needed resetting; credit was not spent.",
                "当前没有需要重置的窗口，未消耗重置额度。",
            )
            .to_owned(),
        "no_credit" => t
            .tr(
                "No reset credits remain for this account.",
                "该账号已没有可用的重置额度。",
            )
            .to_owned(),
        "already_redeemed" => t
            .tr(
                "That reset credit was already used.",
                "该重置额度已被使用。",
            )
            .to_owned(),
        _ => t
            .tr("Could not use reset credit.", "未能使用重置额度。")
            .to_owned(),
    }
}

impl Workbench {
    pub(crate) fn read_role_models(&mut self, force: bool, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let page = &mut self.live_settings.agents_extra.controls.page;
        let epoch = self.settings.scroll_epoch;
        let revision = self.live_providers.snapshot.as_ref().map(|s| s.revision);
        if !force
            && page.role_key.as_ref().is_some_and(|(e, rev, prev)| {
                *e == epoch
                    && *rev == revision
                    && prev.iter().eq(self
                        .live_roles
                        .user_roles()
                        .chain(self.live_roles.plugin_roles())
                        .map(|role| &role.suggests))
            })
        {
            return;
        }
        let roles: Vec<_> = self
            .live_roles
            .user_roles()
            .chain(self.live_roles.plugin_roles())
            .map(|role| role.suggests.clone())
            .collect();
        let values: Vec<_> = roles
            .iter()
            .map(|s| {
                [
                    s.agent.as_deref().unwrap_or_default(),
                    s.model.as_deref().unwrap_or_default(),
                    s.effort.as_deref().unwrap_or_default(),
                ]
            })
            .collect();
        let payload = values
            .iter()
            .any(|r| !r[1].is_empty())
            .then(|| json!({"action": "agentPage", "op": "roleModels", "roles": values}));
        page.role_key = Some((epoch, revision, roles));
        page.role_token = None;
        page.role_lines.clear();
        page.role_failed = false;
        if let Some(payload) = payload {
            let token = self.send_service("settings", self.active, payload, cx);
            let page = &mut self.live_settings.agents_extra.controls.page;
            page.role_token = token;
            page.role_failed = token.is_none();
        }
    }

    pub(crate) fn read_agent_models(
        &mut self,
        agent_id: &str,
        op: &'static str,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || agent_id.is_empty() {
            return;
        }
        let revision = self.live_providers.snapshot.as_ref().map(|s| s.revision);
        let key = (agent_id.to_owned(), self.settings.scroll_epoch, revision);
        let agents = self
            .live_settings
            .agents_overview
            .as_ref()
            .map_or(&[][..], |view| view.agents.as_slice());
        let observed = agents.iter().filter_map(|agent| agent.observed_at).max();
        let error = agents
            .iter()
            .find(|agent| agent.id == agent_id)
            .and_then(|agent| agent.limits_error.as_deref());
        let page = &mut self.live_settings.agents_extra.controls.page;
        if page.model_key.as_ref() == Some(&key)
            && ((op == "models"
                && page.last_limit_error.as_deref() == error
                && page.observed == observed)
                || page
                    .model_token
                    .as_ref()
                    .is_some_and(|(_, _, current)| *current != "models"))
        {
            return;
        }
        if page
            .model_key
            .as_ref()
            .is_none_or(|(id, _, _)| id != agent_id)
        {
            page.models = None;
            page.visible_models = 0;
        }
        page.model_key = Some(key);
        page.last_limit_error = error.map(str::to_owned);
        page.observed = observed;
        let data = json!({"action": "agentPage", "op": op, "agentId": agent_id});
        let token = self.send_service("settings", self.active, data, cx);
        let page = &mut self.live_settings.agents_extra.controls.page;
        page.model_token = token.map(|token| (token, agent_id.to_owned(), op));
        page.model_error = token
            .is_none()
            .then(|| self.theme.setting("agents.models.readFailed").into());
        cx.notify();
    }

    pub(crate) fn open_limit_verification(&mut self, id: &str, link: &str, cx: &mut Context<Self>) {
        if self.live.is_none()
            || self
                .live_settings
                .agents_extra
                .controls
                .page
                .opening_verification()
        {
            return;
        }
        let data = json!({"action":"agentPage", "agentId": id, "op":"verifyAccount", "link": link});
        if let Some(token) = self.send_service("settings", self.active, data, cx) {
            self.live_settings.agents_extra.controls.page.verify_token =
                Some((token, id.to_owned()));
        } else {
            self.notice(localize_agent_error("request_failed", None, self.theme), cx);
        }
        cx.notify();
    }

    pub(crate) fn ensure_agent_gateway(&mut self, id: &str, cx: &mut Context<Self>) {
        let controls = &mut self.live_settings.agents_extra.controls;
        let Some(gateway) = controls
            .panels
            .get(id)
            .and_then(|panel| panel.gateway.as_ref())
        else {
            return;
        };
        let key = (id.to_owned(), self.settings.scroll_epoch, gateway.revision);
        if controls.page.gateway_key.as_ref() == Some(&key)
            || (controls.page.viewing_gateway(id) && controls.page.gateway_busy())
        {
            return;
        }
        let read_only = controls
            .page
            .gateway_key
            .as_ref()
            .is_some_and(|(current, epoch, _)| current == id && *epoch == key.1);
        if !controls.page.viewing_gateway(id) {
            controls.page.gateway_closed = false;
            controls.page.gateway = None;
            controls.page.gateway_limit = 40;
        }
        controls.page.gateway_key = Some(key);
        self.request_gateway(
            id,
            if read_only { "readGateway" } else { "gateway" },
            json!({}),
            cx,
        );
    }

    pub(crate) fn request_gateway(
        &mut self,
        id: &str,
        op: &'static str,
        mut data: Value,
        cx: &mut Context<Self>,
    ) {
        let page = &self.live_settings.agents_extra.controls.page;
        if self.live.is_none()
            || !page.viewing_gateway(id)
            || (page.gateway_busy() && op != "gateway")
        {
            return;
        }
        data["action"] = json!("agentPage");
        data["op"] = json!(op);
        data["agentId"] = json!(id);
        let token = self.send_service("settings", self.active, data, cx);
        let page = &mut self.live_settings.agents_extra.controls.page;
        page.gateway_token = token.map(|token| (token, id.to_owned(), op));
        page.gateway_error = token
            .is_none()
            .then(|| self.theme.setting("agents.models.readFailed").into());
        cx.notify();
    }

    pub(crate) fn load_dsh_diagnostics(&mut self, version: String, cx: &mut Context<Self>) {
        if self.live.is_none()
            || self
                .live_settings
                .agents_extra
                .controls
                .page
                .dsh_token
                .is_some()
        {
            return;
        }
        let token = self.send_service(
            "settings",
            self.active,
            json!({"action":"agentPage", "op":"dsh", "agentId":"deepseek"}),
            cx,
        );
        let page = &mut self.live_settings.agents_extra.controls.page;
        page.dsh_key = Some((self.settings.scroll_epoch, version));
        page.dsh_token = token;
        page.dsh_error = token.is_none().then(|| {
            self.theme
                .setting("harnesses.deepseek.unavailableBody")
                .into()
        });
        cx.notify();
    }

    pub(crate) fn request_agent_removal(
        &mut self,
        id: &str,
        trash: bool,
        permanent: bool,
        cx: &mut Context<Self>,
    ) {
        let controls = &self.live_settings.agents_extra.controls;
        let created = controls
            .panels
            .get(id)
            .is_some_and(|panel| panel.config_created);
        let fallback = controls.page.remove_fallback;
        if self.live.is_none()
            || !self.settings.confirm_remove_agent
            || controls.page.remove_token.is_some()
            || (trash && !created)
            || (permanent && !(trash && fallback))
        {
            return;
        }
        let mut payload = json!({"action": "agentRemove", "agentId": id});
        if trash {
            payload["trashFolder"] = json!(true);
        }
        if permanent {
            payload["permanent"] = json!(true);
        }
        let token = self.send_service("settings", self.active, payload, cx);
        let page = &mut self.live_settings.agents_extra.controls.page;
        page.remove_token = token.map(|token| {
            (
                token,
                id.to_owned(),
                created && (trash || fallback),
                self.settings.scroll_epoch,
            )
        });
        page.remove_error = token
            .is_none()
            .then(|| localize_agent_error("request_failed", Some("remove"), self.theme));
        cx.notify();
    }

    fn receive_agent_page(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let page = &mut self.live_settings.agents_extra.controls.page;
        let data = result.as_ref().ok();
        let failure = result
            .as_ref()
            .err()
            .map_or("request_failed", String::as_str);
        if let Some((_, id)) = page.verify_token.take_if(|(seq, _)| *seq == token) {
            if !data.is_some_and(|v| v["agentId"] == id && v["opened"] == true) {
                self.notice(localize_agent_error(failure, None, self.theme), cx);
            }
        } else if page.role_token == Some(token) {
            page.role_token = None;
            if let Some(lines) =
                data.and_then(|v| serde_json::from_value::<Vec<Option<String>>>(v.clone()).ok())
                && page
                    .role_key
                    .as_ref()
                    .is_some_and(|(_, _, roles)| roles.len() == lines.len())
            {
                page.role_lines = lines;
            } else {
                page.role_failed = true;
            }
        } else if let Some((_, id, op)) = page.model_token.take_if(|(seq, _, _)| *seq == token) {
            if let Some(rows) = data
                .filter(|data| data["agentId"] == id)
                .and_then(|data| serde_json::from_value::<AgentModelRows>(data.clone()).ok())
            {
                page.models = Some(rows);
                page.model_error = None;
                if op != "models" {
                    self.refresh_live_agents_overview(cx);
                }
            } else {
                page.model_error = Some(self.theme.setting("agents.models.readFailed").into());
            }
        } else if let Some((_, id, op)) = page.gateway_token.take_if(|(seq, _, _)| *seq == token) {
            if let Some(list) = data
                .filter(|data| data["agentId"] == id)
                .and_then(|data| serde_json::from_value::<GatewayModels>(data.clone()).ok())
            {
                page.gateway_error = list
                    .refresh_failed
                    .then(|| self.theme.setting("agents.models.readFailed").into());
                page.gateway = Some(list);
                page.model_key = None;
                if op != "readGateway" {
                    self.load_live_agent_panel(&id, cx);
                }
                if !matches!(op, "gateway" | "readGateway") {
                    self.refresh_live_agents_overview(cx);
                }
            } else {
                page.gateway_error =
                    Some(localize_agent_error(failure, Some("gateway"), self.theme));
            }
        } else if page.dsh_token == Some(token) {
            page.dsh_token = None;
            page.dsh = data
                .filter(|data| data["agentId"] == "deepseek")
                .and_then(|data| serde_json::from_value(data["diagnostics"].clone()).ok());
            page.dsh_error = page.dsh.is_none().then(|| {
                self.theme
                    .setting("harnesses.deepseek.unavailableBody")
                    .into()
            });
        } else if let Some((_, id, fallback, epoch)) =
            page.remove_token.take_if(|(seq, _, _, _)| *seq == token)
        {
            let same = self.settings.scroll_epoch == epoch
                && matches!(
                    &self.settings.subpage, Some(crate::settings::SubPage::AgentDetail(agent)) if *agent == id
                );
            if let Some(overview) =
                data.and_then(|v| serde_json::from_value::<LiveAgentsOverview>(v.clone()).ok())
            {
                self.live_settings.agents_overview = Some(overview);
                self.live_settings.agents_overview_failed = false;
                page.clear_removal();
                self.live_settings.agents_extra.controls.panels.remove(&id);
                if same {
                    self.settings.confirm_remove_agent = false;
                    self.settings.subpage = None;
                    self.settings.scroll_epoch += 1;
                }
            } else {
                let message = localize_agent_error(failure, Some("remove"), self.theme);
                if same {
                    page.remove_fallback = fallback && failure == "agent_trash_failed";
                    page.remove_error = Some(message);
                    self.settings.confirm_remove_agent = page.remove_fallback;
                } else {
                    self.notice(message, cx);
                }
            }
        } else {
            return false;
        }
        cx.notify();
        true
    }

    pub(crate) fn load_live_proxy_status(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || self
                .live_settings
                .agents_extra
                .controls
                .proxy_status_token
                .is_some()
        {
            return;
        }
        let payload = json!({"action": "proxyStatus"});
        if let Some(token) = self.send_service("settings", self.active, payload, cx) {
            self.live_settings.agents_extra.controls.proxy_status_token = Some(token);
        }
    }

    pub(crate) fn test_live_proxy(
        &mut self,
        slot_key: String,
        reset_key: String,
        agent_id: Option<&str>,
        url: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() {
            return;
        }
        let mut payload = json!({"action": "proxyTest"});
        if let Some(id) = agent_id {
            payload["agentId"] = json!(id);
        }
        if let Some(raw) = url {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                payload["url"] = json!(trimmed);
            }
        }
        self.live_settings.agents_extra.controls.proxy_test.insert(
            slot_key.clone(),
            LiveProxyTestState {
                reset_key: reset_key.clone(),
                outcome: LiveProxyTestOutcome::Testing,
            },
        );
        if let Some(token) = self.send_service("settings", self.active, payload, cx) {
            self.live_settings.agents_extra.controls.proxy_test_token =
                Some((token, slot_key, reset_key));
        } else {
            self.live_settings.agents_extra.controls.proxy_test.insert(
                slot_key,
                LiveProxyTestState {
                    reset_key,
                    outcome: LiveProxyTestOutcome::Error(localize_agent_error(
                        "request_failed",
                        Some("proxyTest"),
                        self.theme,
                    )),
                },
            );
        }
        cx.notify();
    }

    pub(crate) fn load_live_agent_panel(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        if self.live.is_none()
            || self
                .live_settings
                .agents_extra
                .controls
                .panel_token
                .as_ref()
                .is_some_and(|(_, id)| id == agent_id)
        {
            return;
        }
        let payload = json!({"action": "agentPanel", "agentId": agent_id});
        self.live_settings.agents_extra.controls.page.panel_failed = None;
        if let Some(token) = self.send_service("settings", self.active, payload, cx) {
            self.live_settings.agents_extra.controls.panel_token =
                Some((token, agent_id.to_owned()));
        } else {
            self.live_settings.agents_extra.controls.page.panel_failed = Some(agent_id.to_owned());
        }
    }

    pub(crate) fn clear_live_agent_credentials(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        if self.live.is_none()
            || self
                .live_settings
                .agents_extra
                .controls
                .clear_credentials_token
                .is_some()
        {
            return;
        }
        let payload = json!({"action": "agentClearCredentials", "agentId": agent_id});
        if let Some(token) = self.send_service("settings", self.active, payload, cx) {
            self.live_settings
                .agents_extra
                .controls
                .clear_credentials_token = Some((token, agent_id.to_owned()));
            cx.notify();
        } else {
            self.notice(
                localize_agent_error("request_failed", Some("clearCredentials"), self.theme),
                cx,
            );
        }
    }

    pub(crate) fn check_live_shared_account(
        &mut self,
        agent_id: &str,
        accept: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || self
                .live_settings
                .agents_extra
                .controls
                .shared_account_token
                .is_some()
        {
            return;
        }
        let mut payload = json!({"action": "agentCheckSharedAccount", "agentId": agent_id});
        if let Some(account) = accept {
            payload["accept"] = json!(account);
        }
        self.live_settings
            .agents_extra
            .controls
            .shared_account
            .insert(agent_id.to_owned(), LiveSharedAccountState::Checking);
        if let Some(token) = self.send_service("settings", self.active, payload, cx) {
            self.live_settings
                .agents_extra
                .controls
                .shared_account_token = Some((token, agent_id.to_owned(), accept.is_some()));
        } else {
            let msg =
                localize_agent_error("request_failed", Some("checkSharedAccount"), self.theme);
            self.live_settings
                .agents_extra
                .controls
                .shared_account
                .insert(agent_id.to_owned(), LiveSharedAccountState::Error(msg));
        }
        cx.notify();
    }

    pub(crate) fn run_live_provider_action(
        &mut self,
        agent_id: &str,
        provider_id: &str,
        op: &'static str,
        credential_id: Option<&str>,
        key: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || self
                .live_settings
                .agents_extra
                .controls
                .provider_action_token
                .is_some()
        {
            return;
        }
        let mut payload = json!({
            "action": "agentProviderAction",
            "agentId": agent_id,
            "providerId": provider_id,
            "op": op,
        });
        if let Some(cid) = credential_id {
            payload["credentialId"] = json!(cid);
        }
        if let Some(secret) = key {
            payload["key"] = json!(secret);
        }
        self.live_settings
            .agents_extra
            .controls
            .provider_action_error
            .remove(agent_id);
        if let Some(token) = self.send_service("settings", self.active, payload, cx) {
            self.live_settings
                .agents_extra
                .controls
                .provider_action_token = Some((token, agent_id.to_owned(), provider_id.to_owned()));
        } else {
            let msg = localize_agent_error("request_failed", Some("providerAction"), self.theme);
            self.live_settings
                .agents_extra
                .controls
                .provider_action_error
                .insert(agent_id.to_owned(), msg);
        }
        cx.notify();
    }

    pub(crate) fn open_live_provider_sign_in(
        &mut self,
        agent_id: &str,
        _provider_id: &str,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() {
            return;
        }
        // Uses the real GPUI sign-in terminal pipeline (`live-terminal.ts` ->
        // `resolveTerminalSignIn`, which verifies provider HMAC keys directly on the host).
        self.open_agent_login_terminal(agent_id, key, window, cx);
    }

    pub(crate) fn copy_live_provider_sign_in(
        &mut self,
        agent_id: &str,
        key: &str,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || self.live_settings.agents_action_token.is_some() {
            return;
        }
        self.run_live_agent_action_for(
            "copySignIn",
            Some(agent_id.to_owned()),
            json!({
                "action": "agentCopySignIn",
                "agentId": agent_id,
                "key": key,
                "confirmed": true
            }),
            cx,
        );
    }

    pub(crate) fn open_provider_key_draft(
        &mut self,
        agent_id: &str,
        provider_id: &str,
        provider_name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let placeholder = self.theme.tr("API key", "API 密钥").to_owned();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(placeholder)
                .validate(|val, _| val.encode_utf16().count() <= 4096)
        });
        let sub_agent = agent_id.to_owned();
        let sub_provider = provider_id.to_owned();
        let watch = cx.subscribe_in(
            &input,
            window,
            move |this, field, event: &InputEvent, _, cx| {
                if field.read(cx).is_composing() {
                    return;
                }
                match event {
                    InputEvent::Change => {
                        if let Some(draft) = this
                            .live_settings
                            .agents_extra
                            .controls
                            .provider_key_draft
                            .as_mut()
                        {
                            draft.error = None;
                        }
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => {
                        let key = field.read(cx).value().trim().to_owned();
                        if !key.is_empty() {
                            this.run_live_provider_action(
                                &sub_agent,
                                &sub_provider,
                                "set-key",
                                None,
                                Some(&key),
                                cx,
                            );
                        }
                    }
                    _ => {}
                }
            },
        );
        input.update(cx, |s, cx| s.focus(window, cx));
        self.live_settings.agents_extra.controls.provider_key_draft = Some(LiveProviderKeyDraft {
            agent_id: agent_id.to_owned(),
            provider_id: provider_id.to_owned(),
            provider_name: provider_name.to_owned(),
            input,
            error: None,
            _watch: watch,
        });
        cx.notify();
    }

    pub(crate) fn confirm_live_spend_reset(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || self
                .live_settings
                .agents_extra
                .controls
                .spend_reset_token
                .is_some()
        {
            return;
        }
        let Some(dialog) = self
            .live_settings
            .agents_extra
            .controls
            .spend_reset
            .as_mut()
        else {
            return;
        };
        if dialog.busy {
            return;
        }
        dialog.busy = true;
        dialog.error = None;
        let agent_id = dialog.agent_id.clone();
        let payload = json!({
            "action": "agentSpendReset",
            "agentId": dialog.agent_id,
            "creditId": dialog.selected_credit_id,
            "requestId": dialog.request_id,
            "confirmed": true
        });
        if let Some(token) = self.send_service("settings", self.active, payload, cx) {
            self.live_settings.agents_extra.controls.spend_reset_token = Some((token, agent_id));
        } else if let Some(dialog) = self
            .live_settings
            .agents_extra
            .controls
            .spend_reset
            .as_mut()
        {
            dialog.busy = false;
            dialog.error = Some(localize_agent_error(
                "request_failed",
                Some("spendReset"),
                self.theme,
            ));
        }
        cx.notify();
    }

    pub(crate) fn load_live_claude_settings(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        if self.live.is_none()
            || self
                .live_settings
                .agents_extra
                .controls
                .claude_settings_token
                .as_ref()
                .is_some_and(|(_, id)| id == agent_id)
        {
            return;
        }
        self.live_settings
            .agents_extra
            .controls
            .claude_settings
            .insert(agent_id.to_owned(), LiveClaudeSettingsLoad::Loading);
        self.live_settings
            .agents_extra
            .controls
            .claude_error
            .remove(agent_id);
        let payload = json!({"action": "agentClaudeSettings", "agentId": agent_id});
        if let Some(token) = self.send_service("settings", self.active, payload, cx) {
            self.live_settings
                .agents_extra
                .controls
                .claude_settings_token = Some((token, agent_id.to_owned()));
        } else {
            let msg = localize_agent_error("request_failed", Some("claudeSettings"), self.theme);
            self.live_settings
                .agents_extra
                .controls
                .claude_settings
                .insert(agent_id.to_owned(), LiveClaudeSettingsLoad::Failed(msg));
        }
        cx.notify();
    }

    pub(crate) fn save_live_claude_prompt_cache(
        &mut self,
        agent_id: &str,
        value: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || self
                .live_settings
                .agents_extra
                .controls
                .claude_saving
                .is_some()
        {
            return;
        }
        self.live_settings
            .agents_extra
            .controls
            .claude_error
            .remove(agent_id);
        let payload = json!({
            "action": "agentSetClaudeSetting",
            "agentId": agent_id,
            "setting": "promptCacheTtl",
            "value": value
        });
        if let Some(token) = self.send_service("settings", self.active, payload, cx) {
            self.live_settings.agents_extra.controls.claude_saving =
                Some((token, agent_id.to_owned()));
        } else {
            let msg = localize_agent_error("request_failed", Some("setClaudeSetting"), self.theme);
            self.live_settings
                .agents_extra
                .controls
                .claude_error
                .insert(agent_id.to_owned(), msg);
        }
        cx.notify();
    }

    pub(crate) fn load_live_codebuddy_settings(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        if self.live.is_none()
            || self
                .live_settings
                .agents_extra
                .controls
                .codebuddy_settings_token
                .as_ref()
                .is_some_and(|(_, id)| id == agent_id)
        {
            return;
        }
        self.live_settings
            .agents_extra
            .controls
            .codebuddy_settings
            .insert(agent_id.to_owned(), LiveCodebuddySettingsLoad::Loading);
        self.live_settings
            .agents_extra
            .controls
            .codebuddy_error
            .remove(agent_id);
        let payload = json!({"action": "agentCodebuddySettings", "agentId": agent_id});
        if let Some(token) = self.send_service("settings", self.active, payload, cx) {
            self.live_settings
                .agents_extra
                .controls
                .codebuddy_settings_token = Some((token, agent_id.to_owned()));
        } else {
            let msg = localize_agent_error("request_failed", Some("codebuddySettings"), self.theme);
            self.live_settings
                .agents_extra
                .controls
                .codebuddy_settings
                .insert(agent_id.to_owned(), LiveCodebuddySettingsLoad::Failed(msg));
        }
        cx.notify();
    }

    pub(crate) fn save_live_codebuddy_site(
        &mut self,
        agent_id: &str,
        site: &str,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || self
                .live_settings
                .agents_extra
                .controls
                .codebuddy_saving
                .is_some()
        {
            return;
        }
        self.live_settings
            .agents_extra
            .controls
            .codebuddy_error
            .remove(agent_id);
        let payload = json!({
            "action": "agentSetCodebuddySite",
            "agentId": agent_id,
            "site": site
        });
        if let Some(token) = self.send_service("settings", self.active, payload, cx) {
            self.live_settings.agents_extra.controls.codebuddy_saving =
                Some((token, agent_id.to_owned()));
        } else {
            let msg = localize_agent_error("request_failed", Some("setCodebuddySite"), self.theme);
            self.live_settings
                .agents_extra
                .controls
                .codebuddy_error
                .insert(agent_id.to_owned(), msg);
        }
        cx.notify();
    }

    pub(crate) fn pin_live_agent_model(
        &mut self,
        agent_id: &str,
        model: &str,
        pinned: bool,
        cx: &mut Context<Self>,
    ) {
        self.live_settings
            .agents_extra
            .pinned_error
            .remove(agent_id);
        self.run_live_agent_action_for(
            "setPinned",
            Some(agent_id.to_owned()),
            if pinned {
                json!({"action":"agentPinModel", "agentId":agent_id, "model":model, "pinned":true})
            } else {
                json!({"action":"agentPage", "op":"unpin", "agentId":agent_id, "ids":[model]})
            },
            cx,
        );
    }

    pub(crate) fn reorder_live_agent_pinned_models(
        &mut self,
        agent_id: &str,
        models: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        self.live_settings
            .agents_extra
            .pinned_error
            .remove(agent_id);
        self.run_live_agent_action_for(
            "setPinned",
            Some(agent_id.to_owned()),
            json!({"action":"agentPage", "op":"reorder", "agentId":agent_id, "ids":models}),
            cx,
        );
    }

    pub(crate) fn reorder_live_agents(&mut self, order: Vec<String>, cx: &mut Context<Self>) {
        self.run_live_agent_action(
            "reorderAgents",
            json!({"action": "agentReorderAgents", "order": order}),
            cx,
        );
    }

    pub(crate) fn active_agent_sessions_project_path(&self) -> Option<String> {
        if let Some(folder) = self
            .sessions
            .get(self.active)
            .and_then(|s| s.workspace_folder())
            .filter(|p| !p.is_empty())
        {
            return Some(folder.to_owned());
        }
        self.live.as_ref().and_then(|live| {
            live.projects
                .iter()
                .find(|p| !p.missing && !p.path.is_empty())
                .map(|p| p.path.clone())
        })
    }

    pub(crate) fn load_live_agent_sessions(
        &mut self,
        agent_id: &str,
        project_path: Option<&str>,
        cursor: Option<&str>,
        all_folders: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || self
                .live_settings
                .agents_extra
                .controls
                .sessions_token
                .is_some()
            || self
                .live_settings
                .agents_extra
                .controls
                .sessions_loading_more
                .is_some()
        {
            return;
        }
        if project_path.is_none() && !all_folders {
            let msg = self
                .theme
                .tr(
                    "Open a project first, or switch to All folders.",
                    "请先打开一个项目，或切换到“全部目录”。",
                )
                .to_owned();
            self.live_settings
                .agents_extra
                .controls
                .sessions
                .insert(agent_id.to_owned(), LiveAgentSessionsLoad::Failed(msg));
            cx.notify();
            return;
        }
        let mut payload = json!({
            "action": "agentListSessions",
            "agentId": agent_id,
            "allFolders": all_folders
        });
        if let Some(path) = project_path {
            payload["projectPath"] = json!(path);
        }
        if let Some(c) = cursor {
            payload["cursor"] = json!(c);
        }
        self.live_settings
            .agents_extra
            .controls
            .sessions_all_folders
            .insert(agent_id.to_owned(), all_folders);
        let is_more = cursor.is_some();
        if !is_more {
            self.live_settings
                .agents_extra
                .controls
                .sessions
                .insert(agent_id.to_owned(), LiveAgentSessionsLoad::Loading);
        }
        if let Some(token) = self.send_service("settings", self.active, payload, cx) {
            if is_more {
                self.live_settings
                    .agents_extra
                    .controls
                    .sessions_loading_more = Some((token, agent_id.to_owned()));
            } else {
                self.live_settings.agents_extra.controls.sessions_token =
                    Some((token, agent_id.to_owned()));
            }
        } else if !is_more {
            let msg = localize_agent_error("request_failed", Some("listSessions"), self.theme);
            self.live_settings
                .agents_extra
                .controls
                .sessions
                .insert(agent_id.to_owned(), LiveAgentSessionsLoad::Failed(msg));
        }
        cx.notify();
    }

    /// Opens the Session Import 2.0 modal from Settings > Agents or any caller.
    pub(crate) fn open_live_agent_sessions_import(
        &mut self,
        project_path: Option<String>,
        all_folders: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_settings(window, cx);
        self.open_migration_cli_sessions(
            if all_folders { None } else { project_path },
            false,
            window,
            cx,
        );
    }

    pub(crate) fn request_live_draft_report(
        &mut self,
        origin: Option<&str>,
        session_id: Option<&str>,
        agent_id: Option<&str>,
        error: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || self
                .live_settings
                .agents_extra
                .controls
                .draft_report_token
                .is_some()
        {
            return;
        }
        let language = if self.theme.zh { "zh-CN" } else { "en" };
        let payload = json!({
            "action": "agentDraftReport",
            "origin": origin,
            "sessionId": session_id,
            "agentId": agent_id,
            "error": error,
            "language": language
        });
        self.live_settings.agents_extra.controls.draft_report = Some(LiveDraftReportLoad::Loading);
        if let Some(token) = self.send_service("settings", self.active, payload, cx) {
            self.live_settings.agents_extra.controls.draft_report_token = Some(token);
        } else {
            self.live_settings.agents_extra.controls.draft_report =
                Some(LiveDraftReportLoad::Failed(localize_agent_error(
                    "request_failed",
                    Some("draftReport"),
                    self.theme,
                )));
        }
        cx.notify();
    }

    /// Opens the AI-drafted problem report bridge panel and requests `agents.draftReport`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn open_live_draft_report(
        &mut self,
        origin: Option<&str>,
        session_id: Option<&str>,
        agent_id: Option<&str>,
        agent_name: Option<&str>,
        error: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let placeholder = self.theme.setting("report:whatPlaceholder").to_owned();
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 7)
                .placeholder(placeholder)
        });
        let observe = cx.observe(&input, |this, entity, cx| {
            let val = entity.read(cx).value().to_string();
            let controls = &mut this.live_settings.agents_extra.controls;
            if controls.draft_report_applied.as_deref() != Some(val.as_str())
                && !val.trim().is_empty()
            {
                controls.draft_report_user_edited = true;
            }
            cx.notify();
        });
        let controls = &mut self.live_settings.agents_extra.controls;
        controls.draft_report_panel_open = true;
        controls.draft_report_context = Some(LiveDraftReportContext {
            origin: origin.map(str::to_owned),
            session_id: session_id.map(str::to_owned),
            agent_id: agent_id.map(str::to_owned),
            agent_name: agent_name.map(str::to_owned),
            error: error.map(str::to_owned),
        });
        controls.draft_report_input = Some(input.clone());
        controls.draft_report_observe = Some(observe);
        controls.draft_report_pending_fill = None;
        controls.draft_report_user_edited = false;
        controls.draft_report_applied = None;
        controls.draft_report_token = None;
        input.update(cx, |state, cx| state.focus(window, cx));
        self.request_live_draft_report(origin, session_id, agent_id, error, cx);
    }

    pub(crate) fn close_live_draft_report(&mut self, cx: &mut Context<Self>) {
        let controls = &mut self.live_settings.agents_extra.controls;
        controls.draft_report_panel_open = false;
        controls.draft_report_token = None;
        controls.draft_report_pending_fill = None;
        cx.notify();
    }

    /// Hands the current drafted description off into GPUI's full Problem Report page.
    pub(crate) fn open_full_problem_report_with_draft(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = {
            let controls = &self.live_settings.agents_extra.controls;
            let from_input = controls
                .draft_report_input
                .as_ref()
                .map(|inp| inp.read(cx).value().trim().to_owned())
                .filter(|s| !s.is_empty());
            from_input.or_else(|| match &controls.draft_report {
                Some(LiveDraftReportLoad::Ready(report)) => report.draft.clone(),
                _ => None,
            })
        };
        self.live_settings
            .agents_extra
            .controls
            .draft_report_panel_open = false;
        self.show_problem_report(false, window, cx);
        if let Some(draft) = text
            && let Some(editor) = self.live_settings.system.diagnostics.editor.as_ref()
        {
            editor
                .description
                .update(cx, |state, cx| state.set_value(draft, window, cx));
        }
    }

    /// Applies the latest ready agent draft into the open Problem Report dialog's description box.
    pub(crate) fn apply_live_draft_to_report_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let draft = match &self.live_settings.agents_extra.controls.draft_report {
            Some(LiveDraftReportLoad::Ready(report)) => report.draft.clone(),
            _ => None,
        };
        if let Some(text) = draft
            && let Some(editor) = self.live_settings.system.diagnostics.editor.as_ref()
        {
            self.live_settings
                .agents_extra
                .controls
                .draft_report_applied = Some(text.clone());
            self.live_settings
                .agents_extra
                .controls
                .draft_report_pending_fill = None;
            editor
                .description
                .update(cx, |state, cx| state.set_value(text, window, cx));
            cx.notify();
        }
    }

    /// Reveals an existing agent config folder or file on the local host without sending raw paths.
    pub(crate) fn reveal_live_agent_place(
        &mut self,
        agent_id: &str,
        place_id: &str,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || self.is_remote_workspace()
            || self
                .live_settings
                .agents_extra
                .controls
                .reveal_place_token
                .is_some()
        {
            return;
        }
        let payload = json!({
            "action": "agentRevealPlace",
            "agentId": agent_id,
            "placeId": place_id
        });
        if let Some(token) = self.send_service("settings", self.active, payload, cx) {
            self.live_settings.agents_extra.controls.reveal_place_token = Some(token);
        } else {
            self.notice(
                self.theme
                    .tr("Could not open this location.", "无法打开该位置。"),
                cx,
            );
        }
        cx.notify();
    }

    /// Jumps from Settings > Agents > [Agent] > MCP servers to Marketplace > Installed > MCP.
    pub(crate) fn open_installed_mcp_servers(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.page_available(Page::Marketplace) {
            return;
        }
        if self.overlay == Some(Overlay::Settings) {
            self.close_settings(window, cx);
        }
        self.navigate(Page::Marketplace, window, cx);
        self.catalog.market_space = MarketSpace::Installed;
        self.catalog.installed_filter = InstalledFilter::Mcp;
        self.catalog.market_view = MarketSubView::Directory;
        if let Some(search) = self.catalog.inputs.market_search.clone() {
            search.update(cx, |field, cx| field.set_value(String::new(), window, cx));
        }
        if self.live.is_some() {
            self.close_live_market_detail(cx);
            self.live_market.space = Some(MarketSpace::Installed);
            self.live_market.installed_filter = Some(InstalledFilter::Mcp);
            self.live_market.expanded_section = None;
        }
        cx.notify();
    }

    /// Ensures masked `InputState` fields exist for each declared `env` variable on the agent page.
    pub(crate) fn ensure_agent_env_inputs(
        &mut self,
        agent_id: &str,
        variables: &[&str],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || self.is_remote_workspace() {
            return;
        }
        for &var_name in variables {
            let key = (agent_id.to_owned(), var_name.to_owned());
            if self
                .live_settings
                .agents_extra
                .controls
                .env_drafts
                .contains_key(&key)
            {
                continue;
            }
            let placeholder = var_name.to_owned();
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder(placeholder)
                    .validate(|val, _| val.encode_utf16().count() <= 4096)
            });
            let sub_agent = agent_id.to_owned();
            let sub_var = var_name.to_owned();
            let watch = cx.subscribe_in(
                &input,
                window,
                move |this, field, event: &InputEvent, _, cx| {
                    if field.read(cx).is_composing() {
                        return;
                    }
                    match event {
                        InputEvent::Change => {
                            this.live_settings
                                .agents_extra
                                .controls
                                .env_errors
                                .remove(&(sub_agent.clone(), sub_var.clone()));
                            cx.notify();
                        }
                        InputEvent::PressEnter { .. } => {
                            let val = field.read(cx).value().trim().to_owned();
                            if !val.is_empty() {
                                this.save_live_agent_env(&sub_agent, &sub_var, Some(val), cx);
                            }
                        }
                        _ => {}
                    }
                },
            );
            self.live_settings.agents_extra.controls.env_drafts.insert(
                key,
                LiveAgentEnvDraft {
                    input,
                    _watch: watch,
                },
            );
        }
    }

    /// Saves or clears a single declared environment variable via host MarketKeys (`agentSetEnv`).
    pub(crate) fn save_live_agent_env(
        &mut self,
        agent_id: &str,
        variable: &str,
        value: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || self.is_remote_workspace()
            || self
                .live_settings
                .agents_extra
                .controls
                .env_saving
                .is_some()
        {
            return;
        }
        let key = (agent_id.to_owned(), variable.to_owned());
        self.live_settings
            .agents_extra
            .controls
            .env_errors
            .remove(&key);
        let payload = json!({
            "action": "agentSetEnv",
            "agentId": agent_id,
            "variable": variable,
            "value": value
        });
        if let Some(token) = self.send_service("settings", self.active, payload, cx) {
            self.live_settings.agents_extra.controls.env_saving =
                Some((token, agent_id.to_owned(), variable.to_owned()));
        } else {
            let msg = localize_agent_error("request_failed", Some("setAgentEnv"), self.theme);
            self.live_settings
                .agents_extra
                .controls
                .env_errors
                .insert(key, msg);
        }
        cx.notify();
    }

    /// Toggles Kettu-managed permission modes for Pi (`agents.pi.permissionModes`).
    pub(crate) fn set_live_pi_permission_modes(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.live.is_none() {
            self.settings.pi_permission_modes = enabled;
            cx.notify();
            return;
        }
        self.run_live_agent_action(
            "piPermissionModes",
            json!({
                "action": "agentSetPiPermissionModes",
                "enabled": enabled
            }),
            cx,
        );
    }

    pub(crate) fn open_agent_custom_model_form(
        &mut self,
        agent_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let placeholder = self
            .theme
            .setting("agents.workflow.customModels.placeholder")
            .to_owned();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .validate(|val, _| val.encode_utf16().count() <= 200)
        });
        let watch = cx.subscribe_in(&input, window, |this, field, event: &InputEvent, _, cx| {
            if field.read(cx).is_composing() {
                return;
            }
            match event {
                InputEvent::Change => {
                    this.live_settings.agents_extra.controls.custom_model_error = None;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    this.submit_agent_custom_model(cx);
                }
                _ => {}
            }
        });
        input.update(cx, |s, cx| s.focus(window, cx));
        let controls = &mut self.live_settings.agents_extra.controls;
        controls.custom_model_adding_for = Some(agent_id.to_owned());
        controls.custom_model_input = Some(input);
        controls.custom_model_watch = Some(watch);
        controls.custom_model_error = None;
        cx.notify();
    }

    pub(crate) fn close_agent_custom_model_form(&mut self, cx: &mut Context<Self>) {
        let controls = &mut self.live_settings.agents_extra.controls;
        controls.custom_model_adding_for = None;
        controls.custom_model_input = None;
        controls.custom_model_watch = None;
        controls.custom_model_error = None;
        cx.notify();
    }

    pub(crate) fn submit_agent_custom_model(&mut self, cx: &mut Context<Self>) {
        let Some(agent_id) = self
            .live_settings
            .agents_extra
            .controls
            .custom_model_adding_for
            .clone()
        else {
            return;
        };
        let Some(input) = self
            .live_settings
            .agents_extra
            .controls
            .custom_model_input
            .clone()
        else {
            return;
        };
        if input.read(cx).is_composing() {
            return;
        }
        let raw = input.read(cx).value().to_string();
        match self.settings.workflow.add_model(&agent_id, &raw) {
            Ok(()) => {
                self.close_agent_custom_model_form(cx);
                if self.live.is_some() {
                    self.sync_live_settings(cx);
                }
                cx.notify();
            }
            Err(key) => {
                let msg = self.theme.setting(key).replace(
                    "{{max}}",
                    if key.ends_with("limitReached") {
                        "100"
                    } else {
                        "200"
                    },
                );
                self.live_settings.agents_extra.controls.custom_model_error = Some(msg);
                cx.notify();
            }
        }
    }

    fn can_manage_agent_binary(&self) -> bool {
        self.overlay == Some(Overlay::Settings)
            && matches!(
                self.settings.section,
                SectionId::Harnesses | SectionId::Agents
            )
            && self.settings.host_scope.is_none()
            && !self.is_remote_workspace()
            && (self.live.is_none() || self.services_ready())
    }

    pub(crate) fn queue_live_agent_program_load(&self, harness_id: &str, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self.settings.host_scope.is_some()
            || self.is_remote_workspace()
        {
            return;
        }
        let controls = &self.live_settings.agents_extra.controls;
        if controls.agent_programs.contains_key(harness_id)
            || controls
                .agent_program_token
                .as_ref()
                .is_some_and(|(_, id)| id == harness_id)
            || controls.agent_program_queued.borrow().as_deref() == Some(harness_id)
        {
            return;
        }
        *controls.agent_program_queued.borrow_mut() = Some(harness_id.to_owned());
        let id = harness_id.to_owned();
        let view = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = view.update(cx, |this, cx| this.load_live_agent_program(&id, cx));
        });
    }

    pub(crate) fn load_live_agent_program(&mut self, harness_id: &str, cx: &mut Context<Self>) {
        {
            let mut queued = self
                .live_settings
                .agents_extra
                .controls
                .agent_program_queued
                .borrow_mut();
            if queued.as_deref() == Some(harness_id) {
                *queued = None;
            }
        }
        if self.live.is_none()
            || !self.services_ready()
            || self.settings.host_scope.is_some()
            || self.is_remote_workspace()
        {
            return;
        }
        if self
            .live_settings
            .agents_extra
            .controls
            .agent_program_token
            .as_ref()
            .is_some_and(|(_, id)| id == harness_id)
        {
            return;
        }
        let token = self.send_service(
            "settings",
            self.active,
            json!({ "action": "agentProgram", "harnessId": harness_id }),
            cx,
        );
        self.live_settings.agents_extra.controls.agent_program_token =
            token.map(|id| (id, harness_id.to_owned()));
        cx.notify();
    }

    pub(crate) fn pick_live_agent_binary(&mut self, harness_id: &str, cx: &mut Context<Self>) {
        if !self.can_manage_agent_binary() {
            return;
        }
        let controls = &mut self.live_settings.agents_extra.controls;
        if controls.agent_binary_dialog.is_some() || controls.agent_binary_saving.is_some() {
            return;
        }
        let epoch = self.settings.scroll_epoch;
        let row = self.active;
        let live = self.live.is_some();
        let harness = harness_id.to_owned();
        controls.agent_binary_dialog = Some((harness.clone(), epoch));
        controls.agent_binary_error.remove(harness_id);
        cx.notify();
        let dialog = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let selected = dialog.await;
            let _ = this.update(cx, |this, cx| {
                if !this
                    .live_settings
                    .agents_extra
                    .controls
                    .finish_binary_dialog(&harness, epoch)
                {
                    return;
                }
                cx.notify();
                if live != this.live.is_some()
                    || this.active != row
                    || this.settings.scroll_epoch != epoch
                    || !this.can_manage_agent_binary()
                {
                    return;
                }
                match selected {
                    Ok(Ok(None)) => {}
                    Ok(Ok(Some(paths))) if paths.len() == 1 && paths[0].to_str().is_some() => {
                        if let Some(path) = paths[0].to_str() {
                            this.save_live_agent_binary(&harness, path.to_owned(), cx);
                        }
                    }
                    _ => {
                        let msg =
                            localize_agent_error("invalid_path", Some("setBinary"), this.theme);
                        this.live_settings
                            .agents_extra
                            .controls
                            .agent_binary_error
                            .insert(harness, msg);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn save_live_agent_binary(
        &mut self,
        harness_id: &str,
        path: String,
        cx: &mut Context<Self>,
    ) {
        if !self.can_manage_agent_binary() {
            return;
        }
        if self.live.is_none() {
            let controls = &mut self.live_settings.agents_extra.controls;
            controls
                .preview_custom_programs
                .insert(harness_id.to_owned(), path);
            controls.agent_binary_error.remove(harness_id);
            if self
                .live_settings
                .agents_extra
                .task_confirm
                .as_ref()
                .is_some_and(|confirm| confirm.agent_id() == harness_id)
            {
                self.live_settings.agents_extra.task_confirm = None;
            }
            cx.notify();
            return;
        }
        if self
            .live_settings
            .agents_extra
            .controls
            .agent_binary_saving
            .is_some()
        {
            return;
        }
        self.live_settings
            .agents_extra
            .controls
            .agent_binary_error
            .remove(harness_id);
        let token = self.send_service(
            "settings",
            self.active,
            json!({
                "action": "agentSetBinary",
                "harnessId": harness_id,
                "path": path,
            }),
            cx,
        );
        let controls = &mut self.live_settings.agents_extra.controls;
        controls.agent_binary_saving = token.map(|id| (id, harness_id.to_owned(), "setBinary"));
        if token.is_none() {
            controls.agent_binary_error.insert(
                harness_id.to_owned(),
                localize_agent_error("request_failed", Some("setBinary"), self.theme),
            );
        }
        cx.notify();
    }

    pub(crate) fn reset_live_agent_binary(&mut self, harness_id: &str, cx: &mut Context<Self>) {
        if !self.can_manage_agent_binary() {
            return;
        }
        if self.live.is_none() {
            let controls = &mut self.live_settings.agents_extra.controls;
            controls.preview_custom_programs.remove(harness_id);
            controls.agent_binary_error.remove(harness_id);
            cx.notify();
            return;
        }
        if self
            .live_settings
            .agents_extra
            .controls
            .agent_binary_saving
            .is_some()
        {
            return;
        }
        self.live_settings
            .agents_extra
            .controls
            .agent_binary_error
            .remove(harness_id);
        let token = self.send_service(
            "settings",
            self.active,
            json!({
                "action": "agentResetBinary",
                "harnessId": harness_id,
            }),
            cx,
        );
        let controls = &mut self.live_settings.agents_extra.controls;
        controls.agent_binary_saving = token.map(|id| (id, harness_id.to_owned(), "resetBinary"));
        if token.is_none() {
            controls.agent_binary_error.insert(
                harness_id.to_owned(),
                localize_agent_error("request_failed", Some("resetBinary"), self.theme),
            );
        }
        cx.notify();
    }

    pub(crate) fn use_found_live_agent_binary(
        &mut self,
        harness_id: &str,
        path: &str,
        cx: &mut Context<Self>,
    ) {
        if !self.can_manage_agent_binary() {
            return;
        }
        if self.live.is_none() {
            let controls = &mut self.live_settings.agents_extra.controls;
            controls
                .preview_custom_programs
                .insert(harness_id.to_owned(), path.to_owned());
            controls.agent_binary_error.remove(harness_id);
            cx.notify();
            return;
        }
        if self
            .live_settings
            .agents_extra
            .controls
            .agent_binary_saving
            .is_some()
        {
            return;
        }
        self.live_settings
            .agents_extra
            .controls
            .agent_binary_error
            .remove(harness_id);
        let token = self.send_service(
            "settings",
            self.active,
            json!({
                "action": "agentUseFoundBinary",
                "harnessId": harness_id,
                "path": path,
            }),
            cx,
        );
        let controls = &mut self.live_settings.agents_extra.controls;
        controls.agent_binary_saving =
            token.map(|id| (id, harness_id.to_owned(), "useFoundBinary"));
        if token.is_none() {
            controls.agent_binary_error.insert(
                harness_id.to_owned(),
                localize_agent_error("request_failed", Some("useFoundBinary"), self.theme),
            );
        }
        cx.notify();
    }

    pub(super) fn handle_agent_controls_response(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.receive_agent_page(token, result, cx) {
            return true;
        }
        let controls = &mut self.live_settings.agents_extra.controls;
        if controls.proxy_status_token == Some(token) {
            controls.proxy_status_token = None;
            if let Ok(val) = result
                && let Ok(health) = serde_json::from_value::<LiveProxyHealth>(val.clone())
            {
                controls.proxy_health = Some(health);
            }
            cx.notify();
            return true;
        }
        if let Some((_, slot_key, reset_key)) =
            controls.proxy_test_token.take_if(|(id, _, _)| *id == token)
        {
            let outcome = match result {
                Ok(val) => match serde_json::from_value::<LiveProxyTestResult>(val.clone()) {
                    Ok(parsed) => LiveProxyTestOutcome::Result(parsed),
                    Err(_) => LiveProxyTestOutcome::Error(localize_agent_error(
                        "request_failed",
                        Some("proxyTest"),
                        self.theme,
                    )),
                },
                Err(code) => LiveProxyTestOutcome::Error(localize_agent_error(
                    code,
                    Some("proxyTest"),
                    self.theme,
                )),
            };
            controls
                .proxy_test
                .insert(slot_key, LiveProxyTestState { reset_key, outcome });
            cx.notify();
            return true;
        }
        if let Some((_, agent_id)) = controls.panel_token.take_if(|(id, _)| *id == token) {
            if let Ok(val) = result
                && let Ok(panel) = serde_json::from_value::<LiveAgentPanel>(val.clone())
                && panel.agent_id == agent_id
            {
                if let Some(health) = panel.proxy_health.clone() {
                    controls.proxy_health = Some(health);
                }
                controls.panels.insert(panel.agent_id.clone(), panel);
            } else {
                controls.page.panel_failed = Some(agent_id);
            }
            cx.notify();
            return true;
        }
        if let Some((_, agent_id)) = controls
            .clear_credentials_token
            .take_if(|(id, _)| *id == token)
        {
            match result {
                Ok(val) => {
                    controls.credentials_cleared_for = Some(agent_id.clone());
                    controls.post_clear_terminal = None;
                    if let Some(panel) = val
                        .get("panel")
                        .cloned()
                        .and_then(|v| serde_json::from_value::<LiveAgentPanel>(v).ok())
                    {
                        controls.panels.insert(panel.agent_id.clone(), panel);
                    }
                    if let Some(overview) = val
                        .get("overview")
                        .cloned()
                        .and_then(|v| serde_json::from_value::<LiveAgentsOverview>(v).ok())
                    {
                        self.live_settings.agents_overview = Some(overview);
                        self.live_settings.agents_overview_failed = false;
                    }
                    if let Some(post) = val.get("postClearAction") {
                        match (
                            post.get("kind").and_then(Value::as_str),
                            post.get("key").and_then(Value::as_str),
                        ) {
                            (Some("authenticate"), Some(key)) => {
                                self.run_live_agent_action_for(
                                    "authenticate",
                                    Some(agent_id.clone()),
                                    json!({
                                        "action": "agentAuthenticate",
                                        "agentId": agent_id,
                                        "key": key,
                                        "confirmed": true
                                    }),
                                    cx,
                                );
                            }
                            (Some("terminal"), Some(key)) => {
                                self.live_settings.agents_extra.controls.post_clear_terminal =
                                    Some((agent_id.clone(), key.to_owned()));
                            }
                            _ => {}
                        }
                    }
                }
                Err(code) => {
                    self.notice(
                        localize_agent_error(code, Some("clearCredentials"), self.theme),
                        cx,
                    );
                }
            }
            cx.notify();
            return true;
        }
        if let Some((_, agent_id, accepted)) = controls
            .shared_account_token
            .take_if(|(id, _, _)| *id == token)
        {
            match result {
                Ok(val) => {
                    let account = val
                        .get("account")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    controls.shared_account.insert(
                        agent_id,
                        match account {
                            Some(acct) => LiveSharedAccountState::Detected(acct),
                            None => LiveSharedAccountState::Clear,
                        },
                    );
                    if let Some(overview) = val
                        .get("overview")
                        .cloned()
                        .and_then(|v| serde_json::from_value::<LiveAgentsOverview>(v).ok())
                    {
                        self.live_settings.agents_overview = Some(overview);
                        self.live_settings.agents_overview_failed = false;
                    } else if accepted {
                        self.refresh_live_agents_overview(cx);
                    }
                }
                Err(code) => {
                    let msg = localize_agent_error(code, Some("checkSharedAccount"), self.theme);
                    controls
                        .shared_account
                        .insert(agent_id, LiveSharedAccountState::Error(msg));
                }
            }
            cx.notify();
            return true;
        }
        if let Some((_, agent_id, provider_id)) = controls
            .provider_action_token
            .take_if(|(id, _, _)| *id == token)
        {
            match result {
                Ok(val) => {
                    controls.provider_action_error.remove(&agent_id);
                    if controls
                        .provider_key_draft
                        .as_ref()
                        .is_some_and(|d| d.agent_id == agent_id && d.provider_id == provider_id)
                    {
                        controls.provider_key_draft = None;
                    }
                    if let Some(panel) = val
                        .get("panel")
                        .cloned()
                        .and_then(|v| serde_json::from_value::<LiveAgentPanel>(v).ok())
                    {
                        controls.panels.insert(panel.agent_id.clone(), panel);
                    }
                    if let Some(overview) = val
                        .get("overview")
                        .cloned()
                        .and_then(|v| serde_json::from_value::<LiveAgentsOverview>(v).ok())
                    {
                        self.live_settings.agents_overview = Some(overview);
                        self.live_settings.agents_overview_failed = false;
                    }
                }
                Err(code) => {
                    let msg = localize_agent_error(code, Some("providerAction"), self.theme);
                    if let Some(draft) = controls.provider_key_draft.as_mut()
                        && draft.agent_id == agent_id
                        && draft.provider_id == provider_id
                    {
                        draft.error = Some(msg.clone());
                    }
                    controls.provider_action_error.insert(agent_id, msg);
                }
            }
            cx.notify();
            return true;
        }
        if let Some((_, _agent_id)) = controls.spend_reset_token.take_if(|(id, _)| *id == token) {
            let account = controls
                .spend_reset
                .as_ref()
                .map(|d| d.account_label.clone())
                .unwrap_or_default();
            match result {
                Ok(val) => {
                    let code = val.get("code").and_then(Value::as_str).unwrap_or("failed");
                    controls.spend_reset = None;
                    if let Some(panel) = val
                        .get("panel")
                        .cloned()
                        .and_then(|v| serde_json::from_value::<LiveAgentPanel>(v).ok())
                    {
                        controls.panels.insert(panel.agent_id.clone(), panel);
                    }
                    if let Some(overview) = val
                        .get("overview")
                        .cloned()
                        .and_then(|v| serde_json::from_value::<LiveAgentsOverview>(v).ok())
                    {
                        self.live_settings.agents_overview = Some(overview);
                        self.live_settings.agents_overview_failed = false;
                    }
                    let msg = spend_reset_notice(code, &account, self.theme);
                    self.notice(&msg, cx);
                }
                Err(code) => {
                    let msg = localize_agent_error(code, Some("spendReset"), self.theme);
                    if let Some(dialog) = controls.spend_reset.as_mut() {
                        dialog.busy = false;
                        dialog.error = Some(msg);
                    }
                }
            }
            cx.notify();
            return true;
        }
        if let Some((_, agent_id)) = controls
            .claude_settings_token
            .take_if(|(id, _)| *id == token)
        {
            let load = match result {
                Ok(val) => match serde_json::from_value::<LiveClaudeSettings>(val.clone()) {
                    Ok(cfg) if cfg.status == "ready" => LiveClaudeSettingsLoad::Ready(cfg),
                    Ok(cfg) if cfg.status == "unsupported" => LiveClaudeSettingsLoad::Unsupported,
                    _ => LiveClaudeSettingsLoad::Failed(localize_agent_error(
                        "request_failed",
                        Some("claudeSettings"),
                        self.theme,
                    )),
                },
                Err(code) if code == "unsupported_op" => LiveClaudeSettingsLoad::Unsupported,
                Err(code) => LiveClaudeSettingsLoad::Failed(localize_agent_error(
                    code,
                    Some("claudeSettings"),
                    self.theme,
                )),
            };
            controls.claude_settings.insert(agent_id, load);
            cx.notify();
            return true;
        }
        if let Some((_, agent_id)) = controls.claude_saving.take_if(|(id, _)| *id == token) {
            match result {
                Ok(val) => {
                    if let Ok(cfg) = serde_json::from_value::<LiveClaudeSettings>(val.clone())
                        && cfg.status == "ready"
                    {
                        controls.claude_error.remove(&agent_id);
                        controls
                            .claude_settings
                            .insert(agent_id, LiveClaudeSettingsLoad::Ready(cfg));
                    } else {
                        controls.claude_error.insert(
                            agent_id,
                            localize_agent_error(
                                "request_failed",
                                Some("setClaudeSetting"),
                                self.theme,
                            ),
                        );
                    }
                }
                Err(code) => {
                    controls.claude_error.insert(
                        agent_id,
                        localize_agent_error(code, Some("setClaudeSetting"), self.theme),
                    );
                }
            }
            cx.notify();
            return true;
        }
        if let Some((_, agent_id)) = controls
            .codebuddy_settings_token
            .take_if(|(id, _)| *id == token)
        {
            let load = match result {
                Ok(val) => match serde_json::from_value::<LiveCodebuddySettings>(val.clone()) {
                    Ok(cfg) if cfg.status == "ready" => LiveCodebuddySettingsLoad::Ready(cfg),
                    Ok(cfg) if cfg.status == "unsupported" => {
                        LiveCodebuddySettingsLoad::Unsupported
                    }
                    _ => LiveCodebuddySettingsLoad::Failed(localize_agent_error(
                        "request_failed",
                        Some("codebuddySettings"),
                        self.theme,
                    )),
                },
                Err(code) if code == "unsupported_op" => LiveCodebuddySettingsLoad::Unsupported,
                Err(code) => LiveCodebuddySettingsLoad::Failed(localize_agent_error(
                    code,
                    Some("codebuddySettings"),
                    self.theme,
                )),
            };
            controls.codebuddy_settings.insert(agent_id, load);
            cx.notify();
            return true;
        }
        if let Some((_, agent_id)) = controls.codebuddy_saving.take_if(|(id, _)| *id == token) {
            match result {
                Ok(val) => {
                    if let Ok(cfg) = serde_json::from_value::<LiveCodebuddySettings>(val.clone())
                        && cfg.status == "ready"
                    {
                        controls.codebuddy_error.remove(&agent_id);
                        controls
                            .codebuddy_settings
                            .insert(agent_id, LiveCodebuddySettingsLoad::Ready(cfg));
                    } else {
                        controls.codebuddy_error.insert(
                            agent_id,
                            localize_agent_error(
                                "request_failed",
                                Some("setCodebuddySite"),
                                self.theme,
                            ),
                        );
                    }
                }
                Err(code) => {
                    controls.codebuddy_error.insert(
                        agent_id,
                        localize_agent_error(code, Some("setCodebuddySite"), self.theme),
                    );
                }
            }
            cx.notify();
            return true;
        }
        if let Some((_, agent_id)) = controls.sessions_token.take_if(|(id, _)| *id == token) {
            match result {
                Ok(val) => match serde_json::from_value::<LiveAgentSessionsPage>(val.clone()) {
                    Ok(page) => controls.merge_sessions_page(agent_id, page, false),
                    Err(_) => {
                        controls.sessions.insert(
                            agent_id,
                            LiveAgentSessionsLoad::Failed(localize_agent_error(
                                "request_failed",
                                Some("listSessions"),
                                self.theme,
                            )),
                        );
                    }
                },
                Err(code) if code == "unsupported_op" => {
                    controls
                        .sessions
                        .insert(agent_id, LiveAgentSessionsLoad::Unsupported);
                }
                Err(code) => {
                    controls.sessions.insert(
                        agent_id,
                        LiveAgentSessionsLoad::Failed(localize_agent_error(
                            code,
                            Some("listSessions"),
                            self.theme,
                        )),
                    );
                }
            }
            cx.notify();
            return true;
        }
        if let Some((_, agent_id)) = controls
            .sessions_loading_more
            .take_if(|(id, _)| *id == token)
        {
            if let Ok(val) = result
                && let Ok(page) = serde_json::from_value::<LiveAgentSessionsPage>(val.clone())
            {
                controls.merge_sessions_page(agent_id, page, true);
            } else if let Err(code) = result {
                self.notice(
                    localize_agent_error(code, Some("listSessions"), self.theme),
                    cx,
                );
            }
            cx.notify();
            return true;
        }
        if controls.draft_report_token == Some(token) {
            controls.draft_report_token = None;
            controls.draft_report = Some(match result {
                Ok(val) => match serde_json::from_value::<LiveDraftReport>(val.clone()) {
                    Ok(draft) => {
                        if let Some(text) = draft.draft.clone() {
                            controls.draft_report_pending_fill = Some(text);
                        }
                        LiveDraftReportLoad::Ready(draft)
                    }
                    Err(_) => LiveDraftReportLoad::Failed(localize_agent_error(
                        "request_failed",
                        Some("draftReport"),
                        self.theme,
                    )),
                },
                Err(code) => LiveDraftReportLoad::Failed(localize_agent_error(
                    code,
                    Some("draftReport"),
                    self.theme,
                )),
            });
            cx.notify();
            return true;
        }
        if controls.reveal_place_token == Some(token) {
            controls.reveal_place_token = None;
            if let Err(code) = result {
                self.notice(
                    localize_agent_error(code, Some("revealPlace"), self.theme),
                    cx,
                );
            }
            cx.notify();
            return true;
        }
        if let Some((_, agent_id, variable)) =
            controls.env_saving.take_if(|(id, _, _)| *id == token)
        {
            let key = (agent_id, variable);
            match result {
                Ok(val) => {
                    controls.env_errors.remove(&key);
                    // Drop the masked input immediately so no secret stays in UI memory.
                    controls.env_drafts.remove(&key);
                    if let Ok(overview) = serde_json::from_value::<LiveAgentsOverview>(val.clone())
                    {
                        self.settings.pi_permission_modes = overview.pi_permission_modes;
                        self.live_settings.agents_overview = Some(overview);
                        self.live_settings.agents_overview_failed = false;
                    } else {
                        self.refresh_live_agents_overview(cx);
                    }
                }
                Err(code) => {
                    let msg = localize_agent_error(code, Some("setAgentEnv"), self.theme);
                    controls.env_errors.insert(key, msg);
                }
            }
            cx.notify();
            return true;
        }
        if let Some((_, harness_id)) = controls.agent_program_token.take_if(|(id, _)| *id == token)
        {
            if let Ok(val) = result
                && let Ok(program) = serde_json::from_value::<LiveHarnessProgram>(val.clone())
            {
                controls.agent_programs.insert(harness_id, program);
            }
            cx.notify();
            return true;
        }
        if let Some((_, harness_id, kind)) = controls
            .agent_binary_saving
            .take_if(|(id, _, _)| *id == token)
        {
            let mut refresh_on_conflict = false;
            match result {
                Ok(val) => {
                    controls.agent_binary_error.remove(&harness_id);
                    if let Some(program) = val
                        .get("program")
                        .cloned()
                        .and_then(|v| serde_json::from_value::<LiveHarnessProgram>(v).ok())
                    {
                        controls.agent_programs.insert(harness_id.clone(), program);
                    }
                    if let Some(overview) = val
                        .get("overview")
                        .cloned()
                        .and_then(|v| serde_json::from_value::<LiveAgentsOverview>(v).ok())
                    {
                        self.live_settings.agents_overview = Some(overview);
                        self.live_settings.agents_overview_failed = false;
                    }
                    if kind != "resetBinary"
                        && self
                            .live_settings
                            .agents_extra
                            .task_confirm
                            .as_ref()
                            .is_some_and(|confirm| confirm.agent_id() == harness_id)
                    {
                        self.live_settings.agents_extra.task_confirm = None;
                    }
                }
                Err(code) => {
                    controls.agent_binary_error.insert(
                        harness_id.clone(),
                        localize_agent_error(code, Some(kind), self.theme),
                    );
                    if code == "conflict" && kind == "useFoundBinary" {
                        refresh_on_conflict = true;
                    }
                }
            }
            if refresh_on_conflict {
                self.load_live_agent_program(&harness_id, cx);
                self.refresh_live_agents_overview(cx);
            }
            cx.notify();
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_panel_proxy_claude_codebuddy_and_sessions_wire_models() {
        let panel: LiveAgentPanel = serde_json::from_value(json!({
            "agentId": "claude-code",
            "credentialExpired": true,
            "canClearCredentials": true,
            "sharesSignIn": true,
            "takesClaudeSettings": true,
            "takesCodebuddySettings": false,
            "canListSessions": true,
            "proxyAffected": true,
            "proxyHealth": {
                "state": "unreachable",
                "proxyUrl": "http://127.0.0.1:7890",
                "source": "agent-custom",
                "scope": "agent",
                "affectedAgents": ["claude-code"],
                "errorCode": "ECONNREFUSED",
                "checkedAt": 100
            },
            "providers": null,
            "modelProviders": [{"id": "anthropic", "models": 3}],
            "resets": {
                "count": 2,
                "each": [
                    {"id": "c1", "until": 2000},
                    {"id": "c2", "until": null}
                ],
                "observedAt": 100
            },
            "resetsError": null,
            "balance": null,
            "capabilities": [
                {"id": "steering", "status": "supported", "gapReason": null, "note": null},
                {"id": "mcp", "status": "partial", "gapReason": "upstream", "note": "piExtensionRequired"}
            ],
            "capabilitiesSummary": {"supported": 1, "partial": 1, "unavailable": 0, "total": 2}
        }))
        .unwrap();
        assert!(panel.can_clear_credentials);
        assert!(panel.proxy_affected);
        assert_eq!(panel.resets.as_ref().unwrap().count, 2);
        assert_eq!(panel.capabilities.len(), 2);
        assert_eq!(
            panel.capabilities[1].note.as_deref(),
            Some("piExtensionRequired")
        );
        assert_eq!(panel.capabilities_summary.as_ref().unwrap().total, 2);

        let claude: LiveClaudeSettings = serde_json::from_value(json!({
            "agentId": "claude-code",
            "status": "ready",
            "promptCacheTtl": "1h",
            "defaultWindow": 200000,
            "compact": [{"model": "claude-sonnet-4-6", "name": "Sonnet", "window": 180000}]
        }))
        .unwrap();
        assert_eq!(claude.prompt_cache_ttl.as_deref(), Some("1h"));

        let cb: LiveCodebuddySettings = serde_json::from_value(json!({
            "agentId": "codebuddy",
            "status": "ready",
            "site": "china",
            "otherSite": null,
            "shellOverrides": ["CODEBUDDY_INTERNET_ENVIRONMENT"],
            "keyOnly": false
        }))
        .unwrap();
        assert_eq!(cb.site, "china");
        assert_eq!(cb.shell_overrides.len(), 1);

        let page: LiveAgentSessionsPage = serde_json::from_value(json!({
            "agentId": "claude-code",
            "sessions": [{
                "sessionId": "s-1",
                "title": "Fix bug",
                "updatedAt": "2026-12-22T00:00:00Z",
                "cwd": "~/proj",
                "messageCount": 4,
                "imported": false,
                "held": true,
                "model": "claude-sonnet-4-6",
                "firstPrompt": "Check tests"
            }],
            "nextCursor": null
        }))
        .unwrap();
        assert_eq!(page.sessions.len(), 1);
        assert!(page.sessions[0].held);
    }

    #[test]
    fn spend_reset_dialog_keeps_single_request_id_and_proxy_test_clears_on_key_change() {
        let mut state = LiveAgentControlsState::default();
        assert!(state.begin_spend_reset(
            "claude-code".into(),
            "user@example.invalid".into(),
            vec![
                LivePlanResetCredit {
                    id: "soon".into(),
                    until: Some(1000)
                },
                LivePlanResetCredit {
                    id: "never".into(),
                    until: None
                },
            ],
        ));
        let dialog = state.spend_reset.as_ref().unwrap();
        assert_eq!(dialog.selected_credit_id, "soon");
        assert_eq!(dialog.request_id.len(), 36);

        state.proxy_test.insert(
            "agent:codex".into(),
            LiveProxyTestState {
                reset_key: "agent:codex:http://127.0.0.1:7890".into(),
                outcome: LiveProxyTestOutcome::Result(LiveProxyTestResult {
                    status: "reachable".into(),
                    proxy_url: Some("http://127.0.0.1:7890".into()),
                    source: Some("agent-custom".into()),
                    latency_ms: Some(5),
                    error_code: None,
                    issue: None,
                }),
            },
        );
        assert!(
            state
                .proxy_test_for("agent:codex", "agent:codex:http://127.0.0.1:7890")
                .is_some()
        );
        assert!(
            state
                .proxy_test_for("agent:codex", "agent:codex:http://127.0.0.1:7891")
                .is_none()
        );
    }

    #[test]
    fn sessions_pagination_dedupes_and_draft_fill_respects_user_edits() {
        let mut state = LiveAgentControlsState::default();
        state.merge_sessions_page(
            "claude-code".into(),
            LiveAgentSessionsPage {
                agent_id: "claude-code".into(),
                sessions: vec![LiveImportableSession {
                    session_id: "s-1".into(),
                    title: "First".into(),
                    updated_at: None,
                    cwd: None,
                    message_count: Some(2),
                    imported: false,
                    held: false,
                    model: None,
                    first_prompt: None,
                }],
                next_cursor: Some("c-2".into()),
            },
            false,
        );
        state.merge_sessions_page(
            "claude-code".into(),
            LiveAgentSessionsPage {
                agent_id: "claude-code".into(),
                sessions: vec![
                    LiveImportableSession {
                        session_id: "s-1".into(),
                        title: "Duplicate".into(),
                        updated_at: None,
                        cwd: None,
                        message_count: Some(2),
                        imported: false,
                        held: false,
                        model: None,
                        first_prompt: None,
                    },
                    LiveImportableSession {
                        session_id: "s-2".into(),
                        title: "Second".into(),
                        updated_at: None,
                        cwd: None,
                        message_count: Some(5),
                        imported: true,
                        held: false,
                        model: None,
                        first_prompt: None,
                    },
                ],
                next_cursor: None,
            },
            true,
        );
        match state.sessions.get("claude-code") {
            Some(LiveAgentSessionsLoad::Ready(page)) => {
                assert_eq!(page.sessions.len(), 2);
                assert_eq!(page.sessions[0].title, "First");
                assert_eq!(page.sessions[1].session_id, "s-2");
                assert!(page.next_cursor.is_none());
            }
            other => panic!("unexpected sessions state: {other:?}"),
        }

        state.draft_report_pending_fill = Some("Auto summary".into());
        assert_eq!(state.take_draft_fill("").as_deref(), Some("Auto summary"));
        state.draft_report_pending_fill = Some("Later overwrite".into());
        assert_eq!(state.take_draft_fill("User typed text"), None);
        assert!(state.draft_report_user_edited);
    }

    #[test]
    fn harness_program_wire_and_binary_dialog_epoch_guard_work() {
        let program: LiveHarnessProgram = serde_json::from_value(json!({
            "harnessId": "zcode",
            "command": "zcode",
            "onPath": true,
            "canChoose": true,
            "customProgram": true,
            "kettuCopy": false,
            "path": "/opt/zcode/zcode.cjs",
            "overridePath": "/opt/zcode/zcode.cjs",
            "movedTo": null,
            "foundPath": "/usr/local/bin/zcode",
            "missingPath": "/opt/old/zcode.cjs",
            "version": "1.2.3",
            "method": "npm",
            "envVariable": null,
            "problemKind": null,
            "problemReason": null,
            "unusedCommand": null,
            "unusedVersion": null,
            "unusedWhyKind": null,
            "unusedWhyDetail": null
        }))
        .unwrap();
        assert!(program.can_choose);
        assert!(program.custom_program);
        assert_eq!(program.path.as_deref(), Some("/opt/zcode/zcode.cjs"));
        assert_eq!(program.found_path.as_deref(), Some("/usr/local/bin/zcode"));

        let mut state = LiveAgentControlsState {
            agent_binary_dialog: Some(("zcode".into(), 3)),
            ..LiveAgentControlsState::default()
        };
        assert!(state.binary_busy_for("zcode"));
        assert!(!state.binary_busy_for("codex"));
        assert!(!state.finish_binary_dialog("zcode", 2));
        assert!(!state.finish_binary_dialog("codex", 3));
        assert!(state.finish_binary_dialog("zcode", 3));
        assert!(!state.binary_busy_for("zcode"));
        assert!(!state.finish_binary_dialog("zcode", 3));

        state.agent_programs.insert("zcode".into(), program);
        state.agent_binary_saving = Some((99, "zcode".into(), "setBinary"));
        state
            .agent_binary_error
            .insert("zcode".into(), "err".into());
        state.reveal_place_token = Some(77);
        state.expanded_official_account = Some("claude-code".into());
        state.env_errors.insert(
            ("codebuddy".into(), "CODEBUDDY_API_KEY".into()),
            "err".into(),
        );
        state.custom_model_error = Some("invalid".into());
        state.clear_agent_detail_ephemeral();
        assert!(state.expanded_official_account.is_none());
        assert!(state.env_errors.is_empty());
        assert!(state.custom_model_error.is_none());
        state.capabilities_collapsed.insert("pi".into());
        state.clear();
        assert!(state.agent_programs.is_empty());
        assert!(state.agent_binary_saving.is_none());
        assert!(state.agent_binary_error.is_empty());
        assert!(state.reveal_place_token.is_none());
        assert!(state.expanded_official_account.is_none());
        assert!(state.capabilities_collapsed.is_empty());
    }
}
