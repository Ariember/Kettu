//! Settings > Agents: faithful GPUI port of the upstream Agents settings page,
//! agent detail subpage, and add-agent flow for both `--live` and isolated preview.
mod add;
pub(crate) use add::AddDialog;
mod bridge_panels;
mod capabilities;
mod google;
mod harness_settings;
mod keys;
pub(crate) use keys::KeyDialog;
mod models;
mod providers_panel;
mod proxy;
mod signin;
mod usage_reset;
pub(crate) use proxy::AgentProxyEditor;

pub(super) use crate::ui::agents::agent_mark;
use gpui::{
    AnyElement, BoxShadow, Context, Div, Entity, FontWeight, Hsla, SharedString, Window, div,
    prelude::*, px,
};
use gpui_component::input::{Input, InputState};
use serde_json::json;

use crate::{
    Workbench,
    settings_live::{
        DEFAULT_MAX_PINNED_MODELS, LiveAddableHarness, LiveAgentConfigPlace, LiveAgentTaskConfirm,
        LiveAutoCompactLoad, LiveAutoCompactSettings, LiveEnvironmentInfo, LiveIdleReleaseState,
        LiveSettingsAgent, LiveSettingsChoice, LiveSettingsLimit, format_compact_value,
        format_size_bytes, move_pinned_model, toggle_pinned_model,
    },
    ui::{Theme, col, icon, row},
};

use super::{
    IdleReleaseMode, LightModelPref, PreviewAgentProfile, SectionId, SubPage, ThinkingModelPref,
    controls::{
        PillTone, card, danger_btn, empty_state_card, first_group_head, ghost_btn, group_head,
        inline_select_menu, page_header, primary_btn, row_label, secondary_btn, segmented,
        select_trigger, select_trigger_lead, setting_block_row, setting_row, status_pill,
        switch_btn,
    },
};

const AGENT_COLORS: [&str; 6] = ["teal", "violet", "amber", "rose", "green", "slate"];
const OUT_OF_VIEW_MINUTES: [u16; 5] = [1, 5, 15, 30, 60];
const IN_VIEW_MINUTES: [u16; 4] = [5, 15, 30, 60];
const IDLE_LIMITS: [Option<u8>; 5] = [None, Some(1), Some(2), Some(3), Some(5)];

struct AgentViewItem {
    id: String,
    proxy: Option<crate::settings_live::system::network::Proxy>,
    name: String,
    harness_id: String,
    harness_name: String,
    is_default: bool,
    disabled: bool,
    color: Option<String>,
    state: String,
    detail: Option<String>,
    version: Option<String>,
    account_kind: String,
    account_email: Option<String>,
    account_label: Option<String>,
    account_tier: Option<String>,
    reports_limits: bool,
    limits_reason: Option<String>,
    limits_error: Option<String>,
    observed_at: Option<i64>,
    primary_limit: Option<LiveSettingsLimit>,
    limits: Vec<LiveSettingsLimit>,
    exhausted_secondary: Vec<String>,
    api_key_set: Option<bool>,
    can_logout: bool,
    signed_in: bool,
    shares_sign_in: bool,
    sign_in_methods: Vec<crate::settings_live::AgentSignInMethod>,
    google_sign_in: Option<crate::settings_live::GoogleSignIn>,
    isolation_mode: Option<String>,
    isolation_shared_config: Option<bool>,
    takes_start_mode: bool,
    takes_optional_permission_modes: bool,
    start_mode: Option<String>,
    modes: Vec<LiveSettingsChoice>,
    models: Vec<LiveSettingsChoice>,
    pinned_models: Vec<String>,
    takes_auto_compact: bool,
    update_available: bool,
    update_version: Option<String>,
    update_skipped: bool,
    update_checked_at: Option<i64>,
    cli_command: Option<String>,
    cli_found: Option<bool>,
    cli_version: Option<String>,
    cli_problem: Option<String>,
    cli_minimum_version: Option<String>,
    cli_checkable: bool,
    can_install: bool,
    can_update: bool,
    managed_update_version: Option<String>,
    update_downgrade: bool,
    task_kind: Option<String>,
    task_state: Option<String>,
    task_method: Option<String>,
    task_has_error: bool,
    can_be_light_task: bool,
    preview_model_idx: Option<usize>,
    preview_compact_pct: Option<u8>,
}

impl From<&LiveSettingsAgent> for AgentViewItem {
    fn from(a: &LiveSettingsAgent) -> Self {
        Self {
            id: a.id.clone(),
            proxy: a.proxy.clone(),
            name: a.name.clone(),
            harness_id: a.harness_id.clone(),
            harness_name: a.harness_name.clone(),
            is_default: a.is_default,
            disabled: a.disabled,
            color: a.color.clone(),
            state: a.state.clone(),
            detail: a.detail.clone(),
            version: a.version.clone(),
            account_kind: a.account_kind.clone(),
            account_email: a.account_email.clone(),
            account_label: a.account_label.clone(),
            account_tier: a.account_tier.clone(),
            reports_limits: a.reports_limits,
            limits_reason: a.limits_reason.clone(),
            limits_error: a.limits_error.clone(),
            observed_at: a.observed_at,
            primary_limit: a.primary_limit.clone(),
            limits: a.limits.clone(),
            exhausted_secondary: a.exhausted_secondary.clone(),
            api_key_set: a.api_key_set,
            can_logout: a.can_logout,
            signed_in: a.signed_in,
            shares_sign_in: a.shares_sign_in,
            sign_in_methods: a.sign_in_methods.clone(),
            google_sign_in: a.google_sign_in.clone(),
            isolation_mode: a.isolation_mode.clone(),
            isolation_shared_config: a.isolation_shared_config,
            takes_start_mode: a.takes_start_mode,
            takes_optional_permission_modes: a.takes_optional_permission_modes,
            start_mode: a.start_mode.clone(),
            modes: a.modes.clone(),
            models: a.models.clone(),
            pinned_models: a.pinned_models.clone(),
            takes_auto_compact: a.takes_auto_compact,
            update_available: a.update_available,
            update_version: a.update_version.clone(),
            update_skipped: a.update_skipped,
            update_checked_at: a.update_checked_at,
            cli_command: a.cli_command.clone(),
            cli_found: a.cli_found,
            cli_version: a.cli_version.clone(),
            cli_problem: a.cli_problem.clone(),
            cli_minimum_version: a.cli_minimum_version.clone(),
            cli_checkable: a.cli_checkable,
            can_install: a.can_install,
            can_update: a.can_update,
            managed_update_version: a.managed_update_version.clone(),
            update_downgrade: a.update_downgrade,
            task_kind: a.task_kind.clone(),
            task_state: a.task_state.clone(),
            task_method: a.task_method.clone(),
            task_has_error: a.task_has_error,
            can_be_light_task: a.can_be_light_task,
            preview_model_idx: None,
            preview_compact_pct: None,
        }
    }
}

pub(super) fn preview_models_for(harness_id: &str) -> Vec<LiveSettingsChoice> {
    let list: &[(&str, &str)] = match harness_id {
        "claude-code" => &[
            ("claude-sonnet-4-6", "Claude Sonnet 4.6"),
            ("claude-opus-4-6", "Claude Opus 4.6"),
            ("claude-haiku-4-5", "Claude Haiku 4.5"),
        ],
        "codex" => &[
            ("gpt-5.3-codex", "GPT-5.3 Codex"),
            ("gpt-5.4", "GPT-5.4"),
            ("o4-mini", "o4-mini"),
        ],
        "antigravity" => &[
            ("gemini-3.1-pro", "Gemini 3.1 Pro"),
            ("gemini-3.1-flash", "Gemini 3.1 Flash"),
            ("claude-sonnet-4-6", "Claude Sonnet 4.6"),
        ],
        _ => &[("default", "Default")],
    };
    list.iter()
        .map(|(id, name)| LiveSettingsChoice {
            id: (*id).to_owned(),
            name: (*name).to_owned(),
            full_access: false,
        })
        .collect()
}

fn preview_modes_for(harness_id: &str) -> Vec<LiveSettingsChoice> {
    match harness_id {
        "claude-code" => vec![
            LiveSettingsChoice {
                id: "default".into(),
                name: "Default".into(),
                full_access: false,
            },
            LiveSettingsChoice {
                id: "acceptEdits".into(),
                name: "Accept edits".into(),
                full_access: false,
            },
            LiveSettingsChoice {
                id: "plan".into(),
                name: "Plan".into(),
                full_access: false,
            },
            LiveSettingsChoice {
                id: "bypassPermissions".into(),
                name: "Full access".into(),
                full_access: true,
            },
        ],
        "codex" => vec![
            LiveSettingsChoice {
                id: "read-only".into(),
                name: "Read only".into(),
                full_access: false,
            },
            LiveSettingsChoice {
                id: "workspace-write".into(),
                name: "Auto review".into(),
                full_access: false,
            },
            LiveSettingsChoice {
                id: "danger-full-access".into(),
                name: "Full access".into(),
                full_access: true,
            },
        ],
        "antigravity" => vec![
            LiveSettingsChoice {
                id: "default".into(),
                name: "Default".into(),
                full_access: false,
            },
            LiveSettingsChoice {
                id: "dangerously-skip-permissions".into(),
                name: "Full access".into(),
                full_access: true,
            },
        ],
        _ => Vec::new(),
    }
}

fn preview_item(p: &PreviewAgentProfile, pinned: &[String]) -> AgentViewItem {
    let primary_limit = p
        .primary_window
        .map(|(window, used, lvl)| LiveSettingsLimit {
            window: window.to_owned(),
            label: window.to_owned(),
            used_percent: Some(used),
            level: match lvl {
                2 => "bad".into(),
                1 => "warn".into(),
                _ => "ok".into(),
            },
            resets_at: None,
        });
    let limits = primary_limit.iter().cloned().collect();
    AgentViewItem {
        id: p.id.clone(),
        proxy: None,
        name: p.name.clone(),
        harness_id: p.harness_id.to_owned(),
        harness_name: p.harness_name.to_owned(),
        is_default: p.is_default,
        disabled: p.disabled,
        color: p.color.map(str::to_owned),
        state: "ready".into(),
        detail: None,
        version: (!p.version.is_empty()).then(|| p.version.to_owned()),
        account_kind: p.account_kind.to_owned(),
        account_email: p.account_email.map(str::to_owned),
        account_label: p.account_label.map(str::to_owned),
        account_tier: p.account_tier.map(str::to_owned),
        reports_limits: p.reports_limits,
        limits_reason: None,
        limits_error: None,
        observed_at: None,
        primary_limit,
        limits,
        exhausted_secondary: Vec::new(),
        api_key_set: None,
        can_logout: false,
        signed_in: p.account_email.is_some(),
        shares_sign_in: false,
        sign_in_methods: Vec::new(),
        google_sign_in: None,
        isolation_shared_config: None,
        isolation_mode: (p.harness_id == "antigravity").then(|| {
            if p.is_default {
                "keychain".into()
            } else {
                "file".into()
            }
        }),
        takes_start_mode: true,
        takes_optional_permission_modes: p.harness_id == "pi",
        start_mode: p.start_mode.clone(),
        modes: preview_modes_for(p.harness_id),
        models: preview_models_for(p.harness_id),
        pinned_models: pinned.to_vec(),
        takes_auto_compact: false,
        update_available: false,
        update_version: None,
        update_skipped: false,
        update_checked_at: None,
        cli_command: None,
        cli_found: None,
        cli_version: None,
        cli_problem: None,
        cli_minimum_version: None,
        cli_checkable: false,
        can_install: false,
        can_update: false,
        managed_update_version: None,
        update_downgrade: false,
        task_kind: None,
        task_state: None,
        task_method: None,
        task_has_error: false,
        can_be_light_task: !p.disabled,
        preview_model_idx: Some(p.model_idx),
        preview_compact_pct: Some(p.autocompact_pct),
    }
}

fn preview_addable(settings: &super::Settings) -> Vec<LiveAddableHarness> {
    super::harnesses::programs(settings)
        .into_iter()
        .filter(|h| h.installed)
        .filter_map(|h| {
            let can_use_default = !settings
                .preview_agents
                .iter()
                .any(|agent| agent.harness_id == h.id && agent.is_default);
            let multi_agent = matches!(
                h.id.as_str(),
                "claude-code"
                    | "codex"
                    | "deepseek"
                    | "codebuddy"
                    | "antigravity"
                    | "zcode"
                    | "kiro"
                    | "trae"
            );
            if !can_use_default && !multi_agent {
                return None;
            }
            Some(LiveAddableHarness {
                providers: matches!(
                    h.id.as_str(),
                    "claude-code" | "codex" | "opencode" | "pi" | "gemini"
                ),
                harness_id: h.id,
                harness_name: h.name,
                version: h.version,
                can_use_default,
                multi_agent,
                isolation_minimum: None,
                takes_key: false,
                native_sources: false,
                command: None,
            })
        })
        .collect()
}

fn agent_badge_color(color: &str, t: Theme) -> Hsla {
    match color {
        "violet" => t.c("agent-violet"),
        "amber" => t.c("agent-amber"),
        "rose" => t.c("agent-rose"),
        "green" => t.c("agent-green"),
        "slate" => t.c("agent-slate"),
        _ => t.c("agent-teal"),
    }
}

pub(super) fn agent_tile(
    agent_id: &str,
    size: f32,
    dot_color: Option<&str>,
    dimmed: bool,
    t: Theme,
) -> Div {
    let icon_size = (size * 0.75).round();
    row()
        .relative()
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        .justify_center()
        .when(dimmed, |el| el.opacity(0.45))
        .child(agent_mark(agent_id, icon_size, t))
        .when_some(dot_color, |el, color| {
            let dot = (size / 4.).round().clamp(3., 7.);
            let ring = (dot / 4.).min(1.5);
            el.child(
                div()
                    .absolute()
                    .right(px(-ring))
                    .bottom(px(-ring))
                    .size(px(dot + 2. * ring))
                    .rounded(px(999.))
                    .bg(agent_badge_color(color, t))
                    .border(px(ring))
                    .border_color(t.c("shell-card")),
            )
        })
}

fn join_plan_tier(label: &str, tier: Option<&str>) -> String {
    let label = label.trim();
    let Some(tier) = tier.map(str::trim).filter(|s| !s.is_empty()) else {
        return label.to_owned();
    };
    if label.to_lowercase().contains(&tier.to_lowercase()) {
        label.to_owned()
    } else {
        format!("{label} {tier}")
    }
}

fn localize_account_label(label: &str, t: Theme) -> String {
    match label {
        "Custom model gateway" => t.tr("Custom model gateway", "自定义模型网关").to_owned(),
        "API key" => "API key".to_owned(),
        other => other.to_owned(),
    }
}

fn account_subtitle(agent: &AgentViewItem, t: Theme) -> (Option<String>, bool) {
    if agent.state == "failed" {
        return (
            Some(
                agent
                    .detail
                    .clone()
                    .unwrap_or_else(|| t.tr("Failed to start.", "启动失败。").to_owned()),
            ),
            true,
        );
    }
    if agent.state == "missing" {
        return (
            Some(
                agent
                    .detail
                    .clone()
                    .unwrap_or_else(|| t.tr("Not installed", "未安装").to_owned()),
            ),
            false,
        );
    }
    let email = agent
        .account_email
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let raw_label = agent
        .account_label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| localize_account_label(s, t));
    let tier = agent.account_tier.as_deref();
    if let Some(email) = email {
        if let Some(label) = raw_label {
            return (
                Some(format!("{email} · {}", join_plan_tier(&label, tier))),
                false,
            );
        }
        return (Some(email.to_owned()), false);
    }
    if let Some(label) = raw_label {
        return (Some(join_plan_tier(&label, tier)), false);
    }
    if agent.state == "sign_in" {
        return (Some(t.tr("Sign in to use", "登录后使用").to_owned()), false);
    }
    (None, false)
}

fn window_short_label(limit: &LiveSettingsLimit, t: Theme) -> String {
    let w = limit.window.as_str();
    if w == "five_hour" || w.starts_with("five_hour_") || w == "rolling" {
        return t.tr("5h", "5 小时").to_owned();
    }
    if w == "seven_day" || w.starts_with("seven_day_") || w == "weekly" {
        return t.tr("Weekly", "每周").to_owned();
    }
    if w == "daily" || w == "one_day" {
        return t.tr("Daily", "每日").to_owned();
    }
    if w == "monthly" {
        return t.tr("Monthly", "每月").to_owned();
    }
    if w == "annual" {
        return t.tr("Annual", "每年").to_owned();
    }
    let trimmed = limit.label.trim();
    if trimmed.is_empty() {
        w.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn limit_level_colors(level: &str, t: Theme) -> (Hsla, Hsla) {
    match level {
        "bad" => (t.c("limit-bad"), t.c("danger")),
        "warn" => (t.c("limit-warn"), t.c("warning")),
        _ => (t.c("limit-ok"), t.c("shell-muted")),
    }
}

fn shown_percent(used: f64, show_left: bool) -> f64 {
    let pct = if show_left { 100. - used } else { used };
    pct.clamp(0., 100.).round()
}

fn list_meter(t: Theme, label: Option<String>, pct: Option<f64>, level: &str) -> Div {
    let (fill_color, text_color) = limit_level_colors(level, t);
    let bar_w = 72.0f32;
    let fill_w = pct
        .map(|p| ((p.clamp(0., 100.) as f32) / 100. * bar_w).max(if p > 0. { 2. } else { 0. }))
        .unwrap_or(0.);
    let value_text = pct.map_or_else(|| "—".to_owned(), |p| format!("{p:.0}%"));
    row()
        .flex_shrink_0()
        .gap(px(8.))
        .child(
            div()
                .w(px(64.))
                .truncate()
                .text_right()
                .text_size(px(t.ui - 1.))
                .text_color(t.c("shell-muted"))
                .child(SharedString::from(label.unwrap_or_default())),
        )
        .child(
            row()
                .gap(px(8.))
                .child(
                    div()
                        .w(px(bar_w))
                        .h(px(4.))
                        .rounded(px(2.))
                        .bg(t.c("segment-track"))
                        .overflow_hidden()
                        .when(fill_w > 0., |el| {
                            el.child(div().h_full().w(px(fill_w)).rounded(px(2.)).bg(fill_color))
                        }),
                )
                .child(
                    div()
                        .min_w(px(34.))
                        .text_right()
                        .text_size(px(t.ui - 1.))
                        .text_color(if pct.is_some() {
                            text_color
                        } else {
                            t.c("shell-muted")
                        })
                        .child(SharedString::from(value_text)),
                ),
        )
}

fn long_meter(t: Theme, pct: f64, level: &str) -> Div {
    let (fill_color, text_color) = limit_level_colors(level, t);
    let bar_w = 112.0f32;
    let fill_w = ((pct.clamp(0., 100.) as f32) / 100. * bar_w).max(if pct > 0. { 2. } else { 0. });
    row()
        .flex_shrink_0()
        .gap(px(8.))
        .child(
            div()
                .w(px(bar_w))
                .h(px(5.))
                .rounded(px(3.))
                .bg(t.c("segment-track"))
                .overflow_hidden()
                .when(fill_w > 0., |el| {
                    el.child(div().h_full().w(px(fill_w)).rounded(px(3.)).bg(fill_color))
                }),
        )
        .child(
            div()
                .min_w(px(36.))
                .text_right()
                .text_size(px(t.ui - 0.5))
                .text_color(text_color)
                .child(format!("{pct:.0}%")),
        )
}

fn duration_label(minutes: u16, t: Theme) -> String {
    if minutes >= 60 && minutes.is_multiple_of(60) {
        let h = minutes / 60;
        if t.zh {
            format!("{h} 小时")
        } else if h == 1 {
            "1 hour".into()
        } else {
            format!("{h} hours")
        }
    } else if t.zh {
        format!("{minutes} 分钟")
    } else if minutes == 1 {
        "1 minute".into()
    } else {
        format!("{minutes} minutes")
    }
}

fn idle_auto_note(state: Option<&LiveIdleReleaseState>, t: Theme) -> Option<String> {
    let state = state?;
    let rule = state.rule.as_ref()?;
    if rule.now {
        return Some(t.setting("agents.idle.auto.critical").to_owned());
    }
    if rule.limit == Some(0) {
        return Some(t.setting("agents.idle.auto.noneKept").to_owned());
    }
    let out_s = duration_label(rule.out_of_view, t);
    let in_s = duration_label(rule.in_view, t);
    let text = match (state.memory.as_str(), rule.limit) {
        ("unknown", _) => {
            if t.zh {
                format!("读不到内存状态：离开前台 {out_s}、在前台空闲 {in_s}后释放。")
            } else {
                format!(
                    "The memory state could not be read: released {out_s} after leaving view or after {in_s} idle in view."
                )
            }
        }
        ("tight", Some(lim)) => {
            if t.zh {
                format!(
                    "现在内存偏紧：离开前台 {out_s}、在前台空闲 {in_s}后释放，空闲进程最多 {lim} 个。"
                )
            } else {
                format!(
                    "Memory is tight: released {out_s} after leaving view or after {in_s} idle in view, at most {lim} idle."
                )
            }
        }
        ("tight", None) => {
            if t.zh {
                format!("现在内存偏紧：离开前台 {out_s}、在前台空闲 {in_s}后释放。")
            } else {
                format!(
                    "Memory is tight: released {out_s} after leaving view or after {in_s} idle in view."
                )
            }
        }
        (_, Some(lim)) => {
            if t.zh {
                format!(
                    "现在内存充足：离开前台 {out_s}、在前台空闲 {in_s}后释放，空闲进程最多 {lim} 个。"
                )
            } else {
                format!(
                    "Memory is plentiful: released {out_s} after leaving view or after {in_s} idle in view, at most {lim} idle."
                )
            }
        }
        (_, None) => {
            if t.zh {
                format!("现在内存充足：离开前台 {out_s}、在前台空闲 {in_s}后释放。")
            } else {
                format!(
                    "Memory is plentiful: released {out_s} after leaving view or after {in_s} idle in view."
                )
            }
        }
    };
    Some(text)
}

fn format_reset_time(resets_at: i64, t: Theme) -> Option<String> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis() as i64;
    let diff_ms = resets_at - now;
    if diff_ms <= 0 {
        return None;
    }
    let mins = (diff_ms / 60_000).max(1);
    let hours = mins / 60;
    let days = hours / 24;
    Some(if days > 0 {
        let rem_h = hours % 24;
        if t.zh {
            if rem_h > 0 {
                format!("{days} 天 {rem_h} 小时后重置")
            } else {
                format!("{days} 天后重置")
            }
        } else if rem_h > 0 {
            format!("Resets in {days}d {rem_h}h")
        } else {
            format!("Resets in {days}d")
        }
    } else if hours > 0 {
        let rem_m = mins % 60;
        if t.zh {
            if rem_m > 0 {
                format!("{hours} 小时 {rem_m} 分钟后重置")
            } else {
                format!("{hours} 小时后重置")
            }
        } else if rem_m > 0 {
            format!("Resets in {hours}h {rem_m}m")
        } else {
            format!("Resets in {hours}h")
        }
    } else if t.zh {
        format!("{mins} 分钟后重置")
    } else {
        format!("Resets in {mins}m")
    })
}

fn format_observed_ago(observed_at: i64, t: Theme) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let secs = ((now - observed_at) / 1000).max(0);
    if secs < 60 {
        t.tr("Read just now", "刚刚读取").to_owned()
    } else if secs < 3600 {
        let m = secs / 60;
        if t.zh {
            format!("{m} 分钟前读取")
        } else {
            format!("Read {m}m ago")
        }
    } else {
        let h = secs / 3600;
        if t.zh {
            format!("{h} 小时前读取")
        } else {
            format!("Read {h}h ago")
        }
    }
}

