//! Live Settings > Model providers page backed by `providers_live::State`.
//! Displays only credential-free metadata from the local host and gates every
//! provider, credential, model, and routing mutation behind explicit confirmation.
mod bridge;
mod catalog;
pub(super) use catalog::mark as provider_mark;
mod forms;

use gpui::{BoxShadow, Context, Div, FontWeight, SharedString, Window, div, prelude::*, px};

use super::controls::{
    PillTone, card, danger_btn, empty_state_card, ghost_btn, group_head, page_header, primary_btn,
    secondary_btn, segmented, status_pill, subpage_header, switch_btn,
};
use crate::{
    Workbench,
    providers_live::{
        AgentBinding, ApplySyncMutation, AuthKind, ConnectionState, DefaultSelection,
        EndpointKeyPolicy, ErrorKind, ModelFilter, ModelSource, ModelSyncPreview, Mutation,
        PartialWriteNotice, ProbeStatus, Protocol, ProviderBalance, ProviderItem, ProviderKind,
        ProviderModel, ProviderRoute, RouteUnavailableReason, Snapshot, SyncSelection,
        partial_write_message, safe_error_message,
    },
    settings::agents_page::agent_mark,
    ui::{Theme, col, icon, row},
};

const MAX_VISIBLE_MODELS: usize = 40;
const MAX_VISIBLE_SYNC_ROWS: usize = 24;

#[derive(Clone, Copy)]
struct ViewCtx {
    t: Theme,
    narrow: bool,
    busy: bool,
    preview: bool,
}

#[derive(Clone, Copy)]
struct LibraryUi<'a> {
    filter: ModelFilter,
    sync_selection: Option<&'a SyncSelection>,
    dismissed_sync_token: Option<&'a str>,
}

fn format_context_tokens(tokens: u64) -> String {
    if tokens >= 1_000_000 && tokens.is_multiple_of(1_000_000) {
        format!("{}M", tokens / 1_000_000)
    } else if tokens >= 1_000 {
        format!("{}K", (tokens + 500) / 1_000)
    } else {
        tokens.to_string()
    }
}

fn format_balance(t: Theme, balance: &ProviderBalance) -> String {
    let amount = if balance.unlimited {
        t.tr("Unlimited", "无上限").to_owned()
    } else if let Some(total) = balance.total {
        let symbol = match balance.currency.as_str() {
            "CNY" | "RMB" | "JPY" => Some("¥"),
            "USD" => Some("$"),
            "EUR" => Some("€"),
            "GBP" => Some("£"),
            _ => None,
        };
        match symbol {
            Some(sym) => format!("{sym}{total:.2}"),
            None => format!("{total:.2} {}", balance.currency),
        }
    } else {
        "—".to_owned()
    };
    if balance.scope.as_deref() == Some("key") {
        format!("{amount} ({})", t.tr("key quota", "密钥额度"))
    } else {
        amount
    }
}

fn provider_status_badge(t: Theme, provider: &ProviderItem) -> Div {
    let (tone, label) = match provider.status {
        ConnectionState::Connected => (PillTone::Success, "providers.list.statusConnected"),
        ConnectionState::Unreachable if provider.is_local => {
            (PillTone::Warning, "providers.list.statusLocalDown")
        }
        ConnectionState::Unreachable => (PillTone::Warning, "providers.list.statusUnreachable"),
        ConnectionState::AuthError => (PillTone::Warning, "providers.list.statusAuthError"),
        ConnectionState::Error => (PillTone::Warning, "providers.list.statusError"),
        ConnectionState::Unknown => (PillTone::Neutral, "providers.list.statusUntested"),
    };
    status_pill(t, tone, t.setting(label))
}

fn provider_kind_label(t: Theme, kind: ProviderKind) -> &'static str {
    match kind {
        ProviderKind::Preset => t.tr("Preset", "预设"),
        ProviderKind::Custom => t.tr("Custom", "自定义"),
        ProviderKind::Local => t.tr("Local", "本机"),
        ProviderKind::Plugin => t.tr("Plugin", "插件"),
    }
}

fn auth_kind_label(t: Theme, auth: AuthKind) -> &'static str {
    match auth {
        AuthKind::Bearer => "Bearer",
        AuthKind::XApiKey => "x-api-key",
        AuthKind::None => t.tr("No auth", "无鉴权"),
    }
}

fn error_kind_hint(t: Theme, kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::AuthInvalid => t.tr(
            "Authentication was rejected by the upstream endpoint.",
            "上游接口拒绝了当前认证凭据。",
        ),
        ErrorKind::AuthForbidden => t.tr(
            "This credential does not have permission for the requested endpoint.",
            "当前凭据没有访问该接口的权限。",
        ),
        ErrorKind::InsufficientBalance => t.tr(
            "The upstream provider reported insufficient balance or quota.",
            "上游服务商返回余额或额度不足。",
        ),
        ErrorKind::RateLimited => t.tr(
            "The upstream endpoint is currently rate limiting requests.",
            "上游接口当前触发了速率限制。",
        ),
        ErrorKind::InvalidAddress => t.tr(
            "The configured endpoint address could not be resolved.",
            "当前配置的接口地址无法解析。",
        ),
        ErrorKind::Timeout => t.tr(
            "The last connection probe timed out.",
            "上次连通性探测超时。",
        ),
        ErrorKind::NotRunning => t.tr(
            "No service responded on the configured local address.",
            "配置的本机地址上未检测到正在运行的服务。",
        ),
        ErrorKind::Error => t.tr("The last connection check failed.", "上次连通性检查失败。"),
    }
}

fn probe_status_badge(t: Theme, status: ProbeStatus) -> Div {
    let (tone, label) = match status {
        ProbeStatus::Ok => (PillTone::Success, t.tr("OK", "正常")),
        ProbeStatus::Error => (PillTone::Warning, t.tr("Error", "失败")),
        ProbeStatus::Skipped => (PillTone::Neutral, t.tr("Skipped", "已跳过")),
        ProbeStatus::Unsupported => (PillTone::Neutral, t.tr("Unsupported", "不支持")),
    };
    status_pill(t, tone, label)
}

fn model_source_label(t: Theme, source: ModelSource) -> &'static str {
    match source {
        ModelSource::Preset => t.tr("Preset", "预设"),
        ModelSource::Synced => t.tr("Synced", "同步"),
        ModelSource::Custom => t.tr("Custom", "自定义"),
    }
}

fn route_summary(t: Theme, route: &ProviderRoute) -> (PillTone, String) {
    match route {
        ProviderRoute::Direct { protocol } => (
            PillTone::Success,
            if t.zh {
                format!("直连 · {}", protocol.short_label())
            } else {
                format!("Direct · {}", protocol.short_label())
            },
        ),
        ProviderRoute::Convert {
            agent_protocol,
            upstream_protocol,
        } => (
            PillTone::Accent,
            if t.zh {
                format!(
                    "协议转换 · {} → {}",
                    agent_protocol.short_label(),
                    upstream_protocol.short_label()
                )
            } else {
                format!(
                    "Convert · {} → {}",
                    agent_protocol.short_label(),
                    upstream_protocol.short_label()
                )
            },
        ),
        ProviderRoute::Unavailable {
            reason,
            agent_protocol,
            upstream_protocol,
        } => {
            let label = match reason {
                RouteUnavailableReason::ConversionDisabled => {
                    match (agent_protocol, upstream_protocol) {
                        (Some(a), Some(u)) => {
                            if t.zh {
                                format!("已关闭转换 ({} → {})", a.short_label(), u.short_label())
                            } else {
                                format!(
                                    "Conversion off ({} → {})",
                                    a.short_label(),
                                    u.short_label()
                                )
                            }
                        }
                        _ => t.tr("Conversion disabled", "已关闭协议转换").to_owned(),
                    }
                }
                RouteUnavailableReason::NoEndpoints => {
                    t.tr("No endpoints configured", "未配置接口端点").to_owned()
                }
                RouteUnavailableReason::UnsupportedAgent => {
                    t.tr("Agent unsupported", "智能体不支持").to_owned()
                }
                RouteUnavailableReason::NoCompatibleProtocol => {
                    t.tr("No compatible protocol", "无兼容协议").to_owned()
                }
            };
            (PillTone::Warning, label)
        }
    }
}

fn preferred_default_model(
    provider: &ProviderItem,
    binding: Option<&AgentBinding>,
) -> Option<String> {
    if let Some(model) = binding.and_then(|b| b.main_model.as_deref())
        && provider
            .models
            .iter()
            .any(|m| m.id == model && !m.missing_upstream)
    {
        return Some(model.to_owned());
    }
    provider
        .models
        .iter()
        .find(|m| m.enabled && !m.missing_upstream)
        .or_else(|| provider.models.iter().find(|m| !m.missing_upstream))
        .map(|m| m.id.clone())
}

fn format_protocols_line(protocols: &[Protocol]) -> String {
    protocols
        .iter()
        .map(|p| p.label())
        .collect::<Vec<_>>()
        .join(" · ")
}

fn destination_label(t: Theme, provider: &ProviderItem) -> String {
    match provider.host_label.as_deref() {
        Some(host) => host.to_owned(),
        None if provider.is_local => t.tr("local endpoint", "本机地址").to_owned(),
        None => t.tr("unverified endpoint host", "未解析主机名").to_owned(),
    }
}

