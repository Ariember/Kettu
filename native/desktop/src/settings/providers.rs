//! Live Settings > Model providers page backed by `providers_live::State`.
//! Displays only credential-free metadata from the local host and keeps confirmations
//! aligned with upstream (destructive removal, discovered config import, and unconfirmed
//! key host verification).
mod bridge;
mod catalog;
pub(super) use catalog::mark as provider_mark;
mod forms;
mod gateway;

use gpui::{BoxShadow, Context, Div, FontWeight, SharedString, Window, div, prelude::*, px};

use super::controls::{
    PillTone, card, danger_btn, empty_state_card, ghost_btn, group_head, page_header, primary_btn,
    secondary_btn, segmented, status_pill, subpage_header, switch_btn,
};
use crate::{
    Page, Workbench,
    providers_live::{
        AgentBinding, ApplySyncMutation, AuthKind, BridgePhase, ConnectionState, DefaultSelection,
        ErrorKind, ModelFilter, ModelSource, ModelSyncPreview, Mutation, NewModelsPolicy,
        PartialWriteNotice, ProbeStatus, Protocol, ProviderBalance, ProviderItem, ProviderKind,
        ProviderModel, ProviderRoute, RouteUnavailableReason, Snapshot, SyncSelection,
        UpdateBindingMutation, catalog::Catalog, partial_write_message, safe_error_message,
    },
    settings::agents_page::agent_mark,
    ui::{Theme, col, icon, row},
    usage_live::LiveUsageView,
};

const MAX_VISIBLE_MODELS: usize = 40;
const MAX_VISIBLE_SYNC_ROWS: usize = 24;
const CONTEXT_WINDOW_PRESETS: [u64; 6] = [64_000, 128_000, 200_000, 256_000, 400_000, 1_000_000];

#[derive(Clone, Copy)]
struct ViewCtx {
    open_menu: Option<&'static str>,
    t: Theme,
    narrow: bool,
    busy: bool,
    preview: bool,
}

#[derive(Clone, Copy)]
struct LibraryUi<'a> {
    filter: ModelFilter,
    visible: usize,
    catalog: Option<&'a Catalog>,
    sync_selection: Option<&'a SyncSelection>,
    sync_pages: Option<&'a (String, [usize; 2])>,
    dismissed_sync_token: Option<&'a str>,
}

