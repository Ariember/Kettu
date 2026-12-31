//! Live model providers state and host service bridge for GPUI `--live` mode.
//! Only safe, credential-free provider metadata crosses back from the host; optional API keys
//! are accepted strictly through a one-way masked input on explicit confirmation and never
//! persisted in UI state, logs, or responses.
mod bridge;
pub(crate) mod catalog;
mod draft;
mod preview;

use std::collections::BTreeMap;

use crate::{Workbench, ui::Theme};
use gpui::{AppContext as _, Context, Entity, Subscription, Window};
use gpui_component::input::{InputEvent, InputState};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub(crate) use bridge::{
    BridgePhase, BridgeSnapshot, BridgeState, progress_percent, safe_bridge_reason,
};
pub(crate) use draft::{
    CreateProviderMutation, DraftError, EndpointKeyPolicy, ModelDraftInput, ModelInput,
    ProtocolFlags, UpdateProviderMutation, UpsertModelMutation, endpoints_to_wire,
    parse_initial_models, validate_api_key, validate_endpoints_draft, validate_model_draft,
    validate_provider_name,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Protocol {
    Anthropic,
    Chat,
    Responses,
    Gemini,
}

impl Protocol {
    pub(crate) const ALL: [Self; 4] = [Self::Anthropic, Self::Chat, Self::Responses, Self::Gemini];

    pub(crate) fn wire_key(self) -> &'static str {
        match self {
            Self::Anthropic => "anthropic",
            Self::Chat => "chat",
            Self::Responses => "responses",
            Self::Gemini => "gemini",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Anthropic => "Anthropic",
            Self::Chat => "OpenAI Chat",
            Self::Responses => "OpenAI Responses",
            Self::Gemini => "Gemini",
        }
    }

    pub(crate) fn short_label(self) -> &'static str {
        match self {
            Self::Anthropic => "Anthropic",
            Self::Chat => "Chat",
            Self::Responses => "Responses",
            Self::Gemini => "Gemini",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ProviderKind {
    Preset,
    Custom,
    Local,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum AuthKind {
    Bearer,
    XApiKey,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ConnectionState {
    Unknown,
    Connected,
    Unreachable,
    AuthError,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ErrorKind {
    AuthInvalid,
    AuthForbidden,
    RegionBlocked,
    InsufficientBalance,
    RateLimited,
    InvalidAddress,
    Timeout,
    NotRunning,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ProbeStatus {
    Ok,
    Error,
    Skipped,
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProtocolStatus {
    pub(crate) protocol: Protocol,
    pub(crate) status: ProbeStatus,
    #[serde(default)]
    pub(crate) latency_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum NewModelsPolicy {
    Series,
    #[default]
    All,
    None,
}

impl NewModelsPolicy {
    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Series => t.setting("providers.newModels.series"),
            Self::All => t.tr("All", "全部"),
            Self::None => t.tr("None", "不自动启用"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ModelSource {
    Preset,
    Synced,
    Custom,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProviderModel {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) name: Option<String>,
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) recommended: bool,
    #[serde(default)]
    pub(crate) reasoning: Option<bool>,
    #[serde(default)]
    pub(crate) context_window: Option<u64>,
    pub(crate) source: ModelSource,
    #[serde(default)]
    pub(crate) missing_upstream: bool,
    #[serde(default)]
    pub(crate) protocols: Vec<Protocol>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProviderBalance {
    #[serde(default)]
    pub(crate) total: Option<f64>,
    pub(crate) currency: String,
    #[serde(default)]
    pub(crate) unlimited: bool,
    #[serde(default)]
    pub(crate) scope: Option<String>,
    #[serde(default)]
    pub(crate) fetched_at: Option<u64>,
    #[serde(default)]
    pub(crate) stale: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProviderItem {
    #[serde(default)]
    pub(crate) icon: Option<String>,
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) kind: ProviderKind,
    #[serde(default)]
    pub(crate) preset_id: Option<String>,
    #[serde(default)]
    pub(crate) route_id: Option<String>,
    #[serde(default)]
    pub(crate) follow_preset_updates: bool,
    #[serde(default)]
    pub(crate) new_models: NewModelsPolicy,
    #[serde(default)]
    pub(crate) disabled: bool,
    #[serde(default)]
    pub(crate) turned_on: bool,
    #[serde(default)]
    pub(crate) read_only: bool,
    pub(crate) is_local: bool,
    #[serde(default)]
    pub(crate) host_label: Option<String>,
    #[serde(default)]
    pub(crate) protocol_hosts: BTreeMap<Protocol, String>,
    #[serde(default)]
    pub(crate) protocols: Vec<Protocol>,
    pub(crate) auth_kind: AuthKind,
    pub(crate) key_configured: bool,
    #[serde(default)]
    pub(crate) key_unconfirmed: bool,
    #[serde(default)]
    pub(crate) has_custom_headers: bool,
    #[serde(default)]
    pub(crate) has_balance_spec: bool,
    #[serde(default)]
    pub(crate) has_quota_spec: bool,
    #[serde(default)]
    pub(crate) balance_error: bool,
    pub(crate) status: ConnectionState,
    #[serde(default)]
    pub(crate) error_kind: Option<ErrorKind>,
    #[serde(default)]
    pub(crate) latency_ms: Option<u64>,
    #[serde(default)]
    pub(crate) protocol_statuses: Vec<ProtocolStatus>,
    #[serde(default)]
    pub(crate) balance: Option<ProviderBalance>,
    pub(crate) enabled_model_count: usize,
    pub(crate) total_model_count: usize,
    #[serde(default)]
    pub(crate) new_model_count: usize,
    #[serde(default)]
    pub(crate) missing_model_count: usize,
    #[serde(default)]
    pub(crate) models: Vec<ProviderModel>,
}

impl ProviderItem {
    pub(crate) fn is_read_only(&self) -> bool {
        self.read_only
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum RouteUnavailableReason {
    UnsupportedAgent,
    NoEndpoints,
    ConversionDisabled,
    NoCompatibleProtocol,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(crate) enum ProviderRoute {
    Direct {
        protocol: Protocol,
    },
    Convert {
        #[serde(rename = "agentProtocol")]
        agent_protocol: Protocol,
        #[serde(rename = "upstreamProtocol")]
        upstream_protocol: Protocol,
    },
    Unavailable {
        reason: RouteUnavailableReason,
        #[serde(default, rename = "agentProtocol")]
        agent_protocol: Option<Protocol>,
        #[serde(default, rename = "upstreamProtocol")]
        upstream_protocol: Option<Protocol>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AgentBinding {
    pub(crate) provider_id: String,
    #[serde(default)]
    pub(crate) main_model: Option<String>,
    #[serde(default)]
    pub(crate) fast_model: Option<String>,
    #[serde(default)]
    pub(crate) subagent_model: Option<String>,
    #[serde(default)]
    pub(crate) context_window: Option<u64>,
    pub(crate) convert: bool,
    pub(crate) terminal_enabled: bool,
    pub(crate) route: ProviderRoute,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(crate) enum DefaultSelection {
    Official,
    Provider {
        #[serde(rename = "providerId")]
        provider_id: String,
        #[serde(default)]
        model: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AgentProviderOption {
    pub(crate) provider_id: String,
    pub(crate) route: ProviderRoute,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AgentProviders {
    pub(crate) agent_id: String,
    pub(crate) name: String,
    pub(crate) harness_id: String,
    #[serde(default)]
    pub(crate) supported_protocols: Vec<Protocol>,
    #[serde(default)]
    pub(crate) supports_terminal_config: bool,
    #[serde(default)]
    pub(crate) official_disabled: bool,
    #[serde(default)]
    pub(crate) default_selection: Option<DefaultSelection>,
    #[serde(default)]
    pub(crate) bindings: Vec<AgentBinding>,
    #[serde(default)]
    pub(crate) compatible_providers: Vec<AgentProviderOption>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DiscoveredProvider {
    pub(crate) opaque_id: String,
    #[serde(default)]
    pub(crate) agent_id: String,
    pub(crate) agent_name: String,
    pub(crate) source_file_name: String,
    pub(crate) protocol: Protocol,
    pub(crate) host_label: String,
    pub(crate) is_local: bool,
    pub(crate) key_found: bool,
    pub(crate) auth_kind: AuthKind,
    pub(crate) display_name: String,
    #[serde(default)]
    pub(crate) model: Option<String>,
    #[serde(default)]
    pub(crate) matched_provider_id: Option<String>,
    #[serde(default)]
    pub(crate) matched_provider_name: Option<String>,
    #[serde(default)]
    pub(crate) agent_scoped: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SyncAddedModel {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default)]
    pub(crate) context_window: Option<u64>,
    #[serde(default)]
    pub(crate) reasoning: Option<bool>,
    #[serde(default)]
    pub(crate) protocols: Vec<Protocol>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SyncMissingModel {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) protected_by: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ModelSyncPreview {
    pub(crate) sync_token: String,
    pub(crate) provider_id: String,
    pub(crate) upstream_count: usize,
    #[serde(default)]
    pub(crate) added: Vec<SyncAddedModel>,
    #[serde(default)]
    pub(crate) missing: Vec<SyncMissingModel>,
    #[serde(default)]
    pub(crate) unchanged_count: usize,
    #[serde(default)]
    pub(crate) unchanged_sample: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SyncSelection {
    pub(crate) sync_token: String,
    pub(crate) add_ids: Vec<String>,
    pub(crate) remove_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ApplySyncMutation {
    pub(crate) provider_id: String,
    pub(crate) sync_token: String,
    pub(crate) add_ids: Vec<String>,
    pub(crate) remove_ids: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PartialWriteStage {
    EndpointsFailed,
    NewKeyFailed,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PartialWriteNotice {
    pub(crate) provider_id: String,
    pub(crate) stage: PartialWriteStage,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Snapshot {
    pub(crate) revision: u64,
    #[serde(default)]
    catalog: Option<catalog::Catalog>,
    #[serde(default)]
    catalog_error: Option<String>,
    #[serde(default)]
    discovery_error: Option<String>,
    #[serde(default)]
    pub(crate) providers: Vec<ProviderItem>,
    #[serde(default)]
    pub(crate) agents: Vec<AgentProviders>,
    #[serde(default)]
    pub(crate) discovered_checked: bool,
    #[serde(default)]
    pub(crate) discovered: Vec<DiscoveredProvider>,
    #[serde(default)]
    pub(crate) sync_preview: Option<ModelSyncPreview>,
    #[serde(default)]
    pub(crate) partial_write: Option<PartialWriteNotice>,
}

impl Snapshot {
    // Balance and latency updates must not reset a checked draft. Only fields which can
    // change its actual model choices, route, or default require a fresh host projection.
    fn sources_changed(&self, next: &Self, agent_id: &str) -> bool {
        let previous = self.agents.iter().find(|a| a.agent_id == agent_id);
        let current = next.agents.iter().find(|a| a.agent_id == agent_id);
        let (Some(before), Some(after)) = (previous, current) else {
            return previous.is_some() != current.is_some();
        };
        if before.official_disabled != after.official_disabled
            || before.default_selection != after.default_selection
            || before.bindings != after.bindings
        {
            return true;
        }
        before.bindings.iter().any(|binding| {
            let original = self.providers.iter().find(|p| p.id == binding.provider_id);
            let updated = next.providers.iter().find(|p| p.id == binding.provider_id);
            match (original, updated) {
                (Some(a), Some(b)) => {
                    a.models != b.models
                        || a.name != b.name
                        || a.protocols != b.protocols
                        || a.protocol_hosts != b.protocol_hosts
                        || a.host_label != b.host_label
                }
                _ => original.is_some() != updated.is_some(),
            }
        })
    }

    pub(crate) fn provider_bound_agents(&self, provider_id: &str) -> Vec<&str> {
        let mut names = Vec::new();
        for agent in &self.agents {
            let referenced = agent.bindings.iter().any(|b| b.provider_id == provider_id)
                || matches!(
                    &agent.default_selection,
                    Some(DefaultSelection::Provider { provider_id: pid, .. }) if pid == provider_id
                );
            if referenced && !names.contains(&agent.name.as_str()) {
                names.push(agent.name.as_str());
            }
        }
        names
    }

    pub(crate) fn model_protected_by(&self, provider_id: &str, model_id: &str) -> Vec<&str> {
        let mut names = Vec::new();
        for agent in &self.agents {
            let mut hits = false;
            if let Some(DefaultSelection::Provider {
                provider_id: pid,
                model: Some(m),
            }) = &agent.default_selection
                && pid == provider_id
                && m == model_id
            {
                hits = true;
            }
            for binding in &agent.bindings {
                if binding.provider_id != provider_id {
                    continue;
                }
                if binding.main_model.as_deref() == Some(model_id)
                    || binding.fast_model.as_deref() == Some(model_id)
                    || binding.subagent_model.as_deref() == Some(model_id)
                {
                    hits = true;
                }
            }
            if hits && !names.contains(&agent.name.as_str()) {
                names.push(agent.name.as_str());
            }
        }
        names
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ModelFilter {
    #[default]
    Enabled,
    All,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UpdateBindingMutation {
    pub(crate) agent_id: String,
    pub(crate) provider_id: String,
    pub(crate) fast_model: Option<Option<String>>,
    pub(crate) subagent_model: Option<Option<String>>,
    pub(crate) context_window: Option<Option<u64>>,
    pub(crate) convert: Option<bool>,
    pub(crate) terminal_enabled: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Mutation {
    GetProvider {
        provider_id: String,
    },
    RefreshBalance {
        provider_id: String,
    },
    RefreshBalances {
        provider_ids: Option<Vec<String>>,
    },
    ConfirmKey {
        provider_id: String,
        expected_hosts: BTreeMap<Protocol, String>,
    },
    ToggleProviderDisabled {
        provider_id: String,
        disabled: bool,
    },
    DismissTurnedOn {
        provider_id: String,
    },
    SetFollowPreset {
        provider_id: String,
        follow: bool,
    },
    SetNewModels {
        provider_id: String,
        policy: NewModelsPolicy,
    },
    SelectPresetRoute {
        provider_id: String,
        route_id: String,
        catalog_sequence: u64,
    },
    Bind {
        agent_id: String,
        provider_id: String,
    },
    Unbind {
        agent_id: String,
        provider_id: String,
    },
    SetOfficialDisabled {
        agent_id: String,
        disabled: bool,
    },
    SetDefaultOfficial {
        agent_id: String,
    },
    SetDefaultProvider {
        agent_id: String,
        provider_id: String,
        model: Option<String>,
    },
    SetConvert {
        agent_id: String,
        provider_id: String,
        convert: bool,
    },
    UpdateBinding(Box<UpdateBindingMutation>),
    ImportDiscovered {
        opaque_id: String,
        name: Option<String>,
        bind_agent: bool,
        agent_scoped: bool,
    },
    ProbeProvider {
        provider_id: String,
    },
    SyncModels {
        provider_id: String,
    },
    ApplyModelSync(Box<ApplySyncMutation>),
    CreateProvider(Box<CreateProviderMutation>),
    UpdateProvider(Box<UpdateProviderMutation>),
    SetKey {
        provider_id: String,
    },
    ClearKey {
        provider_id: String,
    },
    ToggleModel {
        provider_id: String,
        model_id: String,
        enabled: bool,
    },
    BatchSetModels {
        provider_id: String,
        model_ids: Vec<String>,
        enabled: bool,
        replace_with_id: Option<String>,
    },
    UpsertModel(Box<UpsertModelMutation>),
    RemoveModel {
        provider_id: String,
        model_id: String,
    },
    RemoveProvider {
        provider_id: String,
    },
}

impl Mutation {
    /// Only destructive provider removal stages a separate confirmation card;
    /// discovered import and unconfirmed key confirmation are confirmed inside their
    /// dedicated review UI, and all other actions apply directly as in upstream.
    pub(crate) fn requires_confirmation(&self) -> bool {
        matches!(self, Self::RemoveProvider { .. })
    }

    pub(crate) fn needs_secret_input(&self) -> bool {
        match self {
            Self::CreateProvider(c) => c.has_api_key,
            Self::UpdateProvider(u) => u.endpoint_key_policy == Some(EndpointKeyPolicy::Replace),
            Self::SetKey { .. } => true,
            _ => false,
        }
    }

    pub(crate) fn is_editor_mutation(&self) -> bool {
        matches!(
            self,
            Self::CreateProvider(_)
                | Self::UpdateProvider(_)
                | Self::SetKey { .. }
                | Self::UpsertModel(_)
                | Self::ImportDiscovered { .. }
        )
    }

    pub(crate) fn payload(&self) -> Value {
        self.build_payload(None)
    }

    pub(crate) fn payload_with_secret(&self, api_key: Option<&str>) -> Option<Value> {
        if self.needs_secret_input() {
            let validated = validate_api_key(api_key.unwrap_or_default(), true).ok()??;
            Some(self.build_payload(Some(&validated)))
        } else {
            Some(self.build_payload(None))
        }
    }

    fn build_payload(&self, api_key: Option<&str>) -> Value {
        match self {
            Self::GetProvider { provider_id } => json!({
                "action": "getProvider",
                "providerId": provider_id,
            }),
            Self::RefreshBalance { provider_id } => json!({
                "action": "refreshBalance",
                "providerId": provider_id,
            }),
            Self::RefreshBalances { provider_ids } => match provider_ids {
                Some(ids) => json!({
                    "action": "refreshBalances",
                    "providerIds": ids,
                }),
                None => json!({
                    "action": "refreshBalances",
                }),
            },
            Self::ConfirmKey {
                provider_id,
                expected_hosts,
            } => {
                let mut hosts = Map::new();
                for (proto, host) in expected_hosts {
                    hosts.insert(proto.wire_key().to_owned(), Value::String(host.clone()));
                }
                json!({
                    "action": "confirmKey",
                    "providerId": provider_id,
                    "expectedHosts": Value::Object(hosts),
                    "confirmed": true,
                })
            }
            Self::ToggleProviderDisabled {
                provider_id,
                disabled,
            } => json!({
                "action": "updateProvider",
                "providerId": provider_id,
                "disabled": disabled,
            }),
            Self::DismissTurnedOn { provider_id } => json!({
                "action": "updateProvider",
                "providerId": provider_id,
                "turnedOn": false,
            }),
            Self::SetFollowPreset {
                provider_id,
                follow,
            } => json!({
                "action": "updateProvider",
                "providerId": provider_id,
                "followPresetUpdates": follow,
            }),
            Self::SetNewModels {
                provider_id,
                policy,
            } => json!({
                "action": "updateProvider",
                "providerId": provider_id,
                "newModels": policy,
            }),
            Self::SelectPresetRoute {
                provider_id,
                route_id,
                catalog_sequence,
            } => json!({
                "action": "updateProvider",
                "providerId": provider_id,
                "routeId": route_id,
                "catalogSequence": catalog_sequence,
            }),
            Self::Bind {
                agent_id,
                provider_id,
            } => json!({
                "action": "bind",
                "agentId": agent_id,
                "providerId": provider_id,
            }),
            Self::Unbind {
                agent_id,
                provider_id,
            } => json!({
                "action": "unbind",
                "agentId": agent_id,
                "providerId": provider_id,
            }),
            Self::SetOfficialDisabled { agent_id, disabled } => json!({
                "action": "setOfficialDisabled",
                "agentId": agent_id,
                "disabled": disabled,
            }),
            Self::SetDefaultOfficial { agent_id } => json!({
                "action": "setDefault",
                "agentId": agent_id,
                "target": { "kind": "official" },
            }),
            Self::SetDefaultProvider {
                agent_id,
                provider_id,
                model,
            } => {
                let target = match model {
                    Some(m) => json!({ "kind": "provider", "providerId": provider_id, "model": m }),
                    None => json!({ "kind": "provider", "providerId": provider_id }),
                };
                json!({
                    "action": "setDefault",
                    "agentId": agent_id,
                    "target": target,
                })
            }
            Self::SetConvert {
                agent_id,
                provider_id,
                convert,
            } => json!({
                "action": "setConvert",
                "agentId": agent_id,
                "providerId": provider_id,
                "convert": convert,
            }),
            Self::UpdateBinding(u) => {
                let mut map = Map::new();
                map.insert("action".to_owned(), json!("updateBinding"));
                map.insert("agentId".to_owned(), json!(u.agent_id));
                map.insert("providerId".to_owned(), json!(u.provider_id));
                if let Some(fast) = &u.fast_model {
                    map.insert(
                        "fastModel".to_owned(),
                        fast.as_ref()
                            .map_or(Value::Null, |v| Value::String(v.clone())),
                    );
                }
                if let Some(sub) = &u.subagent_model {
                    map.insert(
                        "subagentModel".to_owned(),
                        sub.as_ref()
                            .map_or(Value::Null, |v| Value::String(v.clone())),
                    );
                }
                if let Some(ctx) = u.context_window {
                    map.insert(
                        "contextWindow".to_owned(),
                        ctx.map_or(Value::Null, |v| json!(v)),
                    );
                }
                if let Some(conv) = u.convert {
                    map.insert("convert".to_owned(), Value::Bool(conv));
                }
                if let Some(term) = u.terminal_enabled {
                    map.insert("terminalEnabled".to_owned(), Value::Bool(term));
                }
                Value::Object(map)
            }
            Self::ImportDiscovered {
                opaque_id,
                name,
                bind_agent,
                agent_scoped,
            } => {
                let mut map = Map::new();
                map.insert(
                    "action".to_owned(),
                    json!(if *agent_scoped {
                        "importAgentDiscovered"
                    } else {
                        "importDiscovered"
                    }),
                );
                map.insert("opaqueId".to_owned(), json!(opaque_id));
                if let Some(custom_name) = name {
                    map.insert("name".to_owned(), json!(custom_name));
                }
                map.insert("bindAgent".to_owned(), Value::Bool(*bind_agent));
                map.insert("confirmed".to_owned(), Value::Bool(true));
                Value::Object(map)
            }
            Self::ProbeProvider { provider_id } => json!({
                "action": "probeProvider",
                "providerId": provider_id,
            }),
            Self::SyncModels { provider_id } => json!({
                "action": "syncModels",
                "providerId": provider_id,
            }),
            Self::ApplyModelSync(apply) => json!({
                "action": "applyModelSync",
                "providerId": apply.provider_id,
                "syncToken": apply.sync_token,
                "addIds": apply.add_ids,
                "removeIds": apply.remove_ids,
            }),
            Self::CreateProvider(create) => {
                let mut map = Map::new();
                map.insert("action".to_owned(), json!("createProvider"));
                map.insert("name".to_owned(), json!(create.name));
                if let Some((sequence, preset, route)) = &create.preset {
                    map.insert("catalogSequence".into(), json!(sequence));
                    map.insert("presetId".into(), json!(preset));
                    if let Some(route) = route {
                        map.insert("routeId".into(), json!(route));
                    }
                } else {
                    map.insert("endpoints".to_owned(), endpoints_to_wire(&create.endpoints));
                }
                map.insert("authKind".to_owned(), json!(create.auth_kind));
                if !create.models.is_empty() {
                    let models: Vec<Value> =
                        create.models.iter().map(ModelInput::to_wire).collect();
                    map.insert("models".to_owned(), Value::Array(models));
                }
                if create.has_api_key
                    && let Some(secret) = api_key
                {
                    map.insert("apiKey".to_owned(), Value::String(secret.to_owned()));
                }
                Value::Object(map)
            }
            Self::UpdateProvider(update) => {
                let mut map = Map::new();
                map.insert("action".to_owned(), json!("updateProvider"));
                map.insert("providerId".to_owned(), json!(update.provider_id));
                if let Some(name) = &update.name {
                    map.insert("name".to_owned(), json!(name));
                }
                if let Some(endpoints) = &update.endpoints {
                    map.insert("endpoints".to_owned(), endpoints_to_wire(endpoints));
                }
                if let Some(auth_kind) = update.auth_kind {
                    map.insert("authKind".to_owned(), json!(auth_kind));
                }
                if let Some(policy) = update.endpoint_key_policy
                    && let Some(wire) = policy.as_wire()
                {
                    map.insert("endpointKeyPolicy".to_owned(), json!(wire));
                    if policy == EndpointKeyPolicy::Replace
                        && let Some(secret) = api_key
                    {
                        map.insert("apiKey".to_owned(), Value::String(secret.to_owned()));
                    }
                }
                if update.clear_address_bound_config {
                    map.insert("clearAddressBoundConfig".to_owned(), Value::Bool(true));
                }
                Value::Object(map)
            }
            Self::SetKey { provider_id } => {
                let mut map = Map::new();
                map.insert("action".to_owned(), json!("setKey"));
                map.insert("providerId".to_owned(), json!(provider_id));
                if let Some(secret) = api_key {
                    map.insert("apiKey".to_owned(), Value::String(secret.to_owned()));
                }
                Value::Object(map)
            }
            Self::ClearKey { provider_id } => json!({
                "action": "clearKey",
                "providerId": provider_id,
            }),
            Self::ToggleModel {
                provider_id,
                model_id,
                enabled,
            } => json!({
                "action": "toggleModel",
                "providerId": provider_id,
                "modelId": model_id,
                "enabled": enabled,
            }),
            Self::BatchSetModels {
                provider_id,
                model_ids,
                enabled,
                replace_with_id,
            } => {
                let mut map = Map::new();
                map.insert("action".to_owned(), json!("batchSetModels"));
                map.insert("providerId".to_owned(), json!(provider_id));
                map.insert("modelIds".to_owned(), json!(model_ids));
                map.insert("enabled".to_owned(), Value::Bool(*enabled));
                if let Some(rep) = replace_with_id {
                    map.insert("replaceWithId".to_owned(), json!(rep));
                }
                Value::Object(map)
            }
            Self::UpsertModel(upsert) => json!({
                "action": "upsertModel",
                "providerId": upsert.provider_id,
                "model": upsert.model.to_wire(),
            }),
            Self::RemoveModel {
                provider_id,
                model_id,
            } => json!({
                "action": "removeModel",
                "providerId": provider_id,
                "modelId": model_id,
            }),
            Self::RemoveProvider { provider_id } => json!({
                "action": "removeProvider",
                "providerId": provider_id,
                "confirmed": true,
            }),
        }
    }

    pub(crate) fn agent_id(&self) -> Option<&str> {
        match self {
            Self::Bind { agent_id, .. }
            | Self::Unbind { agent_id, .. }
            | Self::SetOfficialDisabled { agent_id, .. }
            | Self::SetDefaultOfficial { agent_id }
            | Self::SetDefaultProvider { agent_id, .. }
            | Self::SetConvert { agent_id, .. } => Some(agent_id),
            Self::UpdateBinding(u) => Some(&u.agent_id),
            Self::GetProvider { .. }
            | Self::RefreshBalance { .. }
            | Self::RefreshBalances { .. }
            | Self::ConfirmKey { .. }
            | Self::ToggleProviderDisabled { .. }
            | Self::DismissTurnedOn { .. }
            | Self::SetFollowPreset { .. }
            | Self::SetNewModels { .. }
            | Self::SelectPresetRoute { .. }
            | Self::ImportDiscovered { .. }
            | Self::ProbeProvider { .. }
            | Self::SyncModels { .. }
            | Self::ApplyModelSync(_)
            | Self::CreateProvider(_)
            | Self::UpdateProvider(_)
            | Self::SetKey { .. }
            | Self::ClearKey { .. }
            | Self::ToggleModel { .. }
            | Self::BatchSetModels { .. }
            | Self::UpsertModel(_)
            | Self::RemoveModel { .. }
            | Self::RemoveProvider { .. } => None,
        }
    }

    pub(crate) fn provider_id(&self) -> Option<&str> {
        match self {
            Self::GetProvider { provider_id }
            | Self::RefreshBalance { provider_id }
            | Self::ConfirmKey { provider_id, .. }
            | Self::ToggleProviderDisabled { provider_id, .. }
            | Self::DismissTurnedOn { provider_id }
            | Self::SetFollowPreset { provider_id, .. }
            | Self::SetNewModels { provider_id, .. }
            | Self::SelectPresetRoute { provider_id, .. }
            | Self::Bind { provider_id, .. }
            | Self::Unbind { provider_id, .. }
            | Self::SetDefaultProvider { provider_id, .. }
            | Self::SetConvert { provider_id, .. }
            | Self::ProbeProvider { provider_id }
            | Self::SyncModels { provider_id }
            | Self::SetKey { provider_id }
            | Self::ClearKey { provider_id }
            | Self::ToggleModel { provider_id, .. }
            | Self::BatchSetModels { provider_id, .. }
            | Self::RemoveModel { provider_id, .. }
            | Self::RemoveProvider { provider_id } => Some(provider_id),
            Self::UpdateBinding(u) => Some(&u.provider_id),
            Self::ApplyModelSync(apply) => Some(&apply.provider_id),
            Self::UpdateProvider(update) => Some(&update.provider_id),
            Self::UpsertModel(upsert) => Some(&upsert.provider_id),
            Self::RefreshBalances { .. }
            | Self::SetOfficialDisabled { .. }
            | Self::SetDefaultOfficial { .. }
            | Self::ImportDiscovered { .. }
            | Self::CreateProvider(_) => None,
        }
    }

    fn still_valid_for(&self, snapshot: &Snapshot) -> bool {
        match self {
            Self::GetProvider { provider_id } => {
                snapshot.providers.iter().any(|p| p.id == *provider_id)
            }
            Self::RefreshBalance { provider_id } => snapshot
                .providers
                .iter()
                .any(|p| p.id == *provider_id && !p.is_local),
            Self::RefreshBalances { .. } => true,
            Self::ConfirmKey {
                provider_id,
                expected_hosts,
            } => {
                !expected_hosts.is_empty()
                    && snapshot.providers.iter().any(|p| {
                        p.id == *provider_id
                            && !p.is_read_only()
                            && p.key_unconfirmed
                            && p.protocol_hosts == *expected_hosts
                    })
            }
            Self::ToggleProviderDisabled { provider_id, .. }
            | Self::DismissTurnedOn { provider_id }
            | Self::SetNewModels { provider_id, .. } => {
                snapshot.providers.iter().any(|p| p.id == *provider_id)
            }
            Self::SetFollowPreset { provider_id, .. }
            | Self::SelectPresetRoute { provider_id, .. } => snapshot
                .providers
                .iter()
                .any(|p| p.id == *provider_id && !p.is_read_only() && p.preset_id.is_some()),
            Self::CreateProvider(_) => true,
            Self::UpdateProvider(update) => snapshot
                .providers
                .iter()
                .any(|p| p.id == update.provider_id && !p.is_read_only()),
            Self::SetKey { provider_id } => snapshot
                .providers
                .iter()
                .any(|p| p.id == *provider_id && !p.is_read_only()),
            Self::ClearKey { provider_id } => snapshot
                .providers
                .iter()
                .any(|p| p.id == *provider_id && !p.is_read_only() && p.key_configured),
            Self::ToggleModel {
                provider_id,
                model_id,
                ..
            } => snapshot
                .providers
                .iter()
                .any(|p| p.id == *provider_id && p.models.iter().any(|m| m.id == *model_id)),
            Self::BatchSetModels {
                provider_id,
                model_ids,
                replace_with_id,
                ..
            } => {
                !model_ids.is_empty()
                    && snapshot.providers.iter().any(|p| {
                        p.id == *provider_id
                            && model_ids
                                .iter()
                                .all(|id| p.models.iter().any(|m| m.id == *id))
                            && replace_with_id
                                .as_deref()
                                .is_none_or(|rep| p.models.iter().any(|m| m.id == rep))
                    })
            }
            Self::UpsertModel(upsert) => snapshot.providers.iter().any(|p| {
                p.id == upsert.provider_id
                    && upsert
                        .model
                        .protocols
                        .iter()
                        .all(|proto| p.protocols.contains(proto))
            }),
            Self::RemoveModel {
                provider_id,
                model_id,
            } => snapshot
                .providers
                .iter()
                .any(|p| p.id == *provider_id && p.models.iter().any(|m| m.id == *model_id)),
            Self::RemoveProvider { provider_id } => snapshot
                .providers
                .iter()
                .any(|p| p.id == *provider_id && !p.is_read_only()),
            Self::ImportDiscovered {
                opaque_id,
                bind_agent,
                ..
            } => snapshot.discovered.iter().any(|d| {
                d.opaque_id == *opaque_id && (*bind_agent || d.matched_provider_id.is_none())
            }),
            Self::ProbeProvider { provider_id } => {
                snapshot.providers.iter().any(|p| p.id == *provider_id)
            }
            Self::SyncModels { provider_id } => snapshot
                .providers
                .iter()
                .any(|p| p.id == *provider_id && !p.protocols.is_empty()),
            Self::ApplyModelSync(apply) => {
                if apply.add_ids.is_empty() && apply.remove_ids.is_empty() {
                    return false;
                }
                let Some(preview) = snapshot.sync_preview.as_ref() else {
                    return false;
                };
                if preview.sync_token != apply.sync_token
                    || preview.provider_id != apply.provider_id
                {
                    return false;
                }
                let Some(provider) = snapshot
                    .providers
                    .iter()
                    .find(|p| p.id == apply.provider_id)
                else {
                    return false;
                };
                if provider.protocols.is_empty() {
                    return false;
                }
                let add_ok = apply.add_ids.iter().all(|id| {
                    preview.added.iter().any(|m| {
                        m.id == *id
                            && (m.protocols.is_empty()
                                || m.protocols.iter().any(|p| provider.protocols.contains(p)))
                    })
                });
                let remove_ok = apply.remove_ids.iter().all(|id| {
                    preview
                        .missing
                        .iter()
                        .any(|m| m.id == *id && m.protected_by.is_empty())
                });
                add_ok && remove_ok
            }
            _ => {
                let Some(agent_id) = self.agent_id() else {
                    return false;
                };
                let Some(agent) = snapshot.agents.iter().find(|a| a.agent_id == agent_id) else {
                    return false;
                };
                match self {
                    Self::Bind { provider_id, .. } => {
                        snapshot.providers.iter().any(|p| p.id == *provider_id)
                            && !agent.bindings.iter().any(|b| b.provider_id == *provider_id)
                    }
                    Self::Unbind { provider_id, .. } | Self::SetConvert { provider_id, .. } => {
                        snapshot.providers.iter().any(|p| p.id == *provider_id)
                            && agent.bindings.iter().any(|b| b.provider_id == *provider_id)
                    }
                    Self::UpdateBinding(u) => {
                        snapshot.providers.iter().any(|p| p.id == u.provider_id)
                            && agent
                                .bindings
                                .iter()
                                .any(|b| b.provider_id == u.provider_id)
                            && (u.terminal_enabled.is_none() || agent.supports_terminal_config)
                    }
                    Self::SetOfficialDisabled { disabled, .. } => {
                        *disabled != agent.official_disabled
                    }
                    Self::SetDefaultOfficial { .. } => !agent.official_disabled,
                    Self::SetDefaultProvider {
                        provider_id, model, ..
                    } => {
                        let Some(provider) =
                            snapshot.providers.iter().find(|p| p.id == *provider_id)
                        else {
                            return false;
                        };
                        if !agent.bindings.iter().any(|b| b.provider_id == *provider_id) {
                            return false;
                        }
                        match model {
                            Some(m) => provider
                                .models
                                .iter()
                                .any(|item| item.id == *m && !item.missing_upstream),
                            None => true,
                        }
                    }
                    _ => false,
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingKind {
    Load,
    Discover,
    Mutation,
}

struct Pending {
    id: usize,
    project: String,
    token: u32,
    kind: PendingKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProviderEditor {
    Create {
        auth_kind: AuthKind,
        protocols: ProtocolFlags,
        validation_error: Option<DraftError>,
    },
    Edit {
        provider_id: String,
        auth_kind: AuthKind,
        edit_endpoints: bool,
        protocols: ProtocolFlags,
        key_policy: EndpointKeyPolicy,
        validation_error: Option<DraftError>,
    },
    UpdateKey {
        provider_id: String,
        validation_error: Option<DraftError>,
    },
    Model {
        provider_id: String,
        editing_model_id: Option<String>,
        reasoning: bool,
        enabled: bool,
        protocols: ProtocolFlags,
        validation_error: Option<DraftError>,
    },
    ImportDiscovered {
        opaque_id: String,
        bind_agent: bool,
        validation_error: Option<DraftError>,
    },
}

impl ProviderEditor {
    pub(crate) fn clear_validation_error(&mut self) {
        match self {
            Self::Create {
                validation_error, ..
            }
            | Self::Edit {
                validation_error, ..
            }
            | Self::UpdateKey {
                validation_error, ..
            }
            | Self::Model {
                validation_error, ..
            }
            | Self::ImportDiscovered {
                validation_error, ..
            } => *validation_error = None,
        }
    }

    pub(crate) fn set_validation_error(&mut self, err: DraftError) {
        match self {
            Self::Create {
                validation_error, ..
            }
            | Self::Edit {
                validation_error, ..
            }
            | Self::UpdateKey {
                validation_error, ..
            }
            | Self::Model {
                validation_error, ..
            }
            | Self::ImportDiscovered {
                validation_error, ..
            } => *validation_error = Some(err),
        }
    }

    pub(crate) fn provider_id(&self) -> Option<&str> {
        match self {
            Self::Create { .. } | Self::ImportDiscovered { .. } => None,
            Self::Edit { provider_id, .. }
            | Self::UpdateKey { provider_id, .. }
            | Self::Model { provider_id, .. } => Some(provider_id),
        }
    }
}

#[derive(Default)]
pub(crate) struct ProviderInputs {
    pub(crate) search: Option<Entity<InputState>>,
    pub(crate) name: Option<Entity<InputState>>,
    pub(crate) url_anthropic: Option<Entity<InputState>>,
    pub(crate) url_chat: Option<Entity<InputState>>,
    pub(crate) url_responses: Option<Entity<InputState>>,
    pub(crate) url_gemini: Option<Entity<InputState>>,
    pub(crate) initial_models: Option<Entity<InputState>>,
    pub(crate) secret_key: Option<Entity<InputState>>,
    pub(crate) model_id: Option<Entity<InputState>>,
    pub(crate) model_name: Option<Entity<InputState>>,
    pub(crate) model_context: Option<Entity<InputState>>,
    subscriptions: Vec<Subscription>,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) catalog: Option<catalog::Catalog>,
    pub(crate) preset: Option<catalog::SelectedPreset>,
    pub(crate) browsing: bool,
    pub(crate) snapshot: Option<Snapshot>,
    pending: Option<Pending>,
    pub(crate) failed: bool,
    pub(crate) last_error: Option<String>,
    pub(crate) partial_write: Option<PartialWriteNotice>,
    pub(crate) selected_provider_id: Option<String>,
    pub(crate) expanded_agent_binding: Option<(String, String)>,
    pub(crate) model_filter: ModelFilter,
    pub(crate) confirm: Option<Mutation>,
    pub(crate) sync_selection: Option<SyncSelection>,
    pub(crate) dismissed_sync_token: Option<String>,
    pub(crate) editor: Option<ProviderEditor>,
    pub(crate) inputs: ProviderInputs,
    clearing_inputs: bool,
    pub(crate) balances_refreshed: bool,
    pub(crate) bridge: BridgeState,
}

impl State {
    pub(crate) fn is_busy(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn is_discovering(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|p| p.kind == PendingKind::Discover)
    }

    pub(crate) fn is_mutating(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|p| p.kind == PendingKind::Mutation)
    }

    pub(crate) fn needs_load(&self) -> bool {
        self.pending.is_none() && self.snapshot.is_none() && !self.failed
    }

    fn receive(
        &mut self,
        id: usize,
        token: u32,
        project: Option<&str>,
        result: Result<Value, String>,
    ) -> bool {
        let mut was_mutation_reply = false;
        if token == 0 {
            if id != 0 || (self.snapshot.is_none() && self.pending.is_none()) {
                return false;
            }
        } else {
            let Some(pending) = self.pending.take_if(|p| p.token == token && p.id == id) else {
                return false;
            };
            was_mutation_reply = pending.kind == PendingKind::Mutation;
            if project != Some(pending.project.as_str()) {
                // Active row or project changed while in flight: discard stale reply
                // and let the new view perform a fresh read. Never replay a write.
                self.snapshot = None;
                self.failed = false;
                self.last_error = None;
                self.partial_write = None;
                self.confirm = None;
                self.editor = None;
                self.preset = None;
                self.catalog = None;
                self.browsing = false;
                self.inputs = Default::default();
                self.sync_selection = None;
                self.dismissed_sync_token = None;
                self.balances_refreshed = false;
                return true;
            }
        }

        let snapshot = match result {
            Ok(data) => match serde_json::from_value::<Snapshot>(data) {
                Ok(snapshot) if snapshot.revision > 0 => snapshot,
                _ => {
                    self.record_error("request_failed".to_owned());
                    return true;
                }
            },
            Err(code) => {
                self.record_error(code);
                return true;
            }
        };

        if self
            .snapshot
            .as_ref()
            .is_some_and(|current| snapshot.revision <= current.revision)
        {
            return token != 0;
        }

        self.apply_snapshot(snapshot, was_mutation_reply);
        true
    }

    fn record_error(&mut self, code: String) {
        self.last_error = Some(code);
        if self.snapshot.is_none() {
            self.failed = true;
        }
    }

    fn apply_snapshot(&mut self, mut snapshot: Snapshot, close_editor_on_success: bool) {
        if let Some(catalog) = snapshot.catalog.take() {
            self.catalog = Some(catalog);
        }
        let warning = snapshot
            .catalog_error
            .take()
            .or_else(|| snapshot.discovery_error.take());
        let prev_ids: Vec<String> = self
            .snapshot
            .as_ref()
            .map(|s| s.providers.iter().map(|p| p.id.clone()).collect())
            .unwrap_or_default();

        if let Some(selected) = &self.selected_provider_id
            && !snapshot.providers.iter().any(|p| p.id == *selected)
        {
            self.selected_provider_id = None;
        }

        if let Some(notice) = snapshot.partial_write.clone() {
            self.partial_write = Some(notice);
        } else if close_editor_on_success {
            self.partial_write = None;
        }

        if close_editor_on_success && snapshot.partial_write.is_none() {
            self.preset = None;
            self.browsing = false;
            if matches!(
                self.editor,
                Some(ProviderEditor::Create { .. } | ProviderEditor::ImportDiscovered { .. })
            ) && let Some(added) = snapshot
                .providers
                .iter()
                .find(|p| !prev_ids.iter().any(|id| id == &p.id))
            {
                self.selected_provider_id = Some(added.id.clone());
            }
            self.editor = None;
        } else if let Some(target_id) = self.editor.as_ref().and_then(ProviderEditor::provider_id)
            && !snapshot.providers.iter().any(|p| {
                p.id == target_id
                    && (matches!(self.editor, Some(ProviderEditor::Model { .. }))
                        || !p.is_read_only())
            })
        {
            self.editor = None;
        } else if let Some(ProviderEditor::ImportDiscovered { opaque_id, .. }) = &self.editor
            && !snapshot
                .discovered
                .iter()
                .any(|d| d.opaque_id == *opaque_id)
        {
            self.editor = None;
        }

        match &snapshot.sync_preview {
            Some(preview) => {
                let provider = snapshot
                    .providers
                    .iter()
                    .find(|p| p.id == preview.provider_id);
                let token_changed = self
                    .sync_selection
                    .as_ref()
                    .is_none_or(|sel| sel.sync_token != preview.sync_token);
                if token_changed {
                    let add_ids = preview
                        .added
                        .iter()
                        .filter(|m| {
                            m.protocols.is_empty()
                                || provider.is_some_and(|p| {
                                    m.protocols.iter().any(|proto| p.protocols.contains(proto))
                                })
                        })
                        .map(|m| m.id.clone())
                        .collect();
                    let remove_ids = preview
                        .missing
                        .iter()
                        .filter(|m| m.protected_by.is_empty())
                        .map(|m| m.id.clone())
                        .collect();
                    self.sync_selection = Some(SyncSelection {
                        sync_token: preview.sync_token.clone(),
                        add_ids,
                        remove_ids,
                    });
                    if self.dismissed_sync_token.as_deref() != Some(preview.sync_token.as_str()) {
                        self.dismissed_sync_token = None;
                    }
                } else if let Some(sel) = self.sync_selection.as_mut() {
                    sel.remove_ids.retain(|id| {
                        preview
                            .missing
                            .iter()
                            .any(|m| m.id == *id && m.protected_by.is_empty())
                    });
                }
            }
            None => {
                self.sync_selection = None;
                self.dismissed_sync_token = None;
            }
        }
        if let Some(confirm) = &self.confirm
            && !confirm.still_valid_for(&snapshot)
        {
            self.confirm = None;
        }
        let is_partial_push = snapshot.partial_write.is_some();
        self.snapshot = Some(snapshot);
        self.failed = false;
        if !is_partial_push {
            self.last_error = warning;
        }
    }
}

pub(crate) fn partial_write_message(t: Theme, notice: &PartialWriteNotice) -> &'static str {
    match notice.stage {
        PartialWriteStage::EndpointsFailed => t.tr(
            "Partial write: the previous API key was cleared for safety, but saving the new endpoint address failed. State has been refreshed; review and retry.",
            "部分写入：为防止旧凭据发往新地址已先清除旧密钥，但保存新地址失败。状态已刷新，请核对后重试。",
        ),
        PartialWriteStage::NewKeyFailed => t.tr(
            "Partial write: endpoint changes were saved (and any old key was cleared when the address changed), but saving the new API key failed. State has been refreshed; set the new key to finish.",
            "部分写入：地址变更已保存（地址变动时已先清除旧密钥），但写入新密钥失败。状态已刷新，请重新设置新密钥。",
        ),
    }
}

pub(crate) fn safe_error_message(t: Theme, code: &str) -> &'static str {
    match code {
        "not_found" => t.tr(
            "That provider or model is no longer available on this host. Refresh and try again.",
            "该模型 API 或模型在本机宿主中已不存在，请刷新后重试。",
        ),
        "agent_unavailable" => t.tr(
            "That agent is currently unavailable on this host.",
            "该智能体当前在本机宿主中不可用。",
        ),
        "operation_restricted" => t.tr(
            "This change is restricted for the current provider or agent configuration.",
            "当前服务商或智能体配置不允许执行此更改。",
        ),
        "invalid_request" | "unexpected_field" => t.tr(
            "The provider request was rejected by host validation.",
            "模型 API 请求未通过宿主参数校验。",
        ),
        "conflict" => t.tr(
            "The provider configuration changed on the host. Refresh or preview again before applying.",
            "本机宿主中的服务商配置已变动，请刷新或重新预览后再确认应用。",
        ),
        "session_busy" => t.tr(
            "Another provider update is still running. Please wait a moment.",
            "另一项模型 API 更改仍在执行中，请稍候。",
        ),
        _ => t.tr(
            "Could not complete the model provider request on this host.",
            "无法在本机宿主上完成此模型 API 请求。",
        ),
    }
}

impl Workbench {
    pub(crate) fn load_live_providers(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() {
            self.live_providers
                .snapshot
                .get_or_insert_with(Default::default);
            self.live_providers
                .catalog
                .get_or_insert_with(catalog::Catalog::bundled);
            return;
        }
        if self.live_providers.needs_load() && self.services_ready() {
            self.request_providers(
                json!({ "action": "list", "catalog": true }),
                PendingKind::Load,
                cx,
            );
        }
    }

    pub(crate) fn refresh_live_providers(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() {
            self.dismiss_providers_error(cx);
            return;
        }
        if self.live_providers.is_busy() {
            return;
        }
        self.live_providers.confirm = None;
        self.live_providers.partial_write = None;
        self.live_providers.balances_refreshed = false;
        self.request_providers(
            json!({ "action": "refresh", "catalog": true }),
            PendingKind::Load,
            cx,
        );
    }

    pub(crate) fn refresh_provider_balances_if_needed(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_providers.is_busy()
            || self.live_providers.balances_refreshed
        {
            return;
        }
        let has_balance_provider = self.live_providers.snapshot.as_ref().is_some_and(|s| {
            s.providers
                .iter()
                .any(|p| !p.is_local && p.has_balance_spec)
        });
        self.live_providers.balances_refreshed = true;
        if has_balance_provider {
            let payload = Mutation::RefreshBalances { provider_ids: None }.payload();
            self.request_providers(payload, PendingKind::Load, cx);
        }
    }

    pub(crate) fn open_import_discovered_editor(
        &mut self,
        opaque_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_providers.is_busy() {
            return;
        }
        let Some(entry) = self
            .live_providers
            .snapshot
            .as_ref()
            .and_then(|s| s.discovered.iter().find(|d| d.opaque_id == opaque_id))
            .cloned()
        else {
            return;
        };
        self.ensure_provider_inputs(window, cx);
        self.live_providers.browsing = false;
        self.live_providers.preset = None;
        self.settings.scroll_epoch += 1;
        self.live_providers.confirm = None;
        self.live_providers.last_error = None;
        self.clear_provider_secret_input(window, cx);
        self.set_provider_input_value(
            self.live_providers.inputs.name.clone(),
            entry.display_name,
            window,
            cx,
        );
        self.live_providers.editor = Some(ProviderEditor::ImportDiscovered {
            opaque_id,
            bind_agent: true,
            validation_error: None,
        });
        cx.notify();
    }

    pub(crate) fn toggle_import_discovered_bind(&mut self, cx: &mut Context<Self>) {
        if self.live_providers.is_busy() {
            return;
        }
        if let Some(ProviderEditor::ImportDiscovered {
            bind_agent,
            validation_error,
            ..
        }) = self.live_providers.editor.as_mut()
        {
            *bind_agent = !*bind_agent;
            *validation_error = None;
            cx.notify();
        }
    }

    pub(crate) fn discover_live_providers(&mut self, cx: &mut Context<Self>) {
        if self.live_providers.is_busy() {
            return;
        }
        self.live_providers.confirm = None;
        self.request_providers(json!({ "action": "discover" }), PendingKind::Discover, cx);
    }

    pub(crate) fn discover_agent_providers(&mut self, agent_id: String, cx: &mut Context<Self>) {
        if self.live_providers.is_busy() {
            return;
        }
        self.live_providers.confirm = None;
        self.request_providers(
            json!({ "action": "discoverAgent", "agentId": agent_id }),
            PendingKind::Discover,
            cx,
        );
    }

    fn create_provider_input(
        &mut self,
        placeholder: &str,
        masked: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let ph = placeholder.to_owned();
        let ent = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder(ph);
            if masked {
                state = state.masked(true);
            }
            state
        });
        let sub = cx.subscribe_in(
            &ent,
            window,
            |this, state, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    if !this.live_providers.clearing_inputs {
                        if let Some(ed) = this.live_providers.editor.as_mut() {
                            ed.clear_validation_error();
                        }
                        if this
                            .live_providers
                            .confirm
                            .as_ref()
                            .is_some_and(Mutation::is_editor_mutation)
                        {
                            this.live_providers.confirm = None;
                        }
                        cx.notify();
                    }
                }
                InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                    this.stage_active_provider_editor(window, cx);
                }
                _ => {}
            },
        );
        self.live_providers.inputs.subscriptions.push(sub);
        ent
    }

    pub(crate) fn ensure_provider_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let t = self.theme;
        if self.live_providers.inputs.name.is_none() {
            let ent = self.create_provider_input(
                t.tr(
                    "e.g. Company Relay or Local Ollama",
                    "例如 公司中转站 或 本机 Ollama",
                ),
                false,
                window,
                cx,
            );
            self.live_providers.inputs.name = Some(ent);
        }
        if self.live_providers.inputs.url_anthropic.is_none() {
            let ent = self.create_provider_input("https://api.anthropic.com", false, window, cx);
            self.live_providers.inputs.url_anthropic = Some(ent);
        }
        if self.live_providers.inputs.url_chat.is_none() {
            let ent = self.create_provider_input("https://api.openai.com/v1", false, window, cx);
            self.live_providers.inputs.url_chat = Some(ent);
        }
        if self.live_providers.inputs.url_responses.is_none() {
            let ent = self.create_provider_input("https://api.openai.com/v1", false, window, cx);
            self.live_providers.inputs.url_responses = Some(ent);
        }
        if self.live_providers.inputs.url_gemini.is_none() {
            let ent = self.create_provider_input(
                "https://generativelanguage.googleapis.com/v1beta",
                false,
                window,
                cx,
            );
            self.live_providers.inputs.url_gemini = Some(ent);
        }
        if self.live_providers.inputs.initial_models.is_none() {
            let ent = self.create_provider_input(
                t.tr(
                    "Optional: claude-sonnet-4-5, gpt-5 (comma-separated)",
                    "可选：claude-sonnet-4-5, gpt-5（逗号分隔）",
                ),
                false,
                window,
                cx,
            );
            self.live_providers.inputs.initial_models = Some(ent);
        }
        if self.live_providers.inputs.secret_key.is_none() {
            let ent = self.create_provider_input(
                t.tr(
                    "One-way masked input (sent only on confirmation)",
                    "单向掩码输入（仅确认提交时发送，不留存界面）",
                ),
                true,
                window,
                cx,
            );
            self.live_providers.inputs.secret_key = Some(ent);
        }
        if self.live_providers.inputs.model_id.is_none() {
            let ent = self.create_provider_input(
                t.tr("e.g. claude-sonnet-4-5", "例如 claude-sonnet-4-5"),
                false,
                window,
                cx,
            );
            self.live_providers.inputs.model_id = Some(ent);
        }
        if self.live_providers.inputs.model_name.is_none() {
            let ent = self.create_provider_input(
                t.tr("Optional display name", "可选显示名称"),
                false,
                window,
                cx,
            );
            self.live_providers.inputs.model_name = Some(ent);
        }
        if self.live_providers.inputs.model_context.is_none() {
            let ent = self.create_provider_input("128000", false, window, cx);
            self.live_providers.inputs.model_context = Some(ent);
        }
    }

    fn set_provider_input_value(
        &mut self,
        ent: Option<Entity<InputState>>,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ent) = ent {
            self.live_providers.clearing_inputs = true;
            ent.update(cx, |s, cx| s.set_value(value, window, cx));
            self.live_providers.clearing_inputs = false;
        }
    }

    pub(crate) fn clear_provider_secret_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let secret = self.live_providers.inputs.secret_key.clone();
        self.set_provider_input_value(secret, String::new(), window, cx);
    }

    pub(crate) fn open_create_provider_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_providers.is_busy() {
            return;
        }
        self.ensure_provider_inputs(window, cx);
        self.live_providers.browsing = false;
        self.live_providers.preset = None;
        self.settings.scroll_epoch += 1;
        self.live_providers.confirm = None;
        self.live_providers.last_error = None;
        for ent in [
            self.live_providers.inputs.name.clone(),
            self.live_providers.inputs.url_anthropic.clone(),
            self.live_providers.inputs.url_chat.clone(),
            self.live_providers.inputs.url_responses.clone(),
            self.live_providers.inputs.url_gemini.clone(),
            self.live_providers.inputs.initial_models.clone(),
            self.live_providers.inputs.secret_key.clone(),
        ] {
            self.set_provider_input_value(ent, String::new(), window, cx);
        }
        self.live_providers.editor = Some(ProviderEditor::Create {
            auth_kind: AuthKind::Bearer,
            protocols: ProtocolFlags {
                chat: true,
                ..ProtocolFlags::default()
            },
            validation_error: None,
        });
        cx.notify();
    }

    pub(crate) fn open_edit_provider_editor(
        &mut self,
        provider_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_providers.is_busy() {
            return;
        }
        let Some(provider) = self
            .live_providers
            .snapshot
            .as_ref()
            .and_then(|s| s.providers.iter().find(|p| p.id == provider_id))
            .filter(|p| !p.is_read_only())
            .cloned()
        else {
            return;
        };
        self.ensure_provider_inputs(window, cx);
        self.settings.scroll_epoch += 1;
        self.live_providers.confirm = None;
        self.live_providers.last_error = None;
        self.set_provider_input_value(
            self.live_providers.inputs.name.clone(),
            provider.name.clone(),
            window,
            cx,
        );
        for ent in [
            self.live_providers.inputs.url_anthropic.clone(),
            self.live_providers.inputs.url_chat.clone(),
            self.live_providers.inputs.url_responses.clone(),
            self.live_providers.inputs.url_gemini.clone(),
            self.live_providers.inputs.secret_key.clone(),
        ] {
            self.set_provider_input_value(ent, String::new(), window, cx);
        }
        let mut protocols = ProtocolFlags::from_protocols(&provider.protocols);
        if !protocols.any() {
            protocols.chat = true;
        }
        self.live_providers.selected_provider_id = Some(provider.id.clone());
        self.live_providers.editor = Some(ProviderEditor::Edit {
            provider_id: provider.id,
            auth_kind: provider.auth_kind,
            edit_endpoints: false,
            protocols,
            key_policy: EndpointKeyPolicy::Keep,
            validation_error: None,
        });
        cx.notify();
    }

    pub(crate) fn open_key_editor(
        &mut self,
        provider_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_providers.is_busy() {
            return;
        }
        let allowed = self.live_providers.snapshot.as_ref().is_some_and(|s| {
            s.providers
                .iter()
                .any(|p| p.id == provider_id && !p.is_read_only())
        });
        if !allowed {
            return;
        }
        self.ensure_provider_inputs(window, cx);
        self.settings.scroll_epoch += 1;
        self.live_providers.confirm = None;
        self.live_providers.last_error = None;
        self.clear_provider_secret_input(window, cx);
        self.live_providers.selected_provider_id = Some(provider_id.clone());
        self.live_providers.editor = Some(ProviderEditor::UpdateKey {
            provider_id,
            validation_error: None,
        });
        cx.notify();
    }

    pub(crate) fn open_model_editor(
        &mut self,
        provider_id: String,
        model_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_providers.is_busy() {
            return;
        }
        let Some(provider) = self
            .live_providers
            .snapshot
            .as_ref()
            .and_then(|s| s.providers.iter().find(|p| p.id == provider_id))
            .cloned()
        else {
            return;
        };
        let existing = model_id
            .as_deref()
            .and_then(|mid| provider.models.iter().find(|m| m.id == mid))
            .cloned();
        if model_id.is_some() && existing.is_none() {
            return;
        }
        self.ensure_provider_inputs(window, cx);
        self.settings.scroll_epoch += 1;
        self.live_providers.confirm = None;
        self.live_providers.last_error = None;
        self.clear_provider_secret_input(window, cx);

        let id_val = existing.as_ref().map(|m| m.id.clone()).unwrap_or_default();
        let name_val = existing
            .as_ref()
            .and_then(|m| m.name.clone())
            .unwrap_or_default();
        let ctx_val = existing
            .as_ref()
            .and_then(|m| m.context_window)
            .map(|n| n.to_string())
            .unwrap_or_default();
        self.set_provider_input_value(
            self.live_providers.inputs.model_id.clone(),
            id_val,
            window,
            cx,
        );
        self.set_provider_input_value(
            self.live_providers.inputs.model_name.clone(),
            name_val,
            window,
            cx,
        );
        self.set_provider_input_value(
            self.live_providers.inputs.model_context.clone(),
            ctx_val,
            window,
            cx,
        );

        let protocols = existing
            .as_ref()
            .map(|m| ProtocolFlags::from_protocols(&m.protocols))
            .unwrap_or_default();
        self.live_providers.selected_provider_id = Some(provider.id.clone());
        self.live_providers.editor = Some(ProviderEditor::Model {
            provider_id: provider.id,
            editing_model_id: existing.as_ref().map(|m| m.id.clone()),
            reasoning: existing.as_ref().is_some_and(|m| m.reasoning == Some(true)),
            enabled: existing.as_ref().is_none_or(|m| m.enabled),
            protocols,
            validation_error: None,
        });
        cx.notify();
    }

    pub(crate) fn close_provider_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.live_providers.is_busy() {
            return;
        }
        self.clear_provider_secret_input(window, cx);
        self.live_providers.preset = None;
        self.live_providers.browsing = false;
        self.settings.scroll_epoch += 1;
        self.settings.open_menu = None;
        self.live_providers.editor = None;
        if self
            .live_providers
            .confirm
            .as_ref()
            .is_some_and(Mutation::is_editor_mutation)
        {
            self.live_providers.confirm = None;
        }
        cx.notify();
    }

    pub(crate) fn set_provider_editor_auth(&mut self, auth_kind: AuthKind, cx: &mut Context<Self>) {
        if self.live_providers.is_busy() {
            return;
        }
        match self.live_providers.editor.as_mut() {
            Some(ProviderEditor::Create {
                auth_kind: slot,
                validation_error,
                ..
            })
            | Some(ProviderEditor::Edit {
                auth_kind: slot,
                validation_error,
                ..
            }) => {
                *slot = auth_kind;
                *validation_error = None;
                if self
                    .live_providers
                    .confirm
                    .as_ref()
                    .is_some_and(Mutation::is_editor_mutation)
                {
                    self.live_providers.confirm = None;
                }
                cx.notify();
            }
            _ => {}
        }
    }

    pub(crate) fn toggle_provider_editor_protocol(
        &mut self,
        protocol: Protocol,
        cx: &mut Context<Self>,
    ) {
        if self.live_providers.is_busy() {
            return;
        }
        match self.live_providers.editor.as_mut() {
            Some(ProviderEditor::Create {
                protocols,
                validation_error,
                ..
            })
            | Some(ProviderEditor::Edit {
                protocols,
                validation_error,
                ..
            })
            | Some(ProviderEditor::Model {
                protocols,
                validation_error,
                ..
            }) => {
                protocols.toggle(protocol);
                *validation_error = None;
                if self
                    .live_providers
                    .confirm
                    .as_ref()
                    .is_some_and(Mutation::is_editor_mutation)
                {
                    self.live_providers.confirm = None;
                }
                cx.notify();
            }
            _ => {}
        }
    }

    pub(crate) fn toggle_edit_provider_endpoints(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_providers.is_busy() {
            return;
        }
        let mut turned_off = false;
        if let Some(ProviderEditor::Edit {
            edit_endpoints,
            validation_error,
            ..
        }) = self.live_providers.editor.as_mut()
        {
            *edit_endpoints = !*edit_endpoints;
            *validation_error = None;
            turned_off = !*edit_endpoints;
        }
        if turned_off {
            self.clear_provider_secret_input(window, cx);
        }
        if self
            .live_providers
            .confirm
            .as_ref()
            .is_some_and(Mutation::is_editor_mutation)
        {
            self.live_providers.confirm = None;
        }
        cx.notify();
    }

    pub(crate) fn set_edit_provider_key_policy(
        &mut self,
        policy: EndpointKeyPolicy,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_providers.is_busy() {
            return;
        }
        if let Some(ProviderEditor::Edit {
            key_policy,
            validation_error,
            ..
        }) = self.live_providers.editor.as_mut()
        {
            *key_policy = policy;
            *validation_error = None;
        }
        if policy != EndpointKeyPolicy::Replace {
            self.clear_provider_secret_input(window, cx);
        }
        if self
            .live_providers
            .confirm
            .as_ref()
            .is_some_and(Mutation::is_editor_mutation)
        {
            self.live_providers.confirm = None;
        }
        cx.notify();
    }

    pub(crate) fn toggle_model_editor_reasoning(&mut self, cx: &mut Context<Self>) {
        if self.live_providers.is_busy() {
            return;
        }
        if let Some(ProviderEditor::Model {
            reasoning,
            validation_error,
            ..
        }) = self.live_providers.editor.as_mut()
        {
            *reasoning = !*reasoning;
            *validation_error = None;
            if self
                .live_providers
                .confirm
                .as_ref()
                .is_some_and(Mutation::is_editor_mutation)
            {
                self.live_providers.confirm = None;
            }
            cx.notify();
        }
    }

    pub(crate) fn toggle_model_editor_enabled(&mut self, cx: &mut Context<Self>) {
        if self.live_providers.is_busy() {
            return;
        }
        if let Some(ProviderEditor::Model {
            enabled,
            validation_error,
            ..
        }) = self.live_providers.editor.as_mut()
        {
            *enabled = !*enabled;
            *validation_error = None;
            if self
                .live_providers
                .confirm
                .as_ref()
                .is_some_and(Mutation::is_editor_mutation)
            {
                self.live_providers.confirm = None;
            }
            cx.notify();
        }
    }

    fn read_provider_input(&self, slot: &Option<Entity<InputState>>, cx: &Context<Self>) -> String {
        slot.as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default()
    }

    pub(crate) fn stage_active_provider_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_providers.is_busy() {
            return;
        }
        let Some(editor) = self.live_providers.editor.clone() else {
            return;
        };

        let result: Result<Mutation, DraftError> = match editor {
            ProviderEditor::Create {
                auth_kind,
                protocols,
                ..
            } => (|| {
                if let Some(preset) = &self.live_providers.preset {
                    let inputs = &self.live_providers.inputs;
                    let create = preset.draft(
                        &self.read_provider_input(&inputs.name, cx),
                        &self.read_provider_input(&inputs.initial_models, cx),
                        &self.read_provider_input(&inputs.secret_key, cx),
                        auth_kind,
                        self.live.is_some(),
                    )?;
                    return Ok(Mutation::CreateProvider(Box::new(create)));
                }
                let name = validate_provider_name(
                    &self.read_provider_input(&self.live_providers.inputs.name, cx),
                )?;
                let u_anth =
                    self.read_provider_input(&self.live_providers.inputs.url_anthropic, cx);
                let u_chat = self.read_provider_input(&self.live_providers.inputs.url_chat, cx);
                let u_resp =
                    self.read_provider_input(&self.live_providers.inputs.url_responses, cx);
                let u_gem = self.read_provider_input(&self.live_providers.inputs.url_gemini, cx);
                let validated = validate_endpoints_draft(
                    protocols,
                    [
                        (Protocol::Anthropic, u_anth.as_str()),
                        (Protocol::Chat, u_chat.as_str()),
                        (Protocol::Responses, u_resp.as_str()),
                        (Protocol::Gemini, u_gem.as_str()),
                    ],
                )?;
                let models = parse_initial_models(
                    &self.read_provider_input(&self.live_providers.inputs.initial_models, cx),
                )?;
                let has_api_key = validate_api_key(
                    &self.read_provider_input(&self.live_providers.inputs.secret_key, cx),
                    false,
                )?
                .is_some();
                Ok(Mutation::CreateProvider(Box::new(CreateProviderMutation {
                    preset: None,
                    name,
                    endpoints: validated.endpoints,
                    destinations: validated.destinations,
                    is_local: validated.is_local,
                    auth_kind,
                    models,
                    has_api_key,
                })))
            })(),
            ProviderEditor::Edit {
                provider_id,
                auth_kind,
                edit_endpoints,
                protocols,
                key_policy,
                ..
            } => (|| {
                let provider = self
                    .live_providers
                    .snapshot
                    .as_ref()
                    .and_then(|s| s.providers.iter().find(|p| p.id == provider_id))
                    .cloned()
                    .ok_or(DraftError::NoChanges)?;
                let next_name = validate_provider_name(
                    &self.read_provider_input(&self.live_providers.inputs.name, cx),
                )?;
                let name = (next_name != provider.name).then_some(next_name);
                let auth = (auth_kind != provider.auth_kind).then_some(auth_kind);

                let (
                    endpoints,
                    destinations,
                    is_local,
                    endpoint_key_policy,
                    clear_address_bound_config,
                ) = if edit_endpoints {
                    let u_anth =
                        self.read_provider_input(&self.live_providers.inputs.url_anthropic, cx);
                    let u_chat = self.read_provider_input(&self.live_providers.inputs.url_chat, cx);
                    let u_resp =
                        self.read_provider_input(&self.live_providers.inputs.url_responses, cx);
                    let u_gem =
                        self.read_provider_input(&self.live_providers.inputs.url_gemini, cx);
                    let validated = validate_endpoints_draft(
                        protocols,
                        [
                            (Protocol::Anthropic, u_anth.as_str()),
                            (Protocol::Chat, u_chat.as_str()),
                            (Protocol::Responses, u_resp.as_str()),
                            (Protocol::Gemini, u_gem.as_str()),
                        ],
                    )?;
                    let (policy, clear_extras) = if provider.key_configured {
                        match key_policy {
                            EndpointKeyPolicy::Keep => (None, false),
                            EndpointKeyPolicy::Clear => (
                                Some(EndpointKeyPolicy::Clear),
                                provider.has_custom_headers || provider.has_balance_spec,
                            ),
                            EndpointKeyPolicy::Replace => {
                                validate_api_key(
                                    &self.read_provider_input(
                                        &self.live_providers.inputs.secret_key,
                                        cx,
                                    ),
                                    true,
                                )?;
                                (
                                    Some(EndpointKeyPolicy::Replace),
                                    provider.has_custom_headers || provider.has_balance_spec,
                                )
                            }
                        }
                    } else {
                        let entered = validate_api_key(
                            &self.read_provider_input(&self.live_providers.inputs.secret_key, cx),
                            false,
                        )?;
                        (entered.map(|_| EndpointKeyPolicy::Replace), false)
                    };
                    (
                        Some(validated.endpoints),
                        validated.destinations,
                        Some(validated.is_local),
                        policy,
                        clear_extras,
                    )
                } else {
                    (None, Vec::new(), None, None, false)
                };

                if name.is_none() && auth.is_none() && endpoints.is_none() {
                    return Err(DraftError::NoChanges);
                }

                Ok(Mutation::UpdateProvider(Box::new(UpdateProviderMutation {
                    provider_id,
                    name,
                    endpoints,
                    destinations,
                    is_local,
                    auth_kind: auth,
                    endpoint_key_policy,
                    clear_address_bound_config,
                    had_stored_key: provider.key_configured,
                    had_custom_headers: provider.has_custom_headers,
                    had_balance_spec: provider.has_balance_spec,
                })))
            })(),
            ProviderEditor::UpdateKey { provider_id, .. } => (|| {
                validate_api_key(
                    &self.read_provider_input(&self.live_providers.inputs.secret_key, cx),
                    true,
                )?;
                Ok(Mutation::SetKey { provider_id })
            })(),
            ProviderEditor::Model {
                provider_id,
                editing_model_id,
                reasoning,
                enabled,
                protocols,
                ..
            } => (|| {
                let provider = self
                    .live_providers
                    .snapshot
                    .as_ref()
                    .and_then(|s| s.providers.iter().find(|p| p.id == provider_id))
                    .cloned()
                    .ok_or(DraftError::NoChanges)?;
                let raw_id = editing_model_id.clone().unwrap_or_else(|| {
                    self.read_provider_input(&self.live_providers.inputs.model_id, cx)
                });
                let raw_name = self.read_provider_input(&self.live_providers.inputs.model_name, cx);
                let raw_ctx =
                    self.read_provider_input(&self.live_providers.inputs.model_context, cx);
                let model = validate_model_draft(ModelDraftInput {
                    raw_id: &raw_id,
                    raw_name: &raw_name,
                    raw_context: &raw_ctx,
                    reasoning,
                    enabled,
                    selected_protocols: protocols.selected(),
                    provider_protocols: &provider.protocols,
                })?;
                Ok(Mutation::UpsertModel(Box::new(UpsertModelMutation {
                    provider_id,
                    is_edit: editing_model_id.is_some(),
                    model,
                })))
            })(),
            ProviderEditor::ImportDiscovered {
                opaque_id,
                bind_agent,
                ..
            } => (|| {
                let entry = self
                    .live_providers
                    .snapshot
                    .as_ref()
                    .and_then(|s| s.discovered.iter().find(|d| d.opaque_id == opaque_id))
                    .cloned()
                    .ok_or(DraftError::NoChanges)?;
                let custom_name = if entry.matched_provider_id.is_some() {
                    None
                } else {
                    Some(validate_provider_name(
                        &self.read_provider_input(&self.live_providers.inputs.name, cx),
                    )?)
                };
                Ok(Mutation::ImportDiscovered {
                    opaque_id,
                    name: custom_name,
                    bind_agent,
                    agent_scoped: entry.agent_scoped,
                })
            })(),
        };

        match result {
            Ok(mutation) => self.execute_provider_mutation(mutation, window, cx),
            Err(err) => {
                if let Some(ed) = self.live_providers.editor.as_mut() {
                    ed.set_validation_error(err);
                }
                self.live_providers.confirm = None;
                cx.notify();
            }
        }
    }

    pub(crate) fn stage_provider_mutation(&mut self, mutation: Mutation, cx: &mut Context<Self>) {
        if self.live_providers.is_busy() || !mutation.requires_confirmation() {
            return;
        }
        if self
            .live_providers
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| mutation.still_valid_for(snapshot))
        {
            if mutation.agent_id().is_none() {
                self.settings.scroll_epoch += 1;
            }
            self.live_providers.confirm = Some(mutation);
            self.live_providers.last_error = None;
            cx.notify();
        }
    }

    pub(crate) fn cancel_provider_mutation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(staged) = self.live_providers.confirm.take() {
            if staged.needs_secret_input() {
                self.clear_provider_secret_input(window, cx);
            }
            cx.notify();
        }
    }

    pub(crate) fn confirm_provider_mutation(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mutation) = self.live_providers.confirm.take() else {
            return;
        };
        self.execute_provider_mutation(mutation, window, cx);
    }

    pub(crate) fn execute_provider_mutation(
        &mut self,
        mutation: Mutation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_providers.is_busy() {
            return;
        }
        self.live_providers.confirm = None;
        let valid = self
            .live_providers
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| mutation.still_valid_for(snapshot));
        if !valid {
            if mutation.needs_secret_input() {
                self.clear_provider_secret_input(window, cx);
            }
            self.live_providers.last_error = Some("not_found".to_owned());
            cx.notify();
            return;
        }
        if self.live.is_none() {
            self.clear_provider_secret_input(window, cx);
            if let Err(code) = self.live_providers.apply_preview(mutation) {
                self.live_providers.record_error(code.to_owned());
            }
            cx.notify();
            return;
        }
        let payload = if mutation.needs_secret_input() {
            // Read the masked key strictly once at submit time and clear it
            // from the UI widget immediately so secrets never linger in UI state.
            let raw_secret = self.read_provider_input(&self.live_providers.inputs.secret_key, cx);
            self.clear_provider_secret_input(window, cx);
            let built = mutation.payload_with_secret(Some(&raw_secret));
            drop(raw_secret);
            match built {
                Some(v) => v,
                None => {
                    if let Some(ed) = self.live_providers.editor.as_mut() {
                        ed.set_validation_error(DraftError::ApiKeyRequired);
                    }
                    self.live_providers.last_error = Some("invalid_request".to_owned());
                    cx.notify();
                    return;
                }
            }
        } else {
            mutation.payload()
        };
        self.live_providers.partial_write = None;
        let needs_bridge = match &mutation {
            Mutation::Bind {
                agent_id,
                provider_id,
            } => self.live_providers.snapshot.as_ref().is_some_and(|snap| {
                snap.agents
                    .iter()
                    .find(|a| a.agent_id == *agent_id)
                    .and_then(|a| {
                        a.compatible_providers
                            .iter()
                            .find(|opt| opt.provider_id == *provider_id)
                    })
                    .is_some_and(|opt| matches!(opt.route, ProviderRoute::Convert { .. }))
            }),
            Mutation::SetConvert { convert: true, .. } => true,
            Mutation::UpdateBinding(u) => u.convert == Some(true),
            _ => false,
        };
        let kind = match mutation {
            Mutation::GetProvider { .. }
            | Mutation::RefreshBalance { .. }
            | Mutation::RefreshBalances { .. } => PendingKind::Load,
            _ => PendingKind::Mutation,
        };
        self.request_providers(payload, kind, cx);
        if needs_bridge {
            self.ensure_provider_bridge(cx);
        }
    }

    pub(crate) fn dismiss_providers_error(&mut self, cx: &mut Context<Self>) {
        let cleared_err = self.live_providers.last_error.take().is_some();
        let cleared_partial = self.live_providers.partial_write.take().is_some();
        if cleared_err || cleared_partial {
            cx.notify();
        }
    }

    pub(crate) fn select_live_provider(&mut self, provider_id: String, cx: &mut Context<Self>) {
        self.settings.scroll_epoch += 1;
        self.live_providers.model_filter = ModelFilter::default();
        self.live_providers.browsing = false;
        if self.live_providers.selected_provider_id.as_deref() == Some(provider_id.as_str()) {
            self.live_providers.selected_provider_id = None;
        } else {
            self.live_providers.selected_provider_id = Some(provider_id);
        }
        cx.notify();
    }

    pub(crate) fn toggle_agent_binding_expanded(
        &mut self,
        agent_id: String,
        provider_id: String,
        cx: &mut Context<Self>,
    ) {
        let key = (agent_id, provider_id);
        if self.live_providers.expanded_agent_binding.as_ref() == Some(&key) {
            self.live_providers.expanded_agent_binding = None;
        } else {
            self.live_providers.expanded_agent_binding = Some(key);
        }
        self.settings.open_menu = None;
        cx.notify();
    }

    pub(crate) fn set_live_provider_model_filter(
        &mut self,
        filter: ModelFilter,
        cx: &mut Context<Self>,
    ) {
        if self.live_providers.model_filter != filter {
            self.live_providers.model_filter = filter;
            cx.notify();
        }
    }

    pub(crate) fn toggle_live_sync_add_model(&mut self, model_id: String, cx: &mut Context<Self>) {
        if self.live_providers.is_busy() {
            return;
        }
        let Some(preview) = self
            .live_providers
            .snapshot
            .as_ref()
            .and_then(|s| s.sync_preview.as_ref())
        else {
            return;
        };
        if !preview.added.iter().any(|m| m.id == model_id) {
            return;
        }
        if let Some(sel) = self.live_providers.sync_selection.as_mut()
            && sel.sync_token == preview.sync_token
        {
            if let Some(pos) = sel.add_ids.iter().position(|id| id == &model_id) {
                sel.add_ids.remove(pos);
            } else {
                sel.add_ids.push(model_id);
            }
            cx.notify();
        }
    }

    pub(crate) fn toggle_live_sync_remove_model(
        &mut self,
        model_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live_providers.is_busy() {
            return;
        }
        let Some(preview) = self
            .live_providers
            .snapshot
            .as_ref()
            .and_then(|s| s.sync_preview.as_ref())
        else {
            return;
        };
        let removable = preview
            .missing
            .iter()
            .any(|m| m.id == model_id && m.protected_by.is_empty());
        if !removable {
            return;
        }
        if let Some(sel) = self.live_providers.sync_selection.as_mut()
            && sel.sync_token == preview.sync_token
        {
            if let Some(pos) = sel.remove_ids.iter().position(|id| id == &model_id) {
                sel.remove_ids.remove(pos);
            } else {
                sel.remove_ids.push(model_id);
            }
            cx.notify();
        }
    }

    pub(crate) fn dismiss_live_sync_preview(&mut self, cx: &mut Context<Self>) {
        if let Some(token) = self
            .live_providers
            .snapshot
            .as_ref()
            .and_then(|s| s.sync_preview.as_ref())
            .map(|p| p.sync_token.clone())
        {
            self.live_providers.dismissed_sync_token = Some(token);
            if matches!(
                self.live_providers.confirm,
                Some(Mutation::ApplyModelSync(_))
            ) {
                self.live_providers.confirm = None;
            }
            cx.notify();
        }
    }

    fn request_providers(&mut self, data: Value, kind: PendingKind, cx: &mut Context<Self>) {
        if self.live_providers.is_busy() {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service("providers", id, data, cx) {
            self.live_providers.pending = Some(Pending {
                id,
                project: self.sessions[id].project.clone(),
                token,
                kind,
            });
            self.live_providers.failed = false;
            self.live_providers.last_error = None;
        } else {
            self.live_providers
                .record_error("request_failed".to_owned());
        }
        cx.notify();
    }

    pub(crate) fn receive_providers(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project = self
            .sessions
            .get(id)
            .filter(|_| id == self.active)
            .map(|s| s.project.as_str());
        let before = self.live_providers.snapshot.clone();
        if self.live_providers.receive(id, token, project, result) {
            if let (Some(before), Some(after)) =
                (before.as_ref(), self.live_providers.snapshot.as_ref())
            {
                // The host refreshes draft and preview choices on provider events.
                // Clearing them here would discard the user's current selection.
                if self.live_settings.agents_overview.is_some()
                    && after
                        .agents
                        .iter()
                        .any(|a| before.sources_changed(after, &a.agent_id))
                {
                    self.refresh_live_agents_overview(cx);
                }
                self.check_initial_agent(cx);
            }
            if self.live_providers.editor.is_none() {
                self.clear_provider_secret_input(window, cx);
            }
            self.load_live_providers(cx);
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_snapshot_json(revision: u64) -> Value {
        json!({
            "revision": revision,
            "providers": [
                {
                    "id": "anthropic-relay",
                    "name": "Anthropic Relay",
                    "kind": "preset",
                    "isLocal": false,
                    "hostLabel": "api.relay.example:8443",
                    "protocols": ["anthropic"],
                    "authKind": "x-api-key",
                    "keyConfigured": true,
                    "status": "connected",
                    "errorKind": null,
                    "latencyMs": 120,
                    "protocolStatuses": [
                        { "protocol": "anthropic", "status": "ok", "latencyMs": 120 }
                    ],
                    "balance": { "total": 42.5, "currency": "USD", "scope": "account" },
                    "enabledModelCount": 1,
                    "totalModelCount": 1,
                    "models": [
                        {
                            "id": "claude-sonnet-4-5",
                            "name": "Claude Sonnet 4.5",
                            "enabled": true,
                            "recommended": true,
                            "reasoning": true,
                            "contextWindow": 200000,
                            "source": "preset",
                            "protocols": ["anthropic"]
                        }
                    ]
                },
                {
                    "id": "local-ollama",
                    "name": "Local Ollama",
                    "kind": "local",
                    "isLocal": true,
                    "hostLabel": "127.0.0.1:11434",
                    "protocols": ["chat"],
                    "authKind": "none",
                    "keyConfigured": false,
                    "status": "unreachable",
                    "errorKind": "not_running",
                    "latencyMs": null,
                    "protocolStatuses": [],
                    "balance": null,
                    "enabledModelCount": 1,
                    "totalModelCount": 1,
                    "models": [
                        {
                            "id": "qwen2.5-coder:32b",
                            "enabled": true,
                            "contextWindow": 32768,
                            "source": "synced"
                        }
                    ]
                }
            ],
            "agents": [
                {
                    "agentId": "claude-code",
                    "name": "Claude Code",
                    "harnessId": "claude-code",
                    "supportedProtocols": ["anthropic"],
                    "officialDisabled": false,
                    "defaultSelection": {
                        "kind": "provider",
                        "providerId": "anthropic-relay",
                        "model": "claude-sonnet-4-5"
                    },
                    "bindings": [
                        {
                            "providerId": "anthropic-relay",
                            "mainModel": "claude-sonnet-4-5",
                            "convert": true,
                            "terminalEnabled": false,
                            "route": { "kind": "direct", "protocol": "anthropic" }
                        }
                    ],
                    "compatibleProviders": [
                        {
                            "providerId": "anthropic-relay",
                            "route": { "kind": "direct", "protocol": "anthropic" }
                        },
                        {
                            "providerId": "local-ollama",
                            "route": {
                                "kind": "convert",
                                "agentProtocol": "anthropic",
                                "upstreamProtocol": "chat"
                            }
                        }
                    ]
                }
            ]
        })
    }

    #[test]
    fn provider_status_refresh_preserves_drafts_but_source_changes_invalidate_them() {
        let previous: Snapshot = serde_json::from_value(sample_snapshot_json(1)).unwrap();
        let mut next = previous.clone();
        next.providers[0].latency_ms = Some(234);
        next.providers[0].balance = None;
        next.providers[1].models.clear();
        assert!(!previous.sources_changed(&next, "claude-code"));
        next.providers[0].models[0].enabled = false;
        assert!(previous.sources_changed(&next, "claude-code"));
        next = previous.clone();
        next.agents[0].official_disabled = true;
        assert!(previous.sources_changed(&next, "claude-code"));
        next = previous.clone();
        next.agents[0].bindings.clear();
        assert!(previous.sources_changed(&next, "claude-code"));
    }

    #[test]
    fn receive_validates_token_row_project_and_revision_order() {
        let mut state = State::default();
        assert!(state.needs_load());

        state.pending = Some(Pending {
            id: 1,
            project: "/proj/a".to_owned(),
            token: 7,
            kind: PendingKind::Load,
        });

        // Wrong token and wrong row are ignored without clearing pending.
        assert!(!state.receive(1, 99, Some("/proj/a"), Ok(sample_snapshot_json(1))));
        assert!(!state.receive(0, 7, Some("/proj/a"), Ok(sample_snapshot_json(1))));
        assert!(state.is_busy());

        // Matching reply commits snapshot and clears pending.
        assert!(state.receive(1, 7, Some("/proj/a"), Ok(sample_snapshot_json(2))));
        assert!(!state.is_busy());
        assert_eq!(state.snapshot.as_ref().unwrap().revision, 2);

        // Older or equal push revision does not roll back newer snapshot.
        assert!(!state.receive(0, 0, Some("/proj/a"), Ok(sample_snapshot_json(2))));
        assert!(state.receive(0, 0, Some("/proj/a"), Ok(sample_snapshot_json(3))));
        assert_eq!(state.snapshot.as_ref().unwrap().revision, 3);

        // Row/project switch discards stale in-flight mutation reply and clears confirmation.
        state.confirm = Some(Mutation::Bind {
            agent_id: "claude-code".to_owned(),
            provider_id: "local-ollama".to_owned(),
        });
        state.pending = Some(Pending {
            id: 1,
            project: "/proj/a".to_owned(),
            token: 8,
            kind: PendingKind::Mutation,
        });
        assert!(state.receive(1, 8, None, Ok(sample_snapshot_json(4))));
        assert!(state.snapshot.is_none());
        assert!(state.confirm.is_none());
        assert!(state.needs_load());
    }

    #[test]
    fn receive_errors_never_pretend_empty_success() {
        let mut state = State {
            pending: Some(Pending {
                id: 0,
                project: "/proj/a".to_owned(),
                token: 3,
                kind: PendingKind::Load,
            }),
            ..State::default()
        };
        assert!(state.receive(0, 3, Some("/proj/a"), Err("request_failed".to_owned())));
        assert!(state.failed);
        assert!(state.snapshot.is_none());
        assert_eq!(state.last_error.as_deref(), Some("request_failed"));
        assert!(!state.needs_load());

        // With an existing snapshot, a failed mutation keeps the snapshot and surfaces the error.
        state.pending = Some(Pending {
            id: 0,
            project: "/proj/a".to_owned(),
            token: 4,
            kind: PendingKind::Load,
        });
        assert!(state.receive(0, 4, Some("/proj/a"), Ok(sample_snapshot_json(1))));
        assert!(!state.failed);

        state.pending = Some(Pending {
            id: 0,
            project: "/proj/a".to_owned(),
            token: 5,
            kind: PendingKind::Mutation,
        });
        assert!(state.receive(
            0,
            5,
            Some("/proj/a"),
            Err("operation_restricted".to_owned())
        ));
        assert!(!state.failed);
        assert!(state.snapshot.is_some());
        assert_eq!(state.last_error.as_deref(), Some("operation_restricted"));
    }

    #[test]
    fn mutation_payloads_match_upstream_confirmation_policy_and_stay_credential_free() {
        let direct_mutations = [
            Mutation::GetProvider {
                provider_id: "anthropic-relay".to_owned(),
            },
            Mutation::RefreshBalance {
                provider_id: "anthropic-relay".to_owned(),
            },
            Mutation::RefreshBalances { provider_ids: None },
            Mutation::ToggleProviderDisabled {
                provider_id: "anthropic-relay".to_owned(),
                disabled: true,
            },
            Mutation::Bind {
                agent_id: "claude-code".to_owned(),
                provider_id: "local-ollama".to_owned(),
            },
            Mutation::Unbind {
                agent_id: "claude-code".to_owned(),
                provider_id: "anthropic-relay".to_owned(),
            },
            Mutation::SetOfficialDisabled {
                agent_id: "codex".to_owned(),
                disabled: true,
            },
            Mutation::SetDefaultOfficial {
                agent_id: "claude-code".to_owned(),
            },
            Mutation::SetDefaultProvider {
                agent_id: "claude-code".to_owned(),
                provider_id: "anthropic-relay".to_owned(),
                model: Some("claude-sonnet-4-5".to_owned()),
            },
            Mutation::SetConvert {
                agent_id: "claude-code".to_owned(),
                provider_id: "local-ollama".to_owned(),
                convert: false,
            },
            Mutation::ProbeProvider {
                provider_id: "local-ollama".to_owned(),
            },
            Mutation::SyncModels {
                provider_id: "anthropic-relay".to_owned(),
            },
            Mutation::ApplyModelSync(Box::new(ApplySyncMutation {
                provider_id: "anthropic-relay".to_owned(),
                sync_token: "sync_00000000-0000-0000-0000-000000000001".to_owned(),
                add_ids: vec!["claude-opus-4-1".to_owned()],
                remove_ids: vec!["claude-legacy".to_owned()],
            })),
        ];

        for mutation in &direct_mutations {
            assert!(!mutation.requires_confirmation());
            let payload = mutation.payload();
            assert!(payload.get("confirmed").is_none());
            let serialized = payload.to_string();
            assert!(!serialized.contains("apiKey"));
            assert!(!serialized.contains("terminal"));
            assert!(!serialized.contains("headers"));
            assert!(!serialized.contains("sourceFile"));
            assert!(!serialized.contains("baseUrl"));
        }

        let mut hosts = BTreeMap::new();
        hosts.insert(Protocol::Anthropic, "api.relay.example:8443".to_owned());
        let confirmed_payloads = [
            Mutation::RemoveProvider {
                provider_id: "local-ollama".to_owned(),
            }
            .payload(),
            Mutation::ImportDiscovered {
                opaque_id: "disc_00000000-0000-0000-0000-000000000001".to_owned(),
                name: Some("Zhipu GLM".to_owned()),
                bind_agent: true,
                agent_scoped: false,
            }
            .payload(),
            Mutation::ImportDiscovered {
                opaque_id: "disc_00000000-0000-0000-0000-000000000002".to_owned(),
                name: Some("Codex Relay".to_owned()),
                bind_agent: true,
                agent_scoped: true,
            }
            .payload(),
            Mutation::ConfirmKey {
                provider_id: "anthropic-relay".to_owned(),
                expected_hosts: hosts,
            }
            .payload(),
        ];
        assert!(
            Mutation::RemoveProvider {
                provider_id: "local-ollama".to_owned(),
            }
            .requires_confirmation()
        );
        for payload in confirmed_payloads {
            assert_eq!(payload["confirmed"], json!(true));
            let serialized = payload.to_string();
            assert!(!serialized.contains("apiKey"));
            assert!(!serialized.contains("sourceFile"));
            assert!(!serialized.contains("baseUrl"));
        }
    }

    #[test]
    fn sync_preview_selection_protects_bound_models_and_rejects_cross_target_apply() {
        let mut raw = sample_snapshot_json(1);
        raw["syncPreview"] = json!({
            "syncToken": "sync_00000000-0000-0000-0000-000000000001",
            "providerId": "anthropic-relay",
            "upstreamCount": 3,
            "added": [
                {
                    "id": "claude-opus-4-1",
                    "name": "Claude Opus 4.1",
                    "contextWindow": 200000,
                    "reasoning": true,
                    "protocols": ["anthropic"]
                },
                {
                    "id": "gemini-only",
                    "contextWindow": 1000000,
                    "protocols": ["gemini"]
                }
            ],
            "missing": [
                { "id": "claude-sonnet-4-5", "protectedBy": ["Claude Code"] },
                { "id": "claude-legacy", "protectedBy": [] }
            ],
            "unchangedCount": 1,
            "unchangedSample": ["claude-haiku-3-5"]
        });

        let mut state = State {
            pending: Some(Pending {
                id: 0,
                project: "/proj/a".to_owned(),
                token: 2,
                kind: PendingKind::Mutation,
            }),
            ..State::default()
        };
        assert!(state.receive(0, 2, Some("/proj/a"), Ok(raw)));
        let snapshot = state.snapshot.as_ref().unwrap();
        let sel = state.sync_selection.as_ref().unwrap();
        // Default selection excludes incompatible protocol models and protected missing models.
        assert_eq!(sel.add_ids, vec!["claude-opus-4-1".to_owned()]);
        assert_eq!(sel.remove_ids, vec!["claude-legacy".to_owned()]);

        let protected_remove = Mutation::ApplyModelSync(Box::new(ApplySyncMutation {
            provider_id: "anthropic-relay".to_owned(),
            sync_token: "sync_00000000-0000-0000-0000-000000000001".to_owned(),
            add_ids: vec![],
            remove_ids: vec!["claude-sonnet-4-5".to_owned()],
        }));
        assert!(!protected_remove.still_valid_for(snapshot));

        let cross_target = Mutation::ApplyModelSync(Box::new(ApplySyncMutation {
            provider_id: "local-ollama".to_owned(),
            sync_token: "sync_00000000-0000-0000-0000-000000000001".to_owned(),
            add_ids: vec!["claude-opus-4-1".to_owned()],
            remove_ids: vec![],
        }));
        assert!(!cross_target.still_valid_for(snapshot));

        let valid_apply = Mutation::ApplyModelSync(Box::new(ApplySyncMutation {
            provider_id: "anthropic-relay".to_owned(),
            sync_token: "sync_00000000-0000-0000-0000-000000000001".to_owned(),
            add_ids: vec!["claude-opus-4-1".to_owned()],
            remove_ids: vec!["claude-legacy".to_owned()],
        }));
        assert!(valid_apply.still_valid_for(snapshot));

        // Newer snapshot without syncPreview clears staged apply confirmation and selection.
        state.confirm = Some(valid_apply);
        assert!(state.receive(0, 0, Some("/proj/a"), Ok(sample_snapshot_json(2))));
        assert!(state.confirm.is_none());
        assert!(state.sync_selection.is_none());
    }

    #[test]
    fn discovered_import_and_probe_confirmations_track_live_snapshot_validity() {
        let mut raw = sample_snapshot_json(1);
        raw["discoveredChecked"] = json!(true);
        raw["discovered"] = json!([
            {
                "opaqueId": "disc_00000000-0000-0000-0000-000000000001",
                "agentId": "claude-code",
                "agentName": "Claude Code",
                "sourceFileName": "settings.json",
                "protocol": "anthropic",
                "hostLabel": "glm.example.test",
                "isLocal": false,
                "keyFound": true,
                "authKind": "x-api-key",
                "displayName": "Zhipu GLM",
                "model": "glm-4.7"
            }
        ]);

        let mut state = State {
            pending: Some(Pending {
                id: 0,
                project: "/proj/a".to_owned(),
                token: 1,
                kind: PendingKind::Discover,
            }),
            ..State::default()
        };
        assert!(state.receive(0, 1, Some("/proj/a"), Ok(raw)));
        let snapshot = state.snapshot.as_ref().unwrap();
        assert!(snapshot.discovered_checked);
        assert_eq!(snapshot.discovered.len(), 1);

        let import_mut = Mutation::ImportDiscovered {
            opaque_id: "disc_00000000-0000-0000-0000-000000000001".to_owned(),
            name: Some("Zhipu GLM".to_owned()),
            bind_agent: true,
            agent_scoped: false,
        };
        assert_eq!(import_mut.payload()["action"], json!("importDiscovered"));
        let agent_import_mut = Mutation::ImportDiscovered {
            opaque_id: "disc_00000000-0000-0000-0000-000000000001".to_owned(),
            name: Some("Zhipu GLM".to_owned()),
            bind_agent: true,
            agent_scoped: true,
        };
        assert_eq!(
            agent_import_mut.payload()["action"],
            json!("importAgentDiscovered")
        );
        let probe_mut = Mutation::ProbeProvider {
            provider_id: "local-ollama".to_owned(),
        };
        assert!(import_mut.still_valid_for(snapshot));
        assert!(probe_mut.still_valid_for(snapshot));
        assert!(
            Mutation::RefreshBalance {
                provider_id: "anthropic-relay".to_owned(),
            }
            .still_valid_for(snapshot)
        );
        assert!(
            !Mutation::RefreshBalance {
                provider_id: "local-ollama".to_owned(),
            }
            .still_valid_for(snapshot)
        );

        // When a newer snapshot drops the discovered entry, the staged import clears.
        state.confirm = Some(import_mut);
        assert!(state.receive(0, 0, Some("/proj/a"), Ok(sample_snapshot_json(2))));
        assert!(state.confirm.is_none());

        // ConfirmKey requires unconfirmed key state and exact host match.
        let mut unconfirmed_raw = sample_snapshot_json(3);
        unconfirmed_raw["providers"][0]["protocolHosts"] =
            json!({ "anthropic": "api.relay.example:8443" });
        unconfirmed_raw["providers"][0]["keyUnconfirmed"] = json!(true);
        let unconfirmed_snap: Snapshot = serde_json::from_value(unconfirmed_raw).unwrap();
        let mut right_hosts = BTreeMap::new();
        right_hosts.insert(Protocol::Anthropic, "api.relay.example:8443".to_owned());
        let mut wrong_hosts = BTreeMap::new();
        wrong_hosts.insert(Protocol::Anthropic, "evil.example.test".to_owned());
        assert!(
            Mutation::ConfirmKey {
                provider_id: "anthropic-relay".to_owned(),
                expected_hosts: right_hosts,
            }
            .still_valid_for(&unconfirmed_snap)
        );
        assert!(
            !Mutation::ConfirmKey {
                provider_id: "anthropic-relay".to_owned(),
                expected_hosts: wrong_hosts,
            }
            .still_valid_for(&unconfirmed_snap)
        );
    }

    #[test]
    fn manual_mutations_require_confirmation_and_enforce_one_way_secret_and_readonly_guards() {
        let mut raw = sample_snapshot_json(1);
        raw["providers"][0]["hasCustomHeaders"] = json!(true);
        raw["providers"][0]["hasBalanceSpec"] = json!(true);
        assert!(serde_json::from_value::<ProviderKind>(json!("plugin")).is_err());

        raw["providers"].as_array_mut().unwrap().push(json!({
            "id": "managed-ro",
            "name": "Managed Provider",
            "kind": "preset",
            "readOnly": true,
            "isLocal": false,
            "hostLabel": "managed.example",
            "protocols": ["chat"],
            "authKind": "bearer",
            "keyConfigured": true,
            "status": "connected",
            "enabledModelCount": 1,
            "totalModelCount": 1,
            "models": [
                {
                    "id": "managed-m1",
                    "enabled": true,
                    "source": "preset"
                }
            ]
        }));
        let snapshot: Snapshot = serde_json::from_value(raw).unwrap();

        // Staged Mutation never stores API key; payload() omits apiKey while payload_with_secret() injects once.
        let create = Mutation::CreateProvider(Box::new(CreateProviderMutation {
            preset: None,
            name: "Manual".to_owned(),
            endpoints: vec![(Protocol::Chat, "https://api.example.test/v1".to_owned())],
            destinations: vec!["api.example.test".to_owned()],
            is_local: false,
            auth_kind: AuthKind::Bearer,
            models: vec![],
            has_api_key: true,
        }));
        assert!(create.needs_secret_input());
        assert!(!create.payload().to_string().contains("apiKey"));
        assert!(create.payload_with_secret(None).is_none());
        let sent = create
            .payload_with_secret(Some("sk-ephemeral-1234"))
            .unwrap();
        assert!(sent.get("confirmed").is_none());
        assert_eq!(sent["apiKey"], json!("sk-ephemeral-1234"));

        // Upstream alignment: endpoint update without forced key clear is allowed (host holds
        // key with `key.unconfirmed` until confirmed via `confirmKey` or replaced).
        let keep_key_update = Mutation::UpdateProvider(Box::new(UpdateProviderMutation {
            provider_id: "anthropic-relay".to_owned(),
            name: None,
            endpoints: Some(vec![(
                Protocol::Anthropic,
                "https://new.example.test/anthropic".to_owned(),
            )]),
            destinations: vec!["new.example.test".to_owned()],
            is_local: Some(false),
            auth_kind: None,
            endpoint_key_policy: None,
            clear_address_bound_config: false,
            had_stored_key: true,
            had_custom_headers: true,
            had_balance_spec: true,
        }));
        assert!(keep_key_update.still_valid_for(&snapshot));
        assert!(keep_key_update.payload().get("endpointKeyPolicy").is_none());

        let clear_key_update = Mutation::UpdateProvider(Box::new(UpdateProviderMutation {
            provider_id: "anthropic-relay".to_owned(),
            name: None,
            endpoints: Some(vec![(
                Protocol::Anthropic,
                "https://new.example.test/anthropic".to_owned(),
            )]),
            destinations: vec!["new.example.test".to_owned()],
            is_local: Some(false),
            auth_kind: None,
            endpoint_key_policy: Some(EndpointKeyPolicy::Clear),
            clear_address_bound_config: true,
            had_stored_key: true,
            had_custom_headers: true,
            had_balance_spec: true,
        }));
        assert!(clear_key_update.still_valid_for(&snapshot));
        assert_eq!(
            clear_key_update.payload()["clearAddressBoundConfig"],
            json!(true)
        );

        // Read-only managed provider refuses key/removal/connection edits while allowing model & policy edits.
        assert!(
            !Mutation::SetKey {
                provider_id: "managed-ro".to_owned(),
            }
            .still_valid_for(&snapshot)
        );
        assert!(
            !Mutation::RemoveProvider {
                provider_id: "managed-ro".to_owned(),
            }
            .still_valid_for(&snapshot)
        );
        assert!(
            Mutation::ToggleModel {
                provider_id: "managed-ro".to_owned(),
                model_id: "managed-m1".to_owned(),
                enabled: false,
            }
            .still_valid_for(&snapshot)
        );
        assert!(
            Mutation::SetNewModels {
                provider_id: "managed-ro".to_owned(),
                policy: NewModelsPolicy::None,
            }
            .still_valid_for(&snapshot)
        );

        // Bound provider can be removed directly after confirmation, and models can be toggled manually.
        assert!(
            Mutation::RemoveProvider {
                provider_id: "anthropic-relay".to_owned(),
            }
            .still_valid_for(&snapshot)
        );
        assert!(
            Mutation::ToggleModel {
                provider_id: "anthropic-relay".to_owned(),
                model_id: "claude-sonnet-4-5".to_owned(),
                enabled: false,
            }
            .still_valid_for(&snapshot)
        );
        assert!(
            Mutation::RemoveProvider {
                provider_id: "local-ollama".to_owned(),
            }
            .still_valid_for(&snapshot)
        );

        // UpdateBinding builds clean credential-free payload without extra confirmation.
        let binding_mut = Mutation::UpdateBinding(Box::new(UpdateBindingMutation {
            agent_id: "claude-code".to_owned(),
            provider_id: "anthropic-relay".to_owned(),
            fast_model: Some(Some("claude-sonnet-4-5".to_owned())),
            subagent_model: Some(None),
            context_window: Some(Some(200_000)),
            convert: Some(true),
            terminal_enabled: None,
        }));
        assert!(!binding_mut.requires_confirmation());
        assert!(binding_mut.still_valid_for(&snapshot));
        let binding_payload = binding_mut.payload();
        assert_eq!(binding_payload["action"], json!("updateBinding"));
        assert_eq!(binding_payload["fastModel"], json!("claude-sonnet-4-5"));
        assert_eq!(binding_payload["subagentModel"], Value::Null);
        assert_eq!(binding_payload["contextWindow"], json!(200_000));
        assert_eq!(binding_payload["convert"], json!(true));
    }

    #[test]
    fn partial_write_push_preserves_refreshed_snapshot_and_notice_across_error_reply() {
        let mut state = State {
            pending: Some(Pending {
                id: 0,
                project: "/proj/a".to_owned(),
                token: 10,
                kind: PendingKind::Mutation,
            }),
            ..State::default()
        };
        let mut partial = sample_snapshot_json(2);
        partial["providers"][0]["keyConfigured"] = json!(false);
        partial["partialWrite"] = json!({
            "providerId": "anthropic-relay",
            "stage": "endpoints_failed"
        });
        assert!(state.receive(0, 0, Some("/proj/a"), Ok(partial)));
        assert_eq!(
            state.partial_write,
            Some(PartialWriteNotice {
                provider_id: "anthropic-relay".to_owned(),
                stage: PartialWriteStage::EndpointsFailed,
            })
        );
        assert!(!state.snapshot.as_ref().unwrap().providers[0].key_configured);

        // Following error reply completes the pending request while preserving refreshed state & partial write notice.
        assert!(state.receive(0, 10, Some("/proj/a"), Err("request_failed".to_owned())));
        assert!(!state.is_busy());
        assert_eq!(state.last_error.as_deref(), Some("request_failed"));
        assert!(state.partial_write.is_some());
        assert!(!state.snapshot.as_ref().unwrap().providers[0].key_configured);
    }

    #[test]
    fn provider_bridge_state_is_isolated_from_provider_refresh_and_busy_state() {
        let mut state = State::default();
        assert!(state.bridge.receive(
            0,
            0,
            Ok(json!({
                "revision": 1,
                "supported": true,
                "installed": false,
                "version": "1.0.0",
                "state": "installing",
                "progress": 0.4
            }))
        ));
        // Provider library is not busy even while protocol bridge is installing.
        assert!(!state.is_busy());
        assert!(state.bridge.is_installing());

        // Provider load/error or project switch does not wipe or disturb in-flight bridge state.
        state.pending = Some(Pending {
            id: 1,
            project: "/proj/a".to_owned(),
            token: 5,
            kind: PendingKind::Load,
        });
        assert!(state.receive(1, 5, Some("/proj/b"), Ok(sample_snapshot_json(1))));
        assert!(state.bridge.is_installing());
        assert_eq!(state.bridge.snapshot.as_ref().unwrap().revision, 1);

        // Bridge failure never blocks provider state.
        assert!(
            state
                .bridge
                .receive(0, 0, Err("download_failed".to_owned()))
        );
        assert_eq!(state.bridge.last_error.as_deref(), Some("download_failed"));
        assert!(state.last_error.is_none());
        assert!(!state.failed);
    }
}