fn render_error_banner(
    t: Theme,
    code: Option<&str>,
    partial_write: Option<&PartialWriteNotice>,
    snapshot: &Snapshot,
    busy: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let message = if let Some(notice) = partial_write {
        let target_name = snapshot
            .providers
            .iter()
            .find(|p| p.id == notice.provider_id)
            .map_or(notice.provider_id.as_str(), |p| p.name.as_str());
        format!("[{target_name}] {}", partial_write_message(t, notice))
    } else if let Some(err_code) = code {
        safe_error_message(t, err_code).to_owned()
    } else {
        t.tr(
            "Could not complete the model provider request on this host.",
            "无法在本机宿主上完成此模型 API 请求。",
        )
        .to_owned()
    };

    let mut actions = row().gap(px(6.)).flex_shrink_0();
    if !busy {
        actions = actions
            .child(ghost_btn(
                t,
                "live-providers-dismiss-err",
                t.tr("Dismiss", "关闭"),
                cx,
                |this, _, cx| this.dismiss_providers_error(cx),
            ))
            .child(secondary_btn(
                t,
                "live-providers-retry-err",
                t.tr("Refresh", "刷新"),
                Some("RefreshIcon"),
                cx,
                |this, _, cx| this.refresh_live_providers(cx),
            ));
    }
    row()
        .mt(px(16.))
        .px(px(14.))
        .py(px(10.))
        .gap(px(10.))
        .justify_between()
        .rounded(px(10.))
        .bg(t.c("settings-warn-bg"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(
            row()
                .flex_1()
                .min_w_0()
                .gap(px(8.))
                .child(icon("AlertCircleIcon", 16., t.c("settings-warn-ink")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(t.ui - 0.5))
                        .line_height(px(18.))
                        .text_color(t.c("settings-warn-ink"))
                        .child(SharedString::from(message)),
                ),
        )
        .child(actions)
}

fn render_confirmation_card(
    t: Theme,
    narrow: bool,
    snapshot: &Snapshot,
    mutation: &Mutation,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    let agent = mutation
        .agent_id()
        .and_then(|aid| snapshot.agents.iter().find(|a| a.agent_id == aid));
    let provider = mutation
        .provider_id()
        .and_then(|pid| snapshot.providers.iter().find(|p| p.id == pid));

    let (heading, summary, warning, destructive) = match mutation {
        Mutation::Bind { provider_id, .. } => {
            let agent = agent?;
            let p = provider?;
            let host = destination_label(t, p);
            let route_text = agent
                .compatible_providers
                .iter()
                .find(|opt| opt.provider_id == *provider_id)
                .map(|opt| route_summary(t, &opt.route).1)
                .unwrap_or_else(|| t.tr("Configured route", "已配置路由").to_owned());
            let heading = if t.zh {
                format!("确认将「{}」绑定到 {}", p.name, agent.name)
            } else {
                format!("Confirm binding \"{}\" to {}", p.name, agent.name)
            };
            let summary = if t.zh {
                format!("目标主机：{host} · 路由方式：{route_text}")
            } else {
                format!("Destination host: {host} · Route: {route_text}")
            };
            let warning = if p.is_local {
                if t.zh {
                    format!(
                        "绑定后，{} 在选用该服务商时会将未来消息发往本机地址 {host}。",
                        agent.name
                    )
                } else {
                    format!(
                        "Future messages sent by {} on this provider will route to local host {host}.",
                        agent.name
                    )
                }
            } else if t.zh {
                format!(
                    "绑定后，{} 在选用该服务商时会将未来消息发往外部主机 {host}。",
                    agent.name
                )
            } else {
                format!(
                    "Future messages sent by {} on this provider will route to external host {host}.",
                    agent.name
                )
            };
            (heading, summary, warning, false)
        }
        Mutation::Unbind { .. } => {
            let agent = agent?;
            let p = provider?;
            let host = destination_label(t, p);
            let heading = if t.zh {
                format!("确认从 {} 解绑「{}」", agent.name, p.name)
            } else {
                format!("Confirm unbinding \"{}\" from {}", p.name, agent.name)
            };
            let summary = if t.zh {
                format!(
                    "将从 {} 的可用服务商中移除「{}」（{host}）。",
                    agent.name, p.name
                )
            } else {
                format!(
                    "Removes \"{}\" ({host}) from {}’s bound providers.",
                    p.name, agent.name
                )
            };
            let warning = if t.zh {
                "若该服务商当前为默认来源，默认路由也会一并清除；服务商本身仍会保留在库中。"
                    .to_owned()
            } else {
                "If this provider is currently the default source, the default route will be cleared. The provider itself stays in your library."
                    .to_owned()
            };
            (heading, summary, warning, true)
        }
        Mutation::SetOfficialDisabled { disabled, .. } => {
            let agent = agent?;
            let native = matches!(agent.harness_id.as_str(), "opencode" | "pi");
            let label = if native {
                t.setting("agents.modelProviders.officialRow.nativeTitle")
            } else {
                t.setting("agents.modelProviders.officialRow.officialTitle")
            };
            let summary = if *disabled {
                if native {
                    t.setting("agents.modelProviders.officialRow.disabledNativeSubtitle")
                } else {
                    t.setting("agents.modelProviders.officialRow.disabledSubtitle")
                }
            } else if native {
                t.setting("agents.modelProviders.officialRow.nativeActiveSubtitle")
            } else {
                t.tr("Show official models", "展示官方原生模型")
            };
            let warning = if native {
                t.setting("agents.modelProviders.officialRow.nativeExplain")
            } else {
                t.setting("agents.modelProviders.officialRow.officialExplain")
            };
            (
                format!("{} · {label}", agent.name),
                summary.to_owned(),
                warning.to_owned(),
                false,
            )
        }
        Mutation::SetDefaultOfficial { .. } => {
            let agent = agent?;
            let heading = if t.zh {
                format!("确认将 {} 的默认来源切回官方账号", agent.name)
            } else {
                format!(
                    "Confirm switching {} default to official account",
                    agent.name
                )
            };
            let summary = if t.zh {
                format!("新建 {} 会话将默认路由到其官方账号与官方模型。", agent.name)
            } else {
                format!(
                    "New {} sessions will route to its official account and built-in models by default.",
                    agent.name
                )
            };
            let warning = if t.zh {
                "已绑定的第三方模型 API 会保持绑定，可在会话模型菜单中随时切回。".to_owned()
            } else {
                "Bound third-party providers remain available in the session model menu.".to_owned()
            };
            (heading, summary, warning, false)
        }
        Mutation::SetDefaultProvider { model, .. } => {
            let agent = agent?;
            let p = provider?;
            let host = destination_label(t, p);
            let model_note = match model.as_deref() {
                Some(m) => {
                    if t.zh {
                        format!(" · 默认模型：{m}")
                    } else {
                        format!(" · Default model: {m}")
                    }
                }
                None => String::new(),
            };
            let heading = if t.zh {
                format!("确认将 {} 默认路由设为「{}」", agent.name, p.name)
            } else {
                format!(
                    "Confirm setting {} default route to \"{}\"",
                    agent.name, p.name
                )
            };
            let summary = if t.zh {
                format!("目标主机：{host}{model_note}")
            } else {
                format!("Destination host: {host}{model_note}")
            };
            let warning = if p.is_local {
                if t.zh {
                    format!(
                        "确认后，新建 {} 会话将默认把消息发往本机地址 {host}。",
                        agent.name
                    )
                } else {
                    format!(
                        "New {} sessions will send future messages to local host {host} by default.",
                        agent.name
                    )
                }
            } else if t.zh {
                format!(
                    "确认后，新建 {} 会话将默认把消息发往外部主机 {host}。",
                    agent.name
                )
            } else {
                format!(
                    "New {} sessions will send future messages to external host {host} by default.",
                    agent.name
                )
            };
            (heading, summary, warning, false)
        }
        Mutation::SetConvert { convert, .. } => {
            let agent = agent?;
            let p = provider?;
            let host = destination_label(t, p);
            let heading = if *convert {
                if t.zh {
                    format!("确认开启 {} →「{}」的协议转换", agent.name, p.name)
                } else {
                    format!(
                        "Confirm enabling protocol conversion for {} → \"{}\"",
                        agent.name, p.name
                    )
                }
            } else if t.zh {
                format!("确认关闭 {} →「{}」的协议转换", agent.name, p.name)
            } else {
                format!(
                    "Confirm disabling protocol conversion for {} → \"{}\"",
                    agent.name, p.name
                )
            };
            let summary = if t.zh {
                format!("目标主机：{host}")
            } else {
                format!("Destination host: {host}")
            };
            let warning = if *convert {
                if t.zh {
                    "开启后，本机协议桥接会把请求转换后发往该服务商。".to_owned()
                } else {
                    "When enabled, Kettu’s local protocol bridge translates requests before sending them to this provider."
                        .to_owned()
                }
            } else if t.zh {
                "关闭后，如果智能体与服务商没有原生共同协议，此绑定将无法用于路由。".to_owned()
            } else {
                "When disabled, this binding cannot route messages unless the agent and provider share a native protocol."
                    .to_owned()
            };
            (heading, summary, warning, false)
        }
        Mutation::ImportDiscovered { opaque_id } => {
            let discovered = snapshot
                .discovered
                .iter()
                .find(|item| item.opaque_id == *opaque_id)?;
            let model_note = match discovered.model.as_deref() {
                Some(m) => format!(" · {m}"),
                None => String::new(),
            };
            let heading = if t.zh {
                format!(
                    "确认从 {} 导入「{}」",
                    discovered.agent_name, discovered.display_name
                )
            } else {
                format!(
                    "Confirm importing \"{}\" from {}",
                    discovered.display_name, discovered.agent_name
                )
            };
            let summary = if t.zh {
                format!(
                    "来源：{} · 目标主机：{} · 协议：{}{model_note}",
                    discovered.source_file_name,
                    discovered.host_label,
                    discovered.protocol.label()
                )
            } else {
                format!(
                    "Source: {} · Target host: {} · Protocol: {}{model_note}",
                    discovered.source_file_name,
                    discovered.host_label,
                    discovered.protocol.label()
                )
            };
            let key_note = if discovered.key_found {
                t.tr(
                    "Detected credentials stay on the local host only.",
                    "检测到的凭据仅保留在本机宿主内，不会透传到界面。",
                )
            } else {
                t.tr(
                    "No API key was detected in that file.",
                    "该配置文件中未检测到密钥。",
                )
            };
            let dest_note = if discovered.is_local {
                t.tr("local endpoint", "本机地址")
            } else {
                t.tr("external host", "外部主机")
            };
            let warning = if t.zh {
                format!(
                    "仅导入到本机服务商库（{dest_note}），不修改原配置文件，也不会自动绑定或切换默认模型。{key_note}"
                )
            } else {
                format!(
                    "Imports read-only into Kettu’s provider library ({dest_note}) without modifying the source file or switching active routes/models. {key_note}"
                )
            };
            (heading, summary, warning, false)
        }
        Mutation::ProbeProvider { .. } => {
            let p = provider?;
            let host = destination_label(t, p);
            let protocols = format_protocols_line(&p.protocols);
            let heading = if t.zh {
                format!("确认探测「{}」的状态与模型列表", p.name)
            } else {
                format!("Confirm probing \"{}\" status and models", p.name)
            };
            let summary = if protocols.is_empty() {
                if t.zh {
                    format!("目标主机：{host}")
                } else {
                    format!("Target host: {host}")
                }
            } else if t.zh {
                format!("目标主机：{host} · 协议：{protocols}")
            } else {
                format!("Target host: {host} · Protocols: {protocols}")
            };
            let warning = if p.is_local {
                if t.zh {
                    format!(
                        "本机宿主将向本机地址 {host} 发起连通性与模型列表探测以更新状态，不会改动当前智能体绑定或默认路由。"
                    )
                } else {
                    format!(
                        "The local host will probe local host {host} to refresh connection status and available models without changing agent bindings."
                    )
                }
            } else if t.zh {
                format!(
                    "本机宿主将使用已有配置向外部主机 {host} 发起连通性与模型列表探测；密钥不会离开宿主，也不会改动当前智能体绑定。"
                )
            } else {
                format!(
                    "The local host will probe external host {host} using host-stored configuration to refresh status and models. Credentials stay on the host and agent bindings remain unchanged."
                )
            };
            (heading, summary, warning, false)
        }
        Mutation::SyncModels { .. } => {
            let p = provider?;
            let host = destination_label(t, p);
            let protocols = format_protocols_line(&p.protocols);
            let heading = if t.zh {
                format!("确认同步预览「{}」的上游模型列表", p.name)
            } else {
                format!("Confirm syncing model list preview for \"{}\"", p.name)
            };
            let summary = if t.zh {
                format!("目标主机：{host} · 协议：{protocols}")
            } else {
                format!("Target host: {host} · Protocols: {protocols}")
            };
            let warning = if t.zh {
                format!(
                    "本机宿主将向 {host} 请求模型列表以预览新增、失效与保留项；密钥仅留在宿主，在你确认应用前不会增删模型或改动智能体绑定。"
                )
            } else {
                format!(
                    "The local host will query {host} for its upstream model list to preview added, missing, and unchanged models. Credentials stay on the host and nothing is applied until you confirm."
                )
            };
            (heading, summary, warning, false)
        }
        Mutation::ApplyModelSync(apply) => {
            let p = provider?;
            let host = destination_label(t, p);
            let heading = if t.zh {
                format!("确认应用「{}」的模型同步变更", p.name)
            } else {
                format!("Confirm applying model sync for \"{}\"", p.name)
            };
            let summary = if t.zh {
                format!(
                    "目标主机：{host} · 新增 {} 个 · 移除 {} 个",
                    apply.add_ids.len(),
                    apply.remove_ids.len()
                )
            } else {
                format!(
                    "Target host: {host} · Add {} · Remove {}",
                    apply.add_ids.len(),
                    apply.remove_ids.len()
                )
            };
            let warning = if t.zh {
                "应用前宿主会按当前服务商版本复核并回读；已被智能体默认路由或绑定引用的模型受保护，不会被移除。"
                    .to_owned()
            } else {
                "The host re-verifies the provider version before applying and reading back. Models referenced by any agent default or binding stay protected."
                    .to_owned()
            };
            (heading, summary, warning, false)
        }
        Mutation::CreateProvider(create) => {
            let hosts = create.destinations.join(", ");
            let protos: Vec<Protocol> = create.endpoints.iter().map(|(p, _)| *p).collect();
            let proto_line = format_protocols_line(&protos);
            let auth_line = auth_kind_label(t, create.auth_kind);
            let key_line = if create.has_api_key {
                t.tr("With masked API key", "附带单向掩码密钥")
            } else {
                t.tr("No API key", "无密钥")
            };
            let heading = if t.zh {
                format!("确认添加模型 API「{}」", create.name)
            } else {
                format!("Confirm adding model provider \"{}\"", create.name)
            };
            let summary = if t.zh {
                format!(
                    "目标主机：{hosts} · 协议：{proto_line} · 鉴权：{auth_line} · {key_line} · 初始模型 {} 个",
                    create.models.len()
                )
            } else {
                format!(
                    "Destination: {hosts} · Protocols: {proto_line} · Auth: {auth_line} · {key_line} · {} initial models",
                    create.models.len()
                )
            };
            let dest_kind = if create.is_local {
                t.tr("local host", "本机地址")
            } else {
                t.tr("external host", "外部主机")
            };
            let warning = if t.zh {
                format!(
                    "确认后将写入本机宿主服务商库（{dest_kind}）；输入的密钥仅通过私有管道提交一次并立即清空输入框，不会自动发起探测或更改智能体绑定。"
                )
            } else {
                format!(
                    "Saves into the local host provider library ({dest_kind}). Any entered API key is sent once over the private host pipe and cleared from the UI immediately. Does not auto-probe or change agent bindings."
                )
            };
            (heading, summary, warning, false)
        }
        Mutation::UpdateProvider(update) => {
            let p = provider?;
            let heading = if t.zh {
                format!("确认保存对「{}」的更改", p.name)
            } else {
                format!("Confirm saving changes to \"{}\"", p.name)
            };
            let mut summary_parts = Vec::new();
            if let Some(name) = &update.name {
                summary_parts.push(if t.zh {
                    format!("新名称：{name}")
                } else {
                    format!("New name: {name}")
                });
            }
            if let Some(auth) = update.auth_kind {
                summary_parts.push(if t.zh {
                    format!("鉴权：{}", auth_kind_label(t, auth))
                } else {
                    format!("Auth: {}", auth_kind_label(t, auth))
                });
            }
            if let Some(eps) = &update.endpoints {
                let hosts = update.destinations.join(", ");
                let protos: Vec<Protocol> = eps.iter().map(|(proto, _)| *proto).collect();
                let scope = if update.is_local == Some(true) {
                    t.tr("local", "本机")
                } else {
                    t.tr("external", "外部")
                };
                summary_parts.push(if t.zh {
                    format!(
                        "目标主机（{scope}）：{hosts}（{}）",
                        format_protocols_line(&protos)
                    )
                } else {
                    format!(
                        "Target hosts ({scope}): {hosts} ({})",
                        format_protocols_line(&protos)
                    )
                });
            }
            let summary = summary_parts.join(" · ");
            let warning = if update.endpoints.is_some() {
                let mut notes = Vec::new();
                match update.endpoint_key_policy {
                    Some(EndpointKeyPolicy::Clear) if update.had_stored_key => {
                        notes.push(t.tr(
                            "The previous stored API key will be cleared BEFORE saving the new address so it is never sent to a different host.",
                            "为杜绝将旧凭据发往新地址，宿主会先清除旧密钥再保存新地址。",
                        ));
                    }
                    Some(EndpointKeyPolicy::Replace) => {
                        notes.push(t.tr(
                            "If the address changed, the old key is cleared before saving the new address and storing your newly entered masked key; in-place replacement keeps the old key intact until the new key succeeds.",
                            "若地址有变更，宿主会先清除旧密钥、保存新地址再写入新密钥；未更换地址时不会先清空旧密钥。",
                        ));
                    }
                    _ => {}
                }
                if update.clear_address_bound_config {
                    if update.had_custom_headers && update.had_balance_spec {
                        notes.push(t.tr(
                            "Existing custom headers and balance endpoint settings will be cleared so old tokens are never reused across addresses.",
                            "已有自定义请求头与余额接口配置将随地址变更自动清除，防止旧令牌跨地址复用。",
                        ));
                    } else if update.had_custom_headers {
                        notes.push(t.tr(
                            "Existing custom headers will be cleared so old tokens are never reused across addresses.",
                            "已有自定义请求头将随地址变更自动清除，防止旧令牌跨地址复用。",
                        ));
                    } else if update.had_balance_spec {
                        notes.push(t.tr(
                            "Existing balance endpoint configuration will be cleared on address change.",
                            "已有余额接口配置将随地址变更自动清除。",
                        ));
                    }
                }
                if notes.is_empty() {
                    t.tr(
                        "Updates endpoint configuration on the local host without auto-probing.",
                        "将更新本机宿主中的接口配置，不会自动发起探测。",
                    )
                    .to_owned()
                } else {
                    notes.join(" ")
                }
            } else {
                t.tr(
                    "Updates metadata on the local host while keeping existing endpoints and stored credentials unchanged.",
                    "仅更新本机宿主中的服务商元信息，保留现有地址与已存凭据不变。",
                )
                .to_owned()
            };
            (heading, summary, warning, false)
        }
        Mutation::SetKey { .. } => {
            let p = provider?;
            let host = destination_label(t, p);
            let heading = if p.key_configured {
                if t.zh {
                    format!("确认替换「{}」的 API 密钥", p.name)
                } else {
                    format!("Confirm replacing API key for \"{}\"", p.name)
                }
            } else if t.zh {
                format!("确认为「{}」保存 API 密钥", p.name)
            } else {
                format!("Confirm saving API key for \"{}\"", p.name)
            };
            let summary = if t.zh {
                format!(
                    "目标主机：{host} · 鉴权：{}",
                    auth_kind_label(t, p.auth_kind)
                )
            } else {
                format!(
                    "Target host: {host} · Auth: {}",
                    auth_kind_label(t, p.auth_kind)
                )
            };
            let warning = t
                .tr(
                    "Sends the masked API key once over the private host pipe and clears the input immediately. Replacing an existing key without changing the address never clears the old key beforehand.",
                    "单向掩码密钥仅通过私有管道提交一次并立即清空输入框。未变更地址的纯替换流程不会先清空旧密钥。",
                )
                .to_owned();
            (heading, summary, warning, false)
        }
        Mutation::ClearKey { .. } => {
            let p = provider?;
            let host = destination_label(t, p);
            let heading = if t.zh {
                format!("确认清除「{}」的已存密钥", p.name)
            } else {
                format!("Confirm clearing stored API key for \"{}\"", p.name)
            };
            let summary = if t.zh {
                format!("目标主机：{host}")
            } else {
                format!("Target host: {host}")
            };
            let warning = t
                .tr(
                    "Removes the stored credential from the local host. Requests to endpoints that require authentication will fail until a new key is set.",
                    "将从本机宿主中移除已存储的密钥。若上游接口需要鉴权，重新设置密钥前请求将失败。",
                )
                .to_owned();
            (heading, summary, warning, true)
        }
        Mutation::ToggleModel {
            model_id, enabled, ..
        } => {
            let p = provider?;
            let heading = if *enabled {
                if t.zh {
                    format!("确认在「{}」中启用模型 {model_id}", p.name)
                } else {
                    format!("Confirm enabling model {model_id} on \"{}\"", p.name)
                }
            } else if t.zh {
                format!("确认在「{}」中停用模型 {model_id}", p.name)
            } else {
                format!("Confirm disabling model {model_id} on \"{}\"", p.name)
            };
            let summary = if t.zh {
                format!("服务商：{} · 模型：{model_id}", p.name)
            } else {
                format!("Provider: {} · Model: {model_id}", p.name)
            };
            let warning = if *enabled {
                t.tr(
                    "This model will appear in session model menus for compatible bound agents.",
                    "启用后，该模型会出现在已绑定兼容智能体的模型菜单中。",
                )
                .to_owned()
            } else {
                t.tr(
                    "Hides this model from session model menus. Models referenced by active bindings or defaults remain protected.",
                    "停用后将从会话模型菜单中隐藏；已被默认或绑定引用的模型受保护。",
                )
                .to_owned()
            };
            (heading, summary, warning, false)
        }
        Mutation::UpsertModel(upsert) => {
            let p = provider?;
            let heading = if upsert.is_edit {
                if t.zh {
                    format!("确认保存「{}」模型 {} 的修改", p.name, upsert.model.id)
                } else {
                    format!(
                        "Confirm updating model {} on \"{}\"",
                        upsert.model.id, p.name
                    )
                }
            } else if t.zh {
                format!("确认为「{}」添加模型 {}", p.name, upsert.model.id)
            } else {
                format!("Confirm adding model {} to \"{}\"", upsert.model.id, p.name)
            };
            let ctx_text = upsert
                .model
                .context_window
                .map(format_context_tokens)
                .unwrap_or_else(|| t.tr("auto", "默认").to_owned());
            let summary = if t.zh {
                format!(
                    "模型 ID：{} · 上下文：{ctx_text} · {}",
                    upsert.model.id,
                    if upsert.model.enabled {
                        "已启用"
                    } else {
                        "未启用"
                    }
                )
            } else {
                format!(
                    "Model ID: {} · Context: {ctx_text} · {}",
                    upsert.model.id,
                    if upsert.model.enabled {
                        "Enabled"
                    } else {
                        "Disabled"
                    }
                )
            };
            let warning = t
                .tr(
                    "Updates the provider’s model catalog on the local host without changing active agent defaults.",
                    "将更新本机宿主中该服务商的模型列表，不会更改当前智能体默认路由。",
                )
                .to_owned();
            (heading, summary, warning, false)
        }
        Mutation::RemoveModel { model_id, .. } => {
            let p = provider?;
            let heading = if t.zh {
                format!("确认从「{}」移除模型 {model_id}", p.name)
            } else {
                format!("Confirm removing model {model_id} from \"{}\"", p.name)
            };
            let summary = if t.zh {
                format!("服务商：{} · 模型：{model_id}", p.name)
            } else {
                format!("Provider: {} · Model: {model_id}", p.name)
            };
            let warning = t
                .tr(
                    "Removes this model entry from the local host provider configuration. You can add or sync it again later.",
                    "将从本机宿主的服务商配置中移除此模型条目，后续仍可手动添加或同步恢复。",
                )
                .to_owned();
            (heading, summary, warning, true)
        }
        Mutation::RemoveProvider { .. } => {
            let p = provider?;
            let host = destination_label(t, p);
            let heading = if t.zh {
                format!("确认移除模型 API「{}」", p.name)
            } else {
                format!("Confirm removing model provider \"{}\"", p.name)
            };
            let summary = if t.zh {
                format!("目标主机：{host} · 模型 {} 个", p.total_model_count)
            } else {
                format!("Target host: {host} · {} models", p.total_model_count)
            };
            let warning = t
                .tr(
                    "Permanently removes this provider and any stored API key for it from the local host.",
                    "将从本机宿主中永久移除该服务商及其已存储的 API 密钥。",
                )
                .to_owned();
            (heading, summary, warning, true)
        }
    };

    let confirm_btn = if destructive {
        let destructive_label = match mutation {
            Mutation::Unbind { .. } => t.tr("Confirm unbind", "确认解绑"),
            Mutation::ClearKey { .. } => t.tr("Confirm clear key", "确认清除密钥"),
            Mutation::RemoveModel { .. } => t.tr("Confirm remove model", "确认移除模型"),
            Mutation::RemoveProvider { .. } => t.tr("Confirm remove", "确认移除"),
            _ => t.tr("Confirm", "确认"),
        };
        danger_btn(
            t,
            "live-providers-confirm-mutation",
            destructive_label,
            true,
            cx,
            |this, window, cx| this.confirm_provider_mutation(window, cx),
        )
    } else {
        primary_btn(
            t,
            "live-providers-confirm-mutation",
            t.tr("Confirm change", "确认更改"),
            Some("CheckmarkCircle02Icon"),
            cx,
            |this, window, cx| this.confirm_provider_mutation(window, cx),
        )
    };

    let actions = row()
        .gap(px(8.))
        .flex_wrap()
        .child(ghost_btn(
            t,
            "live-providers-cancel-mutation",
            t.tr("Cancel", "取消"),
            cx,
            |this, window, cx| this.cancel_provider_mutation(window, cx),
        ))
        .child(confirm_btn);

    let body = col()
        .flex_1()
        .min_w_0()
        .gap(px(4.))
        .child(
            row()
                .gap(px(6.))
                .child(icon("Shield01Icon", 15., t.c("settings-warn-ink")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(t.ui))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-strong"))
                        .child(SharedString::from(heading)),
                ),
        )
        .child(
            div()
                .font_family("JetBrains Mono")
                .text_size(px(t.ui - 1.5))
                .text_color(t.c("shell-ink"))
                .child(SharedString::from(summary)),
        )
        .child(
            div()
                .text_size(px(t.ui - 1.))
                .line_height(px(17.))
                .text_color(t.c("settings-warn-ink"))
                .child(SharedString::from(warning)),
        );

    let container = if narrow {
        col().gap(px(10.)).child(body).child(actions)
    } else {
        row()
            .gap(px(16.))
            .justify_between()
            .items_start()
            .child(body)
            .child(div().flex_shrink_0().child(actions))
    };

    Some(
        div()
            .mt(px(16.))
            .p(px(14.))
            .rounded(px(12.))
            .bg(t.c("settings-warn-bg"))
            .border_1()
            .border_color(t.c("border-default"))
            .child(container),
    )
}

struct ModelRowCtx<'a> {
    provider_idx: usize,
    model_idx: usize,
    provider: &'a ProviderItem,
    model: &'a ProviderModel,
    protected_by: &'a [&'a str],
    provider_bound: bool,
}

