//! Live marketplace state and service protocol handling for GPUI `--live` mode.
//! Keeps local snapshot reads separate from asynchronous remote discovery so
//! network errors or slow registries never block local plugin/MCP management.
mod channels;
pub(crate) mod computers;
pub(crate) mod contributions;
pub(crate) mod controls;
mod directory;
pub(crate) mod images;
pub(crate) mod install;
pub(crate) mod manual_mcp;
pub(crate) mod mcp_extras;
pub(crate) mod nativeext;
pub(crate) mod publish;
pub(crate) mod servers;
pub(crate) mod skills;
pub(crate) mod slots;
pub(crate) mod views;

use std::collections::{BTreeSet, HashMap};
use std::ops::Deref;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{ClipboardItem, Context, Window};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Page, Workbench,
    catalog::{InstalledFilter, MarketKindFilter, MarketSpace},
    ui::Theme,
};

pub(crate) use self::manual_mcp::{
    ManualMcpBlocked, ManualMcpCandidateSource, ManualMcpOperation, ManualMcpRequestKind,
    ManualMcpRow, ManualMcpState, ManualMcpTransport, manual_mcp_blocked_detail,
    manual_mcp_blocked_label, manual_mcp_draft_problem_label, manual_mcp_error_label,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum RemoteSourceState {
    #[default]
    Idle,
    Loading,
    Ready,
    Error,
    Disabled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RemoteSource {
    All,
    Catalog,
    Skills,
    OwnPlugins,
    Community,
}

impl RemoteSource {
    pub(crate) fn as_wire(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Catalog => "catalog",
            Self::Skills => "skills",
            Self::OwnPlugins => "ownPlugins",
            Self::Community => "community",
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteStates {
    #[serde(default)]
    pub(crate) catalog: RemoteSourceState,
    #[serde(default)]
    pub(crate) skills: RemoteSourceState,
    #[serde(default)]
    pub(crate) own_plugins: RemoteSourceState,
    #[serde(default)]
    pub(crate) community: RemoteSourceState,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveCatalogServer {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) publisher: String,
    #[serde(default)]
    pub(crate) official: bool,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) version: String,
    #[serde(default)]
    pub(crate) updated: Option<String>,
    #[serde(default)]
    pub(crate) brand: Option<String>,
    #[serde(default)]
    pub(crate) transport: String,
    #[serde(default)]
    pub(crate) requires_auth: bool,
    #[serde(default)]
    pub(crate) required_inputs_count: usize,
    #[serde(default)]
    pub(crate) has_secret_inputs: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveCatalogSection {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) items: Vec<LiveCatalogServer>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveCatalogData {
    #[serde(default)]
    pub(crate) sections: Vec<LiveCatalogSection>,
    #[serde(default)]
    pub(crate) has_error: bool,
}

impl LiveCatalogData {
    pub(crate) fn server(&self, id: &str) -> Option<&LiveCatalogServer> {
        self.sections
            .iter()
            .flat_map(|section| &section.items)
            .find(|server| server.id == id)
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveCatalogSkill {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) publisher: String,
    #[serde(default)]
    pub(crate) official: bool,
    #[serde(default)]
    pub(crate) trust: String,
    #[serde(default)]
    pub(crate) category: Option<String>,
    #[serde(default)]
    pub(crate) version: Option<String>,
    #[serde(default)]
    pub(crate) license: Option<String>,
    #[serde(default)]
    pub(crate) allowed_tools_count: usize,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveBuiltinSkill {
    pub(crate) name: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) group: Option<String>,
    #[serde(default)]
    pub(crate) disabled_by_group: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveAgentOwnSkill {
    pub(crate) agent_id: String,
    pub(crate) name: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) from_plugin: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveSkillsData {
    #[serde(default)]
    pub(crate) catalog: Vec<LiveCatalogSkill>,
    #[serde(default)]
    pub(crate) builtin: Vec<LiveBuiltinSkill>,
    #[serde(default)]
    pub(crate) own: Vec<LiveAgentOwnSkill>,
    #[serde(default)]
    pub(crate) has_error: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteSkillsPatch {
    #[serde(default)]
    catalog: Vec<LiveCatalogSkill>,
    #[serde(default)]
    own: Vec<LiveAgentOwnSkill>,
    #[serde(default)]
    has_error: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveCommunityItem {
    #[serde(default)]
    pub(crate) installed_id: Option<String>,
    pub(crate) id: String,
    pub(crate) handle: String,
    pub(crate) slug: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) description: String,
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) official: bool,
    #[serde(default)]
    pub(crate) version: Option<String>,
    #[serde(default)]
    pub(crate) installs: Option<u64>,
    #[serde(default)]
    pub(crate) updated_at: String,
    #[serde(default)]
    pub(crate) category: Option<String>,
    #[serde(default)]
    pub(crate) tags: Vec<String>,
    #[serde(default)]
    pub(crate) runtime_tier: Option<String>,
    #[serde(default)]
    pub(crate) steps_count: usize,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveCommunityData {
    #[serde(default)]
    pub(crate) next: Option<String>,
    #[serde(default)]
    pub(crate) total: Option<usize>,
    #[serde(default)]
    pub(crate) has_error: bool,
    #[serde(default)]
    pub(crate) personal_error: bool,
    #[serde(default)]
    pub(crate) featured: Vec<LiveCommunityItem>,
    #[serde(default)]
    pub(crate) featured_error: bool,
    #[serde(default)]
    pub(crate) signed_in: bool,
    #[serde(default)]
    pub(crate) items: Vec<LiveCommunityItem>,
    #[serde(default)]
    pub(crate) yours: Vec<LiveCommunityItem>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LivePluginPermission {
    pub(crate) permission: String,
    pub(crate) risk: String,
    #[serde(default)]
    pub(crate) is_network: bool,
    #[serde(default)]
    pub(crate) domain: Option<String>,
    #[allow(dead_code)]
    #[serde(default)]
    pub(crate) name_key: Option<String>,
    #[allow(dead_code)]
    #[serde(default)]
    pub(crate) description_key: Option<String>,
    #[serde(default)]
    pub(crate) unknown: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub(crate) enum LiveToolAgents {
    #[allow(dead_code)]
    All(String),
    List(Vec<String>),
}

impl Default for LiveToolAgents {
    fn default() -> Self {
        Self::All("all".to_owned())
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(transparent)]
pub(crate) struct LiveInstalledPlugin(Box<LiveInstalledPluginData>);

impl Deref for LiveInstalledPlugin {
    type Target = LiveInstalledPluginData;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveInstalledPluginData {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) channels: Vec<channels::Channel>,
    pub(crate) name: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) version: Option<String>,
    #[serde(default)]
    pub(crate) author: Option<String>,
    #[serde(default)]
    pub(crate) license: Option<String>,
    #[serde(default)]
    pub(crate) source_kind: String,
    #[serde(default)]
    pub(crate) origin: Option<String>,
    #[serde(default)]
    pub(crate) development: bool,
    #[serde(default)]
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) state: String,
    #[serde(default)]
    pub(crate) script_state: Option<String>,
    #[serde(default)]
    pub(crate) status: Option<String>,
    #[serde(default)]
    pub(crate) native: bool,
    #[serde(default)]
    pub(crate) has_script: bool,
    #[serde(default)]
    pub(crate) has_update: bool,
    #[serde(default)]
    pub(crate) has_held_update: bool,
    #[serde(default)]
    pub(crate) has_update_error: bool,
    #[serde(default)]
    pub(crate) has_previous: bool,
    #[serde(default)]
    pub(crate) skills_count: usize,
    #[serde(default)]
    pub(crate) servers_count: usize,
    #[serde(default)]
    pub(crate) workflows_count: usize,
    #[serde(default)]
    pub(crate) commands_count: usize,
    #[serde(default)]
    pub(crate) roles_count: usize,
    #[serde(default)]
    pub(crate) themes_count: usize,
    #[serde(default)]
    pub(crate) templates_count: usize,
    #[serde(default)]
    pub(crate) tools_count: usize,
    #[serde(default)]
    pub(crate) missing_settings_count: usize,
    #[serde(default)]
    pub(crate) secrets_set_count: usize,
    #[serde(default)]
    pub(crate) permissions: Vec<LivePluginPermission>,
    #[serde(default)]
    pub(crate) active_memory_layers: Vec<String>,
    #[serde(default)]
    pub(crate) tool_agents: LiveToolAgents,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveAgentOwnPlugin {
    pub(crate) id: String,
    pub(crate) harness: String,
    pub(crate) agent_id: String,
    #[serde(default)]
    pub(crate) version: Option<String>,
    #[serde(default)]
    pub(crate) scope: String,
    #[serde(default)]
    pub(crate) enabled: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LivePluginsData {
    #[serde(default)]
    pub(crate) installed: Vec<LiveInstalledPlugin>,
    #[serde(default)]
    pub(crate) own: Vec<LiveAgentOwnPlugin>,
    #[serde(default)]
    pub(crate) has_error: bool,
    #[serde(default)]
    pub(crate) own_has_error: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OwnPluginsPatch {
    #[serde(default)]
    own: Vec<LiveAgentOwnPlugin>,
    #[serde(default)]
    own_has_error: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveBuiltinMcpTool {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) description: String,
    pub(crate) group: String,
    #[serde(default)]
    pub(crate) asks: bool,
    #[serde(default)]
    pub(crate) off: bool,
    #[serde(default)]
    pub(crate) read_only: bool,
    #[serde(default)]
    pub(crate) locked: bool,
    #[serde(default)]
    pub(crate) bytes: u64,
    #[serde(default)]
    pub(crate) always_load: bool,
    #[serde(default)]
    pub(crate) core: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveBuiltinMcpAgent {
    pub(crate) id: String,
    pub(crate) name: String,
    #[serde(default = "default_true_bool")]
    pub(crate) runs: bool,
    #[serde(default)]
    pub(crate) active: Option<bool>,
    #[serde(default = "default_true_bool")]
    pub(crate) mcp_http: bool,
}

fn default_true_bool() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveBuiltinMcpPlace {
    pub(crate) agent_id: String,
    #[serde(default)]
    pub(crate) exists: bool,
    #[serde(default)]
    pub(crate) list_command: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveBuiltinMcp {
    pub(crate) name: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) running: bool,
    #[serde(default)]
    pub(crate) has_error: bool,
    #[serde(default)]
    pub(crate) tools_count: usize,
    #[serde(default)]
    pub(crate) active_tools_count: usize,
    #[serde(default)]
    pub(crate) tools: Vec<LiveBuiltinMcpTool>,
    #[serde(default)]
    pub(crate) places: Vec<LiveBuiltinMcpPlace>,
    #[serde(default)]
    pub(crate) external_enabled: bool,
    #[serde(default)]
    pub(crate) disabled_groups: Vec<String>,
    #[serde(default)]
    pub(crate) disabled_tools: Vec<String>,
    #[serde(default)]
    pub(crate) off_agents: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveMcpAgentCost {
    pub(crate) agent_id: String,
    pub(crate) carry: String,
    #[serde(default)]
    pub(crate) tokens: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveMcpToolInfo {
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

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveMcpServerStatus {
    pub(crate) server_id: String,
    #[serde(default)]
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) title: String,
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
    pub(crate) check_state: Option<String>,
    #[serde(default)]
    pub(crate) check_reason: Option<String>,
    #[serde(default)]
    pub(crate) pending_tool_changes: usize,
    #[serde(default)]
    pub(crate) keys_set_count: usize,
    #[serde(default)]
    pub(crate) agents: Vec<LiveMcpAgentCost>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveMcpData {
    #[serde(default)]
    pub(crate) builtin: Option<LiveBuiltinMcp>,
    #[serde(default)]
    pub(crate) servers: Vec<LiveMcpServerStatus>,
    #[serde(default)]
    pub(crate) has_error: bool,
    #[serde(default)]
    pub(crate) insight_has_error: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MarketOverview {
    #[serde(default)]
    pub(crate) cloud_enabled: bool,
    #[serde(default)]
    pub(crate) signed_in: bool,
    #[serde(default)]
    pub(crate) remote: RemoteStates,
    #[serde(default)]
    pub(crate) catalog: LiveCatalogData,
    #[serde(default)]
    pub(crate) skills: LiveSkillsData,
    #[serde(default)]
    pub(crate) community: LiveCommunityData,
    #[serde(default)]
    pub(crate) plugins: LivePluginsData,
    #[serde(default)]
    pub(crate) mcp: LiveMcpData,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiscoverAck {
    #[serde(default)]
    remote: RemoteStates,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MarketSearchResponse {
    #[serde(default)]
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) next: Option<String>,
    #[serde(default)]
    pub(crate) total: Option<usize>,
    pub(crate) query: String,
    #[serde(default)]
    pub(crate) mcp: Vec<LiveCatalogServer>,
    #[serde(default)]
    pub(crate) community: Vec<LiveCommunityItem>,
    #[serde(default)]
    pub(crate) mcp_has_error: bool,
    #[serde(default)]
    pub(crate) community_has_error: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LivePluginSettingSummary {
    #[serde(rename = "type")]
    pub(crate) setting_type: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) required: bool,
    #[serde(default)]
    pub(crate) is_set: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveSkillFile {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) size: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveCommunityAdds {
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) items: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveMcpInstance {
    pub(crate) sharing: String,
    #[serde(default)]
    pub(crate) running: bool,
    #[serde(default)]
    pub(crate) for_current_session: bool,
    #[serde(default)]
    pub(crate) started_at: Option<u64>,
    #[serde(default)]
    pub(crate) last_call_at: Option<u64>,
    #[serde(default)]
    pub(crate) stops_at: Option<u64>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveMcpSessionState {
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

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveMcpToolDiff {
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

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveMcpOAuthState {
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

impl LiveMcpOAuthState {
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

pub(crate) fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveMcpDetail {
    pub(crate) status: LiveMcpServerStatus,
    #[serde(default)]
    pub(crate) tools: Option<Vec<LiveMcpToolInfo>>,
    #[serde(default)]
    pub(crate) tool_guard: Option<String>,
    #[serde(default)]
    pub(crate) added_tools: Vec<String>,
    #[serde(default)]
    pub(crate) changed_tools: Vec<String>,
    #[serde(default)]
    pub(crate) removed_tools: Vec<String>,
    #[serde(default)]
    pub(crate) tool_diffs: Vec<LiveMcpToolDiff>,
    #[serde(default)]
    pub(crate) tool_diff_truncated: bool,
    #[serde(default)]
    pub(crate) diff_review_handle: Option<String>,
    #[serde(default)]
    pub(crate) instances: Vec<LiveMcpInstance>,
    #[serde(default)]
    pub(crate) instances_error: bool,
    #[serde(default)]
    pub(crate) session_state: Option<LiveMcpSessionState>,
    #[serde(default)]
    pub(crate) oauth: Option<LiveMcpOAuthState>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
#[allow(clippy::large_enum_variant)]
pub(crate) enum LiveDetailPayload {
    #[serde(rename_all = "camelCase")]
    Plugin {
        plugin: LiveInstalledPlugin,
        #[serde(default)]
        skill_names: Vec<String>,
        #[serde(default)]
        server_names: Vec<String>,
        #[serde(default)]
        command_names: Vec<String>,
        #[serde(default)]
        role_names: Vec<String>,
        #[serde(default)]
        workflow_names: Vec<String>,
        #[serde(default)]
        theme_names: Vec<String>,
        #[serde(default)]
        template_names: Vec<String>,
        #[serde(default)]
        tool_names: Vec<String>,
        #[serde(default)]
        settings: Vec<LivePluginSettingSummary>,
        #[serde(default)]
        warnings_count: usize,
    },
    Mcp(Box<LiveMcpDetail>),
    #[serde(rename_all = "camelCase")]
    Skill {
        title: String,
        #[serde(default)]
        description: String,
        #[serde(default)]
        markdown_preview: String,
        #[serde(default)]
        files: Vec<LiveSkillFile>,
        #[serde(default)]
        truncated: bool,
    },
    #[serde(rename = "builtin-skill", rename_all = "camelCase")]
    BuiltinSkill {
        title: String,
        #[serde(default)]
        description: String,
        #[serde(default)]
        markdown_preview: String,
        #[serde(default)]
        files: Vec<LiveSkillFile>,
        #[serde(default)]
        truncated: bool,
    },
    #[serde(rename_all = "camelCase")]
    Community {
        state: String,
        #[serde(default)]
        item: Option<LiveCommunityItem>,
        #[serde(default)]
        about: Option<String>,
        #[serde(default)]
        screenshot_count: usize,
        #[serde(default)]
        adds: Vec<LiveCommunityAdds>,
        #[serde(default)]
        has_server: bool,
        #[serde(default)]
        has_bundle: bool,
        #[serde(default)]
        can_preview_install: bool,
    },
    #[serde(rename = "builtin-kettu", rename_all = "camelCase")]
    BuiltinKettu {
        builtin: LiveBuiltinMcp,
    },
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MarketDetailResponse {
    pub(crate) kind: String,
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) detail: Option<LiveDetailPayload>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PluginToggleResponse {
    plugin: LiveInstalledPlugin,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LivePluginPreviewServer {
    pub(crate) name: String,
    pub(crate) server_type: String,
    pub(crate) host: String,
    #[serde(default)]
    pub(crate) command: Option<String>,
    #[serde(default)]
    pub(crate) risk: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LivePluginPreviewGroup {
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) items: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LivePluginSkippedSkill {
    pub(crate) name: String,
    pub(crate) from: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LivePluginRecallNotice {
    pub(crate) id: String,
    pub(crate) reason: String,
    #[serde(default)]
    pub(crate) advice: Option<String>,
    #[allow(dead_code)]
    #[serde(default)]
    pub(crate) recalled_at: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LivePluginProgramPreview {
    #[serde(default)]
    pub(crate) bar: Option<String>,
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default)]
    pub(crate) size_bytes: Option<u64>,
    #[serde(default)]
    pub(crate) from_folder: bool,
    #[serde(default)]
    pub(crate) start: Option<String>,
    #[allow(dead_code)]
    #[serde(default)]
    pub(crate) headless: bool,
    #[serde(default)]
    pub(crate) hosted_build: Option<bool>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LivePluginRequiredPackage {
    #[allow(dead_code)]
    pub(crate) name: String,
    pub(crate) title: String,
    #[allow(dead_code)]
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) version: String,
    #[allow(dead_code)]
    #[serde(default)]
    pub(crate) license: Option<String>,
    #[serde(default)]
    pub(crate) native: bool,
    #[serde(default)]
    pub(crate) has_script: bool,
    #[serde(default)]
    pub(crate) script_api: Option<u32>,
    #[serde(default)]
    pub(crate) permissions: Vec<LivePluginPermission>,
    #[serde(default)]
    pub(crate) events: Vec<String>,
    #[serde(default)]
    pub(crate) servers: Vec<LivePluginPreviewServer>,
    #[serde(default)]
    pub(crate) adds: Vec<LivePluginPreviewGroup>,
    #[serde(default)]
    pub(crate) skipped_skills: Vec<LivePluginSkippedSkill>,
    #[serde(default)]
    pub(crate) program: Option<LivePluginProgramPreview>,
    #[allow(dead_code)]
    #[serde(default)]
    pub(crate) has_ignored_hooks: bool,
    #[allow(dead_code)]
    #[serde(default)]
    pub(crate) warnings_count: usize,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LivePluginRequiredPreview {
    pub(crate) plugin: String,
    pub(crate) state: String,
    #[serde(default)]
    pub(crate) title: Option<String>,
    #[allow(dead_code)]
    #[serde(default)]
    pub(crate) plugin_id: Option<String>,
    #[serde(default)]
    pub(crate) plan: Option<LivePluginRequiredPackage>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LivePluginInstallPreview {
    #[serde(default)]
    pub(crate) installable: bool,
    #[serde(default)]
    pub(crate) handle: Option<String>,
    #[serde(default)]
    pub(crate) refusal_reason: Option<String>,
    #[serde(default)]
    pub(crate) blocked_reason: Option<String>,
    #[allow(dead_code)]
    #[serde(default)]
    pub(crate) source_kind: String,
    #[serde(default)]
    pub(crate) source_label: String,
    #[serde(default)]
    pub(crate) from_archive: bool,
    #[serde(default)]
    pub(crate) development: bool,
    #[serde(default)]
    pub(crate) listing_id: String,
    pub(crate) name: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) publisher: String,
    #[serde(default)]
    pub(crate) official: bool,
    #[serde(default)]
    pub(crate) version: String,
    #[serde(default)]
    pub(crate) license: Option<String>,
    #[serde(default)]
    pub(crate) replaces: bool,
    #[allow(dead_code)]
    #[serde(default)]
    pub(crate) replaces_plugin_id: Option<String>,
    #[serde(default)]
    pub(crate) native: bool,
    #[serde(default)]
    pub(crate) has_script: bool,
    #[serde(default)]
    pub(crate) script_api: Option<u32>,
    #[serde(default)]
    pub(crate) permissions: Vec<LivePluginPermission>,
    #[serde(default)]
    pub(crate) events: Vec<String>,
    #[serde(default)]
    pub(crate) servers: Vec<LivePluginPreviewServer>,
    #[serde(default)]
    pub(crate) adds: Vec<LivePluginPreviewGroup>,
    #[serde(default)]
    pub(crate) skipped_skills: Vec<LivePluginSkippedSkill>,
    #[serde(default)]
    pub(crate) recall: Option<LivePluginRecallNotice>,
    #[serde(default)]
    pub(crate) program: Option<LivePluginProgramPreview>,
    #[serde(default)]
    pub(crate) requires: Vec<LivePluginRequiredPreview>,
    #[serde(default)]
    pub(crate) install_count: usize,
    #[serde(default)]
    pub(crate) has_ignored_hooks: bool,
    #[serde(default)]
    pub(crate) warnings_count: usize,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PluginInstallResponse {
    pub(crate) plugin: LiveInstalledPlugin,
    #[serde(default)]
    pub(crate) installed: Vec<LiveInstalledPlugin>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PluginUninstallResponse {
    plugin_id: String,
    #[serde(default)]
    undoable: bool,
    #[serde(default)]
    installed: Vec<LiveInstalledPlugin>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PluginRestoreResponse {
    plugin: LiveInstalledPlugin,
    #[serde(default)]
    installed: Vec<LiveInstalledPlugin>,
}

#[derive(Clone, Debug)]
pub(crate) struct LivePluginUninstallUndo {
    pub(crate) plugin_id: String,
    pub(crate) title: String,
    pub(crate) restoring: bool,
    pub(crate) error: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CheckMcpResponse {
    server_id: String,
    status: LiveMcpServerStatus,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReconnectSessionMcpResponse {
    server_id: String,
    status: LiveMcpServerStatus,
    #[serde(default)]
    session_state: Option<LiveMcpSessionState>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AcceptMcpToolsResponse {
    server_id: String,
    #[serde(default)]
    accepted_names: Vec<String>,
    detail: Box<LiveMcpDetail>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RetryBuiltinMcpResponse {
    builtin: LiveBuiltinMcp,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BuiltinAgentsResponse {
    #[serde(default)]
    agents: Vec<LiveBuiltinMcpAgent>,
    #[serde(default)]
    off_agents: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConnectMcpOAuthResponse {
    server_id: String,
    status: LiveMcpServerStatus,
    #[serde(default)]
    oauth: Option<LiveMcpOAuthState>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReopenMcpOAuthResponse {
    server_id: String,
    #[serde(default)]
    opened: bool,
    #[serde(default)]
    oauth: Option<LiveMcpOAuthState>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CancelMcpOAuthResponse {
    server_id: String,
    #[serde(default)]
    cancelled: bool,
    #[serde(default)]
    status: Option<LiveMcpServerStatus>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DisconnectMcpOAuthResponse {
    server_id: String,
    status: LiveMcpServerStatus,
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "camelCase")]
enum PushEvent {
    #[serde(rename_all = "camelCase")]
    Discover {
        source: String,
        #[serde(default)]
        remote: RemoteStates,
        #[serde(default)]
        catalog: Option<LiveCatalogData>,
        #[serde(default)]
        skills: Option<RemoteSkillsPatch>,
        #[serde(default)]
        own_plugins: Option<OwnPluginsPatch>,
        #[serde(default)]
        community: Option<LiveCommunityData>,
    },
    Changed {
        scope: String,
    },
    #[serde(rename = "mcpOAuth", rename_all = "camelCase")]
    McpOAuth {
        server_id: String,
        #[serde(default)]
        connection_state: Option<String>,
        #[serde(default)]
        oauth: Option<LiveMcpOAuthState>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LiveDetailTarget {
    BuiltinKettu,
    RemoteDesktop,
    InstalledPlugin(String),
    CatalogMcp(String),
    InstalledMcp(String),
    CatalogSkill(String),
    BuiltinSkill(String),
    Community(String),
}

impl LiveDetailTarget {
    pub(crate) fn rpc_args(&self) -> Option<(&'static str, &str)> {
        match self {
            Self::BuiltinKettu => Some(("builtin-kettu", "kettu")),
            Self::InstalledPlugin(id) => Some(("plugin", id.as_str())),
            Self::InstalledMcp(id) => Some(("mcp", id.as_str())),
            Self::BuiltinSkill(name) => Some(("builtin-skill", name.as_str())),
            Self::Community(id) => Some(("community", id.as_str())),
            Self::CatalogMcp(_) | Self::CatalogSkill(_) | Self::RemoteDesktop => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct PendingSlot {
    id: usize,
    token: u32,
}

#[derive(Clone, Debug)]
struct PendingSearch {
    id: usize,
    token: u32,
    query: String,
    kind: MarketKindFilter,
}

#[derive(Clone, Debug)]
struct PendingDetail {
    id: usize,
    token: u32,
    target: LiveDetailTarget,
}

#[derive(Clone, Debug)]
struct PendingInspect {
    id: usize,
    token: u32,
    listing_id: String,
}

#[derive(Clone, Debug)]
struct PendingInstall {
    id: usize,
    token: u32,
    listing_id: String,
}

#[derive(Clone, Debug)]
struct PendingUninstall {
    id: usize,
    token: u32,
    plugin_id: String,
}

#[derive(Clone, Debug)]
struct PendingMcpAccept {
    id: usize,
    token: u32,
    server_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExtensionPanel {
    Computers,
    Slots,
    Resources,
    Skills,
    Native,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) extension_panel: Option<ExtensionPanel>,
    pub(crate) bound_row: Option<usize>,
    channels: channels::State,
    pub(crate) mcp_extras: mcp_extras::State,
    pub(crate) contributions: contributions::State,
    pub(crate) controls: controls::State,
    pub(crate) directory: directory::State,
    pub(crate) images: images::State,
    pub(crate) slots: slots::State,
    pub(crate) computers: computers::State,
    pub(crate) install: install::State,
    pub(crate) nativeext: nativeext::State,
    pub(crate) publish: publish::State,
    pub(crate) servers: servers::State,
    pub(crate) skills: skills::State,
    pub(crate) views: views::State,
    pub(crate) overview: Option<MarketOverview>,
    pub(crate) overview_error: Option<String>,
    overview_pending: Option<PendingSlot>,
    discover_pending: Option<PendingSlot>,
    discover_requested: bool,
    local_dirty: bool,
    ignore_next_plugin_event: bool,

    pub(crate) space: Option<MarketSpace>,
    pub(crate) discover_kind: Option<MarketKindFilter>,
    pub(crate) installed_filter: Option<InstalledFilter>,
    pub(crate) sort: crate::catalog::MarketSort,
    pub(crate) sort_menu_open: bool,
    pub(crate) inbox_drawer_open: bool,
    pub(crate) skill_scenario: Option<crate::catalog::SkillScenario>,
    pub(crate) mcp_category: Option<crate::catalog::McpCategory>,
    pub(crate) last_checked_ms: Option<u64>,
    pub(crate) expanded_section: Option<String>,
    pub(crate) active_detail: Option<LiveDetailTarget>,

    pub(crate) search_result: Option<MarketSearchResponse>,
    pub(crate) search_error: Option<String>,
    pub(crate) last_searched_query: String,
    search_pending: Option<PendingSearch>,

    pub(crate) detail_data: Option<MarketDetailResponse>,
    pub(crate) detail_error: Option<String>,
    detail_pending: Option<PendingDetail>,

    pub(crate) install_preview: Option<LivePluginInstallPreview>,
    pub(crate) install_preview_error: Option<String>,
    pub(crate) install_error: Option<String>,
    inspect_pending: Option<PendingInspect>,
    install_pending: Option<PendingInstall>,

    pub(crate) uninstall_confirm: Option<(String, Option<String>)>,
    pub(crate) uninstall_error: Option<String>,
    uninstall_pending: Option<PendingUninstall>,
    pub(crate) uninstall_undo: Option<LivePluginUninstallUndo>,
    restore_pending: Option<PendingUninstall>,

    pub(crate) mcp_diff_review_open: bool,
    pub(crate) mcp_diff_selected: BTreeSet<String>,
    pub(crate) mcp_action_error: Option<String>,
    mcp_check_pending: HashMap<String, PendingSlot>,
    mcp_reconnect_pending: HashMap<String, PendingSlot>,
    mcp_accept_pending: Option<PendingMcpAccept>,
    builtin_retry_pending: Option<PendingSlot>,
    pub(crate) builtin_agents: Vec<LiveBuiltinMcpAgent>,
    pub(crate) builtin_off_agents: Option<Vec<String>>,
    pub(crate) builtin_agents_loaded: bool,
    builtin_agents_pending: Option<PendingSlot>,
    pub(crate) builtin_preset_menu_open: bool,
    pub(crate) builtin_expanded_groups: BTreeSet<String>,
    pub(crate) builtin_external_details_open: bool,

    pub(crate) mcp_oauth_states: HashMap<String, LiveMcpOAuthState>,
    pub(crate) mcp_oauth_disconnect_confirm: Option<String>,
    pub(crate) mcp_oauth_code_copied: Option<String>,
    mcp_oauth_connect_pending: HashMap<String, PendingSlot>,
    mcp_oauth_reopen_pending: HashMap<String, PendingSlot>,
    mcp_oauth_cancel_pending: HashMap<String, PendingSlot>,
    mcp_oauth_disconnect_pending: HashMap<String, PendingSlot>,

    pub(crate) manual_mcp: ManualMcpState,

    toggle_pending: HashMap<String, PendingSlot>,
}

enum ReceiveOutcome {
    Ignored,
    OverviewLoaded { start_discover: bool },
    LocalDirty,
    Updated,
    ToggleFailed { code: String },
    DiscardStalePlan { row: usize, handle: String },
    DiscardStaleManualMcp { row: usize },
    PluginInstalled { plugin_id: String, title: String },
    PluginInstallFailed { code: String },
    PluginUninstalled { plugin_id: String },
    PluginUninstallFailed { code: String },
    PluginRestored { plugin_id: String, title: String },
    PluginRestoreFailed { code: String },
    McpChecked { server_id: String },
    McpReconnected,
    McpToolsAccepted { count: usize },
    McpAcceptFailed { server_id: String, code: String },
    McpActionFailed { code: String },
    ManualMcpAdded,
    ManualMcpChanged { operation: ManualMcpOperation },
    ManualMcpActionFailed { code: String, refresh_manual: bool },
    McpOAuthConnected { server_id: String },
    McpOAuthReopened { opened: bool },
    McpOAuthCancelled { cancelled: bool },
    McpOAuthDisconnected { server_id: String },
    BuiltinRetried,
}

impl State {
    pub(crate) fn current_space(&self) -> MarketSpace {
        self.space.unwrap_or(MarketSpace::Discover)
    }

    pub(crate) fn current_discover_kind(&self) -> MarketKindFilter {
        self.discover_kind.unwrap_or(MarketKindFilter::All)
    }

    pub(crate) fn current_installed_filter(&self) -> InstalledFilter {
        self.installed_filter.unwrap_or(InstalledFilter::All)
    }

    fn invalidate_community(&mut self) {
        self.directory.clear_page();
        self.discover_pending = None;
        self.discover_requested = false;
        self.search_pending = None;
        self.search_result = None;
        self.last_searched_query.clear();
        if let Some(ov) = &mut self.overview {
            ov.community = LiveCommunityData::default();
            ov.signed_in = false;
            ov.remote.community = RemoteSourceState::Idle;
        }
    }

    pub(crate) fn retry_failed_directory_on_open(&mut self) {
        if self
            .overview
            .as_ref()
            .is_some_and(|ov| ov.remote.community == RemoteSourceState::Error)
        {
            self.discover_requested = false;
            self.directory.clear_page();
        } else if self.directory.error.is_some() {
            // A filtered page can fail while the discovery overview stays ready.
            self.directory.refresh();
        }
    }

    pub(crate) fn invalidate_installed(&mut self) {
        // An overview started before an external sync cannot describe the new selection.
        self.overview_pending = None;
        self.local_dirty = true;
    }

    pub(crate) fn is_overview_loading(&self) -> bool {
        self.overview_pending.is_some()
    }

    pub(crate) fn is_search_loading(&self) -> bool {
        self.search_pending.is_some() || self.directory.debounce.is_some()
    }

    pub(crate) fn is_detail_loading(&self) -> bool {
        self.detail_pending.is_some()
    }

    pub(crate) fn is_plugin_toggling(&self, plugin_id: &str) -> bool {
        self.toggle_pending.contains_key(plugin_id)
    }

    pub(crate) fn is_inspect_loading(&self, listing_id: &str) -> bool {
        self.inspect_pending
            .as_ref()
            .is_some_and(|p| p.listing_id == listing_id)
    }

    pub(crate) fn is_install_pending(&self, listing_id: &str) -> bool {
        self.install_pending
            .as_ref()
            .is_some_and(|p| p.listing_id == listing_id)
    }

    pub(crate) fn has_install_pending(&self) -> bool {
        self.install_pending.is_some()
    }

    pub(crate) fn is_uninstall_pending(&self, plugin_id: &str) -> bool {
        self.uninstall_pending
            .as_ref()
            .is_some_and(|p| p.plugin_id == plugin_id)
    }

    pub(crate) fn has_uninstall_pending(&self) -> bool {
        self.uninstall_pending.is_some()
    }

    pub(crate) fn is_mcp_checking(&self, server_id: &str) -> bool {
        self.mcp_check_pending.contains_key(server_id)
    }

    pub(crate) fn is_mcp_reconnecting(&self, server_id: &str) -> bool {
        self.mcp_reconnect_pending.contains_key(server_id)
    }

    pub(crate) fn is_mcp_accepting(&self, server_id: &str) -> bool {
        self.mcp_accept_pending
            .as_ref()
            .is_some_and(|p| p.server_id == server_id)
    }

    pub(crate) fn has_mcp_accept_pending(&self) -> bool {
        self.mcp_accept_pending.is_some()
    }

    pub(crate) fn is_builtin_retrying(&self) -> bool {
        self.builtin_retry_pending.is_some()
    }

    pub(crate) fn mcp_oauth_for(&self, server_id: &str) -> Option<&LiveMcpOAuthState> {
        self.mcp_oauth_states.get(server_id)
    }

    pub(crate) fn is_mcp_oauth_connecting(&self, server_id: &str) -> bool {
        self.mcp_oauth_connect_pending.contains_key(server_id)
    }

    pub(crate) fn is_mcp_oauth_reopening(&self, server_id: &str) -> bool {
        self.mcp_oauth_reopen_pending.contains_key(server_id)
    }

    pub(crate) fn is_mcp_oauth_cancelling(&self, server_id: &str) -> bool {
        self.mcp_oauth_cancel_pending.contains_key(server_id)
    }

    pub(crate) fn is_mcp_oauth_disconnecting(&self, server_id: &str) -> bool {
        self.mcp_oauth_disconnect_pending.contains_key(server_id)
    }

    pub(crate) fn is_mcp_oauth_busy(&self, server_id: &str) -> bool {
        self.is_mcp_oauth_connecting(server_id)
            || self.is_mcp_oauth_reopening(server_id)
            || self.is_mcp_oauth_cancelling(server_id)
            || self.is_mcp_oauth_disconnecting(server_id)
    }

    fn is_installed_oauth_server(&self, server_id: &str) -> bool {
        if let Some(detail) = self.detail_data.as_ref()
            && detail.kind == "mcp"
            && detail.id == server_id
            && let Some(LiveDetailPayload::Mcp(mcp)) = detail.detail.as_ref()
        {
            return mcp.status.connection_state.is_some();
        }
        self.overview.as_ref().is_some_and(|ov| {
            ov.mcp
                .servers
                .iter()
                .any(|s| s.server_id == server_id && s.connection_state.is_some())
        })
    }

    fn clear_mcp_oauth_transient_ui(&mut self) {
        self.mcp_oauth_disconnect_confirm = None;
        self.mcp_oauth_code_copied = None;
        let now = now_unix_ms();
        self.mcp_oauth_states.retain(|_, flow| {
            flow.is_active_waiting(now) && flow.kind.as_deref() != Some("device")
        });
    }

    fn update_mcp_connection_state(
        &mut self,
        server_id: &str,
        connection_state: Option<String>,
        oauth: Option<LiveMcpOAuthState>,
    ) {
        if let Some(conn) = connection_state.as_ref() {
            if let Some(ov) = self.overview.as_mut()
                && let Some(slot) = ov.mcp.servers.iter_mut().find(|s| s.server_id == server_id)
            {
                slot.connection_state = Some(conn.clone());
            }
            if let Some(detail) = self.detail_data.as_mut()
                && detail.kind == "mcp"
                && detail.id == server_id
                && let Some(LiveDetailPayload::Mcp(mcp)) = detail.detail.as_mut()
            {
                mcp.status.connection_state = Some(conn.clone());
            }
        }
        if let Some(next) = oauth {
            if next.active_user_code(now_unix_ms()).is_none()
                && self.mcp_oauth_code_copied.as_deref() == Some(server_id)
            {
                self.mcp_oauth_code_copied = None;
            }
            if let Some(detail) = self.detail_data.as_mut()
                && detail.kind == "mcp"
                && detail.id == server_id
                && let Some(LiveDetailPayload::Mcp(mcp)) = detail.detail.as_mut()
            {
                mcp.oauth = Some(next.clone());
            }
            self.mcp_oauth_states.insert(server_id.to_owned(), next);
        } else {
            self.mcp_oauth_states.remove(server_id);
            if self.mcp_oauth_code_copied.as_deref() == Some(server_id) {
                self.mcp_oauth_code_copied = None;
            }
            if self.mcp_oauth_disconnect_confirm.as_deref() == Some(server_id) {
                self.mcp_oauth_disconnect_confirm = None;
            }
            if let Some(detail) = self.detail_data.as_mut()
                && detail.kind == "mcp"
                && detail.id == server_id
                && let Some(LiveDetailPayload::Mcp(mcp)) = detail.detail.as_mut()
            {
                mcp.oauth = None;
            }
        }
    }

    fn take_preview_handle(&mut self) -> Option<String> {
        self.install_preview
            .as_mut()
            .and_then(|preview| preview.handle.take())
    }

    fn clear_install_preview(&mut self) {
        self.install_preview = None;
        self.install_preview_error = None;
        self.install_error = None;
        self.inspect_pending = None;
        self.install_pending = None;
    }

    fn clear_uninstall_state(&mut self) {
        self.uninstall_confirm = None;
        self.uninstall_error = None;
        self.uninstall_pending = None;
        self.uninstall_undo = None;
        self.restore_pending = None;
    }

    fn clear_mcp_review_state(&mut self) {
        self.mcp_diff_review_open = false;
        self.mcp_diff_selected.clear();
        self.mcp_action_error = None;
        self.mcp_accept_pending = None;
    }

    pub(crate) fn any_remote_loading(&self) -> bool {
        self.discover_pending.is_some()
            || self.overview.as_ref().is_some_and(|ov| {
                ov.remote.catalog == RemoteSourceState::Loading
                    || ov.remote.skills == RemoteSourceState::Loading
                    || ov.remote.own_plugins == RemoteSourceState::Loading
                    || ov.remote.community == RemoteSourceState::Loading
            })
    }

    fn rebind_row(&mut self, row: usize) {
        if self.bound_row == Some(row) {
            return;
        }
        self.bound_row = Some(row);
        self.extension_panel = None;
        self.channels = channels::State::default();
        self.mcp_extras = Default::default();
        self.contributions = contributions::State::default();
        self.controls = controls::State::default();
        self.install = install::State::default();
        self.nativeext = nativeext::State::default();
        self.publish = publish::State::default();
        self.servers = servers::State::default();
        self.skills = skills::State::default();
        self.views.rebind_row(row);
        self.images.reset();
        self.directory = directory::State::default();
        self.overview = None;
        self.overview_error = None;
        self.overview_pending = None;
        self.discover_pending = None;
        self.discover_requested = false;
        self.local_dirty = false;
        self.ignore_next_plugin_event = false;
        self.search_result = None;
        self.search_error = None;
        self.search_pending = None;
        self.last_searched_query.clear();
        self.detail_data = None;
        self.detail_error = None;
        self.detail_pending = None;
        self.clear_install_preview();
        self.clear_uninstall_state();
        self.clear_mcp_review_state();
        self.mcp_check_pending.clear();
        self.mcp_reconnect_pending.clear();
        self.mcp_oauth_states.clear();
        self.mcp_oauth_disconnect_confirm = None;
        self.mcp_oauth_code_copied = None;
        self.mcp_oauth_connect_pending.clear();
        self.mcp_oauth_reopen_pending.clear();
        self.mcp_oauth_cancel_pending.clear();
        self.mcp_oauth_disconnect_pending.clear();
        self.manual_mcp = ManualMcpState::default();
        self.builtin_retry_pending = None;
        self.builtin_agents.clear();
        self.builtin_off_agents = None;
        self.builtin_agents_loaded = false;
        self.builtin_agents_pending = None;
        self.builtin_preset_menu_open = false;
        self.builtin_expanded_groups.clear();
        self.builtin_external_details_open = false;
        self.toggle_pending.clear();
    }

    fn needs_initial_overview(&self, active_row: usize) -> bool {
        self.bound_row != Some(active_row)
            || (self.overview.is_none()
                && self.overview_error.is_none()
                && self.overview_pending.is_none())
            || (self.local_dirty
                && self.overview_pending.is_none()
                && self.toggle_pending.is_empty()
                && self.install_pending.is_none()
                && self.uninstall_pending.is_none()
                && self.mcp_accept_pending.is_none()
                && self.mcp_oauth_connect_pending.is_empty()
                && self.mcp_oauth_disconnect_pending.is_empty()
                && !self.manual_mcp.is_busy())
    }

    #[cfg(test)]
    fn apply_response(
        &mut self,
        id: usize,
        token: u32,
        active_row: usize,
        result: Result<Value, String>,
    ) -> ReceiveOutcome {
        self.apply_response_with_page(id, token, active_row, true, result)
    }

    fn apply_response_with_page(
        &mut self,
        id: usize,
        token: u32,
        active_row: usize,
        on_market_page: bool,
        result: Result<Value, String>,
    ) -> ReceiveOutcome {
        if token == 0 {
            if id != 0 || self.bound_row != Some(active_row) {
                return ReceiveOutcome::Ignored;
            }
            let Ok(value) = result else {
                return ReceiveOutcome::Ignored;
            };
            let Ok(event) = serde_json::from_value::<PushEvent>(value) else {
                return ReceiveOutcome::Ignored;
            };
            match event {
                PushEvent::Discover {
                    source,
                    remote,
                    catalog,
                    skills,
                    own_plugins,
                    community,
                } => {
                    let Some(ov) = self.overview.as_mut() else {
                        return ReceiveOutcome::Ignored;
                    };
                    ov.remote = remote;
                    match source.as_str() {
                        "catalog" => {
                            if let Some(data) = catalog {
                                ov.catalog = data;
                            }
                        }
                        "skills" => {
                            if let Some(patch) = skills {
                                ov.skills.catalog = patch.catalog;
                                ov.skills.own = patch.own;
                                ov.skills.has_error = patch.has_error;
                            }
                        }
                        "ownPlugins" => {
                            if let Some(patch) = own_plugins {
                                ov.plugins.own = patch.own;
                                ov.plugins.own_has_error = patch.own_has_error;
                            }
                        }
                        "community" => {
                            if let Some(data) = community {
                                ov.signed_in = ov.cloud_enabled && data.signed_in;
                                ov.community = data;
                            }
                        }
                        _ => return ReceiveOutcome::Ignored,
                    }
                    return ReceiveOutcome::Updated;
                }
                PushEvent::Changed { scope } => {
                    if scope == "community" {
                        self.invalidate_community();
                        self.invalidate_installed();
                        return ReceiveOutcome::LocalDirty;
                    }
                    if scope == "plugins" {
                        self.channels = channels::State::default();
                    }
                    if scope == "plugins" && self.ignore_next_plugin_event {
                        self.ignore_next_plugin_event = false;
                        return ReceiveOutcome::Ignored;
                    }
                    if scope == "plugins" || scope == "mcp" {
                        self.local_dirty = true;
                        return ReceiveOutcome::LocalDirty;
                    }
                    return ReceiveOutcome::Ignored;
                }
                PushEvent::McpOAuth {
                    server_id,
                    connection_state,
                    oauth,
                } => {
                    let connected =
                        connection_state.as_deref() == Some("connected") && oauth.is_none();
                    self.update_mcp_connection_state(&server_id, connection_state, oauth);
                    return if connected {
                        ReceiveOutcome::McpOAuthConnected { server_id }
                    } else {
                        ReceiveOutcome::Updated
                    };
                }
            }
        }

        // Strict token + row + active-row validation for all responses.
        let row_matches_active = self.bound_row == Some(id) && active_row == id;

        if self.channels.take_request(id, token) {
            return self.channels.receive(row_matches_active, result);
        }

        if self.manual_mcp.matches_pending(id, token) {
            return self.manual_mcp.apply_response(
                id,
                token,
                row_matches_active,
                on_market_page,
                result,
            );
        }

        if self
            .overview_pending
            .take_if(|p| p.id == id && p.token == token)
            .is_some()
        {
            if !row_matches_active {
                return ReceiveOutcome::Ignored;
            }
            return match result {
                Ok(val) => match serde_json::from_value::<MarketOverview>(val) {
                    Ok(ov) => {
                        if self
                            .overview
                            .as_ref()
                            .is_some_and(|old| old.cloud_enabled != ov.cloud_enabled)
                        {
                            self.invalidate_community();
                        }
                        self.overview = Some(ov);
                        self.overview_error = None;
                        self.local_dirty = false;
                        let start_discover = !self.discover_requested;
                        ReceiveOutcome::OverviewLoaded { start_discover }
                    }
                    Err(_) => {
                        self.overview_error = Some("request_failed".to_owned());
                        ReceiveOutcome::Updated
                    }
                },
                Err(code) => {
                    self.overview_error = Some(code);
                    ReceiveOutcome::Updated
                }
            };
        }

        if self
            .discover_pending
            .take_if(|p| p.id == id && p.token == token)
            .is_some()
        {
            if !row_matches_active {
                return ReceiveOutcome::Ignored;
            }
            if let Ok(val) = result
                && let Ok(ack) = serde_json::from_value::<DiscoverAck>(val)
                && let Some(ov) = self.overview.as_mut()
            {
                ov.remote = ack.remote;
                return ReceiveOutcome::Updated;
            }
            return ReceiveOutcome::Updated;
        }

        if let Some(pending) = self
            .search_pending
            .take_if(|p| p.id == id && p.token == token)
        {
            if !row_matches_active {
                return ReceiveOutcome::Ignored;
            }
            self.last_searched_query = pending.query;
            return match result {
                Ok(val) => match serde_json::from_value::<MarketSearchResponse>(val) {
                    Ok(res)
                        if res.query == self.last_searched_query
                            && res.kind == kind_filter_wire(pending.kind) =>
                    {
                        self.search_result = Some(res);
                        self.search_error = None;
                        ReceiveOutcome::Updated
                    }
                    Ok(_) | Err(_) => {
                        self.search_result = None;
                        self.search_error = Some("request_failed".to_owned());
                        ReceiveOutcome::Updated
                    }
                },
                Err(code) => {
                    self.search_result = None;
                    self.search_error = Some(code);
                    ReceiveOutcome::Updated
                }
            };
        }

        if let Some(pending) = self
            .detail_pending
            .take_if(|p| p.id == id && p.token == token)
        {
            // The library opens the built-in tools as a page without a detail overlay.
            let standalone = pending.target == LiveDetailTarget::BuiltinKettu
                && self.current_space() == MarketSpace::Builtin
                && self.active_detail.is_none();
            if !row_matches_active
                || (!standalone && self.active_detail.as_ref() != Some(&pending.target))
            {
                return ReceiveOutcome::Ignored;
            }
            return match result {
                Ok(val) => match serde_json::from_value::<MarketDetailResponse>(val) {
                    Ok(res)
                        if pending.target.rpc_args()
                            == Some((res.kind.as_str(), res.id.as_str())) =>
                    {
                        if res.kind == "mcp" {
                            self.mcp_diff_selected.clear();
                            self.mcp_action_error = None;
                            if let Some(LiveDetailPayload::Mcp(mcp)) = &res.detail {
                                if mcp.added_tools.is_empty()
                                    && mcp.changed_tools.is_empty()
                                    && mcp.removed_tools.is_empty()
                                {
                                    self.mcp_diff_review_open = false;
                                }
                                if mcp.status.connection_state.as_deref() != Some("connected")
                                    && self.mcp_oauth_disconnect_confirm.as_deref()
                                        == Some(res.id.as_str())
                                {
                                    self.mcp_oauth_disconnect_confirm = None;
                                }
                                if let Some(flow) = mcp.oauth.clone() {
                                    self.mcp_oauth_states.insert(res.id.clone(), flow);
                                } else {
                                    self.mcp_oauth_states.remove(&res.id);
                                    if self.mcp_oauth_code_copied.as_deref()
                                        == Some(res.id.as_str())
                                    {
                                        self.mcp_oauth_code_copied = None;
                                    }
                                }
                            }
                        }
                        self.detail_data = Some(res);
                        self.detail_error = None;
                        ReceiveOutcome::Updated
                    }
                    Ok(_) | Err(_) => {
                        self.detail_data = None;
                        self.detail_error = Some("request_failed".to_owned());
                        ReceiveOutcome::Updated
                    }
                },
                Err(code) => {
                    self.detail_data = None;
                    self.detail_error = Some(code);
                    ReceiveOutcome::Updated
                }
            };
        }

        if let Some(pending) = self
            .inspect_pending
            .take_if(|p| p.id == id && p.token == token)
        {
            let detail_matches = self.active_detail.as_ref()
                == Some(&LiveDetailTarget::Community(pending.listing_id.clone()));
            if !row_matches_active || !detail_matches {
                if let Ok(val) = result
                    && let Ok(preview) = serde_json::from_value::<LivePluginInstallPreview>(val)
                    && let Some(handle) = preview.handle
                {
                    return ReceiveOutcome::DiscardStalePlan { row: id, handle };
                }
                return ReceiveOutcome::Ignored;
            }
            return match result {
                Ok(val) => match serde_json::from_value::<LivePluginInstallPreview>(val) {
                    Ok(preview) => {
                        if preview.listing_id != pending.listing_id {
                            self.install_preview = None;
                            self.install_preview_error = Some("conflict".to_owned());
                            if let Some(handle) = preview.handle {
                                return ReceiveOutcome::DiscardStalePlan { row: id, handle };
                            }
                            return ReceiveOutcome::Updated;
                        }
                        self.install_preview = Some(preview);
                        self.install_preview_error = None;
                        self.install_error = None;
                        ReceiveOutcome::Updated
                    }
                    Err(_) => {
                        self.install_preview = None;
                        self.install_preview_error = Some("request_failed".to_owned());
                        ReceiveOutcome::Updated
                    }
                },
                Err(code) => {
                    self.install_preview = None;
                    self.install_preview_error = Some(code);
                    ReceiveOutcome::Updated
                }
            };
        }

        if let Some(pending) = self
            .install_pending
            .take_if(|p| p.id == id && p.token == token)
        {
            if !row_matches_active {
                return ReceiveOutcome::Ignored;
            }
            return match result {
                Ok(val) => match serde_json::from_value::<PluginInstallResponse>(val) {
                    Ok(resp) if resp.installed.iter().any(|p| p.id == resp.plugin.id) => {
                        if let Some(ov) = self.overview.as_mut() {
                            ov.plugins.installed = resp.installed;
                        }
                        self.ignore_next_plugin_event = true;
                        self.install_preview = None;
                        self.install_preview_error = None;
                        self.install_error = None;
                        let plugin = *resp.plugin.0;
                        ReceiveOutcome::PluginInstalled {
                            plugin_id: plugin.id,
                            title: plugin.title,
                        }
                    }
                    Ok(_) | Err(_) => {
                        if let Some(preview) = self.install_preview.as_mut()
                            && preview.listing_id == pending.listing_id
                        {
                            preview.handle = None;
                            preview.installable = false;
                        }
                        let code = "request_failed".to_owned();
                        self.install_error = Some(code.clone());
                        ReceiveOutcome::PluginInstallFailed { code }
                    }
                },
                Err(code) => {
                    if let Some(preview) = self.install_preview.as_mut()
                        && preview.listing_id == pending.listing_id
                    {
                        preview.handle = None;
                        preview.installable = false;
                    }
                    self.install_error = Some(code.clone());
                    ReceiveOutcome::PluginInstallFailed { code }
                }
            };
        }

        if let Some(pending) = self
            .uninstall_pending
            .take_if(|p| p.id == id && p.token == token)
        {
            if !row_matches_active {
                return ReceiveOutcome::Ignored;
            }
            return match result {
                Ok(val) => match serde_json::from_value::<PluginUninstallResponse>(val) {
                    Ok(resp)
                        if resp.plugin_id == pending.plugin_id
                            && !resp.installed.iter().any(|p| p.id == pending.plugin_id) =>
                    {
                        let removed_title = self
                            .overview
                            .as_ref()
                            .and_then(|ov| {
                                ov.plugins
                                    .installed
                                    .iter()
                                    .find(|p| p.id == resp.plugin_id)
                                    .map(|p| p.title.clone())
                            })
                            .unwrap_or_else(|| resp.plugin_id.clone());
                        if let Some(ov) = self.overview.as_mut() {
                            ov.plugins.installed = resp.installed;
                        }
                        self.ignore_next_plugin_event = true;
                        self.uninstall_confirm = None;
                        self.uninstall_error = None;
                        if resp.undoable {
                            self.uninstall_undo = Some(LivePluginUninstallUndo {
                                plugin_id: resp.plugin_id.clone(),
                                title: removed_title,
                                restoring: false,
                                error: None,
                            });
                        } else {
                            self.uninstall_undo = None;
                        }
                        ReceiveOutcome::PluginUninstalled {
                            plugin_id: resp.plugin_id,
                        }
                    }
                    Ok(_) | Err(_) => {
                        let code = "request_failed".to_owned();
                        self.uninstall_error = Some(code.clone());
                        ReceiveOutcome::PluginUninstallFailed { code }
                    }
                },
                Err(code) => {
                    self.uninstall_error = Some(code.clone());
                    ReceiveOutcome::PluginUninstallFailed { code }
                }
            };
        }

        if let Some(pending) = self
            .restore_pending
            .take_if(|p| p.id == id && p.token == token)
        {
            if !row_matches_active {
                return ReceiveOutcome::Ignored;
            }
            return match result {
                Ok(val) => match serde_json::from_value::<PluginRestoreResponse>(val) {
                    Ok(resp)
                        if resp.plugin.id == pending.plugin_id
                            && resp.installed.iter().any(|p| p.id == resp.plugin.id) =>
                    {
                        if let Some(ov) = self.overview.as_mut() {
                            ov.plugins.installed = resp.installed;
                        }
                        self.ignore_next_plugin_event = true;
                        self.uninstall_undo = None;
                        let plugin = *resp.plugin.0;
                        ReceiveOutcome::PluginRestored {
                            plugin_id: plugin.id,
                            title: plugin.title,
                        }
                    }
                    Ok(_) | Err(_) => {
                        let code = "request_failed".to_owned();
                        if let Some(undo) = self.uninstall_undo.as_mut() {
                            undo.restoring = false;
                            undo.error = Some(code.clone());
                        }
                        ReceiveOutcome::PluginRestoreFailed { code }
                    }
                },
                Err(code) => {
                    if let Some(undo) = self.uninstall_undo.as_mut() {
                        undo.restoring = false;
                        undo.error = Some(code.clone());
                    }
                    ReceiveOutcome::PluginRestoreFailed { code }
                }
            };
        }

        let matched_check = self
            .mcp_check_pending
            .iter()
            .find(|(_, p)| p.id == id && p.token == token)
            .map(|(k, _)| k.clone());
        if let Some(server_id) = matched_check {
            self.mcp_check_pending.remove(&server_id);
            if !row_matches_active {
                return ReceiveOutcome::Ignored;
            }
            return match result {
                Ok(val) => match serde_json::from_value::<CheckMcpResponse>(val) {
                    Ok(resp) if resp.server_id == server_id => {
                        if let Some(ov) = self.overview.as_mut()
                            && let Some(slot) = ov
                                .mcp
                                .servers
                                .iter_mut()
                                .find(|s| s.server_id == resp.server_id)
                        {
                            *slot = resp.status.clone();
                        }
                        if let Some(detail) = self.detail_data.as_mut()
                            && detail.kind == "mcp"
                            && detail.id == resp.server_id
                            && let Some(LiveDetailPayload::Mcp(mcp)) = detail.detail.as_mut()
                        {
                            mcp.status = resp.status;
                        }
                        self.mcp_action_error = None;
                        ReceiveOutcome::McpChecked { server_id }
                    }
                    Ok(_) | Err(_) => {
                        let code = "request_failed".to_owned();
                        self.mcp_action_error = Some(code.clone());
                        ReceiveOutcome::McpActionFailed { code }
                    }
                },
                Err(code) => {
                    self.mcp_action_error = Some(code.clone());
                    ReceiveOutcome::McpActionFailed { code }
                }
            };
        }

        let matched_reconnect = self
            .mcp_reconnect_pending
            .iter()
            .find(|(_, p)| p.id == id && p.token == token)
            .map(|(k, _)| k.clone());
        if let Some(server_id) = matched_reconnect {
            self.mcp_reconnect_pending.remove(&server_id);
            if !row_matches_active {
                return ReceiveOutcome::Ignored;
            }
            return match result {
                Ok(val) => match serde_json::from_value::<ReconnectSessionMcpResponse>(val) {
                    Ok(resp) if resp.server_id == server_id => {
                        if let Some(ov) = self.overview.as_mut()
                            && let Some(slot) = ov
                                .mcp
                                .servers
                                .iter_mut()
                                .find(|s| s.server_id == resp.server_id)
                        {
                            *slot = resp.status.clone();
                        }
                        if let Some(detail) = self.detail_data.as_mut()
                            && detail.kind == "mcp"
                            && detail.id == resp.server_id
                            && let Some(LiveDetailPayload::Mcp(mcp)) = detail.detail.as_mut()
                        {
                            mcp.status = resp.status;
                            mcp.session_state = resp.session_state;
                        }
                        self.mcp_action_error = None;
                        ReceiveOutcome::McpReconnected
                    }
                    Ok(_) | Err(_) => {
                        let code = "request_failed".to_owned();
                        self.mcp_action_error = Some(code.clone());
                        ReceiveOutcome::McpActionFailed { code }
                    }
                },
                Err(code) => {
                    self.mcp_action_error = Some(code.clone());
                    ReceiveOutcome::McpActionFailed { code }
                }
            };
        }

        if let Some(pending) = self
            .mcp_accept_pending
            .take_if(|p| p.id == id && p.token == token)
        {
            if !row_matches_active {
                return ReceiveOutcome::Ignored;
            }
            return match result {
                Ok(val) => match serde_json::from_value::<AcceptMcpToolsResponse>(val) {
                    Ok(resp) if resp.server_id == pending.server_id => {
                        let remaining_pending = !resp.detail.added_tools.is_empty()
                            || !resp.detail.changed_tools.is_empty();
                        if let Some(ov) = self.overview.as_mut()
                            && let Some(slot) = ov
                                .mcp
                                .servers
                                .iter_mut()
                                .find(|s| s.server_id == resp.server_id)
                        {
                            *slot = resp.detail.status.clone();
                        }
                        if let Some(detail) = self.detail_data.as_mut()
                            && detail.kind == "mcp"
                            && detail.id == resp.server_id
                        {
                            detail.detail = Some(LiveDetailPayload::Mcp(resp.detail));
                        }
                        self.mcp_diff_selected.clear();
                        self.mcp_action_error = None;
                        if !remaining_pending {
                            self.mcp_diff_review_open = false;
                        }
                        ReceiveOutcome::McpToolsAccepted {
                            count: resp.accepted_names.len(),
                        }
                    }
                    Ok(_) | Err(_) => {
                        if let Some(detail) = self.detail_data.as_mut()
                            && detail.kind == "mcp"
                            && detail.id == pending.server_id
                            && let Some(LiveDetailPayload::Mcp(mcp)) = detail.detail.as_mut()
                        {
                            mcp.diff_review_handle = None;
                        }
                        let code = "request_failed".to_owned();
                        self.mcp_action_error = Some(code.clone());
                        ReceiveOutcome::McpAcceptFailed {
                            server_id: pending.server_id,
                            code,
                        }
                    }
                },
                Err(code) => {
                    if let Some(detail) = self.detail_data.as_mut()
                        && detail.kind == "mcp"
                        && detail.id == pending.server_id
                        && let Some(LiveDetailPayload::Mcp(mcp)) = detail.detail.as_mut()
                    {
                        mcp.diff_review_handle = None;
                    }
                    self.mcp_action_error = Some(code.clone());
                    ReceiveOutcome::McpAcceptFailed {
                        server_id: pending.server_id,
                        code,
                    }
                }
            };
        }

        let matched_oauth_connect = self
            .mcp_oauth_connect_pending
            .iter()
            .find(|(_, p)| p.id == id && p.token == token)
            .map(|(k, _)| k.clone());
        if let Some(server_id) = matched_oauth_connect {
            self.mcp_oauth_connect_pending.remove(&server_id);
            if !row_matches_active {
                return ReceiveOutcome::Ignored;
            }
            return match result {
                Ok(val) => match serde_json::from_value::<ConnectMcpOAuthResponse>(val) {
                    Ok(resp) if resp.server_id == server_id => {
                        let connected = resp.status.connection_state.as_deref()
                            == Some("connected")
                            && resp.oauth.is_none();
                        if let Some(ov) = self.overview.as_mut()
                            && let Some(slot) = ov
                                .mcp
                                .servers
                                .iter_mut()
                                .find(|s| s.server_id == resp.server_id)
                        {
                            *slot = resp.status.clone();
                        }
                        if let Some(detail) = self.detail_data.as_mut()
                            && detail.kind == "mcp"
                            && detail.id == resp.server_id
                            && let Some(LiveDetailPayload::Mcp(mcp)) = detail.detail.as_mut()
                        {
                            mcp.status = resp.status.clone();
                        }
                        self.update_mcp_connection_state(
                            &resp.server_id,
                            resp.status.connection_state,
                            resp.oauth,
                        );
                        self.mcp_action_error = None;
                        if connected {
                            ReceiveOutcome::McpOAuthConnected { server_id }
                        } else {
                            ReceiveOutcome::Updated
                        }
                    }
                    Ok(_) | Err(_) => {
                        let code = "request_failed".to_owned();
                        self.mcp_action_error = Some(code.clone());
                        ReceiveOutcome::McpActionFailed { code }
                    }
                },
                Err(code) => {
                    self.mcp_action_error = Some(code.clone());
                    ReceiveOutcome::McpActionFailed { code }
                }
            };
        }

        let matched_oauth_reopen = self
            .mcp_oauth_reopen_pending
            .iter()
            .find(|(_, p)| p.id == id && p.token == token)
            .map(|(k, _)| k.clone());
        if let Some(server_id) = matched_oauth_reopen {
            self.mcp_oauth_reopen_pending.remove(&server_id);
            if !row_matches_active {
                return ReceiveOutcome::Ignored;
            }
            return match result {
                Ok(val) => match serde_json::from_value::<ReopenMcpOAuthResponse>(val) {
                    Ok(resp) if resp.server_id == server_id => {
                        self.update_mcp_connection_state(&resp.server_id, None, resp.oauth);
                        self.mcp_action_error = None;
                        ReceiveOutcome::McpOAuthReopened {
                            opened: resp.opened,
                        }
                    }
                    Ok(_) | Err(_) => {
                        let code = "request_failed".to_owned();
                        self.mcp_action_error = Some(code.clone());
                        ReceiveOutcome::McpActionFailed { code }
                    }
                },
                Err(code) => {
                    self.mcp_action_error = Some(code.clone());
                    ReceiveOutcome::McpActionFailed { code }
                }
            };
        }

        let matched_oauth_cancel = self
            .mcp_oauth_cancel_pending
            .iter()
            .find(|(_, p)| p.id == id && p.token == token)
            .map(|(k, _)| k.clone());
        if let Some(server_id) = matched_oauth_cancel {
            self.mcp_oauth_cancel_pending.remove(&server_id);
            if !row_matches_active {
                return ReceiveOutcome::Ignored;
            }
            return match result {
                Ok(val) => match serde_json::from_value::<CancelMcpOAuthResponse>(val) {
                    Ok(resp) if resp.server_id == server_id => {
                        if let Some(status) = resp.status {
                            if let Some(ov) = self.overview.as_mut()
                                && let Some(slot) = ov
                                    .mcp
                                    .servers
                                    .iter_mut()
                                    .find(|s| s.server_id == resp.server_id)
                            {
                                *slot = status.clone();
                            }
                            if let Some(detail) = self.detail_data.as_mut()
                                && detail.kind == "mcp"
                                && detail.id == resp.server_id
                                && let Some(LiveDetailPayload::Mcp(mcp)) = detail.detail.as_mut()
                            {
                                mcp.status = status;
                            }
                        }
                        self.update_mcp_connection_state(&resp.server_id, None, None);
                        self.mcp_action_error = None;
                        ReceiveOutcome::McpOAuthCancelled {
                            cancelled: resp.cancelled,
                        }
                    }
                    Ok(_) | Err(_) => {
                        let code = "request_failed".to_owned();
                        self.mcp_action_error = Some(code.clone());
                        ReceiveOutcome::McpActionFailed { code }
                    }
                },
                Err(code) => {
                    self.mcp_action_error = Some(code.clone());
                    ReceiveOutcome::McpActionFailed { code }
                }
            };
        }

        let matched_oauth_disconnect = self
            .mcp_oauth_disconnect_pending
            .iter()
            .find(|(_, p)| p.id == id && p.token == token)
            .map(|(k, _)| k.clone());
        if let Some(server_id) = matched_oauth_disconnect {
            self.mcp_oauth_disconnect_pending.remove(&server_id);
            if !row_matches_active {
                return ReceiveOutcome::Ignored;
            }
            return match result {
                Ok(val) => match serde_json::from_value::<DisconnectMcpOAuthResponse>(val) {
                    Ok(resp) if resp.server_id == server_id => {
                        if let Some(ov) = self.overview.as_mut()
                            && let Some(slot) = ov
                                .mcp
                                .servers
                                .iter_mut()
                                .find(|s| s.server_id == resp.server_id)
                        {
                            *slot = resp.status.clone();
                        }
                        if let Some(detail) = self.detail_data.as_mut()
                            && detail.kind == "mcp"
                            && detail.id == resp.server_id
                            && let Some(LiveDetailPayload::Mcp(mcp)) = detail.detail.as_mut()
                        {
                            mcp.status = resp.status.clone();
                        }
                        self.update_mcp_connection_state(
                            &resp.server_id,
                            resp.status.connection_state,
                            None,
                        );
                        self.mcp_action_error = None;
                        ReceiveOutcome::McpOAuthDisconnected { server_id }
                    }
                    Ok(_) | Err(_) => {
                        let code = "request_failed".to_owned();
                        self.mcp_action_error = Some(code.clone());
                        ReceiveOutcome::McpActionFailed { code }
                    }
                },
                Err(code) => {
                    self.mcp_action_error = Some(code.clone());
                    ReceiveOutcome::McpActionFailed { code }
                }
            };
        }

        if self
            .builtin_agents_pending
            .take_if(|p| p.id == id && p.token == token)
            .is_some()
        {
            if !row_matches_active {
                return ReceiveOutcome::Ignored;
            }
            self.builtin_agents_loaded = true;
            if let Ok(val) = result
                && let Ok(resp) = serde_json::from_value::<BuiltinAgentsResponse>(val)
            {
                self.builtin_agents = resp.agents;
                self.builtin_off_agents = Some(resp.off_agents);
            }
            return ReceiveOutcome::Updated;
        }

        if self
            .builtin_retry_pending
            .take_if(|p| p.id == id && p.token == token)
            .is_some()
        {
            if !row_matches_active {
                return ReceiveOutcome::Ignored;
            }
            return match result {
                Ok(val) => match serde_json::from_value::<RetryBuiltinMcpResponse>(val) {
                    Ok(resp) => {
                        if let Some(ov) = self.overview.as_mut() {
                            ov.mcp.builtin = Some(resp.builtin.clone());
                        }
                        if let Some(detail) = self.detail_data.as_mut()
                            && let Some(LiveDetailPayload::BuiltinKettu { builtin }) =
                                detail.detail.as_mut()
                        {
                            *builtin = resp.builtin;
                        }
                        ReceiveOutcome::BuiltinRetried
                    }
                    Err(_) => ReceiveOutcome::McpActionFailed {
                        code: "request_failed".to_owned(),
                    },
                },
                Err(code) => ReceiveOutcome::McpActionFailed { code },
            };
        }

        let matched_plugin = self
            .toggle_pending
            .iter()
            .find(|(_, p)| p.id == id && p.token == token)
            .map(|(k, _)| k.clone());
        if let Some(plugin_id) = matched_plugin {
            self.toggle_pending.remove(&plugin_id);
            if !row_matches_active {
                return ReceiveOutcome::Ignored;
            }
            return match result {
                Ok(val) => match serde_json::from_value::<PluginToggleResponse>(val) {
                    Ok(resp) if resp.plugin.id == plugin_id => {
                        self.channels = channels::State::default();
                        if let Some(ov) = self.overview.as_mut()
                            && let Some(slot) = ov
                                .plugins
                                .installed
                                .iter_mut()
                                .find(|p| p.id == resp.plugin.id)
                        {
                            *slot = resp.plugin.clone();
                        }
                        if let Some(detail) = self.detail_data.as_mut()
                            && let Some(LiveDetailPayload::Plugin { plugin, .. }) =
                                detail.detail.as_mut()
                            && plugin.id == resp.plugin.id
                        {
                            *plugin = resp.plugin;
                        }
                        self.ignore_next_plugin_event = true;
                        ReceiveOutcome::Updated
                    }
                    _ => ReceiveOutcome::ToggleFailed {
                        code: "request_failed".to_owned(),
                    },
                },
                Err(code) => ReceiveOutcome::ToggleFailed { code },
            };
        }

        ReceiveOutcome::Ignored
    }
}

pub(crate) fn kind_filter_wire(filter: MarketKindFilter) -> &'static str {
    match filter {
        MarketKindFilter::All => "all",
        MarketKindFilter::Plugins => "plugins",
        MarketKindFilter::Skills => "skills",
        MarketKindFilter::Mcp => "mcp",
        MarketKindFilter::Workflows => "workflows",
    }
}

pub(crate) fn market_error_label(code: &str, t: Theme) -> &'static str {
    match code {
        "operation_restricted" => t.tr(
            "This action is unavailable with Kettu cloud off or in the current mode.",
            "当前模式或关闭 Kettu 云服务时不可执行此操作。",
        ),
        "not_found" => t.tr(
            "This item is no longer available on the host.",
            "该条目在宿主机上已不存在。",
        ),
        "auth_required" => t.tr(
            "Sign in before accessing this Marketplace item.",
            "请先登录后再访问此市场条目。",
        ),
        "invalid_request" => t.tr(
            "Invalid Marketplace query or identifier.",
            "市场查询参数或标识符无效。",
        ),
        "conflict" => t.tr(
            "This item changed since it was inspected or is managed directly by the agent. Refresh and review again before continuing.",
            "该条目在预检后已发生变化或由智能体自行管理，请刷新并重新确认后再继续。",
        ),
        _ => t.tr(
            "Could not reach local Marketplace services. Retry to try again.",
            "无法获取本机市场服务数据，请点击重试。",
        ),
    }
}

pub(crate) fn mcp_oauth_error_label(code: &str, t: Theme) -> &'static str {
    match code {
        "oauth_expired" => t.tr(
            "Sign-in expired before completing. Start authorization again.",
            "授权已超时失效，请重新发起授权。",
        ),
        "oauth_denied" => t.tr(
            "Authorization was declined or cancelled.",
            "授权已取消或被拒绝。",
        ),
        "browser_unavailable" => t.tr(
            "Could not open the system browser automatically. Try opening again or retry sign-in.",
            "未能自动打开系统默认浏览器，请重试打开或重新发起授权。",
        ),
        "oauth_invalid_response" => t.tr(
            "The MCP server returned an invalid OAuth response.",
            "该 MCP 服务器返回了无效的 OAuth 授权响应。",
        ),
        _ => t.tr(
            "OAuth sign-in failed. Retry to try again.",
            "OAuth 授权失败，请重试。",
        ),
    }
}

pub(crate) fn plugin_refusal_label(reason: &str, t: Theme) -> &'static str {
    match reason {
        "unrenderable_executable" => t.tr(
            "Refused: this plugin declares malformed permissions, hooks, script metadata, or non-HTTPS/credentialed MCP server endpoints.",
            "已拒绝：该插件包含格式异常的权限、钩子、脚本元数据或非安全 MCP 服务器地址。",
        ),
        "incomplete_plan" => t.tr(
            "Refused: the host inspect plan is missing required package metadata or a valid plan token.",
            "已拒绝：宿主机预检计划缺少必要的清单元数据或有效令牌。",
        ),
        "host_blocked" => t.tr(
            "Blocked by host policy: this plugin cannot be installed on the current host.",
            "已被宿主机策略阻止，当前无法安装此插件。",
        ),
        _ => t.tr(
            "Refused: this plugin cannot be installed on the current host.",
            "已拒绝：当前无法安装此插件。",
        ),
    }
}

impl Workbench {
    fn market_sheet_width(&self, window: &Window) -> f32 {
        let viewport = window.viewport_size();
        self.layout
            .geometry(f32::from(viewport.width), f32::from(viewport.height), None)
            .content
    }

    fn market_sheet_column(&self, width: f32) -> gpui::Div {
        use crate::ui::{SCROLLBAR_WIDTH, col};
        use gpui::{prelude::*, px};

        // The navigation takes space inside the sheet, so let its pane size this column.
        let pad = if width > 860. { 32. } else { 24. };
        col()
            .w_full()
            .min_w_0()
            .max_w(px(880. * self.theme.ui_scale()
                + pad * 2.
                + SCROLLBAR_WIDTH))
            .mx_auto()
            .pl(px(pad))
            .pr(px(pad + SCROLLBAR_WIDTH))
            .pt(px(24.))
            .pb(px(72.))
    }

    fn discard_staged_plan_on_row(&mut self, row: usize, handle: String, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let _ = self.send_service(
            "market",
            row,
            json!({
                "action": "discardPluginPlan",
                "handle": handle,
            }),
            cx,
        );
    }

    fn discard_live_plugin_preview_quiet(&mut self, cx: &mut Context<Self>) {
        let old_row = self.live_market.bound_row;
        let handle = self.live_market.take_preview_handle();
        self.live_market.clear_install_preview();
        if let (Some(row), Some(handle)) = (old_row, handle) {
            self.discard_staged_plan_on_row(row, handle, cx);
        }
    }

    fn rebind_live_market_row(&mut self, row: usize, cx: &mut Context<Self>) {
        if self.live_market.bound_row == Some(row) {
            return;
        }
        self.dismiss_plugin_review(cx);
        self.discard_live_plugin_preview_quiet(cx);
        self.discard_modal_plugin_preview_quiet(cx);
        self.discard_live_manual_mcp_quiet(cx);
        self.live_market.rebind_row(row);
    }

    /// Idempotent initial loader called from the live Marketplace render path.
    pub(crate) fn ensure_live_market_loaded(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let active = self.active;
        if self.live_market.bound_row != Some(active) {
            self.rebind_live_market_row(active, cx);
        }
        // The market queue is serialized. Kick off detached discovery first so
        // completed sources ride along with the local snapshot, and slower ones push.
        if self.page == Page::Marketplace
            && !self.live_market.discover_requested
            && self.live_market.overview_error.is_none()
        {
            self.request_live_market_discover(RemoteSource::All, false, cx);
        }
        if self.live_market.needs_initial_overview(active) {
            self.request_live_market_overview(cx);
        }
    }

    pub(crate) fn request_live_market_overview(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        self.rebind_live_market_row(id, cx);
        if self.live_market.overview_pending.is_some() {
            return;
        }
        if let Some(token) = self.send_service("market", id, json!({ "action": "overview" }), cx) {
            self.live_market.overview_pending = Some(PendingSlot { id, token });
            self.live_market.overview_error = None;
            self.live_market.local_dirty = false;
            // Native extension metadata can wait on local CLI discovery.
            if !self.is_remote_workspace() && !self.live_market.nativeext.overview_loading {
                self.request_nativeext_overview(false, cx);
            }
        } else {
            self.live_market.overview_error = Some("request_failed".to_owned());
        }
    }

    pub(crate) fn request_live_market_discover(
        &mut self,
        source: RemoteSource,
        refresh: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            return;
        }
        let mode = if refresh { "refresh" } else { "cached" };
        if let Some(token) = self.send_service(
            "market",
            id,
            json!({
                "action": "discover",
                "source": source.as_wire(),
                "mode": mode,
            }),
            cx,
        ) {
            if refresh && matches!(source, RemoteSource::All | RemoteSource::Community) {
                self.live_market.directory.refresh();
            }
            self.live_market.discover_requested = true;
            self.live_market.discover_pending = Some(PendingSlot { id, token });
            if let Some(ov) = self.live_market.overview.as_mut() {
                match source {
                    RemoteSource::All => {
                        if refresh || ov.remote.catalog == RemoteSourceState::Idle {
                            ov.remote.catalog = RemoteSourceState::Loading;
                        }
                        if refresh || ov.remote.skills == RemoteSourceState::Idle {
                            ov.remote.skills = RemoteSourceState::Loading;
                        }
                        if refresh || ov.remote.own_plugins == RemoteSourceState::Idle {
                            ov.remote.own_plugins = RemoteSourceState::Loading;
                        }
                        if ov.cloud_enabled
                            && (refresh || ov.remote.community == RemoteSourceState::Idle)
                        {
                            ov.remote.community = RemoteSourceState::Loading;
                        }
                    }
                    RemoteSource::Catalog => ov.remote.catalog = RemoteSourceState::Loading,
                    RemoteSource::Skills => ov.remote.skills = RemoteSourceState::Loading,
                    RemoteSource::OwnPlugins => ov.remote.own_plugins = RemoteSourceState::Loading,
                    RemoteSource::Community => {
                        if ov.cloud_enabled {
                            ov.remote.community = RemoteSourceState::Loading;
                        }
                    }
                }
            }
            cx.notify();
        }
    }

    pub(crate) fn request_live_market_search(
        &mut self,
        query: String,
        kind: MarketKindFilter,
        cx: &mut Context<Self>,
    ) {
        self.live_market.directory.debounce = None;
        let trimmed = query.trim().to_owned();
        if trimmed.is_empty() {
            // Settings can navigate here with a programmatic clear that emits no input event.
            self.live_market.directory.leave_filters();
            self.live_market.search_result = None;
            self.live_market.search_error = None;
            self.live_market.search_pending = None;
            self.live_market.last_searched_query.clear();
            cx.notify();
            return;
        }
        self.live_market.directory.clear_page();
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        self.rebind_live_market_row(id, cx);
        let payload = json!({
            "action": "search",
            "query": trimmed,
            "kind": kind_filter_wire(kind),
        });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.search_pending = Some(PendingSearch {
                id,
                token,
                query: trimmed,
                kind,
            });
            self.live_market.search_error = None;
            cx.notify();
        } else {
            self.live_market.search_error = Some("request_failed".to_owned());
            cx.notify();
        }
    }

    pub(crate) fn open_live_market_detail(
        &mut self,
        target: LiveDetailTarget,
        cx: &mut Context<Self>,
    ) {
        self.live_settings.system.installed.group = None;
        self.dismiss_plugin_review(cx);
        self.discard_live_plugin_preview_quiet(cx);
        self.discard_modal_plugin_preview_quiet(cx);
        self.discard_live_manual_mcp_quiet(cx);
        self.live_market.clear_uninstall_state();
        self.live_market.clear_mcp_review_state();
        self.live_market.clear_mcp_oauth_transient_ui();
        self.live_market.extension_panel = None;
        self.live_market.directory.clear_translation();
        self.live_market.active_detail = Some(target.clone());
        self.live_market.detail_data = None;
        self.live_market.detail_error = None;
        self.live_market.detail_pending = None;
        self.request_live_market_detail(target, cx);
        cx.notify();
    }

    pub(crate) fn close_live_market_detail(&mut self, cx: &mut Context<Self>) {
        self.live_settings.system.installed.group = None;
        self.dismiss_plugin_review(cx);
        self.discard_live_plugin_preview_quiet(cx);
        self.discard_modal_plugin_preview_quiet(cx);
        self.discard_live_manual_mcp_quiet(cx);
        self.live_market.clear_uninstall_state();
        self.live_market.clear_mcp_review_state();
        self.live_market.clear_mcp_oauth_transient_ui();
        self.live_market.directory.clear_translation();
        self.live_market.active_detail = None;
        self.live_market.detail_data = None;
        self.live_market.detail_error = None;
        self.live_market.detail_pending = None;
        cx.notify();
    }

    pub(crate) fn request_live_market_detail(
        &mut self,
        target: LiveDetailTarget,
        cx: &mut Context<Self>,
    ) {
        if matches!(target, LiveDetailTarget::Community(_)) {
            self.discard_live_plugin_preview_quiet(cx);
        }
        let Some((kind, item_id)) = target.rpc_args() else {
            return;
        };
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            return;
        }
        let payload = json!({
            "action": "detail",
            "kind": kind,
            "id": item_id,
        });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.detail_pending = Some(PendingDetail { id, token, target });
            self.live_market.detail_error = None;
        } else {
            self.live_market.detail_error = Some("request_failed".to_owned());
        }
    }

    pub(crate) fn toggle_live_plugin_enabled(
        &mut self,
        plugin_id: String,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        let payload = json!({
            "action": "setPluginEnabled",
            "pluginId": plugin_id,
            "enabled": enabled,
        });
        self.send_live_plugin_change(plugin_id, payload, cx);
    }

    fn send_live_plugin_change(
        &mut self,
        plugin_id: String,
        payload: Value,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        if self.live_market.toggle_pending.contains_key(&plugin_id)
            || self.live_settings.system.plugin_updates.blocks(&plugin_id)
        {
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            return;
        }
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market
                .toggle_pending
                .insert(plugin_id, PendingSlot { id, token });
            cx.notify();
        } else {
            self.notice(market_error_label("request_failed", self.theme), cx);
        }
    }

    pub(crate) fn request_live_plugin_inspect(
        &mut self,
        listing_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        if self.live_market.is_inspect_loading(&listing_id)
            || self.live_market.is_install_pending(&listing_id)
        {
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            return;
        }
        self.discard_live_plugin_preview_quiet(cx);
        let payload = json!({
            "action": "inspectPlugin",
            "listingId": listing_id,
        });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.inspect_pending = Some(PendingInspect {
                id,
                token,
                listing_id,
            });
            self.live_market.install_preview_error = None;
            self.live_market.install_error = None;
            cx.notify();
        } else {
            self.live_market.install_preview_error = Some("request_failed".to_owned());
            cx.notify();
        }
    }

    pub(crate) fn discard_live_plugin_preview(&mut self, cx: &mut Context<Self>) {
        self.discard_live_plugin_preview_quiet(cx);
        cx.notify();
    }

    pub(crate) fn confirm_live_plugin_install(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        if self.live_market.install_pending.is_some() {
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            return;
        }
        let Some((handle, listing_id, version, recall_id)) = self
            .live_market
            .install_preview
            .as_mut()
            .and_then(|preview| {
                if !preview.installable {
                    return None;
                }
                let handle = preview.handle.take()?;
                Some((
                    handle,
                    preview.listing_id.clone(),
                    preview.version.clone(),
                    preview.recall.as_ref().map(|r| r.id.clone()),
                ))
            })
        else {
            return;
        };
        let mut payload = json!({
            "action": "installPlugin",
            "handle": handle,
            "confirm": true,
        });
        if !listing_id.is_empty() {
            payload["listingId"] = json!(listing_id);
        }
        if !version.is_empty() {
            payload["version"] = json!(version);
        }
        if let Some(recall) = recall_id {
            payload["acceptRecall"] = json!(recall);
        }
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.install_pending = Some(PendingInstall {
                id,
                token,
                listing_id,
            });
            self.live_market.install_error = None;
            cx.notify();
        } else {
            self.live_market.install_error = Some("request_failed".to_owned());
            self.notice(market_error_label("request_failed", self.theme), cx);
            cx.notify();
        }
    }

    pub(crate) fn open_live_plugin_uninstall_confirm(
        &mut self,
        plugin_id: String,
        version: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.live_market.is_uninstall_pending(&plugin_id)
            || self.live_settings.system.plugin_updates.blocks(&plugin_id)
        {
            return;
        }
        self.live_market.uninstall_confirm = Some((plugin_id, version));
        self.live_market.uninstall_error = None;
        cx.notify();
    }

    pub(crate) fn cancel_live_plugin_uninstall(&mut self, cx: &mut Context<Self>) {
        self.live_market.uninstall_confirm = None;
        self.live_market.uninstall_error = None;
        cx.notify();
    }

    pub(crate) fn confirm_live_plugin_uninstall(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        if self.live_market.uninstall_pending.is_some() {
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            return;
        }
        let Some((plugin_id, version)) = self.live_market.uninstall_confirm.clone() else {
            return;
        };
        let mut payload = json!({
            "action": "uninstallPlugin",
            "pluginId": plugin_id,
            "undoable": true,
            "confirm": true,
        });
        if let Some(v) = version {
            payload["version"] = json!(v);
        }
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.uninstall_pending = Some(PendingUninstall {
                id,
                token,
                plugin_id,
            });
            self.live_market.uninstall_error = None;
            cx.notify();
        } else {
            self.live_market.uninstall_error = Some("request_failed".to_owned());
            self.notice(market_error_label("request_failed", self.theme), cx);
            cx.notify();
        }
    }

    pub(crate) fn request_live_plugin_restore(
        &mut self,
        plugin_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        if self.live_market.restore_pending.is_some() {
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            return;
        }
        let payload = json!({
            "action": "restorePlugin",
            "pluginId": plugin_id,
        });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.restore_pending = Some(PendingUninstall {
                id,
                token,
                plugin_id,
            });
            if let Some(undo) = self.live_market.uninstall_undo.as_mut() {
                undo.restoring = true;
                undo.error = None;
            }
            cx.notify();
        } else {
            if let Some(undo) = self.live_market.uninstall_undo.as_mut() {
                undo.restoring = false;
                undo.error = Some("request_failed".to_owned());
            }
            self.notice(market_error_label("request_failed", self.theme), cx);
            cx.notify();
        }
    }

    pub(crate) fn dismiss_live_plugin_undo(&mut self, cx: &mut Context<Self>) {
        if self.live_market.restore_pending.is_none() {
            self.live_market.uninstall_undo = None;
            cx.notify();
        }
    }

    pub(crate) fn request_live_mcp_check(&mut self, server_id: String, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        if self.live_market.mcp_check_pending.contains_key(&server_id) {
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            return;
        }
        let payload = json!({
            "action": "checkMcpServer",
            "serverId": server_id,
        });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market
                .mcp_check_pending
                .insert(server_id, PendingSlot { id, token });
            self.live_market.mcp_action_error = None;
            cx.notify();
        } else {
            self.live_market.mcp_action_error = Some("request_failed".to_owned());
            self.notice(market_error_label("request_failed", self.theme), cx);
            cx.notify();
        }
    }

    pub(crate) fn request_live_mcp_session_reconnect(
        &mut self,
        server_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        if self
            .live_market
            .mcp_reconnect_pending
            .contains_key(&server_id)
        {
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            return;
        }
        let payload = json!({
            "action": "reconnectSessionMcp",
            "serverId": server_id,
        });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market
                .mcp_reconnect_pending
                .insert(server_id, PendingSlot { id, token });
            self.live_market.mcp_action_error = None;
            cx.notify();
        } else {
            self.live_market.mcp_action_error = Some("request_failed".to_owned());
            self.notice(market_error_label("request_failed", self.theme), cx);
            cx.notify();
        }
    }

    pub(crate) fn toggle_live_mcp_diff_review(&mut self, cx: &mut Context<Self>) {
        self.live_market.mcp_diff_review_open = !self.live_market.mcp_diff_review_open;
        if !self.live_market.mcp_diff_review_open {
            self.live_market.mcp_diff_selected.clear();
            self.live_market.mcp_action_error = None;
        }
        cx.notify();
    }

    pub(crate) fn toggle_live_mcp_diff_tool(&mut self, tool_name: String, cx: &mut Context<Self>) {
        if !self.live_market.mcp_diff_selected.remove(&tool_name) {
            self.live_market.mcp_diff_selected.insert(tool_name);
        }
        cx.notify();
    }

    pub(crate) fn select_all_live_mcp_diff_tools(
        &mut self,
        tool_names: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        self.live_market.mcp_diff_selected = tool_names.into_iter().collect();
        cx.notify();
    }

    pub(crate) fn confirm_live_mcp_accept_tools(
        &mut self,
        server_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        if !self.live_market.mcp_diff_review_open
            || self.live_market.mcp_accept_pending.is_some()
            || self.live_market.mcp_diff_selected.is_empty()
        {
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            return;
        }
        let Some(handle) = self
            .live_market
            .detail_data
            .as_mut()
            .filter(|d| d.kind == "mcp" && d.id == server_id)
            .and_then(|d| match d.detail.as_mut() {
                Some(LiveDetailPayload::Mcp(mcp)) if !mcp.tool_diff_truncated => {
                    mcp.diff_review_handle.take()
                }
                _ => None,
            })
        else {
            return;
        };
        let names: Vec<String> = self.live_market.mcp_diff_selected.iter().cloned().collect();
        let payload = json!({
            "action": "acceptMcpTools",
            "serverId": server_id,
            "handle": handle,
            "names": names,
            "confirm": true,
        });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.mcp_accept_pending = Some(PendingMcpAccept {
                id,
                token,
                server_id,
            });
            self.live_market.mcp_action_error = None;
            cx.notify();
        } else {
            self.live_market.mcp_action_error = Some("request_failed".to_owned());
            self.notice(market_error_label("request_failed", self.theme), cx);
            cx.notify();
        }
    }

    pub(crate) fn request_live_mcp_oauth_connect(
        &mut self,
        server_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        if self.live_market.is_mcp_oauth_busy(&server_id)
            || !self.live_market.is_installed_oauth_server(&server_id)
        {
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            return;
        }
        self.live_market.mcp_oauth_disconnect_confirm = None;
        self.live_market.mcp_oauth_code_copied = None;
        let payload = json!({
            "action": "connectMcpOAuth",
            "serverId": server_id,
        });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market
                .mcp_oauth_connect_pending
                .insert(server_id, PendingSlot { id, token });
            self.live_market.mcp_action_error = None;
            cx.notify();
        } else {
            self.live_market.mcp_action_error = Some("request_failed".to_owned());
            self.notice(market_error_label("request_failed", self.theme), cx);
            cx.notify();
        }
    }

    pub(crate) fn request_live_mcp_oauth_reopen(
        &mut self,
        server_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        if self.live_market.is_mcp_oauth_busy(&server_id)
            || !self.live_market.is_installed_oauth_server(&server_id)
        {
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            return;
        }
        let payload = json!({
            "action": "reopenMcpOAuth",
            "serverId": server_id,
        });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market
                .mcp_oauth_reopen_pending
                .insert(server_id, PendingSlot { id, token });
            self.live_market.mcp_action_error = None;
            cx.notify();
        } else {
            self.live_market.mcp_action_error = Some("request_failed".to_owned());
            self.notice(market_error_label("request_failed", self.theme), cx);
            cx.notify();
        }
    }

    pub(crate) fn request_live_mcp_oauth_cancel(
        &mut self,
        server_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        if self.live_market.is_mcp_oauth_cancelling(&server_id) {
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            return;
        }
        self.live_market.mcp_oauth_code_copied = None;
        let payload = json!({
            "action": "cancelMcpOAuth",
            "serverId": server_id,
        });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market
                .mcp_oauth_cancel_pending
                .insert(server_id, PendingSlot { id, token });
            self.live_market.mcp_action_error = None;
            cx.notify();
        } else {
            self.live_market.mcp_action_error = Some("request_failed".to_owned());
            self.notice(market_error_label("request_failed", self.theme), cx);
            cx.notify();
        }
    }

    pub(crate) fn open_live_mcp_oauth_disconnect_confirm(
        &mut self,
        server_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        if self.live_market.is_mcp_oauth_busy(&server_id)
            || !self.live_market.is_installed_oauth_server(&server_id)
        {
            return;
        }
        self.live_market.mcp_oauth_disconnect_confirm = Some(server_id);
        self.live_market.mcp_action_error = None;
        cx.notify();
    }

    pub(crate) fn cancel_live_mcp_oauth_disconnect(&mut self, cx: &mut Context<Self>) {
        self.live_market.mcp_oauth_disconnect_confirm = None;
        cx.notify();
    }

    pub(crate) fn confirm_live_mcp_oauth_disconnect(
        &mut self,
        server_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        if self.live_market.mcp_oauth_disconnect_confirm.as_deref() != Some(server_id.as_str())
            || self.live_market.is_mcp_oauth_busy(&server_id)
            || !self.live_market.is_installed_oauth_server(&server_id)
        {
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            return;
        }
        let payload = json!({
            "action": "disconnectMcpOAuth",
            "serverId": server_id,
            "confirm": true,
        });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market
                .mcp_oauth_disconnect_pending
                .insert(server_id, PendingSlot { id, token });
            self.live_market.mcp_action_error = None;
            cx.notify();
        } else {
            self.live_market.mcp_action_error = Some("request_failed".to_owned());
            self.notice(market_error_label("request_failed", self.theme), cx);
            cx.notify();
        }
    }

    pub(crate) fn copy_live_mcp_oauth_user_code(
        &mut self,
        server_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() {
            return;
        }
        let now = now_unix_ms();
        let Some(code) = self
            .live_market
            .mcp_oauth_for(&server_id)
            .and_then(|flow| flow.active_user_code(now))
            .map(str::to_owned)
        else {
            self.live_market.mcp_oauth_code_copied = None;
            cx.notify();
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(code));
        self.live_market.mcp_oauth_code_copied = Some(server_id);
        self.notice(
            self.theme
                .tr("Copied verification code.", "已复制一次性验证码。"),
            cx,
        );
        cx.notify();
    }

    pub(crate) fn ensure_live_builtin_agents_loaded(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id)
            || self.live_market.builtin_agents_loaded
            || self.live_market.builtin_agents_pending.is_some()
        {
            return;
        }
        if let Some(token) =
            self.send_service("market", id, json!({ "action": "builtinAgents" }), cx)
        {
            self.live_market.builtin_agents_pending = Some(PendingSlot { id, token });
        }
    }

    pub(crate) fn refresh_live_builtin_agents(&mut self, cx: &mut Context<Self>) {
        self.live_market.builtin_agents_loaded = false;
        self.live_market.builtin_agents_pending = None;
        self.ensure_live_builtin_agents_loaded(cx);
    }

    pub(crate) fn request_live_builtin_mcp_retry(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        if self.live_market.builtin_retry_pending.is_some() {
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            return;
        }
        if let Some(token) =
            self.send_service("market", id, json!({ "action": "retryBuiltinMcp" }), cx)
        {
            self.live_market.builtin_retry_pending = Some(PendingSlot { id, token });
            cx.notify();
        } else {
            self.notice(market_error_label("request_failed", self.theme), cx);
            cx.notify();
        }
    }

    pub(crate) fn receive_market(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if token == 0
            && let Ok(event) = &result
            && self.receive_market_skills_event(event, cx)
        {
            return;
        }
        if self.receive_workbench_slots(id, token, &result, cx)
            || self.receive_installed_edit(token, &result, cx)
            || self.receive_market_directory(id, token, &result, cx)
            || self.receive_market_contributions(id, token, &result, window, cx)
            || self.receive_market_mcp_extras(id, token, &result, cx)
            || self.receive_market_controls(id, token, &result, window, cx)
            || self.receive_market_add_wizard(id, token, &result, window, cx)
            || self.receive_market_plugin_install(id, token, &result, cx)
            || self.receive_market_nativeext(id, token, &result, window, cx)
            || self.receive_market_publish(id, token, &result, window, cx)
            || self.receive_market_servers(id, token, &result, window, cx)
            || self.receive_market_skills(id, token, &result, window, cx)
            || self.receive_market_views(id, token, &result, window, cx)
            || self.receive_market_images(id, token, &result, cx)
            || self.receive_market_computers(id, token, &result, window, cx)
            || self.receive_overview_plugin_cards(id, token, &result, window, cx)
            || self.receive_usage_plugin_cards(id, token, &result, window, cx)
            || self.receive_search_plugin_sources(id, token, &result, cx)
            || self.receive_plugin_export(id, token, &result, window, cx)
        {
            return;
        }
        match self.live_market.apply_response_with_page(
            id,
            token,
            self.active,
            self.page == Page::Marketplace,
            result,
        ) {
            ReceiveOutcome::Ignored => {}
            ReceiveOutcome::OverviewLoaded { start_discover } => {
                self.invalidate_market_image_misses(cx);
                if start_discover && self.page == Page::Marketplace {
                    self.request_live_market_discover(RemoteSource::All, false, cx);
                }
                cx.notify();
            }
            ReceiveOutcome::LocalDirty => {
                if !self.is_remote_workspace() {
                    self.live_settings.system.extensions.invalidate();
                }
                if self.page == Page::Marketplace
                    && self.live_market.overview_pending.is_none()
                    && self.live_market.toggle_pending.is_empty()
                    && self.live_market.install_pending.is_none()
                    && self.live_market.uninstall_pending.is_none()
                    && self.live_market.restore_pending.is_none()
                    && !self.live_market.install.is_busy()
                    && self.live_market.mcp_accept_pending.is_none()
                    && self.live_market.mcp_oauth_connect_pending.is_empty()
                    && self.live_market.mcp_oauth_disconnect_pending.is_empty()
                    && !self.live_market.manual_mcp.is_busy()
                {
                    self.request_live_market_overview(cx);
                    if let Some(LiveDetailTarget::InstalledMcp(server_id)) =
                        self.live_market.active_detail.clone()
                        && self.live_market.detail_pending.is_none()
                    {
                        self.request_live_market_detail(
                            LiveDetailTarget::InstalledMcp(server_id),
                            cx,
                        );
                    }
                }
                cx.notify();
            }
            ReceiveOutcome::Updated => {
                self.sync_market_document(cx);
                self.invalidate_market_image_misses(cx);
                cx.notify();
            }
            ReceiveOutcome::ToggleFailed { code } => {
                self.notice(market_error_label(&code, self.theme), cx);
                cx.notify();
            }
            ReceiveOutcome::DiscardStalePlan { row, handle } => {
                self.discard_staged_plan_on_row(row, handle, cx);
                cx.notify();
            }
            ReceiveOutcome::DiscardStaleManualMcp { row } => {
                self.discard_live_manual_mcp_on_row(row, cx);
                cx.notify();
            }
            ReceiveOutcome::PluginInstalled { plugin_id, title } => {
                if !self.is_remote_workspace() {
                    self.live_settings.system.extensions.invalidate();
                }
                self.live_market.space = Some(MarketSpace::Installed);
                self.live_market.installed_filter = Some(InstalledFilter::Plugins);
                self.open_live_market_detail(LiveDetailTarget::InstalledPlugin(plugin_id), cx);
                self.notice(
                    if self.theme.zh {
                        format!("已安装插件：{title}")
                    } else {
                        format!("Installed plugin: {title}")
                    },
                    cx,
                );
            }
            ReceiveOutcome::PluginInstallFailed { code } => {
                self.live_market.local_dirty = true;
                self.notice(market_error_label(&code, self.theme), cx);
                self.request_live_market_overview(cx);
                cx.notify();
            }
            ReceiveOutcome::PluginUninstalled { plugin_id } => {
                if !self.is_remote_workspace() {
                    self.live_settings.system.extensions.invalidate();
                }
                if self.live_market.active_detail
                    == Some(LiveDetailTarget::InstalledPlugin(plugin_id))
                {
                    self.close_live_market_detail(cx);
                    self.live_market.space = Some(MarketSpace::Installed);
                    self.live_market.installed_filter = Some(InstalledFilter::Plugins);
                }
                self.notice(self.theme.tr("Plugin uninstalled.", "插件已卸载。"), cx);
                cx.notify();
            }
            ReceiveOutcome::PluginUninstallFailed { code } => {
                self.live_market.local_dirty = true;
                self.notice(market_error_label(&code, self.theme), cx);
                self.request_live_market_overview(cx);
                cx.notify();
            }
            ReceiveOutcome::PluginRestored { plugin_id, title } => {
                if !self.is_remote_workspace() {
                    self.live_settings.system.extensions.invalidate();
                }
                self.live_market.space = Some(MarketSpace::Installed);
                self.live_market.installed_filter = Some(InstalledFilter::Plugins);
                self.open_live_market_detail(LiveDetailTarget::InstalledPlugin(plugin_id), cx);
                self.notice(
                    if self.theme.zh {
                        format!("已恢复插件：{title}")
                    } else {
                        format!("Restored plugin: {title}")
                    },
                    cx,
                );
            }
            ReceiveOutcome::PluginRestoreFailed { code } => {
                self.live_market.local_dirty = true;
                self.notice(market_error_label(&code, self.theme), cx);
                self.request_live_market_overview(cx);
                cx.notify();
            }
            ReceiveOutcome::McpChecked { server_id } => {
                if self.live_market.active_detail
                    == Some(LiveDetailTarget::InstalledMcp(server_id.clone()))
                {
                    self.request_live_market_detail(LiveDetailTarget::InstalledMcp(server_id), cx);
                }
                self.notice(
                    self.theme
                        .tr("MCP server check started.", "已发起 MCP 服务器探测。"),
                    cx,
                );
                cx.notify();
            }
            ReceiveOutcome::McpReconnected => {
                self.notice(
                    self.theme.tr(
                        "Reconnected MCP server for current session.",
                        "已为当前会话重新连接 MCP 服务器。",
                    ),
                    cx,
                );
                cx.notify();
            }
            ReceiveOutcome::McpToolsAccepted { count } => {
                self.notice(
                    if self.theme.zh {
                        format!("已确认并启用 {count} 项 MCP 工具变更。")
                    } else {
                        format!("Accepted {count} MCP tool change(s).")
                    },
                    cx,
                );
                cx.notify();
            }
            ReceiveOutcome::McpAcceptFailed { server_id, code } => {
                self.live_market.local_dirty = true;
                self.notice(market_error_label(&code, self.theme), cx);
                if self.live_market.active_detail
                    == Some(LiveDetailTarget::InstalledMcp(server_id.clone()))
                {
                    self.request_live_market_detail(LiveDetailTarget::InstalledMcp(server_id), cx);
                }
                cx.notify();
            }
            ReceiveOutcome::McpActionFailed { code } => {
                self.notice(market_error_label(&code, self.theme), cx);
                cx.notify();
            }
            ReceiveOutcome::ManualMcpAdded => {
                self.live_market.local_dirty = true;
                self.request_live_market_overview(cx);
                self.notice(
                    self.theme.tr(
                        "Manual MCP server added for all agents. Host check will run automatically.",
                        "已添加手动 MCP 服务器并对全部智能体生效，宿主将自动进行连接检查。",
                    ),
                    cx,
                );
                cx.notify();
            }
            ReceiveOutcome::ManualMcpChanged { operation } => {
                self.live_market.local_dirty = true;
                self.request_live_market_overview(cx);
                self.notice(
                    match operation {
                        ManualMcpOperation::Enable => self.theme.tr(
                            "Manual MCP server enabled for all agents.",
                            "已启用该手动 MCP 服务器（对全部智能体生效）。",
                        ),
                        ManualMcpOperation::Disable => self
                            .theme
                            .tr("Manual MCP server disabled.", "已停用该手动 MCP 服务器。"),
                        ManualMcpOperation::Remove => self.theme.tr(
                            "Manual MCP server removed from Kettu.",
                            "已从 Kettu 移除该手动 MCP 服务器。",
                        ),
                    },
                    cx,
                );
                cx.notify();
            }
            ReceiveOutcome::ManualMcpActionFailed {
                code,
                refresh_manual,
            } => {
                self.notice(manual_mcp_error_label(&code, self.theme), cx);
                if refresh_manual {
                    self.request_live_manual_mcp_list(cx);
                }
                cx.notify();
            }
            ReceiveOutcome::McpOAuthConnected { server_id } => {
                if self.live_market.active_detail
                    == Some(LiveDetailTarget::InstalledMcp(server_id.clone()))
                {
                    self.request_live_market_detail(LiveDetailTarget::InstalledMcp(server_id), cx);
                }
                self.notice(
                    self.theme
                        .tr("Connected to MCP server.", "已完成 MCP 服务器授权连接。"),
                    cx,
                );
                cx.notify();
            }
            ReceiveOutcome::McpOAuthReopened { opened } => {
                self.notice(
                    if opened {
                        self.theme.tr(
                            "Opened sign-in page in your system browser.",
                            "已在系统默认浏览器中重新打开授权页。",
                        )
                    } else {
                        mcp_oauth_error_label("browser_unavailable", self.theme)
                    },
                    cx,
                );
                cx.notify();
            }
            ReceiveOutcome::McpOAuthCancelled { cancelled } => {
                if cancelled {
                    self.notice(
                        self.theme.tr("Sign-in cancelled.", "已取消 MCP 授权登录。"),
                        cx,
                    );
                }
                cx.notify();
            }
            ReceiveOutcome::McpOAuthDisconnected { server_id } => {
                if self.live_market.active_detail
                    == Some(LiveDetailTarget::InstalledMcp(server_id.clone()))
                {
                    self.request_live_market_detail(LiveDetailTarget::InstalledMcp(server_id), cx);
                }
                self.notice(
                    self.theme.tr(
                        "Disconnected MCP server OAuth sign-in.",
                        "已解除该 MCP 服务器的 OAuth 授权连接。",
                    ),
                    cx,
                );
                cx.notify();
            }
            ReceiveOutcome::BuiltinRetried => {
                self.notice(
                    self.theme.tr(
                        "Built-in Kettu MCP server retried.",
                        "已重试内置 Kettu MCP 服务。",
                    ),
                    cx,
                );
                cx.notify();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_fixture(raw: &str) -> Value {
        serde_json::from_str(raw).expect("valid test json fixture")
    }

    fn sample_overview_json() -> Value {
        parse_fixture(
            r#"{
                "action": "overview",
                "cloudEnabled": true,
                "signedIn": false,
                "remote": {
                    "catalog": "idle",
                    "skills": "idle",
                    "ownPlugins": "idle",
                    "community": "idle"
                },
                "catalog": { "sections": [], "hasError": false },
                "skills": {
                    "catalog": [],
                    "builtin": [{
                        "name": "kettu-artifacts",
                        "title": "Kettu artifacts",
                        "description": "Create artifacts",
                        "enabled": true,
                        "group": "artifacts",
                        "disabledByGroup": false
                    }],
                    "own": [],
                    "hasError": false
                },
                "community": { "items": [], "yours": [] },
                "plugins": {
                    "installed": [{
                        "id": "p0123456789ab",
                        "name": "telegram-bridge",
                        "title": "Telegram Bridge",
                        "description": "Bridge bots",
                        "version": "1.2.0",
                        "author": "Kettu",
                        "license": "MIT",
                        "sourceKind": "kettu",
                        "origin": "@kettu/telegram-bridge",
                        "development": false,
                        "enabled": true,
                        "state": "ready",
                        "scriptState": "active",
                        "status": "Connected",
                        "native": false,
                        "hasScript": true,
                        "hasUpdate": false,
                        "hasHeldUpdate": false,
                        "hasUpdateError": false,
                        "hasPrevious": false,
                        "skillsCount": 1,
                        "serversCount": 1,
                        "workflowsCount": 0,
                        "commandsCount": 0,
                        "rolesCount": 0,
                        "themesCount": 0,
                        "templatesCount": 0,
                        "toolsCount": 1,
                        "missingSettingsCount": 0,
                        "secretsSetCount": 1,
                        "permissions": [{ "permission": "bots.bridge", "risk": "high", "isNetwork": false }],
                        "toolAgents": "all"
                    }],
                    "own": [],
                    "hasError": false,
                    "ownHasError": false
                },
                "mcp": {
                    "builtin": {
                        "name": "kettu",
                        "title": "Kettu",
                        "running": true,
                        "hasError": false,
                        "toolsCount": 1,
                        "activeToolsCount": 1,
                        "tools": [{
                            "name": "create_artifact",
                            "description": "Create an artifact",
                            "group": "artifacts",
                            "asks": false,
                            "off": false,
                            "readOnly": false,
                            "locked": false
                        }],
                        "places": [{ "agentId": "codex", "exists": true, "listCommand": "/mcp" }],
                        "externalEnabled": false
                    },
                    "servers": [],
                    "hasError": false,
                    "insightHasError": false
                }
            }"#,
        )
    }

    #[test]
    fn validates_token_row_and_active_session_strictly() {
        let mut state = State::default();
        state.rebind_row(1);
        state.overview_pending = Some(PendingSlot { id: 1, token: 42 });

        // Wrong token ignored.
        assert!(matches!(
            state.apply_response(1, 99, 1, Ok(sample_overview_json())),
            ReceiveOutcome::Ignored
        ));
        assert!(state.overview.is_none());

        // Wrong row ignored.
        assert!(matches!(
            state.apply_response(2, 42, 1, Ok(sample_overview_json())),
            ReceiveOutcome::Ignored
        ));
        assert!(state.overview.is_none());

        // Active row switched while in flight: pending is consumed but stale payload discarded.
        assert!(matches!(
            state.apply_response(1, 42, 2, Ok(sample_overview_json())),
            ReceiveOutcome::Ignored
        ));
        assert!(state.overview.is_none());
        assert!(state.overview_pending.is_none());

        // Matching token + row + active row loads cleanly and requests async discover once.
        state.rebind_row(2);
        state.overview_pending = Some(PendingSlot { id: 2, token: 43 });
        assert!(matches!(
            state.apply_response(2, 43, 2, Ok(sample_overview_json())),
            ReceiveOutcome::OverviewLoaded {
                start_discover: true
            }
        ));
        assert_eq!(state.overview.as_ref().unwrap().plugins.installed.len(), 1);
    }

    #[test]
    fn market_changes_discard_old_directory_state_and_restart_discovery() {
        let mut state = State::default();
        state.rebind_row(0);
        let mut overview = sample_overview_json();
        overview["remote"]["community"] = json!("error");
        overview["signedIn"] = json!(true);
        state.overview_pending = Some(PendingSlot { id: 0, token: 1 });
        state.apply_response(0, 1, 0, Ok(overview.clone()));
        state.discover_requested = true;
        state.retry_failed_directory_on_open();
        assert!(!state.discover_requested);

        state.discover_requested = true;
        state.overview.as_mut().unwrap().remote.community = RemoteSourceState::Ready;
        state.directory.error = Some("request_failed".into());
        state.retry_failed_directory_on_open();
        assert!(state.directory.error.is_none());
        assert!(state.discover_requested);

        state.overview_pending = Some(PendingSlot { id: 0, token: 2 });
        let changed = json!({"event": "changed", "scope": "community"});
        assert!(matches!(
            state.apply_response(0, 0, 0, Ok(changed)),
            ReceiveOutcome::LocalDirty
        ));
        assert!(matches!(
            state.apply_response(0, 2, 0, Ok(overview.clone())),
            ReceiveOutcome::Ignored
        ));
        assert!(!state.discover_requested);
        let ov = state.overview.as_ref().unwrap();
        assert!(!ov.signed_in);
        assert_eq!(ov.remote.community, RemoteSourceState::Idle);

        for (token, enabled) in [(3, false), (4, true)] {
            state.discover_requested = true;
            state.overview_pending = Some(PendingSlot { id: 0, token });
            overview["cloudEnabled"] = json!(enabled);
            assert!(matches!(
                state.apply_response(0, token, 0, Ok(overview.clone())),
                ReceiveOutcome::OverviewLoaded {
                    start_discover: true
                }
            ));
        }
    }

    #[test]
    fn discover_push_patches_remote_sources_without_disturbing_local_snapshot() {
        let mut state = State::default();
        state.rebind_row(0);
        state.overview_pending = Some(PendingSlot { id: 0, token: 1 });
        let _ = state.apply_response(0, 1, 0, Ok(sample_overview_json()));

        let push = parse_fixture(
            r#"{
                "event": "discover",
                "source": "catalog",
                "state": "ready",
                "remote": {
                    "catalog": "ready",
                    "skills": "loading",
                    "ownPlugins": "ready",
                    "community": "error"
                },
                "catalog": {
                    "sections": [{
                        "id": "featured",
                        "items": [{
                            "id": "io.github.github/github-mcp-server",
                            "title": "GitHub",
                            "publisher": "GitHub",
                            "official": true,
                            "description": "GitHub MCP",
                            "version": "1.0.0",
                            "updated": null,
                            "brand": "github",
                            "transport": "http",
                            "requiresAuth": true,
                            "requiredInputsCount": 0,
                            "hasSecretInputs": false
                        }]
                    }],
                    "hasError": false
                }
            }"#,
        );
        assert!(matches!(
            state.apply_response(0, 0, 0, Ok(push)),
            ReceiveOutcome::Updated
        ));
        let ov = state.overview.as_ref().unwrap();
        assert_eq!(ov.remote.catalog, RemoteSourceState::Ready);
        assert_eq!(ov.remote.community, RemoteSourceState::Error);
        assert_eq!(ov.catalog.sections[0].items.len(), 1);
        assert_eq!(ov.plugins.installed.len(), 1);
    }

    #[test]
    fn disconnect_and_row_switch_clear_state_and_reject_late_frames() {
        let mut state = State::default();
        state.rebind_row(0);
        state.overview_pending = Some(PendingSlot { id: 0, token: 5 });
        let _ = state.apply_response(0, 5, 0, Ok(sample_overview_json()));
        state.search_pending = Some(PendingSearch {
            id: 0,
            token: 6,
            query: "github".to_owned(),
            kind: MarketKindFilter::All,
        });

        // Switch row -> clears stale data & rejects old search reply.
        state.rebind_row(3);
        assert!(state.overview.is_none());
        assert!(matches!(
            state.apply_response(
                0,
                6,
                3,
                Ok(parse_fixture(
                    r#"{"query":"github","mcp":[],"community":[]}"#
                ))
            ),
            ReceiveOutcome::Ignored
        ));

        // Disconnect resets to Default::default() and rejects late push frames.
        state = State::default();
        assert!(matches!(
            state.apply_response(
                0,
                0,
                0,
                Ok(parse_fixture(r#"{"event":"changed","scope":"plugins"}"#))
            ),
            ReceiveOutcome::Ignored
        ));
    }

    #[test]
    fn plugin_toggle_updates_installed_entry_and_suppresses_echo_refresh() {
        let mut state = State::default();
        state.rebind_row(0);
        state.overview_pending = Some(PendingSlot { id: 0, token: 1 });
        let _ = state.apply_response(0, 1, 0, Ok(sample_overview_json()));

        state
            .toggle_pending
            .insert("p0123456789ab".to_owned(), PendingSlot { id: 0, token: 7 });
        let mut updated = sample_overview_json()["plugins"]["installed"][0].clone();
        updated["enabled"] = Value::Bool(false);
        updated["state"] = Value::String("off".to_owned());
        let mut resp = serde_json::Map::new();
        resp.insert(
            "action".to_owned(),
            Value::String("setPluginEnabled".to_owned()),
        );
        resp.insert("plugin".to_owned(), updated);
        assert!(matches!(
            state.apply_response(0, 7, 0, Ok(Value::Object(resp))),
            ReceiveOutcome::Updated
        ));
        assert!(!state.overview.as_ref().unwrap().plugins.installed[0].enabled);

        // Immediate echo plugins.changed is suppressed to avoid a redundant refresh loop.
        assert!(matches!(
            state.apply_response(
                0,
                0,
                0,
                Ok(parse_fixture(r#"{"event":"changed","scope":"plugins"}"#))
            ),
            ReceiveOutcome::Ignored
        ));
        // Subsequent external plugins.changed marks local_dirty normally.
        assert!(matches!(
            state.apply_response(
                0,
                0,
                0,
                Ok(parse_fixture(r#"{"event":"changed","scope":"plugins"}"#))
            ),
            ReceiveOutcome::LocalDirty
        ));
    }

    fn sample_preview_json(installable: bool, handle: &str) -> Value {
        let handle_json = if handle.is_empty() {
            "null".to_owned()
        } else {
            format!(r#""{handle}""#)
        };
        let refusal_json = if installable {
            "null"
        } else {
            r#""native_unsupported""#
        };
        parse_fixture(&format!(
            r#"{{
                "action": "inspectPlugin",
                "installable": {installable},
                "handle": {handle_json},
                "refusalReason": {refusal_json},
                "listingId": "01JABCDEF1234567890ABCDEF",
                "name": "review-helper",
                "title": "Review Helper",
                "description": "Helps review pull requests",
                "publisher": "@kettu",
                "official": true,
                "version": "1.2.0",
                "license": "MIT",
                "replaces": false,
                "hasScript": true,
                "scriptApi": 1,
                "permissions": [
                    {{ "permission": "sessions.read", "risk": "normal", "isNetwork": false }}
                ],
                "events": ["session.ready"],
                "servers": [
                    {{ "name": "review-api", "serverType": "streamable-http", "host": "api.example.com" }}
                ],
                "adds": [
                    {{ "label": "Skills", "items": ["review-pr"] }}
                ],
                "skippedSkills": [],
                "hasIgnoredHooks": false,
                "warningsCount": 0
            }}"#
        ))
    }

    #[test]
    fn inspect_preview_validates_active_detail_and_discards_stale_handle() {
        let mut state = State::default();
        state.rebind_row(0);
        state.active_detail = Some(LiveDetailTarget::Community(
            "01JABCDEF1234567890ABCDEF".to_owned(),
        ));
        state.inspect_pending = Some(PendingInspect {
            id: 0,
            token: 11,
            listing_id: "01JABCDEF1234567890ABCDEF".to_owned(),
        });

        // User left the detail page before inspect resolved -> must request discard!
        state.active_detail = None;
        let outcome = state.apply_response(
            0,
            11,
            0,
            Ok(sample_preview_json(
                true,
                "plan_0123456789abcdef0123456789abcdef",
            )),
        );
        assert!(matches!(
            outcome,
            ReceiveOutcome::DiscardStalePlan { row: 0, ref handle }
                if handle == "plan_0123456789abcdef0123456789abcdef"
        ));
        assert!(state.install_preview.is_none());

        // Matching detail loads preview cleanly.
        state.active_detail = Some(LiveDetailTarget::Community(
            "01JABCDEF1234567890ABCDEF".to_owned(),
        ));
        state.inspect_pending = Some(PendingInspect {
            id: 0,
            token: 12,
            listing_id: "01JABCDEF1234567890ABCDEF".to_owned(),
        });
        assert!(matches!(
            state.apply_response(
                0,
                12,
                0,
                Ok(sample_preview_json(
                    true,
                    "plan_fedcba9876543210fedcba9876543210",
                ))
            ),
            ReceiveOutcome::Updated
        ));
        let preview = state.install_preview.as_ref().expect("preview loaded");
        assert!(preview.installable);
        assert_eq!(preview.version, "1.2.0");

        // Refused preview also deserializes cleanly with no handle.
        state.inspect_pending = Some(PendingInspect {
            id: 0,
            token: 13,
            listing_id: "01JABCDEF1234567890ABCDEF".to_owned(),
        });
        assert!(matches!(
            state.apply_response(0, 13, 0, Ok(sample_preview_json(false, ""))),
            ReceiveOutcome::Updated
        ));
        let refused = state.install_preview.as_ref().expect("refusal loaded");
        assert!(!refused.installable);
        assert!(refused.handle.is_none());
        assert_eq!(
            refused.refusal_reason.as_deref(),
            Some("native_unsupported")
        );
    }

    #[test]
    fn install_and_uninstall_update_state_and_never_falsely_report_success() {
        let mut state = State::default();
        state.rebind_row(0);
        state.overview_pending = Some(PendingSlot { id: 0, token: 1 });
        let _ = state.apply_response(0, 1, 0, Ok(sample_overview_json()));

        // Install failure clears handle and reports PluginInstallFailed without mutating installed list.
        state.active_detail = Some(LiveDetailTarget::Community(
            "01JABCDEF1234567890ABCDEF".to_owned(),
        ));
        state.inspect_pending = Some(PendingInspect {
            id: 0,
            token: 2,
            listing_id: "01JABCDEF1234567890ABCDEF".to_owned(),
        });
        let _ = state.apply_response(
            0,
            2,
            0,
            Ok(sample_preview_json(
                true,
                "plan_0123456789abcdef0123456789abcdef",
            )),
        );
        state.install_pending = Some(PendingInstall {
            id: 0,
            token: 3,
            listing_id: "01JABCDEF1234567890ABCDEF".to_owned(),
        });
        assert!(matches!(
            state.apply_response(0, 3, 0, Err("conflict".to_owned())),
            ReceiveOutcome::PluginInstallFailed { ref code } if code == "conflict"
        ));
        assert!(state.install_preview.as_ref().unwrap().handle.is_none());
        assert!(!state.install_preview.as_ref().unwrap().installable);
        assert_eq!(state.overview.as_ref().unwrap().plugins.installed.len(), 1);

        // Install success replaces installed list and returns PluginInstalled.
        state.install_pending = Some(PendingInstall {
            id: 0,
            token: 4,
            listing_id: "01JABCDEF1234567890ABCDEF".to_owned(),
        });
        let existing = sample_overview_json()["plugins"]["installed"][0].clone();
        let mut added = existing.clone();
        added["id"] = Value::String("p999999999999".to_owned());
        added["title"] = Value::String("Review Helper".to_owned());
        let mut install_resp = serde_json::Map::new();
        install_resp.insert("plugin".to_owned(), added.clone());
        install_resp.insert(
            "installed".to_owned(),
            Value::Array(vec![existing.clone(), added]),
        );
        assert!(matches!(
            state.apply_response(0, 4, 0, Ok(Value::Object(install_resp))),
            ReceiveOutcome::PluginInstalled { ref plugin_id, .. } if plugin_id == "p999999999999"
        ));
        assert_eq!(state.overview.as_ref().unwrap().plugins.installed.len(), 2);
        assert!(state.install_preview.is_none());

        // Uninstall response that still contains the plugin is rejected (never false success).
        state.uninstall_confirm = Some(("p999999999999".to_owned(), Some("1.2.0".to_owned())));
        state.uninstall_pending = Some(PendingUninstall {
            id: 0,
            token: 5,
            plugin_id: "p999999999999".to_owned(),
        });
        let bad_uninstall = parse_fixture(
            r#"{ "pluginId": "p999999999999", "installed": [{ "id": "p999999999999", "name": "review-helper", "title": "Review Helper" }] }"#,
        );
        assert!(matches!(
            state.apply_response(0, 5, 0, Ok(bad_uninstall)),
            ReceiveOutcome::PluginUninstallFailed { .. }
        ));
        assert_eq!(state.overview.as_ref().unwrap().plugins.installed.len(), 2);

        // Uninstall success removes plugin from installed list.
        state.uninstall_pending = Some(PendingUninstall {
            id: 0,
            token: 6,
            plugin_id: "p999999999999".to_owned(),
        });
        let mut ok_uninstall = serde_json::Map::new();
        ok_uninstall.insert(
            "pluginId".to_owned(),
            Value::String("p999999999999".to_owned()),
        );
        ok_uninstall.insert("installed".to_owned(), Value::Array(vec![existing]));
        assert!(matches!(
            state.apply_response(0, 6, 0, Ok(Value::Object(ok_uninstall))),
            ReceiveOutcome::PluginUninstalled { ref plugin_id } if plugin_id == "p999999999999"
        ));
        assert_eq!(state.overview.as_ref().unwrap().plugins.installed.len(), 1);
        assert!(state.uninstall_confirm.is_none());
    }

    #[test]
    fn built_in_tools_accept_the_standalone_reply_only_while_that_page_is_active() {
        let mut state = State::default();
        state.rebind_row(0);
        state.space = Some(MarketSpace::Builtin);
        let pending = |token| PendingDetail {
            id: 0,
            token,
            target: LiveDetailTarget::BuiltinKettu,
        };
        let detail = json!({"kind":"builtin-kettu","id":"kettu","detail":{
            "kind":"builtin-kettu","builtin":{"name":"kettu","title":"Kettu","running":true}
        }});
        state.detail_pending = Some(pending(1));
        let _ = state.apply_response(0, 1, 0, Ok(detail.clone()));
        assert!(matches!(
            state.detail_data.as_ref().and_then(|response| response.detail.as_ref()),
            Some(LiveDetailPayload::BuiltinKettu { builtin }) if builtin.running
        ));
        state.detail_pending = Some(pending(2));
        let _ = state.apply_response(0, 2, 0, Ok(json!({"kind":"mcp","id":"other"})));
        assert!(state.detail_data.is_none());
        assert_eq!(state.detail_error.as_deref(), Some("request_failed"));
        state.detail_pending = Some(pending(3));
        state.space = Some(MarketSpace::Installed);
        assert!(matches!(
            state.apply_response(0, 3, 0, Ok(detail)),
            ReceiveOutcome::Ignored
        ));
    }

    #[test]
    fn mcp_detail_and_actions_update_state_and_reject_stale_diff_accept() {
        let mut state = State::default();
        state.rebind_row(0);
        state.overview_pending = Some(PendingSlot { id: 0, token: 1 });
        let _ = state.apply_response(0, 1, 0, Ok(sample_overview_json()));

        let server_id = "io.github.github/github-mcp-server";
        state.active_detail = Some(LiveDetailTarget::InstalledMcp(server_id.to_owned()));
        state.detail_pending = Some(PendingDetail {
            id: 0,
            token: 20,
            target: LiveDetailTarget::InstalledMcp(server_id.to_owned()),
        });
        let detail_json = parse_fixture(
            r#"{
                "kind": "mcp",
                "id": "io.github.github/github-mcp-server",
                "detail": {
                    "kind": "mcp",
                    "status": {
                        "serverId": "io.github.github/github-mcp-server",
                        "runState": "running",
                        "instances": 1,
                        "toolsCount": 2,
                        "activeToolsCount": 1,
                        "connectionState": "connected",
                        "checkState": "error",
                        "checkReason": "timeout",
                        "pendingToolChanges": 1,
                        "keysSetCount": 1,
                        "agents": [{ "agentId": "codex", "carry": "full", "tokens": 320 }]
                    },
                    "tools": [{
                        "name": "list_issues",
                        "summary": "List issues",
                        "bytes": 512,
                        "tags": ["read-only"],
                        "off": false,
                        "change": "added",
                        "held": true
                    }],
                    "toolGuard": "hold",
                    "addedTools": ["list_issues"],
                    "changedTools": [],
                    "removedTools": [],
                    "toolDiffs": [{
                        "name": "list_issues",
                        "kind": "added",
                        "descriptionChanged": true,
                        "beforeDescription": null,
                        "afterDescription": "List issues",
                        "schemaChanged": true,
                        "beforeSchema": null,
                        "afterSchema": "{}",
                        "truncated": false
                    }],
                    "toolDiffTruncated": false,
                    "diffReviewHandle": "mcpdiff_0123456789abcdef0123456789abcdef",
                    "instances": [{
                        "sharing": "session",
                        "running": true,
                        "forCurrentSession": true,
                        "startedAt": 1700000000000,
                        "lastCallAt": 1700000010000,
                        "stopsAt": null
                    }],
                    "instancesError": false,
                    "sessionState": {
                        "runState": "running",
                        "instances": 1,
                        "tools": 1,
                        "tokens": 320,
                        "off": false,
                        "routed": true,
                        "project": false
                    }
                }
            }"#,
        );
        assert!(matches!(
            state.apply_response(0, 20, 0, Ok(detail_json)),
            ReceiveOutcome::Updated
        ));
        let Some(LiveDetailPayload::Mcp(mcp)) =
            state.detail_data.as_ref().and_then(|d| d.detail.as_ref())
        else {
            panic!("expected boxed LiveMcpDetail");
        };
        assert_eq!(mcp.instances.len(), 1);
        assert!(mcp.instances[0].for_current_session);
        assert_eq!(mcp.tool_diffs.len(), 1);
        assert!(mcp.session_state.as_ref().is_some_and(|s| s.routed));

        // Conflict on acceptMcpTools invalidates local handle and surfaces McpAcceptFailed.
        state.mcp_diff_review_open = true;
        state.mcp_diff_selected.insert("list_issues".to_owned());
        state.mcp_accept_pending = Some(PendingMcpAccept {
            id: 0,
            token: 21,
            server_id: server_id.to_owned(),
        });
        assert!(matches!(
            state.apply_response(0, 21, 0, Err("conflict".to_owned())),
            ReceiveOutcome::McpAcceptFailed { ref code, .. } if code == "conflict"
        ));
        let Some(LiveDetailPayload::Mcp(mcp_after_err)) =
            state.detail_data.as_ref().and_then(|d| d.detail.as_ref())
        else {
            panic!("expected boxed LiveMcpDetail");
        };
        assert!(mcp_after_err.diff_review_handle.is_none());

        // Check response patches detail status cleanly.
        state
            .mcp_check_pending
            .insert(server_id.to_owned(), PendingSlot { id: 0, token: 22 });
        let check_resp = parse_fixture(
            r#"{
                "serverId": "io.github.github/github-mcp-server",
                "status": {
                    "serverId": "io.github.github/github-mcp-server",
                    "runState": "running",
                    "instances": 1,
                    "toolsCount": 2,
                    "activeToolsCount": 1,
                    "connectionState": "connected",
                    "checkState": "connected",
                    "checkReason": null,
                    "pendingToolChanges": 1,
                    "keysSetCount": 1,
                    "agents": []
                }
            }"#,
        );
        assert!(matches!(
            state.apply_response(0, 22, 0, Ok(check_resp)),
            ReceiveOutcome::McpChecked { .. }
        ));
        let Some(LiveDetailPayload::Mcp(mcp_checked)) =
            state.detail_data.as_ref().and_then(|d| d.detail.as_ref())
        else {
            panic!("expected boxed LiveMcpDetail");
        };
        assert_eq!(mcp_checked.status.check_state.as_deref(), Some("connected"));

        // Rebind clears MCP review & pending states.
        state.rebind_row(2);
        assert!(!state.mcp_diff_review_open);
        assert!(state.mcp_diff_selected.is_empty());
        assert!(state.mcp_check_pending.is_empty());
    }

    #[test]
    fn mcp_oauth_state_transitions_expiry_and_rebind_clearing() {
        let mut state = State::default();
        state.rebind_row(0);
        let sid = "io.github.github/github-mcp-server";

        // Seed installed OAuth MCP detail.
        state.active_detail = Some(LiveDetailTarget::InstalledMcp(sid.to_owned()));
        state.detail_pending = Some(PendingDetail {
            id: 0,
            token: 1,
            target: LiveDetailTarget::InstalledMcp(sid.to_owned()),
        });
        let detail = parse_fixture(
            r#"{
                "kind": "mcp",
                "id": "io.github.github/github-mcp-server",
                "detail": {
                    "kind": "mcp",
                    "status": {
                        "serverId": "io.github.github/github-mcp-server",
                        "runState": "needs-sign-in",
                        "instances": 0,
                        "toolsCount": null,
                        "activeToolsCount": null,
                        "connectionState": "disconnected",
                        "checkState": "needs-sign-in",
                        "checkReason": null,
                        "pendingToolChanges": 0,
                        "keysSetCount": 0,
                        "agents": []
                    },
                    "tools": null,
                    "oauth": null
                }
            }"#,
        );
        assert!(matches!(
            state.apply_response(0, 1, 0, Ok(detail)),
            ReceiveOutcome::Updated
        ));
        assert!(state.is_installed_oauth_server(sid));

        // Connect starts device flow with short userCode + validated verificationLocation.
        let future_ms = now_unix_ms() + 300_000;
        state
            .mcp_oauth_connect_pending
            .insert(sid.to_owned(), PendingSlot { id: 0, token: 2 });
        let connect_resp = json!({
            "action": "connectMcpOAuth",
            "serverId": sid,
            "status": {
                "serverId": sid,
                "runState": "needs-sign-in",
                "instances": 0,
                "toolsCount": null,
                "activeToolsCount": null,
                "connectionState": "disconnected",
                "checkState": "needs-sign-in",
                "checkReason": null,
                "pendingToolChanges": 0,
                "keysSetCount": 0,
                "agents": []
            },
            "oauth": {
                "phase": "waiting",
                "kind": "device",
                "openedOnHost": false,
                "userCode": "ABCD-1234",
                "verificationLocation": "https://github.com/login/device",
                "expiresAt": future_ms,
                "errorCode": null
            }
        });
        assert!(matches!(
            state.apply_response(0, 2, 0, Ok(connect_resp)),
            ReceiveOutcome::Updated
        ));
        let flow = state.mcp_oauth_for(sid).expect("device flow stored");
        assert_eq!(flow.active_user_code(future_ms - 1_000), Some("ABCD-1234"));
        assert_eq!(flow.active_user_code(future_ms), None);
        assert!(flow.is_expired_at(future_ms));

        // Push event mcpOAuth connected wipes short code and updates connectionState.
        state.mcp_oauth_code_copied = Some(sid.to_owned());
        let push_connected = json!({
            "event": "mcpOAuth",
            "serverId": sid,
            "connectionState": "connected",
            "oauth": null
        });
        assert!(matches!(
            state.apply_response(0, 0, 0, Ok(push_connected)),
            ReceiveOutcome::McpOAuthConnected { .. }
        ));
        assert!(state.mcp_oauth_for(sid).is_none());
        assert!(state.mcp_oauth_code_copied.is_none());
        let Some(LiveDetailPayload::Mcp(mcp)) =
            state.detail_data.as_ref().and_then(|d| d.detail.as_ref())
        else {
            panic!("expected boxed mcp detail");
        };
        assert_eq!(mcp.status.connection_state.as_deref(), Some("connected"));

        // Disconnect clears confirmed state and updates status to disconnected.
        state.mcp_oauth_disconnect_confirm = Some(sid.to_owned());
        state
            .mcp_oauth_disconnect_pending
            .insert(sid.to_owned(), PendingSlot { id: 0, token: 3 });
        let disc_resp = json!({
            "action": "disconnectMcpOAuth",
            "serverId": sid,
            "status": {
                "serverId": sid,
                "runState": "needs-sign-in",
                "instances": 0,
                "toolsCount": null,
                "activeToolsCount": null,
                "connectionState": "disconnected",
                "checkState": "needs-sign-in",
                "checkReason": null,
                "pendingToolChanges": 0,
                "keysSetCount": 0,
                "agents": []
            },
            "oauth": null
        });
        assert!(matches!(
            state.apply_response(0, 3, 0, Ok(disc_resp)),
            ReceiveOutcome::McpOAuthDisconnected { .. }
        ));
        assert!(state.mcp_oauth_disconnect_confirm.is_none());

        // Rebind wipes all OAuth state.
        state.mcp_oauth_states.insert(
            sid.to_owned(),
            LiveMcpOAuthState {
                phase: "waiting".to_owned(),
                kind: Some("browser".to_owned()),
                opened_on_host: true,
                user_code: None,
                verification_location: None,
                expires_at: Some(future_ms),
                error_code: None,
            },
        );
        state.rebind_row(1);
        assert!(state.mcp_oauth_states.is_empty());
        assert!(state.mcp_oauth_connect_pending.is_empty());
        assert!(state.mcp_oauth_disconnect_pending.is_empty());
    }
}
