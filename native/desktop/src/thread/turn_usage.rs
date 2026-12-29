//! Per-turn reply footer metadata (completion time, duration, abnormal stop-reason tag)
//! and click popover showing per-model token, cache hit rate, and estimated cost breakdown,
//! aligned with upstream `message-actions.tsx`, `turn-end.ts`, `turn-end-tag.tsx`,
//! `turn-cost.ts`, and `turn-usage.tsx`.

use gpui::{
    Anchor, AnyElement, Context, Div, FontWeight, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, Pixels, Point, SharedString, StatefulInteractiveElement as _,
    Styled as _, anchored, deferred, div, prelude::FluentBuilder as _, px,
};
use gpui_component::tooltip::Tooltip;
use time::{Month, OffsetDateTime, UtcOffset};

use crate::{
    Workbench,
    composer::usage::token_count,
    host::{MessageTurnMeta, TurnEnd, TurnModelUsage, TurnUsage},
    settings::{TokenUnit, TurnUsageDisplay},
    settings_live::LiveAgentsOverview,
    ui::{Theme, col, icon, row, test_target},
};

use super::cards::{float_shadows, with_shadows};

const MINUTE_MS: i64 = 60_000;
const HOUR_MS: i64 = 60 * MINUTE_MS;
const DAY_MS: i64 = 24 * HOUR_MS;
const WEEK_MS: i64 = 7 * DAY_MS;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct TurnUsagePopover {
    pub(super) session_ix: usize,
    pub(super) msg_ix: usize,
    pub(super) pos: Point<Pixels>,
    pub(super) usage: TurnUsage,
    pub(super) subscription: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CompletedTurnDuration {
    pub(super) label: String,
    pub(super) title: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct TurnUsageTotals {
    pub(super) total_tokens: u64,
    pub(super) cache_hit_rate: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TurnCostSummary {
    pub(super) text: String,
    pub(super) title: String,
}

pub(super) fn now_epoch_ms() -> i64 {
    (OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64
}

fn to_local_datetime(ms: i64) -> Option<OffsetDateTime> {
    let utc = OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000).ok()?;
    let offset = UtcOffset::local_offset_at(utc).unwrap_or(UtcOffset::UTC);
    utc.checked_to_offset(offset)
}

fn month_short_en(month: Month) -> &'static str {
    match month {
        Month::January => "Jan",
        Month::February => "Feb",
        Month::March => "Mar",
        Month::April => "Apr",
        Month::May => "May",
        Month::June => "Jun",
        Month::July => "Jul",
        Month::August => "Aug",
        Month::September => "Sep",
        Month::October => "Oct",
        Month::November => "Nov",
        Month::December => "Dec",
    }
}

pub(super) fn format_month_day(ms: i64, zh: bool) -> String {
    let Some(dt) = to_local_datetime(ms) else {
        return String::new();
    };
    if zh {
        format!("{}月{}日", dt.month() as u8, dt.day())
    } else {
        format!("{} {}", month_short_en(dt.month()), dt.day())
    }
}

pub(crate) fn format_full_time(ms: i64, zh: bool) -> String {
    let Some(dt) = to_local_datetime(ms) else {
        return String::new();
    };
    if zh {
        format!(
            "{}年{}月{}日 {:02}:{:02}",
            dt.year(),
            dt.month() as u8,
            dt.day(),
            dt.hour(),
            dt.minute()
        )
    } else {
        let hour24 = dt.hour();
        let (hour12, suffix) = match hour24 {
            0 => (12, "AM"),
            1..=11 => (hour24, "AM"),
            12 => (12, "PM"),
            _ => (hour24 - 12, "PM"),
        };
        format!(
            "{} {}, {}, {}:{:02} {}",
            month_short_en(dt.month()),
            dt.day(),
            dt.year(),
            hour12,
            dt.minute(),
            suffix
        )
    }
}

/// Relative timestamp matching upstream `Came` ("Just now", "12 min ago", "Yesterday", "Oct 18").
pub(crate) fn format_came_at(at_ms: i64, now_ms: i64, zh: bool) -> String {
    let delta = now_ms.saturating_sub(at_ms).max(0);
    if delta < MINUTE_MS {
        return if zh { "刚刚" } else { "Just now" }.to_owned();
    }
    if delta < HOUR_MS {
        let mins = delta / MINUTE_MS;
        return if zh {
            format!("{mins} 分钟前")
        } else {
            format!("{mins} min ago")
        };
    }
    if delta < DAY_MS {
        let hours = delta / HOUR_MS;
        return if zh {
            format!("{hours} 小时前")
        } else {
            format!("{hours} h ago")
        };
    }
    if delta < 2 * DAY_MS {
        return if zh { "昨天" } else { "Yesterday" }.to_owned();
    }
    if delta < WEEK_MS {
        let days = delta / DAY_MS;
        return if zh {
            format!("{days} 天前")
        } else if days == 1 {
            "1 day ago".to_owned()
        } else {
            format!("{days} days ago")
        };
    }
    format_month_day(at_ms, zh)
}

fn format_sent_at(at: i64, now: i64, zh: bool) -> String {
    let mut label = format_came_at(at, now, zh);
    if !zh && !label.is_empty() {
        if now.saturating_sub(at) >= WEEK_MS {
            return format!("on {label}");
        }
        label.make_ascii_lowercase();
    }
    label
}

/// Compact elapsed duration for a completed turn: "< 1s", "3s", "1m", "1m 12s", "1h", "1h 4m".
pub(super) fn format_turn_duration(ms: f64, zh: bool) -> Option<String> {
    if !ms.is_finite() || ms <= 0.0 {
        return None;
    }
    if ms < 1000.0 {
        return Some(if zh { "< 1 秒" } else { "< 1s" }.to_owned());
    }
    let total_seconds = (ms / 1000.0).round() as u64;
    if total_seconds < 60 {
        return Some(if zh {
            format!("{total_seconds} 秒")
        } else {
            format!("{total_seconds}s")
        });
    }
    let total_minutes = total_seconds / 60;
    if total_minutes < 60 {
        let seconds = total_seconds % 60;
        return Some(if seconds == 0 {
            if zh {
                format!("{total_minutes} 分钟")
            } else {
                format!("{total_minutes}m")
            }
        } else if zh {
            format!("{total_minutes} 分 {seconds} 秒")
        } else {
            format!("{total_minutes}m {seconds}s")
        });
    }
    let hours = total_minutes / 60;
    let minutes = total_minutes % 60;
    Some(if minutes == 0 {
        if zh {
            format!("{hours} 小时")
        } else {
            format!("{hours}h")
        }
    } else if zh {
        format!("{hours} 小时 {minutes} 分")
    } else {
        format!("{hours}h {minutes}m")
    })
}

fn abnormal_stop_reason_label(stop_reason: &str, zh: bool) -> Option<&'static str> {
    match stop_reason {
        "cancelled" => Some(if zh { "已取消" } else { "Cancelled" }),
        "max_tokens" => Some(if zh {
            "已达到 token 上限而停止"
        } else {
            "Stopped at the token limit"
        }),
        "max_turn_requests" => Some(if zh {
            "已达到请求次数上限而停止"
        } else {
            "Stopped at the request limit"
        }),
        "refusal" => Some(if zh {
            "智能体拒绝了请求"
        } else {
            "Declined"
        }),
        _ => None,
    }
}

pub(super) fn completed_turn_duration(
    end: &TurnEnd,
    completed_at: Option<i64>,
    zh: bool,
) -> Option<CompletedTurnDuration> {
    if end.stop_reason != "end_turn" {
        return None;
    }
    let formatted = format_turn_duration(end.duration_ms, zh)?;
    let label = if zh {
        format!("用时 {formatted}")
    } else {
        format!("Worked for {formatted}")
    };
    let title = match completed_at {
        Some(at) => {
            let full = format_full_time(at, zh);
            if full.is_empty() {
                label.clone()
            } else if zh {
                format!("{label} · 完成于 {full}")
            } else {
                format!("{label} · Completed {full}")
            }
        }
        None => label.clone(),
    };
    Some(CompletedTurnDuration { label, title })
}

pub(super) fn turn_end_tag_text(stop_reason: &str, duration_ms: f64, zh: bool) -> Option<String> {
    if stop_reason == "end_turn" {
        let formatted = format_turn_duration(duration_ms, zh)?;
        return Some(if zh {
            format!("用时 {formatted}")
        } else {
            format!("Worked for {formatted}")
        });
    }
    let reason = abnormal_stop_reason_label(stop_reason, zh)?;
    if duration_ms.is_finite()
        && duration_ms >= 1000.0
        && let Some(formatted) = format_turn_duration(duration_ms, zh)
    {
        return Some(format!("{reason} · {formatted}"));
    }
    Some(reason.to_owned())
}

pub(super) fn model_total_tokens(model: &TurnModelUsage) -> u64 {
    model
        .input
        .saturating_add(model.output)
        .saturating_add(model.reasoning.unwrap_or(0))
        .saturating_add(model.cache_read)
        .saturating_add(model.cache_write)
}

pub(super) fn model_cache_hit_rate(model: &TurnModelUsage) -> Option<f64> {
    let total_input = model
        .input
        .saturating_add(model.cache_read)
        .saturating_add(model.cache_write);
    (total_input > 0).then(|| model.cache_read as f64 / total_input as f64)
}

pub(super) fn summarize_turn_usage(usage: &TurnUsage) -> TurnUsageTotals {
    let mut input = 0u64;
    let mut output = 0u64;
    let mut reasoning = 0u64;
    let mut cache_read = 0u64;
    let mut cache_write = 0u64;
    for model in &usage.models {
        input = input.saturating_add(model.input);
        output = output.saturating_add(model.output);
        reasoning = reasoning.saturating_add(model.reasoning.unwrap_or(0));
        cache_read = cache_read.saturating_add(model.cache_read);
        cache_write = cache_write.saturating_add(model.cache_write);
    }
    let total_input = input.saturating_add(cache_read).saturating_add(cache_write);
    let total_tokens = input
        .saturating_add(output)
        .saturating_add(reasoning)
        .saturating_add(cache_read)
        .saturating_add(cache_write);
    TurnUsageTotals {
        total_tokens,
        cache_hit_rate: (total_input > 0).then(|| cache_read as f64 / total_input as f64),
    }
}

pub(super) fn format_exact_count(n: u64) -> String {
    let mut out = n.to_string();
    for pos in (1..out.len()).rev().skip(2).step_by(3) {
        out.insert(pos, ',');
    }
    out
}

pub(super) fn format_percent(share: f64) -> String {
    if !share.is_finite() {
        return "—".to_owned();
    }
    let pct = (share.clamp(0.0, 1.0) * 1000.0).round() / 10.0;
    let formatted = format!("{pct:.1}");
    format!("{}%", formatted.trim_end_matches(".0"))
}

fn format_usd(amount: f64, min_frac: usize, max_frac: usize) -> String {
    let raw = format!("{amount:.*}", max_frac);
    let (int_part, frac_part) = match raw.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (raw.as_str(), None),
    };
    let mut grouped = int_part.to_owned();
    for pos in (1..grouped.len()).rev().skip(2).step_by(3) {
        grouped.insert(pos, ',');
    }
    let Some(frac) = frac_part else {
        return format!("${grouped}");
    };
    let mut trimmed = frac;
    while trimmed.len() > min_frac && trimmed.ends_with('0') {
        trimmed = &trimmed[..trimmed.len() - 1];
    }
    if trimmed.is_empty() {
        format!("${grouped}")
    } else {
        format!("${grouped}.{trimmed}")
    }
}