fn render_model_row(view: ViewCtx, row_ctx: ModelRowCtx<'_>, cx: &mut Context<Workbench>) -> Div {
    let t = view.t;
    let ModelRowCtx {
        provider_idx,
        model_idx,
        provider,
        model,
        protected_by,
        provider_bound,
    } = row_ctx;
    let first = model_idx == 0;
    let display_name = model.name.as_deref().unwrap_or(&model.id);
    let mut tags = row().gap(px(6.)).flex_wrap();
    if model.missing_upstream {
        tags = tags.child(status_pill(
            t,
            PillTone::Warning,
            t.tr("Missing upstream", "上游缺失"),
        ));
    } else if model.enabled {
        tags = tags.child(status_pill(t, PillTone::Success, t.tr("Enabled", "已启用")));
    } else {
        tags = tags.child(status_pill(
            t,
            PillTone::Neutral,
            t.tr("Disabled", "未启用"),
        ));
    }
    if !protected_by.is_empty() {
        tags = tags.child(status_pill(
            t,
            PillTone::Warning,
            t.tr("Protected", "受保护"),
        ));
    }
    if model.recommended {
        tags = tags.child(status_pill(
            t,
            PillTone::Accent,
            t.tr("Recommended", "推荐"),
        ));
    }
    if model.reasoning == Some(true) {
        tags = tags.child(status_pill(t, PillTone::Neutral, t.tr("Reasoning", "推理")));
    }

    let mut meta_parts = vec![model_source_label(t, model.source).to_owned()];
    if let Some(ctx) = model.context_window {
        meta_parts.push(format_context_tokens(ctx));
    }
    if !model.protocols.is_empty() {
        meta_parts.push(
            model
                .protocols
                .iter()
                .map(|p| p.short_label())
                .collect::<Vec<_>>()
                .join("/"),
        );
    }

    let mut right = row().gap(px(6.)).flex_wrap().child(tags);
    if !provider.is_read_only() && !view.busy {
        let key = provider_idx * 512 + model_idx;
        let can_toggle = !model.enabled || protected_by.is_empty();
        let toggle_pid = provider.id.clone();
        let toggle_mid = model.id.clone();
        let next_enabled = !model.enabled;
        right = right.child(switch_btn(
            t,
            ("live-model-toggle", key),
            model.enabled,
            !can_toggle,
            cx,
            move |this, _, cx| {
                this.stage_provider_mutation(
                    Mutation::ToggleModel {
                        provider_id: toggle_pid.clone(),
                        model_id: toggle_mid.clone(),
                        enabled: next_enabled,
                    },
                    cx,
                );
            },
        ));

        let edit_pid = provider.id.clone();
        let edit_mid = model.id.clone();
        right = right.child(ghost_btn(
            t,
            ("live-model-edit", key),
            t.tr("Edit", "编辑"),
            cx,
            move |this, window, cx| {
                this.open_model_editor(edit_pid.clone(), Some(edit_mid.clone()), window, cx);
            },
        ));

        let can_remove = protected_by.is_empty() && (!provider_bound || provider.models.len() > 1);
        if can_remove {
            let rm_pid = provider.id.clone();
            let rm_mid = model.id.clone();
            right = right.child(ghost_btn(
                t,
                ("live-model-remove", key),
                t.tr("Remove", "移除"),
                cx,
                move |this, _, cx| {
                    this.stage_provider_mutation(
                        Mutation::RemoveModel {
                            provider_id: rm_pid.clone(),
                            model_id: rm_mid.clone(),
                        },
                        cx,
                    );
                },
            ));
        }
    }

    let info = col()
        .flex_1()
        .min_w_0()
        .gap(px(2.))
        .child(
            div()
                .text_size(px(t.ui - 0.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-ink"))
                .truncate()
                .child(SharedString::from(display_name.to_owned())),
        )
        .child(
            div()
                .font_family("JetBrains Mono")
                .text_size(px(t.ui - 2.))
                .text_color(t.c("shell-muted"))
                .truncate()
                .child(SharedString::from(format!(
                    "{} · {}",
                    model.id,
                    meta_parts.join(" · ")
                ))),
        );

    if view.narrow {
        col()
            .py(px(8.))
            .px(px(12.))
            .gap(px(6.))
            .when(!first, |el| {
                el.border_t_1().border_color(t.c("border-subtle"))
            })
            .child(info)
            .child(right)
    } else {
        row()
            .py(px(8.))
            .px(px(12.))
            .gap(px(10.))
            .justify_between()
            .when(!first, |el| {
                el.border_t_1().border_color(t.c("border-subtle"))
            })
            .child(info)
            .child(div().flex_shrink_0().child(right))
    }
}

fn render_sync_preview_panel(
    view: ViewCtx,
    provider: &ProviderItem,
    preview: &ModelSyncPreview,
    selection: Option<&SyncSelection>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = view.t;
    let selected_add = selection
        .filter(|s| s.sync_token == preview.sync_token)
        .map_or(&[][..], |s| s.add_ids.as_slice());
    let selected_remove = selection
        .filter(|s| s.sync_token == preview.sync_token)
        .map_or(&[][..], |s| s.remove_ids.as_slice());

    let summary_line = if t.zh {
        format!(
            "上游共 {} 个 · 新增 {} · 失效 {} · 保留 {}",
            preview.upstream_count,
            preview.added.len(),
            preview.missing.len(),
            preview.unchanged_count
        )
    } else {
        format!(
            "Upstream {} · +{} added · -{} missing · {} unchanged",
            preview.upstream_count,
            preview.added.len(),
            preview.missing.len(),
            preview.unchanged_count
        )
    };

    let mut panel = col()
        .p(px(12.))
        .gap(px(8.))
        .rounded(px(9.))
        .bg(t.c("shell-card"))
        .border_1()
        .border_color(t.c("border-default"))
        .child(
            row()
                .justify_between()
                .gap(px(8.))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(t.ui - 0.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("shell-strong"))
                                .child(t.tr("Model sync preview", "模型同步预览")),
                        )
                        .child(
                            div()
                                .font_family("JetBrains Mono")
                                .text_size(px(t.ui - 2.))
                                .text_color(t.c("shell-muted"))
                                .child(SharedString::from(summary_line)),
                        ),
                )
                .child(ghost_btn(
                    t,
                    "live-sync-dismiss",
                    t.tr("Dismiss", "关闭"),
                    cx,
                    |this, _, cx| this.dismiss_live_sync_preview(cx),
                )),
        );

    if !preview.added.is_empty() {
        let mut list = col()
            .rounded(px(7.))
            .border_1()
            .border_color(t.c("border-subtle"))
            .overflow_hidden();
        for (idx, item) in preview.added.iter().take(MAX_VISIBLE_SYNC_ROWS).enumerate() {
            let compatible = item.protocols.is_empty()
                || item
                    .protocols
                    .iter()
                    .any(|proto| provider.protocols.contains(proto));
            let checked = compatible && selected_add.iter().any(|id| id == &item.id);
            let title = item.name.as_deref().unwrap_or(&item.id);
            let mut meta = vec![item.id.clone()];
            if let Some(ctx) = item.context_window {
                meta.push(format_context_tokens(ctx));
            }
            if !item.protocols.is_empty() {
                meta.push(
                    item.protocols
                        .iter()
                        .map(|p| p.short_label())
                        .collect::<Vec<_>>()
                        .join("/"),
                );
            }
            let mut badges = row().gap(px(6.)).flex_wrap();
            if item.reasoning == Some(true) {
                badges = badges.child(status_pill(t, PillTone::Neutral, t.tr("Reasoning", "推理")));
            }
            badges = badges.child(if !compatible {
                status_pill(
                    t,
                    PillTone::Warning,
                    t.tr("Protocol unsupported", "协议不兼容"),
                )
            } else if checked {
                status_pill(t, PillTone::Success, t.tr("Add", "新增"))
            } else {
                status_pill(t, PillTone::Neutral, t.tr("Skip", "跳过"))
            });

            let row_content = row()
                .flex_1()
                .min_w_0()
                .gap(px(8.))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(t.ui - 0.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("shell-ink"))
                                .truncate()
                                .child(SharedString::from(title.to_owned())),
                        )
                        .child(
                            div()
                                .font_family("JetBrains Mono")
                                .text_size(px(t.ui - 2.))
                                .text_color(t.c("shell-muted"))
                                .truncate()
                                .child(SharedString::from(meta.join(" · "))),
                        ),
                )
                .child(div().flex_shrink_0().child(badges));

            if compatible && !view.busy {
                let model_id = item.id.clone();
                list = list.child(
                    row()
                        .id(("live-sync-add", idx))
                        .role(gpui::Role::Button)
                        .aria_label(SharedString::from(item.id.clone()))
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(move |s| {
                            s.shadow(vec![
                                BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color"))
                                    .spread_radius(px(1.5))
                                    .inset(),
                            ])
                        })
                        .cursor_pointer()
                        .px(px(10.))
                        .py(px(7.))
                        .gap(px(8.))
                        .when(idx > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .hover(|s| s.bg(t.c("shell-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_live_sync_add_model(model_id.clone(), cx);
                        }))
                        .child(if checked {
                            icon("Tick02Icon", 14., t.c("control-on")).into_any_element()
                        } else {
                            div().size(px(14.)).into_any_element()
                        })
                        .child(row_content),
                );
            } else {
                list = list.child(
                    row()
                        .px(px(10.))
                        .py(px(7.))
                        .gap(px(8.))
                        .when(idx > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .child(div().size(px(14.)))
                        .child(row_content),
                );
            }
        }
        panel = panel.child(list);
    }

    if !preview.missing.is_empty() {
        let mut list = col()
            .rounded(px(7.))
            .border_1()
            .border_color(t.c("border-subtle"))
            .overflow_hidden();
        for (idx, item) in preview
            .missing
            .iter()
            .take(MAX_VISIBLE_SYNC_ROWS)
            .enumerate()
        {
            let protected = !item.protected_by.is_empty();
            let checked = !protected && selected_remove.iter().any(|id| id == &item.id);
            let sub = if protected {
                if t.zh {
                    format!("受默认/绑定保护：{}", item.protected_by.join("、"))
                } else {
                    format!(
                        "Protected by binding/default: {}",
                        item.protected_by.join(", ")
                    )
                }
            } else {
                t.tr("No longer listed upstream", "上游模型列表已不再包含")
                    .to_owned()
            };
            let badge = if protected {
                status_pill(t, PillTone::Warning, t.tr("Protected", "受保护"))
            } else if checked {
                status_pill(t, PillTone::Warning, t.tr("Remove", "移除"))
            } else {
                status_pill(t, PillTone::Neutral, t.tr("Keep", "保留"))
            };
            let row_content = row()
                .flex_1()
                .min_w_0()
                .gap(px(8.))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .font_family("JetBrains Mono")
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("shell-ink"))
                                .truncate()
                                .child(SharedString::from(item.id.clone())),
                        )
                        .child(
                            div()
                                .text_size(px(t.ui - 1.5))
                                .text_color(if protected {
                                    t.c("settings-warn-ink")
                                } else {
                                    t.c("shell-muted")
                                })
                                .truncate()
                                .child(SharedString::from(sub)),
                        ),
                )
                .child(div().flex_shrink_0().child(badge));

            if !protected && !view.busy {
                let model_id = item.id.clone();
                list = list.child(
                    row()
                        .id(("live-sync-remove", idx))
                        .role(gpui::Role::Button)
                        .aria_label(SharedString::from(item.id.clone()))
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(move |s| {
                            s.shadow(vec![
                                BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color"))
                                    .spread_radius(px(1.5))
                                    .inset(),
                            ])
                        })
                        .cursor_pointer()
                        .px(px(10.))
                        .py(px(7.))
                        .gap(px(8.))
                        .when(idx > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .hover(|s| s.bg(t.c("shell-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_live_sync_remove_model(model_id.clone(), cx);
                        }))
                        .child(if checked {
                            icon("Tick02Icon", 14., t.c("settings-warn-ink")).into_any_element()
                        } else {
                            div().size(px(14.)).into_any_element()
                        })
                        .child(row_content),
                );
            } else {
                list = list.child(
                    row()
                        .px(px(10.))
                        .py(px(7.))
                        .gap(px(8.))
                        .when(idx > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .child(icon("Shield01Icon", 14., t.c("settings-warn-ink")))
                        .child(row_content),
                );
            }
        }
        panel = panel.child(list);
    }

    if preview.unchanged_count > 0 {
        let sample = preview.unchanged_sample.join(", ");
        let line = if sample.is_empty() {
            if t.zh {
                format!("保留未变：{} 个模型", preview.unchanged_count)
            } else {
                format!("Unchanged: {} models", preview.unchanged_count)
            }
        } else if t.zh {
            format!("保留未变（{}）：{sample}", preview.unchanged_count)
        } else {
            format!("Unchanged ({}): {sample}", preview.unchanged_count)
        };
        panel = panel.child(
            div()
                .text_size(px(t.ui - 1.5))
                .text_color(t.c("shell-muted"))
                .truncate()
                .child(SharedString::from(line)),
        );
    }

    let has_selection = !selected_add.is_empty() || !selected_remove.is_empty();
    let footer_text = if preview.added.is_empty() && preview.missing.is_empty() {
        t.tr(
            "Model list is already up to date.",
            "模型列表已是最新，无需应用。",
        )
        .to_owned()
    } else if t.zh {
        format!(
            "已选：新增 {} 个 · 移除 {} 个",
            selected_add.len(),
            selected_remove.len()
        )
    } else {
        format!(
            "Selected: +{} add · -{} remove",
            selected_add.len(),
            selected_remove.len()
        )
    };
    let apply_btn = (!view.busy && has_selection).then(|| {
        let provider_id = provider.id.clone();
        let sync_token = preview.sync_token.clone();
        let add_ids = selected_add.to_vec();
        let remove_ids = selected_remove.to_vec();
        primary_btn(
            t,
            "live-sync-apply",
            t.tr("Apply selected", "应用选中项"),
            Some("CheckmarkCircle02Icon"),
            cx,
            move |this, _, cx| {
                this.stage_provider_mutation(
                    Mutation::ApplyModelSync(Box::new(ApplySyncMutation {
                        provider_id: provider_id.clone(),
                        sync_token: sync_token.clone(),
                        add_ids: add_ids.clone(),
                        remove_ids: remove_ids.clone(),
                    })),
                    cx,
                );
            },
        )
    });

    panel.child(
        row()
            .justify_between()
            .gap(px(8.))
            .flex_wrap()
            .child(
                div()
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(footer_text)),
            )
            .when_some(apply_btn, |el, btn| el.child(btn)),
    )
}