fn follow_start_mode_label(harness_id: &str, t: Theme) -> &'static str {
    match harness_id {
        "claude-code" => t.setting("agents.startMode.follow.claude-code"),
        "codex" => t.setting("agents.startMode.follow.codex"),
        "deepseek" => t.setting("agents.startMode.follow.deepseek"),
        "antigravity" => t.setting("agents.startMode.follow.antigravity"),
        "grok" => t.setting("agents.startMode.follow.grok"),
        "pi" => t.setting("agents.startMode.follow.pi"),
        "omp" => t.setting("agents.startMode.follow.omp"),
        _ => t.setting("agentSettings.agent.followAgent"),
    }
}

fn limits_reason_text(reason: &str, t: Theme) -> &'static str {
    match reason {
        "vendor-disallows" => t.setting("agents.usageReasons.vendor-disallows"),
        "harness-does-not-offer" => t.setting("agents.usageReasons.harness-does-not-offer"),
        "administrator-managed" => t.setting("agents.usageReasons.administrator-managed"),
        "model-provider-managed" => t.setting("agents.usageReasons.model-provider-managed"),
        "console-managed" => t.setting("agents.usageReasons.console-managed"),
        _ => t.setting("agents.usageReasons.not-yet-supported"),
    }
}

pub(super) fn render_live_agents_page(
    this: &mut Workbench,
    title_input: &Entity<InputState>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Div {
    if this.live_settings.agents_overview.is_none()
        && this.live_settings.agents_overview_token.is_none()
        && !this.live_settings.agents_overview_failed
    {
        this.refresh_live_agents_overview(cx);
    }

    if this.settings.subpage.is_none() {
        let extra = &this.live_settings.agents_extra;
        if extra.commands.is_none()
            && extra.commands_pending.is_none()
            && extra.commands_error.is_none()
        {
            this.read_user_commands(false, None, cx);
        }
        this.load_live_providers(cx);
    }

    let overview = this.live_settings.agents_overview.clone();
    let loading = overview.is_none() && !this.live_settings.agents_overview_failed;
    let failed = overview.is_none() && this.live_settings.agents_overview_failed;
    let agents: Vec<AgentViewItem> = overview
        .as_ref()
        .map(|o| o.agents.iter().map(AgentViewItem::from).collect())
        .unwrap_or_default();
    let addable: Vec<LiveAddableHarness> = overview
        .as_ref()
        .map(|o| o.addable.clone())
        .unwrap_or_default();
    let idle_release = overview.as_ref().and_then(|o| o.idle_release.clone());

    render_agents_common(
        this,
        title_input,
        true,
        loading,
        failed,
        &agents,
        &addable,
        idle_release.as_ref(),
        window,
        cx,
    )
}

pub(super) fn render_preview_agents_page(
    this: &mut Workbench,
    title_input: &Entity<InputState>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Div {
    let agents: Vec<AgentViewItem> = this
        .settings
        .preview_agents
        .iter()
        .map(|p| {
            let pinned = this
                .live_settings
                .agents_extra
                .preview_pinned
                .get(&p.id)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            preview_item(p, pinned)
        })
        .collect();
    let addable = preview_addable(&this.settings);
    let idle_release = LiveIdleReleaseState {
        memory: "plenty".into(),
        rule: Some(crate::settings_live::LiveIdleReleaseRule {
            now: false,
            out_of_view: 5,
            in_view: 30,
            limit: None,
        }),
        fallback: Vec::new(),
    };
    render_agents_common(
        this,
        title_input,
        false,
        false,
        false,
        &agents,
        &addable,
        Some(&idle_release),
        window,
        cx,
    )
}

// Chromium reserves the block's full line-height before snapping its edges.
// GPUI snaps every line individually, so at 125% an 18px line loses half a
// device pixel. Measure the two paragraphs in the current font and keep the
// total height, allowing longer labels to grow naturally.
fn agents_hint_height(this: &Workbench, window: &Window) -> Option<gpui::Pixels> {
    let scale = window.scale_factor();
    if (18. * scale).fract() == 0. && (10. * scale).fract() == 0. {
        return None;
    }
    let t = this.theme;
    let width = px((this.settings.body_width - 4.).max(1.));
    let lines = |text: SharedString| {
        let mut run = window.text_style().to_run(text.len());
        run.font = this.settings.ui_font();
        window
            .text_system()
            .shape_text(text, px(t.ui - 0.5), &[run], Some(width), None)
            .ok()
            .map(|shaped| {
                shaped
                    .iter()
                    .map(|line| line.wrap_boundaries().len() + 1)
                    .sum::<usize>()
            })
    };
    let first = format!(
        "{}{}{}",
        t.setting("agents.footerBefore"),
        t.setting("sections.harnesses"),
        t.setting("agents.footerAfter"),
    );
    let count = lines(first.into())? + lines(t.setting("agents.registrationNote").into())?;
    Some(px(10. + 18. * count as f32))
}

#[allow(clippy::too_many_arguments)]
fn render_agents_common(
    this: &mut Workbench,
    title_input: &Entity<InputState>,
    live: bool,
    loading: bool,
    failed: bool,
    agents: &[AgentViewItem],
    addable: &[LiveAddableHarness],
    idle_release: Option<&LiveIdleReleaseState>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Div {
    if let Some(SubPage::AgentDetail(agent_id)) = this.settings.subpage.clone() {
        return render_agent_detail_page(this, live, &agent_id, agents, window, cx);
    }

    models::prepare(this, live, cx);
    let t = this.theme;
    let flashed = this.settings.row_state();
    let open_menu = this.settings.open_menu;
    let show_left = this.settings.usage_show_left;
    let has_addable = !addable.is_empty();

    let add_btn = primary_btn(
        t,
        "btn-add-agent",
        t.setting("agents.add.button"),
        Some("Add01Icon"),
        cx,
        move |this, window, cx| {
            if !has_addable {
                this.settings.open_section(SectionId::Harnesses);
                cx.notify();
                return;
            }
            this.open_add_agent(window, cx);
        },
    );

    let list_section: AnyElement = if failed {
        empty_state_card(
            t,
            "AiBrain01Icon",
            t.tr("Agents", "智能体"),
            t.tr(
                "Could not read local agents from this computer.",
                "无法从本机读取智能体列表。",
            ),
            Some(
                secondary_btn(
                    t,
                    "btn-retry-agents",
                    t.tr("Retry", "重试"),
                    Some("RefreshIcon"),
                    cx,
                    |this, _, cx| this.refresh_live_agents_overview(cx),
                )
                .into_any_element(),
            ),
        )
        .into_any_element()
    } else if loading {
        card(t, false)
            .child(
                div()
                    .px(px(16.))
                    .py(px(18.))
                    .text_size(px(t.ui))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("Detecting agents…", "正在检测智能体…")),
            )
            .into_any_element()
    } else if agents.is_empty() {
        card(t, true)
            .child(setting_row(
                t,
                "agents-list",
                flashed,
                true,
                t.setting("agents.empty.title"),
                Some(if has_addable {
                    t.setting("agents.empty.installed")
                } else {
                    t.setting("agents.empty.description")
                }),
                add_btn,
            ))
            .into_any_element()
    } else {
        let mut list_card = card(t, false);
        for (idx, agent) in agents.iter().enumerate() {
            let has_others = agents
                .iter()
                .any(|other| other.harness_id == agent.harness_id && other.id != agent.id);
            let (mut subtitle, is_error) = account_subtitle(agent, t);
            let api_only = this.live_providers.snapshot.as_ref().and_then(|snapshot| {
                let api = snapshot
                    .agents
                    .iter()
                    .find(|a| a.agent_id == agent.id && a.official_disabled)?;
                let names: Vec<_> = api
                    .bindings
                    .iter()
                    .filter_map(|b| {
                        if matches!(
                            b.route,
                            crate::providers_live::ProviderRoute::Unavailable { .. }
                        ) {
                            return None;
                        }
                        snapshot
                            .providers
                            .iter()
                            .find(|p| p.id == b.provider_id)
                            .map(|p| p.name.as_str())
                    })
                    .collect();
                Some(names)
            });
            if let Some(names) = &api_only
                && !matches!(agent.state.as_str(), "failed" | "missing")
            {
                subtitle = Some(if names.is_empty() {
                    t.setting("agents.modelProviders.noSourcesLine").to_owned()
                } else {
                    t.setting("agents.modelProviders.onlyApiLine")
                        .replace("{{names}}", &names.join(if t.zh { "、" } else { ", " }))
                });
            }
            let secondary_note = if !agent.disabled
                && api_only.is_none()
                && agent.state != "sign_in"
                && !agent.exhausted_secondary.is_empty()
            {
                let names = agent.exhausted_secondary.join(" · ");
                Some(if t.zh {
                    format!("{names} 额度已用尽")
                } else {
                    format!("{names} limit reached")
                })
            } else {
                None
            };

            let right_el: Option<AnyElement> = if agent.disabled {
                None
            } else if let Some(names) = &api_only {
                (names.is_empty() && !matches!(agent.state.as_str(), "failed" | "missing")).then(
                    || {
                        status_pill(
                            t,
                            PillTone::Warning,
                            t.setting("agents.modelProviders.noSourcesPill"),
                        )
                        .into_any_element()
                    },
                )
            } else if agent.state == "sign_in" {
                let key = if matches!(agent.harness_id.as_str(), "opencode" | "pi") {
                    "agents.addProviderPill"
                } else {
                    "agents.signInPill"
                };
                Some(status_pill(t, PillTone::Warning, t.setting(key)).into_any_element())
            } else if let Some(limit) = &agent.primary_limit {
                let pct = limit
                    .used_percent
                    .map(|u| shown_percent(u, show_left))
                    .unwrap_or(0.);
                let label = window_short_label(limit, t);
                Some(list_meter(t, Some(label), Some(pct), &limit.level).into_any_element())
            } else if agent.reports_limits {
                Some(list_meter(t, None, None, "ok").into_any_element())
            } else {
                None
            };

            let open_id = agent.id.clone();
            let open_takes_compact = agent.takes_auto_compact;
            let can_reorder = agents.len() > 1 && this.live_settings.agents_action_token.is_none();
            let can_move_up = can_reorder && idx > 0 && agents[idx - 1].disabled == agent.disabled;
            let can_move_down =
                can_reorder && idx + 1 < agents.len() && agents[idx + 1].disabled == agent.disabled;
            let all_ids: Vec<String> = agents.iter().map(|a| a.id.clone()).collect();
            let reorder_controls = (agents.len() > 1).then(|| {
                let ids_up = all_ids.clone();
                let ids_down = all_ids.clone();
                row()
                    .flex_shrink_0()
                    .gap(px(2.))
                    .child(
                        row()
                            .id(("agent-order-up", idx))
                            .role(gpui::Role::Button)
                            .aria_label(SharedString::from(t.tr("Move up", "上移")))
                            .w(px(22.))
                            .h(px(22.))
                            .justify_center()
                            .rounded(px(5.))
                            .when(!can_move_up, |el| el.opacity(0.25))
                            .when(can_move_up, |el| {
                                el.cursor_pointer()
                                    .hover(|s| s.bg(t.c("shell-hover")))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        let mut next = ids_up.clone();
                                        next.swap(idx, idx - 1);
                                        if live {
                                            this.reorder_live_agents(next, cx);
                                        } else {
                                            this.settings.preview_agents.swap(idx, idx - 1);
                                            cx.notify();
                                        }
                                    }))
                            })
                            .child(icon("ArrowUp01Icon", 12., t.c("shell-muted"))),
                    )
                    .child(
                        row()
                            .id(("agent-order-down", idx))
                            .role(gpui::Role::Button)
                            .aria_label(SharedString::from(t.tr("Move down", "下移")))
                            .w(px(22.))
                            .h(px(22.))
                            .justify_center()
                            .rounded(px(5.))
                            .when(!can_move_down, |el| el.opacity(0.25))
                            .when(can_move_down, |el| {
                                el.cursor_pointer()
                                    .hover(|s| s.bg(t.c("shell-hover")))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        let mut next = ids_down.clone();
                                        next.swap(idx, idx + 1);
                                        if live {
                                            this.reorder_live_agents(next, cx);
                                        } else {
                                            this.settings.preview_agents.swap(idx, idx + 1);
                                            cx.notify();
                                        }
                                    }))
                            })
                            .child(icon("ArrowDown01Icon", 12., t.c("shell-muted"))),
                    )
            });

            let row_el = row()
                .id(("agent-list-row", idx))
                .role(gpui::Role::Button)
                .aria_label(SharedString::from(agent.name.clone()))
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| {
                    s.shadow(vec![
                        BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color"))
                            .spread_radius(px(1.5))
                            .inset(),
                    ])
                })
                .cursor_pointer()
                .min_h(px(60.))
                .py(px(10.))
                .pl(px(16.))
                .pr(px(12.))
                .gap(px(12.))
                .justify_between()
                .when(idx > 0, |el| {
                    el.border_t(px(0.5)).border_color(t.c("border-subtle"))
                })
                .hover(|s| s.bg(t.c("shell-hover")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_settings_agent(&open_id, live, open_takes_compact, cx);
                }))
                .when_some(reorder_controls, |el, ctrl| el.child(ctrl))
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .gap(px(12.))
                        .child(agent_tile(
                            &agent.id,
                            32.,
                            agent.color.as_deref(),
                            agent.disabled,
                            t,
                        ))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(1.))
                                .child(
                                    row()
                                        .min_w_0()
                                        .gap(px(6.))
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(t.ui))
                                                .line_height(px(20.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("shell-strong"))
                                                .child(SharedString::from(agent.name.clone())),
                                        )
                                        .when(agent.is_default && has_others, |el| {
                                            el.child(status_pill(
                                                t,
                                                PillTone::Neutral,
                                                t.setting("agents.default"),
                                            ))
                                        })
                                        .when(agent.disabled, |el| {
                                            el.child(status_pill(
                                                t,
                                                PillTone::Neutral,
                                                t.setting("agents.turnedOff"),
                                            ))
                                        }),
                                )
                                .when_some(subtitle, |el, sub| {
                                    el.child(
                                        div()
                                            .truncate()
                                            .text_size(px(t.ui - 1.))
                                            .line_height(px(17.))
                                            .text_color(if is_error {
                                                t.c("danger")
                                            } else {
                                                t.c("shell-muted")
                                            })
                                            .child(SharedString::from(sub)),
                                    )
                                })
                                .when_some(secondary_note, |el, note| {
                                    el.child(
                                        div()
                                            .truncate()
                                            .text_size(px(t.ui - 1.5))
                                            .line_height(px(16.))
                                            .text_color(t.c("shell-muted"))
                                            .child(SharedString::from(note)),
                                    )
                                }),
                        ),
                )
                .child(
                    row()
                        .flex_shrink_0()
                        .gap(px(10.))
                        .when_some(right_el, |el, r| el.child(r))
                        .child(icon("ArrowRight01Icon", 15., t.c("shell-faint"))),
                );
            list_card = list_card.child(row_el);
        }
        flashed
            .apply(
                col().id("agents-list"),
                "agents-list",
                t,
                true,
                t.setting("agents.groups.list"),
            )
            .child(list_card)
            .into_any_element()
    };

    let footer = col()
        .pt(px(10.))
        .when_some(agents_hint_height(this, window), |el, height| {
            el.min_h(height)
        })
        .px(px(2.))
        .gap_0()
        .child(
            row()
                .flex_wrap()
                .gap(px(0.))
                .text_size(px(t.ui - 0.5))
                .line_height(px(18.))
                .text_color(t.c("shell-muted"))
                .child(t.setting("agents.footerBefore"))
                .child(
                    div()
                        .id("agents-footer-harnesses")
                        .role(gpui::Role::Button)
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(|s| s.bg(t.c("control-on-tint")))
                        .cursor_pointer()
                        .text_color(t.c("shell-ink"))
                        .underline()
                        .hover(|s| s.text_color(t.c("shell-strong")))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.settings.open_section(SectionId::Harnesses);
                            cx.notify();
                        }))
                        .child(t.setting("sections.harnesses")),
                )
                .child(t.setting("agents.footerAfter")),
        )
        .child(
            div()
                .text_size(px(t.ui - 0.5))
                .line_height(px(18.))
                .text_color(t.c("shell-muted"))
                .child(t.setting("agents.registrationNote")),
        );

    let default_agent_cur = this.settings.default_agent_id.clone();
    let default_agent_found = default_agent_cur
        .as_deref()
        .and_then(|id| agents.iter().find(|a| a.id == id));
    let default_agent_label = default_agent_found
        .map(|a| a.name.clone())
        .or_else(|| default_agent_cur.clone())
        .unwrap_or_else(|| {
            if this.settings.use_last_agent {
                t.setting("general.defaultAgent.lastUsed").to_owned()
            } else {
                t.setting("general.defaultAgent.askEachTime").to_owned()
            }
        });
    let default_agent_lead = default_agent_found.map(|a| agent_mark(&a.id, 15., t));

    let title_input_box = row()
        .h(px(34.))
        .px(px(10.))
        .rounded(px(8.))
        .bg(t.c("bg-app"))
        .border_1()
        .border_color(t.c("border-default"))
        .child(
            Input::new(title_input)
                .appearance(false)
                .bordered(false)
                .focus_bordered(false)
                .px_0()
                .py_0()
                .w_full()
                .text_size(px(t.ui))
                .text_color(t.c("shell-ink")),
        );

    let sessions_card = card(t, false)
        .child(setting_row(
            t,
            "agents-defaults",
            flashed,
            true,
            t.setting("general.defaultAgent.name"),
            Some(t.setting("general.defaultAgent.description")),
            select_trigger_lead(
                t,
                "menu-default-agent",
                open_menu,
                default_agent_lead,
                &default_agent_label,
                cx,
            ),
        ))
        .when(open_menu == Some("menu-default-agent"), |el| {
            el.child(models::default_menu(
                t,
                default_agent_cur.as_deref(),
                this.settings.use_last_agent,
                agents,
                cx,
            ))
        })
        .child(setting_row(
            t,
            "agents-auto-title",
            flashed,
            false,
            t.setting("general.sessionTitles.name"),
            Some(t.setting("general.sessionTitles.description")),
            switch_btn(
                t,
                "sw-auto-titles",
                this.settings.auto_session_titles,
                false,
                cx,
                |this, _, cx| {
                    this.settings.auto_session_titles = !this.settings.auto_session_titles;
                    cx.notify();
                },
            ),
        ))
        .child(setting_row(
            t,
            "agents-prompt-suggestions",
            flashed,
            false,
            t.setting("general.promptSuggestions.name"),
            Some(t.setting("general.promptSuggestions.description")),
            switch_btn(
                t,
                "sw-prompt-suggest",
                this.settings.prompt_suggestions,
                false,
                cx,
                |this, _, cx| {
                    this.settings.prompt_suggestions = !this.settings.prompt_suggestions;
                    cx.notify();
                },
            ),
        ))
        .child(setting_row(
            t,
            "agents-light-model",
            flashed,
            false,
            t.setting("general.lightModel.name"),
            Some(t.setting("general.lightModel.description")),
            models::trigger(this, models::Target::Light, agents, cx),
        ))
        .when(open_menu == Some("menu-light-model"), |el| {
            el.child(models::menu(
                this,
                models::Target::Light,
                agents,
                window,
                cx,
            ))
        })
        .child(setting_row(
            t,
            "agents-localize-titles",
            flashed,
            false,
            t.setting("general.localizeUpstreamTitles.name"),
            Some(t.setting("general.localizeUpstreamTitles.description")),
            switch_btn(
                t,
                "sw-localize-titles",
                this.settings.localize_upstream_titles,
                false,
                cx,
                |this, _, cx| {
                    this.settings.localize_upstream_titles =
                        !this.settings.localize_upstream_titles;
                    cx.notify();
                },
            ),
        ))
        .child(setting_block_row(
            t,
            ("agents-title-rules", flashed, false),
            (
                t.setting("general.sessionTitleConstraints.name"),
                Some(t.setting("general.sessionTitleConstraints.description")),
            ),
            None,
            title_input_box,
        ))
        .child(setting_row(
            t,
            "agents-thinking-model",
            flashed,
            false,
            t.setting("general.thinkingTranslationModel.name"),
            Some(t.setting("general.thinkingTranslationModel.description")),
            models::trigger(this, models::Target::Thinking, agents, cx),
        ))
        .when(open_menu == Some("menu-thinking-model"), |el| {
            el.child(models::menu(
                this,
                models::Target::Thinking,
                agents,
                window,
                cx,
            ))
        });

    let idle_card = render_idle_card(this, idle_release, cx);
    let started_card = render_started_card(this, cx);

    let limits_card = card(t, false)
        .child(setting_row(
            t,
            "agents-backup-limit",
            flashed,
            true,
            t.setting("general.continueAfterLimit.name"),
            Some(t.setting("general.continueAfterLimit.description")),
            switch_btn(
                t,
                "sw-backup-limit",
                this.settings.plan_limit_fallback,
                false,
                cx,
                |this, _, cx| {
                    this.settings.plan_limit_fallback = !this.settings.plan_limit_fallback;
                    cx.notify();
                },
            ),
        ))
        .child(setting_row(
            t,
            "agents-auto-switch-limit",
            flashed,
            false,
            t.setting("conversation.autoSwitchAccountOnLimit.name"),
            Some(t.setting("conversation.autoSwitchAccountOnLimit.description")),
            switch_btn(
                t,
                "sw-auto-switch-limit",
                this.settings.auto_switch_account_on_limit,
                false,
                cx,
                |this, _, cx| {
                    this.settings.auto_switch_account_on_limit =
                        !this.settings.auto_switch_account_on_limit;
                    cx.notify();
                },
            ),
        ));

    let list_header = if agents.is_empty() {
        div()
    } else {
        let add = primary_btn(
            t,
            "btn-add-agent-head",
            t.setting("agents.add.button"),
            Some("Add01Icon"),
            cx,
            move |this, window, cx| {
                if !has_addable {
                    this.settings.open_section(SectionId::Harnesses);
                    cx.notify();
                    return;
                }
                this.open_add_agent(window, cx);
            },
        );
        #[cfg(feature = "visual-tests")]
        let add = crate::ui::test_target(row(), "agent-add-button").child(add);
        first_group_head(
            t,
            t.setting("agents.groups.list"),
            (!loading && !failed).then_some(agents.len()),
            Some(add.into_any_element()),
            None,
        )
    };

    let draft_report_panel = if live {
        this.render_live_draft_report_panel(window, cx)
    } else {
        None
    };

    let task_confirm_panel = if live && this.live_settings.agents_extra.task_confirm.is_some() {
        Some(render_agent_task_confirm_card(this, cx))
    } else {
        None
    };

    col()
        .child(page_header(
            t,
            t.setting("sections.agents"),
            t.setting("pages.agents"),
        ))
        .when_some(draft_report_panel, |el, panel| el.child(panel))
        .child(list_header)
        .when_some(task_confirm_panel, |el, panel| el.child(panel))
        .child(list_section)
        .child(footer)
        .child(group_head(
            t,
            t.setting("agents.groups.sessions"),
            None,
            None,
            None,
        ))
        .child(sessions_card)
        .child(group_head(
            t,
            t.setting("agents.idle.group"),
            None,
            None,
            None,
        ))
        .child(idle_card)
        .child(group_head(
            t,
            t.setting("agents.started.group"),
            None,
            None,
            None,
        ))
        .child(started_card)
        .child(
            div()
                .mt(px(10.))
                .px(px(2.))
                .text_size(px(t.ui - 0.5))
                .line_height(px(18.))
                .text_color(t.c("shell-muted"))
                .child(t.setting("agents.started.note")),
        )
        .child(group_head(
            t,
            t.setting("agents.groups.commandsAndRoles"),
            None,
            None,
            None,
        ))
        .child(user_commands(this, cx))
        .child(group_head(
            t,
            t.setting("agents.groups.limits"),
            None,
            None,
            None,
        ))
        .child(limits_card)
}