/// Adaptive single-turn USD formatter matching upstream `turnCost` and `exactTurnCost`.
pub(super) fn format_displayed_cost(amount: f64, estimated: bool, exact: bool) -> String {
    let base = if !amount.is_finite() || amount <= 0.0 {
        "$0.00".to_owned()
    } else if exact {
        if amount < 0.00001 {
            "<$0.00001".to_owned()
        } else if amount < 1.0 {
            format_usd(amount, 2, 5)
        } else {
            format_usd(amount, 2, 2)
        }
    } else if amount < 0.0001 {
        "<$0.0001".to_owned()
    } else if amount < 0.01 {
        format_usd(amount, 2, 4)
    } else if amount < 1.0 {
        format_usd(amount, 2, 3)
    } else if amount < 100.0 {
        format_usd(amount, 2, 2)
    } else {
        format_usd(amount.round(), 0, 0)
    };
    if estimated { format!("~{base}") } else { base }
}

/// Resolves whether a turn's cost is an API-price estimate on a subscription account.
/// Prefers the recorded flag, falling back to the agent's current overview account status.
pub(super) fn resolve_turn_subscription(
    usage: &TurnUsage,
    agent_id: &str,
    overview: Option<&LiveAgentsOverview>,
) -> bool {
    if let Some(flag) = usage.subscription {
        return flag;
    }
    let Some(agent) = overview.and_then(|ov| ov.agents.iter().find(|a| a.id == agent_id)) else {
        return false;
    };
    if agent.account_kind != "none" {
        return agent.account_kind == "account" && agent.harness_id != "deepseek";
    }
    !agent.limits.is_empty()
}