fn render_provider_detail(
    view: ViewCtx,
    provider_idx: usize,
    snapshot: &Snapshot,
    ui: LibraryUi<'_>,
    cx: &mut Context<Workbench>,
) -> Div {
    let provider = &snapshot.providers[provider_idx];
    let filter = ui.filter;
    let t = view.t;
    let narrow = view.narrow;
    let mut detail = col()
        .px(px(16.))
        .py(px(12.))
        .gap(px(10.))
        .bg(t.c("bg-subtle"))
        .border_t_1()
        .border_color(t.c("border-subtle"));

    let mut meta_pills = row()
        .gap(px(6.))
        .flex_wrap()
        .child(status_pill(
            t,
            PillTone::Neutral,
            provider_kind_label(t, provider.kind),
        ))
        .child(status_pill(
            t,
            PillTone::Neutral,
            auth_kind_label(t, provider.auth_kind),
        ))
        .child(status_pill(
            t,
            if provider.key_configured {
                PillTone::Success
            } else {
                PillTone::Neutral
            },
            if provider.key_configured {
                t.tr("Key configured", "已配置密钥")
            } else {
                t.tr("No key stored", "未存储密钥")
            },
        ));
    if provider.is_read_only() {
        meta_pills = meta_pills.child(status_pill(
            t,
            PillTone::Warning,
            t.tr("Read-only (plugin)", "只读（插件托管）"),
        ));
    }
    if let Some(ms) = provider.latency_ms {
        meta_pills = meta_pills.child(status_pill(t, PillTone::Neutral, &format!("{ms} ms")));
    }
    if let Some(balance) = &provider.balance {
        meta_pills = meta_pills.child(status_pill(
            t,
            PillTone::Neutral,
            &format_balance(t, balance),
        ));
    }
    let bound_agents = snapshot.provider_bound_agents(&provider.id);
    let detail_actions = (!view.busy).then(|| {
        let mut btns = row().gap(px(6.)).flex_wrap();
        if !provider.is_read_only() {
            let edit_id = provider.id.clone();
            btns = btns.child(secondary_btn(
                t,
                ("live-provider-edit", provider_idx),
                t.tr("Edit", "编辑"),
                Some("PencilEdit02Icon"),
                cx,
                move |this, window, cx| {
                    this.open_edit_provider_editor(edit_id.clone(), window, cx);
                },
            ));
            if !view.preview {
                let key_id = provider.id.clone();
                btns = btns.child(secondary_btn(
                    t,
                    ("live-provider-key", provider_idx),
                    if provider.key_configured {
                        t.tr("Replace key", "替换密钥")
                    } else {
                        t.tr("Set key", "设置密钥")
                    },
                    Some("SquareLock02Icon"),
                    cx,
                    move |this, window, cx| {
                        this.open_key_editor(key_id.clone(), window, cx);
                    },
                ));
                if provider.key_configured {
                    let clear_id = provider.id.clone();
                    btns = btns.child(ghost_btn(
                        t,
                        ("live-provider-clear-key", provider_idx),
                        t.tr("Clear key", "清除密钥"),
                        cx,
                        move |this, _, cx| {
                            this.stage_provider_mutation(
                                Mutation::ClearKey {
                                    provider_id: clear_id.clone(),
                                },
                                cx,
                            );
                        },
                    ));
                }
            }
        }
        if view.preview {
            return btns;
        }
        if !provider.protocols.is_empty() {
            let sync_id = provider.id.clone();
            btns = btns.child(secondary_btn(
                t,
                ("live-provider-sync", provider_idx),
                t.tr("Sync models", "同步模型"),
                Some("ArrowUpDownIcon"),
                cx,
                move |this, _, cx| {
                    this.stage_provider_mutation(
                        Mutation::SyncModels {
                            provider_id: sync_id.clone(),
                        },
                        cx,
                    );
                },
            ));
        }
        let probe_id = provider.id.clone();
        btns.child(secondary_btn(
            t,
            ("live-provider-probe", provider_idx),
            t.tr("Refresh status & models", "刷新状态与模型"),
            Some("RefreshIcon"),
            cx,
            move |this, _, cx| {
                this.stage_provider_mutation(
                    Mutation::ProbeProvider {
                        provider_id: probe_id.clone(),
                    },
                    cx,
                );
            },
        ))
    });
    let meta_header = if narrow {
        col()
            .gap(px(8.))
            .child(meta_pills)
            .when_some(detail_actions, |el, btns| el.child(btns))
    } else {
        row()
            .justify_between()
            .gap(px(12.))
            .child(div().flex_1().min_w_0().child(meta_pills))
            .when_some(detail_actions, |el, btns| {
                el.child(div().flex_shrink_0().child(btns))
            })
    };
    detail = detail.child(meta_header);

    if let Some(preview) = snapshot.sync_preview.as_ref()
        && preview.provider_id == provider.id
        && ui.dismissed_sync_token != Some(preview.sync_token.as_str())
    {
        detail = detail.child(render_sync_preview_panel(
            view,
            provider,
            preview,
            ui.sync_selection,
            cx,
        ));
    }

    if let Some(err_kind) = provider.error_kind {
        detail = detail.child(
            row()
                .gap(px(6.))
                .px(px(10.))
                .py(px(8.))
                .rounded(px(8.))
                .bg(t.c("settings-warn-bg"))
                .child(icon("Alert02Icon", 14., t.c("settings-warn-ink")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("settings-warn-ink"))
                        .child(error_kind_hint(t, err_kind)),
                ),
        );
    }

    if !provider.protocol_statuses.is_empty() {
        let mut probe_row = row().gap(px(8.)).flex_wrap();
        for probe in &provider.protocol_statuses {
            let latency = probe
                .latency_ms
                .map(|ms| format!(" · {ms} ms"))
                .unwrap_or_default();
            probe_row = probe_row.child(
                row()
                    .gap(px(6.))
                    .px(px(8.))
                    .py(px(4.))
                    .rounded(px(7.))
                    .bg(t.c("shell-card"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("shell-ink"))
                            .child(SharedString::from(format!(
                                "{}{latency}",
                                probe.protocol.short_label()
                            ))),
                    )
                    .child(probe_status_badge(t, probe.status)),
            );
        }
        detail = detail.child(probe_row);
    }

    let filter_bar = segmented(
        t,
        "live-provider-model-filter",
        filter,
        &[
            (ModelFilter::Enabled, t.tr("Enabled", "已启用")),
            (ModelFilter::All, t.tr("All", "全部")),
        ],
        cx,
        |this, next, _, cx| this.set_live_provider_model_filter(next, cx),
    );
    let models_title = if t.zh {
        format!(
            "可用模型（已启用 {} / 共 {}）",
            provider.enabled_model_count, provider.total_model_count
        )
    } else {
        format!(
            "Available models ({} enabled / {} total)",
            provider.enabled_model_count, provider.total_model_count
        )
    };
    let add_model_btn = (!provider.is_read_only() && !view.busy).then(|| {
        let pid = provider.id.clone();
        secondary_btn(
            t,
            ("live-provider-add-model", provider_idx),
            t.tr("Add model", "添加模型"),
            Some("Add01Icon"),
            cx,
            move |this, window, cx| {
                this.open_model_editor(pid.clone(), None, window, cx);
            },
        )
    });
    let models_controls = row()
        .gap(px(8.))
        .flex_wrap()
        .child(filter_bar)
        .when_some(add_model_btn, |el, btn| el.child(btn));
    let models_head = if narrow {
        col()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(t.ui - 0.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-strong"))
                    .child(SharedString::from(models_title)),
            )
            .child(models_controls)
    } else {
        row()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(t.ui - 0.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-strong"))
                    .child(SharedString::from(models_title)),
            )
            .child(models_controls)
    };
    detail = detail.child(models_head);

    let filtered: Vec<&ProviderModel> = provider
        .models
        .iter()
        .filter(|m| match filter {
            ModelFilter::Enabled => m.enabled && !m.missing_upstream,
            ModelFilter::All => true,
        })
        .collect();

    if filtered.is_empty() {
        detail = detail.child(
            div()
                .px(px(12.))
                .py(px(10.))
                .rounded(px(8.))
                .bg(t.c("shell-card"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .text_size(px(t.ui - 1.))
                .text_color(t.c("shell-muted"))
                .child(match filter {
                    ModelFilter::Enabled => t.tr(
                        "No enabled models for this provider.",
                        "此服务商暂无已启用的模型。",
                    ),
                    ModelFilter::All => t.tr(
                        "No models reported for this provider yet.",
                        "此服务商暂未列出可用模型。",
                    ),
                }),
        );
    } else {
        let mut list = col()
            .rounded(px(8.))
            .bg(t.c("shell-card"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .overflow_hidden();
        for (idx, model) in filtered.iter().take(MAX_VISIBLE_MODELS).enumerate() {
            let protected_by = snapshot.model_protected_by(&provider.id, &model.id);
            list = list.child(render_model_row(
                view,
                ModelRowCtx {
                    provider_idx,
                    model_idx: idx,
                    provider,
                    model,
                    protected_by: &protected_by,
                    provider_bound: !bound_agents.is_empty(),
                },
                cx,
            ));
        }
        if filtered.len() > MAX_VISIBLE_MODELS {
            let rest = filtered.len() - MAX_VISIBLE_MODELS;
            let more_text = if t.zh {
                format!("其余 {rest} 个模型已折叠")
            } else {
                format!("{rest} more models omitted")
            };
            list = list.child(
                div()
                    .px(px(12.))
                    .py(px(8.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(more_text)),
            );
        }
        detail = detail.child(list);
    }

    if !provider.is_read_only() && !view.busy {
        let remove_row = if bound_agents.is_empty() {
            let rm_pid = provider.id.clone();
            row().justify_end().pt(px(4.)).child(danger_btn(
                t,
                ("live-provider-remove", provider_idx),
                t.tr("Remove provider", "移除服务商"),
                false,
                cx,
                move |this, _, cx| {
                    this.stage_provider_mutation(
                        Mutation::RemoveProvider {
                            provider_id: rm_pid.clone(),
                        },
                        cx,
                    );
                },
            ))
        } else {
            let agents_list = bound_agents.join(if t.zh { "、" } else { ", " });
            let hint = if t.zh {
                format!("已绑定智能体（{agents_list}），请先在下方解绑后再移除服务商。")
            } else {
                format!("Bound to {agents_list}. Unbind below before removing this provider.")
            };
            row()
                .pt(px(4.))
                .gap(px(6.))
                .child(icon("Shield01Icon", 13., t.c("shell-muted")))
                .child(
                    div()
                        .text_size(px(t.ui - 1.5))
                        .text_color(t.c("shell-muted"))
                        .child(SharedString::from(hint)),
                )
        };
        detail = detail.child(remove_row);
    }

    detail
}

fn render_providers_library(
    view: ViewCtx,
    snapshot: &Snapshot,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = view.t;
    let status_width = if view.narrow { 78. } else { 112. };
    let model_width = if view.narrow { 54. } else { 72. };
    let columns = |element: Div| {
        element
            .pl(px(12.))
            .pr(px(10.))
            .gap(px(if view.narrow { 6. } else { 12. }))
    };
    let head = columns(row().min_h(px(30.)))
        .text_size(px(t.ui - 1.5))
        .text_color(t.c("shell-muted"))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(t.setting("providers.list.colProvider")),
        )
        .child(
            div()
                .w(px(status_width))
                .child(t.setting("providers.list.colStatus")),
        )
        .child(
            div()
                .w(px(model_width))
                .child(t.setting("providers.list.colModels")),
        )
        .when(!view.narrow, |el| {
            el.child(
                div()
                    .w(px(100.))
                    .child(t.setting("providers.list.colBalance")),
            )
        })
        .child(div().w(px(14.)));
    let mut table = card(t, false).child(head);
    for (idx, provider) in snapshot.providers.iter().enumerate() {
        let id = provider.id.clone();
        let count = format!(
            "{}/{}",
            provider.enabled_model_count, provider.total_model_count
        );
        let balance = provider.balance.as_ref().map_or_else(
            || t.setting("providers.list.noBalance").to_owned(),
            |value| format_balance(t, value),
        );
        let mut status = row()
            .w(px(status_width))
            .gap(px(4.))
            .flex_wrap()
            .child(provider_status_badge(t, provider));
        if !view.busy
            && !provider.is_read_only()
            && matches!(
                provider.status,
                ConnectionState::AuthError | ConnectionState::Error | ConnectionState::Unreachable
            )
        {
            let target = provider.id.clone();
            let key = provider.status == ConnectionState::AuthError;
            let label = if key {
                t.setting("providers.list.actionChangeKey")
            } else {
                t.setting("providers.list.actionRetry")
            };
            status = status.child(
                div()
                    .id(("provider-row-action", idx))
                    .role(gpui::Role::Button)
                    .focusable()
                    .tab_stop(true)
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("control-on"))
                    .cursor_pointer()
                    .child(label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        if key {
                            this.open_key_editor(target.clone(), window, cx);
                        } else {
                            this.stage_provider_mutation(
                                Mutation::ProbeProvider {
                                    provider_id: target.clone(),
                                },
                                cx,
                            );
                        }
                    })),
            );
        }
        table = table.child(
            columns(row().min_h(px(40.)))
                .id(("live-provider-row", idx))
                .focusable()
                .tab_stop(true)
                .role(gpui::Role::Button)
                .aria_label(provider.name.clone())
                .cursor_pointer()
                .hover(|s| s.bg(t.c("shell-hover")))
                .focus_visible(|s| s.bg(t.c("shell-select")))
                .border_t(px(0.5))
                .border_color(t.c("border-subtle"))
                .text_size(px(t.ui - 1.))
                .text_color(t.c("shell-muted"))
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .gap(px(8.))
                        .child(catalog::mark(
                            t,
                            provider.icon.as_deref().unwrap_or(&provider.id),
                            provider.is_local,
                            18.,
                        ))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(t.ui))
                                .text_color(t.c("shell-ink"))
                                .child(provider.name.clone()),
                        )
                        .when(provider.is_local && !view.narrow, |el| {
                            el.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(t.ui - 1.5))
                                    .child(t.setting("providers.list.localInline")),
                            )
                        }),
                )
                .child(status)
                .child(div().w(px(model_width)).child(count))
                .when(!view.narrow, |el| {
                    el.child(div().w(px(100.)).truncate().child(balance))
                })
                .child(icon("ArrowRight01Icon", 14., t.c("shell-faint")))
                .on_click(
                    cx.listener(move |this, _, _, cx| this.select_live_provider(id.clone(), cx)),
                ),
        );
    }
    table
}

