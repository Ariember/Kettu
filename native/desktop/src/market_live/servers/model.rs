//! Wire models and view-state types for the live Marketplace MCP servers module.

use serde::Deserialize;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ActiveTarget {
    Server(String),
    Community(String),
    LocalBundle,
    Terminal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ActivePanel {
    Install,
    BundleInstall,
    Keys,
    ToolDiffs,
    Calls,
    Logs,
    Settings,
    Terminal,
    UninstallConfirm,
    OAuthDisconnectConfirm,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ToolFilter {
    #[default]
    All,
    On,
    Off,
    Held,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CallRange {
    Hour,
    #[default]
    Day,
    Week,
    Month,
}

impl CallRange {
    pub(crate) const ALL: [Self; 4] = [Self::Hour, Self::Day, Self::Week, Self::Month];

    pub(crate) fn as_wire(self) -> &'static str {
        match self {
            Self::Hour => "hour",
            Self::Day => "day",
            Self::Week => "week",
            Self::Month => "month",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PendingKind {
    Detail,
    Community,
    Install,
    InstallCommunity,
    BundlePrepare,
    BundleCommit,
    BundleCancel,
    CheckUpdate,
    Mutate,
    SetKeys,
    Uninstall,
    AcceptTools,
    Check,
    Reconnect,
    StopInstance,
    OAuthConnect,
    OAuthReopen,
    OAuthCancel,
    OAuthDisconnect,
    DetectSignIn,
    Calls,
    Logs,
    TerminalList,
    TerminalPlan,
    TerminalOn,
    TerminalOffPlan,
    TerminalOff,
    TerminalDrift,
    TerminalResolve,
    TerminalBackups,
    TerminalRestore,
}

#[derive(Clone, Debug)]
pub(crate) struct PendingRequest {
    pub(crate) id: usize,
    pub(crate) kind: PendingKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServerOAuthState {
    pub(crate) phase: String,
    #[serde(default)]
    pub(crate) kind: Option<String>,
    #[serde(default)]
    pub(crate) opened_on_host: bool,
    #[serde(default)]
    pub(crate) user_code: Option<String>,
    #[serde(default)]
    pub(crate) verification_location: Option<String>,
    #[serde(default)]
    pub(crate) expires_at: Option<u64>,
    #[serde(default)]
    pub(crate) error_code: Option<String>,
}

impl ServerOAuthState {
    pub(crate) fn is_expired_at(&self, now_ms: u64) -> bool {
        self.phase == "expired" || self.expires_at.is_some_and(|exp| now_ms >= exp)
    }

    pub(crate) fn active_user_code(&self, now_ms: u64) -> Option<&str> {
        if self.phase != "waiting"
            || self.kind.as_deref() != Some("device")
            || self.is_expired_at(now_ms)
        {
            return None;
        }
        self.user_code.as_deref().filter(|code| !code.is_empty())
    }

    pub(crate) fn is_active_waiting(&self, now_ms: u64) -> bool {
        (self.phase == "waiting" || self.phase == "starting") && !self.is_expired_at(now_ms)
    }
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServerInputSpec {
    pub(crate) name: String,
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) secret: bool,
    #[serde(default)]
    pub(crate) required: bool,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) prefix: Option<String>,
    #[serde(default)]
    pub(crate) is_set: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StaticHeader {
    pub(crate) name: String,
    pub(crate) value: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServerSpecSummary {
    #[serde(rename = "type")]
    pub(crate) spec_type: String,
    pub(crate) transport: String,
    #[serde(default)]
    pub(crate) runs_preview: String,
    #[serde(default)]
    pub(crate) command_line: Option<String>,
    #[serde(default)]
    pub(crate) url: Option<String>,
    #[serde(default)]
    pub(crate) static_headers: Vec<StaticHeader>,
    #[serde(default)]
    pub(crate) has_oauth: bool,
    #[serde(default)]
    pub(crate) oauth_flow: Option<String>,
    #[serde(default)]
    pub(crate) inputs: Vec<ServerInputSpec>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServerRunSettings {
    pub(crate) mode: String,
    pub(crate) idle_minutes: u32,
    pub(crate) start_seconds: u32,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServerProjects {
    pub(crate) mode: String,
    #[serde(default)]
    pub(crate) selected_handles: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub(crate) enum ServerAgentsChoice {
    All(String),
    List(Vec<String>),
}

impl ServerAgentsChoice {
    pub(crate) fn is_all(&self) -> bool {
        matches!(self, Self::All(s) if s == "all")
    }

    pub(crate) fn includes(&self, agent_id: &str) -> bool {
        match self {
            Self::All(s) => s == "all",
            Self::List(list) => list.iter().any(|id| id == agent_id),
        }
    }

    pub(crate) fn to_list(&self, all_ids: &[String]) -> Vec<String> {
        match self {
            Self::All(_) => all_ids.to_vec(),
            Self::List(list) => list.clone(),
        }
    }
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InstalledServerInfo {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) title: String,
    pub(crate) source: String,
    #[serde(default)]
    pub(crate) version: Option<String>,
    #[serde(default)]
    pub(crate) on: bool,
    pub(crate) agents: ServerAgentsChoice,
    pub(crate) run: ServerRunSettings,
    #[serde(default)]
    pub(crate) tools_off: Vec<String>,
    pub(crate) projects: ServerProjects,
    #[serde(default)]
    pub(crate) terminal: bool,
    #[serde(default)]
    pub(crate) from_plugin: bool,
    #[serde(default)]
    pub(crate) can_edit_endpoint: bool,
    #[serde(default)]
    pub(crate) can_uninstall: bool,
    #[serde(default)]
    pub(crate) keys_set: Vec<String>,
    #[serde(default)]
    pub(crate) update_version: Option<String>,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServerStatus {
    pub(crate) run_state: String,
    #[serde(default)]
    pub(crate) instances: usize,
    #[serde(default)]
    pub(crate) tools_count: Option<usize>,
    #[serde(default)]
    pub(crate) active_tools_count: Option<usize>,
    #[serde(default)]
    pub(crate) connection_state: Option<String>,
    #[serde(default)]
    pub(crate) connection_account: Option<String>,
    #[serde(default)]
    pub(crate) check_state: Option<String>,
    #[serde(default)]
    pub(crate) check_reason: Option<String>,
    #[serde(default)]
    pub(crate) pending_tool_changes: usize,
    #[serde(default)]
    pub(crate) last_used_at: Option<u64>,
    #[serde(default)]
    pub(crate) last_used_agent_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServerToolRow {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) summary: String,
    #[serde(default)]
    pub(crate) bytes: u64,
    #[serde(default)]
    pub(crate) tags: Vec<String>,
    #[serde(default)]
    pub(crate) off: bool,
    #[serde(default)]
    pub(crate) change: Option<String>,
    #[serde(default)]
    pub(crate) held: bool,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServerToolDiffRow {
    pub(crate) name: String,
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) description_changed: bool,
    #[serde(default)]
    pub(crate) before_description: Option<String>,
    #[serde(default)]
    pub(crate) after_description: Option<String>,
    #[serde(default)]
    pub(crate) schema_changed: bool,
    #[serde(default)]
    pub(crate) before_schema: Option<String>,
    #[serde(default)]
    pub(crate) after_schema: Option<String>,
    #[serde(default)]
    pub(crate) truncated: bool,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServerToolChanges {
    #[serde(default)]
    pub(crate) guard: Option<String>,
    #[serde(default)]
    pub(crate) added: Vec<String>,
    #[serde(default)]
    pub(crate) changed: Vec<String>,
    #[serde(default)]
    pub(crate) removed: Vec<String>,
    #[serde(default)]
    pub(crate) diffs: Vec<ServerToolDiffRow>,
    #[serde(default)]
    pub(crate) truncated: bool,
    #[serde(default)]
    pub(crate) diff_review_handle: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServerInstanceRow {
    pub(crate) handle: String,
    pub(crate) sharing: String,
    #[serde(default)]
    pub(crate) running: bool,
    #[serde(default)]
    pub(crate) for_current_session: bool,
    #[serde(default)]
    pub(crate) folder_label: String,
    #[serde(default)]
    pub(crate) started_at: Option<u64>,
    #[serde(default)]
    pub(crate) last_call_at: Option<u64>,
    #[serde(default)]
    pub(crate) stops_at: Option<u64>,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServerSessionState {
    pub(crate) run_state: String,
    #[serde(default)]
    pub(crate) instances: usize,
    #[serde(default)]
    pub(crate) tools: Option<usize>,
    #[serde(default)]
    pub(crate) tokens: Option<u64>,
    #[serde(default)]
    pub(crate) off: bool,
    #[serde(default)]
    pub(crate) routed: bool,
    #[serde(default)]
    pub(crate) project: bool,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AvailableAgent {
    pub(crate) id: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) carry: Option<String>,
    #[serde(default)]
    pub(crate) tokens: Option<u64>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AvailableProject {
    pub(crate) handle: String,
    pub(crate) name: String,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TerminalTargetSummary {
    pub(crate) target: String,
    pub(crate) label: String,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TerminalSummary {
    #[serde(default)]
    pub(crate) active_count: usize,
    #[serde(default)]
    pub(crate) total_count: usize,
    #[serde(default)]
    pub(crate) active_targets: Vec<TerminalTargetSummary>,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServerDetail {
    pub(crate) kind: String,
    pub(crate) server_id: String,
    #[serde(default)]
    pub(crate) listing_id: Option<String>,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) publisher: String,
    #[serde(default)]
    pub(crate) official: bool,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) version: Option<String>,
    #[serde(default)]
    pub(crate) updated: Option<String>,
    #[serde(default)]
    pub(crate) brand: Option<String>,
    #[serde(default)]
    pub(crate) website_host: Option<String>,
    #[serde(default)]
    pub(crate) repository_host: Option<String>,
    #[serde(default)]
    pub(crate) spec: Option<ServerSpecSummary>,
    #[serde(default)]
    pub(crate) installed: Option<InstalledServerInfo>,
    #[serde(default)]
    pub(crate) status: Option<ServerStatus>,
    #[serde(default)]
    pub(crate) tools: Option<Vec<ServerToolRow>>,
    #[serde(default)]
    pub(crate) tool_changes: Option<ServerToolChanges>,
    #[serde(default)]
    pub(crate) instances: Vec<ServerInstanceRow>,
    #[serde(default)]
    pub(crate) session_state: Option<ServerSessionState>,
    #[serde(default)]
    pub(crate) oauth: Option<ServerOAuthState>,
    #[serde(default)]
    pub(crate) available_agents: Vec<AvailableAgent>,
    #[serde(default)]
    pub(crate) available_projects: Vec<AvailableProject>,
    #[serde(default)]
    pub(crate) terminal_summary: TerminalSummary,
    #[serde(default)]
    pub(crate) has_bundle: bool,
    #[serde(default)]
    pub(crate) bundle: Option<CommunityBundleSummary>,
    #[serde(default)]
    pub(crate) can_mutate: bool,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CommunityBundleSummary {
    pub(crate) from: String,
    #[serde(default)]
    pub(crate) size: Option<u64>,
    #[serde(default)]
    pub(crate) host: Option<String>,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BundleInputSpec {
    pub(crate) key: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(rename = "type")]
    pub(crate) input_type: String,
    #[serde(default)]
    pub(crate) secret: bool,
    #[serde(default)]
    pub(crate) required: bool,
    #[serde(default)]
    pub(crate) multiple: bool,
    #[serde(default)]
    pub(crate) default_value: Option<String>,
    #[serde(default)]
    pub(crate) previous_value: Option<String>,
    #[serde(default)]
    pub(crate) min: Option<f64>,
    #[serde(default)]
    pub(crate) max: Option<f64>,
    #[serde(default)]
    pub(crate) env: Option<String>,
    #[serde(default)]
    pub(crate) args: bool,
    #[serde(default)]
    pub(crate) kept_in_store: bool,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BundlePlan {
    #[serde(default)]
    pub(crate) handle: Option<String>,
    pub(crate) source: String,
    #[serde(default)]
    pub(crate) listing_id: Option<String>,
    #[serde(default)]
    pub(crate) update: bool,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) version: String,
    #[serde(rename = "type")]
    pub(crate) bundle_type: String,
    #[serde(default)]
    pub(crate) runs: String,
    #[serde(default)]
    pub(crate) blocked: Option<String>,
    #[serde(default)]
    pub(crate) inputs: Vec<BundleInputSpec>,
    #[serde(default)]
    pub(crate) available_agents: Vec<AvailableAgent>,
    #[serde(default)]
    pub(crate) can_mutate: bool,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BundlePrepareResponse {
    #[serde(default)]
    pub(crate) auto_committed: bool,
    #[serde(default)]
    pub(crate) detail: Option<ServerDetail>,
    #[serde(default)]
    pub(crate) plan: Option<BundlePlan>,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CommunityServerDetail {
    pub(crate) listing_id: String,
    pub(crate) state: String,
    #[serde(default)]
    pub(crate) handle: Option<String>,
    #[serde(default)]
    pub(crate) slug: Option<String>,
    #[serde(default)]
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) about: Option<String>,
    #[serde(default)]
    pub(crate) kind: Option<String>,
    #[serde(default)]
    pub(crate) official: bool,
    #[serde(default)]
    pub(crate) version: Option<String>,
    #[serde(default)]
    pub(crate) installs: Option<u64>,
    #[serde(default)]
    pub(crate) updated_at: Option<String>,
    #[serde(default)]
    pub(crate) has_server: bool,
    #[serde(default)]
    pub(crate) has_bundle: bool,
    #[serde(default)]
    pub(crate) bundle: Option<CommunityBundleSummary>,
    #[serde(default)]
    pub(crate) can_mutate: bool,
    #[serde(default)]
    pub(crate) available_agents: Vec<AvailableAgent>,
    #[serde(default)]
    pub(crate) server_detail: Option<Box<ServerDetail>>,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CheckUpdateResponse {
    pub(crate) server_id: String,
    #[serde(default)]
    pub(crate) current_version: Option<String>,
    #[serde(default)]
    pub(crate) latest_version: Option<String>,
    #[serde(default)]
    pub(crate) has_update: bool,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OAuthReopenResponse {
    pub(crate) server_id: String,
    #[serde(default)]
    pub(crate) opened: bool,
    #[serde(default)]
    pub(crate) oauth: Option<ServerOAuthState>,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DetectSignInResponse {
    #[serde(default)]
    pub(crate) server_id: Option<String>,
    #[serde(default)]
    pub(crate) detected: bool,
    #[serde(default)]
    pub(crate) oauth_flow: Option<String>,
    #[serde(default)]
    pub(crate) detail: Option<ServerDetail>,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServerCallRow {
    pub(crate) at: u64,
    pub(crate) tool: String,
    #[serde(default)]
    pub(crate) agent_id: Option<String>,
    #[serde(default)]
    pub(crate) in_session: bool,
    #[serde(default)]
    pub(crate) app: Option<String>,
    #[serde(default)]
    pub(crate) folder_label: Option<String>,
    #[serde(default)]
    pub(crate) ms: u64,
    #[serde(default)]
    pub(crate) bytes: u64,
    pub(crate) result: String,
    #[serde(default)]
    pub(crate) error: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServerCallsResponse {
    #[serde(default)]
    pub(crate) calls: Vec<ServerCallRow>,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServerLogEntry {
    #[serde(default)]
    pub(crate) instance_handle: Option<String>,
    #[serde(default)]
    pub(crate) folder_label: String,
    #[serde(default)]
    pub(crate) running: bool,
    #[serde(default)]
    pub(crate) text: String,
    #[serde(default)]
    pub(crate) truncated: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServerLogsResponse {
    #[serde(default)]
    pub(crate) logs: Vec<ServerLogEntry>,
    #[serde(default)]
    pub(crate) instances: Vec<ServerInstanceRow>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TerminalRow {
    pub(crate) target: String,
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) is_app: bool,
    #[serde(default)]
    pub(crate) file_label: String,
    #[serde(default)]
    pub(crate) on: bool,
    #[serde(default)]
    pub(crate) unsupported: Option<String>,
    #[serde(default)]
    pub(crate) own: usize,
    #[serde(default)]
    pub(crate) backed_up_at: Option<u64>,
    #[serde(default)]
    pub(crate) changed: usize,
    #[serde(default)]
    pub(crate) error: Option<String>,
    #[serde(default)]
    pub(crate) shared_labels: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TerminalListResponse {
    #[serde(default)]
    pub(crate) rows: Vec<TerminalRow>,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TerminalFileChange {
    pub(crate) file_label: String,
    #[serde(default)]
    pub(crate) keys: Vec<String>,
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) tools: usize,
    #[serde(default)]
    pub(crate) before: String,
    #[serde(default)]
    pub(crate) after: String,
    #[serde(default)]
    pub(crate) truncated: bool,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TerminalImportItem {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) command: String,
    #[serde(default)]
    pub(crate) keys: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TerminalPlanEntry {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) replaces: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TerminalPlan {
    pub(crate) target: String,
    pub(crate) plan_handle: String,
    #[serde(default)]
    pub(crate) files: Vec<TerminalFileChange>,
    #[serde(default)]
    pub(crate) imports: Vec<TerminalImportItem>,
    #[serde(default)]
    pub(crate) entries: Vec<TerminalPlanEntry>,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TerminalOffPlan {
    pub(crate) target: String,
    #[serde(default)]
    pub(crate) back: Vec<TerminalImportItem>,
    #[serde(default)]
    pub(crate) removed: Vec<String>,
    #[serde(default)]
    pub(crate) tools: usize,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TerminalDriftRow {
    pub(crate) name: String,
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) command: Option<String>,
    #[serde(default)]
    pub(crate) keys: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TerminalDriftResponse {
    pub(crate) target: String,
    #[serde(default)]
    pub(crate) drifts: Vec<TerminalDriftRow>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TerminalBackupRow {
    pub(crate) id: String,
    pub(crate) at: u64,
    pub(crate) reason: String,
    #[serde(default)]
    pub(crate) servers: usize,
    #[serde(default)]
    pub(crate) first: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TerminalBackupsResponse {
    pub(crate) target: String,
    #[serde(default)]
    pub(crate) backups: Vec<TerminalBackupRow>,
}

#[derive(Clone, Debug)]
pub(crate) enum TerminalModal {
    TurnOn {
        plan: TerminalPlan,
        show_diff: bool,
    },
    TurnOff(TerminalOffPlan),
    Drift {
        target: String,
        rows: Vec<TerminalDriftRow>,
        choices: Vec<(String, bool)>, // true = keep file, false = restore kettu
    },
    Backups {
        target: String,
        rows: Vec<TerminalBackupRow>,
    },
}

#[derive(Deserialize)]
#[serde(tag = "event")]
pub(crate) enum ServerPushEvent {
    #[serde(rename = "servers.oauth", rename_all = "camelCase")]
    OAuth {
        server_id: String,
        #[serde(default)]
        connection_state: Option<String>,
        #[serde(default)]
        oauth: Option<ServerOAuthState>,
        #[serde(default)]
        removed_fresh: bool,
    },
    #[serde(rename = "servers.changed", rename_all = "camelCase")]
    Changed { scope: String },
}