pub(super) fn turn_cost_summary(
    usage: &TurnUsage,
    subscription: bool,
    zh: bool,
    unit: TokenUnit,
    display: TurnUsageDisplay,
) -> Option<TurnCostSummary> {
    if usage.models.is_empty() {
        return None;
    }
    let totals = summarize_turn_usage(usage);
    if totals.total_tokens == 0 {
        return None;
    }
    let token_text = || {
        let short = token_count(totals.total_tokens, zh, unit);
        if zh {
            format!("{short} token")
        } else {
            format!("{short} tokens")
        }
    };
    let Some(cost) = usage.cost_usd else {
        let text = token_text();
        let title = format!(
            "{} · {}",
            format_exact_count(totals.total_tokens),
            if zh { "无价格" } else { "No price" }
        );
        return Some(TurnCostSummary { text, title });
    };
    let text = format_displayed_cost(cost, subscription, false);
    let exact = format_displayed_cost(cost, subscription, true);
    let title = if subscription {
        let note = if zh {
            "按 API 价格估算，非实际扣费。"
        } else {
            "Estimate at API prices, not a charge on your subscription."
        };
        format!("{exact} · {note}")
    } else {
        exact
    };
    Some(match display {
        TurnUsageDisplay::Cost => TurnCostSummary { text, title },
        TurnUsageDisplay::Tokens | TurnUsageDisplay::Both => TurnCostSummary {
            text: if display == TurnUsageDisplay::Both {
                format!("{} · {text}", token_text())
            } else {
                token_text()
            },
            title: format!("{} · {title}", format_exact_count(totals.total_tokens)),
        },
    })
}