fn render_discovered_section(
    view: ViewCtx,
    snapshot: &Snapshot,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = view.t;
    let mut items = col().gap(px(4.));
    if !snapshot.discovered_checked && !view.busy {
        items = items.child(row().child(ghost_btn(
            t,
            "provider-scan",
            t.tr("Scan agent configs", "扫描已有智能体配置"),
            cx,
            |this, _, cx| this.discover_live_providers(cx),
        )));
    }
    for (i, candidate) in snapshot.discovered.iter().enumerate() {
        if candidate.matched_provider_id.is_some() {
            continue;
        }
        let id = candidate.opaque_id.clone();
        let lead = t
            .setting("providers.discovered.stripLead")
            .replace("{{agents}}", &candidate.agent_name);
        let count = t
            .setting("providers.discovered.stripCount")
            .replace("{{names}}", &candidate.display_name)
            .replace("{{count}}", "1");
        items = items.child(
            row()
                .gap(px(8.))
                .min_h(px(34.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-muted"))
                        .child(format!(
                            "{lead} {count} {}",
                            t.setting("providers.discovered.stripTail")
                        )),
                )
                .when(!view.busy, |d| {
                    d.child(secondary_btn(
                        t,
                        ("provider-import", i),
                        t.setting("providers.discovered.importButton"),
                        None,
                        cx,
                        move |this, _, cx| {
                            this.stage_provider_mutation(
                                Mutation::ImportDiscovered {
                                    opaque_id: id.clone(),
                                },
                                cx,
                            )
                        },
                    ))
                }),
        );
    }
    items
}

fn official_row(
    t: Theme,
    agent: &crate::providers_live::AgentProviders,
    busy: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let native = matches!(agent.harness_id.as_str(), "opencode" | "pi");
    let title = if native {
        t.setting("agents.modelProviders.officialRow.nativeTitle")
    } else {
        t.setting("agents.modelProviders.officialRow.officialTitle")
    };
    let subtitle = match (agent.official_disabled, native) {
        (true, true) => t.setting("agents.modelProviders.officialRow.disabledNativeSubtitle"),
        (true, false) => t.setting("agents.modelProviders.officialRow.disabledSubtitle"),
        (false, true) => t.setting("agents.modelProviders.officialRow.nativeActiveSubtitle"),
        (false, false) => t.tr("Show official models", "展示官方原生模型"),
    };
    let id = agent.agent_id.clone();
    let disabled = !agent.official_disabled;
    row()
        .px(px(14.))
        .py(px(10.))
        .gap(px(10.))
        .border_t(px(0.5))
        .border_color(t.c("border-subtle"))
        .child(agent_mark(&agent.harness_id, 18., t))
        .child(
            col()
                .min_w_0()
                .flex_1()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(t.ui))
                        .text_color(t.c("shell-ink"))
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-muted"))
                        .child(subtitle),
                ),
        )
        .child(switch_btn(
            t,
            "agent-official-enabled",
            !agent.official_disabled,
            busy,
            cx,
            move |this, _, cx| {
                this.stage_provider_mutation(
                    Mutation::SetOfficialDisabled {
                        agent_id: id.clone(),
                        disabled,
                    },
                    cx,
                )
            },
        ))
}

