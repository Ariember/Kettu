//! Settings > Agents: faithful GPUI port of the upstream Agents settings page,
//! agent detail subpage, and add-agent flow for both `--live` and isolated preview.
use gpui::{
    AnyElement, BoxShadow, Context, Div, Entity, FontWeight, Hsla, MouseButton, SharedString,
    Window, div, prelude::*, px,
};
use gpui_component::input::{Input, InputState};
use serde_json::json;

use crate::{
    Workbench,
    host::live::mark,
    settings_live::{
        DEFAULT_MAX_PINNED_MODELS, LiveAddableHarness, LiveAgentConfigPlace, LiveAgentTaskConfirm,
        LiveAutoCompactLoad, LiveAutoCompactSettings, LiveEnvironmentInfo, LiveIdleReleaseState,
        LiveSettingsAgent, LiveSettingsChoice, LiveSettingsLimit, format_compact_value,
        format_size_bytes, move_pinned_model, toggle_pinned_model,
    },
    sidebar::agent_mark_color,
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
    isolation_mode: Option<String>,
    takes_start_mode: bool,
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
            isolation_mode: a.isolation_mode.clone(),
            takes_start_mode: a.takes_start_mode,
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

fn preview_models_for(harness_id: &str) -> Vec<LiveSettingsChoice> {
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
        name: p.name.clone(),
        harness_id: p.harness_id.to_owned(),
        harness_name: p.harness_name.to_owned(),
        is_default: p.is_default,
        disabled: p.disabled,
        color: p.color.map(str::to_owned),
        state: "ready".into(),
        detail: None,
        version: Some(p.version.to_owned()),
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
        api_key_set: (p.harness_id == "claude-code").then_some(false),
        can_logout: false,
        signed_in: p.account_email.is_some(),
        isolation_mode: (p.harness_id == "antigravity").then(|| {
            if p.is_default {
                "keychain".into()
            } else {
                "file".into()
            }
        }),
        takes_start_mode: true,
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

fn preview_addable() -> Vec<LiveAddableHarness> {
    vec![
        LiveAddableHarness {
            harness_id: "claude-code".into(),
            harness_name: "Claude Code".into(),
            version: Some("2.1.12".into()),
            can_use_default: false,
            multi_agent: true,
        },
        LiveAddableHarness {
            harness_id: "codex".into(),
            harness_name: "Codex".into(),
            version: Some("0.42.0".into()),
            can_use_default: false,
            multi_agent: true,
        },
        LiveAddableHarness {
            harness_id: "antigravity".into(),
            harness_name: "Google Antigravity".into(),
            version: Some("1.6.2".into()),
            can_use_default: false,
            multi_agent: true,
        },
    ]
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

fn agent_tile(agent_id: &str, size: f32, dot_color: Option<&str>, dimmed: bool, t: Theme) -> Div {
    let mark_name = mark(agent_id);
    let icon_size = (size * 0.68).round();
    row()
        .relative()
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        .justify_center()
        .when(dimmed, |el| el.opacity(0.45))
        .child(icon(mark_name, icon_size, agent_mark_color(mark_name, t)))
        .when_some(dot_color, |el, color| {
            let dot = (size * 0.28).clamp(8., 11.);
            el.child(
                div()
                    .absolute()
                    .right(px(0.))
                    .bottom(px(0.))
                    .w(px(dot))
                    .h(px(dot))
                    .rounded(px(999.))
                    .bg(agent_badge_color(color, t))
                    .border(px(1.5))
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
        return Some(
            t.tr(
                "Memory is critical: idle sessions are released now.",
                "现在内存紧张：空闲的会话立刻释放。",
            )
            .to_owned(),
        );
    }
    if rule.limit == Some(0) {
        return Some(
            t.tr(
                "This computer has little memory: idle sessions are released now.",
                "这台电脑内存少：空闲的会话立刻释放。",
            )
            .to_owned(),
        );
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
        "claude-code" => t.tr("Follow Claude Code", "跟随 Claude Code"),
        "codex" => t.tr("Follow Codex (Auto review)", "跟随 Codex（自动审查）"),
        "deepseek" => t.tr("Follow DeepSeek Harness", "跟随 DeepSeek Harness"),
        "antigravity" => t.tr("Follow Antigravity (Default)", "跟随 Antigravity（默认）"),
        "grok" => t.tr("Follow Grok (Ask before edit)", "跟随 Grok（编辑前询问）"),
        "pi" => t.tr("Follow Pi (Auto)", "跟随 Pi（自动）"),
        "omp" => t.tr("Follow OMP (Auto)", "跟随 OMP（自动）"),
        _ => t.tr("Follow agent", "跟随智能体"),
    }
}

fn limits_reason_text(reason: &str, t: Theme) -> &'static str {
    match reason {
        "vendor-disallows" => t.tr(
            "Google does not allow other apps to read this usage.",
            "Google 不允许其他应用读取此用量。",
        ),
        "harness-does-not-offer" => t.tr(
            "This agent doesn’t offer a way to read plan usage.",
            "此智能体未提供套餐用量读取方式。",
        ),
        "administrator-managed" => t.tr(
            "Plan usage is managed by your administrator.",
            "套餐用量由管理员管理。",
        ),
        "model-provider-managed" => t.tr(
            "Plan usage is managed by your Model API.",
            "套餐用量由你的模型 API 管理。",
        ),
        "console-managed" => t.tr(
            "With this sign-in, usage is viewed in Google AI Studio or Google Cloud.",
            "用这种方式登录时，用量在 Google AI Studio 或 Google Cloud 里查看。",
        ),
        _ => t.tr(
            "Kettu can’t read plan usage for this agent yet.",
            "Kettu 暂时还不能读取这个智能体的套餐用量。",
        ),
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
    let addable = preview_addable();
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

    let t = this.theme;
    let flashed = this.settings.row_state();
    let open_menu = this.settings.open_menu;
    let show_left = this.settings.usage_show_left;
    let has_addable = !addable.is_empty();

    let add_btn = primary_btn(
        t,
        "btn-add-agent",
        t.tr("Add agent", "添加智能体"),
        Some("Add01Icon"),
        cx,
        move |this, window, cx| {
            if !has_addable {
                this.settings.open_section(SectionId::Harnesses);
                cx.notify();
                return;
            }
            this.settings.add_agent_open = !this.settings.add_agent_open;
            this.settings.add_agent_error = None;
            this.settings.add_agent_harness_idx = 0;
            this.settings.add_agent_use_default = false;
            if this.settings.add_agent_open
                && let Some(inp) = this.settings.agent_name_input.clone()
            {
                inp.update(cx, |s, cx| s.set_value("", window, cx));
            }
            cx.notify();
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
        empty_state_card(
            t,
            "AiBrain01Icon",
            t.tr("No agents yet", "还没有智能体"),
            if has_addable {
                t.tr(
                    "An installed harness is ready. Choose one and use the configuration you already use, or create a separate one.",
                    "已经有可用的 Harness。选择一个，沿用现有的配置，或创建独立的配置。",
                )
            } else {
                t.tr(
                    "Add your first agent to get started. If its harness is not installed, Kettu helps you install it first.",
                    "添加第一个智能体开始使用。如果它的 Harness 还没安装，Kettu 会先帮你安装。",
                )
            },
            Some(add_btn.into_any_element()),
        )
        .into_any_element()
    } else {
        let mut list_card = card(t, false);
        for (idx, agent) in agents.iter().enumerate() {
            let has_others = agents
                .iter()
                .any(|other| other.harness_id == agent.harness_id && other.id != agent.id);
            let (subtitle, is_error) = account_subtitle(agent, t);
            let secondary_note = if !agent.disabled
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

            let list_action_el: Option<AnyElement> = if live {
                render_list_row_task_action(this, t, idx, agent, cx)
            } else {
                None
            };

            let right_el: Option<AnyElement> = if list_action_el.is_some() {
                list_action_el
            } else if agent.disabled {
                None
            } else if agent.state == "sign_in" {
                Some(status_pill(t, PillTone::Warning, t.tr("Sign in", "登录")).into_any_element())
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
                .min_h(px(64.))
                .py(px(12.))
                .pl(px(16.))
                .pr(px(12.))
                .gap(px(12.))
                .justify_between()
                .when(idx > 0, |el| {
                    el.border_t(px(0.5)).border_color(t.c("border-subtle"))
                })
                .hover(|s| s.bg(t.c("shell-hover")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings.subpage = Some(SubPage::AgentDetail(open_id.clone()));
                    this.settings.open_menu = None;
                    this.live_settings.agents_extra.open_compact_menu = None;
                    this.settings.rename_agent_open = false;
                    this.settings.confirm_remove_agent = false;
                    this.settings.scroll_epoch += 1;
                    if live {
                        this.load_live_agent_details(&open_id, cx);
                        if open_takes_compact {
                            this.load_live_agent_auto_compact(&open_id, cx);
                        }
                    }
                    cx.notify();
                }))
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
                                                t.tr("Default", "默认"),
                                            ))
                                        })
                                        .when(agent.disabled, |el| {
                                            el.child(status_pill(
                                                t,
                                                PillTone::Neutral,
                                                t.tr("Turned off", "已停用"),
                                            ))
                                        })
                                        .when(
                                            agent.update_available
                                                && !agent.update_skipped
                                                && !agent.disabled
                                                && !agent.can_update,
                                            |el| {
                                                el.child(status_pill(
                                                    t,
                                                    PillTone::Accent,
                                                    t.tr("Update", "有更新"),
                                                ))
                                            },
                                        )
                                        .when(
                                            agent.can_update
                                                && agent.update_skipped
                                                && !agent.disabled,
                                            |el| {
                                                el.child(status_pill(
                                                    t,
                                                    PillTone::Neutral,
                                                    t.tr("Skipped", "已跳过"),
                                                ))
                                            },
                                        ),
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
        list_card.into_any_element()
    };

    let add_panel = if this.settings.add_agent_open && !addable.is_empty() {
        Some(render_add_agent_card(this, live, addable, window, cx))
    } else {
        None
    };

    let footer = col()
        .mt(px(10.))
        .px(px(2.))
        .gap(px(2.))
        .child(
            row()
                .flex_wrap()
                .gap(px(0.))
                .text_size(px(t.ui - 1.))
                .line_height(px(18.))
                .text_color(t.c("shell-muted"))
                .child(t.tr("To use another program, install it in ", "要用别的程序，先到 "))
                .child(
                    div()
                        .id("agents-footer-harnesses")
                        .role(gpui::Role::Button)
                        .cursor_pointer()
                        .text_color(t.c("shell-ink"))
                        .hover(|s| s.text_color(t.c("shell-strong")))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.settings.open_section(SectionId::Harnesses);
                            cx.notify();
                        }))
                        .child(t.tr("Harnesses", "Harness")),
                )
                .child(t.tr(".", " 里安装。")),
        )
        .child(
            div()
                .text_size(px(t.ui - 1.))
                .line_height(px(18.))
                .text_color(t.c("shell-muted"))
                .child(t.tr(
                    "Kettu adds an agent for each harness it finds when a computer first starts, and for each one you install in Kettu. Any other, such as a program you install later in a terminal, you add here yourself. An agent you remove is not added back on its own.",
                    "首次启动时找到的 Harness，以及你在 Kettu 里安装的 Harness，Kettu 会各添加一个智能体。别的，比如之后在终端里装的程序，请在这里自己添加。移除的智能体不会自己加回来。",
                )),
        );

    let default_agent_cur = this.settings.default_agent_id.clone();
    let default_agent_found = default_agent_cur
        .as_deref()
        .and_then(|id| agents.iter().find(|a| a.id == id));
    let default_agent_label = default_agent_found
        .map(|a| a.name.clone())
        .or_else(|| default_agent_cur.clone())
        .unwrap_or_else(|| t.tr("Ask each time", "每次询问").to_owned());
    let default_agent_lead = default_agent_found.map(|a| {
        let m = mark(&a.id);
        icon(m, 15., agent_mark_color(m, t)).into_any_element()
    });

    let light_label = match &this.settings.light_model {
        LightModelPref::Small => t.tr("Pick a small model", "自动选小模型").to_owned(),
        LightModelPref::Session => t.tr("Same as the session", "跟随会话").to_owned(),
        LightModelPref::Pinned { agent_id, model } => {
            let a_name = agents
                .iter()
                .find(|a| a.id == *agent_id)
                .map(|a| a.name.as_str())
                .unwrap_or(agent_id.as_str());
            let m_name = agents
                .iter()
                .find(|a| a.id == *agent_id)
                .and_then(|a| a.models.iter().find(|m| m.id == *model))
                .map(|m| m.name.as_str())
                .unwrap_or(model.as_str());
            format!("{a_name} · {m_name}")
        }
    };
    let light_lead = match &this.settings.light_model {
        LightModelPref::Pinned { agent_id, .. } => {
            let m = mark(agent_id);
            Some(icon(m, 15., agent_mark_color(m, t)).into_any_element())
        }
        _ => None,
    };

    let thinking_label = match &this.settings.thinking_translation_model {
        ThinkingModelPref::Follow => t
            .tr("Follow lightweight model", "跟随轻量任务模型")
            .to_owned(),
        ThinkingModelPref::Pinned { agent_id, model } => {
            let a_name = agents
                .iter()
                .find(|a| a.id == *agent_id)
                .map(|a| a.name.as_str())
                .unwrap_or(agent_id.as_str());
            let m_name = agents
                .iter()
                .find(|a| a.id == *agent_id)
                .and_then(|a| a.models.iter().find(|m| m.id == *model))
                .map(|m| m.name.as_str())
                .unwrap_or(model.as_str());
            format!("{a_name} · {m_name}")
        }
    };
    let thinking_lead = match &this.settings.thinking_translation_model {
        ThinkingModelPref::Pinned { agent_id, .. } => {
            let m = mark(agent_id);
            Some(icon(m, 15., agent_mark_color(m, t)).into_any_element())
        }
        _ => None,
    };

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
            t.tr("Default agent", "默认智能体"),
            Some(t.tr(
                "Which agent New session starts with.",
                "新建会话时默认使用的智能体。",
            )),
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
            el.child(render_default_agent_menu(
                t,
                default_agent_cur.as_deref(),
                agents,
                cx,
            ))
        })
        .child(setting_row(
            t,
            "agents-auto-title",
            flashed,
            false,
            t.tr("Write titles for new sessions", "为新会话生成标题"),
            Some(t.tr(
                "A small model names each session once, on its plan.",
                "由小模型为每个会话命名一次，会用掉少量智能体的套餐额度。",
            )),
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
            t.tr("Suggest the next message", "建议下一条消息"),
            Some(t.tr(
                "After a turn, the empty message box shows what you might say next; Tab fills it in. The agent guesses from the conversation, mostly from its prompt cache. Agents that need an extra request skip suggestions at 80k tokens or near a plan limit.",
                "一轮结束后，空着的输入框显示你接下来可能要说的话，按 Tab 填入。由 Agent 自己看着对话来猜，大多借用它的提示词缓存；需要额外请求的智能体在上下文达到 80k tokens 或接近套餐限额时会跳过。",
            )),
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
            t.tr("Model for lightweight tasks", "轻量任务的模型"),
            Some(t.tr(
                "Writes titles, branch names, commit messages, report drafts and thinking translations, on that agent’s plan.",
                "用来写标题、分支名、提交信息、问题报告草稿和思考翻译，用掉这个智能体的套餐额度。",
            )),
            select_trigger_lead(
                t,
                "menu-light-model",
                open_menu,
                light_lead,
                &light_label,
                cx,
            ),
        ))
        .when(open_menu == Some("menu-light-model"), |el| {
            el.child(render_light_model_menu(
                t,
                &this.settings.light_model,
                agents,
                cx,
            ))
        })
        .child(setting_row(
            t,
            "agents-localize-titles",
            flashed,
            false,
            t.tr(
                "Auto-localize upstream English titles",
                "自动本地化上游英文标题",
            ),
            Some(t.tr(
                "In non-English interfaces, uses the lightweight model on demand to localize English session titles pushed by agents such as Antigravity, Claude Code, or OpenCode without overriding manual renames.",
                "中文界面下，对 Antigravity / Claude Code / OpenCode 等推送的英文会话标题按需调用轻量模型本地化，不覆盖用户手动重命名。",
            )),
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
                t.tr(
                    "Session title naming constraints (optional)",
                    "会话标题命名约束（可选）",
                ),
                Some(t.tr(
                    "Leave empty to keep the default prompt. When set, appended to the lightweight model’s title prompt for new sessions, upstream title localization, and manual AI title regeneration.",
                    "留空时保持默认提示词不变；填写后附加到轻量模型的标题提示词中，统一作用于新会话自动命名、上游标题本地化及手动 AI 重新生成标题。",
                )),
            ),
            None,
            title_input_box,
        ))
        .child(setting_row(
            t,
            "agents-thinking-model",
            flashed,
            false,
            t.tr("Thinking translation model", "思考翻译模型"),
            Some(t.tr(
                "Model used to translate thinking summaries. Follows the lightweight task model by default.",
                "用于翻译思考摘要的模型。默认跟随轻量任务模型。",
            )),
            select_trigger_lead(
                t,
                "menu-thinking-model",
                open_menu,
                thinking_lead,
                &thinking_label,
                cx,
            ),
        ))
        .when(open_menu == Some("menu-thinking-model"), |el| {
            el.child(render_thinking_model_menu(
                t,
                &this.settings.thinking_translation_model,
                agents,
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
            t.tr(
                "Continue after a plan limit resets",
                "套餐限额重置后自动继续",
            ),
            Some(t.tr(
                "A session stopped by a used-up plan window carries on by itself when the window resets.",
                "被套餐限额停下的会话，在窗口重置后自己接着做。",
            )),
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
            t.tr(
                "Auto-switch to a same-model backup account on limit",
                "遇限额自动切换同模型备用账号",
            ),
            Some(t.tr(
                "Off by default. When a plan limit is reached, automatically hands off only to a ready account on the same harness with the same model ID and posts a notice in the thread.",
                "默认关闭。触发套餐限额时，仅限同 Harness 且支持相同模型 ID 的就绪备用账号自动接力，并在对话中写入系统提示。",
            )),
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

    let list_header = if agents.is_empty() && !loading && !failed {
        first_group_head(
            t,
            t.tr("On this computer", "这台电脑上的"),
            None,
            None,
            None,
        )
    } else {
        first_group_head(
            t,
            t.tr("On this computer", "这台电脑上的"),
            (!loading && !failed).then_some(agents.len()),
            Some(
                primary_btn(
                    t,
                    "btn-add-agent-head",
                    t.tr("Add agent", "添加智能体"),
                    Some("Add01Icon"),
                    cx,
                    move |this, window, cx| {
                        if !has_addable {
                            this.settings.open_section(SectionId::Harnesses);
                            cx.notify();
                            return;
                        }
                        this.settings.add_agent_open = !this.settings.add_agent_open;
                        this.settings.add_agent_error = None;
                        this.settings.add_agent_harness_idx = 0;
                        this.settings.add_agent_use_default = false;
                        if this.settings.add_agent_open
                            && let Some(inp) = this.settings.agent_name_input.clone()
                        {
                            inp.update(cx, |s, cx| s.set_value("", window, cx));
                        }
                        cx.notify();
                    },
                )
                .into_any_element(),
            ),
            None,
        )
    };

    let host_cli_bar = if live && !loading {
        let env = this
            .live_settings
            .agents_overview
            .as_ref()
            .and_then(|o| o.environment.as_ref());
        Some(render_host_cli_toolbar(this, env, agents, cx))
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
            t.tr("Agents", "智能体"),
            t.tr(
                "An agent runs a harness with a configuration. Kettu adds one for each harness it finds on first start and each one you install in Kettu; add any others you need.",
                "智能体用一个 Harness 和一份账号配置运行。首次启动时找到的 Harness，以及你在 Kettu 里安装的 Harness，Kettu 会各添加一个智能体；其他的，你需要哪个就添加哪个。",
            ),
        ))
        .child(list_header)
        .when_some(add_panel, |el, panel| el.child(panel))
        .when_some(host_cli_bar, |el, bar| el.child(bar))
        .when_some(task_confirm_panel, |el, panel| el.child(panel))
        .child(list_section)
        .child(footer)
        .child(group_head(
            t,
            t.tr("Sessions and runs", "会话与运行"),
            None,
            None,
            None,
        ))
        .child(sessions_card)
        .child(group_head(
            t,
            t.tr("Idle sessions", "空闲会话"),
            None,
            None,
            None,
        ))
        .child(idle_card)
        .child(group_head(
            t,
            t.tr("Sessions agents start", "智能体开的会话"),
            None,
            None,
            None,
        ))
        .child(started_card)
        .child(
            div()
                .mt(px(8.))
                .px(px(2.))
                .text_size(px(t.ui - 1.))
                .line_height(px(18.))
                .text_color(t.c("shell-muted"))
                .child(t.tr(
                    "Optional guardrails; leave empty for unlimited. Higher or unlimited settings let agents use more of your plan.",
                    "默认不限制，按需填写防跑飞上限；留空表示无限制，放宽上限会多用你的套餐。",
                )),
        )
        .child(group_head(t, t.tr("Limits", "限额"), None, None, None))
        .child(limits_card)
}

fn render_default_agent_menu(
    t: Theme,
    current: Option<&str>,
    agents: &[AgentViewItem],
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

    let ask_active = current.is_none();
    list = list.child(
        row()
            .id("menu-default-agent-ask")
            .role(gpui::Role::Button)
            .cursor_pointer()
            .min_h(px(32.))
            .px(px(10.))
            .py(px(5.))
            .gap(px(8.))
            .rounded(px(6.))
            .justify_between()
            .when(ask_active, |s| s.bg(t.c("shell-select")))
            .hover(|s| s.bg(t.c("bg-hover")))
            .on_click(cx.listener(|this, _, _, cx| {
                this.settings.default_agent_id = None;
                this.settings.open_menu = None;
                cx.notify();
            }))
            .child(
                div()
                    .text_size(px(t.ui - 0.5))
                    .font_weight(if ask_active {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(t.c("shell-ink"))
                    .child(t.tr("Ask each time", "每次询问")),
            )
            .child(if ask_active {
                icon("Tick02Icon", 14., t.c("control-on")).into_any_element()
            } else {
                div().w(px(14.)).h(px(14.)).into_any_element()
            }),
    );

    for (idx, agent) in agents.iter().enumerate() {
        let active = current == Some(agent.id.as_str());
        let disabled = agent.disabled || agent.state == "missing";
        let hint = if agent.disabled {
            Some(t.tr("Turned off", "已停用"))
        } else if agent.state == "missing" {
            Some(t.tr("Not installed", "未安装"))
        } else {
            None
        };
        let pick_id = agent.id.clone();
        let m = mark(&agent.id);
        list = list.child(
            row()
                .id(("menu-default-agent-item", idx))
                .role(gpui::Role::Button)
                .min_h(px(32.))
                .px(px(10.))
                .py(px(5.))
                .gap(px(10.))
                .rounded(px(6.))
                .justify_between()
                .when(active, |s| s.bg(t.c("shell-select")))
                .when(disabled, |s| s.opacity(0.45))
                .when(!disabled, |s| {
                    s.cursor_pointer()
                        .hover(|h| h.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.settings.default_agent_id = Some(pick_id.clone());
                            this.settings.open_menu = None;
                            cx.notify();
                        }))
                })
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .gap(px(8.))
                        .child(icon(m, 15., agent_mark_color(m, t)))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(t.ui - 0.5))
                                        .font_weight(if active {
                                            FontWeight::MEDIUM
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .text_color(t.c("shell-ink"))
                                        .child(SharedString::from(agent.name.clone())),
                                )
                                .when_some(hint, |el, h| {
                                    el.child(
                                        div()
                                            .text_size(px(t.ui - 1.5))
                                            .text_color(t.c("shell-muted"))
                                            .child(h),
                                    )
                                }),
                        ),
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

fn render_light_model_menu(
    t: Theme,
    current: &LightModelPref,
    agents: &[AgentViewItem],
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

    for (idx, (pref, label, hint)) in [
        (
            LightModelPref::Small,
            t.tr("Pick a small model", "自动选小模型"),
            t.tr("A small model of the session’s agent", "会话智能体的小模型"),
        ),
        (
            LightModelPref::Session,
            t.tr("Same as the session", "跟随会话"),
            t.tr("The session’s agent and model", "会话的智能体和它选的模型"),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let active = *current == pref;
        list = list.child(
            row()
                .id(("menu-light-mode", idx))
                .role(gpui::Role::Button)
                .cursor_pointer()
                .min_h(px(34.))
                .px(px(10.))
                .py(px(5.))
                .gap(px(10.))
                .rounded(px(6.))
                .justify_between()
                .when(active, |s| s.bg(t.c("shell-select")))
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings.light_model = pref.clone();
                    this.settings.open_menu = None;
                    cx.notify();
                }))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(t.ui - 0.5))
                                .font_weight(if active {
                                    FontWeight::MEDIUM
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(t.c("shell-ink"))
                                .child(label),
                        )
                        .child(
                            div()
                                .text_size(px(t.ui - 1.5))
                                .text_color(t.c("shell-muted"))
                                .child(hint),
                        ),
                )
                .child(if active {
                    icon("Tick02Icon", 14., t.c("control-on")).into_any_element()
                } else {
                    div().w(px(14.)).h(px(14.)).into_any_element()
                }),
        );
    }

    let pinned_agents: Vec<&AgentViewItem> = agents
        .iter()
        .filter(|a| !a.disabled && a.can_be_light_task && !a.models.is_empty())
        .collect();
    if !pinned_agents.is_empty() {
        list = list.child(
            div()
                .my(px(4.))
                .mx(px(6.))
                .h(px(0.5))
                .bg(t.c("border-subtle")),
        );
        list = list.child(
            div()
                .px(px(10.))
                .py(px(3.))
                .text_size(px(t.ui - 1.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-faint"))
                .child(t.tr("A specific model", "指定模型")),
        );
        let mut opt_idx = 0usize;
        for agent in pinned_agents {
            let m_icon = mark(&agent.id);
            for model in agent.models.iter().take(8) {
                let target = LightModelPref::Pinned {
                    agent_id: agent.id.clone(),
                    model: model.id.clone(),
                };
                let active = *current == target;
                let text = format!("{} · {}", agent.name, model.name);
                list = list.child(
                    row()
                        .id(("menu-light-pin", opt_idx))
                        .role(gpui::Role::Button)
                        .cursor_pointer()
                        .min_h(px(30.))
                        .px(px(10.))
                        .py(px(4.))
                        .gap(px(8.))
                        .rounded(px(6.))
                        .justify_between()
                        .when(active, |s| s.bg(t.c("shell-select")))
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.settings.light_model = target.clone();
                            this.settings.open_menu = None;
                            cx.notify();
                        }))
                        .child(
                            row()
                                .flex_1()
                                .min_w_0()
                                .gap(px(8.))
                                .child(icon(m_icon, 14., agent_mark_color(m_icon, t)))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(t.ui - 0.5))
                                        .text_color(t.c("shell-ink"))
                                        .child(SharedString::from(text)),
                                ),
                        )
                        .child(if active {
                            icon("Tick02Icon", 14., t.c("control-on")).into_any_element()
                        } else {
                            div().w(px(14.)).h(px(14.)).into_any_element()
                        }),
                );
                opt_idx += 1;
            }
        }
    }

    list
}