/// Abnormal turn ending tag ("Cancelled", "Stopped at the token limit · 12s", "Declined").
pub(super) fn render_turn_end_tag(end: &TurnEnd, t: Theme) -> Option<Div> {
    if end.stop_reason == "end_turn" {
        return None;
    }
    let text = turn_end_tag_text(&end.stop_reason, end.duration_ms, t.zh)?;
    let glyph = if end.stop_reason == "cancelled" {
        "StopCircleIcon"
    } else {
        "InformationCircleIcon"
    };
    Some(
        row()
            .min_h(px(24.0))
            .min_w_0()
            .gap(px(6.0))
            .text_size(px(12.0))
            .text_color(t.c("thread-muted"))
            .child(icon(glyph, 13.5, t.c("thread-muted")))
            .child(div().min_w_0().truncate().child(SharedString::from(text))),
    )
}

pub(super) fn render_user_meta(
    meta: &MessageTurnMeta,
    card: super::cards::CardContext<'_>,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    let sent = &meta.sent;
    if !sent.steered && sent.device_name.is_none() && meta.at.is_none() {
        return None;
    }
    let t = card.t;
    let key = ((card.session_ix as u64) << 32) | card.msg_ix as u64;
    let mut info = row()
        .min_w_0()
        .gap(px(4.))
        .text_size(px(12. * t.ui_scale()))
        .line_height(px(16. * t.ui_scale()))
        .text_color(t.c("thread-faint"))
        .opacity(card.actions_opacity);
    if sent.steered {
        info = info
            .child(icon("ArrowTurnDownIcon", 12., t.c("thread-faint")))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(t.tr("Steered", "已插入当前对话")),
            );
    }
    if let Some(name) = &sent.device_name {
        let label = if t.zh {
            format!("从 {name} 发送")
        } else {
            format!("Sent from {name}")
        };
        info = info.when(sent.steered, |d| d.child("·")).child(
            test_target(div(), "sent-device")
                .id(("usr-device", key))
                .min_w_0()
                .truncate()
                .child(label.clone())
                .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx)),
        );
    }
    if let Some(at) = meta.at {
        let relative = format_sent_at(at, now_epoch_ms(), t.zh);
        let exact = format_full_time(at, t.zh);
        if !relative.is_empty() && !exact.is_empty() {
            let tip = exact.clone();
            info = info
                .when(sent.device_name.is_some(), |d| d.child("·"))
                .child(
                    test_target(div(), "sent-time")
                        .id(("usr-time", key))
                        .role(gpui::Role::Button)
                        .aria_label(exact.clone())
                        .when(card.focused, |d| {
                            d.focusable().tab_stop(true).focus_visible(|s| {
                                s.bg(t.c("thread-hover")).text_color(t.c("thread-muted"))
                            })
                        })
                        .min_w_0()
                        .truncate()
                        .rounded(px(5.))
                        .px(px(4.))
                        .py(px(1.))
                        .hover(|s| s.bg(t.c("thread-hover")).text_color(t.c("thread-muted")))
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                        .on_click(
                            cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                                cx.stop_propagation();
                                if event.is_keyboard() || window.last_input_was_touch() {
                                    this.notice(exact.clone(), cx);
                                }
                            }),
                        )
                        .child(relative),
                );
        }
    }
    Some(info)
}