fn format_context_tokens(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        let tenths = (tokens + 50_000) / 100_000;
        if tenths.is_multiple_of(10) {
            format!("{}M", tenths / 10)
        } else {
            format!("{}M", tenths as f64 / 10.)
        }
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
    if provider.error_kind == Some(ErrorKind::RegionBlocked) {
        return status_pill(
            t,
            PillTone::Warning,
            t.setting("providers.problem.regionBlocked"),
        );
    }
    let (tone, label) = match provider.status {
        ConnectionState::Connected => (
            PillTone::Success,
            t.setting("providers.list.statusConnected"),
        ),
        ConnectionState::Unreachable if provider.is_local => {
            (PillTone::Warning, t.setting("providers.problem.notRunning"))
        }
        ConnectionState::Unreachable => (
            PillTone::Warning,
            t.setting("providers.problem.unreachable"),
        ),
        ConnectionState::AuthError => {
            (PillTone::Warning, t.setting("providers.problem.keyInvalid"))
        }
        ConnectionState::Error => (PillTone::Warning, t.setting("providers.problem.failed")),
        ConnectionState::Unknown => (PillTone::Neutral, t.tr("Not tested", "尚未测试")),
    };
    status_pill(t, tone, label)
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
        ErrorKind::RegionBlocked => t.setting("providers.errors.regionBlockedTitle"),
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
    let Mutation::RemoveProvider { provider_id } = mutation else {
        return None;
    };
    let p = snapshot.providers.iter().find(|p| p.id == *provider_id)?;
    let host = destination_label(t, p);
    let heading = if t.zh {
        format!("确认移除模型 API「{}」", p.name)
    } else {
        format!("Confirm removing model provider \"{}\"", p.name)
    };
    let bound_agents = snapshot.provider_bound_agents(provider_id);
    let summary = if bound_agents.is_empty() {
        if t.zh {
            format!("目标主机：{host} · 模型 {} 个", p.total_model_count)
        } else {
            format!("Target host: {host} · {} models", p.total_model_count)
        }
    } else {
        let joined = bound_agents.join(if t.zh { "、" } else { ", " });
        if t.zh {
            format!(
                "目标主机：{host} · 模型 {} 个 · 将自动解绑：{joined}",
                p.total_model_count
            )
        } else {
            format!(
                "Target host: {host} · {} models · Will unbind: {joined}",
                p.total_model_count
            )
        }
    };
    let warning = t.tr(
        "Permanently removes this provider, disconnects any bound agents, and deletes any stored API key from the local host.",
        "将从本机宿主中永久移除该服务商、自动解除其已绑定的智能体，并删除已存储的 API 密钥。",
    );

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
        .child(danger_btn(
            t,
            "live-providers-confirm-mutation",
            t.tr("Confirm remove", "确认移除"),
            true,
            cx,
            |this, window, cx| this.confirm_provider_mutation(window, cx),
        ));

    let body = col()
        .flex_1()
        .min_w_0()
        .gap(px(4.))
        .child(
            row()
                .gap(px(6.))
                .child(icon("Alert02Icon", 15., t.c("settings-warn-ink")))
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
                .child(warning),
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
}

fn render_model_row(view: ViewCtx, row_ctx: ModelRowCtx<'_>, cx: &mut Context<Workbench>) -> Div {
    let t = view.t;
    let ModelRowCtx {
        provider_idx,
        model_idx,
        provider,
        model,
        protected_by,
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
    if !view.busy {
        let key = provider_idx * 512 + model_idx;
        let toggle_pid = provider.id.clone();
        let toggle_mid = model.id.clone();
        let next_enabled = !model.enabled;
        right = right.child(switch_btn(
            t,
            ("live-model-toggle", key),
            model.enabled,
            false,
            cx,
            move |this, window, cx| {
                this.execute_provider_mutation(
                    Mutation::ToggleModel {
                        provider_id: toggle_pid.clone(),
                        model_id: toggle_mid.clone(),
                        enabled: next_enabled,
                    },
                    window,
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

        let rm_pid = provider.id.clone();
        let rm_mid = model.id.clone();
        right = right.child(ghost_btn(
            t,
            ("live-model-remove", key),
            t.tr("Remove", "移除"),
            cx,
            move |this, window, cx| {
                this.execute_provider_mutation(
                    Mutation::RemoveModel {
                        provider_id: rm_pid.clone(),
                        model_id: rm_mid.clone(),
                    },
                    window,
                    cx,
                );
            },
        ));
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

fn sync_page_controls(
    t: Theme,
    preview: &ModelSyncPreview,
    slot: usize,
    offset: usize,
    len: usize,
    cx: &mut Context<Workbench>,
) -> Div {
    let end = (offset + MAX_VISIBLE_SYNC_ROWS).min(len);
    let go = |start: usize| {
        let token = preview.sync_token.clone();
        move |this: &mut Workbench, _: &mut Window, cx: &mut Context<Workbench>| {
            let pages = &mut this.live_settings.agents_extra.controls.page.sync_pages;
            let mut offsets = pages
                .as_ref()
                .filter(|(id, _)| *id == token)
                .map_or([0; 2], |(_, p)| *p);
            offsets[slot] = start;
            *pages = Some((token.clone(), offsets));
            cx.notify();
        }
    };
    row()
        .justify_center()
        .gap(px(10.))
        .text_size(px(t.ui - 1.))
        .text_color(t.c("shell-muted"))
        .when(offset > 0, |el| {
            el.child(ghost_btn(
                t,
                if slot == 0 {
                    "sync-add-prev"
                } else {
                    "sync-remove-prev"
                },
                t.tr("Previous", "上一页"),
                cx,
                go(offset.saturating_sub(MAX_VISIBLE_SYNC_ROWS)),
            ))
        })
        .child(format!("{}–{end} / {len}", offset + 1))
        .when(end < len, |el| {
            el.child(ghost_btn(
                t,
                if slot == 0 {
                    "sync-add-next"
                } else {
                    "sync-remove-next"
                },
                t.tr("Next", "下一页"),
                cx,
                go(end),
            ))
        })
}

fn render_sync_preview_panel(
    view: ViewCtx,
    provider: &ProviderItem,
    preview: &ModelSyncPreview,
    ui: LibraryUi<'_>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = view.t;
    let selection = ui.sync_selection;
    let [add_offset, remove_offset] = ui
        .sync_pages
        .filter(|(token, _)| *token == preview.sync_token)
        .map_or([0; 2], |(_, offsets)| *offsets);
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
        for (idx, item) in preview
            .added
            .iter()
            .enumerate()
            .skip(add_offset)
            .take(MAX_VISIBLE_SYNC_ROWS)
        {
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
        if preview.added.len() > MAX_VISIBLE_SYNC_ROWS {
            panel = panel.child(sync_page_controls(
                t,
                preview,
                0,
                add_offset,
                preview.added.len(),
                cx,
            ));
        }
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
            .enumerate()
            .skip(remove_offset)
            .take(MAX_VISIBLE_SYNC_ROWS)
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
        if preview.missing.len() > MAX_VISIBLE_SYNC_ROWS {
            panel = panel.child(sync_page_controls(
                t,
                preview,
                1,
                remove_offset,
                preview.missing.len(),
                cx,
            ));
        }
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
            move |this, window, cx| {
                this.execute_provider_mutation(
                    Mutation::ApplyModelSync(Box::new(ApplySyncMutation {
                        provider_id: provider_id.clone(),
                        sync_token: sync_token.clone(),
                        add_ids: add_ids.clone(),
                        remove_ids: remove_ids.clone(),
                    })),
                    window,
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

fn render_unconfirmed_key_alert(
    view: ViewCtx,
    provider: &ProviderItem,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = view.t;
    let mut hosts: Vec<String> = provider.protocol_hosts.values().cloned().collect();
    hosts.sort();
    hosts.dedup();
    let confirm_pid = provider.id.clone();
    let expected_hosts = provider.protocol_hosts.clone();
    let key_pid = provider.id.clone();

    let mut body = col()
        .flex_1()
        .min_w_0()
        .gap(px(4.))
        .child(
            div()
                .text_size(px(t.ui - 0.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-strong"))
                .child(t.tr(
                    "Confirm using saved key with this address",
                    "请确认将已存密钥用于当前地址",
                )),
        )
        .child(
            div()
                .text_size(px(t.ui - 1.))
                .line_height(px(17.))
                .text_color(t.c("settings-warn-ink"))
                .child(t.tr(
                    "This key was originally saved for a different address. Requests stay paused until you confirm these destination hosts or replace the key.",
                    "该密钥最初是为其他地址保存的。在你确认将它用于以下目标主机或更换新密钥之前，请求会保持暂停。",
                )),
        );
    for host in hosts {
        body = body.child(
            div()
                .font_family("JetBrains Mono")
                .text_size(px(t.ui - 1.5))
                .text_color(t.c("shell-ink"))
                .child(SharedString::from(host)),
        );
    }

    let actions = (!view.busy).then(|| {
        row()
            .gap(px(6.))
            .flex_wrap()
            .child(primary_btn(
                t,
                "live-provider-confirm-key",
                t.tr("Use saved key here", "确认用于此地址"),
                Some("CheckmarkCircle02Icon"),
                cx,
                move |this, window, cx| {
                    this.execute_provider_mutation(
                        Mutation::ConfirmKey {
                            provider_id: confirm_pid.clone(),
                            expected_hosts: expected_hosts.clone(),
                        },
                        window,
                        cx,
                    );
                },
            ))
            .child(ghost_btn(
                t,
                "live-provider-replace-unconfirmed-key",
                t.setting("providers.list.actionChangeKey"),
                cx,
                move |this, window, cx| {
                    this.open_key_editor(key_pid.clone(), window, cx);
                },
            ))
    });

    let inner = if view.narrow {
        col()
            .gap(px(8.))
            .child(body)
            .when_some(actions, |el, acts| el.child(acts))
    } else {
        row()
            .gap(px(12.))
            .justify_between()
            .items_start()
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .gap(px(8.))
                    .items_start()
                    .child(icon("Alert02Icon", 16., t.c("settings-warn-ink")))
                    .child(body),
            )
            .when_some(actions, |el, acts| {
                el.child(div().flex_shrink_0().child(acts))
            })
    };

    div()
        .p(px(12.))
        .rounded(px(9.))
        .bg(t.c("settings-warn-bg"))
        .border_1()
        .border_color(t.c("border-default"))
        .child(inner)
}

fn render_connection_section(
    view: ViewCtx,
    provider_idx: usize,
    provider: &ProviderItem,
    catalog: Option<&Catalog>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = view.t;
    let conn_row = |label: &str, right: Div, first: bool| {
        row()
            .px(px(12.))
            .py(px(9.))
            .gap(px(10.))
            .justify_between()
            .flex_wrap()
            .when(!first, |el| {
                el.border_t_1().border_color(t.c("border-subtle"))
            })
            .child(
                div()
                    .text_size(px(t.ui - 0.5))
                    .text_color(t.c("shell-ink"))
                    .child(SharedString::from(label.to_owned())),
            )
            .child(right)
    };

    let key_status = if provider.key_configured {
        if provider.key_unconfirmed {
            t.tr(
                "Saved (awaiting address confirmation)",
                "已保存（待确认地址）",
            )
        } else {
            t.tr("Configured on host", "已在本机宿主配置")
        }
    } else if provider.is_local {
        t.tr("Not needed for local endpoint", "本机地址无需密钥")
    } else {
        t.tr("Not set", "未设置")
    };
    let mut key_right = row().gap(px(8.)).flex_wrap().child(
        div()
            .text_size(px(t.ui - 1.))
            .text_color(t.c("shell-muted"))
            .child(key_status),
    );
    if !provider.is_read_only() && !view.preview && !view.busy {
        let key_id = provider.id.clone();
        key_right = key_right.child(secondary_btn(
            t,
            ("live-provider-conn-key", provider_idx),
            if provider.key_configured {
                t.tr("Replace key", "替换密钥")
            } else {
                t.tr("Set key", "设置密钥")
            },
            Some("SquareLock02Icon"),
            cx,
            move |this, window, cx| this.open_key_editor(key_id.clone(), window, cx),
        ));
    }

    let mut box_card = col()
        .rounded(px(8.))
        .bg(t.c("shell-card"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .overflow_hidden()
        .child(conn_row(t.tr("API key", "API 密钥"), key_right, true));

    // Preset route switcher (when preset defines >= 2 signed routes).
    if let (Some(preset_id), Some(cat)) = (provider.preset_id.as_deref(), catalog)
        && let Some(preset) = cat.presets.iter().find(|p| p.id == preset_id)
        && preset.routes.len() >= 2
        && !provider.is_read_only()
    {
        let seq = cat.sequence;
        let mut route_btns = row().gap(px(4.)).flex_wrap();
        for (r_idx, route) in preset.routes.iter().enumerate() {
            let active = provider.route_id.as_deref() == Some(route.id.as_str());
            let label = if t.zh {
                route.zh_name.as_deref().unwrap_or(&route.name)
            } else {
                &route.name
            };
            let pid = provider.id.clone();
            let rid = route.id.clone();
            route_btns = route_btns.child(
                div()
                    .id(("live-provider-route", provider_idx * 16 + r_idx))
                    .role(gpui::Role::Button)
                    .px(px(8.))
                    .py(px(4.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(if active {
                        t.c("control-on")
                    } else {
                        t.c("border-default")
                    })
                    .bg(if active {
                        t.c("shell-accent-soft")
                    } else {
                        t.c("bg-surface")
                    })
                    .text_size(px(t.ui - 1.5))
                    .text_color(if active {
                        t.c("control-on")
                    } else {
                        t.c("shell-muted")
                    })
                    .when(!active && !view.busy, |el| {
                        el.cursor_pointer()
                            .hover(|s| s.border_color(t.c("border-strong")))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.execute_provider_mutation(
                                    Mutation::SelectPresetRoute {
                                        provider_id: pid.clone(),
                                        route_id: rid.clone(),
                                        catalog_sequence: seq,
                                    },
                                    window,
                                    cx,
                                );
                            }))
                    })
                    .child(SharedString::from(label.to_owned())),
            );
        }
        box_card = box_card.child(conn_row(t.tr("Route", "线路"), route_btns, false));
    }

    // Balance row (non-local providers with a balance spec or existing balance reading).
    if !provider.is_local && (provider.has_balance_spec || provider.balance.is_some()) {
        let mut bal_right = row().gap(px(8.)).flex_wrap();
        if let Some(balance) = &provider.balance {
            bal_right = bal_right.child(
                div()
                    .font_family("JetBrains Mono")
                    .text_size(px(t.ui - 0.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-strong"))
                    .child(SharedString::from(format_balance(t, balance))),
            );
            if let Some(ts) = balance.fetched_at.filter(|&v| v > 0) {
                let now =
                    (time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64;
                let ago = crate::usage_live::format_relative_ago(ts as i64, now, t);
                bal_right = bal_right.child(
                    div()
                        .text_size(px(t.ui - 1.5))
                        .text_color(if balance.stale {
                            t.c("settings-warn-ink")
                        } else {
                            t.c("shell-muted")
                        })
                        .child(SharedString::from(if balance.stale {
                            if t.zh {
                                format!("{ago} · 缓存")
                            } else {
                                format!("{ago} · stale")
                            }
                        } else {
                            ago
                        })),
                );
            } else if balance.stale {
                bal_right =
                    bal_right.child(status_pill(t, PillTone::Warning, t.tr("Stale", "上次缓存")));
            }
        } else if provider.balance_error {
            bal_right = bal_right.child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("settings-warn-ink"))
                    .child(t.tr("Could not read balance", "余额读取失败")),
            );
        } else {
            bal_right = bal_right.child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child("—"),
            );
        }
        if !view.preview && !view.busy && provider.has_balance_spec {
            let bal_pid = provider.id.clone();
            bal_right = bal_right.child(secondary_btn(
                t,
                ("live-provider-refresh-bal", provider_idx),
                t.tr("Refresh balance", "刷新余额"),
                Some("RefreshIcon"),
                cx,
                move |this, window, cx| {
                    this.execute_provider_mutation(
                        Mutation::RefreshBalance {
                            provider_id: bal_pid.clone(),
                        },
                        window,
                        cx,
                    );
                },
            ));
        }
        let bal_label = if provider.balance.as_ref().and_then(|b| b.scope.as_deref()) == Some("key")
        {
            t.tr("Key quota", "密钥额度")
        } else {
            t.tr("Balance", "余额")
        };
        box_card = box_card.child(conn_row(bal_label, bal_right, false));
    }

    // External quota row (when provider exposes Kettu v1 quota endpoint).
    if provider.has_quota_spec && !view.preview {
        let source_key = format!("provider:{}", provider.id);
        let quota_right = row()
            .gap(px(6.))
            .flex_wrap()
            .child(ghost_btn(
                t,
                ("live-provider-open-quota", provider_idx),
                t.tr("Open Usage", "打开用量页"),
                cx,
                |this, window, cx| {
                    this.live_usage.view = LiveUsageView::Quota;
                    this.navigate(Page::Usage, window, cx);
                },
            ))
            .when(!view.busy, |el| {
                let sk = source_key.clone();
                el.child(secondary_btn(
                    t,
                    ("live-provider-refresh-quota", provider_idx),
                    t.tr("Refresh quota", "刷新额度"),
                    Some("RefreshIcon"),
                    cx,
                    move |this, _, cx| {
                        this.refresh_live_external_quotas(Some(&sk), true, cx);
                    },
                ))
            });
        box_card = box_card.child(conn_row(t.tr("Plan quota", "套餐额度"), quota_right, false));
    }

    // Follow preset updates toggle.
    if provider.preset_id.is_some() && !provider.is_read_only() {
        let pid = provider.id.clone();
        let next_follow = !provider.follow_preset_updates;
        box_card = box_card.child(conn_row(
            t.tr("Follow preset updates", "跟随预设更新"),
            row().child(switch_btn(
                t,
                ("live-provider-follow-preset", provider_idx),
                provider.follow_preset_updates,
                view.busy,
                cx,
                move |this, window, cx| {
                    this.execute_provider_mutation(
                        Mutation::SetFollowPreset {
                            provider_id: pid.clone(),
                            follow: next_follow,
                        },
                        window,
                        cx,
                    );
                },
            )),
            false,
        ));
    }

    // Advanced / Edit endpoints row.
    if !provider.is_read_only() && !view.busy {
        let edit_id = provider.id.clone();
        box_card = box_card.child(conn_row(
            t.tr("Endpoints & authentication", "接口地址与鉴权"),
            row()
                .gap(px(8.))
                .child(
                    div()
                        .font_family("JetBrains Mono")
                        .text_size(px(t.ui - 1.5))
                        .text_color(t.c("shell-muted"))
                        .child(SharedString::from(format_protocols_line(
                            &provider.protocols,
                        ))),
                )
                .child(secondary_btn(
                    t,
                    ("live-provider-conn-edit", provider_idx),
                    t.tr("Edit", "编辑"),
                    Some("PencilEdit02Icon"),
                    cx,
                    move |this, window, cx| {
                        this.open_edit_provider_editor(edit_id.clone(), window, cx);
                    },
                )),
            false,
        ));
    }

    col()
        .gap(px(6.))
        .child(
            div()
                .text_size(px(t.ui - 0.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-strong"))
                .child(t.tr("Connection", "连接与余额")),
        )
        .child(box_card)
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
        .child(if provider.disabled {
            status_pill(t, PillTone::Neutral, t.tr("Switched off", "已停用"))
        } else {
            provider_status_badge(t, provider)
        })
        .child(status_pill(
            t,
            PillTone::Neutral,
            provider_kind_label(t, provider.kind),
        ))
        .child(status_pill(
            t,
            PillTone::Neutral,
            auth_kind_label(t, provider.auth_kind),
        ));
    if provider.is_read_only() {
        meta_pills = meta_pills.child(status_pill(
            t,
            PillTone::Accent,
            t.tr("Managed by plugin", "插件托管"),
        ));
    }
    if let Some(ms) = provider.latency_ms {
        meta_pills = meta_pills.child(status_pill(t, PillTone::Neutral, &format!("{ms} ms")));
    }
    let toggle_pid = provider.id.clone();
    let next_disabled = !provider.disabled;
    let master_switch = row()
        .gap(px(6.))
        .child(
            div()
                .text_size(px(t.ui - 1.))
                .text_color(t.c("shell-muted"))
                .child(if provider.disabled {
                    t.tr("Off", "已关")
                } else {
                    t.tr("On", "已开")
                }),
        )
        .child(switch_btn(
            t,
            ("live-provider-detail-switch", provider_idx),
            !provider.disabled,
            view.busy,
            cx,
            move |this, window, cx| {
                this.execute_provider_mutation(
                    Mutation::ToggleProviderDisabled {
                        provider_id: toggle_pid.clone(),
                        disabled: next_disabled,
                    },
                    window,
                    cx,
                );
            },
        ));
    let detail_actions = (!view.busy).then(|| {
        let mut btns = row().gap(px(6.)).flex_wrap().child(master_switch);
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
                move |this, window, cx| {
                    this.execute_provider_mutation(
                        Mutation::SyncModels {
                            provider_id: sync_id.clone(),
                        },
                        window,
                        cx,
                    );
                },
            ));
        }
        if !provider.key_unconfirmed {
            let probe_id = provider.id.clone();
            btns = btns.child(secondary_btn(
                t,
                ("live-provider-probe", provider_idx),
                t.tr("Test connection", "测试连接"),
                Some("RefreshIcon"),
                cx,
                move |this, window, cx| {
                    this.execute_provider_mutation(
                        Mutation::ProbeProvider {
                            provider_id: probe_id.clone(),
                        },
                        window,
                        cx,
                    );
                },
            ));
        }
        let reload_id = provider.id.clone();
        btns = btns.child(ghost_btn(
            t,
            ("live-provider-reload", provider_idx),
            t.tr("Reload", "重新读取"),
            cx,
            move |this, window, cx| {
                this.execute_provider_mutation(
                    Mutation::GetProvider {
                        provider_id: reload_id.clone(),
                    },
                    window,
                    cx,
                );
            },
        ));
        btns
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

    if provider.key_unconfirmed {
        detail = detail.child(render_unconfirmed_key_alert(view, provider, cx));
    } else if let Some(err_kind) = provider.error_kind
        && !provider.disabled
    {
        let mut err_actions = row().gap(px(6.)).flex_wrap();
        if !view.busy && !view.preview {
            let retry_id = provider.id.clone();
            err_actions = err_actions.child(secondary_btn(
                t,
                ("live-provider-err-retry", provider_idx),
                t.tr("Retry", "重试"),
                Some("RefreshIcon"),
                cx,
                move |this, window, cx| {
                    this.execute_provider_mutation(
                        Mutation::ProbeProvider {
                            provider_id: retry_id.clone(),
                        },
                        window,
                        cx,
                    );
                },
            ));
            if !provider.is_read_only()
                && matches!(err_kind, ErrorKind::AuthInvalid | ErrorKind::AuthForbidden)
            {
                let key_id = provider.id.clone();
                err_actions = err_actions.child(ghost_btn(
                    t,
                    ("live-provider-err-key", provider_idx),
                    t.setting("providers.list.actionChangeKey"),
                    cx,
                    move |this, window, cx| this.open_key_editor(key_id.clone(), window, cx),
                ));
            }
            if !provider.is_read_only()
                && matches!(
                    err_kind,
                    ErrorKind::InvalidAddress
                        | ErrorKind::NotRunning
                        | ErrorKind::Timeout
                        | ErrorKind::RegionBlocked
                )
            {
                let edit_id = provider.id.clone();
                err_actions = err_actions.child(ghost_btn(
                    t,
                    ("live-provider-err-addr", provider_idx),
                    t.tr("Edit address", "修改地址"),
                    cx,
                    move |this, window, cx| {
                        this.open_edit_provider_editor(edit_id.clone(), window, cx)
                    },
                ));
            }
        }
        detail = detail.child(
            row()
                .justify_between()
                .flex_wrap()
                .gap(px(8.))
                .px(px(10.))
                .py(px(8.))
                .rounded(px(8.))
                .bg(t.c("settings-warn-bg"))
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .gap(px(6.))
                        .child(icon("Alert02Icon", 14., t.c("settings-warn-ink")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("settings-warn-ink"))
                                .child(if err_kind == ErrorKind::RegionBlocked {
                                    t.setting("providers.errors.regionBlockedDetail")
                                        .replace("{{status}}", "403")
                                        .replace("{{name}}", &provider.name)
                                } else {
                                    error_kind_hint(t, err_kind).to_owned()
                                }),
                        ),
                )
                .child(err_actions),
        );
    }

    if let Some(preview) = snapshot.sync_preview.as_ref()
        && preview.provider_id == provider.id
        && ui.dismissed_sync_token != Some(preview.sync_token.as_str())
    {
        detail = detail.child(render_sync_preview_panel(view, provider, preview, ui, cx));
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

    detail = detail.child(render_connection_section(
        view,
        provider_idx,
        provider,
        ui.catalog,
        cx,
    ));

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
    let add_model_btn = (!view.busy).then(|| {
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
        for (idx, model) in filtered.iter().take(ui.visible).enumerate() {
            let protected_by = snapshot.model_protected_by(&provider.id, &model.id);
            list = list.child(render_model_row(
                view,
                ModelRowCtx {
                    provider_idx,
                    model_idx: idx,
                    provider,
                    model,
                    protected_by: &protected_by,
                },
                cx,
            ));
        }
        if filtered.len() > ui.visible || ui.visible > MAX_VISIBLE_MODELS {
            let rest = filtered.len().saturating_sub(ui.visible);
            let key = if rest == 0 {
                "providers.models.fewer"
            } else if rest == 1 {
                "providers.models.moreModels_one"
            } else {
                "providers.models.moreModels_other"
            };
            let label = t.setting(key).replace("{{count}}", &rest.to_string());
            let id = provider.id.clone();
            let next = if rest > 0 {
                ui.visible + MAX_VISIBLE_MODELS
            } else {
                MAX_VISIBLE_MODELS
            };
            list = list.child(
                row()
                    .justify_center()
                    .px(px(12.))
                    .py(px(8.))
                    .child(ghost_btn(
                        t,
                        "provider-models-more",
                        &label,
                        cx,
                        move |this, _, cx| {
                            this.live_settings.agents_extra.controls.page.provider_limit =
                                Some((id.clone(), filter, next));
                            cx.notify();
                        },
                    )),
            );
        }
        detail = detail.child(list);
    }

    // GoneRow: batch-disable enabled models no longer listed upstream (matching upstream ProviderModelsSection).
    let gone_ids: Vec<String> = provider
        .models
        .iter()
        .filter(|m| m.enabled && m.missing_upstream)
        .map(|m| m.id.clone())
        .collect();
    if !gone_ids.is_empty() && !view.busy {
        let gone_text = if gone_ids.len() == 1 {
            if t.zh {
                format!("{} 已从上游模型列表移除。", gone_ids[0])
            } else {
                format!("{} is no longer listed upstream.", gone_ids[0])
            }
        } else if t.zh {
            format!("有 {} 个已启用模型不再存在于上游列表。", gone_ids.len())
        } else {
            format!(
                "{} enabled models are no longer listed upstream.",
                gone_ids.len()
            )
        };
        let pid = provider.id.clone();
        detail = detail.child(
            row()
                .justify_between()
                .flex_wrap()
                .gap(px(8.))
                .px(px(12.))
                .py(px(8.))
                .rounded(px(8.))
                .bg(t.c("settings-warn-bg"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("settings-warn-ink"))
                        .child(SharedString::from(gone_text)),
                )
                .child(secondary_btn(
                    t,
                    ("live-provider-clear-gone", provider_idx),
                    t.tr("Take out of menu", "从菜单移除"),
                    None,
                    cx,
                    move |this, window, cx| {
                        this.execute_provider_mutation(
                            Mutation::BatchSetModels {
                                provider_id: pid.clone(),
                                model_ids: gone_ids.clone(),
                                enabled: false,
                                replace_with_id: None,
                            },
                            window,
                            cx,
                        );
                    },
                )),
        );
    }

    if !provider.models.is_empty() && !provider.is_read_only() {
        let id = provider.id.clone();
        detail = detail.child(gateway::new_models(
            t,
            view.open_menu,
            provider.new_models,
            view.busy,
            cx,
            move |this, policy, window, cx| {
                this.execute_provider_mutation(
                    Mutation::SetNewModels {
                        provider_id: id.clone(),
                        policy,
                    },
                    window,
                    cx,
                );
            },
        ));
    }

    if !provider.is_read_only() && !view.busy {
        let rm_pid = provider.id.clone();
        detail = detail.child(row().justify_end().pt(px(4.)).child(danger_btn(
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
        )));
    }

    detail
}

fn render_providers_library(
    view: ViewCtx,
    snapshot: &Snapshot,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = view.t;
    let status_width = if view.narrow { 90. } else { 148. };
    let balance_width = 104.;
    let columns = |element: Div| {
        element
            .pl(px(12.))
            .pr(px(10.))
            .gap(px(if view.narrow { 6. } else { 12. }))
    };

    let turned_on: Vec<&ProviderItem> = snapshot.providers.iter().filter(|p| p.turned_on).collect();
    let mut wrap = col().gap(px(8.));
    if !turned_on.is_empty() {
        let names = turned_on
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>()
            .join(if t.zh { "、" } else { ", " });
        let first_id = turned_on[0].id.clone();
        let notice_text = if t.zh {
            format!("已为各智能体启用 {names}，可随时用右侧开关关闭。")
        } else {
            format!("{names} was turned on for your agents. Switch it off anytime on the right.")
        };
        wrap = wrap.child(
            row()
                .justify_between()
                .gap(px(8.))
                .px(px(12.))
                .py(px(8.))
                .rounded(px(9.))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .gap(px(8.))
                        .child(icon("InformationCircleIcon", 15., t.c("shell-muted")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("shell-ink"))
                                .child(SharedString::from(notice_text)),
                        ),
                )
                .when(!view.busy, |el| {
                    el.child(ghost_btn(
                        t,
                        "live-providers-dismiss-turned-on",
                        t.tr("Got it", "知道了"),
                        cx,
                        move |this, window, cx| {
                            this.execute_provider_mutation(
                                Mutation::DismissTurnedOn {
                                    provider_id: first_id.clone(),
                                },
                                window,
                                cx,
                            );
                        },
                    ))
                }),
        );
    }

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
                .child(t.tr("In menu / Status", "模型与状态")),
        )
        .when(!view.narrow, |el| {
            el.child(
                div()
                    .w(px(balance_width))
                    .child(t.setting("providers.list.colBalance")),
            )
        })
        .child(div().w(px(38.)))
        .child(div().w(px(14.)));
    let mut table = card(t, false).child(head);
    for (idx, provider) in snapshot.providers.iter().enumerate() {
        let id = provider.id.clone();
        let has_problem = !provider.disabled
            && (provider.key_unconfirmed
                || matches!(
                    provider.status,
                    ConnectionState::AuthError
                        | ConnectionState::Error
                        | ConnectionState::Unreachable
                ));

        let middle_cell = if provider.disabled {
            div()
                .w(px(status_width))
                .truncate()
                .text_color(t.c("shell-faint"))
                .child(t.tr("Switched off", "已停用"))
                .into_any_element()
        } else if provider.key_unconfirmed {
            row()
                .w(px(status_width))
                .child(status_pill(
                    t,
                    PillTone::Warning,
                    t.tr("Confirm key", "待确认密钥"),
                ))
                .into_any_element()
        } else if has_problem {
            row()
                .w(px(status_width))
                .child(provider_status_badge(t, provider))
                .into_any_element()
        } else {
            let first_enabled = provider
                .models
                .iter()
                .find(|m| m.enabled && !m.missing_upstream)
                .or_else(|| provider.models.iter().find(|m| m.enabled));
            let summary = match first_enabled {
                Some(m) => {
                    let base = m.name.as_deref().unwrap_or(&m.id);
                    if provider.enabled_model_count > 1 {
                        format!("{base} +{}", provider.enabled_model_count - 1)
                    } else {
                        base.to_owned()
                    }
                }
                None => t.tr("None in menu", "未启用模型").to_owned(),
            };
            row()
                .w(px(status_width))
                .gap(px(4.))
                .child(div().flex_1().min_w_0().truncate().child(summary))
                .when(provider.missing_model_count > 0, |el| {
                    el.child(status_pill(
                        t,
                        PillTone::Warning,
                        &if t.zh {
                            format!("{} 失效", provider.missing_model_count)
                        } else {
                            format!("{} gone", provider.missing_model_count)
                        },
                    ))
                })
                .when(
                    provider.missing_model_count == 0 && provider.new_model_count > 0,
                    |el| {
                        el.child(status_pill(
                            t,
                            PillTone::Accent,
                            &format!("+{}", provider.new_model_count),
                        ))
                    },
                )
                .into_any_element()
        };

        let balance_cell = if has_problem && !view.busy && !view.preview {
            let target = provider.id.clone();
            let is_unconfirmed = provider.key_unconfirmed;
            let is_auth = !is_unconfirmed && provider.status == ConnectionState::AuthError;
            let label = if is_unconfirmed {
                t.tr("Confirm key", "确认密钥")
            } else if is_auth {
                t.setting("providers.list.actionChangeKey")
            } else {
                t.setting("providers.errors.actionRetry")
            };
            div().w(px(balance_width)).child(secondary_btn(
                t,
                ("provider-row-action", idx),
                label,
                None,
                cx,
                move |this, window, cx| {
                    cx.stop_propagation();
                    if is_unconfirmed {
                        this.select_live_provider(target.clone(), cx);
                    } else if is_auth
                        && !this.live_providers.snapshot.as_ref().is_some_and(|s| {
                            s.providers
                                .iter()
                                .any(|p| p.id == target && p.is_read_only())
                        })
                    {
                        this.open_key_editor(target.clone(), window, cx);
                    } else {
                        this.execute_provider_mutation(
                            Mutation::ProbeProvider {
                                provider_id: target.clone(),
                            },
                            window,
                            cx,
                        );
                    }
                },
            ))
        } else {
            let balance_text = provider.balance.as_ref().map_or_else(
                || {
                    if provider.is_local {
                        t.setting("providers.list.localInline").to_owned()
                    } else {
                        t.setting("providers.list.noBalance").to_owned()
                    }
                },
                |value| format_balance(t, value),
            );
            div().w(px(balance_width)).truncate().child(balance_text)
        };

        let switch_pid = provider.id.clone();
        let next_disabled = !provider.disabled;
        let row_switch = div()
            .id(("live-provider-row-switch-wrap", idx))
            .w(px(38.))
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(switch_btn(
                t,
                ("live-provider-row-switch", idx),
                !provider.disabled,
                view.busy,
                cx,
                move |this, window, cx| {
                    cx.stop_propagation();
                    this.execute_provider_mutation(
                        Mutation::ToggleProviderDisabled {
                            provider_id: switch_pid.clone(),
                            disabled: next_disabled,
                        },
                        window,
                        cx,
                    );
                },
            ));

        table = table.child(
            columns(row().min_h(px(42.)))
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
                                .text_color(if provider.disabled {
                                    t.c("shell-muted")
                                } else {
                                    t.c("shell-ink")
                                })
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
                .child(middle_cell)
                .when(!view.narrow, |el| el.child(balance_cell))
                .child(row_switch)
                .child(icon("ArrowRight01Icon", 14., t.c("shell-faint")))
                .on_click(
                    cx.listener(move |this, _, _, cx| this.select_live_provider(id.clone(), cx)),
                ),
        );
    }
    wrap.child(table)
}

fn render_discovered_section(
    view: ViewCtx,
    snapshot: &Snapshot,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = view.t;
    let mut items = col().gap(px(6.)).mb(px(8.));
    if !view.busy {
        let mut scan_bar = row().flex_wrap().gap(px(6.)).child(ghost_btn(
            t,
            "provider-scan",
            if snapshot.discovered_checked {
                t.tr("Rescan all agents", "重新扫描全部智能体")
            } else {
                t.tr("Scan agent configs", "扫描已有智能体配置")
            },
            cx,
            |this, _, cx| this.discover_live_providers(cx),
        ));
        for (idx, agent) in snapshot.agents.iter().enumerate() {
            let aid = agent.agent_id.clone();
            let label = if t.zh {
                format!("扫描 {}", agent.name)
            } else {
                format!("Scan {}", agent.name)
            };
            scan_bar = scan_bar.child(ghost_btn(
                t,
                ("provider-scan-agent", idx),
                &label,
                cx,
                move |this, _, cx| this.discover_agent_providers(aid.clone(), cx),
            ));
        }
        items = items.child(scan_bar);
    }
    for (i, candidate) in snapshot.discovered.iter().enumerate() {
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
                .px(px(12.))
                .py(px(8.))
                .rounded(px(9.))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(icon("File01Icon", 14., t.c("shell-muted")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-ink"))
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
                        move |this, window, cx| {
                            this.open_import_discovered_editor(id.clone(), window, cx);
                        },
                    ))
                }),
        );
    }
    items
}

fn official_row(
    this: &Workbench,
    agent: &crate::providers_live::AgentProviders,
    busy: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let panel = this
        .live_settings
        .agents_extra
        .controls
        .panels
        .get(&agent.agent_id);
    let native = panel.map_or_else(
        || matches!(agent.harness_id.as_str(), "opencode" | "pi"),
        |p| p.model_providers.is_some(),
    );
    let status = this
        .live_settings
        .agents_overview
        .as_ref()
        .and_then(|all| all.agents.iter().find(|a| a.id == agent.agent_id));
    let signed_out = !native
        && status.is_some_and(|s| {
            s.state == "sign_in" && s.account_label.is_none() && s.account_email.is_none()
        });
    let summary = status
        .map(|a| {
            [
                a.account_label.as_deref(),
                a.account_tier.as_deref(),
                a.account_email.as_deref(),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ")
        })
        .unwrap_or_default();
    let title = if native {
        t.setting("agents.modelProviders.officialRow.nativeTitle")
    } else {
        t.setting("agents.modelProviders.officialRow.officialTitle")
    };
    let subtitle = match (agent.official_disabled, native) {
        (true, true) => t.setting("agents.modelProviders.officialRow.disabledNativeSubtitle"),
        (true, false) => t.setting("agents.modelProviders.officialRow.disabledSubtitle"),
        (false, true) => t.setting("agents.modelProviders.officialRow.nativeActiveSubtitle"),
        (false, false) if signed_out => {
            t.setting("agents.modelProviders.officialRow.signedOutSubtitle")
        }
        (false, false) if !summary.is_empty() => &summary,
        (false, false) => t.setting("agents.modelProviders.officialRow.signedInSubtitle"),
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
                        .child(subtitle.to_owned()),
                ),
        )
        .when(signed_out && !agent.official_disabled, |el| {
            el.child(status_pill(
                t,
                PillTone::Warning,
                t.setting("agents.modelProviders.officialRow.notSignedInPill"),
            ))
        })
        .child(switch_btn(
            t,
            "agent-official-enabled",
            !agent.official_disabled,
            busy,
            cx,
            move |this, window, cx| {
                this.execute_provider_mutation(
                    Mutation::SetOfficialDisabled {
                        agent_id: id.clone(),
                        disabled,
                    },
                    window,
                    cx,
                )
            },
        ))
}

#[allow(clippy::too_many_arguments)]
fn render_agent_binding_settings(
    this: &Workbench,
    busy: bool,
    action_key: usize,
    agent: &crate::providers_live::AgentProviders,
    provider: &ProviderItem,
    bound: &AgentBinding,
    needs_conversion_toggle: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let open = this.settings.open_menu;
    let mut panel = col()
        .px(px(16.))
        .py(px(10.))
        .gap(px(10.))
        .bg(t.c("bg-subtle"))
        .border_t_1()
        .border_color(t.c("border-subtle"));

    let models = this
        .live_settings
        .agents_extra
        .controls
        .page
        .models_for(&agent.agent_id);
    let upstream: std::collections::HashMap<_, _> = models
        .into_iter()
        .flat_map(|table| &table.rows)
        .filter(|row| row.source_id == provider.id && !row.upstream.is_empty())
        .map(|row| (row.model_id.as_str(), &row.upstream))
        .collect();
    let implicit = !provider
        .models
        .iter()
        .any(|m| m.enabled && !m.missing_upstream)
        && models.is_some_and(|table| table.implicit_models.contains(&provider.id));
    let offered = provider
        .models
        .iter()
        .filter(|m| !provider.disabled && (m.enabled || implicit) && !m.missing_upstream);
    let mut choices = vec![(
        String::new(),
        t.setting("agents.modelProviders.followSessionModel")
            .to_owned(),
        None,
    )];
    for model in offered {
        let hint = upstream.get(model.id.as_str()).copied().cloned();
        choices.push((
            model.id.clone(),
            model.name.clone().unwrap_or_else(|| model.id.clone()),
            hint,
        ));
    }
    for (menu, label, chosen, fast) in [
        (
            "live-bind-fast",
            "agents.modelProviders.fastModel",
            bound.fast_model.as_deref(),
            true,
        ),
        (
            "live-bind-sub",
            "agents.modelProviders.subagentModel",
            bound.subagent_model.as_deref(),
            false,
        ),
    ] {
        if fast && agent.harness_id != "claude-code" {
            continue;
        }
        let value = chosen.unwrap_or_default();
        let active = choices.iter().position(|(id, _, _)| id == value);
        let current = active.map_or_else(
            || value.to_owned(),
            |index| {
                let (_, name, from) = &choices[index];
                from.as_ref()
                    .map_or_else(|| name.clone(), |source| format!("{name} · {source}"))
            },
        );
        let trigger = if busy {
            status_pill(t, PillTone::Neutral, &current).into_any_element()
        } else {
            super::controls::select_trigger(t, menu, open, None, &current, cx).into_any_element()
        };
        panel = panel.child(
            row()
                .gap(px(12.))
                .justify_between()
                .child(super::controls::row_label(t, t.setting(label), None))
                .child(trigger),
        );
        if open == Some(menu) && !busy {
            let mut options = choices.clone();
            if active.is_none() {
                options.insert(1, (value.to_owned(), value.to_owned(), None));
            }
            let refs: Vec<_> = options
                .iter()
                .enumerate()
                .map(|(i, (_, name, hint))| (i, name.as_str(), hint.as_deref()))
                .collect();
            let ids: Vec<_> = options
                .iter()
                .map(|(id, _, _)| (!id.is_empty()).then(|| id.clone()))
                .collect();
            let aid = agent.agent_id.clone();
            let pid = provider.id.clone();
            panel = panel.child(super::controls::inline_select_menu(
                t,
                menu,
                active.unwrap_or(1),
                &refs,
                cx,
                move |this, i, window, cx| {
                    let change = UpdateBindingMutation {
                        agent_id: aid.clone(),
                        provider_id: pid.clone(),
                        fast_model: fast.then(|| ids[i].clone()),
                        subagent_model: (!fast).then(|| ids[i].clone()),
                        context_window: None,
                        convert: None,
                        terminal_enabled: None,
                    };
                    this.execute_provider_mutation(
                        Mutation::UpdateBinding(Box::new(change)),
                        window,
                        cx,
                    );
                },
            ));
        }
    }
    let context = bound.context_window;
    let title = t.setting("agents.modelProviders.contextAuto");
    let text = context
        .map(format_context_tokens)
        .unwrap_or_else(|| title.to_owned());
    let trigger = if busy {
        status_pill(t, PillTone::Neutral, &text).into_any_element()
    } else {
        super::controls::select_trigger(t, "live-bind-ctx", open, None, &text, cx)
            .into_any_element()
    };
    panel = panel.child(
        row()
            .gap(px(12.))
            .justify_between()
            .child(super::controls::row_label(
                t,
                t.setting("agents.modelProviders.contextLength"),
                None,
            ))
            .child(trigger),
    );
    if open == Some("live-bind-ctx") && !busy {
        let mut sizes = CONTEXT_WINDOW_PRESETS.to_vec();
        if let Some(n) = context
            && !sizes.contains(&n)
        {
            sizes.push(n);
            sizes.sort_unstable();
        }
        let labels: Vec<_> = sizes.iter().copied().map(format_context_tokens).collect();
        let mut choices = vec![(None, title, None)];
        choices.extend(
            sizes
                .into_iter()
                .zip(&labels)
                .map(|(v, label)| (Some(v), label.as_str(), None)),
        );
        let aid = agent.agent_id.clone();
        let pid = provider.id.clone();
        panel = panel.child(super::controls::inline_select_menu(
            t,
            "live-bind-ctx-item",
            context,
            &choices,
            cx,
            move |this, value, window, cx| {
                this.execute_provider_mutation(
                    Mutation::UpdateBinding(Box::new(UpdateBindingMutation {
                        agent_id: aid.clone(),
                        provider_id: pid.clone(),
                        fast_model: None,
                        subagent_model: None,
                        context_window: Some(value),
                        convert: None,
                        terminal_enabled: None,
                    })),
                    window,
                    cx,
                );
            },
        ));
    }

    if needs_conversion_toggle {
        let aid = agent.agent_id.clone();
        let pid = provider.id.clone();
        let next_convert = !bound.convert;
        panel = panel.child(
            row()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-ink"))
                        .child(t.tr("Protocol conversion", "启用协议转换")),
                )
                .child(switch_btn(
                    t,
                    ("live-bind-convert-switch", action_key),
                    bound.convert,
                    busy,
                    cx,
                    move |this, window, cx| {
                        this.execute_provider_mutation(
                            Mutation::UpdateBinding(Box::new(UpdateBindingMutation {
                                agent_id: aid.clone(),
                                provider_id: pid.clone(),
                                fast_model: None,
                                subagent_model: None,
                                context_window: None,
                                convert: Some(next_convert),
                                terminal_enabled: None,
                            })),
                            window,
                            cx,
                        );
                    },
                )),
        );
    } else if agent.supports_terminal_config {
        let aid = agent.agent_id.clone();
        let pid = provider.id.clone();
        let next_term = !bound.terminal_enabled;
        panel = panel.child(
            row()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-ink"))
                        .child(t.tr("Sync to terminal CLI config", "同步写入终端 CLI 配置")),
                )
                .child(switch_btn(
                    t,
                    ("live-bind-terminal-switch", action_key),
                    bound.terminal_enabled,
                    busy,
                    cx,
                    move |this, window, cx| {
                        this.execute_provider_mutation(
                            Mutation::UpdateBinding(Box::new(UpdateBindingMutation {
                                agent_id: aid.clone(),
                                provider_id: pid.clone(),
                                fast_model: None,
                                subagent_model: None,
                                context_window: None,
                                convert: None,
                                terminal_enabled: Some(next_term),
                            })),
                            window,
                            cx,
                        );
                    },
                )),
        );
    }

    let detail_pid = provider.id.clone();
    panel.child(row().justify_end().child(ghost_btn(
        t,
        ("live-bind-open-detail", action_key),
        t.tr("Open provider settings", "打开服务商详情"),
        cx,
        move |this, _, cx| {
            this.live_providers.selected_provider_id = Some(detail_pid.clone());
            this.live_providers.browsing = false;
            this.settings.open_section(super::SectionId::Providers);
            cx.notify();
        },
    )))
}

fn render_agent_card(
    this: &Workbench,
    narrow: bool,
    busy: bool,
    agent_idx: usize,
    snapshot: &Snapshot,
    expanded_binding: Option<&(String, String)>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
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
            move |this, window, cx| {
                this.execute_provider_mutation(
                    Mutation::SetDefaultOfficial {
                        agent_id: agent_id.clone(),
                    },
                    window,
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
        .child(gateway::source(this, agent, busy, cx));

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
        let is_expanded = binding.is_some()
            && expanded_binding
                .is_some_and(|(aid, pid)| aid == &agent.agent_id && pid == &provider.id);
        let mut actions = row().gap(px(6.)).flex_wrap();
        if !busy {
            if let Some(bound) = binding {
                {
                    let aid = agent.agent_id.clone();
                    let pid = provider.id.clone();
                    actions = actions.child(ghost_btn(
                        t,
                        ("live-agent-expand", action_key),
                        if is_expanded {
                            t.tr("Hide options", "收起选项")
                        } else {
                            t.tr("Options", "选项")
                        },
                        cx,
                        move |this, _, cx| {
                            this.live_settings.agents_extra.controls.page.gateway_closed = true;
                            this.toggle_agent_binding_expanded(aid.clone(), pid.clone(), cx);
                        },
                    ));
                }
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
                        move |this, window, cx| {
                            this.execute_provider_mutation(
                                Mutation::SetDefaultProvider {
                                    agent_id: agent_id.clone(),
                                    provider_id: provider_id.clone(),
                                    model: model.clone(),
                                },
                                window,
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
                        move |this, window, cx| {
                            this.execute_provider_mutation(
                                Mutation::SetConvert {
                                    agent_id: agent_id.clone(),
                                    provider_id: provider_id.clone(),
                                    convert: next_convert,
                                },
                                window,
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
                    move |this, window, cx| {
                        this.execute_provider_mutation(
                            Mutation::Unbind {
                                agent_id: agent_id.clone(),
                                provider_id: provider_id.clone(),
                            },
                            window,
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
                    move |this, window, cx| {
                        this.execute_provider_mutation(
                            Mutation::Bind {
                                agent_id: agent_id.clone(),
                                provider_id: provider_id.clone(),
                            },
                            window,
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
        if is_expanded && let Some(bound) = binding {
            box_card = box_card.child(render_agent_binding_settings(
                this,
                busy,
                action_key,
                agent,
                provider,
                bound,
                needs_conversion_toggle,
                cx,
            ));
        }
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
    this.load_live_providers(cx);
    if this.live.is_none() {
        this.live_providers
            .include_preview_agent(agent_id, name, harness);
    }
    let t = this.theme;
    let state = &this.live_providers;
    // The host derives this list from the harness protocol catalog.
    if state
        .snapshot
        .as_ref()
        .is_some_and(|s| !s.agents.iter().any(|a| a.agent_id == agent_id))
    {
        return None;
    }
    let gateway = this
        .live_settings
        .agents_extra
        .controls
        .panels
        .get(agent_id)
        .and_then(|p| p.gateway.as_ref());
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
        let expanded_binding = state.expanded_agent_binding.clone();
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
        let agent_discovered: Vec<_> = snapshot
            .discovered
            .iter()
            .filter(|d| d.agent_id == agent_id && gateway.is_none_or(|g| g.address != d.host_label))
            .cloned()
            .collect();
        if !agent_discovered.is_empty() && !busy {
            let first_id = agent_discovered[0].opaque_id.clone();
            let names = agent_discovered
                .iter()
                .map(|d| d.display_name.as_str())
                .collect::<Vec<_>>()
                .join(if t.zh { "、" } else { ", " });
            let msg = if t.zh {
                format!("检测到 {names} 的本机配置，可直接导入。")
            } else {
                format!("Detected local config for {names}. Import to use here.")
            };
            group = group.child(
                row()
                    .mb(px(8.))
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(9.))
                    .bg(t.c("bg-subtle"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(icon("File01Icon", 14., t.c("shell-muted")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-ink"))
                            .child(SharedString::from(msg)),
                    )
                    .child(secondary_btn(
                        t,
                        "agent-import-discovered",
                        t.setting("providers.discovered.importButton"),
                        None,
                        cx,
                        move |this, window, cx| {
                            this.settings.open_section(super::SectionId::Providers);
                            this.open_import_discovered_editor(first_id.clone(), window, cx);
                        },
                    )),
            );
        }
        if let Some(index) = snapshot.agents.iter().position(|a| a.agent_id == agent_id)
            && !snapshot.providers.is_empty()
        {
            let needs_bridge_card = snapshot.agents[index].bindings.iter().any(|b| {
                matches!(
                    b.route,
                    ProviderRoute::Convert { .. }
                        | ProviderRoute::Unavailable {
                            reason: RouteUnavailableReason::ConversionDisabled,
                            ..
                        }
                )
            }) || state.bridge.is_installing()
                || state
                    .bridge
                    .snapshot
                    .as_ref()
                    .is_some_and(|s| s.state == BridgePhase::Failed);
            group = group.child(render_agent_card(
                this,
                narrow,
                busy,
                index,
                snapshot,
                expanded_binding.as_ref(),
                cx,
            ));
            if this.live.is_some() && needs_bridge_card {
                this.load_provider_bridge(cx);
                let state = bridge::BridgeCardState::from_workbench(this);
                group = group.child(bridge::render_bridge_card(t, narrow, &state, cx));
            }
        } else {
            group = group.child(
                card(t, false)
                    .when_some(
                        snapshot.agents.iter().find(|a| a.agent_id == agent_id),
                        |c, agent| c.child(gateway::source(this, agent, busy, cx)),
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
        self.refresh_provider_balances_if_needed(cx);
        if self.live_providers.editor.is_some() {
            self.ensure_provider_inputs(window, cx);
        }
        let t = self.theme;
        let narrow = self.settings.narrow_page;
        let preview = self.live.is_none();
        let ready = preview || self.services_ready();
        let busy = self.live_providers.is_busy();
        let view = ViewCtx {
            open_menu: self.settings.open_menu,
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
                    t.setting("providers.list.emptySubtitle"),
                    cx,
                    |this, window, cx| this.close_provider_editor(window, cx),
                ));
            } else if let Some(index) = selected
                && let Some(snapshot) = &self.live_providers.snapshot
            {
                let provider = &snapshot.providers[index];
                let id = provider.id.clone();
                let return_to_role = self
                    .live_settings
                    .agents_extra
                    .controls
                    .page
                    .role_provider
                    .as_ref()
                    == Some(&id);
                page = page.child(subpage_header(
                    t,
                    "provider-detail-back",
                    if return_to_role {
                        t.setting("sections.roles")
                    } else {
                        title
                    },
                    &provider.name,
                    provider.host_label.as_deref().unwrap_or_default(),
                    cx,
                    move |this, window, cx| {
                        this.cancel_provider_mutation(window, cx);
                        this.select_live_provider(id.clone(), cx);
                        if return_to_role {
                            this.settings.open_section(super::SectionId::Roles);
                            cx.notify();
                        }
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
                            row()
                                .gap(px(6.))
                                .when(!preview, |r| {
                                    r.child(ghost_btn(
                                        t,
                                        "live-providers-refresh-header",
                                        t.tr("Refresh", "刷新"),
                                        cx,
                                        |this, _, cx| this.refresh_live_providers(cx),
                                    ))
                                })
                                .child(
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
                                ),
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
        let catalog = self.live_providers.catalog.clone();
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
            return page.child(
                card(t, false).mt(px(14.)).child(render_provider_detail(
                    view,
                    index,
                    &snapshot,
                    LibraryUi {
                        filter: model_filter,
                        visible: self
                            .live_settings
                            .agents_extra
                            .controls
                            .page
                            .provider_limit
                            .as_ref()
                            .filter(|(id, filter, _)| {
                                *id == snapshot.providers[index].id && *filter == model_filter
                            })
                            .map_or(MAX_VISIBLE_MODELS, |(_, _, n)| *n),
                        catalog: catalog.as_ref(),
                        sync_selection: sync_selection.as_ref(),
                        sync_pages: self
                            .live_settings
                            .agents_extra
                            .controls
                            .page
                            .sync_pages
                            .as_ref(),
                        dismissed_sync_token: dismissed_sync_token.as_deref(),
                    },
                    cx,
                )),
            );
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
            && (!snapshot.discovered_checked
                || !snapshot.discovered.is_empty()
                || !snapshot.agents.is_empty())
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