fn user_commands(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let extra = &this.live_settings.agents_extra;
    let commands = extra.commands.as_deref().unwrap_or_default();
    let busy = extra.commands_pending.is_some();
    let label = if this.live.is_some() && extra.commands.is_none() && busy {
        t.tr("Loading…", "加载中…").to_owned()
    } else if commands.is_empty() {
        t.setting("agents.commandsAndRoles.none").to_owned()
    } else {
        let key = if commands.len() == 1 && !t.zh {
            "agents.commandsAndRoles.commandsCount_one"
        } else {
            "agents.commandsAndRoles.commandsCount_other"
        };
        t.setting(key)
            .replace("{{count}}", &commands.len().to_string())
    };
    let mut body = col().gap(px(6.)).child(
        row()
            .gap(px(8.))
            .flex_wrap()
            .child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(label),
            )
            .when(!commands.is_empty(), |d| {
                d.child(ghost_btn(
                    t,
                    "agents-toggle-commands",
                    if extra.commands_expanded {
                        t.setting("agents.commandsAndRoles.hide")
                    } else {
                        t.setting("agents.commandsAndRoles.show")
                    },
                    cx,
                    |this, _, cx| {
                        let extra = &mut this.live_settings.agents_extra;
                        extra.commands_expanded = !extra.commands_expanded;
                        cx.notify();
                    },
                ))
            })
            .when(this.live.is_some() && !busy, |d| {
                d.child(secondary_btn(
                    t,
                    "agent-show-command-folder",
                    t.setting("agents.commandsAndRoles.openFolder"),
                    Some("Folder01Icon"),
                    cx,
                    |this, _, cx| this.read_user_commands(true, None, cx),
                ))
            }),
    );
    if let Some(message) = &extra.commands_error {
        body = body.child(
            row()
                .gap(px(8.))
                .text_size(px(t.ui - 1.))
                .text_color(t.c("danger"))
                .child(message.clone())
                .child(ghost_btn(
                    t,
                    "agents-command-retry",
                    t.tr("Retry", "重试"),
                    cx,
                    |this, _, cx| this.read_user_commands(false, None, cx),
                )),
        );
    } else if extra.commands_expanded {
        for (i, command) in commands.iter().enumerate() {
            let name = command.name.clone();
            let description = if command.description.is_empty() {
                format!("marketplace/commands/{name}.md")
            } else {
                command.description.clone()
            };
            body = body.child(
                row()
                    .min_h(px(30.))
                    .gap(px(8.))
                    .child(
                        div()
                            .font_family(this.settings.code_family())
                            .text_size(px(t.ui - 0.5))
                            .child(format!("/{name}")),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-muted"))
                            .child(description),
                    )
                    .child(
                        row()
                            .id(("agent-command-file", i))
                            .role(gpui::Role::Button)
                            .aria_label(format!("/{name}"))
                            .focusable()
                            .tab_stop(true)
                            .size(px(26.))
                            .justify_center()
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("shell-hover")))
                            .child(icon("Folder01Icon", 14., t.c("shell-muted")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.read_user_commands(true, Some(&name), cx)
                            })),
                    ),
            );
        }
    }
    card(t, false).child(setting_block_row(
        t,
        ("agents-user-commands", this.settings.row_state(), true),
        (
            t.setting("agents.commandsAndRoles.commandsName"),
            Some(t.setting("agents.commandsAndRoles.commandsDescription")),
        ),
        None,
        body,
    ))
}

fn render_idle_card(
    this: &Workbench,
    idle_release: Option<&LiveIdleReleaseState>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let flashed = this.settings.row_state();
    let open_menu = this.settings.open_menu;
    let mode = this.settings.idle_release;

    let body: Div = match mode {
        IdleReleaseMode::Auto => {
            let note = idle_auto_note(idle_release, t);
            col().when_some(note, |el, text| {
                el.child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .line_height(px(17.))
                        .text_color(t.c("shell-muted"))
                        .child(SharedString::from(text)),
                )
            })
        }
        IdleReleaseMode::Never => col().child(
            div()
                .text_size(px(t.ui - 1.))
                .line_height(px(17.))
                .text_color(t.c("shell-muted"))
                .child(t.setting("agents.idle.never")),
        ),
        IdleReleaseMode::Custom => {
            let out_label = duration_label(this.settings.idle_out_of_view, t);
            let in_label = duration_label(this.settings.idle_in_view, t);
            let lim_label = this
                .settings
                .idle_limit
                .map(|v| v.to_string())
                .unwrap_or_else(|| t.setting("agents.idle.limit.none").to_owned());

            let out_opts: Vec<(u16, String)> = OUT_OF_VIEW_MINUTES
                .iter()
                .map(|&m| (m, duration_label(m, t)))
                .collect();
            let in_opts: Vec<(u16, String)> = IN_VIEW_MINUTES
                .iter()
                .map(|&m| (m, duration_label(m, t)))
                .collect();
            let lim_opts: Vec<(Option<u8>, String)> = IDLE_LIMITS
                .iter()
                .map(|&l| {
                    (
                        l,
                        l.map(|v| v.to_string())
                            .unwrap_or_else(|| t.setting("agents.idle.limit.none").to_owned()),
                    )
                })
                .collect();

            col()
                .mt(px(4.))
                .pt(px(10.))
                .border_t(px(0.5))
                .border_color(t.c("border-subtle"))
                .gap(px(10.))
                .child(
                    row()
                        .justify_between()
                        .gap(px(16.))
                        .child(row_label(
                            t,
                            t.setting("agents.idle.outOfView.name"),
                            Some(t.setting("agents.idle.outOfView.description")),
                        ))
                        .child(select_trigger(
                            t,
                            "menu-idle-out",
                            open_menu,
                            None,
                            &out_label,
                            cx,
                        )),
                )
                .when(open_menu == Some("menu-idle-out"), |el| {
                    let refs: Vec<(u16, &str, Option<&str>)> = out_opts
                        .iter()
                        .map(|(v, s)| (*v, s.as_str(), None))
                        .collect();
                    el.child(inline_select_menu(
                        t,
                        "menu-idle-out-opt",
                        this.settings.idle_out_of_view,
                        &refs,
                        cx,
                        |this, mins, _, _| {
                            this.settings.idle_out_of_view = mins;
                        },
                    ))
                })
                .child(
                    row()
                        .justify_between()
                        .gap(px(16.))
                        .child(row_label(
                            t,
                            t.setting("agents.idle.inView.name"),
                            Some(t.setting("agents.idle.inView.description")),
                        ))
                        .child(select_trigger(
                            t,
                            "menu-idle-in",
                            open_menu,
                            None,
                            &in_label,
                            cx,
                        )),
                )
                .when(open_menu == Some("menu-idle-in"), |el| {
                    let refs: Vec<(u16, &str, Option<&str>)> = in_opts
                        .iter()
                        .map(|(v, s)| (*v, s.as_str(), None))
                        .collect();
                    el.child(inline_select_menu(
                        t,
                        "menu-idle-in-opt",
                        this.settings.idle_in_view,
                        &refs,
                        cx,
                        |this, mins, _, _| {
                            this.settings.idle_in_view = mins;
                        },
                    ))
                })
                .child(
                    row()
                        .justify_between()
                        .gap(px(16.))
                        .child(row_label(
                            t,
                            t.setting("agents.idle.limit.name"),
                            Some(t.setting("agents.idle.limit.description")),
                        ))
                        .child(select_trigger(
                            t,
                            "menu-idle-limit",
                            open_menu,
                            None,
                            &lim_label,
                            cx,
                        )),
                )
                .when(open_menu == Some("menu-idle-limit"), |el| {
                    let refs: Vec<(Option<u8>, &str, Option<&str>)> = lim_opts
                        .iter()
                        .map(|(v, s)| (*v, s.as_str(), None))
                        .collect();
                    el.child(inline_select_menu(
                        t,
                        "menu-idle-limit-opt",
                        this.settings.idle_limit,
                        &refs,
                        cx,
                        |this, lim, _, _| {
                            this.settings.idle_limit = lim;
                        },
                    ))
                })
                .child(
                    div()
                        .text_size(px(t.ui - 1.5))
                        .line_height(px(16.))
                        .text_color(t.c("shell-faint"))
                        .child(t.setting("agents.idle.cacheNote")),
                )
        }
    };

    let mut c = card(t, false);
    if let Some(state) = idle_release
        && !state.fallback.is_empty()
    {
        let mut notices = col().id("agents-idle-fallback");
        for (fi, ver) in state.fallback.iter().enumerate() {
            let title = t
                .setting("agents.idle.fallback.title")
                .replace("{{version}}", ver);
            notices = notices.child(
                col()
                    .id(("idle-fallback-notice", fi))
                    .px(px(16.))
                    .py(px(12.))
                    .gap(px(4.))
                    .bg(t.c("settings-warn-bg"))
                    .border_b(px(0.5))
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .text_size(px(t.ui - 0.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("settings-warn-ink"))
                            .child(SharedString::from(title)),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .line_height(px(17.))
                            .text_color(t.c("shell-muted"))
                            .child(t.setting("agents.idle.fallback.body")),
                    ),
            );
        }
        c = c.child(flashed.apply(
            notices,
            "agents-idle-fallback",
            t,
            true,
            t.setting("agents.idle.fallback.title"),
        ));
    }
    let first_row = idle_release.is_none_or(|s| s.fallback.is_empty());
    c.child(setting_block_row(
        t,
        ("agents-idle-release", flashed, first_row),
        (
            t.setting("agents.idle.release.name"),
            Some(t.setting("agents.idle.release.description")),
        ),
        Some(
            segmented(
                t,
                "seg-idle-release",
                mode,
                &[
                    (IdleReleaseMode::Auto, t.tr("Auto", "自动")),
                    (IdleReleaseMode::Custom, t.tr("Custom", "自定义")),
                    (
                        IdleReleaseMode::Never,
                        t.setting("agents.idle.release.never"),
                    ),
                ],
                cx,
                |this, next, _, cx| {
                    this.settings.idle_release = next;
                    this.settings.open_menu = None;
                    cx.notify();
                },
            )
            .into_any_element(),
        ),
        body,
    ))
    .child(setting_block_row(
        t,
        ("agents-idle-compact", flashed, false),
        (
            t.setting("agents.idle.compact.name"),
            Some(t.setting("agents.idle.compact.description")),
        ),
        Some(
            switch_btn(
                t,
                "sw-agents-idle-compact",
                this.settings.idle_compact,
                false,
                cx,
                |this, _, cx| {
                    this.settings.idle_compact = !this.settings.idle_compact;
                    cx.notify();
                },
            )
            .into_any_element(),
        ),
        div()
            .text_size(px(t.ui - 1.))
            .line_height(px(17.))
            .text_color(t.c("shell-muted"))
            .child(t.setting("agents.idle.compact.support")),
    ))
}

fn short_number_input(t: Theme, input: &Entity<InputState>, invalid: bool) -> Div {
    row()
        .w(px(90.))
        .h(px(30.))
        .px(px(8.))
        .rounded(px(7.))
        .bg(t.c("bg-app"))
        .border_1()
        .border_color(if invalid {
            t.c("danger")
        } else {
            t.c("border-default")
        })
        .child(
            Input::new(input)
                .appearance(false)
                .bordered(false)
                .focus_bordered(false)
                .px_0()
                .py_0()
                .w_full()
                .text_size(px(t.ui))
                .text_color(t.c("shell-ink")),
        )
}

fn render_started_card(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let flashed = this.settings.row_state();
    let mut c = card(t, false);

    if let Some(inp) = &this.settings.started_working_input {
        c = c.child(setting_row(
            t,
            "agents-started",
            flashed,
            true,
            t.setting("agents.started.working.name"),
            Some(t.setting("agents.started.working.description")),
            short_number_input(t, inp, this.settings.started_invalid[0]),
        ));
    }
    if let Some(inp) = &this.settings.started_reports_input {
        c = c.child(setting_row(
            t,
            "agents-started-reports",
            flashed,
            false,
            t.setting("agents.started.reports.name"),
            Some(t.setting("agents.started.reports.description")),
            short_number_input(t, inp, this.settings.started_invalid[1]),
        ));
    }
    if let Some(inp) = &this.settings.started_unarchived_input {
        c = c.child(setting_row(
            t,
            "agents-started-unarchived",
            flashed,
            false,
            t.setting("agents.started.unarchived.name"),
            Some(t.setting("agents.started.unarchived.description")),
            short_number_input(t, inp, this.settings.started_invalid[2]),
        ));
    }
    c = c.child(setting_row(
        t,
        "agents-auto-archive",
        flashed,
        false,
        t.setting("conversation.autoArchiveFinishedSessions.name"),
        Some(t.setting("conversation.autoArchiveFinishedSessions.description")),
        switch_btn(
            t,
            "sw-auto-archive-sessions",
            this.settings.auto_archive_finished_sessions,
            false,
            cx,
            |this, _, cx| {
                this.settings.auto_archive_finished_sessions =
                    !this.settings.auto_archive_finished_sessions;
                cx.notify();
            },
        ),
    ));
    c
}

impl Workbench {
    pub(super) fn open_settings_agent(
        &mut self,
        id: &str,
        live: bool,
        auto_compact: bool,
        cx: &mut Context<Self>,
    ) {
        self.live_settings.agents_extra.confirm_logout = None;
        self.live_settings
            .agents_extra
            .controls
            .clear_agent_detail_ephemeral();
        self.settings.subpage = Some(SubPage::AgentDetail(id.to_string()));
        self.settings.open_menu = None;
        self.live_settings.agents_extra.open_compact_menu = None;
        self.settings.rename_agent_open = false;
        self.settings.confirm_remove_agent = false;
        self.settings.scroll_epoch += 1;
        if live {
            self.load_live_agent_details(id, cx);
            if auto_compact {
                self.load_live_agent_auto_compact(id, cx);
            }
        }
        cx.notify();
    }
}