fn render_thinking_model_menu(
    t: Theme,
    current: &ThinkingModelPref,
    agents: &[AgentViewItem],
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

    let follow_active = *current == ThinkingModelPref::Follow;
    list = list.child(
        row()
            .id("menu-thinking-follow")
            .role(gpui::Role::Button)
            .cursor_pointer()
            .min_h(px(34.))
            .px(px(10.))
            .py(px(5.))
            .gap(px(10.))
            .rounded(px(6.))
            .justify_between()
            .when(follow_active, |s| s.bg(t.c("shell-select")))
            .hover(|s| s.bg(t.c("bg-hover")))
            .on_click(cx.listener(|this, _, _, cx| {
                this.settings.thinking_translation_model = ThinkingModelPref::Follow;
                this.settings.open_menu = None;
                cx.notify();
            }))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(t.ui - 0.5))
                            .font_weight(if follow_active {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(t.c("shell-ink"))
                            .child(t.tr("Follow lightweight model", "跟随轻量任务模型")),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Uses the model for lightweight tasks",
                                "使用“轻量任务的模型”设置",
                            )),
                    ),
            )
            .child(if follow_active {
                icon("Tick02Icon", 14., t.c("control-on")).into_any_element()
            } else {
                div().w(px(14.)).h(px(14.)).into_any_element()
            }),
    );

    let pinned_agents: Vec<&AgentViewItem> = agents
        .iter()
        .filter(|a| !a.disabled && a.can_be_light_task && !a.models.is_empty())
        .collect();
    if !pinned_agents.is_empty() {
        list = list.child(
            div()
                .my(px(4.))
                .mx(px(6.))
                .h(px(0.5))
                .bg(t.c("border-subtle")),
        );
        let mut opt_idx = 0usize;
        for agent in pinned_agents {
            let m_icon = mark(&agent.id);
            for model in agent.models.iter().take(8) {
                let target = ThinkingModelPref::Pinned {
                    agent_id: agent.id.clone(),
                    model: model.id.clone(),
                };
                let active = *current == target;
                let text = format!("{} · {}", agent.name, model.name);
                list = list.child(
                    row()
                        .id(("menu-thinking-pin", opt_idx))
                        .role(gpui::Role::Button)
                        .cursor_pointer()
                        .min_h(px(30.))
                        .px(px(10.))
                        .py(px(4.))
                        .gap(px(8.))
                        .rounded(px(6.))
                        .justify_between()
                        .when(active, |s| s.bg(t.c("shell-select")))
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.settings.thinking_translation_model = target.clone();
                            this.settings.open_menu = None;
                            cx.notify();
                        }))
                        .child(
                            row()
                                .flex_1()
                                .min_w_0()
                                .gap(px(8.))
                                .child(icon(m_icon, 14., agent_mark_color(m_icon, t)))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(t.ui - 0.5))
                                        .text_color(t.c("shell-ink"))
                                        .child(SharedString::from(text)),
                                ),
                        )
                        .child(if active {
                            icon("Tick02Icon", 14., t.c("control-on")).into_any_element()
                        } else {
                            div().w(px(14.)).h(px(14.)).into_any_element()
                        }),
                );
                opt_idx += 1;
            }
        }
    }

    list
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
                .child(t.tr(
                    "Idle sessions keep their agent. Archiving, deleting, switching agent and quitting Kettu still end it.",
                    "空闲的会话一直留着智能体，只在归档、删除、换智能体和退出时结束。",
                )),
        ),
        IdleReleaseMode::Custom => {
            let out_label = duration_label(this.settings.idle_out_of_view, t);
            let in_label = duration_label(this.settings.idle_in_view, t);
            let lim_label = this
                .settings
                .idle_limit
                .map(|v| v.to_string())
                .unwrap_or_else(|| t.tr("No limit", "不限").to_owned());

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
                            .unwrap_or_else(|| t.tr("No limit", "不限").to_owned()),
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
                            t.tr("After leaving view", "离开前台后"),
                            Some(t.tr(
                                "How long a session you are not looking at keeps its agent once idle.",
                                "不在屏幕上的会话空闲多久后释放。",
                            )),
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
                    let refs: Vec<(u16, &str, Option<&str>)> =
                        out_opts.iter().map(|(v, s)| (*v, s.as_str(), None)).collect();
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
                            t.tr("In view", "在前台时"),
                            Some(t.tr(
                                "How long a session on screen keeps its agent while idle.",
                                "屏幕上的会话空闲多久后释放。",
                            )),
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
                    let refs: Vec<(u16, &str, Option<&str>)> =
                        in_opts.iter().map(|(v, s)| (*v, s.as_str(), None)).collect();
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
                            t.tr("Idle processes at most", "最多保留的空闲进程"),
                            Some(t.tr(
                                "Beyond it, the session used least recently is released first.",
                                "超过时先释放最久没用的会话。",
                            )),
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
                    let refs: Vec<(Option<u8>, &str, Option<&str>)> =
                        lim_opts.iter().map(|(v, s)| (*v, s.as_str(), None)).collect();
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
                        .child(t.tr(
                            "Neither waits past a session’s prompt cache, after which its next turn writes the cache again anyway.",
                            "两个时长都不超过会话的 prompt cache 过期：过期后下一轮本来就要重新写入缓存。",
                        )),
                )
        }
    };

    let mut c = card(t, false);
    if let Some(state) = idle_release {
        for (fi, ver) in state.fallback.iter().enumerate() {
            let title = if t.zh {
                format!("Claude Code {ver} 接回后 prompt cache 连续失效")
            } else {
                format!("Claude Code {ver} lost the prompt cache after resuming")
            };
            c = c.child(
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
                            .child(t.tr(
                                "Idle sessions keep their agent until their cache expires, over the settings below, until Claude Code updates to another version.",
                                "现在空闲会话在缓存过期前不释放，不按下面的设置；Claude Code 更新到别的版本后恢复。",
                            )),
                    ),
            );
        }
    }
    let first_row = idle_release.is_none_or(|s| s.fallback.is_empty());
    c.child(setting_block_row(
        t,
        ("agents-idle-release", flashed, first_row),
        (
            t.tr("Release idle sessions’ agents", "释放空闲会话的智能体"),
            Some(t.tr(
                "Ending an idle session’s agent process frees memory. Your next message brings it back, and its first reply comes a few seconds later. Sessions with running work are not affected. For Claude Code for now.",
                "释放会结束空闲会话的智能体进程来省内存，下次发消息时接回，第一句回复会晚几秒。在跑工作的会话不受影响。现在用于 Claude Code。",
            )),
        ),
        Some(
            segmented(
                t,
                "seg-idle-release",
                mode,
                &[
                    (IdleReleaseMode::Auto, t.tr("Auto", "自动")),
                    (IdleReleaseMode::Custom, t.tr("Custom", "自定义")),
                    (IdleReleaseMode::Never, t.tr("Never", "不释放")),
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
            t.tr("Working at once", "同时工作的个数"),
            Some(t.tr(
                "Optional cap on how many sessions started by one session’s agent may work at the same time (leave empty for unlimited).",
                "一个会话的智能体开的会话里，最多几个同时在工作（留空表示无限制）。",
            )),
            short_number_input(t, inp, this.settings.started_invalid[0]),
        ));
    }
    if let Some(inp) = &this.settings.started_reports_input {
        c = c.child(setting_row(
            t,
            "agents-started-reports",
            flashed,
            false,
            t.tr("Reports per message", "每条消息后的回报次数"),
            Some(t.tr(
                "Optional cap on how many times reports from started sessions may wake a session after you last wrote there (leave empty for unlimited).",
                "你在一个会话里发消息后，它开的会话的回报最多唤醒它几次（留空表示无限制）。",
            )),
            short_number_input(t, inp, this.settings.started_invalid[1]),
        ));
    }
    if let Some(inp) = &this.settings.started_unarchived_input {
        c = c.child(setting_row(
            t,
            "agents-started-unarchived",
            flashed,
            false,
            t.tr("Unarchived sub-sessions", "未归档的子会话数"),
            Some(t.tr(
                "Optional cap on how many unarchived child sessions one parent session may keep open at once (leave empty for unlimited).",
                "一个父会话下最多同时保留几个未归档的子会话（留空表示无限制）。",
            )),
            short_number_input(t, inp, this.settings.started_invalid[2]),
        ));
    }
    c = c.child(setting_row(
        t,
        "agents-auto-archive",
        flashed,
        false,
        t.tr("Allow agents to archive sessions", "允许智能体归档会话"),
        Some(t.tr(
            "On by default. Grants agents permission to archive finished sessions when needed—finished sessions are not automatically archived after every task. Turn off to block agents from archiving regular sessions.",
            "默认开启。授予智能体按需归档已完成会话的权限，并非做完就全部直接归档；关闭后禁止智能体归档普通会话。",
        )),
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

fn render_add_agent_card(
    this: &Workbench,
    live: bool,
    addable: &[LiveAddableHarness],
    _window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let idx = this
        .settings
        .add_agent_harness_idx
        .min(addable.len().saturating_sub(1));
    let chosen = &addable[idx];
    let use_default =
        chosen.can_use_default && (this.settings.add_agent_use_default || !chosen.multi_agent);
    let busy = this.live_settings.agents_action_token.is_some();
    let chosen_harness_id = chosen.harness_id.clone();
    let chosen_harness_name = chosen.harness_name.clone();

    let mut panel = card(t, false)
        .p(px(16.))
        .gap(px(12.))
        .border_1()
        .border_color(t.c("border-default"));

    // Header
    panel = panel.child(
        row()
            .justify_between()
            .gap(px(12.))
            .child(
                row()
                    .gap(px(10.))
                    .child(agent_tile(
                        &chosen.harness_id,
                        32.,
                        (!use_default).then_some(this.settings.add_agent_color),
                        false,
                        t,
                    ))
                    .child(
                        col()
                            .child(
                                div()
                                    .text_size(px(t.ui + 0.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("shell-strong"))
                                    .child(t.tr("Add agent", "添加智能体")),
                            )
                            .child(
                                div()
                                    .text_size(px(t.ui - 1.))
                                    .text_color(t.c("shell-muted"))
                                    .child(t.tr(
                                        "Choose a harness and configuration. Sign-ins you already use keep working.",
                                        "选择一个 Harness 和配置。已经在用的登录可以继续使用。",
                                    )),
                            ),
                    ),
            )
            .child(ghost_btn(
                t,
                "btn-add-agent-close",
                t.tr("Cancel", "取消"),
                cx,
                |this, _, cx| {
                    this.settings.add_agent_open = false;
                    this.settings.add_agent_error = None;
                    cx.notify();
                },
            )),
    );

    // Harness selector pills
    let mut harness_row = row().flex_wrap().gap(px(6.));
    for (i, h) in addable.iter().enumerate() {
        let active = i == idx;
        let m = mark(&h.harness_id);
        let can_def = h.can_use_default;
        harness_row = harness_row.child(
            row()
                .id(("add-harness-opt", i))
                .role(gpui::Role::Button)
                .cursor_pointer()
                .h(px(30.))
                .px(px(10.))
                .gap(px(6.))
                .rounded(px(7.))
                .bg(if active {
                    t.c("shell-select")
                } else {
                    t.c("bg-app")
                })
                .border_1()
                .border_color(if active {
                    t.c("border-strong")
                } else {
                    t.c("border-subtle")
                })
                .hover(|s| s.bg(t.c("shell-hover")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings.add_agent_harness_idx = i;
                    this.settings.add_agent_use_default = can_def;
                    this.settings.add_agent_error = None;
                    cx.notify();
                }))
                .child(icon(m, 14., agent_mark_color(m, t)))
                .child(
                    div()
                        .text_size(px(t.ui - 0.5))
                        .font_weight(if active {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(t.c("shell-ink"))
                        .child(SharedString::from(h.harness_name.clone())),
                )
                .when_some(h.version.as_ref(), |el, ver| {
                    el.child(
                        div()
                            .text_size(px(t.ui - 2.))
                            .text_color(t.c("shell-faint"))
                            .child(format!("v{ver}")),
                    )
                }),
        );
    }
    panel = panel.child(
        col()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(t.ui - 1.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-muted"))
                    .child("Harness"),
            )
            .child(harness_row),
    );

    // Configuration mode toggle (if both default and new are available)
    if chosen.can_use_default && chosen.multi_agent {
        panel = panel.child(
            row()
                .justify_between()
                .gap(px(12.))
                .child(
                    div()
                        .text_size(px(t.ui - 0.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-ink"))
                        .child(t.tr("Configuration", "配置")),
                )
                .child(segmented(
                    t,
                    "seg-add-folder",
                    use_default,
                    &[
                        (true, t.tr("Use existing", "沿用现有配置")),
                        (false, t.tr("New folder", "新建独立目录")),
                    ],
                    cx,
                    |this, def, _, cx| {
                        this.settings.add_agent_use_default = def;
                        cx.notify();
                    },
                )),
        );
    }

    // Name + badge color (when creating a new multi-agent profile)
    if !use_default && let Some(inp) = &this.settings.agent_name_input {
        let mut swatches = row().gap(px(6.));
        for (ci, color) in AGENT_COLORS.iter().copied().enumerate() {
            let picked = this.settings.add_agent_color == color;
            swatches = swatches.child(
                div()
                    .id(("add-agent-color", ci))
                    .role(gpui::Role::Button)
                    .cursor_pointer()
                    .w(px(16.))
                    .h(px(16.))
                    .rounded(px(999.))
                    .bg(agent_badge_color(color, t))
                    .when(picked, |el| {
                        el.border(px(2.)).border_color(t.c("shell-strong"))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.settings.add_agent_color = color;
                        cx.notify();
                    })),
            );
        }
        panel = panel.child(
            col()
                .gap(px(6.))
                .child(
                    row()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(t.ui - 1.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("shell-muted"))
                                .child(t.tr("Name & badge color", "名称与标识色")),
                        )
                        .child(swatches),
                )
                .child(
                    row()
                        .h(px(32.))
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
                ),
        );
    }

    if let Some(err) = &this.settings.add_agent_error {
        panel = panel.child(
            div()
                .text_size(px(t.ui - 1.))
                .text_color(t.c("danger"))
                .child(SharedString::from(err.clone())),
        );
    }

    let submit_color = this.settings.add_agent_color;
    panel = panel.child(
        row()
            .justify_end()
            .gap(px(8.))
            .child(secondary_btn(
                t,
                "btn-add-agent-cancel",
                t.tr("Cancel", "取消"),
                None,
                cx,
                |this, _, cx| {
                    this.settings.add_agent_open = false;
                    this.settings.add_agent_error = None;
                    cx.notify();
                },
            ))
            .child(primary_btn(
                t,
                "btn-add-agent-submit",
                if busy {
                    t.tr("Adding…", "正在添加…")
                } else {
                    t.tr("Add agent", "添加智能体")
                },
                None,
                cx,
                move |this, _, cx| {
                    if busy {
                        return;
                    }
                    let raw_name = this
                        .settings
                        .agent_name_input
                        .as_ref()
                        .map(|inp| inp.read(cx).value().trim().to_owned())
                        .unwrap_or_default();
                    if !use_default && raw_name.is_empty() {
                        this.settings.add_agent_error = Some(
                            this.theme
                                .tr("Enter a name for this agent.", "请输入智能体名称。")
                                .to_owned(),
                        );
                        cx.notify();
                        return;
                    }
                    if live {
                        let payload = if use_default {
                            json!({
                                "action": "agentAdd",
                                "harnessId": chosen_harness_id,
                                "mode": "default"
                            })
                        } else {
                            json!({
                                "action": "agentAdd",
                                "harnessId": chosen_harness_id,
                                "mode": "new",
                                "name": raw_name,
                                "color": submit_color
                            })
                        };
                        this.run_live_agent_action("add", payload, cx);
                    } else {
                        let slug: String = raw_name
                            .to_lowercase()
                            .chars()
                            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                            .collect();
                        let new_id = format!(
                            "{chosen_harness_id}~{}",
                            if slug.is_empty() { "profile" } else { &slug }
                        );
                        let harness_static: &'static str = match chosen_harness_id.as_str() {
                            "claude-code" => "claude-code",
                            "codex" => "codex",
                            "antigravity" => "antigravity",
                            _ => "opencode",
                        };
                        let harness_label: &'static str = match chosen_harness_id.as_str() {
                            "claude-code" => "Claude Code",
                            "codex" => "Codex",
                            "antigravity" => "Google Antigravity",
                            _ => "OpenCode",
                        };
                        let display_name = if use_default {
                            chosen_harness_name.clone()
                        } else {
                            raw_name
                        };
                        this.settings.preview_agents.push(PreviewAgentProfile {
                            id: new_id.clone(),
                            name: display_name,
                            harness_id: harness_static,
                            harness_name: harness_label,
                            version: "1.0.0",
                            is_default: false,
                            disabled: false,
                            color: Some(submit_color),
                            account_email: None,
                            account_label: None,
                            account_tier: None,
                            account_kind: "none",
                            reports_limits: true,
                            primary_window: None,
                            model_idx: 0,
                            start_mode: None,
                            autocompact_pct: 85,
                        });
                        this.settings.add_agent_open = false;
                        this.settings.add_agent_error = None;
                        this.settings.subpage = Some(SubPage::AgentDetail(new_id));
                        this.settings.scroll_epoch += 1;
                        cx.notify();
                    }
                },
            )),
    );

    panel
}

fn render_agent_detail_page(
    this: &mut Workbench,
    live: bool,
    agent_id: &str,
    agents: &[AgentViewItem],
    _window: &mut Window,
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
            format!("{} · {on_harness}", t.tr("Turned off", "已停用")),
        )
    } else if agent.state == "failed" {
        (
            t.c("danger"),
            format!("{} · {on_harness}", t.tr("Failed", "启动失败")),
        )
    } else if agent.state == "sign_in" {
        (
            t.c("warning"),
            format!("{} · {on_harness}", t.tr("Sign-in required", "需要登录")),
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
                                        t.tr("Default", "默认"),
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
                    t.tr("Install", "安装"),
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
        t.tr("Enabled", "启用"),
        Some(if currently_enabled {
            t.tr(
                "Available in New session and for routines.",
                "可以在新会话和定时任务里选它。",
            )
        } else {
            t.tr(
                "Turned off: it never starts and is not offered where an agent is chosen. Its sessions, login and configuration stay.",
                "已停用：不会启动，也不在选智能体的地方列出；会话、登录和配置都留着。",
            )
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
        || (agent.can_logout && agent.signed_in);

    let account_section = has_account_rows.then(|| {
        let refresh_acc_id = agent.id.clone();
        let logout_id = agent.id.clone();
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
                    t.tr("Plan", "套餐")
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
                t.tr("Credential storage", "凭据隔离方式"),
                Some(if is_file {
                    t.tr(
                        "Stored only in this folder's local token file; never touches the system keyring or other accounts.",
                        "仅保存在该账号目录的本地令牌文件中，绝不触碰系统钥匙串或其他账号。",
                    )
                } else {
                    t.tr(
                        "Uses this computer's system keyring shared with your terminal agy and Antigravity apps.",
                        "使用本机系统钥匙串，与终端中的 agy 及 Antigravity 应用共享登录状态。",
                    )
                }),
                status_pill(
                    t,
                    if is_file {
                        PillTone::Success
                    } else {
                        PillTone::Neutral
                    },
                    if is_file {
                        t.tr("Isolated file · 0600", "独立文件 · 0600")
                    } else {
                        t.tr("System keyring", "系统钥匙串")
                    },
                ),
            ));
            first = false;
        }
        if let Some(key_set) = agent.api_key_set {
            acc_card = acc_card.child(setting_row(
                t,
                "agent-detail-apikey",
                flashed,
                first,
                "API key",
                Some(if key_set {
                    t.tr(
                        "Set in this agent’s configuration folder.",
                        "已保存在该智能体的配置目录中。",
                    )
                } else {
                    t.tr(
                        "Your own key and provider, in place of a sign-in.",
                        "用你自己的 key 和 API，代替登录。",
                    )
                }),
                status_pill(
                    t,
                    if key_set {
                        PillTone::Success
                    } else {
                        PillTone::Neutral
                    },
                    if key_set {
                        t.tr("Set", "已设置")
                    } else {
                        t.tr("Not set", "未设置")
                    },
                ),
            ));
            first = false;
        }
        if live && agent.can_logout && agent.signed_in && !agent.disabled {
            acc_card = acc_card.child(setting_row(
                t,
                "agent-detail-signout",
                flashed,
                first,
                t.tr("Sign-in", "登录"),
                Some(t.tr(
                    "The harness signs in itself, in a terminal; Kettu never sees the credentials.",
                    "由 Harness 自己在终端里登录，Kettu 不经手凭据。",
                )),
                danger_btn(
                    t,
                    "btn-agent-logout",
                    t.tr("Sign out", "退出登录"),
                    false,
                    cx,
                    move |this, _, cx| {
                        this.run_live_agent_action(
                            "logout",
                            json!({"action": "agentLogout", "agentId": logout_id}),
                            cx,
                        );
                    },
                ),
            ));
        }
        col()
            .child(group_head(
                t,
                t.tr("Account", "账号"),
                None,
                live.then(|| {
                    ghost_btn(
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
                    )
                    .into_any_element()
                }),
                None,
            ))
            .child(acc_card)
    });

    // Plan usage section
    let show_usage = !agent.disabled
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
                    t.tr("Plan limits", "套餐限额"),
                    None,
                    secondary_btn(
                        t,
                        "btn-check-limits",
                        t.tr("Check plan limits", "查看套餐限额"),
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
                t.tr("Plan usage", "套餐用量"),
                None,
                header_right,
                None,
            ))
            .child(body)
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

    // Favorite / pinned models section (aligned with upstream FavoriteModelsGroup)
    let max_pinned = if live {
        this.live_settings
            .agents_overview
            .as_ref()
            .map(|o| o.max_pinned_models)
            .unwrap_or(DEFAULT_MAX_PINNED_MODELS)
    } else {
        DEFAULT_MAX_PINNED_MODELS
    };
    let favorites_section = (!agent.models.is_empty())
        .then(|| render_favorite_models_section(this, live, agent, max_pinned, busy, cx));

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
                t.tr("Open", "打开"),
                cx,
                |this, _, cx| {
                    this.settings.open_section(SectionId::Harnesses);
                    cx.notify();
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

    if agent.takes_start_mode {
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
                t.tr("Mode for new sessions", "新会话的模式"),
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

    // Config places loaded from `agents.details` in live mode
    if let Some(places) = this.live_settings.agent_details.get(&agent.id) {
        for place in places {
            cfg_card = cfg_card.child(render_config_place_row(t, place));
        }
    }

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
                        this.settings.preview_agents.retain(|a| a.id != remove_id);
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
        t.tr("Remove agent", "移除智能体"),
        Some(t.tr(
            "Its sessions stay, but can’t continue.",
            "它的会话会留着，但不能再继续。",
        )),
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

    col()
        .child(back_row)
        .child(header)
        .when_some(rename_bar, |el, bar| el.child(bar))
        .when_some(detail_confirm_panel, |el, panel| el.child(panel))
        .when_some(detail_task_notice, |el, notice| el.child(notice))
        .child(enable_card)
        .when_some(account_section, |el, sec| el.child(sec))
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

fn render_host_cli_toolbar(
    this: &Workbench,
    env: Option<&LiveEnvironmentInfo>,
    agents: &[AgentViewItem],
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let active_action = this.live_settings.active_agent_action();
    let busy = this.live_settings.agents_action_token.is_some();
    let update_count = agents
        .iter()
        .filter(|a| a.update_available && !a.update_skipped)
        .count();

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
                    t.tr("Dismiss", "关闭"),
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
                            t.tr("Dismiss", "关闭"),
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
        status_pill(t, PillTone::Success, t.tr("Up to date", "已是最新")).into_any_element()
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

fn render_list_row_task_action(
    this: &Workbench,
    t: Theme,
    idx: usize,
    agent: &AgentViewItem,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let local_run = this.live_settings.agents_extra.running_task_for(&agent.id);
    let effective_running = agent.task_state.as_deref() == Some("running") || local_run.is_some();
    let cancelling_this = this.live_settings.agents_extra.cancelling_for(&agent.id);
    if effective_running {
        let cancel_id = agent.id.clone();
        let is_update = match (agent.task_kind.as_deref(), local_run) {
            (Some(kind), _) => kind == "update",
            (None, Some(run)) => run.is_update,
            (None, None) => false,
        };
        let label = if is_update {
            t.tr("Updating…", "更新中…")
        } else {
            t.tr("Installing…", "安装中…")
        };
        return Some(
            row()
                .flex_shrink_0()
                .gap(px(6.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(status_pill(t, PillTone::Accent, label))
                .child(ghost_btn(
                    t,
                    ("btn-row-cancel-task", idx),
                    if cancelling_this {
                        t.tr("Cancelling…", "取消中…")
                    } else {
                        t.tr("Cancel", "取消")
                    },
                    cx,
                    move |this, _, cx| {
                        cx.stop_propagation();
                        if !cancelling_this {
                            this.cancel_live_agent_task(&cancel_id, "running", is_update, cx);
                        }
                    },
                ))
                .into_any_element(),
        );
    }
    if agent.task_has_error {
        let retry_id = agent.id.clone();
        let dismiss_id = agent.id.clone();
        let is_update = agent.task_kind.as_deref() == Some("update");
        let badge = if is_update {
            t.tr("Update failed", "更新失败")
        } else {
            t.tr("Install failed", "安装失败")
        };
        return Some(
            row()
                .flex_shrink_0()
                .flex_wrap()
                .gap(px(6.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(status_pill(t, PillTone::Warning, badge))
                .child(secondary_btn(
                    t,
                    ("btn-row-retry-task", idx),
                    t.tr("Retry", "重试"),
                    Some("RefreshIcon"),
                    cx,
                    move |this, _, cx| {
                        cx.stop_propagation();
                        if is_update {
                            this.open_live_agent_update_confirm(&retry_id, cx);
                        } else {
                            this.open_live_agent_install_confirm(&retry_id, cx);
                        }
                    },
                ))
                .child(ghost_btn(
                    t,
                    ("btn-row-dismiss-task", idx),
                    if cancelling_this {
                        t.tr("Clearing…", "清除中…")
                    } else {
                        t.tr("Dismiss", "清除")
                    },
                    cx,
                    move |this, _, cx| {
                        cx.stop_propagation();
                        if !cancelling_this {
                            this.cancel_live_agent_task(&dismiss_id, "failed", is_update, cx);
                        }
                    },
                ))
                .into_any_element(),
        );
    }
    if agent.can_install {
        let install_id = agent.id.clone();
        return Some(
            row()
                .flex_shrink_0()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(secondary_btn(
                    t,
                    ("btn-row-install", idx),
                    t.tr("Install", "安装"),
                    None,
                    cx,
                    move |this, _, cx| {
                        cx.stop_propagation();
                        this.open_live_agent_install_confirm(&install_id, cx);
                    },
                ))
                .into_any_element(),
        );
    }
    if agent.can_update && !agent.update_skipped {
        let update_id = agent.id.clone();
        let label = match agent.managed_update_version.as_deref() {
            Some(ver) if !agent.update_downgrade => {
                if t.zh {
                    format!("更新 v{ver}")
                } else {
                    format!("Update v{ver}")
                }
            }
            _ if agent.update_downgrade => t.tr("Switch", "切换").to_owned(),
            _ => t.tr("Update", "更新").to_owned(),
        };
        return Some(
            row()
                .flex_shrink_0()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(secondary_btn(
                    t,
                    ("btn-row-update", idx),
                    &label,
                    None,
                    cx,
                    move |this, _, cx| {
                        cx.stop_propagation();
                        this.open_live_agent_update_confirm(&update_id, cx);
                    },
                ))
                .into_any_element(),
        );
    }
    None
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
        t.tr("Update failed", "更新失败")
    } else {
        t.tr("Install failed", "安装失败")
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

fn render_agent_task_confirm_card(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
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

                let mut footer = row()
                    .flex_wrap()
                    .justify_end()
                    .gap(px(8.))
                    .child(secondary_btn(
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

fn render_favorite_models_section(
    this: &Workbench,
    live: bool,
    agent: &AgentViewItem,
    max_pinned: usize,
    busy: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let offered_ids: Vec<&str> = agent.models.iter().map(|m| m.id.as_str()).collect();
    let active_pins: Vec<String> = agent
        .pinned_models
        .iter()
        .filter(|id| offered_ids.contains(&id.as_str()))
        .take(max_pinned)
        .cloned()
        .collect();
    let pinned_items: Vec<&LiveSettingsChoice> = active_pins
        .iter()
        .filter_map(|id| agent.models.iter().find(|m| m.id == *id))
        .collect();
    let unpinned_items: Vec<&LiveSettingsChoice> = agent
        .models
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

    let desc = if t.zh {
        format!("最多固定 {max_pinned} 个模型，置顶显示在该智能体的模型菜单顶部。")
    } else {
        format!("Pin up to {max_pinned} models to lead this agent’s model menu.")
    };

    let body: AnyElement = if unsupported {
        card(t, false)
            .child(
                div()
                    .px(px(16.))
                    .py(px(14.))
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "This host does not support managing pinned models.",
                        "当前主机不支持管理固定模型。",
                    )),
            )
            .into_any_element()
    } else {
        let mut c = card(t, false);
        let mut row_index = 0usize;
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
            let sub = (model.name != model.id).then_some(model.id.as_str());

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
                                            this.set_live_agent_pinned_models(&id_up, next, cx);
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
                                            this.set_live_agent_pinned_models(&id_down, next, cx);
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
                        if let Ok(next) =
                            toggle_pinned_model(&pins_toggle, &model_toggle, max_pinned)
                        {
                            if live {
                                this.set_live_agent_pinned_models(&id_toggle, next, cx);
                            } else {
                                this.live_settings
                                    .agents_extra
                                    .preview_pinned
                                    .insert(id_toggle.clone(), next);
                                cx.notify();
                            }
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
            let sub = (model.name != model.id).then_some(model.id.as_str());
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
                                    if let Ok(next) =
                                        toggle_pinned_model(&pins_toggle, &model_toggle, max_pinned)
                                    {
                                        if live {
                                            this.set_live_agent_pinned_models(&id_toggle, next, cx);
                                        } else {
                                            this.live_settings
                                                .agents_extra
                                                .preview_pinned
                                                .insert(id_toggle.clone(), next);
                                            cx.notify();
                                        }
                                    }
                                },
                            )),
                    ),
            );
            row_index += 1;
        }
        c.into_any_element()
    };

    col()
        .child(group_head(
            t,
            t.tr("Favorite models", "常用模型"),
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
    let title = t.tr("Auto-compact", "自动压缩");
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
                status_pill(t, PillTone::Neutral, t.tr("Unsupported", "不支持")),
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

fn render_config_place_row(t: Theme, place: &LiveAgentConfigPlace) -> Div {
    let name = match place.id.as_str() {
        "folder" => t.tr("Folder", "目录"),
        "settings" => t.tr("Settings file", "设置文件"),
        "instructions" => t.tr("Instructions file", "指令文件"),
        other => other,
    };
    let desc = place.env_var.as_ref().map(|env| {
        if t.zh {
            format!("由 {env} 指定")
        } else {
            format!("Set by {env}")
        }
    });
    row()
        .min_h(px(52.))
        .py(px(10.))
        .pl(px(16.))
        .pr(px(14.))
        .gap(px(16.))
        .justify_between()
        .border_t(px(0.5))
        .border_color(t.c("border-subtle"))
        .child(row_label(t, name, desc.as_deref()))
        .child(
            div()
                .max_w(px(280.))
                .truncate()
                .text_size(px(t.ui - 1.))
                .text_color(if place.exists {
                    t.c("shell-muted")
                } else {
                    t.c("shell-faint")
                })
                .child(SharedString::from(place.label.clone())),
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
}