fn render_agent_card(
    t: Theme,
    narrow: bool,
    busy: bool,
    agent_idx: usize,
    snapshot: &Snapshot,
    cx: &mut Context<Workbench>,
) -> Div {
    let agent = &snapshot.agents[agent_idx];
    let default_label = match &agent.default_selection {
        Some(DefaultSelection::Official) => t.tr("Official account", "官方账号").to_owned(),
        Some(DefaultSelection::Provider { provider_id, model }) => {
            let provider_name = snapshot
                .providers
                .iter()
                .find(|p| p.id == *provider_id)
                .map_or(provider_id.as_str(), |p| p.name.as_str());
            match model.as_deref() {
                Some(m) => format!("{provider_name} · {m}"),
                None => provider_name.to_owned(),
            }
        }
        None if agent.official_disabled => t.tr("No active default", "无可用默认来源").to_owned(),
        None => t
            .tr("Official account (default)", "官方账号（默认）")
            .to_owned(),
    };

    let protocols = format_protocols_line(&agent.supported_protocols);
    let mut header_right = row().gap(px(8.)).flex_wrap().child(status_pill(
        t,
        if matches!(
            agent.default_selection,
            Some(DefaultSelection::Provider { .. })
        ) {
            PillTone::Accent
        } else {
            PillTone::Neutral
        },
        &default_label,
    ));
    if agent.official_disabled {
        header_right = header_right.child(status_pill(
            t,
            PillTone::Warning,
            t.tr("Official disabled", "已禁用官方来源"),
        ));
    }
    if !busy
        && !agent.official_disabled
        && matches!(
            agent.default_selection,
            Some(DefaultSelection::Provider { .. })
        )
    {
        let agent_id = agent.agent_id.clone();
        header_right = header_right.child(ghost_btn(
            t,
            ("live-agent-default-official", agent_idx),
            t.tr("Use official default", "切回官方默认"),
            cx,
            move |this, _, cx| {
                this.stage_provider_mutation(
                    Mutation::SetDefaultOfficial {
                        agent_id: agent_id.clone(),
                    },
                    cx,
                );
            },
        ));
    }

    let agent_lead = row()
        .flex_1()
        .min_w_0()
        .gap(px(10.))
        .child(agent_mark(&agent.harness_id, 18., t))
        .child(
            col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_size(px(t.ui))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-strong"))
                        .truncate()
                        .child(SharedString::from(agent.name.clone())),
                )
                .child(
                    div()
                        .text_size(px(t.ui - 1.5))
                        .text_color(t.c("shell-muted"))
                        .truncate()
                        .child(SharedString::from(if t.zh {
                            format!("原生协议：{protocols}")
                        } else {
                            format!("Native protocols: {protocols}")
                        })),
                ),
        );

    let head = if narrow {
        col()
            .px(px(16.))
            .py(px(12.))
            .gap(px(8.))
            .child(agent_lead)
            .child(header_right)
    } else {
        row()
            .px(px(16.))
            .py(px(12.))
            .gap(px(12.))
            .justify_between()
            .child(agent_lead)
            .child(div().flex_shrink_0().child(header_right))
    };

    let mut box_card = card(t, false)
        .child(head)
        .child(official_row(t, agent, busy, cx));

    if agent.compatible_providers.is_empty() {
        return box_card.child(
            div()
                .px(px(16.))
                .py(px(12.))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .text_size(px(t.ui - 1.))
                .text_color(t.c("shell-muted"))
                .child(t.tr(
                    "No configured providers are compatible with this agent.",
                    "当前没有与该智能体兼容的已配置服务商。",
                )),
        );
    }

    for (opt_idx, option) in agent.compatible_providers.iter().enumerate() {
        let Some(provider) = snapshot
            .providers
            .iter()
            .find(|p| p.id == option.provider_id)
        else {
            continue;
        };
        let binding = agent
            .bindings
            .iter()
            .find(|b| b.provider_id == option.provider_id);
        let route = binding.map_or(&option.route, |b| &b.route);
        let (route_tone, route_text) = route_summary(t, route);
        let is_default = matches!(
            &agent.default_selection,
            Some(DefaultSelection::Provider { provider_id, .. }) if provider_id == &provider.id
        );
        let needs_conversion_toggle = matches!(
            route,
            ProviderRoute::Convert { .. }
                | ProviderRoute::Unavailable {
                    reason: RouteUnavailableReason::ConversionDisabled,
                    ..
                }
        );

        let mut meta_line = destination_label(t, provider);
        if let Some(model) = binding.and_then(|b| b.main_model.as_deref()) {
            meta_line.push_str(" · ");
            meta_line.push_str(model);
        }
        if binding.is_some_and(|b| b.terminal_enabled) {
            meta_line.push_str(" · ");
            meta_line.push_str(t.tr("Terminal synced", "已同步终端配置"));
        }

        let mut badges =
            row()
                .gap(px(6.))
                .flex_wrap()
                .child(status_pill(t, route_tone, &route_text));
        if binding.is_some() {
            badges = badges.child(status_pill(
                t,
                if is_default {
                    PillTone::Accent
                } else {
                    PillTone::Success
                },
                if is_default {
                    t.tr("Default", "默认")
                } else {
                    t.tr("Bound", "已绑定")
                },
            ));
        }

        let action_key = agent_idx * 256 + opt_idx;
        let mut actions = row().gap(px(6.)).flex_wrap();
        if !busy {
            if let Some(bound) = binding {
                if !is_default && !matches!(bound.route, ProviderRoute::Unavailable { .. }) {
                    let agent_id = agent.agent_id.clone();
                    let provider_id = provider.id.clone();
                    let model = preferred_default_model(provider, Some(bound));
                    actions = actions.child(secondary_btn(
                        t,
                        ("live-agent-set-default", action_key),
                        t.tr("Set default", "设为默认"),
                        Some("Tick02Icon"),
                        cx,
                        move |this, _, cx| {
                            this.stage_provider_mutation(
                                Mutation::SetDefaultProvider {
                                    agent_id: agent_id.clone(),
                                    provider_id: provider_id.clone(),
                                    model: model.clone(),
                                },
                                cx,
                            );
                        },
                    ));
                }
                if needs_conversion_toggle {
                    let agent_id = agent.agent_id.clone();
                    let provider_id = provider.id.clone();
                    let next_convert = !bound.convert;
                    actions = actions.child(ghost_btn(
                        t,
                        ("live-agent-toggle-convert", action_key),
                        if next_convert {
                            t.tr("Enable convert", "开启转换")
                        } else {
                            t.tr("Disable convert", "关闭转换")
                        },
                        cx,
                        move |this, _, cx| {
                            this.stage_provider_mutation(
                                Mutation::SetConvert {
                                    agent_id: agent_id.clone(),
                                    provider_id: provider_id.clone(),
                                    convert: next_convert,
                                },
                                cx,
                            );
                        },
                    ));
                }
                let agent_id = agent.agent_id.clone();
                let provider_id = provider.id.clone();
                actions = actions.child(danger_btn(
                    t,
                    ("live-agent-unbind", action_key),
                    t.tr("Unbind", "解绑"),
                    false,
                    cx,
                    move |this, _, cx| {
                        this.stage_provider_mutation(
                            Mutation::Unbind {
                                agent_id: agent_id.clone(),
                                provider_id: provider_id.clone(),
                            },
                            cx,
                        );
                    },
                ));
            } else {
                let agent_id = agent.agent_id.clone();
                let provider_id = provider.id.clone();
                actions = actions.child(secondary_btn(
                    t,
                    ("live-agent-bind", action_key),
                    t.tr("Bind", "绑定"),
                    Some("Link01Icon"),
                    cx,
                    move |this, _, cx| {
                        this.stage_provider_mutation(
                            Mutation::Bind {
                                agent_id: agent_id.clone(),
                                provider_id: provider_id.clone(),
                            },
                            cx,
                        );
                    },
                ));
            }
        }

        let info = col()
            .flex_1()
            .min_w_0()
            .gap(px(4.))
            .child(
                row()
                    .gap(px(8.))
                    .flex_wrap()
                    .child(
                        div()
                            .text_size(px(t.ui - 0.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-ink"))
                            .child(SharedString::from(provider.name.clone())),
                    )
                    .child(badges),
            )
            .child(
                div()
                    .font_family("JetBrains Mono")
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("shell-muted"))
                    .truncate()
                    .child(SharedString::from(meta_line)),
            );

        let binding_row = if narrow {
            col()
                .px(px(16.))
                .py(px(10.))
                .gap(px(8.))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .child(info)
                .child(actions)
        } else {
            row()
                .px(px(16.))
                .py(px(10.))
                .gap(px(12.))
                .justify_between()
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .child(info)
                .child(div().flex_shrink_0().child(actions))
        };

        box_card = box_card.child(binding_row);
    }

    box_card
}