fn render_agent_detail_page(
    this: &mut Workbench,
    live: bool,
    agent_id: &str,
    agents: &[AgentViewItem],
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let Some(agent) = agents.iter().find(|a| a.id == agent_id) else {
        return col()
            .child(row().child(ghost_btn(
                t,
                "back-missing-agent",
                t.tr("Agents", "智能体"),
                cx,
                |this, _, cx| {
                    this.settings.subpage = None;
                    this.settings.scroll_epoch += 1;
                    cx.notify();
                },
            )))
            .child(empty_state_card(
                t,
                "AiBrain01Icon",
                t.tr("Agent not found", "未找到该智能体"),
                t.tr(
                    "This agent is no longer in the list.",
                    "该智能体已不在列表中。",
                ),
                None,
            ));
    };

    if live
        && agent.takes_auto_compact
        && !this
            .live_settings
            .agents_extra
            .auto_compact
            .contains_key(&agent.id)
    {
        this.load_live_agent_auto_compact(&agent.id, cx);
    }

    if live {
        let controls = &this.live_settings.agents_extra.controls;
        let need_proxy_health = controls.proxy_health.is_none();
        let need_panel = !controls.panels.contains_key(&agent.id);
        let need_claude =
            agent.harness_id == "claude-code" && !controls.claude_settings.contains_key(&agent.id);
        let need_codebuddy =
            agent.harness_id == "codebuddy" && !controls.codebuddy_settings.contains_key(&agent.id);
        let need_program = !controls.agent_programs.contains_key(&agent.harness_id)
            && this
                .live_settings
                .agents_overview
                .as_ref()
                .and_then(|o| o.harnesses.iter().find(|h| h.id == agent.harness_id))
                .is_some_and(|h| h.missing_custom_program || h.has_found_program);
        let aid = agent.id.clone();
        let hid = agent.harness_id.clone();
        if need_proxy_health {
            this.load_live_proxy_status(cx);
        }
        if need_panel {
            this.load_live_agent_panel(&aid, cx);
        }
        if need_claude {
            this.load_live_claude_settings(&aid, cx);
        }
        if need_codebuddy {
            this.load_live_codebuddy_settings(&aid, cx);
        }
        if need_program {
            this.load_live_agent_program(&hid, cx);
        }
    }

    if !this.is_remote_workspace() {
        if live {
            let env_vars: Vec<String> = agent
                .sign_in_methods
                .iter()
                .filter(|m| m.kind == "env")
                .flat_map(|m| m.variables.iter().map(|v| v.name.clone()))
                .collect();
            if !env_vars.is_empty() {
                let refs: Vec<&str> = env_vars.iter().map(String::as_str).collect();
                this.ensure_agent_env_inputs(&agent.id, &refs, window, cx);
            }
        }
        let saved = if live {
            agent.proxy.clone()
        } else {
            this.live_settings
                .agents_extra
                .preview_proxy
                .get(&agent.id)
                .cloned()
        };
        this.ensure_agent_proxy(Some(&agent.id), saved, window, cx);
    }
    let detail_draft_report_panel = if live {
        this.render_live_draft_report_panel(window, cx)
    } else {
        None
    };
    let provider_section =
        super::providers::agent_section(this, &agent.id, &agent.name, &agent.harness_id, cx);
    let official_disabled = this
        .live_providers
        .snapshot
        .as_ref()
        .is_some_and(|snapshot| {
            snapshot
                .agents
                .iter()
                .any(|a| a.agent_id == agent.id && a.official_disabled)
        });
    let account_expanded = !official_disabled
        || this
            .live_settings
            .agents_extra
            .controls
            .expanded_official_account
            .as_deref()
            == Some(agent.id.as_str());
    let flashed = this.settings.row_state();
    let open_menu = this.settings.open_menu;
    let show_left = this.settings.usage_show_left;
    let busy = this.live_settings.agents_action_token.is_some();
    let has_others = agents
        .iter()
        .any(|other| other.harness_id == agent.harness_id && other.id != agent.id);

    let harness_str = match &agent.version {
        Some(v) => format!("{} {v}", agent.harness_name),
        None => agent.harness_name.clone(),
    };
    let on_harness = if t.zh {
        format!("运行于 {harness_str}")
    } else {
        format!("on {harness_str}")
    };
    let (dot_color, status_text) = if agent.disabled {
        (
            t.c("shell-faint"),
            format!("{} · {on_harness}", t.setting("agents.turnedOff")),
        )
    } else if agent.state == "failed" {
        (
            t.c("danger"),
            format!("{} · {on_harness}", t.tr("Failed", "启动失败")),
        )
    } else if agent.state == "sign_in" {
        (
            t.c("warning"),
            format!(
                "{} · {on_harness}",
                t.setting("agents.providers.needsSignIn")
            ),
        )
    } else if agent.state == "missing" {
        (
            t.c("shell-faint"),
            format!("{} · {on_harness}", t.tr("Not installed", "未安装")),
        )
    } else {
        (
            t.c("success"),
            format!("{} · {on_harness}", t.tr("Ready", "就绪")),
        )
    };

    let id_for_rename = agent.id.clone();
    let name_for_rename = agent.name.clone();
    let id_for_retry = agent.id.clone();
    let id_for_check = agent.id.clone();
    let active_action = this.live_settings.active_agent_action();

    let back_row = row().child(
        row()
            .id("back-from-agent-detail")
            .role(gpui::Role::Button)
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| {
                s.shadow(vec![
                    BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color"))
                        .spread_radius(px(1.5))
                        .inset(),
                ])
            })
            .cursor_pointer()
            .gap(px(5.))
            .px(px(8.))
            .py(px(4.))
            .ml(px(-8.))
            .rounded(px(6.))
            .text_size(px(t.ui - 0.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.c("shell-muted"))
            .hover(|s| s.bg(t.c("shell-hover")).text_color(t.c("shell-ink")))
            .on_click(cx.listener(|this, _, _, cx| {
                this.settings.subpage = None;
                this.settings.rename_agent_open = false;
                this.settings.confirm_remove_agent = false;
                this.settings.open_menu = None;
                this.live_settings.agents_extra.open_compact_menu = None;
                this.live_settings
                    .agents_extra
                    .controls
                    .clear_agent_detail_ephemeral();
                this.settings.scroll_epoch += 1;
                cx.notify();
            }))
            .child(icon("ArrowLeft01Icon", 14., t.c("shell-muted")))
            .child(t.tr("Agents", "智能体")),
    );

    let local_run = this.live_settings.agents_extra.running_task_for(&agent.id);
    let effective_running = agent.task_state.as_deref() == Some("running") || local_run.is_some();
    let effective_is_update = match (agent.task_kind.as_deref(), local_run) {
        (Some(k), _) => k == "update",
        (None, Some(r)) => r.is_update,
        (None, None) => false,
    };
    let cancelling_this = this.live_settings.agents_extra.cancelling_for(&agent.id);

    let header = row()
        .mt(px(12.))
        .justify_between()
        .gap(px(12.))
        .child(
            row()
                .flex_1()
                .min_w_0()
                .gap(px(14.))
                .child(agent_tile(
                    &agent.id,
                    42.,
                    agent.color.as_deref(),
                    agent.disabled,
                    t,
                ))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            row()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(20.))
                                        .line_height(px(26.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.c("shell-strong"))
                                        .child(SharedString::from(agent.name.clone())),
                                )
                                .when(agent.is_default && has_others, |el| {
                                    el.child(status_pill(
                                        t,
                                        PillTone::Neutral,
                                        t.setting("agents.default"),
                                    ))
                                })
                                .child(
                                    row()
                                        .id("btn-open-rename-agent")
                                        .role(gpui::Role::Button)
                                        .cursor_pointer()
                                        .w(px(24.))
                                        .h(px(24.))
                                        .justify_center()
                                        .rounded(px(6.))
                                        .hover(|s| s.bg(t.c("shell-hover")))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.settings.rename_agent_open =
                                                !this.settings.rename_agent_open;
                                            if this.settings.rename_agent_open
                                                && let Some(inp) =
                                                    this.settings.agent_name_input.clone()
                                            {
                                                let current = name_for_rename.clone();
                                                inp.update(cx, |s, cx| {
                                                    s.set_value(current, window, cx)
                                                });
                                            }
                                            cx.notify();
                                        }))
                                        .child(icon("Edit02Icon", 13., t.c("shell-muted"))),
                                ),
                        )
                        .child(
                            row()
                                .gap(px(6.))
                                .child(div().w(px(7.)).h(px(7.)).rounded(px(99.)).bg(dot_color))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(t.ui - 0.5))
                                        .text_color(t.c("shell-muted"))
                                        .child(SharedString::from(status_text)),
                                ),
                        ),
                ),
        )
        .when(live, |el| {
            let mut actions = row().flex_shrink_0().flex_wrap().gap(px(6.));
            if effective_running {
                let cancel_id = agent.id.clone();
                actions = actions.child(secondary_btn(
                    t,
                    "btn-agent-cancel-task",
                    if cancelling_this {
                        t.tr("Cancelling…", "正在取消…")
                    } else {
                        t.tr("Cancel task", "取消任务")
                    },
                    None,
                    cx,
                    move |this, _, cx| {
                        if !cancelling_this {
                            this.cancel_live_agent_task(
                                &cancel_id,
                                "running",
                                effective_is_update,
                                cx,
                            );
                        }
                    },
                ));
            } else if agent.can_install {
                let install_id = agent.id.clone();
                actions = actions.child(primary_btn(
                    t,
                    "btn-agent-install-head",
                    t.setting("agents.install.button"),
                    None,
                    cx,
                    move |this, _, cx| this.open_live_agent_install_confirm(&install_id, cx),
                ));
            } else if agent.can_update {
                let update_id = agent.id.clone();
                actions = actions.child(primary_btn(
                    t,
                    "btn-agent-update-head",
                    if agent.update_downgrade {
                        t.tr("Switch version", "切换版本")
                    } else {
                        t.tr("Update", "更新")
                    },
                    None,
                    cx,
                    move |this, _, cx| this.open_live_agent_update_confirm(&update_id, cx),
                ));
            }
            if agent.state == "failed" {
                actions = actions.child(secondary_btn(
                    t,
                    "btn-agent-retry",
                    t.tr("Retry", "重试"),
                    Some("RefreshIcon"),
                    cx,
                    move |this, _, cx| {
                        this.run_live_agent_action(
                            "retry",
                            json!({"action": "agentRetry", "agentId": id_for_retry}),
                            cx,
                        );
                    },
                ));
            }
            let checking_one = active_action == Some("checkOne");
            actions = actions.child(secondary_btn(
                t,
                "btn-agent-redetect",
                if checking_one {
                    t.tr("Detecting…", "检测中…")
                } else {
                    t.tr("Re-detect", "重新检测")
                },
                Some("RefreshIcon"),
                cx,
                move |this, _, cx| {
                    this.run_live_agent_action_for(
                        "checkOne",
                        Some(id_for_check.clone()),
                        json!({"action": "agentCheck", "agentId": id_for_check}),
                        cx,
                    );
                },
            ));
            el.child(actions)
        });

    let rename_bar = if this.settings.rename_agent_open {
        this.settings.agent_name_input.as_ref().map(|inp| {
            let save_id = id_for_rename.clone();
            card(t, false).p(px(12.)).child(
                row()
                    .gap(px(8.))
                    .child(
                        row()
                            .flex_1()
                            .h(px(30.))
                            .px(px(10.))
                            .rounded(px(7.))
                            .bg(t.c("bg-app"))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .child(
                                Input::new(inp)
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false)
                                    .px_0()
                                    .py_0()
                                    .w_full()
                                    .text_size(px(t.ui))
                                    .text_color(t.c("shell-ink")),
                            ),
                    )
                    .child(secondary_btn(
                        t,
                        "btn-rename-cancel",
                        t.tr("Cancel", "取消"),
                        None,
                        cx,
                        |this, _, cx| {
                            this.settings.rename_agent_open = false;
                            cx.notify();
                        },
                    ))
                    .child(primary_btn(
                        t,
                        "btn-rename-save",
                        t.tr("Save", "保存"),
                        None,
                        cx,
                        move |this, _, cx| {
                            let next_name = this
                                .settings
                                .agent_name_input
                                .as_ref()
                                .map(|i| i.read(cx).value().trim().to_owned())
                                .unwrap_or_default();
                            if next_name.is_empty() {
                                return;
                            }
                            if live {
                                this.run_live_agent_action(
                                    "rename",
                                    json!({
                                        "action": "agentRename",
                                        "agentId": save_id,
                                        "name": next_name
                                    }),
                                    cx,
                                );
                            } else {
                                if let Some(p) = this
                                    .settings
                                    .preview_agents
                                    .iter_mut()
                                    .find(|a| a.id == save_id)
                                {
                                    p.name = next_name;
                                }
                                this.settings.rename_agent_open = false;
                                cx.notify();
                            }
                        },
                    )),
            )
        })
    } else {
        None
    };

    // Enable card
    let toggle_id = agent.id.clone();
    let currently_enabled = !agent.disabled;
    let enable_card = card(t, true).child(setting_row(
        t,
        "agent-detail-enabled",
        flashed,
        true,
        t.setting("agents.enable.name"),
        Some(if currently_enabled {
            t.setting("agents.enable.on")
        } else {
            t.setting("agents.enable.off")
        }),
        switch_btn(
            t,
            "sw-agent-enabled",
            currently_enabled,
            busy,
            cx,
            move |this, _, cx| {
                let next_enabled = !currently_enabled;
                if live {
                    this.run_live_agent_action(
                        "toggle",
                        json!({
                            "action": "agentToggle",
                            "agentId": toggle_id,
                            "enabled": next_enabled
                        }),
                        cx,
                    );
                } else {
                    if let Some(p) = this
                        .settings
                        .preview_agents
                        .iter_mut()
                        .find(|a| a.id == toggle_id)
                    {
                        p.disabled = !next_enabled;
                    }
                    cx.notify();
                }
            },
        ),
    ));

    // Account section
    let account_label = agent
        .account_label
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|s| localize_account_label(s, t));
    let has_account_rows = account_label.is_some()
        || agent.account_email.is_some()
        || agent.api_key_set.is_some()
        || agent.isolation_mode.is_some()
        || !agent.sign_in_methods.is_empty()
        || agent.google_sign_in.is_some()
        || agent.shares_sign_in
        || (agent.can_logout && agent.signed_in)
        || this
            .live_settings
            .agents_extra
            .controls
            .panels
            .get(&agent.id)
            .is_some_and(|p| p.can_clear_credentials || p.credential_expired || p.shares_sign_in);

    let account_section = if official_disabled && !account_expanded {
        let expand_id = agent.id.clone();
        Some(
            col()
                .child(group_head(
                    t,
                    t.tr("Account", "账号"),
                    None,
                    Some(
                        ghost_btn(
                            t,
                            "btn-expand-official-account",
                            t.setting("agents.modelProviders.expandAccount"),
                            cx,
                            move |this, _, cx| {
                                this.live_settings
                                    .agents_extra
                                    .controls
                                    .expanded_official_account = Some(expand_id.clone());
                                cx.notify();
                            },
                        )
                        .into_any_element(),
                    ),
                    None,
                ))
                .child(card(t, false).child(setting_row(
                    t,
                    "agent-detail-account-bypassed",
                    flashed,
                    true,
                    t.setting("agents.modelProviders.accountBypassedTitle"),
                    Some(t.setting("agents.modelProviders.accountBypassedDesc")),
                    status_pill(
                        t,
                        PillTone::Neutral,
                        t.setting("agents.modelProviders.officialDisabledPill"),
                    ),
                ))),
        )
    } else {
        has_account_rows.then(|| {
            let refresh_acc_id = agent.id.clone();
            let mut acc_card = card(t, false);
            let mut first = true;
            if let Some(label) = &account_label {
                let is_plan = agent.account_kind == "account" && agent.harness_id != "deepseek";
                let full_label = join_plan_tier(label, agent.account_tier.as_deref());
                acc_card = acc_card.child(setting_row(
                    t,
                    "agent-detail-plan",
                    flashed,
                    first,
                    if is_plan {
                        t.setting("agents.plan")
                    } else {
                        t.tr("Sign-in method", "登录方式")
                    },
                    None,
                    div()
                        .text_size(px(t.ui))
                        .text_color(t.c("shell-ink"))
                        .child(SharedString::from(full_label)),
                ));
                first = false;
            }
            if let Some(email) = &agent.account_email {
                acc_card = acc_card.child(setting_row(
                    t,
                    "agent-detail-email",
                    flashed,
                    first,
                    t.tr("Email", "邮箱"),
                    None,
                    div()
                        .text_size(px(t.ui))
                        .text_color(t.c("shell-ink"))
                        .child(SharedString::from(email.clone())),
                ));
                first = false;
            }
            if let Some(iso) = &agent.isolation_mode {
                let is_file = iso == "file";
                acc_card = acc_card.child(setting_row(
                    t,
                    "agent-detail-isolation",
                    flashed,
                    first,
                    t.setting("agents.antigravity.isolationRow"),
                    Some(if is_file {
                        t.setting("agents.antigravity.isolationFileHint")
                    } else {
                        t.setting("agents.antigravity.isolationKeychainHint")
                    }),
                    status_pill(
                        t,
                        if is_file {
                            PillTone::Success
                        } else {
                            PillTone::Neutral
                        },
                        if is_file {
                            t.setting("agents.antigravity.isolationBadgeFile")
                        } else {
                            t.setting("agents.antigravity.isolationBadgeKeychain")
                        },
                    ),
                ));
                first = false;
            }
            if live
                && !this.is_remote_workspace()
                && let Some(key_set) = agent.api_key_set
            {
                let (description, buttons) = keys::controls(t, agent, key_set, busy, cx);
                acc_card = acc_card.child(setting_row(
                    t,
                    "agent-detail-apikey",
                    flashed,
                    first,
                    t.setting("agents.key.row"),
                    Some(&description),
                    buttons,
                ));
                first = false;
            }
            if live && !agent.disabled {
                acc_card = signin::rows(this, agent, acc_card, first, cx);
            }
            let header_right = (live || official_disabled).then(|| {
                row()
                    .gap(px(4.))
                    .when(official_disabled, |r| {
                        r.child(ghost_btn(
                            t,
                            "btn-collapse-official-account",
                            t.setting("agents.modelProviders.collapseAccount"),
                            cx,
                            |this, _, cx| {
                                this.live_settings
                                    .agents_extra
                                    .controls
                                    .expanded_official_account = None;
                                cx.notify();
                            },
                        ))
                    })
                    .when(live, |r| {
                        r.child(ghost_btn(
                            t,
                            "btn-refresh-account",
                            t.tr("Refresh", "重新读取"),
                            cx,
                            move |this, _, cx| {
                                this.run_live_agent_action(
                                    "refreshAccount",
                                    json!({"action": "agentRefreshAccount", "agentId": refresh_acc_id}),
                                    cx,
                                );
                            },
                        ))
                    })
                    .into_any_element()
            });
            col()
                .child(group_head(
                    t,
                    t.tr("Account", "账号"),
                    None,
                    header_right,
                    None,
                ))
                .child(acc_card)
        })
    };

    let native_providers_section = (live && account_expanded)
        .then(|| {
            this.live_settings
                .agents_extra
                .controls
                .panels
                .get(&agent.id)
                .cloned()
        })
        .flatten()
        .and_then(|panel| providers_panel::render(this, agent, &panel, cx));

    let reset_credits_el = (live && !official_disabled)
        .then(|| {
            this.live_settings
                .agents_extra
                .controls
                .panels
                .get(&agent.id)
                .cloned()
        })
        .flatten()
        .and_then(|panel| usage_reset::render(this, agent, &panel, flashed, cx));

    // Plan usage section
    let show_usage = !agent.disabled
        && !official_disabled
        && agent.account_kind != "api_key"
        && agent.account_kind != "gateway"
        && !(agent.harness_id == "deepseek" && agent.account_kind == "account");
    let usage_section = show_usage.then(|| {
        let refresh_lim_id = agent.id.clone();
        let check_lim_id = agent.id.clone();
        let header_right = live.then(|| {
            row()
                .gap(px(8.))
                .when_some(agent.observed_at, |el, obs| {
                    el.child(
                        div()
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("shell-faint"))
                            .child(SharedString::from(format_observed_ago(obs, t))),
                    )
                })
                .child(ghost_btn(
                    t,
                    "btn-refresh-limits",
                    t.tr("Refresh", "刷新"),
                    cx,
                    move |this, _, cx| {
                        this.run_live_agent_action(
                            "refreshLimits",
                            json!({"action": "agentRefreshLimits", "agentId": refresh_lim_id}),
                            cx,
                        );
                    },
                ))
                .into_any_element()
        });

        let body: AnyElement = if !agent.limits.is_empty() {
            let mut c = card(t, false);
            for (i, limit) in agent.limits.iter().enumerate() {
                let pct = limit
                    .used_percent
                    .map(|u| shown_percent(u, show_left))
                    .unwrap_or(0.);
                let reset_desc = limit.resets_at.and_then(|r| format_reset_time(r, t));
                c = c.child(
                    row()
                        .min_h(px(56.))
                        .py(px(10.))
                        .pl(px(16.))
                        .pr(px(14.))
                        .gap(px(16.))
                        .justify_between()
                        .when(i > 0, |el| {
                            el.border_t(px(0.5)).border_color(t.c("border-subtle"))
                        })
                        .child(row_label(
                            t,
                            &window_short_label(limit, t),
                            reset_desc.as_deref(),
                        ))
                        .child(long_meter(t, pct, &limit.level)),
                );
            }
            c.into_any_element()
        } else if let Some(reason) = &agent.limits_reason {
            div()
                .mt(px(8.))
                .px(px(2.))
                .text_size(px(t.ui - 1.))
                .text_color(t.c("shell-muted"))
                .child(limits_reason_text(reason, t))
                .into_any_element()
        } else if live && agent.reports_limits {
            card(t, false)
                .child(setting_row(
                    t,
                    "agent-detail-check-limits",
                    flashed,
                    true,
                    t.setting("agents.planLimits"),
                    None,
                    secondary_btn(
                        t,
                        "btn-check-limits",
                        t.setting("agents.checkLimits"),
                        None,
                        cx,
                        move |this, _, cx| {
                            this.run_live_agent_action(
                                "refreshLimits",
                                json!({"action": "agentRefreshLimits", "agentId": check_lim_id}),
                                cx,
                            );
                        },
                    ),
                ))
                .into_any_element()
        } else {
            div()
                .mt(px(8.))
                .px(px(2.))
                .text_size(px(t.ui - 1.))
                .text_color(t.c("shell-muted"))
                .child(if t.zh {
                    format!("{} 不提供套餐用量。", agent.name)
                } else {
                    format!("{} doesn’t report plan usage.", agent.name)
                })
                .into_any_element()
        };

        col()
            .child(group_head(
                t,
                t.setting("agents.usage"),
                None,
                header_right,
                None,
            ))
            .child(body)
            .when_some(reset_credits_el, |el, credits| el.child(credits))
            .when_some(agent.limits_error.as_ref(), |el, err| {
                el.child(
                    div()
                        .mt(px(6.))
                        .px(px(2.))
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("danger"))
                        .child(SharedString::from(err.clone())),
                )
            })
    });

    // Favorite / pinned models section (aligned with upstream FavoriteModelsGroup:
    // merges official models when official is enabled + bound model providers).
    let max_pinned = if live {
        this.live_settings
            .agents_overview
            .as_ref()
            .map(|o| o.max_pinned_models)
            .unwrap_or(DEFAULT_MAX_PINNED_MODELS)
    } else {
        DEFAULT_MAX_PINNED_MODELS
    };
    let favorite_options = collect_favorite_model_options(
        agent,
        this.live_providers.snapshot.as_ref(),
        official_disabled,
    );
    let saved_custom_models: Vec<String> = this.settings.workflow.models(&agent.id).to_vec();
    let show_custom_models = !agent.disabled;
    let favorites_section =
        (!favorite_options.is_empty() || !saved_custom_models.is_empty() || show_custom_models)
            .then(|| {
                render_favorite_models_section(
                    this,
                    live,
                    agent,
                    &favorite_options,
                    max_pinned,
                    busy,
                    cx,
                )
            });

    // Configuration card
    let mut cfg_card = card(t, false).child(setting_row(
        t,
        "agent-detail-harness",
        flashed,
        true,
        "Harness",
        None,
        row()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(t.ui - 0.5))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(harness_str)),
            )
            .child(ghost_btn(
                t,
                "btn-open-harness-from-agent",
                t.setting("agents.openHarnessButton"),
                cx,
                {
                    let harness = agent.harness_id.clone();
                    move |this, _, cx| {
                        this.settings.open_section(SectionId::Harnesses);
                        this.settings.subpage = Some(SubPage::HarnessDetail(harness.clone()));
                        this.load_live_agent_program(&harness, cx);
                        cx.notify();
                    }
                },
            )),
    ));

    if live
        && (agent.cli_command.is_some()
            || agent.update_available
            || agent.update_checked_at.is_some())
    {
        cfg_card = cfg_card.child(render_agent_cli_update_row(
            t,
            agent,
            flashed,
            active_action == Some("checkUpdates"),
            cx,
        ));
    }

    let pi_modes_enabled = if live {
        this.live_settings
            .agents_overview
            .as_ref()
            .map(|o| o.pi_permission_modes)
            .unwrap_or(this.settings.pi_permission_modes)
    } else {
        this.settings.pi_permission_modes
    };

    if agent.takes_optional_permission_modes {
        cfg_card = cfg_card.child(setting_row(
            t,
            "agent-detail-pi-permission-modes",
            flashed,
            false,
            t.setting("agents.piPermissionModes.name"),
            Some(t.setting("agents.piPermissionModes.description")),
            switch_btn(
                t,
                "sw-agent-pi-permission-modes",
                pi_modes_enabled,
                busy || agent.disabled,
                cx,
                move |this, _, cx| {
                    this.set_live_pi_permission_modes(!pi_modes_enabled, cx);
                },
            ),
        ));
    }

    if agent.takes_start_mode && (!agent.takes_optional_permission_modes || pi_modes_enabled) {
        let follow_label = follow_start_mode_label(&agent.harness_id, t);
        let cur_mode_label = agent
            .start_mode
            .as_deref()
            .and_then(|val| agent.modes.iter().find(|m| m.id == val))
            .map(|m| m.name.clone())
            .or_else(|| agent.start_mode.clone())
            .unwrap_or_else(|| follow_label.to_owned());
        cfg_card = cfg_card
            .child(setting_row(
                t,
                "agent-detail-start-mode",
                flashed,
                false,
                t.setting("agents.startMode.name"),
                Some(t.tr(
                    "The permission mode new sessions start in, regardless of the project’s own setting.",
                    "新会话一开始使用的权限模式，不论项目自己的设置怎么写。",
                )),
                select_trigger(
                    t,
                    "menu-agent-start-mode",
                    open_menu,
                    None,
                    &cur_mode_label,
                    cx,
                ),
            ))
            .when(open_menu == Some("menu-agent-start-mode"), |el| {
                el.child(render_start_mode_menu(
                    t,
                    live,
                    &agent.id,
                    follow_label,
                    agent.start_mode.as_deref(),
                    &agent.modes,
                    cx,
                ))
            });
    }

    if !this.is_remote_workspace()
        && let Some(proxy) = &this.settings.agent_proxy
    {
        cfg_card = cfg_card.child(proxy.detail(this, cx));
    }

    if live
        && agent.harness_id == "claude-code"
        && let Some(row) = harness_settings::claude_settings_row(this, &agent.id, flashed, cx)
    {
        cfg_card = cfg_card.child(row);
    }

    if live
        && agent.harness_id == "codebuddy"
        && let Some(row) = harness_settings::codebuddy_settings_row(this, &agent.id, flashed, cx)
    {
        cfg_card = cfg_card.child(row);
    }

    // Live auto-compact configuration (driven by real host capabilities + readback)
    if live && agent.takes_auto_compact {
        cfg_card = cfg_card.child(render_live_auto_compact_rows(this, agent, flashed, cx));
    }

    // Preview-only default model & auto-compact rows
    if !live
        && let (Some(model_idx), Some(compact_pct), Some(preview_pos)) = (
            agent.preview_model_idx,
            agent.preview_compact_pct,
            this.settings
                .preview_agents
                .iter()
                .position(|a| a.id == agent.id),
        )
    {
        let chosen_model = agent
            .models
            .get(model_idx.min(agent.models.len().saturating_sub(1)))
            .map(|m| m.name.clone())
            .unwrap_or_default();
        let model_opts: Vec<(usize, String)> = agent
            .models
            .iter()
            .enumerate()
            .map(|(i, m)| (i, m.name.clone()))
            .collect();
        cfg_card = cfg_card
            .child(setting_row(
                t,
                "agent-detail-model",
                flashed,
                false,
                t.tr("Default model", "默认模型"),
                Some(t.tr(
                    "Initial model selected when opening a fresh session.",
                    "使用该智能体新建会话时默认选中的模型。",
                )),
                select_trigger(t, "menu-agent-model", open_menu, None, &chosen_model, cx),
            ))
            .when(open_menu == Some("menu-agent-model"), |el| {
                let refs: Vec<(usize, &str, Option<&str>)> = model_opts
                    .iter()
                    .map(|(i, s)| (*i, s.as_str(), None))
                    .collect();
                el.child(inline_select_menu(
                    t,
                    "menu-agent-model-opt",
                    model_idx,
                    &refs,
                    cx,
                    move |this, choice, _, _| {
                        if let Some(p) = this.settings.preview_agents.get_mut(preview_pos) {
                            p.model_idx = choice;
                        }
                    },
                ))
            })
            .child(setting_row(
                t,
                "agent-detail-compact",
                flashed,
                false,
                t.tr("Auto-compact context at", "触发自动上下文压缩阈值"),
                Some(t.tr(
                    "Summarize older tool output before hitting context window limits.",
                    "在接近模型上下文上限前自动摘要早期工具输出。",
                )),
                segmented(
                    t,
                    "seg-agent-compact",
                    compact_pct,
                    &[(75u8, "75%"), (85, "85%"), (95, "95%")],
                    cx,
                    move |this, pct, _, cx| {
                        if let Some(p) = this.settings.preview_agents.get_mut(preview_pos) {
                            p.autocompact_pct = pct;
                        }
                        cx.notify();
                    },
                ),
            ));
    }

    if agent.harness_id == "antigravity"
        && !agent.is_default
        && agent.isolation_mode.as_deref() == Some("file")
    {
        let id = agent.id.clone();
        let shared = agent.isolation_shared_config.unwrap_or_else(|| {
            this.live_settings
                .agents_extra
                .shared_preview
                .get(&id)
                .copied()
                .unwrap_or(false)
        });
        cfg_card = cfg_card.child(setting_row(
            t,
            "agent-detail-shared-config",
            flashed,
            false,
            t.setting("agents.antigravity.configModeRow"),
            Some(t.setting(if shared {
                "agents.antigravity.configSharedHint"
            } else {
                "agents.antigravity.configIsolatedHint"
            })),
            segmented(
                t,
                "agent-shared-config",
                shared,
                &[
                    (false, t.setting("agents.antigravity.configIsolatedShort")),
                    (true, t.setting("agents.antigravity.configSharedShort")),
                ],
                cx,
                move |this, next, _, cx| {
                    if busy || shared == next {
                        return;
                    }
                    let Some(SubPage::AgentDetail(id)) = this.settings.subpage.clone() else {
                        return;
                    };
                    if live {
                        this.run_live_agent_action(
                            "setSharedConfig",
                            json!({"action":"agentSetSharedConfig","agentId":id,"shared":next}),
                            cx,
                        );
                    } else {
                        this.live_settings
                            .agents_extra
                            .shared_preview
                            .insert(id.clone(), next);
                        cx.notify();
                    }
                },
            ),
        ));
    }

    // Config places loaded from `agents.details` in live mode
    if let Some(places) = this.live_settings.agent_details.get(&agent.id).cloned() {
        for (idx, place) in places.iter().enumerate() {
            cfg_card = cfg_card.child(render_config_place_row(
                this, live, &agent.id, place, idx, cx,
            ));
        }
    }

    if this.page_available(crate::Page::Marketplace) {
        cfg_card = cfg_card.child(setting_row(
            t,
            "agent-detail-mcp-servers",
            flashed,
            false,
            t.setting("agents.mcpServers.name"),
            Some(t.setting("agents.mcpServers.description")),
            ghost_btn(
                t,
                "btn-agent-open-mcp-servers",
                t.setting("agents.mcpServers.open"),
                cx,
                |this, window, cx| this.open_installed_mcp_servers(window, cx),
            ),
        ));
    }

    if live {
        cfg_card = cfg_card.child(bridge_panels::render_diagnostics_row(
            this, agent, flashed, cx,
        ));
    }

    let sessions_bridge_section = live
        .then(|| bridge_panels::render_sessions_bridge_section(this, agent, flashed, cx))
        .flatten();

    let capabilities_section = live
        .then(|| {
            this.live_settings
                .agents_extra
                .controls
                .panels
                .get(&agent.id)
                .cloned()
        })
        .flatten()
        .and_then(|panel| capabilities::render(this, agent, &panel, flashed, cx));

    // Danger / Color card
    let mut danger_card = card(t, false);
    let mut danger_first = true;
    if let Some(cur_color) = agent.color.as_deref() {
        let mut swatches = row().gap(px(8.));
        for (ci, color) in AGENT_COLORS.iter().copied().enumerate() {
            let picked = cur_color == color;
            let color_agent_id = agent.id.clone();
            swatches = swatches.child(
                div()
                    .id(("detail-agent-color", ci))
                    .role(gpui::Role::Button)
                    .cursor_pointer()
                    .w(px(18.))
                    .h(px(18.))
                    .rounded(px(999.))
                    .bg(agent_badge_color(color, t))
                    .when(picked, |el| {
                        el.border(px(2.)).border_color(t.c("shell-strong"))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if live {
                            this.run_live_agent_action(
                                "color",
                                json!({
                                    "action": "agentSetColor",
                                    "agentId": color_agent_id,
                                    "color": color
                                }),
                                cx,
                            );
                        } else {
                            if let Some(p) = this
                                .settings
                                .preview_agents
                                .iter_mut()
                                .find(|a| a.id == color_agent_id)
                            {
                                p.color = Some(color);
                            }
                            cx.notify();
                        }
                    })),
            );
        }
        danger_card = danger_card.child(setting_row(
            t,
            "agent-detail-color",
            flashed,
            danger_first,
            t.tr("Badge color", "标识色"),
            Some(t.tr(
                "Dot on this agent’s mark to tell accounts apart.",
                "显示在智能体图标上的色点，用来区分不同账号。",
            )),
            swatches,
        ));
        danger_first = false;
    }

    let remove_id = agent.id.clone();
    let remove_ctrl: AnyElement = if this.settings.confirm_remove_agent {
        row()
            .gap(px(6.))
            .child(secondary_btn(
                t,
                "btn-remove-agent-cancel",
                t.tr("Cancel", "取消"),
                None,
                cx,
                |this, _, cx| {
                    this.settings.confirm_remove_agent = false;
                    cx.notify();
                },
            ))
            .child(danger_btn(
                t,
                "btn-remove-agent-confirm",
                t.tr("Remove", "确认移除"),
                true,
                cx,
                move |this, _, cx| {
                    if live {
                        this.run_live_agent_action(
                            "remove",
                            json!({"action": "agentRemove", "agentId": remove_id}),
                            cx,
                        );
                    } else {
                        if let Some(profile) = this
                            .settings
                            .preview_agents
                            .iter()
                            .find(|a| a.id == remove_id)
                        {
                            this.settings.harness.registered(profile.harness_id);
                        }
                        this.settings.preview_agents.retain(|a| a.id != remove_id);
                        if this.settings.default_agent_id.as_ref() == Some(&remove_id) {
                            this.settings.default_agent_id = None;
                        }
                        this.live_settings
                            .agents_extra
                            .preview_proxy
                            .remove(&remove_id);
                        this.live_settings
                            .agents_extra
                            .preview_pinned
                            .remove(&remove_id);
                        this.live_settings
                            .agents_extra
                            .shared_preview
                            .remove(&remove_id);
                        if let Some(snapshot) = &mut this.live_providers.snapshot {
                            snapshot.agents.retain(|a| a.agent_id != remove_id);
                        }
                        this.settings.confirm_remove_agent = false;
                        this.settings.subpage = None;
                        this.settings.scroll_epoch += 1;
                        cx.notify();
                    }
                },
            ))
            .into_any_element()
    } else {
        danger_btn(
            t,
            "btn-remove-agent",
            t.tr("Remove…", "移除…"),
            false,
            cx,
            |this, _, cx| {
                this.settings.confirm_remove_agent = true;
                cx.notify();
            },
        )
        .into_any_element()
    };

    danger_card = danger_card.child(setting_row(
        t,
        "agent-detail-remove",
        flashed,
        danger_first,
        t.setting("agents.remove.name"),
        Some(t.setting("agents.remove.description")),
        remove_ctrl,
    ));

    let detail_confirm_panel = if live
        && this
            .live_settings
            .agents_extra
            .task_confirm
            .as_ref()
            .is_some_and(|c| c.agent_id() == agent.id)
    {
        Some(render_agent_task_confirm_card(this, cx))
    } else {
        None
    };
    let detail_task_notice = if live && (effective_running || agent.task_has_error) {
        Some(render_agent_task_notice_card(
            t,
            agent,
            effective_running,
            effective_is_update,
            cancelling_this,
            cx,
        ))
    } else {
        None
    };

    let detail_missing_program_card = if live {
        let harness_meta = this
            .live_settings
            .agents_overview
            .as_ref()
            .and_then(|o| o.harnesses.iter().find(|h| h.id == agent.harness_id));
        let prog = this
            .live_settings
            .agents_extra
            .controls
            .agent_programs
            .get(&agent.harness_id);
        let show = harness_meta.is_some_and(|h| h.missing_custom_program || h.has_found_program)
            || prog.is_some_and(|p| p.missing_path.is_some() || p.found_path.is_some());
        if show {
            let binary_busy = this
                .live_settings
                .agents_extra
                .controls
                .binary_busy_for(&agent.harness_id);
            let binary_err = this
                .live_settings
                .agents_extra
                .controls
                .agent_binary_error
                .get(&agent.harness_id)
                .cloned();
            let missing_path = prog.and_then(|p| p.missing_path.as_deref());
            let found_path = prog.and_then(|p| p.found_path.as_deref());
            let custom_program = prog
                .map(|p| p.custom_program)
                .or_else(|| harness_meta.map(|h| h.custom_program))
                .unwrap_or(false);
            let can_choose = prog
                .map(|p| p.can_choose)
                .or_else(|| harness_meta.map(|h| h.can_choose_program))
                .unwrap_or(true);
            let desc = match missing_path {
                Some(path) => {
                    if t.zh {
                        format!("之前选择的程序已不在该位置：{path}")
                    } else {
                        format!("The previously chosen program is no longer at {path}.")
                    }
                }
                None => t
                    .tr(
                        "The previously chosen program could not be found.",
                        "之前选择的程序已找不到。",
                    )
                    .to_owned(),
            };
            let mut box_card = card(t, false)
                .p(px(14.))
                .gap(px(8.))
                .border_1()
                .border_color(t.c("warning"))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("shell-strong"))
                        .child(t.tr("Selected program not found", "找不到所选程序")),
                )
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .line_height(px(18.))
                        .text_color(t.c("shell-muted"))
                        .child(SharedString::from(desc)),
                );
            if let Some(found) = found_path {
                let found_label = if t.zh {
                    format!("在 PATH 中找到：{found}")
                } else {
                    format!("Found on PATH: {found}")
                };
                box_card = box_card.child(
                    div()
                        .font_family(this.settings.code_family())
                        .text_size(px(t.ui - 1.5))
                        .line_height(px(17.))
                        .text_color(t.c("shell-ink"))
                        .child(SharedString::from(found_label)),
                );
            }
            if let Some(err) = binary_err {
                box_card = box_card.child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("danger"))
                        .child(SharedString::from(err)),
                );
            }
            let mut actions = row().flex_wrap().justify_end().gap(px(8.));
            if custom_program {
                let reset_harness = agent.harness_id.clone();
                actions = actions.child(ghost_btn(
                    t,
                    "btn-agent-missing-reset",
                    t.setting("agents.reset"),
                    cx,
                    move |this, _, cx| {
                        if !binary_busy {
                            this.reset_live_agent_binary(&reset_harness, cx);
                        }
                    },
                ));
            }
            if can_choose {
                let choose_harness = agent.harness_id.clone();
                actions = actions.child(secondary_btn(
                    t,
                    "btn-agent-missing-choose",
                    if binary_busy {
                        t.tr("Choosing…", "处理中…")
                    } else {
                        t.setting("agents.chooseBinary")
                    },
                    None,
                    cx,
                    move |this, _, cx| {
                        if !binary_busy {
                            this.pick_live_agent_binary(&choose_harness, cx);
                        }
                    },
                ));
            }
            if let Some(found) = found_path {
                let use_harness = agent.harness_id.clone();
                let found_owned = found.to_owned();
                actions = actions.child(primary_btn(
                    t,
                    "btn-agent-use-found",
                    t.tr("Use the one on PATH", "改用 PATH 中的"),
                    None,
                    cx,
                    move |this, _, cx| {
                        if !binary_busy {
                            this.use_found_live_agent_binary(&use_harness, &found_owned, cx);
                        }
                    },
                ));
            }
            Some(box_card.child(actions))
        } else {
            None
        }
    } else {
        None
    };

    col()
        .child(back_row)
        .child(header)
        .when_some(rename_bar, |el, bar| el.child(bar))
        .when_some(detail_confirm_panel, |el, panel| el.child(panel))
        .when_some(detail_task_notice, |el, notice| el.child(notice))
        .when_some(detail_missing_program_card, |el, card| el.child(card))
        .child(enable_card)
        .when_some(account_section, |el, sec| el.child(sec))
        .when_some(native_providers_section, |el, sec| el.child(sec))
        .when_some(provider_section, |el, sec| el.child(sec))
        .when_some(usage_section, |el, sec| el.child(sec))
        .when_some(favorites_section, |el, sec| el.child(sec))
        .child(group_head(
            t,
            t.tr("Configuration", "配置"),
            None,
            None,
            None,
        ))
        .child(cfg_card)
        .when_some(detail_draft_report_panel, |el, panel| el.child(panel))
        .when_some(sessions_bridge_section, |el, sec| el.child(sec))
        .when_some(capabilities_section, |el, sec| el.child(sec))
        .child(div().mt(px(20.)).child(danger_card))
}

