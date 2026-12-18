//! Live marketplace state and service protocol handling for GPUI `--live` mode.
//! Keeps local snapshot reads separate from asynchronous remote discovery so
//! network errors or slow registries never block local plugin/MCP management.
use std::collections::HashMap;

use gpui::{Context, Window};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Page, Workbench,
    catalog::{InstalledFilter, MarketKindFilter, MarketSpace},
    ui::Theme,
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
    pub(crate) tags: Vec<String>,
    #[serde(default)]
    pub(crate) runtime_tier: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveCommunityData {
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
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveInstalledPlugin {
    pub(crate) id: String,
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
#[serde(tag = "kind", rename_all = "kebab-case")]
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
    #[serde(rename_all = "camelCase")]
    Mcp {
        status: LiveMcpServerStatus,
        #[serde(default)]
        tools: Option<Vec<LiveMcpToolInfo>>,
        #[serde(default)]
        added_tools: Vec<String>,
        #[serde(default)]
        changed_tools: Vec<String>,
        #[serde(default)]
        removed_tools: Vec<String>,
    },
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
        adds: Vec<LiveCommunityAdds>,
        #[serde(default)]
        has_server: bool,
        #[serde(default)]
        has_bundle: bool,
    },
    #[serde(rename = "builtin-kettu", rename_all = "camelCase")]
    BuiltinKettu { builtin: LiveBuiltinMcp },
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
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LiveDetailTarget {
    BuiltinKettu,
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
            Self::CatalogMcp(_) | Self::CatalogSkill(_) => None,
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
}

#[derive(Clone, Debug)]
struct PendingDetail {
    id: usize,
    token: u32,
    target: LiveDetailTarget,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) bound_row: Option<usize>,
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
    pub(crate) expanded_section: Option<String>,
    pub(crate) active_detail: Option<LiveDetailTarget>,

    pub(crate) search_result: Option<MarketSearchResponse>,
    pub(crate) search_error: Option<String>,
    pub(crate) last_searched_query: String,
    search_pending: Option<PendingSearch>,

    pub(crate) detail_data: Option<MarketDetailResponse>,
    pub(crate) detail_error: Option<String>,
    detail_pending: Option<PendingDetail>,

    toggle_pending: HashMap<String, PendingSlot>,
}

enum ReceiveOutcome {
    Ignored,
    OverviewLoaded { start_discover: bool },
    LocalDirty,
    Updated,
    ToggleFailed { code: String },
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

    pub(crate) fn is_overview_loading(&self) -> bool {
        self.overview_pending.is_some()
    }

    pub(crate) fn is_search_loading(&self) -> bool {
        self.search_pending.is_some()
    }

    pub(crate) fn is_detail_loading(&self) -> bool {
        self.detail_pending.is_some()
    }

    pub(crate) fn is_plugin_toggling(&self, plugin_id: &str) -> bool {
        self.toggle_pending.contains_key(plugin_id)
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
        self.toggle_pending.clear();
    }

    fn needs_initial_overview(&self, active_row: usize) -> bool {
        self.bound_row != Some(active_row)
            || (self.overview.is_none()
                && self.overview_error.is_none()
                && self.overview_pending.is_none())
            || (self.local_dirty
                && self.overview_pending.is_none()
                && self.toggle_pending.is_empty())
    }

    fn apply_response(
        &mut self,
        id: usize,
        token: u32,
        active_row: usize,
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
            }
        }

        // Strict token + row + active-row validation for all responses.
        let row_matches_active = self.bound_row == Some(id) && active_row == id;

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
                    Ok(res) => {
                        self.search_result = Some(res);
                        self.search_error = None;
                        ReceiveOutcome::Updated
                    }
                    Err(_) => {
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
            if !row_matches_active || self.active_detail.as_ref() != Some(&pending.target) {
                return ReceiveOutcome::Ignored;
            }
            return match result {
                Ok(val) => match serde_json::from_value::<MarketDetailResponse>(val) {
                    Ok(res) => {
                        self.detail_data = Some(res);
                        self.detail_error = None;
                        ReceiveOutcome::Updated
                    }
                    Err(_) => {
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
                    Ok(resp) => {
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
                    Err(_) => ReceiveOutcome::ToggleFailed {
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
        MarketKindFilter::Themes => "themes",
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
        _ => t.tr(
            "Could not reach local Marketplace services. Retry to try again.",
            "无法获取本机市场服务数据，请点击重试。",
        ),
    }
}

impl Workbench {
    /// Idempotent initial loader called from the live Marketplace render path.
    /// Fetches ONLY the fast local snapshot first; remote discovery kicks off
    /// asynchronously once local data lands.
    pub(crate) fn ensure_live_market_loaded(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let active = self.active;
        if self.live_market.bound_row != Some(active) {
            self.live_market.rebind_row(active);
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
        self.live_market.rebind_row(id);
        if self.live_market.overview_pending.is_some() {
            return;
        }
        if let Some(token) = self.send_service("market", id, json!({ "action": "overview" }), cx) {
            self.live_market.overview_pending = Some(PendingSlot { id, token });
            self.live_market.overview_error = None;
            self.live_market.local_dirty = false;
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
        let trimmed = query.trim().to_owned();
        if trimmed.is_empty() {
            self.live_market.search_result = None;
            self.live_market.search_error = None;
            self.live_market.search_pending = None;
            self.live_market.last_searched_query.clear();
            cx.notify();
            return;
        }
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        self.live_market.rebind_row(id);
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
        self.live_market.active_detail = Some(target.clone());
        self.live_market.detail_data = None;
        self.live_market.detail_error = None;
        self.live_market.detail_pending = None;
        self.request_live_market_detail(target, cx);
        cx.notify();
    }

    pub(crate) fn close_live_market_detail(&mut self, cx: &mut Context<Self>) {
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
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        if self.live_market.toggle_pending.contains_key(&plugin_id) {
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            return;
        }
        let payload = json!({
            "action": "setPluginEnabled",
            "pluginId": plugin_id,
            "enabled": enabled,
        });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market
                .toggle_pending
                .insert(plugin_id, PendingSlot { id, token });
            cx.notify();
        } else {
            self.notice(market_error_label("request_failed", self.theme), cx);
        }
    }

    pub(crate) fn receive_market(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self
            .live_market
            .apply_response(id, token, self.active, result)
        {
            ReceiveOutcome::Ignored => {}
            ReceiveOutcome::OverviewLoaded { start_discover } => {
                if start_discover && self.page == Page::Marketplace {
                    self.request_live_market_discover(RemoteSource::All, false, cx);
                }
                cx.notify();
            }
            ReceiveOutcome::LocalDirty => {
                if self.page == Page::Marketplace
                    && self.live_market.overview_pending.is_none()
                    && self.live_market.toggle_pending.is_empty()
                {
                    self.request_live_market_overview(cx);
                }
                cx.notify();
            }
            ReceiveOutcome::Updated => {
                cx.notify();
            }
            ReceiveOutcome::ToggleFailed { code } => {
                self.notice(market_error_label(&code, self.theme), cx);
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
}