/// Trailing timestamp, completed turn duration, and clickable cost/token trigger in `render_assistant_footer`.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_footer_tail(
    meta: &MessageTurnMeta,
    session_ix: usize,
    msg_ix: usize,
    focused: bool,
    actions_opacity: f32,
    popover_open: bool,
    subscription: bool,
    unit: TokenUnit,
    display: TurnUsageDisplay,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let completed = meta
        .turn_end
        .as_ref()
        .and_then(|end| completed_turn_duration(end, meta.at, t.zh));
    let came = meta
        .at
        .map(|at| format_came_at(at, now_epoch_ms(), t.zh))
        .filter(|s| !s.is_empty());
    let meta_title = completed
        .as_ref()
        .map(|d| d.title.clone())
        .or_else(|| meta.at.map(|at| format_full_time(at, t.zh)))
        .filter(|s| !s.is_empty());

    let usage = meta
        .turn_end
        .as_ref()
        .and_then(|end| end.usage.as_ref())
        .filter(|u| !u.models.is_empty());
    let cost = usage.and_then(|u| turn_cost_summary(u, subscription, t.zh, unit, display));

    if came.is_none() && completed.is_none() && cost.is_none() {
        return None;
    }

    let key = ((session_ix as u64) << 32) | (msg_ix as u64);
    let mut meta_parts: Vec<String> = Vec::with_capacity(2);
    if let Some(c) = came {
        meta_parts.push(c);
    }
    if let Some(d) = completed {
        meta_parts.push(d.label);
    }
    let meta_text = (!meta_parts.is_empty()).then(|| meta_parts.join(" · "));

    let mut tail = row()
        .min_w_0()
        .max_w_full()
        .pl(px(6.))
        .text_size(px(12. * t.ui_scale()))
        .line_height(px(16. * t.ui_scale()))
        .text_color(t.c("thread-faint"));

    if let Some(text) = meta_text {
        let mut span = div()
            .id(("ast-meta", key))
            .opacity(actions_opacity)
            .hover(|s| s.text_color(t.c("thread-muted")))
            .min_w_0()
            .truncate()
            .child(SharedString::from(text));
        if let Some(tip) = meta_title {
            span = span.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx));
        }
        tail = tail.child(span);
        if cost.is_some() {
            tail = tail.child(
                div()
                    .flex_shrink_0()
                    .opacity(actions_opacity)
                    .px(px(4.0))
                    .child("·"),
            );
        }
    }

    if let (Some(usage), Some(summary)) = (usage, cost) {
        let aria_label = if t.zh {
            format!("本轮用量：{}", summary.text)
        } else {
            format!("Turn usage: {}", summary.text)
        };
        let tip = summary.title.clone();
        let usage_clone = usage.clone();
        tail = tail.child(
            row()
                .id(("ast-turn-usage", key))
                .opacity(actions_opacity)
                .role(gpui::Role::Button)
                .aria_label(SharedString::from(aria_label))
                .aria_expanded(popover_open)
                .when(focused, |b| {
                    b.focusable()
                        .tab_stop(true)
                        .focus_visible(|s| s.opacity(1.0).bg(t.c("thread-hover")))
                })
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .flex_shrink_0()
                .h(px(20. * t.ui_scale()))
                .px(px(5.0))
                .rounded(px(5.0))
                .cursor_pointer()
                .text_color(if popover_open {
                    t.c("thread-ink")
                } else {
                    t.c("thread-faint")
                })
                .when(popover_open, |el| el.bg(t.c("thread-hover")))
                .hover(|s| s.bg(t.c("thread-hover")).text_color(t.c("thread-ink")))
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                    cx.stop_propagation();
                    let same = this
                        .thread
                        .turn_usage_popover
                        .as_ref()
                        .is_some_and(|p| p.session_ix == session_ix && p.msg_ix == msg_ix);
                    if same {
                        this.thread.turn_usage_popover = None;
                    } else {
                        this.thread.plugin_menu = None;
                        this.thread.turn_usage_popover = Some(TurnUsagePopover {
                            session_ix,
                            msg_ix,
                            pos: ev.position() - gpui::point(px(0.), px(8.)),
                            usage: usage_clone.clone(),
                            subscription,
                        });
                    }
                    cx.notify();
                }))
                .child(SharedString::from(summary.text)),
        );
    }

    Some(tail.into_any_element())
}

fn render_token_row(
    id: (&'static str, u64),
    label: &'static str,
    value: u64,
    unit: TokenUnit,
    t: Theme,
) -> Div {
    let compact = token_count(value, t.zh, unit);
    let exact = format_exact_count(value);
    row()
        .w_full()
        .justify_between()
        .gap(px(12.0))
        .text_size(px(12.0))
        .line_height(px(17.0))
        .child(div().text_color(t.c("thread-muted")).child(label))
        .child(
            div()
                .id(id)
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("thread-ink"))
                .tooltip(move |window, cx| Tooltip::new(exact.clone()).build(window, cx))
                .child(SharedString::from(compact)),
        )
}

fn render_note(text: &'static str, t: Theme) -> Div {
    row()
        .items_start()
        .gap(px(6.0))
        .child(div().pt(px(1.5)).flex_shrink_0().child(icon(
            "InformationCircleIcon",
            13.0,
            t.c("thread-muted"),
        )))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(11.0))
                .line_height(px(15.0))
                .text_color(t.c("thread-muted"))
                .child(text),
        )
}