pub(super) fn agent_section(
    this: &mut Workbench,
    agent_id: &str,
    name: &str,
    harness: &str,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    if !matches!(
        harness,
        "claude-code" | "codex" | "opencode" | "pi" | "deepseek" | "gemini"
    ) {
        return None;
    }
    this.load_live_providers(cx);
    if this.live.is_none() {
        this.live_providers
            .include_preview_agent(agent_id, name, harness);
    }
    let t = this.theme;
    let state = &this.live_providers;
    let busy = state.is_busy();
    let narrow = this.settings.narrow_page;
    let banner = state
        .confirm
        .as_ref()
        .filter(|m| m.agent_id() == Some(agent_id));
    let actions = ghost_btn(
        t,
        "agent-api-library",
        t.setting("agents.modelProviders.manageLibrary"),
        cx,
        |this, _, cx| {
            this.live_providers.confirm = None;
            this.settings.open_section(super::SectionId::Providers);
            cx.notify();
        },
    );
    let mut group = col().child(group_head(
        t,
        t.setting("agents.modelProviders.title"),
        None,
        Some(actions.into_any_element()),
        None,
    ));
    if let Some(snapshot) = state.snapshot.as_ref() {
        if let Some(confirmation) =
            banner.and_then(|m| render_confirmation_card(t, narrow, snapshot, m, cx))
        {
            group = group.child(confirmation);
        }
        if state.last_error.is_some() || state.partial_write.is_some() {
            group = group.child(render_error_banner(
                t,
                state.last_error.as_deref(),
                state.partial_write.as_ref(),
                snapshot,
                busy,
                cx,
            ));
        }
        if let Some(index) = snapshot.agents.iter().position(|a| a.agent_id == agent_id)
            && !snapshot.providers.is_empty()
        {
            group = group.child(render_agent_card(t, narrow, busy, index, snapshot, cx));
            if this.live.is_some() && !snapshot.agents[index].bindings.is_empty() {
                this.load_provider_bridge(cx);
                let state = bridge::BridgeCardState::from_workbench(this);
                group = group.child(bridge::render_bridge_card(t, narrow, &state, cx));
            }
        } else {
            group = group.child(
                card(t, false)
                    .when_some(
                        snapshot.agents.iter().find(|a| a.agent_id == agent_id),
                        |c, agent| c.child(official_row(t, agent, busy, cx)),
                    )
                    .child(
                        col()
                            .p(px(12.))
                            .gap(px(8.))
                            .text_size(px(t.ui - 0.5))
                            .text_color(t.c("shell-muted"))
                            .child(t.setting("agents.modelProviders.emptyHintLibrary"))
                            .child(row().child(secondary_btn(
                                t,
                                "agent-new-api",
                                t.setting("agents.modelProviders.addNewProvider"),
                                Some("Add01Icon"),
                                cx,
                                |this, window, cx| {
                                    this.settings.open_section(super::SectionId::Providers);
                                    this.open_provider_catalog(window, cx);
                                },
                            ))),
                    ),
            );
        }
    } else if let Some(err) = state.last_error.as_deref() {
        group = group.child(
            row()
                .gap(px(8.))
                .text_color(t.c("danger"))
                .child(safe_error_message(t, err))
                .child(secondary_btn(
                    t,
                    "agent-api-retry",
                    t.tr("Retry", "重试"),
                    None,
                    cx,
                    |this, _, cx| this.refresh_live_providers(cx),
                )),
        );
    } else {
        group = group.child(
            div()
                .text_size(px(t.ui))
                .text_color(t.c("shell-muted"))
                .child(t.tr("Loading model providers…", "正在读取模型 API…")),
        );
    }
    Some(group)
}