fn env_source_label(source: &str, t: Theme) -> &'static str {
    match source {
        "login-shell" => t.tr("Login shell", "登录 Shell"),
        "inherited" => t.tr("Inherited env", "继承环境"),
        "pending" => t.tr("Loading env", "加载环境"),
        _ => t.tr("Fallback env", "回退环境"),
    }
}

pub(super) fn render_host_cli_toolbar(
    this: &Workbench,
    env: Option<&LiveEnvironmentInfo>,
    update_count: usize,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let active_action = this.live_settings.active_agent_action();
    let busy = this.live_settings.agents_action_token.is_some();
    let mut summary_parts: Vec<String> = Vec::new();
    if let Some(env) = env {
        summary_parts.push(env_source_label(&env.source, t).to_owned());
        if let Some(node) = env.node_version.as_deref() {
            summary_parts.push(format!("Node {node}"));
        }
        summary_parts.push(if env.npm_available {
            t.tr("npm ready", "npm 可用").to_owned()
        } else {
            t.tr("npm not found", "未检测到 npm").to_owned()
        });
        if let Some(ts) = env.resolved_at {
            summary_parts.push(format_observed_ago(ts, t));
        }
    }
    if update_count > 0 {
        summary_parts.push(if t.zh {
            format!("{update_count} 个 CLI 有更新")
        } else if update_count == 1 {
            "1 CLI update available".to_owned()
        } else {
            format!("{update_count} CLI updates available")
        });
    }

    let summary_text = if summary_parts.is_empty() {
        t.tr(
            "Re-detect installed CLIs, reload PATH environment, or check update status.",
            "可重新检测本机已安装 CLI、重载环境变量，或检查更新状态（不执行安装/升级）。",
        )
        .to_owned()
    } else {
        summary_parts.join(" · ")
    };

    let controls = row()
        .flex_wrap()
        .gap(px(6.))
        .child(secondary_btn(
            t,
            "btn-agents-redetect-all",
            if active_action == Some("check") {
                t.tr("Detecting…", "检测中…")
            } else {
                t.tr("Re-detect CLIs", "重新检测")
            },
            Some("RefreshIcon"),
            cx,
            move |this, _, cx| {
                if busy {
                    return;
                }
                this.run_live_agent_action("check", json!({"action": "agentCheck"}), cx);
            },
        ))
        .child(secondary_btn(
            t,
            "btn-agents-reload-env",
            if active_action == Some("reloadEnv") {
                t.tr("Reloading…", "重载中…")
            } else {
                t.tr("Reload env", "重载环境")
            },
            None,
            cx,
            move |this, _, cx| {
                if busy {
                    return;
                }
                this.run_live_agent_action(
                    "reloadEnv",
                    json!({"action": "agentReloadEnvironment"}),
                    cx,
                );
            },
        ))
        .child(secondary_btn(
            t,
            "btn-agents-check-updates",
            if active_action == Some("checkUpdates") {
                t.tr("Checking…", "检查中…")
            } else {
                t.tr("Check updates", "检查更新")
            },
            None,
            cx,
            move |this, _, cx| {
                if busy {
                    return;
                }
                this.run_live_agent_action(
                    "checkUpdates",
                    json!({"action": "agentCheckUpdates"}),
                    cx,
                );
            },
        ));

    let header_bar = if this.settings.narrow_page {
        col()
            .gap(px(10.))
            .child(
                div()
                    .text_size(px(t.ui - 1.))
                    .line_height(px(18.))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(summary_text)),
            )
            .child(controls)
    } else {
        row()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(t.ui - 1.))
                    .line_height(px(18.))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(summary_text)),
            )
            .child(controls)
    };

    let mut box_card = card(t, false)
        .px(px(14.))
        .py(px(12.))
        .gap(px(8.))
        .child(header_bar);

    if let Some(warning) = env.and_then(|e| e.warning.as_deref()) {
        box_card = box_card.child(
            div()
                .text_size(px(t.ui - 1.5))
                .line_height(px(17.))
                .text_color(t.c("warning"))
                .child(SharedString::from(warning.to_owned())),
        );
    }

    if let Some(note) = this.live_settings.agents_extra.last_updates_note.as_deref() {
        box_card = box_card.child(
            row()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(t.ui - 1.5))
                        .line_height(px(17.))
                        .text_color(t.c("shell-ink"))
                        .child(SharedString::from(note.to_owned())),
                )
                .child(ghost_btn(
                    t,
                    "btn-dismiss-updates-note",
                    t.setting("agents.task.dismiss"),
                    cx,
                    |this, _, cx| {
                        this.live_settings.agents_extra.last_updates_note = None;
                        cx.notify();
                    },
                )),
        );
    }

    if let Some(err) = this.live_settings.agents_extra.last_env_error.as_deref() {
        box_card = box_card.child(
            row()
                .flex_wrap()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(t.ui - 1.5))
                        .line_height(px(17.))
                        .text_color(t.c("danger"))
                        .child(SharedString::from(err.to_owned())),
                )
                .child(
                    row()
                        .gap(px(4.))
                        .child(ghost_btn(
                            t,
                            "btn-retry-env-action",
                            t.tr("Retry", "重试"),
                            cx,
                            |this, _, cx| {
                                this.run_live_agent_action(
                                    "check",
                                    json!({"action": "agentCheck"}),
                                    cx,
                                );
                            },
                        ))
                        .child(ghost_btn(
                            t,
                            "btn-dismiss-env-err",
                            t.setting("agents.task.dismiss"),
                            cx,
                            |this, _, cx| {
                                this.live_settings.agents_extra.last_env_error = None;
                                cx.notify();
                            },
                        )),
                ),
        );
    }

    box_card
}

