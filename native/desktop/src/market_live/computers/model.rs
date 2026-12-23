//! Wire models and UI state types for the live Marketplace cross-computer module
//! (`crate::market_live::computers`).
#![allow(dead_code)]

use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireComputerFacts {
    #[serde(default)]
    pub(crate) id: Option<String>,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) platform: String,
    #[serde(default)]
    pub(crate) this_computer: bool,
    #[serde(default)]
    pub(crate) online: bool,
    #[serde(default)]
    pub(crate) connecting: bool,
    #[serde(default)]
    pub(crate) last_online_at: Option<u64>,
    #[serde(default)]
    pub(crate) desktop: Option<bool>,
    #[serde(default = "default_true")]
    pub(crate) owned: bool,
    #[serde(default)]
    pub(crate) via: Option<String>,
    #[serde(default)]
    pub(crate) generation: Option<u64>,
    #[serde(default)]
    pub(crate) cached_only: bool,
    #[serde(default)]
    pub(crate) read_error: Option<String>,
}

fn default_true() -> bool {
    true
}

impl WireComputerFacts {
    pub(crate) fn cell_key(&self) -> &str {
        self.id.as_deref().unwrap_or("__local__")
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireComputerThing {
    pub(crate) key: String,
    pub(crate) kind: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) meta: String,
    #[serde(default)]
    pub(crate) state: String,
    #[serde(default)]
    pub(crate) version: Option<String>,
    #[serde(default)]
    pub(crate) latest: Option<String>,
    #[serde(default)]
    pub(crate) account: Option<String>,
    #[serde(default)]
    pub(crate) portable: bool,
    #[serde(default)]
    pub(crate) own_token: bool,
    #[serde(default)]
    pub(crate) desktop_only: bool,
    #[serde(default)]
    pub(crate) remote_installable: bool,
    #[serde(default)]
    pub(crate) ask: Option<String>,
    #[serde(default)]
    pub(crate) brand: Option<String>,
    #[serde(default)]
    pub(crate) official: bool,
    #[serde(default)]
    pub(crate) removable: bool,
    #[serde(default)]
    pub(crate) active_memory_layers: Vec<String>,
    #[serde(default)]
    pub(crate) source_kind: String,
    #[serde(default)]
    pub(crate) item_id: String,
    #[serde(default)]
    pub(crate) listing_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub(crate) enum WireMatrixCell {
    Has {
        state: String,
        #[serde(default)]
        version: Option<String>,
        #[serde(default)]
        latest: Option<String>,
    },
    Add,
    Cannot,
    None,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireMatrixRow {
    pub(crate) key: String,
    pub(crate) kind: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) meta: String,
    #[serde(default)]
    pub(crate) brand: Option<String>,
    #[serde(default)]
    pub(crate) official: bool,
    #[serde(default)]
    pub(crate) item_id: String,
    #[serde(default)]
    pub(crate) listing_id: Option<String>,
    #[serde(default)]
    pub(crate) source_kind: String,
    #[serde(default)]
    pub(crate) ask: Option<String>,
    #[serde(default)]
    pub(crate) cells: std::collections::BTreeMap<String, WireMatrixCell>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireMatrixGroup {
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) rows: Vec<WireMatrixRow>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireNeedsYouItem {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) host_id: Option<String>,
    pub(crate) host_name: String,
    pub(crate) key: String,
    pub(crate) kind: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) meta: String,
    pub(crate) why: String,
    #[serde(default)]
    pub(crate) reason: Option<String>,
    #[serde(default)]
    pub(crate) not_installed: bool,
    pub(crate) action_kind: String,
    #[serde(default)]
    pub(crate) item_id: String,
    #[serde(default)]
    pub(crate) listing_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireSetUpGap {
    #[serde(default)]
    pub(crate) from: Option<String>,
    pub(crate) from_name: String,
    #[serde(default)]
    pub(crate) to: Option<String>,
    pub(crate) to_name: String,
    pub(crate) missing_count: usize,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireOtherComputerItem {
    pub(crate) key: String,
    pub(crate) thing: WireComputerThing,
    #[serde(default)]
    pub(crate) host_ids: Vec<Option<String>>,
    pub(crate) count: usize,
    #[serde(default)]
    pub(crate) installable: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireInstallFailure {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) host_id: Option<String>,
    pub(crate) key: String,
    pub(crate) kind: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) meta: String,
    #[serde(default)]
    pub(crate) reason: Option<String>,
    #[serde(default)]
    pub(crate) at: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireComputersOverview {
    #[serde(default)]
    pub(crate) chosen_host_id: Option<String>,
    #[serde(default)]
    pub(crate) computers: Vec<WireComputerFacts>,
    #[serde(default)]
    pub(crate) default_compare_ids: Vec<Option<String>>,
    #[serde(default)]
    pub(crate) selected_compare_ids: Vec<Option<String>>,
    #[serde(default = "default_true")]
    pub(crate) only_differences: bool,
    #[serde(default)]
    pub(crate) matrix: Vec<WireMatrixGroup>,
    #[serde(default)]
    pub(crate) shown_count: usize,
    #[serde(default)]
    pub(crate) hidden_count: usize,
    #[serde(default)]
    pub(crate) total_things: usize,
    #[serde(default)]
    pub(crate) update_count: usize,
    #[serde(default)]
    pub(crate) needs_you: Vec<WireNeedsYouItem>,
    #[serde(default)]
    pub(crate) setup_gap: Option<WireSetUpGap>,
    #[serde(default)]
    pub(crate) on_other_computers: Vec<WireOtherComputerItem>,
    #[serde(default)]
    pub(crate) failures: Vec<WireInstallFailure>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireComputerWhy {
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) last_online_at: Option<u64>,
    #[serde(default)]
    pub(crate) platforms: Vec<String>,
    #[serde(default)]
    pub(crate) text: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub(crate) enum WireRailRowState {
    Connecting,
    Busy,
    Ready {
        #[serde(default)]
        version: Option<String>,
        #[serde(default)]
        account: Option<String>,
    },
    Update {
        #[serde(default)]
        version: Option<String>,
        latest: String,
    },
    Attention {
        state: String,
        #[serde(default)]
        version: Option<String>,
    },
    Failed {
        #[serde(default)]
        reason: Option<String>,
    },
    Offline {
        #[serde(default)]
        installed: bool,
        #[serde(default)]
        version: Option<String>,
        #[serde(default)]
        last_online_at: Option<u64>,
    },
    Cannot {
        why: WireComputerWhy,
    },
    Missing,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireRailComputerRow {
    pub(crate) computer: WireComputerFacts,
    pub(crate) row: WireRailRowState,
    #[serde(default)]
    pub(crate) picked: bool,
    #[serde(default)]
    pub(crate) cannot_run: bool,
    #[serde(default)]
    pub(crate) why: Vec<WireComputerWhy>,
    #[serde(default)]
    pub(crate) installed: bool,
    #[serde(default)]
    pub(crate) removable: bool,
    #[serde(default)]
    pub(crate) active_memory_layers: Vec<String>,
    #[serde(default)]
    pub(crate) requires_oauth: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WirePresence {
    pub(crate) installed: usize,
    pub(crate) total: usize,
    pub(crate) state: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireServerInput {
    pub(crate) name: String,
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) secret: bool,
    #[serde(default)]
    pub(crate) required: bool,
    #[serde(default)]
    pub(crate) prefix: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireItemRailResponse {
    pub(crate) item_key: String,
    pub(crate) kind: String,
    pub(crate) id: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) meta: String,
    pub(crate) presence: WirePresence,
    #[serde(default)]
    pub(crate) default_picked: Vec<Option<String>>,
    #[serde(default)]
    pub(crate) rows: Vec<WireRailComputerRow>,
    #[serde(default)]
    pub(crate) ask: Option<String>,
    #[serde(default)]
    pub(crate) inputs: Vec<WireServerInput>,
    #[serde(default)]
    pub(crate) oauth_flow: Option<String>,
    #[serde(default)]
    pub(crate) plugin_source: Option<Value>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireSetupLikePlanResponse {
    #[serde(default)]
    pub(crate) from: Option<WireComputerFacts>,
    #[serde(default)]
    pub(crate) to: Option<WireComputerFacts>,
    #[serde(default)]
    pub(crate) from_count: usize,
    #[serde(default)]
    pub(crate) shared_count: usize,
    #[serde(default)]
    pub(crate) missing: Vec<WireComputerThing>,
    #[serde(default)]
    pub(crate) default_picks: Vec<String>,
    #[serde(default)]
    pub(crate) available_sources: Vec<WireComputerFacts>,
    #[serde(default)]
    pub(crate) available_targets: Vec<WireComputerFacts>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireQueuedAsk {
    pub(crate) ask_kind: String,
    #[serde(default)]
    pub(crate) host_id: Option<String>,
    pub(crate) host_name: String,
    #[serde(default)]
    pub(crate) host_generation: Option<u64>,
    pub(crate) thing_key: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) meta: String,
    #[serde(default)]
    pub(crate) item_id: String,
    #[serde(default)]
    pub(crate) listing_id: Option<String>,
    #[serde(default)]
    pub(crate) plugin_source: Option<Value>,
    #[serde(default)]
    pub(crate) publisher: Option<String>,
    #[serde(default)]
    pub(crate) official: Option<bool>,
    #[serde(default)]
    pub(crate) inputs: Vec<WireServerInput>,
    #[serde(default)]
    pub(crate) oauth_flow: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireInstallTargetResult {
    #[serde(default)]
    pub(crate) host_id: Option<String>,
    pub(crate) host_name: String,
    #[serde(default)]
    pub(crate) ok: bool,
    #[serde(default)]
    pub(crate) outcome: String,
    #[serde(default)]
    pub(crate) error_code: Option<String>,
    #[serde(default)]
    pub(crate) reason: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireInstallOnResponse {
    pub(crate) status: String,
    pub(crate) thing_key: String,
    #[serde(default)]
    pub(crate) results: Vec<WireInstallTargetResult>,
    #[serde(default)]
    pub(crate) queued_asks: Vec<WireQueuedAsk>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireSetupLikeRunResponse {
    pub(crate) to_name: String,
    #[serde(default)]
    pub(crate) done: usize,
    #[serde(default)]
    pub(crate) asks: usize,
    #[serde(default)]
    pub(crate) failed: usize,
    #[serde(default)]
    pub(crate) queued_asks: Vec<WireQueuedAsk>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WirePluginPermission {
    pub(crate) permission: String,
    #[serde(default)]
    pub(crate) risk: String,
    #[serde(default)]
    pub(crate) domain: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WirePluginServer {
    pub(crate) name: String,
    pub(crate) server_type: String,
    #[serde(default)]
    pub(crate) host: String,
    #[serde(default)]
    pub(crate) risk: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WirePluginRecall {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) reason: String,
    #[serde(default)]
    pub(crate) advice: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WirePluginProgram {
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default)]
    pub(crate) from_folder: bool,
    #[serde(default)]
    pub(crate) hosted_build: Option<bool>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WirePluginPreview {
    #[serde(default)]
    pub(crate) installable: bool,
    #[serde(default)]
    pub(crate) refusal_reason: Option<String>,
    #[serde(default)]
    pub(crate) blocked_reason: Option<String>,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) publisher: String,
    #[serde(default)]
    pub(crate) version: String,
    #[serde(default)]
    pub(crate) permissions: Vec<WirePluginPermission>,
    #[serde(default)]
    pub(crate) servers: Vec<WirePluginServer>,
    #[serde(default)]
    pub(crate) recall: Option<WirePluginRecall>,
    #[serde(default)]
    pub(crate) program: Option<WirePluginProgram>,
    #[serde(default)]
    pub(crate) install_count: usize,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WirePluginInspectResponse {
    #[serde(default)]
    pub(crate) handle: Option<String>,
    #[serde(default)]
    pub(crate) host_id: Option<String>,
    pub(crate) host_name: String,
    #[serde(default)]
    pub(crate) host_generation: Option<u64>,
    pub(crate) thing_key: String,
    pub(crate) preview: WirePluginPreview,
    #[serde(default)]
    pub(crate) eligible_other_host_ids: Vec<Option<String>>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WirePluginBatchInstallResponse {
    #[serde(default)]
    pub(crate) all_failed: bool,
    #[serde(default)]
    pub(crate) should_close: bool,
    #[serde(default)]
    pub(crate) results: Vec<WireInstallTargetResult>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireMcpOAuthState {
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

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireMcpOAuthConnectResponse {
    #[serde(default)]
    pub(crate) host_id: Option<String>,
    pub(crate) server_id: String,
    #[serde(default)]
    pub(crate) oauth: Option<WireMcpOAuthState>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireUpdateItemResponse {
    pub(crate) outcome: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "event")]
pub(crate) enum ComputersPushEvent {
    #[serde(rename = "computers.changed")]
    Changed {
        #[serde(default)]
        #[serde(rename = "hostId")]
        host_id: Option<String>,
    },
    #[serde(rename = "computers.oauth")]
    OAuth {
        #[serde(default)]
        #[serde(rename = "hostId")]
        host_id: Option<String>,
        #[serde(rename = "serverId")]
        server_id: String,
        #[serde(default)]
        #[serde(rename = "connectionState")]
        connection_state: Option<String>,
        #[serde(default)]
        oauth: Option<WireMcpOAuthState>,
        #[serde(default)]
        #[serde(rename = "removedFresh")]
        removed_fresh: bool,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct RemoveConfirmTarget {
    pub(crate) host_id: Option<String>,
    pub(crate) host_name: String,
    pub(crate) host_generation: Option<u64>,
    pub(crate) thing_key: String,
    pub(crate) item_name: String,
    pub(crate) kind: String,
    pub(crate) requires_oauth: bool,
    pub(crate) active_memory_layers: Vec<String>,
}

#[derive(Clone, Debug)]
pub(crate) enum ComputersModal {
    SetupLike,
    ItemRail,
    McpKeys(WireQueuedAsk),
    McpOAuth {
        ask: WireQueuedAsk,
        oauth: Option<WireMcpOAuthState>,
        error: Option<String>,
    },
    PluginConsent(WirePluginInspectResponse),
    RemoveConfirm(RemoveConfirmTarget),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PendingKind {
    Overview,
    ItemRail,
    InstallOn {
        thing_key: String,
    },
    SetupLikePlan,
    SetupLikeRun,
    PluginInspect {
        thing_key: String,
    },
    PluginInstall,
    PluginDiscard,
    McpOAuthConnect {
        host_id: Option<String>,
        server_id: String,
    },
    McpOAuthReopen,
    McpOAuthCancel,
    UpdateItem {
        thing_key: String,
    },
    RemoveItem,
    RetryAttention,
    DismissFailure,
}

#[derive(Clone, Debug)]
pub(crate) struct PendingRequest {
    pub(crate) row_id: usize,
    pub(crate) kind: PendingKind,
}