impl Workbench {
    /// Renders the deferred per-model turn usage breakdown popover outside virtualized list rows.
    pub(super) fn render_turn_usage_popover(
        &self,
        session_ix: usize,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let pop = self.thread.turn_usage_popover.as_ref()?;
        if pop.session_ix != session_ix || pop.usage.models.is_empty() {
            return None;
        }
        let t = self.theme;
        let unit = self.settings.usage_token_unit;
        let code_font = self.settings.code_family();
        let totals = summarize_turn_usage(&pop.usage);
        let has_cost = pop.usage.cost_usd.is_some();
        let multi_model = pop.usage.models.len() > 1;
        let subscription = pop.subscription;

        let total_cost_text = match pop.usage.cost_usd {
            Some(c) => format_displayed_cost(c, subscription, false),
            None => t.tr("No price", "无价格").to_owned(),
        };
        let total_cost_tip = pop
            .usage
            .cost_usd
            .map(|c| format_displayed_cost(c, subscription, true));
        let total_tokens_short = token_count(totals.total_tokens, t.zh, unit);
        let total_tokens_exact = format_exact_count(totals.total_tokens);
        let cache_hit_text = totals
            .cache_hit_rate
            .map(format_percent)
            .unwrap_or_else(|| "—".to_owned());

        let mut title_row = row()
            .w_full()
            .gap(px(6.0))
            .min_w_0()
            .child(
                div()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("thread-ink"))
                    .child(t.tr("Turn usage", "本轮用量")),
            )
            .when(multi_model, |el| {
                let count = pop.usage.models.len();
                let label = if t.zh {
                    format!("{count} 个模型")
                } else {
                    format!("{count} models")
                };
                el.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(t.c("thread-muted"))
                        .child(SharedString::from(label)),
                )
            });

        let mut total_cost_el = div()
            .id("turn-usage-total-cost")
            .ml_auto()
            .flex_shrink_0()
            .text_size(px(if has_cost { t.ui } else { 12.0 }))
            .font_weight(if has_cost {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::MEDIUM
            })
            .text_color(if has_cost {
                t.c("thread-ink")
            } else {
                t.c("thread-muted")
            })
            .child(SharedString::from(total_cost_text));
        if let Some(tip) = total_cost_tip {
            total_cost_el = total_cost_el
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx));
        }
        title_row = title_row.child(total_cost_el);

        let summary_row = row()
            .w_full()
            .gap(px(8.0))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.0))
                    .px(px(8.0))
                    .py(px(6.0))
                    .rounded(px(7.0))
                    .bg(t.c("bg-subtle"))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .line_height(px(15.0))
                            .text_color(t.c("thread-muted"))
                            .child(t.tr("Total tokens", "总 Token")),
                    )
                    .child(
                        div()
                            .id("turn-usage-total-tokens")
                            .text_size(px(t.ui))
                            .line_height(px(18.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("thread-ink"))
                            .tooltip(move |window, cx| {
                                Tooltip::new(total_tokens_exact.clone()).build(window, cx)
                            })
                            .child(SharedString::from(total_tokens_short)),
                    ),
            )
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.0))
                    .px(px(8.0))
                    .py(px(6.0))
                    .rounded(px(7.0))
                    .bg(t.c("bg-subtle"))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .line_height(px(15.0))
                            .text_color(t.c("thread-muted"))
                            .child(t.tr("Cache hit", "缓存命中率")),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui))
                            .line_height(px(18.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("thread-ink"))
                            .child(SharedString::from(cache_hit_text)),
                    ),
            );

        let head = col()
            .w_full()
            .gap(px(8.0))
            .px(px(12.0))
            .pt(px(12.0))
            .pb(px(10.0))
            .border_b(px(0.5))
            .border_color(t.c("border-subtle"))
            .child(title_row)
            .child(summary_row);

        let mut models_box = col()
            .id("turn-usage-models-list")
            .w_full()
            .max_h(px(280.0))
            .overflow_y_scroll()
            .px(px(12.0))
            .py(px(10.0))
            .gap(px(8.0));

        for (idx, model) in pop.usage.models.iter().enumerate() {
            let hit_rate = model_cache_hit_rate(model);
            let model_total = model_total_tokens(model);
            let known_name = !model.model.trim().is_empty();
            let model_label = if known_name {
                model.model.clone()
            } else {
                t.tr("Unknown model", "未知模型").to_owned()
            };
            let model_has_cost = model.cost_usd.is_some();
            let model_cost_text = match model.cost_usd {
                Some(c) => format_displayed_cost(c, subscription, false),
                None => t.tr("No price", "无价格").to_owned(),
            };
            let model_cost_tip = match model.cost_usd {
                Some(c) => format_displayed_cost(c, subscription, true),
                None => format_exact_count(model_total),
            };
            let base_id = (idx as u64) * 8;

            let mut model_name_el = div()
                .id(("tu-model-name", idx as u64))
                .flex_1()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .text_size(px(if known_name { 11.5 } else { 12.0 }))
                .text_color(if known_name {
                    t.c("thread-ink")
                } else {
                    t.c("thread-muted")
                })
                .when(known_name, |el| el.font_family(code_font))
                .child(SharedString::from(model_label));
            if known_name {
                let full_name = model.model.clone();
                model_name_el = model_name_el
                    .tooltip(move |window, cx| Tooltip::new(full_name.clone()).build(window, cx));
            }

            let model_head = row()
                .w_full()
                .justify_between()
                .gap(px(8.0))
                .min_w_0()
                .child(model_name_el)
                .child(
                    div()
                        .id(("tu-model-cost", idx as u64))
                        .flex_shrink_0()
                        .text_size(px(if model_has_cost { 12.0 } else { 11.5 }))
                        .font_weight(if model_has_cost {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if model_has_cost {
                            t.c("thread-ink")
                        } else {
                            t.c("thread-muted")
                        })
                        .tooltip(move |window, cx| {
                            Tooltip::new(model_cost_tip.clone()).build(window, cx)
                        })
                        .child(SharedString::from(model_cost_text)),
                );

            let mut rows = col()
                .w_full()
                .gap(px(3.0))
                .child(render_token_row(
                    ("tu-in", base_id),
                    t.tr("Input", "输入"),
                    model.input,
                    unit,
                    t,
                ))
                .child(render_token_row(
                    ("tu-out", base_id + 1),
                    t.tr("Output", "输出"),
                    model.output,
                    unit,
                    t,
                ));
            if let Some(reasoning) = model.reasoning
                && reasoning > 0
            {
                rows = rows.child(render_token_row(
                    ("tu-reason", base_id + 2),
                    t.tr("Reasoning", "推理"),
                    reasoning,
                    unit,
                    t,
                ));
            }
            rows = rows
                .child(render_token_row(
                    ("tu-cr", base_id + 3),
                    t.tr("Cache read", "缓存读取"),
                    model.cache_read,
                    unit,
                    t,
                ))
                .child(render_token_row(
                    ("tu-cw", base_id + 4),
                    t.tr("Cache write", "缓存写入"),
                    model.cache_write,
                    unit,
                    t,
                ))
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .gap(px(12.0))
                        .text_size(px(12.0))
                        .line_height(px(17.0))
                        .child(
                            div()
                                .text_color(t.c("thread-muted"))
                                .child(t.tr("Cache hit rate", "缓存命中率")),
                        )
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("thread-ink"))
                                .child(SharedString::from(
                                    hit_rate
                                        .map(format_percent)
                                        .unwrap_or_else(|| "—".to_owned()),
                                )),
                        ),
                );

            let section = col()
                .w_full()
                .gap(px(6.0))
                .when(idx > 0, |el| {
                    el.pt(px(8.0))
                        .border_t(px(0.5))
                        .border_color(t.c("border-subtle"))
                })
                .child(model_head)
                .child(rows);
            models_box = models_box.child(section);
        }

        let show_sub_note = subscription && has_cost;
        let show_partial_note = pop.usage.partial_cost;
        let show_unpriced_note = !has_cost;
        let has_foot = show_sub_note || show_partial_note || show_unpriced_note;

        let mut panel = col()
            .id("turn-usage-popover")
            .w(px(328.0))
            .max_w(px(360.0))
            .overflow_hidden()
            .rounded(px(10.0))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                if this.thread.turn_usage_popover.take().is_some() {
                    cx.notify();
                }
            }))
            .child(head)
            .child(models_box);

        if has_foot {
            let mut foot = col()
                .w_full()
                .gap(px(4.0))
                .px(px(12.0))
                .pt(px(8.0))
                .pb(px(10.0))
                .border_t(px(0.5))
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-subtle"));
            if show_sub_note {
                foot = foot.child(render_note(
                    t.tr(
                        "Estimate at API prices, not a charge on your subscription.",
                        "按 API 价格估算，非实际扣费。",
                    ),
                    t,
                ));
            }
            if show_partial_note {
                foot = foot.child(render_note(
                    t.tr(
                        "Excludes models without API pricing.",
                        "未计入暂无 API 价格的模型。",
                    ),
                    t,
                ));
            }
            if show_unpriced_note {
                foot = foot.child(render_note(
                    t.tr(
                        "No API pricing is available for the model used in this turn.",
                        "本轮所用模型暂无可用的 API 价格。",
                    ),
                    t,
                ));
            }
            panel = panel.child(foot);
        }

        let card = with_shadows(panel, float_shadows(t));
        Some(
            deferred(
                anchored()
                    .position(pop.pos)
                    .anchor(Anchor::BottomLeft)
                    .snap_to_window_with_margin(px(8.0))
                    .child(card),
            )
            .with_priority(105)
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_model(
        model: &str,
        input: u64,
        output: u64,
        reasoning: Option<u64>,
        cache_read: u64,
        cache_write: u64,
        cost_usd: Option<f64>,
    ) -> TurnModelUsage {
        TurnModelUsage {
            model: model.into(),
            input,
            output,
            reasoning,
            cache_read,
            cache_write,
            cost_usd,
        }
    }

    #[test]
    fn turn_duration_and_stop_reason_formatting_match_upstream() {
        assert_eq!(format_turn_duration(0.0, false), None);
        assert_eq!(format_turn_duration(-5.0, false), None);
        assert_eq!(format_turn_duration(f64::NAN, false), None);
        assert_eq!(format_turn_duration(420.0, false).as_deref(), Some("< 1s"));
        assert_eq!(format_turn_duration(420.0, true).as_deref(), Some("< 1 秒"));
        assert_eq!(format_turn_duration(3_200.0, false).as_deref(), Some("3s"));
        assert_eq!(format_turn_duration(60_000.0, false).as_deref(), Some("1m"));
        assert_eq!(
            format_turn_duration(72_000.0, false).as_deref(),
            Some("1m 12s")
        );
        assert_eq!(
            format_turn_duration(72_000.0, true).as_deref(),
            Some("1 分 12 秒")
        );
        assert_eq!(
            format_turn_duration(3_600_000.0, false).as_deref(),
            Some("1h")
        );
        assert_eq!(
            format_turn_duration(3_840_000.0, false).as_deref(),
            Some("1h 4m")
        );

        assert_eq!(
            turn_end_tag_text("cancelled", 500.0, false).as_deref(),
            Some("Cancelled")
        );
        assert_eq!(
            turn_end_tag_text("cancelled", 12_000.0, false).as_deref(),
            Some("Cancelled · 12s")
        );
        assert_eq!(
            turn_end_tag_text("max_tokens", 5_000.0, true).as_deref(),
            Some("已达到 token 上限而停止 · 5 秒")
        );
        assert_eq!(
            turn_end_tag_text("refusal", 200.0, false).as_deref(),
            Some("Declined")
        );
    }

    #[test]
    fn displayed_cost_and_usage_summary_match_upstream_precision() {
        assert_eq!(format_displayed_cost(0.0, false, false), "$0.00");
        assert_eq!(format_displayed_cost(0.00005, false, false), "<$0.0001");
        assert_eq!(format_displayed_cost(0.0042, false, false), "$0.0042");
        assert_eq!(format_displayed_cost(0.042, false, false), "$0.042");
        assert_eq!(format_displayed_cost(0.042, true, false), "~$0.042");
        assert_eq!(format_displayed_cost(1.25, false, false), "$1.25");
        assert_eq!(format_displayed_cost(1234.4, false, false), "$1,234");
        assert_eq!(format_displayed_cost(0.04238, false, true), "$0.04238");
        assert_eq!(format_displayed_cost(0.000004, true, true), "~<$0.00001");

        let usage = TurnUsage {
            models: vec![
                sample_model(
                    "claude-sonnet-4-6",
                    1000,
                    500,
                    Some(200),
                    9000,
                    0,
                    Some(0.042),
                ),
                sample_model("claude-haiku-4-5", 200, 100, None, 800, 0, None),
            ],
            cost_usd: Some(0.042),
            partial_cost: true,
            subscription: Some(true),
        };
        let totals = summarize_turn_usage(&usage);
        assert_eq!(totals.total_tokens, 11_800);
        assert_eq!(
            format_percent(totals.cache_hit_rate.expect("hit rate")),
            "89.1%"
        );

        let summary = turn_cost_summary(
            &usage,
            true,
            false,
            TokenUnit::Compact,
            TurnUsageDisplay::Cost,
        )
        .expect("summary");
        assert_eq!(summary.text, "~$0.042");
        assert!(summary.title.contains("~$0.042"));
        assert!(summary.title.contains("subscription"));

        let tokens = turn_cost_summary(
            &usage,
            true,
            false,
            TokenUnit::Kmb,
            TurnUsageDisplay::Tokens,
        )
        .unwrap();
        assert_eq!(tokens.text, "11.8K tokens");
        assert_eq!(tokens.title, format!("11,800 · {}", summary.title));
        let both = turn_cost_summary(
            &usage,
            false,
            true,
            TokenUnit::Compact,
            TurnUsageDisplay::Both,
        )
        .unwrap();
        assert_eq!(both.text, "1.2万 token · $0.042");
        assert_eq!(both.title, "11,800 · $0.042");

        let unpriced = TurnUsage {
            models: vec![sample_model("local-model", 1200, 300, None, 0, 0, None)],
            cost_usd: None,
            partial_cost: false,
            subscription: Some(false),
        };
        let unpriced_summary = turn_cost_summary(
            &unpriced,
            false,
            false,
            TokenUnit::Kmb,
            TurnUsageDisplay::Both,
        )
        .expect("unpriced summary");
        assert_eq!(unpriced_summary.text, "1.5K tokens");
        assert!(unpriced_summary.title.contains("1,500"));
        assert!(unpriced_summary.title.contains("No price"));
    }

    #[test]
    fn sent_time_uses_sentence_case_and_localized_dates() {
        let now = 1_700_000_000_000;
        assert_eq!(format_sent_at(now - 59_999, now, false), "just now");
        assert_eq!(format_sent_at(now - DAY_MS, now, false), "yesterday");
        assert_eq!(format_sent_at(now - 3 * DAY_MS, now, true), "3 天前");
        let older = now - WEEK_MS;
        assert_eq!(
            format_sent_at(older, now, false),
            format!("on {}", format_month_day(older, false))
        );
        assert_eq!(
            format_sent_at(older, now, true),
            format_month_day(older, true)
        );
    }

    #[test]
    fn relative_came_at_formats_recent_and_older_timestamps() {
        let now = 1_700_000_000_000_i64;
        assert_eq!(format_came_at(now - 5_000, now, false), "Just now");
        assert_eq!(format_came_at(now - 5_000, now, true), "刚刚");
        assert_eq!(
            format_came_at(now - 12 * MINUTE_MS, now, false),
            "12 min ago"
        );
        assert_eq!(format_came_at(now - 2 * HOUR_MS, now, true), "2 小时前");
        assert_eq!(format_came_at(now - 30 * HOUR_MS, now, false), "Yesterday");
        assert_eq!(format_came_at(now - 3 * DAY_MS, now, false), "3 days ago");
    }
}