fn render_agent_cli_update_row(
    t: Theme,
    agent: &AgentViewItem,
    flashed: super::controls::RowState<'_>,
    checking_updates: bool,
    cx: &mut Context<Workbench>,
) -> gpui::Stateful<Div> {
    let cli_desc = match (
        agent.cli_command.as_deref(),
        agent.cli_found,
        agent.cli_version.as_deref(),
        agent.cli_problem.as_deref(),
    ) {
        (Some(cmd), Some(true), Some(ver), Some("too-old")) => {
            let min_v = agent.cli_minimum_version.as_deref().unwrap_or("");
            if t.zh {
                format!("{cmd} {ver} 版本过旧（最低要求 {min_v}）。")
            } else {
                format!("{cmd} {ver} is too old (minimum {min_v}).")
            }
        }
        (Some(cmd), Some(true), Some(ver), Some("unsupported")) => {
            if t.zh {
                format!("检测到 {cmd} {ver}，但当前启动方式不受支持。")
            } else {
                format!("Found {cmd} {ver}, but this executable wrapper is unsupported.")
            }
        }
        (Some(cmd), Some(true), _, Some("failed")) => {
            if t.zh {
                format!("检测到 {cmd}，但无法读取版本号。")
            } else {
                format!("Found {cmd}, but its version could not be read.")
            }
        }
        (Some(cmd), Some(true), Some(ver), None) => {
            if t.zh {
                format!("已检测到 {cmd} {ver}。")
            } else {
                format!("Detected {cmd} {ver}.")
            }
        }
        (Some(cmd), Some(true), None, None) => {
            if t.zh {
                format!("已检测到 {cmd}。")
            } else {
                format!("Detected {cmd}.")
            }
        }
        (Some(cmd), Some(false), _, _) => {
            if t.zh {
                format!("PATH 中未找到 {cmd}。")
            } else {
                format!("{cmd} was not found on PATH.")
            }
        }
        _ => t
            .tr(
                "CLI detection and update status (check only).",
                "CLI 检测与更新状态（仅检查状态，不自动升级）。",
            )
            .to_owned(),
    };

    let status_badge: AnyElement = if agent.update_available {
        let label = match agent.update_version.as_deref() {
            Some(ver) => {
                if t.zh {
                    format!("新版本 v{ver}")
                } else {
                    format!("Update v{ver}")
                }
            }
            None => t.tr("Update available", "有新版本").to_owned(),
        };
        status_pill(t, PillTone::Accent, &label).into_any_element()
    } else if agent.cli_problem.is_some() {
        status_pill(t, PillTone::Warning, t.tr("Needs attention", "需处理")).into_any_element()
    } else if agent.cli_found == Some(false) {
        status_pill(t, PillTone::Neutral, t.tr("Missing", "未找到")).into_any_element()
    } else if agent.update_checked_at.is_some() {
        status_pill(t, PillTone::Success, t.setting("agents.update.upToDate")).into_any_element()
    } else {
        status_pill(t, PillTone::Neutral, t.tr("Installed", "已检测")).into_any_element()
    };

    let update_id = agent.id.clone();
    let unskip_id = agent.id.clone();
    let managed_ver = agent.managed_update_version.clone();
    let control = row()
        .flex_wrap()
        .gap(px(6.))
        .child(status_badge)
        .when(agent.can_update && !agent.update_skipped, |el| {
            let label = match managed_ver.as_deref() {
                Some(ver) if !agent.update_downgrade => {
                    if t.zh {
                        format!("更新至 v{ver}")
                    } else {
                        format!("Update to v{ver}")
                    }
                }
                _ if agent.update_downgrade => t.tr("Switch version", "切换版本").to_owned(),
                _ => t.tr("Update", "更新").to_owned(),
            };
            el.child(secondary_btn(
                t,
                "btn-detail-open-update",
                &label,
                None,
                cx,
                move |this, _, cx| this.open_live_agent_update_confirm(&update_id, cx),
            ))
        })
        .when(agent.can_update && agent.update_skipped, |el| {
            el.child(ghost_btn(
                t,
                "btn-detail-unskip-update",
                t.tr("Restore update", "恢复更新提示"),
                cx,
                move |this, _, cx| this.unskip_live_agent_update(&unskip_id, cx),
            ))
        })
        .when(
            agent.cli_checkable || agent.update_checked_at.is_some(),
            |el| {
                el.child(ghost_btn(
                    t,
                    "btn-detail-check-updates",
                    if checking_updates {
                        t.tr("Checking…", "检查中…")
                    } else {
                        t.tr("Check updates", "检查更新")
                    },
                    cx,
                    |this, _, cx| {
                        this.run_live_agent_action(
                            "checkUpdates",
                            json!({"action": "agentCheckUpdates"}),
                            cx,
                        );
                    },
                ))
            },
        );

    setting_row(
        t,
        "agent-detail-cli-status",
        flashed,
        false,
        t.tr("CLI & updates", "CLI 与更新状态"),
        Some(&cli_desc),
        control,
    )
}

fn task_method_label(method: &str, t: Theme) -> &'static str {
    match method {
        "copy" => t.tr("Kettu-managed package", "Kettu 托管包"),
        "archive" => t.tr("Kettu-managed archive", "Kettu 托管发行包"),
        "npm" => "npm",
        "brew" => "Homebrew",
        "winget" => "WinGet",
        "pnpm" => "pnpm",
        "bun" => "bun",
        "yarn" => "yarn",
        _ => t.tr("Managed route", "受管方式"),
    }
}

fn source_kind_label(source: &str, t: Theme) -> &'static str {
    match source {
        "registry" => t.tr("ACP Registry", "ACP Registry"),
        "kettu" => t.tr("Kettu compatibility manifest", "Kettu 托管清单"),
        "npm" => t.tr("npm registry", "npm 仓库"),
        "brew" => "Homebrew",
        "winget" => "WinGet",
        "pypi" => "PyPI (uvx)",
        _ => t.tr("Vendor release", "官方发行源"),
    }
}

fn render_agent_task_notice_card(
    t: Theme,
    agent: &AgentViewItem,
    running: bool,
    is_update: bool,
    cancelling: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let method_note = agent
        .task_method
        .as_deref()
        .map(|m| task_method_label(m, t));

    let title = if running {
        if is_update {
            t.tr("Updating Kettu-managed CLI…", "正在更新 Kettu 托管 CLI…")
        } else {
            t.tr("Installing CLI…", "正在安装 CLI…")
        }
    } else if is_update {
        t.setting("agents.update.failedTitle")
    } else {
        t.setting("agents.install.failedTitle")
    };

    let body = if running {
        if is_update {
            t.tr(
                "Installing side-by-side. Running sessions stay unaffected.",
                "正在并排安装，运行中的会话不受影响。",
            )
            .to_owned()
        } else if let Some(m) = method_note {
            if t.zh {
                format!("正在通过 {m} 安装，请稍候或随时取消。")
            } else {
                format!("Installing via {m}. You can cancel at any time.")
            }
        } else {
            t.tr(
                "Installing in background. You can cancel at any time.",
                "正在后台安装，可随时取消。",
            )
            .to_owned()
        }
    } else if is_update {
        t.tr(
            "The previous version was kept untouched. You can retry after checking host status or dismiss this notice.",
            "已保留原有版本。可重新检查主机状态后重试，或清除该提示。",
        )
        .to_owned()
    } else {
        t.tr(
            "Install did not finish. Re-check host prerequisites before retrying, or dismiss this notice.",
            "安装未完成。重试前会重新检查本机环境与方案，也可清除此提示。",
        )
        .to_owned()
    };

    let cancel_id = agent.id.clone();
    let retry_id = agent.id.clone();
    let controls = if running {
        row().gap(px(6.)).child(secondary_btn(
            t,
            "btn-notice-cancel-task",
            if cancelling {
                t.tr("Cancelling…", "正在取消…")
            } else {
                t.tr("Cancel", "取消")
            },
            None,
            cx,
            move |this, _, cx| {
                if !cancelling {
                    this.cancel_live_agent_task(&cancel_id, "running", is_update, cx);
                }
            },
        ))
    } else {
        row()
            .flex_wrap()
            .gap(px(6.))
            .child(secondary_btn(
                t,
                "btn-notice-retry-task",
                t.tr("Retry", "重试"),
                Some("RefreshIcon"),
                cx,
                move |this, _, cx| {
                    if is_update {
                        this.open_live_agent_update_confirm(&retry_id, cx);
                    } else {
                        this.open_live_agent_install_confirm(&retry_id, cx);
                    }
                },
            ))
            .child(ghost_btn(
                t,
                "btn-notice-dismiss-task",
                if cancelling {
                    t.tr("Clearing…", "清除中…")
                } else {
                    t.tr("Dismiss", "清除")
                },
                cx,
                move |this, _, cx| {
                    if !cancelling {
                        this.cancel_live_agent_task(&cancel_id, "failed", is_update, cx);
                    }
                },
            ))
    };

    card(t, false)
        .p(px(14.))
        .gap(px(8.))
        .border_1()
        .border_color(if running {
            t.c("border-default")
        } else {
            t.c("danger-border")
        })
        .child(
            row()
                .flex_wrap()
                .justify_between()
                .gap(px(10.))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(t.ui))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if running {
                                    t.c("shell-strong")
                                } else {
                                    t.c("danger")
                                })
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(px(t.ui - 1.))
                                .line_height(px(17.))
                                .text_color(t.c("shell-muted"))
                                .child(SharedString::from(body)),
                        ),
                )
                .child(controls),
        )
}

fn render_confirm_fact_row(t: Theme, label: &str, value: String) -> Div {
    row()
        .flex_wrap()
        .justify_between()
        .gap(px(8.))
        .child(
            div()
                .text_size(px(t.ui - 1.))
                .text_color(t.c("shell-muted"))
                .child(SharedString::from(label.to_owned())),
        )
        .child(
            div()
                .text_size(px(t.ui - 1.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-ink"))
                .child(SharedString::from(value)),
        )
}

pub(super) fn render_agent_task_confirm_card(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let busy = this.live_settings.agents_action_token.is_some();
    let task_busy = this.live_settings.agents_extra.has_running_task();
    let Some(confirm) = this.live_settings.agents_extra.task_confirm.clone() else {
        return div();
    };

    let mut panel = card(t, false)
        .p(px(16.))
        .gap(px(10.))
        .border_1()
        .border_color(t.c("border-strong"));

    match confirm {
        LiveAgentTaskConfirm::LoadingInstall(_) | LiveAgentTaskConfirm::LoadingUpdate(_) => {
            let is_update = matches!(confirm, LiveAgentTaskConfirm::LoadingUpdate(_));
            panel = panel.child(
                row()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .text_size(px(t.ui))
                            .text_color(t.c("shell-muted"))
                            .child(if is_update {
                                t.tr(
                                    "Re-reading host status and update plan…",
                                    "正在从主机重读状态与更新计划…",
                                )
                            } else {
                                t.tr(
                                    "Re-reading host status and install offer…",
                                    "正在从主机重读状态与安装方案…",
                                )
                            }),
                    )
                    .child(ghost_btn(
                        t,
                        "btn-confirm-loading-cancel",
                        t.tr("Cancel", "取消"),
                        cx,
                        |this, _, cx| {
                            this.live_settings.agents_extra.task_confirm = None;
                            this.live_settings.agents_extra.task_confirm_token = None;
                            cx.notify();
                        },
                    )),
            );
        }
        LiveAgentTaskConfirm::Error {
            agent_id,
            is_update,
            message,
        } => {
            let recheck_id = agent_id.clone();
            panel = panel
                .child(
                    div()
                        .text_size(px(t.ui + 0.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("danger"))
                        .child(if is_update {
                            t.tr("Update could not proceed", "无法继续更新")
                        } else {
                            t.tr("Install could not proceed", "无法继续安装")
                        }),
                )
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .line_height(px(18.))
                        .text_color(t.c("shell-ink"))
                        .child(SharedString::from(message)),
                )
                .child(
                    row()
                        .flex_wrap()
                        .justify_end()
                        .gap(px(8.))
                        .child(ghost_btn(
                            t,
                            "btn-confirm-err-close",
                            t.tr("Close", "关闭"),
                            cx,
                            |this, _, cx| {
                                this.live_settings.agents_extra.task_confirm = None;
                                cx.notify();
                            },
                        ))
                        .child(secondary_btn(
                            t,
                            "btn-confirm-err-recheck",
                            t.tr("Re-check", "重新检查"),
                            Some("RefreshIcon"),
                            cx,
                            move |this, _, cx| {
                                if is_update {
                                    this.open_live_agent_update_confirm(&recheck_id, cx);
                                } else {
                                    this.open_live_agent_install_confirm(&recheck_id, cx);
                                }
                            },
                        )),
                );
        }
        LiveAgentTaskConfirm::InstallReady {
            offer,
            selected_route,
        } => {
            let title = if t.zh {
                format!("安装 {}（{}）", offer.agent_name, offer.harness_name)
            } else {
                format!("Install {} ({})", offer.agent_name, offer.harness_name)
            };
            let refresh_id = offer.agent_id.clone();
            panel = panel.child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(t.ui + 0.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("shell-strong"))
                            .child(SharedString::from(title)),
                    )
                    .child(
                        row()
                            .gap(px(4.))
                            .child(ghost_btn(
                                t,
                                "btn-install-offer-refresh",
                                t.tr("Refresh", "重新检查"),
                                cx,
                                move |this, _, cx| {
                                    this.open_live_agent_install_confirm(&refresh_id, cx);
                                },
                            ))
                            .child(ghost_btn(
                                t,
                                "btn-install-offer-close",
                                t.tr("Cancel", "取消"),
                                cx,
                                |this, _, cx| {
                                    this.live_settings.agents_extra.task_confirm = None;
                                    cx.notify();
                                },
                            )),
                    ),
            );

            if offer.busy {
                panel = panel.child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("warning"))
                        .child(t.tr(
                            "A task is currently running for this agent. Wait for it or cancel it first.",
                            "该智能体当前已有运行中的任务，请等待完成或先取消。",
                        )),
                );
            } else if !offer.eligible {
                panel = panel.child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr(
                            "This agent is already installed or disabled on the host.",
                            "该智能体在主机上已安装或处于停用状态，无需安装。",
                        )),
                );
            } else if offer.routes.is_empty() {
                panel = panel.child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr(
                            "No Kettu-managed or safe package-manager install route is offered by this host.",
                            "当前主机未提供 Kettu 托管或受管包管理器安装方式，请按官方方式安装后再重新检测。",
                        )),
                );
            } else {
                let idx = selected_route.min(offer.routes.len().saturating_sub(1));
                let route = &offer.routes[idx];

                if offer.routes.len() > 1 {
                    let mut picker = row().flex_wrap().gap(px(6.));
                    for (ri, item) in offer.routes.iter().enumerate() {
                        let picked = ri == idx;
                        let r_label = task_method_label(&item.id, t);
                        picker = picker.child(
                            row()
                                .id(("install-route-opt", ri))
                                .role(gpui::Role::Button)
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(|s| {
                                    s.shadow(vec![
                                        BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color"))
                                            .spread_radius(px(1.5))
                                            .inset(),
                                    ])
                                })
                                .cursor_pointer()
                                .h(px(30.))
                                .px(px(10.))
                                .gap(px(6.))
                                .rounded(px(7.))
                                .bg(if picked {
                                    t.c("shell-select")
                                } else {
                                    t.c("bg-app")
                                })
                                .border_1()
                                .border_color(if picked {
                                    t.c("border-strong")
                                } else {
                                    t.c("border-subtle")
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(LiveAgentTaskConfirm::InstallReady {
                                        selected_route,
                                        ..
                                    }) = &mut this.live_settings.agents_extra.task_confirm
                                    {
                                        *selected_route = ri;
                                        cx.notify();
                                    }
                                }))
                                .child(
                                    div()
                                        .text_size(px(t.ui - 0.5))
                                        .text_color(t.c("shell-ink"))
                                        .child(r_label),
                                )
                                .when(item.managed_by_kettu, |el| {
                                    el.child(status_pill(
                                        t,
                                        PillTone::Success,
                                        t.tr("Recommended", "推荐"),
                                    ))
                                }),
                        );
                    }
                    panel = panel.child(picker);
                }

                let target_text = match (&route.target_name, &route.version) {
                    (Some(name), Some(ver)) => format!("{name} v{ver}"),
                    (Some(name), None) => name.clone(),
                    (None, Some(ver)) => format!("{} v{ver}", route.target_kind),
                    (None, None) => route.target_kind.clone(),
                };
                let impact = if route.first_start {
                    t.tr(
                        "Fetched automatically on first session start; no immediate install runs here.",
                        "将在首次启动会话时自动拉取，无需立即安装。",
                    )
                } else if route.managed_by_kettu {
                    t.tr(
                        "Installs into Kettu’s managed folder without changing your login, credentials or system PATH.",
                        "安装到 Kettu 托管目录，不修改现有登录、凭据或系统 PATH。",
                    )
                } else {
                    t.tr(
                        "Installs through your computer’s package manager without running custom shell scripts or touching login.",
                        "通过本机包管理器安装，不执行自定义脚本，也不修改登录状态。",
                    )
                };

                let mut facts = col()
                    .p(px(12.))
                    .gap(px(6.))
                    .rounded(px(8.))
                    .bg(t.c("bg-app"))
                    .child(render_confirm_fact_row(
                        t,
                        t.tr("Target", "目标"),
                        target_text,
                    ))
                    .child(render_confirm_fact_row(
                        t,
                        t.tr("Source", "来源"),
                        source_kind_label(&route.source_kind, t).to_owned(),
                    ))
                    .child(render_confirm_fact_row(
                        t,
                        t.tr("Method", "方式"),
                        task_method_label(&route.id, t).to_owned(),
                    ));
                if let Some(bytes) = route.size_bytes {
                    let size_str = if route.size_package_only {
                        format!(
                            "{} ({})",
                            format_size_bytes(bytes),
                            t.tr("package only", "仅主包")
                        )
                    } else {
                        format_size_bytes(bytes)
                    };
                    facts = facts.child(render_confirm_fact_row(
                        t,
                        t.tr("Download size", "下载体积"),
                        size_str,
                    ));
                }
                for need in &route.needs {
                    if !need.ok {
                        let req = match (&need.minimum, &need.found) {
                            (Some(min), Some(found)) => {
                                if t.zh {
                                    format!("{} 需要 ≥ {min}（当前 {found}）", need.kind)
                                } else {
                                    format!("{} >= {min} required (found {found})", need.kind)
                                }
                            }
                            (Some(min), None) => {
                                if t.zh {
                                    format!("缺少 {}（最低要求 {min}）", need.kind)
                                } else {
                                    format!("Missing {} (minimum {min})", need.kind)
                                }
                            }
                            _ => {
                                if t.zh {
                                    format!("缺少依赖 {}", need.kind)
                                } else {
                                    format!("Missing {}", need.kind)
                                }
                            }
                        };
                        facts = facts.child(
                            div()
                                .text_size(px(t.ui - 1.5))
                                .text_color(t.c("danger"))
                                .child(SharedString::from(req)),
                        );
                    }
                }
                facts = facts.child(
                    div()
                        .pt(px(2.))
                        .text_size(px(t.ui - 1.5))
                        .line_height(px(17.))
                        .text_color(t.c("shell-muted"))
                        .child(impact),
                );
                panel = panel.child(facts);

                let can_choose_elsewhere = this
                    .live_settings
                    .agents_overview
                    .as_ref()
                    .and_then(|o| o.harnesses.iter().find(|h| h.id == offer.agent_id))
                    .is_some_and(|h| h.can_choose_program);
                let binary_busy = this
                    .live_settings
                    .agents_extra
                    .controls
                    .binary_busy_for(&offer.agent_id);
                let mut footer = row().flex_wrap().justify_end().gap(px(8.));
                if can_choose_elsewhere {
                    let choose_harness = offer.agent_id.clone();
                    footer = footer.child(ghost_btn(
                        t,
                        "btn-install-choose-elsewhere",
                        t.setting("agents.install.elsewhere"),
                        cx,
                        move |this, _, cx| {
                            if !binary_busy {
                                this.pick_live_agent_binary(&choose_harness, cx);
                            }
                        },
                    ));
                }
                footer = footer.child(secondary_btn(
                    t,
                    "btn-install-confirm-cancel",
                    t.tr("Cancel", "取消"),
                    None,
                    cx,
                    |this, _, cx| {
                        this.live_settings.agents_extra.task_confirm = None;
                        cx.notify();
                    },
                ));
                if route.installable && route.available {
                    let confirm_agent = offer.agent_id.clone();
                    let confirm_route = route.id.clone();
                    let confirm_fp = route.fingerprint.clone();
                    footer = footer.child(primary_btn(
                        t,
                        "btn-install-confirm-go",
                        if task_busy {
                            t.tr("Task running…", "有任务进行中…")
                        } else {
                            t.tr("Confirm install", "确认安装")
                        },
                        None,
                        cx,
                        move |this, _, cx| {
                            if !task_busy {
                                this.confirm_live_agent_install(
                                    &confirm_agent,
                                    &confirm_route,
                                    &confirm_fp,
                                    cx,
                                );
                            }
                        },
                    ));
                } else {
                    footer = footer.child(secondary_btn(
                        t,
                        "btn-install-reload-env",
                        t.tr("Reload env", "重载环境"),
                        Some("RefreshIcon"),
                        cx,
                        move |this, _, cx| {
                            if !busy {
                                this.run_live_agent_action(
                                    "reloadEnv",
                                    json!({"action": "agentReloadEnvironment"}),
                                    cx,
                                );
                            }
                        },
                    ));
                }
                panel = panel.child(footer);
            }
        }
        LiveAgentTaskConfirm::UpdateReady(plan) => {
            let title = if plan.downgrade {
                if t.zh {
                    format!("切换版本：{}（{}）", plan.agent_name, plan.harness_name)
                } else {
                    format!(
                        "Switch version: {} ({})",
                        plan.agent_name, plan.harness_name
                    )
                }
            } else if t.zh {
                format!("更新 {}（{}）", plan.agent_name, plan.harness_name)
            } else {
                format!("Update {} ({})", plan.agent_name, plan.harness_name)
            };
            let refresh_id = plan.agent_id.clone();
            panel = panel.child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(t.ui + 0.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("shell-strong"))
                            .child(SharedString::from(title)),
                    )
                    .child(
                        row()
                            .gap(px(4.))
                            .child(ghost_btn(
                                t,
                                "btn-update-plan-refresh",
                                t.tr("Refresh", "重新检查"),
                                cx,
                                move |this, _, cx| {
                                    this.open_live_agent_update_confirm(&refresh_id, cx);
                                },
                            ))
                            .child(ghost_btn(
                                t,
                                "btn-update-plan-close",
                                t.tr("Cancel", "取消"),
                                cx,
                                |this, _, cx| {
                                    this.live_settings.agents_extra.task_confirm = None;
                                    cx.notify();
                                },
                            )),
                    ),
            );

            if plan.busy {
                panel = panel.child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("warning"))
                        .child(t.tr(
                            "An install or update task is already running for this agent.",
                            "该智能体已有正在运行的安装或更新任务。",
                        )),
                );
            } else if !plan.eligible {
                panel = panel.child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr(
                            "No Kettu-managed update is currently eligible for this agent.",
                            "该智能体当前没有可由 Kettu 直接执行的托管更新。",
                        )),
                );
            } else if let Some(fp) = plan.fingerprint.clone() {
                let ver_flow = format!(
                    "{} → {}",
                    plan.current_version.as_deref().unwrap_or("—"),
                    plan.target_version
                        .as_deref()
                        .or(plan.adapter_version.as_deref())
                        .unwrap_or("—")
                );
                let target_pkg = match (&plan.package_name, plan.is_sdk) {
                    (Some(pkg), true) => format!("{pkg} (SDK)"),
                    (Some(pkg), false) => pkg.clone(),
                    (None, _) => plan.harness_name.clone(),
                };
                let impact = if plan.downgrade {
                    t.tr(
                        "Switches Kettu’s managed copy to the recommended version; running sessions stay unaffected and login is untouched.",
                        "将 Kettu 托管副本切换至兼容版本；运行中的会话和登录状态不受影响。",
                    )
                } else {
                    t.tr(
                        "Installs side-by-side in Kettu’s managed folder; running sessions keep going, new sessions use the new version, and failure keeps the current version.",
                        "并排安装到 Kettu 托管目录；运行中的会话不受影响，新会话使用新版本，失败时保留当前版本且不改动登录。",
                    )
                };
                let facts = col()
                    .p(px(12.))
                    .gap(px(6.))
                    .rounded(px(8.))
                    .bg(t.c("bg-app"))
                    .child(render_confirm_fact_row(
                        t,
                        t.tr("Target", "目标"),
                        target_pkg,
                    ))
                    .child(render_confirm_fact_row(
                        t,
                        t.tr("Version", "版本变化"),
                        ver_flow,
                    ))
                    .child(render_confirm_fact_row(
                        t,
                        t.tr("Source", "来源"),
                        source_kind_label(&plan.source_kind, t).to_owned(),
                    ))
                    .child(
                        div()
                            .pt(px(2.))
                            .text_size(px(t.ui - 1.5))
                            .line_height(px(17.))
                            .text_color(t.c("shell-muted"))
                            .child(impact),
                    );
                panel = panel.child(facts);

                let skip_agent = plan.agent_id.clone();
                let skip_fp = fp.clone();
                let confirm_agent = plan.agent_id.clone();
                let mut footer = row().flex_wrap().justify_end().gap(px(8.));
                if !plan.skipped {
                    footer = footer.child(ghost_btn(
                        t,
                        "btn-update-confirm-skip",
                        t.tr("Skip this update", "跳过此更新"),
                        cx,
                        move |this, _, cx| {
                            if !busy {
                                this.skip_live_agent_update(&skip_agent, &skip_fp, cx);
                            }
                        },
                    ));
                }
                footer = footer
                    .child(secondary_btn(
                        t,
                        "btn-update-confirm-cancel",
                        t.tr("Cancel", "取消"),
                        None,
                        cx,
                        |this, _, cx| {
                            this.live_settings.agents_extra.task_confirm = None;
                            cx.notify();
                        },
                    ))
                    .child(primary_btn(
                        t,
                        "btn-update-confirm-go",
                        if task_busy {
                            t.tr("Task running…", "有任务进行中…")
                        } else if plan.downgrade {
                            t.tr("Confirm switch", "确认切换")
                        } else {
                            t.tr("Confirm update", "确认更新")
                        },
                        None,
                        cx,
                        move |this, _, cx| {
                            if !task_busy {
                                this.confirm_live_agent_update(&confirm_agent, &fp, cx);
                            }
                        },
                    ));
                panel = panel.child(footer);
            }
        }
    }

    panel
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct FavoriteModelOption {
    id: String,
    name: String,
    sub: Option<String>,
}

