//! Live model providers state and host service bridge for GPUI `--live` mode.
//! Only safe, credential-free provider metadata crosses the pipe; all binding and
//! default-route changes require explicit user confirmation before dispatch.
use crate::{Workbench, ui::Theme};
use gpui::{Context, Window};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Protocol {
    Anthropic,
    Chat,
    Responses,
    Gemini,
}

impl Protocol {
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
    Plugin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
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
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProviderItem {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) kind: ProviderKind,
    pub(crate) is_local: bool,
    #[serde(default)]
    pub(crate) host_label: Option<String>,
    #[serde(default)]
    pub(crate) protocols: Vec<Protocol>,
    pub(crate) auth_kind: AuthKind,
    pub(crate) key_configured: bool,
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
    pub(crate) models: Vec<ProviderModel>,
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

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Snapshot {
    pub(crate) revision: u64,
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
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ModelFilter {
    #[default]
    Enabled,
    All,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Mutation {
    Bind {
        agent_id: String,
        provider_id: String,
    },
    Unbind {
        agent_id: String,
        provider_id: String,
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
    ImportDiscovered {
        opaque_id: String,
    },
    ProbeProvider {
        provider_id: String,
    },
    SyncModels {
        provider_id: String,
    },
    ApplyModelSync(Box<ApplySyncMutation>),
}

impl Mutation {
    pub(crate) fn payload(&self) -> Value {
        match self {
            Self::Bind {
                agent_id,
                provider_id,
            } => json!({
                "action": "bind",
                "agentId": agent_id,
                "providerId": provider_id,
                "confirmed": true,
            }),
            Self::Unbind {
                agent_id,
                provider_id,
            } => json!({
                "action": "unbind",
                "agentId": agent_id,
                "providerId": provider_id,
                "confirmed": true,
            }),
            Self::SetDefaultOfficial { agent_id } => json!({
                "action": "setDefault",
                "agentId": agent_id,
                "target": { "kind": "official" },
                "confirmed": true,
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
                    "confirmed": true,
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
                "confirmed": true,
            }),
            Self::ImportDiscovered { opaque_id } => json!({
                "action": "importDiscovered",
                "opaqueId": opaque_id,
                "confirmed": true,
            }),
            Self::ProbeProvider { provider_id } => json!({
                "action": "probeProvider",
                "providerId": provider_id,
                "confirmed": true,
            }),
            Self::SyncModels { provider_id } => json!({
                "action": "syncModels",
                "providerId": provider_id,
                "confirmed": true,
            }),
            Self::ApplyModelSync(apply) => json!({
                "action": "applyModelSync",
                "providerId": apply.provider_id,
                "syncToken": apply.sync_token,
                "addIds": apply.add_ids,
                "removeIds": apply.remove_ids,
                "confirmed": true,
            }),
        }
    }

    pub(crate) fn agent_id(&self) -> Option<&str> {
        match self {
            Self::Bind { agent_id, .. }
            | Self::Unbind { agent_id, .. }
            | Self::SetDefaultOfficial { agent_id }
            | Self::SetDefaultProvider { agent_id, .. }
            | Self::SetConvert { agent_id, .. } => Some(agent_id),
            Self::ImportDiscovered { .. }
            | Self::ProbeProvider { .. }
            | Self::SyncModels { .. }
            | Self::ApplyModelSync(_) => None,
        }
    }

    pub(crate) fn provider_id(&self) -> Option<&str> {
        match self {
            Self::Bind { provider_id, .. }
            | Self::Unbind { provider_id, .. }
            | Self::SetDefaultProvider { provider_id, .. }
            | Self::SetConvert { provider_id, .. }
            | Self::ProbeProvider { provider_id }
            | Self::SyncModels { provider_id } => Some(provider_id),
            Self::ApplyModelSync(apply) => Some(&apply.provider_id),
            Self::SetDefaultOfficial { .. } | Self::ImportDiscovered { .. } => None,
        }
    }

    fn still_valid_for(&self, snapshot: &Snapshot) -> bool {
        match self {
            Self::ImportDiscovered { opaque_id } => snapshot
                .discovered
                .iter()
                .any(|d| d.opaque_id == *opaque_id && d.matched_provider_id.is_none()),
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
                    Self::ImportDiscovered { .. }
                    | Self::ProbeProvider { .. }
                    | Self::SyncModels { .. }
                    | Self::ApplyModelSync(_) => false,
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

#[derive(Default)]
pub(crate) struct State {
    pub(crate) snapshot: Option<Snapshot>,
    pending: Option<Pending>,
    pub(crate) failed: bool,
    pub(crate) last_error: Option<String>,
    pub(crate) selected_provider_id: Option<String>,
    pub(crate) model_filter: ModelFilter,
    pub(crate) confirm: Option<Mutation>,
    pub(crate) sync_selection: Option<SyncSelection>,
    pub(crate) dismissed_sync_token: Option<String>,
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
        if token == 0 {
            if id != 0 || (self.snapshot.is_none() && self.pending.is_none()) {
                return false;
            }
        } else {
            let Some(pending) = self.pending.take_if(|p| p.token == token && p.id == id) else {
                return false;
            };
            if project != Some(pending.project.as_str()) {
                // Active row or project changed while in flight: discard stale reply
                // and let the new view perform a fresh read. Never replay a write.
                self.snapshot = None;
                self.failed = false;
                self.last_error = None;
                self.confirm = None;
                self.sync_selection = None;
                self.dismissed_sync_token = None;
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

        self.apply_snapshot(snapshot);
        true
    }

    fn record_error(&mut self, code: String) {
        self.last_error = Some(code);
        if self.snapshot.is_none() {
            self.failed = true;
        }
    }

    fn apply_snapshot(&mut self, snapshot: Snapshot) {
        if let Some(selected) = &self.selected_provider_id
            && !snapshot.providers.iter().any(|p| p.id == *selected)
        {
            self.selected_provider_id = None;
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
        self.snapshot = Some(snapshot);
        self.failed = false;
        self.last_error = None;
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
            "This route change is not permitted for the current agent configuration.",
            "当前智能体配置不允许执行此路由更改。",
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
        if self.live_providers.needs_load() && self.services_ready() {
            self.request_providers(json!({ "action": "list" }), PendingKind::Load, cx);
        }
    }

    pub(crate) fn refresh_live_providers(&mut self, cx: &mut Context<Self>) {
        if self.live_providers.is_busy() {
            return;
        }
        self.live_providers.confirm = None;
        self.request_providers(json!({ "action": "refresh" }), PendingKind::Load, cx);
    }

    pub(crate) fn discover_live_providers(&mut self, cx: &mut Context<Self>) {
        if self.live_providers.is_busy() {
            return;
        }
        self.live_providers.confirm = None;
        self.request_providers(json!({ "action": "discover" }), PendingKind::Discover, cx);
    }

    pub(crate) fn stage_provider_mutation(&mut self, mutation: Mutation, cx: &mut Context<Self>) {
        if self.live_providers.is_busy() {
            return;
        }
        if self
            .live_providers
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| mutation.still_valid_for(snapshot))
        {
            self.live_providers.confirm = Some(mutation);
            self.live_providers.last_error = None;
            cx.notify();
        }
    }

    pub(crate) fn cancel_provider_mutation(&mut self, cx: &mut Context<Self>) {
        if self.live_providers.confirm.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn confirm_provider_mutation(&mut self, cx: &mut Context<Self>) {
        if self.live_providers.is_busy() {
            return;
        }
        let Some(mutation) = self.live_providers.confirm.take() else {
            return;
        };
        let valid = self
            .live_providers
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| mutation.still_valid_for(snapshot));
        if !valid {
            self.live_providers.last_error = Some("not_found".to_owned());
            cx.notify();
            return;
        }
        self.request_providers(mutation.payload(), PendingKind::Mutation, cx);
    }

    pub(crate) fn dismiss_providers_error(&mut self, cx: &mut Context<Self>) {
        if self.live_providers.last_error.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn select_live_provider(&mut self, provider_id: String, cx: &mut Context<Self>) {
        if self.live_providers.selected_provider_id.as_deref() == Some(provider_id.as_str()) {
            self.live_providers.selected_provider_id = None;
        } else {
            self.live_providers.selected_provider_id = Some(provider_id);
        }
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
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project = self
            .sessions
            .get(id)
            .filter(|_| id == self.active)
            .map(|s| s.project.as_str());
        if self.live_providers.receive(id, token, project, result) {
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
    fn mutation_payloads_always_require_confirmation_and_stay_credential_free() {
        let payloads = [
            Mutation::Bind {
                agent_id: "claude-code".to_owned(),
                provider_id: "local-ollama".to_owned(),
            }
            .payload(),
            Mutation::Unbind {
                agent_id: "claude-code".to_owned(),
                provider_id: "anthropic-relay".to_owned(),
            }
            .payload(),
            Mutation::SetDefaultOfficial {
                agent_id: "claude-code".to_owned(),
            }
            .payload(),
            Mutation::SetDefaultProvider {
                agent_id: "claude-code".to_owned(),
                provider_id: "anthropic-relay".to_owned(),
                model: Some("claude-sonnet-4-5".to_owned()),
            }
            .payload(),
            Mutation::SetConvert {
                agent_id: "claude-code".to_owned(),
                provider_id: "local-ollama".to_owned(),
                convert: false,
            }
            .payload(),
            Mutation::ImportDiscovered {
                opaque_id: "disc_00000000-0000-0000-0000-000000000001".to_owned(),
            }
            .payload(),
            Mutation::ProbeProvider {
                provider_id: "local-ollama".to_owned(),
            }
            .payload(),
            Mutation::SyncModels {
                provider_id: "anthropic-relay".to_owned(),
            }
            .payload(),
            Mutation::ApplyModelSync(Box::new(ApplySyncMutation {
                provider_id: "anthropic-relay".to_owned(),
                sync_token: "sync_00000000-0000-0000-0000-000000000001".to_owned(),
                add_ids: vec!["claude-opus-4-1".to_owned()],
                remove_ids: vec!["claude-legacy".to_owned()],
            }))
            .payload(),
        ];

        for payload in payloads {
            assert_eq!(payload["confirmed"], json!(true));
            let serialized = payload.to_string();
            assert!(!serialized.contains("apiKey"));
            assert!(!serialized.contains("terminal"));
            assert!(!serialized.contains("headers"));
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
        };
        let probe_mut = Mutation::ProbeProvider {
            provider_id: "local-ollama".to_owned(),
        };
        assert!(import_mut.still_valid_for(snapshot));
        assert!(probe_mut.still_valid_for(snapshot));

        // When a newer snapshot drops the discovered entry, the staged import confirmation clears.
        state.confirm = Some(import_mut);
        assert!(state.receive(0, 0, Some("/proj/a"), Ok(sample_snapshot_json(2))));
        assert!(state.confirm.is_none());
    }
}