impl Workbench {
    pub(crate) fn render_live_providers_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        self.load_live_providers(cx);
        if self.live_providers.editor.is_some() {
            self.ensure_provider_inputs(window, cx);
        }
        let t = self.theme;
        let narrow = self.settings.narrow_page;
        let preview = self.live.is_none();
        let ready = preview || self.services_ready();
        let busy = self.live_providers.is_busy();
        let view = ViewCtx {
            t,
            narrow,
            busy,
            preview,
        };
        let browsing = self.live_providers.browsing;
        let selected = self
            .live_providers
            .selected_provider_id
            .as_ref()
            .and_then(|id| {
                self.live_providers
                    .snapshot
                    .as_ref()?
                    .providers
                    .iter()
                    .position(|p| p.id == *id)
            });
        let title = t.setting("sections.providers");
        let mut page = col().min_w_0();
        if self.live_providers.editor.is_none() {
            if browsing {
                page = page.child(subpage_header(
                    t,
                    "provider-catalog-back",
                    title,
                    t.setting("providers.add.title"),
                    t.setting("providers.add.catalogDesc"),
                    cx,
                    |this, window, cx| this.close_provider_editor(window, cx),
                ));
            } else if let Some(index) = selected
                && let Some(snapshot) = &self.live_providers.snapshot
            {
                let provider = &snapshot.providers[index];
                let id = provider.id.clone();
                page = page.child(subpage_header(
                    t,
                    "provider-detail-back",
                    title,
                    &provider.name,
                    provider.host_label.as_deref().unwrap_or_default(),
                    cx,
                    move |this, window, cx| {
                        this.cancel_provider_mutation(window, cx);
                        this.select_live_provider(id.clone(), cx);
                    },
                ));
            } else {
                let header = row()
                    .justify_between()
                    .gap(px(12.))
                    .when(self.settings.narrow_page, |el| el.pr(px(24.)))
                    .child(page_header(t, title, ""))
                    .when(ready && !busy, |el| {
                        el.child(
                            secondary_btn(
                                t,
                                "live-providers-add-header",
                                t.setting("providers.list.addShort"),
                                Some("Add01Icon"),
                                cx,
                                |this, window, cx| this.open_provider_catalog(window, cx),
                            )
                            .h(px(28.))
                            .pl(px(8.))
                            .pr(px(10.))
                            .text_size(px(t.ui)),
                        )
                    })
                    .when(busy, |el| {
                        el.child(status_pill(
                            t,
                            PillTone::Neutral,
                            if self.live_providers.is_discovering() {
                                t.tr("Scanning…", "扫描中…")
                            } else if self.live_providers.is_mutating() {
                                t.tr("Working…", "执行中…")
                            } else {
                                t.tr("Refreshing…", "刷新中…")
                            },
                        ))
                    });
                page = page.child(header).child(
                    div()
                        .mt(px(4.))
                        .mb(px(14.))
                        .line_height(px(19.))
                        .text_size(px(t.ui))
                        .text_color(t.c("shell-muted"))
                        .child(t.setting("pages.providers")),
                );
            }
        }

        if !ready {
            return page.child(empty_state_card(
                t,
                "PlugSocketIcon",
                t.tr("Host disconnected", "主机已断开"),
                t.tr(
                    "Reconnect to the local host to read configured model providers and agent bindings.",
                    "重新连接本机宿主后即可读取已配置的模型 API 与智能体绑定。",
                ),
                Some(
                    secondary_btn(
                        t,
                        "live-providers-reconnect",
                        t.tr("Retry", "重试"),
                        Some("RefreshIcon"),
                        cx,
                        |this, window, cx| this.retry_live(this.active, window, cx),
                    )
                    .into_any_element(),
                ),
            ));
        }

        let snapshot = self.live_providers.snapshot.clone();
        let failed = self.live_providers.failed;
        let last_error = self.live_providers.last_error.clone();
        let partial_write = self.live_providers.partial_write.clone();
        let model_filter = self.live_providers.model_filter;
        let confirm = self.live_providers.confirm.clone();
        let editor = self.live_providers.editor.clone();
        let form_inputs = editor
            .as_ref()
            .map(|_| forms::FormInputs::from_workbench(self));
        let sync_selection = self.live_providers.sync_selection.clone();
        let dismissed_sync_token = self.live_providers.dismissed_sync_token.clone();

        let Some(snapshot) = snapshot else {
            if failed {
                let reason = last_error.as_deref().map_or_else(
                    || {
                        t.tr(
                            "Could not load model providers from the local host.",
                            "无法从本机宿主读取模型 API 配置。",
                        )
                    },
                    |code| safe_error_message(t, code),
                );
                return page.child(empty_state_card(
                    t,
                    "AlertCircleIcon",
                    t.tr("Failed to load model providers", "读取模型 API 失败"),
                    reason,
                    Some(
                        secondary_btn(
                            t,
                            "live-providers-retry-initial",
                            t.tr("Retry", "重试"),
                            Some("RefreshIcon"),
                            cx,
                            |this, _, cx| this.refresh_live_providers(cx),
                        )
                        .into_any_element(),
                    ),
                ));
            }
            return page.child(empty_state_card(
                t,
                "PlugSocketIcon",
                t.tr("Loading model providers…", "正在读取模型 API…"),
                t.tr(
                    "Reading configured providers and agent bindings from the local host.",
                    "正在从本机宿主读取已配置服务商与智能体绑定。",
                ),
                None,
            ));
        };

        if last_error.is_some() || partial_write.is_some() {
            page = page.child(render_error_banner(
                t,
                last_error.as_deref(),
                partial_write.as_ref(),
                &snapshot,
                busy,
                cx,
            ));
        }

        if let Some(mutation) = confirm.as_ref()
            && let Some(banner) = render_confirmation_card(t, narrow, &snapshot, mutation, cx)
        {
            page = page.child(banner);
        }

        if let (Some(ed), Some(inputs)) = (editor.as_ref(), form_inputs.as_ref())
            && let Some(card_el) = forms::render_editor_card(view, &snapshot, ed, inputs, cx)
        {
            return page.child(card_el);
        }

        if let Some(index) = selected
            && !browsing
        {
            return page.child(card(t, false).mt(px(14.)).child(render_provider_detail(
                view,
                index,
                &snapshot,
                LibraryUi {
                    filter: model_filter,
                    sync_selection: sync_selection.as_ref(),
                    dismissed_sync_token: dismissed_sync_token.as_deref(),
                },
                cx,
            )));
        }

        let mut body = self.settings.row_state().apply(
            col().id("providers-list"),
            "providers-list",
            t,
            true,
            t.setting("providers.list.group"),
        );
        if !preview
            && !browsing
            && (!snapshot.discovered_checked || !snapshot.discovered.is_empty())
        {
            body = body.child(render_discovered_section(view, &snapshot, cx));
        }
        if browsing || snapshot.providers.is_empty() {
            body = body.child(catalog::render(self, cx));
        } else {
            body = body.child(render_providers_library(view, &snapshot, cx));
        }
        page.child(body)
    }
}