fn collect_favorite_model_options(
    agent: &AgentViewItem,
    snapshot: Option<&crate::providers_live::Snapshot>,
    official_disabled: bool,
) -> Vec<FavoriteModelOption> {
    let mut options = Vec::new();
    let mut seen = std::collections::HashSet::new();
    if !official_disabled {
        for model in &agent.models {
            if seen.insert(model.id.clone()) {
                options.push(FavoriteModelOption {
                    id: model.id.clone(),
                    name: model.name.clone(),
                    sub: (model.name != model.id).then(|| model.id.clone()),
                });
            }
        }
    }
    if let Some(snapshot) = snapshot
        && let Some(bound_agent) = snapshot.agents.iter().find(|a| a.agent_id == agent.id)
    {
        for binding in &bound_agent.bindings {
            if matches!(
                binding.route,
                crate::providers_live::ProviderRoute::Unavailable { .. }
            ) {
                continue;
            }
            let Some(provider) = snapshot
                .providers
                .iter()
                .find(|p| p.id == binding.provider_id && !p.disabled)
            else {
                continue;
            };
            let mut added_for_provider = false;
            for model in provider
                .models
                .iter()
                .filter(|m| m.enabled && !m.missing_upstream)
            {
                let choice_id = format!("kettu-provider:{}/{}", provider.id, model.id);
                if !seen.insert(choice_id.clone()) {
                    continue;
                }
                let display = model
                    .name
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&model.id)
                    .to_owned();
                let sub = if display != model.id {
                    format!("{} · {}", provider.name, model.id)
                } else {
                    provider.name.clone()
                };
                options.push(FavoriteModelOption {
                    id: choice_id,
                    name: display,
                    sub: Some(sub),
                });
                added_for_provider = true;
            }
            if !added_for_provider
                && let Some(main_model) = binding
                    .main_model
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                let choice_id = format!("kettu-provider:{}/{}", provider.id, main_model);
                if seen.insert(choice_id.clone()) {
                    options.push(FavoriteModelOption {
                        id: choice_id,
                        name: main_model.to_owned(),
                        sub: Some(provider.name.clone()),
                    });
                }
            }
        }
    }
    options
}

fn render_favorite_models_section(
    this: &Workbench,
    live: bool,
    agent: &AgentViewItem,
    options: &[FavoriteModelOption],
    max_pinned: usize,
    busy: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let offered_ids: Vec<&str> = options.iter().map(|m| m.id.as_str()).collect();
    let active_pins: Vec<String> = agent
        .pinned_models
        .iter()
        .filter(|id| offered_ids.contains(&id.as_str()))
        .take(max_pinned)
        .cloned()
        .collect();
    let pinned_items: Vec<&FavoriteModelOption> = active_pins
        .iter()
        .filter_map(|id| options.iter().find(|m| m.id == *id))
        .collect();
    let unpinned_items: Vec<&FavoriteModelOption> = options
        .iter()
        .filter(|m| !active_pins.iter().any(|id| id == &m.id))
        .collect();
    let full = active_pins.len() >= max_pinned;
    let unsupported = live && this.live_settings.agents_extra.pinned_unsupported;
    let pin_error = live
        .then(|| {
            this.live_settings
                .agents_extra
                .pinned_error
                .get(&agent.id)
                .cloned()
        })
        .flatten();

    let reset_id = agent.id.clone();
    let header_right = (!unsupported && !active_pins.is_empty()).then(|| {
        ghost_btn(
            t,
            "btn-reset-pinned-models",
            t.tr("Reset", "重置"),
            cx,
            move |this, _, cx| {
                if busy {
                    return;
                }
                if live {
                    this.set_live_agent_pinned_models(&reset_id, Vec::new(), cx);
                } else {
                    this.live_settings
                        .agents_extra
                        .preview_pinned
                        .remove(&reset_id);
                    cx.notify();
                }
            },
        )
        .into_any_element()
    });

    let desc = if options.is_empty() {
        t.setting("agents.models.customOnlyDescription").to_owned()
    } else if t.zh {
        format!(
            "最多固定 {max_pinned} 个模型，置顶显示在该智能体的模型菜单顶部；也可添加自定义或中转模型 ID。"
        )
    } else {
        format!(
            "Pin up to {max_pinned} models to lead this agent’s model menu, or add custom model IDs."
        )
    };

    let saved_custom: Vec<String> = this.settings.workflow.models(&agent.id).to_vec();
    let show_custom_ids = !agent.disabled;
    let controls = &this.live_settings.agents_extra.controls;
    let adding_custom = controls.custom_model_adding_for.as_deref() == Some(agent.id.as_str());
    let custom_input = adding_custom
        .then(|| controls.custom_model_input.clone())
        .flatten();
    let custom_error = adding_custom
        .then(|| controls.custom_model_error.clone())
        .flatten();

    let mut c = card(t, false);
    let mut row_index = 0usize;
    if unsupported && !options.is_empty() {
        c = c.child(
            div()
                .px(px(16.))
                .py(px(14.))
                .text_size(px(t.ui - 1.))
                .text_color(t.c("shell-muted"))
                .child(t.tr(
                    "This host does not support managing pinned models.",
                    "当前主机不支持管理固定模型。",
                )),
        );
        row_index += 1;
    } else {
        for (idx, model) in pinned_items.iter().enumerate() {
            let can_up = idx > 0;
            let can_down = idx + 1 < pinned_items.len();
            let id_up = agent.id.clone();
            let pins_up = active_pins.clone();
            let id_down = agent.id.clone();
            let pins_down = active_pins.clone();
            let id_toggle = agent.id.clone();
            let pins_toggle = active_pins.clone();
            let model_toggle = model.id.clone();
            let sub = model.sub.as_deref();

            let order_controls = row()
                .flex_shrink_0()
                .gap(px(4.))
                .child(
                    row()
                        .id(("pin-model-up", idx))
                        .role(gpui::Role::Button)
                        .aria_label(SharedString::from(t.tr("Move up", "上移")))
                        .focusable()
                        .tab_stop(can_up)
                        .focus_visible(|s| {
                            s.shadow(vec![
                                BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color"))
                                    .spread_radius(px(1.5))
                                    .inset(),
                            ])
                        })
                        .w(px(24.))
                        .h(px(24.))
                        .justify_center()
                        .rounded(px(6.))
                        .when(!can_up || busy, |el| el.opacity(0.35))
                        .when(can_up && !busy, |el| {
                            el.cursor_pointer()
                                .hover(|s| s.bg(t.c("shell-hover")))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(next) = move_pinned_model(&pins_up, idx, -1) {
                                        if live {
                                            this.reorder_live_agent_pinned_models(&id_up, next, cx);
                                        } else {
                                            this.live_settings
                                                .agents_extra
                                                .preview_pinned
                                                .insert(id_up.clone(), next);
                                            cx.notify();
                                        }
                                    }
                                }))
                        })
                        .child(icon("ArrowUp01Icon", 13., t.c("shell-muted"))),
                )
                .child(
                    row()
                        .id(("pin-model-down", idx))
                        .role(gpui::Role::Button)
                        .aria_label(SharedString::from(t.tr("Move down", "下移")))
                        .focusable()
                        .tab_stop(can_down)
                        .focus_visible(|s| {
                            s.shadow(vec![
                                BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color"))
                                    .spread_radius(px(1.5))
                                    .inset(),
                            ])
                        })
                        .w(px(24.))
                        .h(px(24.))
                        .justify_center()
                        .rounded(px(6.))
                        .when(!can_down || busy, |el| el.opacity(0.35))
                        .when(can_down && !busy, |el| {
                            el.cursor_pointer()
                                .hover(|s| s.bg(t.c("shell-hover")))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(next) = move_pinned_model(&pins_down, idx, 1) {
                                        if live {
                                            this.reorder_live_agent_pinned_models(
                                                &id_down, next, cx,
                                            );
                                        } else {
                                            this.live_settings
                                                .agents_extra
                                                .preview_pinned
                                                .insert(id_down.clone(), next);
                                            cx.notify();
                                        }
                                    }
                                }))
                        })
                        .child(icon("ArrowDown01Icon", 13., t.c("shell-muted"))),
                )
                .child(switch_btn(
                    t,
                    ("sw-pin-model", idx),
                    true,
                    busy,
                    cx,
                    move |this, _, cx| {
                        if live {
                            this.pin_live_agent_model(&id_toggle, &model_toggle, false, cx);
                        } else if let Ok(next) =
                            toggle_pinned_model(&pins_toggle, &model_toggle, max_pinned)
                        {
                            this.live_settings
                                .agents_extra
                                .preview_pinned
                                .insert(id_toggle.clone(), next);
                            cx.notify();
                        }
                    },
                ));

            c = c.child(
                row()
                    .min_h(px(50.))
                    .py(px(8.))
                    .pl(px(16.))
                    .pr(px(12.))
                    .gap(px(12.))
                    .justify_between()
                    .when(row_index > 0, |el| {
                        el.border_t(px(0.5)).border_color(t.c("border-subtle"))
                    })
                    .child(row_label(t, &model.name, sub))
                    .child(order_controls),
            );
            row_index += 1;
        }

        for (idx, model) in unpinned_items.iter().enumerate() {
            let id_toggle = agent.id.clone();
            let pins_toggle = active_pins.clone();
            let model_toggle = model.id.clone();
            let sub = model.sub.as_deref();
            c = c.child(
                row()
                    .min_h(px(48.))
                    .py(px(8.))
                    .pl(px(16.))
                    .pr(px(12.))
                    .gap(px(12.))
                    .justify_between()
                    .when(row_index > 0, |el| {
                        el.border_t(px(0.5)).border_color(t.c("border-subtle"))
                    })
                    .child(row_label(t, &model.name, sub))
                    .child(
                        row()
                            .flex_shrink_0()
                            .gap(px(8.))
                            .when(full, |el| {
                                el.child(
                                    div()
                                        .text_size(px(t.ui - 2.))
                                        .text_color(t.c("shell-faint"))
                                        .child(if t.zh {
                                            format!("已满 ({max_pinned})")
                                        } else {
                                            format!("Max {max_pinned}")
                                        }),
                                )
                            })
                            .child(switch_btn(
                                t,
                                ("sw-unpin-model", idx),
                                false,
                                busy || full,
                                cx,
                                move |this, _, cx| {
                                    if live {
                                        this.pin_live_agent_model(
                                            &id_toggle,
                                            &model_toggle,
                                            true,
                                            cx,
                                        );
                                    } else if let Ok(next) =
                                        toggle_pinned_model(&pins_toggle, &model_toggle, max_pinned)
                                    {
                                        this.live_settings
                                            .agents_extra
                                            .preview_pinned
                                            .insert(id_toggle.clone(), next);
                                        cx.notify();
                                    }
                                },
                            )),
                    ),
            );
            row_index += 1;
        }
    }

    for (c_idx, model_id) in saved_custom.iter().enumerate() {
        let cur_tier = this.settings.workflow.tier(&agent.id, model_id);
        let tier_opts: [(Option<super::workflows::Tier>, &str); 4] = [
            (None, t.setting("agents.workflow.customModels.tier.unset")),
            (
                Some(super::workflows::Tier::Fast),
                t.setting("agents.workflow.customModels.tier.fast"),
            ),
            (
                Some(super::workflows::Tier::Balanced),
                t.setting("agents.workflow.customModels.tier.balanced"),
            ),
            (
                Some(super::workflows::Tier::Strong),
                t.setting("agents.workflow.customModels.tier.strong"),
            ),
        ];
        let mut tier_pills = row().flex_wrap().gap(px(4.));
        for (t_idx, (tier_val, tier_label)) in tier_opts.into_iter().enumerate() {
            let active = cur_tier == tier_val;
            let aid = agent.id.clone();
            let mid = model_id.clone();
            tier_pills = tier_pills.child(
                div()
                    .id(("agent-custom-model-tier", c_idx * 4 + t_idx))
                    .role(gpui::Role::Button)
                    .aria_selected(active)
                    .px(px(7.))
                    .py(px(3.))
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
                        t.c("bg-app")
                    })
                    .text_size(px(t.ui - 1.5))
                    .text_color(if active {
                        t.c("control-on")
                    } else {
                        t.c("shell-muted")
                    })
                    .when(!active, |el| {
                        el.cursor_pointer()
                            .hover(|s| s.border_color(t.c("border-strong")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.settings.workflow.set_model_tier(&aid, &mid, tier_val);
                                if live {
                                    this.sync_live_settings(cx);
                                }
                                cx.notify();
                            }))
                    })
                    .child(SharedString::from(tier_label.to_owned())),
            );
        }
        let del_agent = agent.id.clone();
        let del_model = model_id.clone();
        c = c.child(
            row()
                .flex_wrap()
                .min_h(px(48.))
                .py(px(8.))
                .pl(px(16.))
                .pr(px(12.))
                .gap(px(10.))
                .justify_between()
                .when(row_index > 0, |el| {
                    el.border_t(px(0.5)).border_color(t.c("border-subtle"))
                })
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .gap(px(8.))
                        .child(status_pill(t, PillTone::Neutral, "ID"))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family(this.settings.code_family())
                                .text_size(px(t.ui - 0.5))
                                .text_color(t.c("shell-ink"))
                                .child(SharedString::from(model_id.clone())),
                        ),
                )
                .child(
                    row()
                        .flex_shrink_0()
                        .flex_wrap()
                        .gap(px(6.))
                        .child(tier_pills)
                        .child(
                            row()
                                .id(("agent-custom-model-remove", c_idx))
                                .role(gpui::Role::Button)
                                .aria_label(t.setting("agents.workflow.customModels.remove"))
                                .cursor_pointer()
                                .w(px(26.))
                                .h(px(26.))
                                .justify_center()
                                .rounded(px(6.))
                                .hover(|s| s.bg(t.c("shell-hover")))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.settings.workflow.remove_model(&del_agent, &del_model);
                                    if live {
                                        this.sync_live_settings(cx);
                                    }
                                    cx.notify();
                                }))
                                .child(icon("Delete02Icon", 14., t.c("danger"))),
                        ),
                ),
        );
        row_index += 1;
    }

    if show_custom_ids {
        let open_id = agent.id.clone();
        let mut custom_foot = col()
            .gap(px(8.))
            .py(px(12.))
            .pl(px(16.))
            .pr(px(12.))
            .when(row_index > 0, |el| {
                el.border_t(px(0.5)).border_color(t.c("border-subtle"))
            })
            .child(
                row()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(10.))
                    .child(row_label(
                        t,
                        t.setting("agents.models.customIds.name"),
                        Some(t.setting("agents.models.customIds.description")),
                    ))
                    .when(!adding_custom, |el| {
                        el.child(secondary_btn(
                            t,
                            "btn-agent-add-custom-model",
                            t.setting("agents.models.customIds.addButton"),
                            Some("Add01Icon"),
                            cx,
                            move |this, window, cx| {
                                this.open_agent_custom_model_form(&open_id, window, cx);
                            },
                        ))
                    }),
            );
        if let Some(inp) = custom_input {
            let can_add = !inp.read(cx).value().trim().is_empty();
            custom_foot = custom_foot.child(
                row()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        row()
                            .flex_1()
                            .min_w(px(180.))
                            .h(px(32.))
                            .px(px(10.))
                            .rounded(px(7.))
                            .bg(t.c("bg-app"))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .child(
                                Input::new(&inp)
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false)
                                    .px_0()
                                    .py_0()
                                    .w_full()
                                    .text_size(px(t.ui - 0.5)),
                            ),
                    )
                    .child(
                        primary_btn(
                            t,
                            "btn-agent-custom-model-submit",
                            t.setting("agents.workflow.customModels.add"),
                            None,
                            cx,
                            move |this, _, cx| {
                                if can_add {
                                    this.submit_agent_custom_model(cx);
                                }
                            },
                        )
                        .when(!can_add, |el| el.opacity(0.5).cursor_default()),
                    )
                    .child(ghost_btn(
                        t,
                        "btn-agent-custom-model-cancel",
                        t.tr("Cancel", "取消"),
                        cx,
                        |this, _, cx| this.close_agent_custom_model_form(cx),
                    )),
            );
        }
        if let Some(err) = custom_error {
            custom_foot = custom_foot.child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("danger"))
                    .child(SharedString::from(err)),
            );
        }
        c = c.child(custom_foot);
    }

    let body = c.into_any_element();

    col()
        .child(group_head(
            t,
            t.setting("agents.models.group"),
            (!active_pins.is_empty()).then_some(active_pins.len()),
            header_right,
            Some(&desc),
        ))
        .child(body)
        .when_some(pin_error, |el, err| {
            el.child(
                div()
                    .mt(px(6.))
                    .px(px(2.))
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("danger"))
                    .child(SharedString::from(err)),
            )
        })
}

fn auto_compact_description(
    cfg: &LiveAutoCompactSettings,
    harness_name: &str,
    per_model: bool,
    t: Theme,
) -> String {
    let base = match cfg.unit.as_str() {
        "window" => t
            .tr(
                "Context window size in tokens before auto-compacting.",
                "自动压缩前使用的上下文窗口大小（按 token 计）。",
            )
            .to_owned(),
        "percent" => {
            if t.zh {
                format!("上下文占比达到该阈值时，{harness_name} 自动压缩历史对话。")
            } else {
                format!(
                    "Share of the context window at which {harness_name} compacts automatically."
                )
            }
        }
        "reserve" => {
            if t.zh {
                format!("{harness_name} 为自动压缩预留的空闲 token 数量。")
            } else {
                format!("Tokens kept free of the context window before {harness_name} compacts.")
            }
        }
        _ => {
            if t.zh {
                format!("上下文达到该 token 数时，{harness_name} 自动压缩。")
            } else {
                format!("Token threshold at which {harness_name} compacts automatically.")
            }
        }
    };
    let range = format!(
        "{}–{}",
        format_compact_value(&cfg.unit, cfg.min),
        format_compact_value(&cfg.unit, cfg.max),
    );
    let range_note = if t.zh {
        format!("范围 {range}。")
    } else {
        format!("Range {range}.")
    };
    if per_model {
        let extra = t.tr(
            "You can override the threshold per model.",
            "支持按模型单独覆盖阈值。",
        );
        format!("{base} {range_note} {extra}")
    } else {
        format!("{base} {range_note}")
    }
}

fn compact_select_trigger(
    t: Theme,
    id: impl Into<gpui::ElementId>,
    label: &str,
    open: bool,
    disabled: bool,
    menu_key: String,
    cx: &mut Context<Workbench>,
) -> gpui::Stateful<Div> {
    row()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(SharedString::from(label.to_owned()))
        .focusable()
        .tab_stop(!disabled)
        .focus_visible(|s| {
            s.shadow(vec![
                BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color"))
                    .spread_radius(px(1.5))
                    .inset(),
            ])
        })
        .h(px(30.))
        .min_w(px(110.))
        .max_w(px(220.))
        .px(px(10.))
        .gap(px(8.))
        .rounded(px(7.))
        .bg(t.c("bg-app"))
        .border_1()
        .border_color(if open {
            t.c("border-strong")
        } else {
            t.c("border-default")
        })
        .justify_between()
        .when(disabled, |el| el.opacity(0.5))
        .when(!disabled, |el| {
            el.cursor_pointer()
                .hover(|s| s.bg(t.c("shell-hover")).border_color(t.c("border-strong")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings.open_menu = None;
                    let cur = &mut this.live_settings.agents_extra.open_compact_menu;
                    if cur.as_deref() == Some(menu_key.as_str()) {
                        *cur = None;
                    } else {
                        *cur = Some(menu_key.clone());
                    }
                    cx.notify();
                }))
        })
        .child(
            div()
                .truncate()
                .text_size(px(t.ui - 0.5))
                .text_color(t.c("shell-ink"))
                .child(SharedString::from(label.to_owned())),
        )
        .child(icon("ArrowDown01Icon", 13., t.c("shell-muted")))
}

#[allow(clippy::too_many_arguments)]
fn render_compact_value_menu(
    t: Theme,
    agent_id: &str,
    model: Option<String>,
    cfg: &LiveAutoCompactSettings,
    current: Option<u64>,
    auto_label: &str,
    menu_salt: usize,
    cx: &mut Context<Workbench>,
) -> Div {
    let mut list = col()
        .mx(px(12.))
        .mb(px(10.))
        .p(px(4.))
        .gap(px(2.))
        .rounded(px(9.))
        .bg(t.c("bg-app"))
        .border_1()
        .border_color(t.c("border-default"));

    let mut steps = cfg.steps.clone();
    if let Some(val) = current
        && !steps.contains(&val)
    {
        steps.push(val);
        steps.sort_unstable();
    }

    let auto_active = current.is_none();
    let auto_agent_id = agent_id.to_owned();
    let auto_model = model.clone();
    list = list.child(
        row()
            .id(("compact-opt-auto", menu_salt))
            .role(gpui::Role::Button)
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| {
                s.shadow(vec![
                    BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color"))
                        .spread_radius(px(1.5))
                        .inset(),
                ])
            })
            .cursor_pointer()
            .min_h(px(30.))
            .px(px(10.))
            .py(px(4.))
            .rounded(px(6.))
            .justify_between()
            .when(auto_active, |s| s.bg(t.c("shell-select")))
            .hover(|s| s.bg(t.c("bg-hover")))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.live_settings.agents_extra.open_compact_menu = None;
                this.save_live_agent_auto_compact(&auto_agent_id, auto_model.clone(), None, cx);
            }))
            .child(
                div()
                    .text_size(px(t.ui - 0.5))
                    .text_color(t.c("shell-ink"))
                    .child(SharedString::from(auto_label.to_owned())),
            )
            .child(if auto_active {
                icon("Tick02Icon", 14., t.c("control-on")).into_any_element()
            } else {
                div().w(px(14.)).h(px(14.)).into_any_element()
            }),
    );

    for (idx, step) in steps.into_iter().enumerate() {
        let active = current == Some(step);
        let pick_agent_id = agent_id.to_owned();
        let pick_model = model.clone();
        let step_label = format_compact_value(&cfg.unit, step);
        list = list.child(
            row()
                .id(("compact-opt-step", menu_salt * 100 + idx))
                .role(gpui::Role::Button)
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| {
                    s.shadow(vec![
                        BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color"))
                            .spread_radius(px(1.5))
                            .inset(),
                    ])
                })
                .cursor_pointer()
                .min_h(px(30.))
                .px(px(10.))
                .py(px(4.))
                .rounded(px(6.))
                .justify_between()
                .when(active, |s| s.bg(t.c("shell-select")))
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.live_settings.agents_extra.open_compact_menu = None;
                    this.save_live_agent_auto_compact(
                        &pick_agent_id,
                        pick_model.clone(),
                        Some(step),
                        cx,
                    );
                }))
                .child(
                    div()
                        .text_size(px(t.ui - 0.5))
                        .text_color(t.c("shell-ink"))
                        .child(SharedString::from(step_label)),
                )
                .child(if active {
                    icon("Tick02Icon", 14., t.c("control-on")).into_any_element()
                } else {
                    div().w(px(14.)).h(px(14.)).into_any_element()
                }),
        );
    }

    list
}

fn render_live_auto_compact_rows(
    this: &Workbench,
    agent: &AgentViewItem,
    flashed: super::controls::RowState<'_>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let load_state = this
        .live_settings
        .agents_extra
        .auto_compact
        .get(&agent.id)
        .cloned()
        .unwrap_or(LiveAutoCompactLoad::Loading);
    let saving = this
        .live_settings
        .agents_extra
        .auto_compact_saving
        .as_ref()
        .is_some_and(|(_, id)| id == &agent.id);
    let write_error = this
        .live_settings
        .agents_extra
        .auto_compact_error
        .get(&agent.id)
        .cloned();
    let open_key = this.live_settings.agents_extra.open_compact_menu.clone();
    let title = t.setting("agents.autoCompact.name");
    let auto_word = t.tr("Auto", "自动");

    let mut wrapper = col();
    match load_state {
        LiveAutoCompactLoad::Loading => {
            wrapper = wrapper.child(setting_row(
                t,
                "agent-detail-autocompact",
                flashed,
                false,
                title,
                Some(t.tr(
                    "Reading auto-compact settings from host…",
                    "正在从主机读取自动压缩配置…",
                )),
                status_pill(t, PillTone::Neutral, t.tr("Loading…", "读取中…")),
            ));
        }
        LiveAutoCompactLoad::Unsupported => {
            wrapper = wrapper.child(setting_row(
                t,
                "agent-detail-autocompact",
                flashed,
                false,
                title,
                Some(t.tr(
                    "This host or agent does not support configuring auto-compact.",
                    "当前主机或智能体不支持配置自动压缩。",
                )),
                status_pill(
                    t,
                    PillTone::Neutral,
                    t.setting("harnesses.versionWarning.pillUnsupported"),
                ),
            ));
        }
        LiveAutoCompactLoad::Failed(err) => {
            let retry_id = agent.id.clone();
            wrapper = wrapper.child(setting_row(
                t,
                "agent-detail-autocompact",
                flashed,
                false,
                title,
                Some(&err),
                secondary_btn(
                    t,
                    "btn-retry-autocompact",
                    t.tr("Retry", "重试"),
                    Some("RefreshIcon"),
                    cx,
                    move |this, _, cx| this.load_live_agent_auto_compact(&retry_id, cx),
                ),
            ));
        }
        LiveAutoCompactLoad::Ready(cfg) => {
            let per_model = cfg.models.is_some();
            let desc = auto_compact_description(&cfg, &agent.harness_name, per_model, t);
            let all_label = cfg
                .all_other
                .clone()
                .or_else(|| cfg.all.map(|v| format_compact_value(&cfg.unit, v)))
                .unwrap_or_else(|| auto_word.to_owned());

            let all_open = open_key.as_deref() == Some("all");
            let all_title = if per_model {
                t.tr("Auto-compact (all models)", "自动压缩（所有模型）")
            } else {
                title
            };
            wrapper = wrapper
                .child(setting_row(
                    t,
                    "agent-detail-autocompact",
                    flashed,
                    false,
                    all_title,
                    Some(&desc),
                    row()
                        .gap(px(8.))
                        .when(saving, |el| {
                            el.child(status_pill(
                                t,
                                PillTone::Neutral,
                                t.tr("Saving…", "保存中…"),
                            ))
                        })
                        .child(compact_select_trigger(
                            t,
                            "compact-all-trigger",
                            &all_label,
                            all_open,
                            saving,
                            "all".to_owned(),
                            cx,
                        )),
                ))
                .when(all_open, |el| {
                    el.child(render_compact_value_menu(
                        t, &agent.id, None, &cfg, cfg.all, auto_word, 1, cx,
                    ))
                });

            if let Some(models) = cfg.models.as_ref() {
                let same_as_all = if cfg.all.is_none() && cfg.all_other.is_none() {
                    auto_word
                } else {
                    t.tr("Same as all", "跟随全局")
                };

                for (idx, m_row) in models.iter().enumerate() {
                    let key = format!("model:{}", m_row.model);
                    let is_open = open_key.as_deref() == Some(key.as_str());
                    let row_name = m_row
                        .name
                        .as_deref()
                        .unwrap_or(m_row.model.as_str())
                        .to_owned();
                    let val_label = m_row
                        .other
                        .clone()
                        .or_else(|| m_row.value.map(|v| format_compact_value(&cfg.unit, v)))
                        .unwrap_or_else(|| same_as_all.to_owned());
                    let sub = (row_name != m_row.model).then_some(m_row.model.as_str());
                    let trigger = compact_select_trigger(
                        t,
                        ("compact-model-trigger", idx),
                        &val_label,
                        is_open,
                        saving,
                        key,
                        cx,
                    );
                    let model_row = if flashed.narrow {
                        col()
                            .py(px(10.))
                            .pl(px(22.))
                            .pr(px(12.))
                            .gap(px(8.))
                            .border_t(px(0.5))
                            .border_color(t.c("border-subtle"))
                            .child(row_label(t, &row_name, sub).w_full())
                            .child(row().child(trigger))
                    } else {
                        row()
                            .min_h(px(48.))
                            .py(px(8.))
                            .pl(px(28.))
                            .pr(px(12.))
                            .gap(px(12.))
                            .justify_between()
                            .border_t(px(0.5))
                            .border_color(t.c("border-subtle"))
                            .child(row_label(t, &row_name, sub))
                            .child(trigger)
                    };

                    wrapper = wrapper.child(model_row).when(is_open, |el| {
                        el.child(render_compact_value_menu(
                            t,
                            &agent.id,
                            Some(m_row.model.clone()),
                            &cfg,
                            m_row.value,
                            same_as_all,
                            idx + 2,
                            cx,
                        ))
                    });
                }
            }

            if let Some(err) = write_error {
                wrapper = wrapper.child(
                    div()
                        .px(px(16.))
                        .pb(px(10.))
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("danger"))
                        .child(SharedString::from(err)),
                );
            }
        }
    }
    wrapper
}

fn render_start_mode_menu(
    t: Theme,
    live: bool,
    agent_id: &str,
    follow_label: &str,
    current: Option<&str>,
    modes: &[LiveSettingsChoice],
    cx: &mut Context<Workbench>,
) -> Div {
    let mut list = col()
        .mx(px(12.))
        .mb(px(10.))
        .p(px(4.))
        .gap(px(2.))
        .rounded(px(9.))
        .bg(t.c("bg-app"))
        .border_1()
        .border_color(t.c("border-default"));

    let follow_active = current.is_none();
    let follow_agent_id = agent_id.to_owned();
    list = list.child(
        row()
            .id("menu-start-mode-follow")
            .role(gpui::Role::Button)
            .cursor_pointer()
            .min_h(px(30.))
            .px(px(10.))
            .py(px(4.))
            .rounded(px(6.))
            .justify_between()
            .when(follow_active, |s| s.bg(t.c("shell-select")))
            .hover(|s| s.bg(t.c("bg-hover")))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.settings.open_menu = None;
                if live {
                    this.run_live_agent_action(
                        "startMode",
                        json!({
                            "action": "agentStartMode",
                            "agentId": follow_agent_id,
                            "mode": null
                        }),
                        cx,
                    );
                } else {
                    if let Some(p) = this
                        .settings
                        .preview_agents
                        .iter_mut()
                        .find(|a| a.id == follow_agent_id)
                    {
                        p.start_mode = None;
                    }
                    cx.notify();
                }
            }))
            .child(
                div()
                    .text_size(px(t.ui - 0.5))
                    .text_color(t.c("shell-ink"))
                    .child(SharedString::from(follow_label.to_owned())),
            )
            .child(if follow_active {
                icon("Tick02Icon", 14., t.c("control-on")).into_any_element()
            } else {
                div().w(px(14.)).h(px(14.)).into_any_element()
            }),
    );

    for (idx, choice) in modes.iter().enumerate() {
        let active = current == Some(choice.id.as_str());
        let pick_agent_id = agent_id.to_owned();
        let pick_mode = choice.id.clone();
        list = list.child(
            row()
                .id(("menu-start-mode-opt", idx))
                .role(gpui::Role::Button)
                .cursor_pointer()
                .min_h(px(30.))
                .px(px(10.))
                .py(px(4.))
                .rounded(px(6.))
                .justify_between()
                .when(active, |s| s.bg(t.c("shell-select")))
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings.open_menu = None;
                    if live {
                        this.run_live_agent_action(
                            "startMode",
                            json!({
                                "action": "agentStartMode",
                                "agentId": pick_agent_id,
                                "mode": pick_mode
                            }),
                            cx,
                        );
                    } else {
                        if let Some(p) = this
                            .settings
                            .preview_agents
                            .iter_mut()
                            .find(|a| a.id == pick_agent_id)
                        {
                            p.start_mode = Some(pick_mode.clone());
                        }
                        cx.notify();
                    }
                }))
                .child(
                    div()
                        .text_size(px(t.ui - 0.5))
                        .text_color(if choice.full_access {
                            t.c("danger")
                        } else {
                            t.c("shell-ink")
                        })
                        .child(SharedString::from(choice.name.clone())),
                )
                .child(if active {
                    icon("Tick02Icon", 14., t.c("control-on")).into_any_element()
                } else {
                    div().w(px(14.)).h(px(14.)).into_any_element()
                }),
        );
    }

    list
}

fn reveal_place_label(t: Theme) -> String {
    let name = if cfg!(target_os = "macos") {
        t.tr("Finder", "访达")
    } else if cfg!(windows) {
        t.tr("Explorer", "资源管理器")
    } else {
        t.tr("Files", "文件管理器")
    };
    t.setting("advanced.dataFolder.show")
        .replace("{{name}}", name)
}

fn render_config_place_row(
    this: &Workbench,
    live: bool,
    agent_id: &str,
    place: &LiveAgentConfigPlace,
    idx: usize,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let name = match place.id.as_str() {
        "folder" => t.setting("agents.config.folder"),
        "settings" => t.setting("agents.config.settings"),
        "instructions" => t.setting("agents.config.instructions"),
        other => other,
    };
    let desc = if !place.exists {
        Some(t.setting("agents.notCreatedLine").to_owned())
    } else {
        place.env_var.as_ref().map(|env| {
            if t.zh {
                format!("由 {env} 指定")
            } else {
                format!("Set by {env}")
            }
        })
    };
    let revealing = this
        .live_settings
        .agents_extra
        .controls
        .reveal_place_token
        .is_some();
    let can_reveal = live && place.exists && !this.is_remote_workspace();
    let aid = agent_id.to_owned();
    let pid = place.id.clone();
    row()
        .min_h(px(52.))
        .py(px(10.))
        .pl(px(16.))
        .pr(px(14.))
        .gap(px(12.))
        .justify_between()
        .border_t(px(0.5))
        .border_color(t.c("border-subtle"))
        .child(row_label(t, name, desc.as_deref()))
        .child(
            row()
                .flex_shrink_0()
                .gap(px(8.))
                .when(place.exists, |el| {
                    el.child(
                        div()
                            .max_w(px(220.))
                            .truncate()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-muted"))
                            .child(SharedString::from(place.label.clone())),
                    )
                })
                .when(can_reveal, |el| {
                    let label = reveal_place_label(t);
                    el.child(
                        ghost_btn(
                            t,
                            ("btn-agent-reveal-place", idx),
                            &label,
                            cx,
                            move |this, _, cx| {
                                if !revealing {
                                    this.reveal_live_agent_place(&aid, &pid, cx);
                                }
                            },
                        )
                        .when(revealing, |b| b.opacity(0.5)),
                    )
                }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{normalize_title_constraints, parse_started_limit};

    #[test]
    fn title_constraints_normalize_whitespace_and_control_chars() {
        assert_eq!(
            normalize_title_constraints("  Always\tuse\n\rzh-CN\x07  "),
            "Always use zh-CN"
        );
        assert_eq!(normalize_title_constraints("   "), "");
    }

    #[test]
    fn started_limit_parser_enforces_range_and_allows_empty() {
        assert_eq!(parse_started_limit(""), Ok(None));
        assert_eq!(parse_started_limit("  "), Ok(None));
        assert_eq!(parse_started_limit("1"), Ok(Some(1)));
        assert_eq!(parse_started_limit("100"), Ok(Some(100)));
        assert!(parse_started_limit("0").is_err());
        assert!(parse_started_limit("101").is_err());
        assert!(parse_started_limit("12a").is_err());
    }

    #[test]
    fn plan_tier_joins_without_duplicate_suffix() {
        assert_eq!(
            join_plan_tier("ChatGPT Pro", Some("100")),
            "ChatGPT Pro 100"
        );
        assert_eq!(
            join_plan_tier("ChatGPT Pro 100", Some("100")),
            "ChatGPT Pro 100"
        );
        assert_eq!(join_plan_tier("Google AI Ultra", None), "Google AI Ultra");
    }

    #[test]
    fn favorite_models_merge_bound_providers_and_respect_official_disabled() {
        let profile = crate::settings::Settings::default()
            .preview_agents
            .into_iter()
            .find(|a| a.id == "claude-code")
            .unwrap();
        let agent = preview_item(&profile, &[]);
        let snapshot: crate::providers_live::Snapshot = serde_json::from_value(json!({
            "revision": 1,
            "providers": [
                {
                    "id": "relay-1",
                    "name": "Relay",
                    "kind": "custom",
                    "disabled": false,
                    "isLocal": false,
                    "authKind": "bearer",
                    "keyConfigured": true,
                    "status": "connected",
                    "enabledModelCount": 1,
                    "totalModelCount": 2,
                    "models": [
                        { "id": "glm-5", "name": "GLM 5", "enabled": true, "source": "custom" },
                        { "id": "off-model", "name": "Off", "enabled": false, "source": "custom" }
                    ]
                },
                {
                    "id": "fallback-only",
                    "name": "MainOnly",
                    "kind": "custom",
                    "disabled": false,
                    "isLocal": false,
                    "authKind": "bearer",
                    "keyConfigured": true,
                    "status": "connected",
                    "enabledModelCount": 0,
                    "totalModelCount": 0,
                    "models": []
                }
            ],
            "agents": [
                {
                    "agentId": "claude-code",
                    "name": "Claude Code",
                    "harnessId": "claude-code",
                    "officialDisabled": false,
                    "supportedProtocols": ["anthropic"],
                    "compatibleProviders": [],
                    "bindings": [
                        {
                            "providerId": "relay-1",
                            "mainModel": null,
                            "convert": false,
                            "terminalEnabled": false,
                            "route": { "kind": "direct", "protocol": "anthropic" }
                        },
                        {
                            "providerId": "fallback-only",
                            "mainModel": "custom-main",
                            "convert": true,
                            "terminalEnabled": false,
                            "route": {
                                "kind": "convert",
                                "agentProtocol": "anthropic",
                                "upstreamProtocol": "chat"
                            }
                        }
                    ]
                }
            ],
            "discovered": [],
            "discoveredChecked": true
        }))
        .unwrap();

        let with_official = collect_favorite_model_options(&agent, Some(&snapshot), false);
        assert!(with_official.iter().any(|m| m.id == "claude-sonnet-4-6"));
        assert!(
            with_official
                .iter()
                .any(|m| m.id == "kettu-provider:relay-1/glm-5" && m.name == "GLM 5")
        );
        assert!(
            !with_official
                .iter()
                .any(|m| m.id == "kettu-provider:relay-1/off-model")
        );
        assert!(
            with_official
                .iter()
                .any(|m| m.id == "kettu-provider:fallback-only/custom-main")
        );

        let provider_only = collect_favorite_model_options(&agent, Some(&snapshot), true);
        assert!(!provider_only.iter().any(|m| m.id == "claude-sonnet-4-6"));
        assert_eq!(provider_only.len(), 2);
        assert_eq!(provider_only[0].id, "kettu-provider:relay-1/glm-5");
        assert_eq!(
            provider_only[1].id,
            "kettu-provider:fallback-only/custom-main"
        );
    }

    #[test]
    fn workflow_policy_custom_models_and_tiers_round_trip() {
        let mut policy = super::super::workflows::Policy::default();
        policy.add_model("claude-code", "relay/custom-1").unwrap();
        assert_eq!(policy.models("claude-code"), &["relay/custom-1"]);
        assert_eq!(policy.tier("claude-code", "relay/custom-1"), None);
        policy.set_model_tier(
            "claude-code",
            "relay/custom-1",
            Some(super::super::workflows::Tier::Strong),
        );
        assert_eq!(
            policy.tier("claude-code", "relay/custom-1"),
            Some(super::super::workflows::Tier::Strong)
        );
        policy.remove_model("claude-code", "relay/custom-1");
        assert!(policy.models("claude-code").is_empty());
        assert_eq!(policy.tier("claude-code", "relay/custom-1"), None);
    }
}
