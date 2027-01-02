//! The context, request totals and plan come from different host readings. Never
//! infer counts from percentages or show another model's quota on the tray.

use std::{
    borrow::Cow,
    cell::Cell,
    cmp::Reverse,
    f32::consts::{FRAC_PI_2, TAU},
    time::Instant,
};

use super::{
    ComposerMenu, agent_mark_color, inset_ring,
    tray::{Fold, MeterWidths},
};
use crate::{
    Page, Workbench,
    pages::kit::stroke_arc_path,
    session::{
        ContextCategory, ContextItem, ContextReport, LastRequest, PlanLimit, Session, TokenTotals,
        UsageCost, UsagePlan,
    },
    settings::TokenUnit,
    sidebar::plan_ring::{limits_for_model, to_session_plan_limits},
    ui::{Theme, col, icon, motion::Tween, row, test_target},
    usage_live::PlanCard,
};
use gpui::{
    Anchor, Context, Div, FontWeight, Hsla, LineCap, MouseButton, MouseDownEvent, PathBuilder,
    Role, SharedString, canvas, div, linear_color_stop, linear_gradient, point, prelude::*, px,
    relative,
};
use gpui_component::tooltip::Tooltip;
use time::{OffsetDateTime, UtcOffset};

#[derive(Default)]
pub(super) struct State {
    pub(super) show_details: bool,
    remaining: bool,
    opened: Option<String>,
    hot: Option<usize>,
}

#[derive(Clone, Copy)]
struct ContextMeter {
    percent: u8,
    tokens: Option<(u64, u64)>,
}

impl ContextMeter {
    fn for_session(session: &Session, enabled: bool) -> Option<Self> {
        if !enabled {
            return None;
        }
        let info = &session.host_info;
        Some(Self {
            percent: session.context_percent?,
            tokens: info
                .context_used
                .zip(info.context_size.filter(|&size| size > 0)),
        })
    }

    fn share(self) -> f32 {
        self.tokens
            .map_or(self.percent.min(100) as f32 / 100., |(used, size)| {
                used.min(size) as f32 / size as f32
            })
    }

    fn tone(self) -> &'static str {
        // usageTone uses the rounded number next to the ring.
        match self.percent {
            95.. => "danger",
            80.. => "warning",
            _ => "text-secondary",
        }
    }

    fn ink(self, t: Theme) -> Hsla {
        if self.percent >= 80 {
            t.c(self.tone())
        } else {
            t.c("shell-ink").opacity(0.62)
        }
    }

    fn token_label(self) -> Option<String> {
        self.tokens.map(|(used, size)| format!("{used} / {size}"))
    }

    fn summary(self, t: Theme) -> String {
        let pct = self.percent;
        let mut label = if t.zh {
            format!("上下文已使用 {pct}%")
        } else {
            format!("{pct}% of context used")
        };
        if let Some(counts) = self.token_label() {
            label.push_str(&format!(" · {counts} tokens"));
        }
        label
    }

    fn ring(self, t: Theme) -> impl IntoElement {
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let track = t.c("shell-ink").opacity(0.15);
                for (sweep, color) in [(TAU, track), (TAU * self.share(), self.ink(t))] {
                    if let Some(path) = stroke_arc_path(
                        bounds.center(),
                        5.75,
                        -FRAC_PI_2,
                        sweep,
                        2.,
                        LineCap::Round,
                    ) {
                        window.paint_path(path, color);
                    }
                }
            },
        )
        .size(px(14.))
        .flex_shrink_0()
    }
}

// Local native sessions receive plan updates separately from their thread frames.
pub(super) fn plan_for_session<'a>(
    session: &'a Session,
    local_cards: Option<&[PlanCard]>,
) -> Option<Cow<'a, UsagePlan>> {
    if let Some(plan) = &session.host_info.plan {
        return Some(Cow::Borrowed(plan));
    }
    let cards = local_cards?;
    let agent = session.live.agent_id.as_str();
    let model = session.active_model_name();
    let route = session.host_info.model.as_deref().or(model);
    if session.is_draft()
        || agent.is_empty()
        || route.is_some_and(|m| m.starts_with("kettu-provider:"))
    {
        return None;
    }
    let provider = route.and_then(|m| m.split_once('/')).map(|(id, _)| id);
    let card = cards.iter().find(|card| {
        card.agent_id == agent
            && (card.card_key() == agent
                || card
                    .card_key()
                    .split_once(':')
                    .is_some_and(|(id, source)| id == agent && Some(source) == provider))
    })?;
    let holding = limits_for_model(&card.limits, model);
    if holding.is_empty() {
        return None;
    }
    Some(Cow::Owned(UsagePlan {
        label: card.tier.clone(),
        limits: to_session_plan_limits(card, |limit| {
            holding.iter().any(|m| std::ptr::eq(*m, limit))
        }),
    }))
}

#[derive(Clone, Copy)]
pub(super) struct Tray<'a> {
    session: &'a Session,
    context: Option<ContextMeter>,
    plan: Option<&'a UsagePlan>,
    quota: Option<&'a PlanLimit>,
    now: i64,
}

impl<'a> Tray<'a> {
    pub(super) fn for_session(
        session: &'a Session,
        indicators: [bool; 5],
        plan: Option<&'a UsagePlan>,
    ) -> Option<Self> {
        let now = (OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64;
        let context = ContextMeter::for_session(session, indicators[0]);
        let quota = plan
            .filter(|_| indicators[1] || indicators[2])
            .and_then(|plan| active_quota(&plan.limits, now))
            .filter(|limit| limit.used_percent.is_some());
        (context.is_some() || quota.is_some()).then_some(Self {
            session,
            context,
            plan,
            quota,
            now,
        })
    }

    fn stale(self) -> bool {
        self.session
            .host_info
            .context
            .as_ref()
            .is_some_and(|r| r.error)
    }

    fn percent_label(self, meter: ContextMeter) -> String {
        format!("{}{}%", if self.stale() { "≈" } else { "" }, meter.percent)
    }

    pub(super) fn widths(
        self,
        state: &State,
        t: Theme,
        measure: impl Fn(&str) -> f32,
    ) -> MeterWidths {
        let mut widths = MeterWidths::default();
        if let Some(meter) = self.context {
            widths.context = 4. + measure(&self.percent_label(meter));
            widths.context_alert = meter.percent >= 80;
        }
        if let Some(limit) = self.quota
            && let Some(shown) = shown_percent(limit, state.remaining)
        {
            widths.quota = measure(&format!("{shown}%"));
            widths.quota_alert = limit.state == "reached"
                || limit.used_percent.is_some_and(|pct| pct.round() >= 80.);
            widths.quota_details = 20. + 8. + measure(&window_name(limit, true, t)).min(78.);
            if limit.state == "reached"
                && let Some(reset) = limit
                    .resets_at
                    .and_then(|at| reset_label(at, self.now, t.zh))
            {
                widths.quota_details += 4. + measure(&reset);
            }
        }
        widths
    }
}

// Like activeModelLimit, an exhausted window wins until the last blocking
// reset. Otherwise show the most used window, breaking ties by earliest reset.
fn active_quota(limits: &[PlanLimit], now: i64) -> Option<&PlanLimit> {
    limits
        .iter()
        .filter(|l| l.holding && l.resets_at.is_none_or(|at| at > now))
        .max_by(|a, b| {
            let a_reset = a.resets_at.unwrap_or(i64::MAX);
            let b_reset = b.resets_at.unwrap_or(i64::MAX);
            let a_blocked = a.state == "reached";
            let b_blocked = b.state == "reached";
            a_blocked.cmp(&b_blocked).then_with(|| {
                if a_blocked {
                    a_reset.cmp(&b_reset)
                } else {
                    a.used_percent
                        .unwrap_or(-1.)
                        .total_cmp(&b.used_percent.unwrap_or(-1.))
                        .then(b_reset.cmp(&a_reset))
                }
            })
        })
}

fn shown_percent(limit: &PlanLimit, remaining: bool) -> Option<u64> {
    let used = limit.used_percent?.round() as u64;
    Some(if remaining {
        100_u64.saturating_sub(used)
    } else {
        used
    })
}

pub(crate) fn token_count(n: u64, zh: bool, unit: TokenUnit) -> String {
    if unit == TokenUnit::Exact {
        let mut out = n.to_string();
        for pos in (1..out.len()).rev().skip(2).step_by(3) {
            out.insert(pos, ',');
        }
        return out;
    }
    let units: &[(u64, &str)] = if zh && unit != TokenUnit::Kmb {
        &[
            (1_000_000_000_000, "万亿"),
            (100_000_000, "亿"),
            (10_000, "万"),
        ]
    } else {
        &[
            (1_000_000_000_000, "T"),
            (1_000_000_000, "B"),
            (1_000_000, "M"),
            (1_000, "K"),
        ]
    };
    if let Some(&(base, suffix)) = units.iter().find(|(base, _)| n >= *base) {
        let rounded = format!("{:.1}", n as f64 / base as f64);
        format!("{}{suffix}", rounded.trim_end_matches(".0"))
    } else {
        n.to_string()
    }
}

pub(crate) fn cost_text(cost: &UsageCost, t: Theme) -> String {
    let prefix = match cost.currency.as_str() {
        "USD" => t.tr("$", "US$").to_owned(),
        "EUR" => "€".to_owned(),
        "GBP" => "£".to_owned(),
        "CNY" => t.tr("CN¥", "¥").to_owned(),
        currency => format!("{currency} "),
    };
    let price = if cost.amount > 0. && cost.amount < 0.01 {
        format!("<{prefix}0.01")
    } else {
        format!("{prefix}{:.2}", cost.amount)
    };
    // The agent can report a precise amount smaller than one displayed cent.
    let approx = if cost.estimated || (cost.amount * 100.).fract().abs() > 1e-9 {
        "≈ "
    } else {
        ""
    };
    let partial = if cost.partial {
        t.tr(" (partial)", "（部分）")
    } else {
        ""
    };
    format!("{approx}{price}{partial}")
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Figures {
    total: Option<u64>,
    input: Option<u64>,
    output: Option<u64>,
    hit: Option<u64>,
}

impl Figures {
    // Both input columns include cache writes and cache hits. Reasoning is
    // already counted in output, so it only appears in the raw breakdown.
    fn new(input: Option<u64>, output: Option<u64>, read: Option<u64>, write: Option<u64>) -> Self {
        let input = input.map(|n| {
            n.saturating_add(read.unwrap_or(0))
                .saturating_add(write.unwrap_or(0))
        });
        let hit = read
            .zip(input.filter(|&n| n > 0))
            .map(|(read, n)| (read as f64 * 100. / n as f64).round() as u64);
        Self {
            total: None,
            input,
            output,
            hit,
        }
    }

    fn session(tokens: &TokenTotals) -> Self {
        Self {
            total: Some(tokens.total),
            ..Self::new(
                Some(tokens.input),
                Some(tokens.output),
                tokens.cache_read,
                tokens.cache_write,
            )
        }
    }

    fn last(request: &LastRequest) -> Self {
        let mut figures = Self::new(
            request.input,
            request.output,
            request.cache_read,
            request.cache_write,
        );
        figures.total = figures
            .input
            .zip(figures.output)
            .map(|(input, output)| input.saturating_add(output));
        figures
    }
}

fn local_timestamp(ms: i64) -> Option<String> {
    let instant = OffsetDateTime::from_unix_timestamp_nanos(ms as i128 * 1_000_000).ok()?;
    let offset = UtcOffset::local_offset_at(instant).ok()?;
    let local = instant.to_offset(offset);
    Some(format!(
        "{}-{:02}-{:02} {:02}:{:02}:{:02}",
        local.year(),
        local.month() as u8,
        local.day(),
        local.hour(),
        local.minute(),
        local.second()
    ))
}

fn reset_label(at: i64, now: i64, zh: bool) -> Option<String> {
    let left = at.saturating_sub(now);
    if left <= 0 {
        return None;
    }
    let minutes = (left / 60_000).max(1);
    let hours = minutes / 60;
    let days = hours / 24;
    let (d, h, m) = if zh {
        (" 天", " 小时", " 分")
    } else {
        ("d", "h", "m")
    };
    let text = match (days, hours % 24, minutes % 60) {
        (0, 0, min) if zh => format!("{min} 分钟"),
        (0, 0, min) => format!("{min}{m}"),
        (0, hr, 0) => format!("{hr}{h}"),
        (0, hr, min) => format!("{hr}{h} {min}{m}"),
        (day, 0, _) => format!("{day}{d}"),
        (day, hr, _) => format!("{day}{d} {hr}{h}"),
    };
    Some(text)
}

fn window_name(limit: &PlanLimit, short: bool, t: Theme) -> String {
    let kind = limit.kind.as_deref().unwrap_or_default();
    let (long, compact) = match kind {
        "five_hour" => (t.tr("5-hour", "5 小时"), t.tr("5h", "5 小时")),
        "seven_day" => (t.tr("Weekly", "每周"), t.tr("7d", "7 天")),
        "daily" => (t.tr("Daily", "每日"), t.tr("1d", "1 天")),
        "monthly" => (t.tr("Monthly", "每月"), t.tr("30d", "30 天")),
        "annual" => (t.tr("Annual", "每年"), t.tr("1y", "1 年")),
        "minutes" | "hours" | "days" if limit.count.is_some() => {
            let suffix = match kind {
                "minutes" => t.tr(if short { "m" } else { "-minute" }, " 分钟"),
                "hours" => t.tr(if short { "h" } else { "-hour" }, " 小时"),
                _ => t.tr(if short { "d" } else { "-day" }, " 天"),
            };
            return format!("{}{suffix}", limit.count.unwrap_or_default());
        }
        "overage" => (t.tr("Extra usage", "额外用量"), t.tr("Extra", "额外")),
        "budget" => (t.tr("Monthly budget", "每月预算"), t.tr("Budget", "预算")),
        "tokens" => (t.tr("Tokens", "Token 用量"), t.tr("Tokens", "Token")),
        "auto" => return t.tr("Auto", "自动").into(),
        "other_models" => return t.tr("Other models", "其他模型").into(),
        "on_demand" => return t.tr("On-demand", "按需").into(),
        "tool_calls" => return t.tr("Tool calls", "工具调用").into(),
        "usage" => return t.tr("Usage", "用量").into(),
        "unlimited" => return t.tr("Unlimited", "无限制").into(),
        _ => return limit.label.clone(),
    };
    if short {
        compact.to_owned()
    } else {
        long.to_owned()
    }
}

fn window_minutes(limit: &PlanLimit) -> u64 {
    let count = limit.count.unwrap_or(1);
    match limit.kind.as_deref() {
        Some("minutes") => count,
        Some("hours") => count.saturating_mul(60),
        Some("days") => count.saturating_mul(1_440),
        Some("five_hour") => 300,
        Some("daily") => 1_440,
        Some("seven_day") => 7 * 1_440,
        Some("monthly") => 30 * 1_440,
        Some("annual") => 365 * 1_440,
        _ => 0,
    }
}

#[derive(Debug, PartialEq)]
enum Pool<'a> {
    Base,
    Named(Option<&'a str>, Option<&'a str>),
    PerModel(&'a str),
}

struct Group<'a> {
    pool: Pool<'a>,
    limits: Vec<&'a PlanLimit>,
    current: bool,
}

// A model with several independent windows gets its own group. Single-model
// windows of equal duration can share a row underneath the unscoped limits.
fn groups(limits: &[PlanLimit]) -> Vec<Group<'_>> {
    let mut groups: Vec<Group<'_>> = Vec::new();
    let has_base = limits
        .iter()
        .any(|l| l.provider.is_none() && l.scope.is_none());
    for limit in limits {
        let pool = match (
            limit.provider.as_deref(),
            limit.scope.as_deref(),
            limit.kind.as_deref(),
        ) {
            (None, None, _) => Pool::Base,
            (None, Some(scope), Some(kind))
                if has_base
                    && limits
                        .iter()
                        .filter(|l| l.provider.is_none() && l.scope.as_deref() == Some(scope))
                        .count()
                        == 1 =>
            {
                Pool::PerModel(kind)
            }
            (provider, scope, _) => Pool::Named(provider, scope),
        };
        if let Some(group) = groups.iter_mut().find(|g| g.pool == pool) {
            group.limits.push(limit);
        } else {
            groups.push(Group {
                pool,
                limits: vec![limit],
                current: false,
            });
        }
    }
    let mark = groups.len() > 1 && limits.iter().any(|l| !l.holding);
    for group in &mut groups {
        group.limits.sort_by_key(|l| Reverse(window_minutes(l)));
        group.current = mark && group.limits.iter().all(|l| l.holding);
    }
    groups.sort_by_key(|g| !g.current);
    groups
}

impl Group<'_> {
    fn heading(&self, standalone: bool, t: Theme) -> Option<String> {
        match self.pool {
            Pool::Base if standalone => None,
            Pool::Base => Some(t.tr("All models", "全部模型").to_owned()),
            Pool::Named(provider, scope) => Some(
                [provider, scope]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" · "),
            ),
            Pool::PerModel("seven_day") => Some(t.tr("Model weekly", "单模型每周").to_owned()),
            Pool::PerModel(_) => Some(format!(
                "{} · {}",
                t.tr("Model", "单模型"),
                window_name(self.limits[0], false, t)
            )),
        }
    }
}

fn tier(limit: &PlanLimit) -> &'static str {
    let used = limit.used_percent.unwrap_or(0.).round();
    if limit.state == "reached" || used >= 90. {
        "plan-wave-crit"
    } else if used >= 70. {
        "plan-wave-warn"
    } else if used >= 50. {
        "plan-wave-mid"
    } else {
        "plan-wave-safe"
    }
}

fn wave_level(share: f32, width: f32) -> f32 {
    if share <= 0. {
        -12.
    } else if share >= 0.99 {
        width + 4.8
    } else {
        (share * width).max(12.).min(width - 4.)
    }
}

fn wave_phases(seed: f32, seconds: f32) -> (f32, f32) {
    // The two crests travel in opposite directions at independent speeds.
    (
        seed + TAU * (seconds % 5.4) / 5.4,
        seed * 1.7 + 1. - TAU * (seconds % 7.2) / 7.2,
    )
}

fn wave_edges(width: f32, height: f32, y: f32, level: f32, phases: (f32, f32)) -> (f32, f32, f32) {
    // GPUI's overflow mask is rectangular. Intersect both wave layers with
    // the 10px corner arcs before painting, including almost-full cards.
    let radius = 10_f32.min(width * 0.5).min(height * 0.5);
    let dy = (radius - y.min(height - y)).clamp(0., radius);
    let left = radius - (radius * radius - dy * dy).sqrt();
    let right = width - left;
    let front = level + 2.8 * (TAU * y / 40. + phases.0).cos();
    let back = level + 3.6 + 2.24 * (TAU * y / 58. + phases.1).cos();
    (left, front.clamp(left, right), back.clamp(left, right))
}

fn wave(share: f32, limit: &PlanLimit, key: &str, t: Theme) -> impl IntoElement + use<> {
    let tier = tier(limit);
    let color = t.c(tier);
    let alt = t.c(&format!("{tier}-alt"));
    let critical = tier == "plan-wave-crit";
    let (base, fill, back_fill, edge) = match (t.dark, critical) {
        (false, false) => (0.09, 0.21, 0.11, 0.36),
        (false, true) => (0.09, 0.27, 0.11, 0.48),
        (true, false) => (0.14, 0.30, 0.16, 0.52),
        (true, true) => (0.14, 0.36, 0.16, 0.62),
    };
    let hash = key
        .bytes()
        .fold(0u32, |h, b| (h ^ b as u32).wrapping_mul(2_654_435_761));
    let phase = hash as f32 / u32::MAX as f32 * TAU;
    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            let w = bounds.size.width.as_f32();
            let h = bounds.size.height.as_f32();
            if w <= 0. || h <= 0. || !bounds.intersects(&window.content_mask().bounds) {
                return;
            }
            let now = Instant::now();
            let target = wave_level(share, w);
            let state = window.use_keyed_state("water", cx, |_, _| {
                (now, Cell::new(Tween::new([target], now)))
            });
            let (start, tween) = state.read(cx);
            let mut motion = tween.get();
            let ([level], moving) =
                motion.sample([target], now, 320., [0.22, 1., 0.36, 1.], t.reduce_motion);
            tween.set(motion);
            let flowing = moving || (share > 0. && share < 0.99);
            if flowing && !t.reduce_motion {
                window.request_animation_frame();
            }
            if level <= -6. {
                return;
            }
            let phases = wave_phases(
                phase,
                if t.reduce_motion {
                    0.
                } else {
                    now.duration_since(*start).as_secs_f32()
                },
            );
            let steps = h.ceil() as usize;
            let mut front = PathBuilder::fill();
            let mut back = PathBuilder::fill();
            let mut stroke = PathBuilder::stroke(px(1.15));
            let pos = |x, y| point(bounds.left() + px(x), bounds.top() + px(y));
            let mut left_edge = Vec::with_capacity(steps + 1);
            for i in 0..=steps {
                let y = i as f32 / steps as f32 * h;
                let (left, x1, x2) = wave_edges(w, h, y, level, phases);
                left_edge.push(pos(left, y));
                if i == 0 {
                    front.move_to(pos(x1, y));
                    back.move_to(pos(x2, y));
                    stroke.move_to(pos(x1, y));
                } else {
                    front.line_to(pos(x1, y));
                    back.line_to(pos(x2, y));
                    stroke.line_to(pos(x1, y));
                }
            }
            for p in left_edge.into_iter().rev() {
                front.line_to(p);
                back.line_to(p);
            }
            back.close();
            front.close();
            if let Ok(path) = back.build() {
                window.paint_path(
                    path,
                    linear_gradient(
                        90.,
                        linear_color_stop(alt.opacity(0.), 0.7),
                        linear_color_stop(alt.opacity(back_fill), 1.),
                    ),
                );
            }
            if let Ok(path) = front.build() {
                window.paint_path(
                    path,
                    linear_gradient(
                        90.,
                        linear_color_stop(color.opacity(base), 0.),
                        linear_color_stop(color.opacity(fill), 1.),
                    ),
                );
            }
            if level > 0.
                && level < w
                && let Ok(path) = stroke.build()
            {
                window.paint_path(path, color.opacity(edge));
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

fn badge(text: String, agent: Option<&'static str>, t: Theme) -> Div {
    row()
        .min_w_0()
        .ml_auto()
        .h(px(20.))
        .px(px(6.))
        .gap(px(5.))
        .rounded(px(5.))
        .bg(t.c("composer-chip-hover"))
        .text_size(px(11.))
        .line_height(px(14.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("composer-text"))
        .when_some(agent, |d, mark| {
            d.child(icon(mark, 12., agent_mark_color(mark, t)))
        })
        .child(div().min_w_0().truncate().child(text))
}

fn section(t: Theme) -> Div {
    col()
        .flex_shrink_0()
        .px(px(14.))
        .border_t_1()
        .border_color(t.c("composer-line"))
}

fn label(text: &'static str, t: Theme) -> Div {
    div()
        .flex_shrink_0()
        .text_size(px(13.))
        .line_height(px(18.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("composer-ink"))
        .child(text)
}

fn quota_indicator(limit: &PlanLimit, shown: u64, wide: bool, now: i64, t: Theme) -> Div {
    let used = limit.used_percent.unwrap_or_default().round();
    let color = if used >= 95. || limit.state == "reached" {
        t.c("danger")
    } else if used >= 80. {
        t.c("warning")
    } else {
        t.c("shell-ink").opacity(0.54)
    };
    row()
        .gap(px(4.))
        .text_color(t.c("composer-muted"))
        .when(wide, |d| {
            d.child(
                div()
                    .w(px(20.))
                    .h(px(4.))
                    .rounded_full()
                    .bg(t.c("shell-ink").opacity(0.15))
                    .child(
                        div()
                            .h_full()
                            .rounded_full()
                            .bg(color)
                            .w(relative(shown.min(100) as f32 / 100.)),
                    ),
            )
        })
        .when(wide, |d| {
            d.child(
                div()
                    .max_w(px(78.))
                    .truncate()
                    .child(window_name(limit, true, t)),
            )
        })
        .child(
            div()
                .text_color(if used >= 80. || limit.state == "reached" {
                    color
                } else {
                    t.c("text-secondary")
                })
                .when(used >= 80. || limit.state == "reached", |d| {
                    d.font_weight(FontWeight::MEDIUM)
                })
                .child(format!("{shown}%")),
        )
        .when(wide && limit.state == "reached", |d| {
            d.when_some(
                limit.resets_at.and_then(|at| reset_label(at, now, t.zh)),
                |d, reset| d.child(reset),
            )
        })
}

impl Workbench {
    pub(crate) fn set_limit_display(&mut self, left: bool) {
        self.composer.usage.remaining = left;
        self.settings.usage_show_left = left;
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn usage_view(&self) -> Option<(bool, bool)> {
        (self.composer.open_menu == Some(ComposerMenu::Context)).then_some((
            self.composer.usage.show_details,
            self.composer.usage.remaining,
        ))
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn usage_highlight(&self) -> Option<usize> {
        self.composer.usage.hot
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn usage_category(&self) -> Option<&str> {
        if self.usage_view()?.0 {
            self.composer.usage.opened.as_deref()
        } else {
            None
        }
    }

    pub(super) fn render_context_meter(
        &self,
        tray: Tray<'_>,
        focused: bool,
        fold: Fold,
        width: f32,
        viewport_height: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let open = focused && self.composer.open_menu == Some(ComposerMenu::Context);
        let wash = t.c("composer-hover-fill").opacity(0.65);
        let remaining = self.composer.usage.remaining;
        let stale = tray.stale();
        let quota = tray
            .quota
            .and_then(|limit| Some((limit, shown_percent(limit, remaining)?)));
        let mut parts = Vec::new();
        if let Some((limit, shown)) = quota {
            let view = if remaining {
                t.tr("left", "剩余")
            } else {
                t.tr("used", "已用")
            };
            parts.push(format!("{} {view} {shown}%", window_name(limit, false, t)));
        }
        if let Some(meter) = tray.context {
            parts.push(meter.summary(t));
            if stale {
                parts.push(t.tr("Last reading", "上次读取的结果").to_owned());
            }
        }
        let summary = SharedString::new(parts.join(" · "));
        div()
            .relative()
            .flex_shrink_0()
            .child(
                row()
                    .when(focused, |row| test_target(row, "composer-context"))
                    .id("composer-tray-context")
                    .h(px(26. * t.ui_scale()))
                    .px(px(6.))
                    .gap(px(12.))
                    .text_size(px(12. * t.ui_scale()))
                    .line_height(px(16. * t.ui_scale()))
                    .rounded_full()
                    .when(open, |d| d.bg(wash))
                    .when(focused, |d| {
                        d.role(Role::Button)
                            .aria_label(summary.clone())
                            .aria_expanded(open)
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                            .cursor_pointer()
                            .hover(move |s| s.bg(wash))
                            .when(!open, |d| {
                                d.tooltip(move |window, cx| {
                                    Tooltip::new(summary.clone()).build(window, cx)
                                })
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.composer.usage.hot = None;
                                    this.composer.usage.opened = None;
                                    this.toggle_composer_menu(
                                        ComposerMenu::Context,
                                        ev.position,
                                        cx,
                                    );
                                }),
                            )
                            .on_click(cx.listener(|this, ev: &gpui::ClickEvent, _, cx| {
                                if !matches!(ev, gpui::ClickEvent::Mouse(_)) {
                                    cx.stop_propagation();
                                    this.composer.usage.hot = None;
                                    this.composer.usage.opened = None;
                                    this.toggle_composer_menu(
                                        ComposerMenu::Context,
                                        ev.position(),
                                        cx,
                                    );
                                }
                            }))
                    })
                    .when_some(quota.filter(|_| fold.quota), |d, (limit, shown)| {
                        d.child(quota_indicator(
                            limit,
                            shown,
                            fold.quota_details,
                            tray.now,
                            t,
                        ))
                    })
                    .when_some(tray.context, |d, meter| {
                        d.child(
                            row()
                                .gap(px(4.))
                                .child(meter.ring(t))
                                .when(fold.context, |d| {
                                    d.child(
                                        div()
                                            .text_color(t.c(meter.tone()))
                                            .when(meter.percent >= 80, |d| {
                                                d.font_weight(FontWeight::MEDIUM)
                                            })
                                            .child(tray.percent_label(meter)),
                                    )
                                }),
                        )
                    }),
            )
            .when(open, |d| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .child(self.render_context_popover(tray, width, viewport_height, cx)),
                )
            })
    }

    fn render_context_popover(
        &self,
        tray: Tray<'_>,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = self.theme;
        let info = &tray.session.host_info;
        let pop_width = (width - 16.).clamp(184., 320.);
        let context = ContextMeter::for_session(tray.session, true);
        let usage = info.usage.as_ref();
        let totals = usage.and_then(|u| u.tokens.as_ref());
        let cost = usage.and_then(|u| u.cost.as_ref());
        let last = usage.and_then(|u| u.last_request.as_ref());
        let mut body = col()
            .id("composer-usage-scroll")
            .w_full()
            .max_h(px((height - 96.).max(80.)))
            .overflow_y_scroll()
            .text_color(t.c("composer-text"))
            .text_size(px(12.))
            .line_height(px(16.));
        if let Some(meter) = context {
            body = body.child(self.context_section(tray.session, meter, cx));
        }
        if totals.is_some() || cost.is_some() || last.is_some() {
            let mut stats = section(t).py(px(8.)).gap(px(6.));
            if totals.is_some() || cost.is_some() {
                let tooltip = totals.map(|tokens| {
                    [
                        (t.tr("Input", "输入"), Some(tokens.input)),
                        (t.tr("Output", "输出"), Some(tokens.output)),
                        (t.tr("Reasoning", "推理"), tokens.thought),
                        (t.tr("Cache read", "缓存读取"), tokens.cache_read),
                        (t.tr("Cache write", "缓存写入"), tokens.cache_write),
                    ]
                    .into_iter()
                    .filter_map(|(name, n)| n.map(|n| format!("{name}  {n}")))
                    .collect::<Vec<_>>()
                    .join("\n")
                });
                stats = stats.child(self.usage_block(
                    "composer-session-totals",
                    t.tr("This session", "本会话"),
                    totals.map(Figures::session).unwrap_or_default(),
                    cost.map(|c| cost_text(c, t)),
                    tooltip,
                ));
            }
            if let Some(req) = last {
                let mut tooltip = local_timestamp(req.at).into_iter().collect::<Vec<_>>();
                if let Some(ms) = req.ms {
                    tooltip.push(format!("{ms} ms"));
                }
                let status = (req.output.is_none() && tray.session.running)
                    .then(|| t.tr("Running", "进行中").to_owned());
                stats = stats.child(self.usage_block(
                    "composer-last-request",
                    t.tr("Last request", "上次请求"),
                    Figures::last(req),
                    status,
                    Some(tooltip.join(" · ")),
                ));
            }
            body = body.child(stats);
        }
        if last.is_some() || self.host.is_none() {
            let hosted = self.host.is_some();
            let (id, title) = if hosted {
                ("composer-requests", t.tr("Every request", "每次请求"))
            } else {
                (
                    "composer-open-usage",
                    t.tr("Open usage preview", "查看用量预览"),
                )
            };
            body = body.child(
                test_target(row(), id)
                    .id(id)
                    .flex_shrink_0()
                    .px(px(14.))
                    .h(px(32.))
                    .gap(px(7.))
                    .border_t_1()
                    .border_color(t.c("composer-line"))
                    .text_size(px(12.5))
                    .text_color(t.c("composer-ink"))
                    .role(Role::Button)
                    .aria_label(title)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("composer-chip-hover")))
                    .child(icon("Activity01Icon", 14., t.c("composer-ink")))
                    .child(title)
                    .child(div().ml_auto().child(icon(
                        "ArrowRight01Icon",
                        13.,
                        t.c("composer-muted"),
                    )))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.composer.open_menu = None;
                        if hosted {
                            this.open_request_panel(window, cx);
                        } else {
                            this.navigate(Page::Usage, window, cx);
                        }
                        cx.notify();
                    })),
            );
        }
        if let Some(plan) = tray.plan.filter(|p| !p.limits.is_empty()) {
            body = body.child(self.plan_section(plan, tray.now, pop_width, cx));
        }
        self.render_popup_surface(
            ComposerMenu::Context,
            "composer-menu-context",
            Anchor::BottomRight,
            pop_width,
            col().overflow_hidden().child(body),
            cx,
        )
    }

    fn usage_block(
        &self,
        id: &'static str,
        title: &'static str,
        figures: Figures,
        extra: Option<String>,
        tooltip: Option<String>,
    ) -> impl IntoElement {
        let t = self.theme;
        let count = |n| token_count(n, t.zh, self.settings.usage_token_unit);
        let total = [figures.total.map(|n| format!("{} tokens", count(n))), extra]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
        let upper = row()
            .flex_wrap()
            .gap_x(px(6.))
            .line_height(px(18.))
            .text_size(px(12.5))
            .child(div().text_color(t.c("composer-ink")).child(title))
            .child(div().ml_auto().font_weight(FontWeight::MEDIUM).child(total));
        let values = [
            (t.tr("Input", "输入"), figures.input.map(count)),
            (t.tr("Output", "输出"), figures.output.map(count)),
            (
                t.tr("Cache hit", "缓存命中"),
                figures.hit.map(|n| format!("{n}%")),
            ),
        ];
        let mut block = test_target(col(), id).id(id).child(upper);
        if values.iter().any(|(_, v)| v.is_some()) {
            let mut lower = row()
                .flex_wrap()
                .justify_between()
                .gap_x(px(8.))
                .text_size(px(11.5))
                .line_height(px(17.));
            for (name, value) in values {
                if let Some(value) = value {
                    lower = lower.child(
                        row()
                            .gap(px(5.))
                            .child(div().text_color(t.c("composer-muted")).child(name))
                            .child(div().font_weight(FontWeight::MEDIUM).child(value)),
                    );
                }
            }
            block = block.child(lower);
        }
        block.when_some(tooltip.filter(|s| !s.is_empty()), |d, tip| {
            d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        })
    }

    fn context_section(
        &self,
        session: &Session,
        meter: ContextMeter,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let info = &session.host_info;
        let report = info.context.as_ref();
        let rows = report.map_or_else(Vec::new, |r| context_rows(&r.categories));
        let current = current_context_rows(report, &rows);
        let (meter, scale) = context_totals(current, meter);
        let expanded = self.composer.usage.show_details;
        let count = |n| token_count(n, t.zh, self.settings.usage_token_unit);
        let mut head = row()
            .gap(px(8.))
            .h(px(20.))
            .child(label(t.tr("Context", "上下文"), t));
        if let Some(model) = info.model.as_ref().filter(|s| !s.is_empty()) {
            head = head.child(badge(model.clone(), Some(session.agent), t));
        }
        let mut summary = row().gap(px(4.)).h(px(16.)).mt(px(6.));
        if let Some(part) = self.composer.usage.hot.and_then(|index| current.get(index)) {
            let category = part.category;
            let tip = format!("{} · {} tokens", category.name, category.tokens);
            let mut value = count(category.tokens);
            if let Some(share) = part.share(meter) {
                value.push_str(&format!(" ({share})"));
            }
            summary = summary.child(
                test_target(row(), "composer-context-counts")
                    .id("composer-context-counts")
                    .min_w_0()
                    .gap(px(5.))
                    .child(part.swatch(t))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("composer-ink"))
                            .child(category.name.clone()),
                    )
                    .child(div().text_color(t.c("composer-faint")).child("·"))
                    .child(div().flex_shrink_0().child(value))
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)),
            );
        } else {
            let color = match meter.percent {
                95.. => "plan-bad-text",
                80.. => "plan-warn-text",
                _ => "composer-strong",
            };
            summary = summary.child(
                div()
                    .text_size(px(13.))
                    .text_color(t.c(color))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("{}%", meter.percent)),
            );
            if let Some((used, size)) = meter.tokens {
                let raw = format!("{used} / {size} tokens");
                summary = summary
                    .child(div().text_color(t.c("composer-faint")).child("·"))
                    .child(
                        test_target(row(), "composer-context-counts")
                            .id("composer-context-counts")
                            .min_w_0()
                            .child(div().min_w_0().truncate().child(format!(
                                "{} / {}",
                                count(used),
                                count(size)
                            )))
                            .tooltip(move |window, cx| Tooltip::new(raw.clone()).build(window, cx)),
                    );
            }
        }
        let show_toggle = meter.tokens.is_some() || report.is_some();
        if show_toggle {
            let (title, glyph) = if expanded {
                (t.tr("Hide", "收起"), "ArrowUp01Icon")
            } else {
                (t.tr("Details", "详情"), "ArrowDown01Icon")
            };
            summary = summary.child(
                test_target(row(), "composer-context-details")
                    .id("composer-context-details")
                    .flex_shrink_0()
                    .ml_auto()
                    .mr(px(-6.))
                    .px(px(6.))
                    .h(px(20.))
                    .gap(px(2.))
                    .rounded(px(5.))
                    .role(Role::Button)
                    .aria_label(title)
                    .aria_expanded(expanded)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("composer-chip-hover")))
                    .child(title)
                    .child(icon(glyph, 12., t.c("composer-text")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.composer.usage.show_details = !expanded;
                        this.composer.usage.hot = None;
                        this.composer.usage.opened = None;
                        cx.notify();
                    })),
            );
        }
        let main = col()
            .px(px(14.))
            .py(px(10.))
            .child(head)
            .child(self.context_bar(meter, current, scale, cx))
            .child(summary);
        col()
            .flex_shrink_0()
            .child(main)
            .when(show_toggle && expanded, |d| {
                d.child(self.context_details(meter, report, &rows, cx))
            })
    }

    fn plan_section(&self, plan: &UsagePlan, now: i64, width: f32, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let remaining = self.composer.usage.remaining;
        let mut toggle = row()
            .p(px(2.))
            .rounded(px(6.))
            .bg(t.c("composer-chip-hover"))
            .flex_shrink_0();
        for (left, id, text) in [
            (true, "composer-plan-left", t.tr("Left", "剩余")),
            (false, "composer-plan-used", t.tr("Used", "已用")),
        ] {
            toggle = toggle.child(
                test_target(row(), id)
                    .id(id)
                    .px(px(6.))
                    .h(px(16.))
                    .rounded(px(4.))
                    .text_size(px(10.5))
                    .line_height(px(14.))
                    .text_color(t.c("composer-muted"))
                    .when(left == remaining, |d| {
                        d.text_color(t.c("composer-ink")).bg(if t.dark {
                            t.c("shell-ink").opacity(0.15)
                        } else {
                            t.c("bg-surface")
                        })
                    })
                    .role(Role::Button)
                    .aria_label(text)
                    .aria_selected(left == remaining)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                    .cursor_pointer()
                    .hover(|s| s.text_color(t.c("composer-ink")))
                    .child(text)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.set_limit_display(left);
                        this.sync_live_settings(cx);
                        cx.notify();
                    })),
            );
        }
        let mut head = row()
            .flex_wrap()
            .gap(px(6.))
            .child(label(t.tr("Plan limits", "套餐限额"), t))
            .child(toggle);
        if let Some(title) = plan.label.as_ref().filter(|s| !s.is_empty()) {
            head = head.child(badge(title.clone(), None, t));
        }
        section(t)
            .pt(px(10.))
            .pb(px(12.))
            .gap(px(9.))
            .child(head)
            .child(render_plan_limit_groups(
                "composer",
                &plan.limits,
                remaining,
                now,
                width,
                t,
            ))
    }
}

pub(crate) fn render_plan_limit_groups(
    id_prefix: &'static str,
    limits: &[PlanLimit],
    remaining: bool,
    now: i64,
    width: f32,
    t: Theme,
) -> Div {
    let mut container = col().gap(px(9.));
    let groups = groups(limits);
    for (index, group) in groups.iter().enumerate() {
        let scoped = matches!(group.pool, Pool::PerModel(_));
        let mut block = col().gap(px(6.));
        if let Some(title) = group.heading(groups.len() == 1, t) {
            let mut models = Vec::new();
            for model in group.limits.iter().flat_map(|limit| &limit.models) {
                if !models.contains(model) {
                    models.push(model.clone());
                }
            }
            let heading = row()
                .id((id_prefix, index))
                .h(px(16.))
                .gap(px(6.))
                .text_size(px(11.5))
                .text_color(t.c("composer-muted"))
                .font_weight(FontWeight::MEDIUM)
                .child(div().min_w_0().truncate().child(title))
                .when(group.current, |d| {
                    d.child(div().ml_auto().child(t.tr("Current", "当前")))
                })
                .when(!models.is_empty(), |d| {
                    let names = models.join(" · ");
                    d.tooltip(move |window, cx| Tooltip::new(names.clone()).build(window, cx))
                });
            block = block.child(heading);
        }
        let meta = group
            .limits
            .iter()
            .any(|l| l.amount.is_some() || l.resets_at.is_some_and(|at| at > now));
        for chunk in group.limits.chunks(if width >= 275. { 2 } else { 1 }) {
            let mut tiles = row().gap(px(6.));
            for limit in chunk {
                let name = if scoped {
                    limit.scope.clone().unwrap_or_else(|| limit.label.clone())
                } else {
                    window_name(limit, false, t)
                };
                tiles = tiles.child(limit_tile(id_prefix, limit, name, remaining, meta, now, t));
            }
            block = block.child(tiles);
        }
        container = container.child(block);
    }
    container
}

// Matches context-bar.ts. Source colors have stable meanings, independent of
// the order in the report. The reserved buffer is not actively used context.
#[derive(Clone, Copy)]
struct ContextRow<'a> {
    category: &'a ContextCategory,
    color: Option<&'static str>,
}

fn context_rows(categories: &[ContextCategory]) -> Vec<ContextRow<'_>> {
    const NAMES: [&str; 7] = [
        "Messages",
        "Memory files",
        "System tools",
        "MCP tools",
        "System prompt",
        "Skills",
        "MCP server instructions",
    ];
    const COLORS: [&str; 7] = [
        "context-1",
        "context-2",
        "context-3",
        "context-4",
        "context-5",
        "context-6",
        "context-7",
    ];

    let mut ranked = Vec::new();
    for category in categories {
        if category.name.eq_ignore_ascii_case("Free space") {
            continue;
        }
        let rank = if category.name.eq_ignore_ascii_case("Autocompact buffer") {
            NAMES.len() + 1
        } else {
            NAMES
                .iter()
                .position(|name| category.name.eq_ignore_ascii_case(name))
                .unwrap_or(NAMES.len())
        };
        ranked.push((rank, category));
    }
    ranked.sort_by_key(|&(rank, _)| rank);
    let mut gray = 4;
    ranked
        .into_iter()
        .map(|(rank, category)| {
            let color = if rank > NAMES.len() {
                None
            } else if rank < 4 {
                Some(COLORS[rank])
            } else {
                let color = COLORS[gray];
                gray = (gray + 1).min(COLORS.len() - 1);
                Some(color)
            };
            ContextRow { category, color }
        })
        .collect()
}

// Keep the last classified rows available for inspection without letting
// their total or hover state replace a newer count from the agent.
fn current_context_rows<'a, 'b>(
    report: Option<&ContextReport>,
    rows: &'a [ContextRow<'b>],
) -> &'a [ContextRow<'b>] {
    if report.is_some_and(|r| r.stale) {
        &[]
    } else {
        rows
    }
}

fn context_totals(rows: &[ContextRow<'_>], meter: ContextMeter) -> (ContextMeter, u64) {
    let Some((_, cap)) = meter.tokens else {
        return (meter, 0);
    };
    if rows.is_empty() {
        return (meter, cap);
    }
    let mut used = 0_u64;
    let mut occupied = 0_u64;
    for row in rows {
        if row.color.is_some() {
            used = used.saturating_add(row.category.tokens);
        }
        occupied = occupied.saturating_add(row.category.tokens);
    }
    let summary = ContextMeter {
        percent: (used as f64 * 100. / cap as f64).round() as u8,
        tokens: Some((used, cap)),
    };
    // If the buffer overflows the window, scale every segment together.
    (summary, occupied.max(cap))
}

impl ContextRow<'_> {
    fn share(self, meter: ContextMeter) -> Option<String> {
        let share = if let Some((_, cap)) = meter.tokens {
            self.category.tokens as f64 / cap as f64
        } else {
            self.category.share.filter(|s| (0.0..=1.0).contains(s))?
        };
        Some(if share > 0. && share < 0.01 {
            "<1%".to_owned()
        } else {
            format!("{}%", (share * 100.).round() as u64)
        })
    }

    fn swatch(self, t: Theme) -> Div {
        let chip = div()
            .size(px(7.))
            .flex_shrink_0()
            .rounded(px(2.))
            .overflow_hidden();
        if let Some(color) = self.color {
            chip.bg(t.c(color))
        } else {
            chip.shadow(inset_ring(t.c("composer-line-strong").opacity(0.5)))
                .child(hatch(t))
        }
    }

    fn target_id(self) -> &'static str {
        if self.category.name.eq_ignore_ascii_case("Memory files") {
            "composer-context-memory"
        } else if self.category.name.eq_ignore_ascii_case("MCP tools") {
            "composer-context-mcp"
        } else {
            "composer-context-category"
        }
    }
}

fn item_label(category: &str, item: &ContextItem) -> String {
    if category.eq_ignore_ascii_case("Memory files") {
        // The preview has no reason to show a filesystem location.
        return item
            .name
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .to_owned();
    }
    if !category.eq_ignore_ascii_case("Skills")
        && let Some(detail) = item.detail.as_deref().filter(|s| !s.is_empty())
    {
        return format!("{} · {detail}", item.name);
    }
    item.name.clone()
}

fn item_tokens(raw: &str, t: Theme, unit: TokenUnit) -> String {
    let value = raw.trim_start_matches(|ch: char| !ch.is_ascii_digit());
    let end = value
        .find(|ch: char| !ch.is_ascii_digit() && ch != '.' && ch != ',')
        .unwrap_or(value.len());
    let factor = match value[end..].trim_start().as_bytes().first() {
        Some(b'k' | b'K') => 1000.,
        Some(b'm' | b'M') => 1_000_000.,
        _ => 1.,
    };
    if let Ok(count) = value[..end].replace(',', "").parse::<f64>()
        && count.is_finite()
        && count > 0.
    {
        token_count((count * factor).round() as u64, t.zh, unit)
    } else {
        raw.to_owned()
    }
}

fn hatch(t: Theme) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let w = bounds.size.width.as_f32();
            let h = bounds.size.height.as_f32();
            let mut path = PathBuilder::stroke(px(2.));
            // The CSS hatch is 2px on, 2px off, measured perpendicular to the stripes.
            let mut x = std::f32::consts::SQRT_2;
            while x < w + h {
                path.move_to(point(
                    bounds.left() + px(x.min(w)),
                    bounds.top() + px((x - w).max(0.)),
                ));
                path.line_to(point(
                    bounds.left() + px((x - h).max(0.)),
                    bounds.top() + px(x.min(h)),
                ));
                x += 4. * std::f32::consts::SQRT_2;
            }
            if let Ok(lines) = path.build() {
                window.paint_path(lines, t.c("context-7"));
            }
        },
    )
    .size_full()
}

fn category_items(part: ContextRow<'_>, unit: TokenUnit, t: Theme) -> impl IntoElement {
    let category = part.category;
    let id = format!("{}-items", part.target_id());
    let mut list = test_target(col(), &id)
        .id(SharedString::new(format!(
            "composer-items-{}",
            category.name
        )))
        .max_h(px(124.))
        .overflow_y_scroll()
        .pl(px(20.))
        .pr(px(6.))
        .pb(px(4.))
        .text_size(px(11.5))
        .line_height(px(16.))
        .text_color(t.c("composer-text"));
    for (index, item) in category.items.iter().enumerate() {
        let name = item_label(&category.name, item);
        let amount = item_tokens(&item.tokens, t, unit);
        let tip = format!("{} · {} tokens", name, item.tokens);
        list = list.child(
            row()
                .id(("composer-context-item", index))
                .h(px(20.))
                .flex_shrink_0()
                .justify_between()
                .gap(px(10.))
                .child(div().min_w_0().truncate().child(name))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(t.c("composer-muted"))
                        .child(amount),
                )
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)),
        );
    }
    list
}

impl Workbench {
    fn hover_category(&mut self, index: usize, hover: bool, cx: &mut Context<Self>) {
        if self.composer.open_menu != Some(ComposerMenu::Context) {
            return;
        }
        let hot = &mut self.composer.usage.hot;
        if !hover && *hot != Some(index) {
            return;
        }
        let next = hover.then_some(index);
        if *hot != next {
            *hot = next;
            cx.notify();
        }
    }

    fn context_bar(
        &self,
        meter: ContextMeter,
        rows: &[ContextRow<'_>],
        scale: u64,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mut bar = row()
            .h(px(6.))
            .rounded_full()
            .mt(px(8.))
            .gap(px(1.))
            .overflow_hidden()
            .bg(t.c("composer-chip-hover"));
        if rows.is_empty() || scale == 0 {
            let color = match meter.percent {
                95.. => "composer-meter-full",
                80.. => "composer-meter-high",
                50.. => "composer-meter-mid",
                _ => "composer-meter-ok",
            };
            return bar.child(
                div()
                    .rounded_tl(px(3.))
                    .rounded_bl(px(3.))
                    .h_full()
                    .w(relative(meter.share()))
                    .bg(t.c(color)),
            );
        }
        let mut first = true;
        for (index, part) in rows.iter().enumerate() {
            if part.category.tokens == 0 {
                continue;
            }
            let share = part.category.tokens as f32 / scale as f32;
            let mut segment = div()
                .id(("composer-context-segment", index))
                .w(relative(share))
                .h_full()
                .overflow_hidden()
                .when(first, |d| d.rounded_tl(px(3.)).rounded_bl(px(3.)))
                .when(share < 0.015, |d| d.min_w(px(3.)))
                .when(self.composer.usage.hot.is_some_and(|n| n != index), |d| {
                    d.opacity(0.28)
                })
                .on_hover(
                    cx.listener(move |this, &hover, _, cx| this.hover_category(index, hover, cx)),
                );
            if let Some(color) = part.color {
                segment = segment.bg(t.c(color));
            } else {
                segment = segment.child(hatch(t));
            }
            bar = bar.child(segment);
            first = false;
        }
        bar
    }

    fn context_details(
        &self,
        meter: ContextMeter,
        report: Option<&ContextReport>,
        rows: &[ContextRow<'_>],
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let unit = self.settings.usage_token_unit;
        let mut details = test_target(col(), "composer-context-breakdown")
            .mx(px(8.))
            .pt(px(6.))
            .pb(px(8.))
            .border_t_1()
            .border_color(t.c("composer-line"))
            .text_size(px(12.))
            .line_height(px(16.));
        if rows.is_empty() {
            let status = match report {
                Some(r) if r.loading => {
                    t.tr("Reading what fills the context", "正在读取上下文明细")
                }
                Some(r) if r.error => t.tr("Couldn't read context details", "无法获取上下文明细"),
                _ => t.tr("No breakdown supplied by the host", "主机未提供分类明细"),
            };
            return details.child(
                div()
                    .px(px(6.))
                    .text_color(t.c("composer-muted"))
                    .child(status),
            );
        }
        for (index, part) in rows.iter().enumerate() {
            let category = part.category;
            let name = &category.name;
            let can_open = !category.items.is_empty();
            let expanded = can_open && self.composer.usage.opened.as_ref() == Some(name);
            let hot = self.composer.usage.hot == Some(index);
            let amount = token_count(category.tokens, t.zh, unit);
            let heading = row()
                .min_w_0()
                .flex_1()
                .gap(px(3.))
                .text_color(t.c("composer-ink"))
                .child(div().min_w_0().truncate().child(name.clone()))
                .when(can_open, |d| {
                    d.child(icon(
                        if expanded {
                            "ArrowUp01Icon"
                        } else {
                            "ArrowDown01Icon"
                        },
                        11.,
                        t.c("composer-muted"),
                    ))
                });
            let tooltip = format!("{} · {} tokens", name, category.tokens);
            let line = row()
                .when(can_open, |d| test_target(d, part.target_id()))
                .id(("composer-context-part", index))
                .w_full()
                .min_h(px(22.))
                .px(px(6.))
                .gap(px(7.))
                .rounded(px(5.))
                .child(part.swatch(t))
                .child(heading)
                .when_some(part.share(meter), |d, share| {
                    d.child(
                        div()
                            .min_w(px(28.))
                            .flex_shrink_0()
                            .text_right()
                            .text_size(px(11.))
                            .text_color(t.c(if hot {
                                "composer-muted"
                            } else {
                                "composer-faint"
                            }))
                            .child(share),
                    )
                })
                .child(
                    div()
                        .min_w(px(42.))
                        .flex_shrink_0()
                        .text_right()
                        .text_color(t.c(if hot { "composer-ink" } else { "composer-text" }))
                        .child(amount),
                )
                .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                .when(can_open, |d| {
                    let category = name.clone();
                    d.role(Role::Button)
                        .aria_label(name.clone())
                        .aria_expanded(expanded)
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.composer.usage.opened = (!expanded).then(|| category.clone());
                            this.composer.usage.hot = None;
                            cx.notify();
                        }))
                });
            details =
                details.child(
                    col()
                        .id(("composer-context-group", index))
                        .rounded(px(5.))
                        .when(hot, |d| d.bg(t.c("bg-hover")))
                        .when(self.composer.usage.hot.is_some() && !hot, |d| {
                            d.opacity(0.55)
                        })
                        .on_hover(cx.listener(move |this, &hover, _, cx| {
                            this.hover_category(index, hover, cx)
                        }))
                        .child(line)
                        .when(expanded, |d| d.child(category_items(*part, unit, t))),
                );
        }
        if report.is_some_and(|r| r.error || r.stale) {
            details = details.child(
                div()
                    .px(px(6.))
                    .text_color(t.c("composer-muted"))
                    .child(t.tr("Showing the last reading", "当前显示上次读取的结果")),
            );
        }
        details
    }
}

fn limit_tile(
    id_prefix: &'static str,
    limit: &PlanLimit,
    name: String,
    remaining: bool,
    meta: bool,
    now: i64,
    t: Theme,
) -> impl IntoElement {
    let stale = limit.resets_at.is_some_and(|at| at <= now);
    let shown = shown_percent(limit, remaining).filter(|_| !stale);
    let percentage = shown.map_or_else(|| "—".to_owned(), |n| format!("{n}%"));
    let reset = limit.resets_at.and_then(|at| reset_label(at, now, t.zh));
    let mut tip = vec![limit.label.clone()];
    if let Some(time) = limit.resets_at.and_then(local_timestamp) {
        tip.push(format!("{} {time}", t.tr("Resets", "重置时间")));
    }
    let amount = limit
        .amount
        .as_ref()
        .map(|a| format!("{} / {} {}", a.used, a.total, a.unit));
    if let Some(amount) = &amount {
        tip.push(amount.clone());
    }
    let tooltip = tip.join("\n");
    let accent = match tier(limit) {
        "plan-wave-warn" => Some(t.c("plan-warn-text")),
        "plan-wave-crit" => Some(t.c("plan-bad-text")),
        _ => None,
    };
    let reset_color = accent.unwrap_or_else(|| t.c("composer-muted"));
    let head = row()
        .relative()
        .justify_between()
        .gap(px(5.))
        .h(px(17.))
        .text_color(t.c("composer-ink"))
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .child(name),
        )
        .child(
            div()
                .flex_shrink_0()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(13.5))
                .text_color(accent.unwrap_or_else(|| t.c("composer-strong")))
                .child(percentage),
        );
    let key = SharedString::new(format!(
        "{id_prefix}-limit-{:?}-{:?}-{}",
        limit.provider, limit.scope, limit.window
    ));
    col()
        .id(key.clone())
        .relative()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .rounded(px(10.))
        .bg(t.c("plan-wave-surface"))
        .shadow(inset_ring(t.c("plan-wave-border")))
        .px(px(10.))
        .pt(px(8.))
        .pb(px(8.5))
        .gap(px(2.5))
        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
        .when_some(shown, |d, n| {
            d.child(wave(n.min(100) as f32 / 100., limit, &key, t))
        })
        .child(head)
        .when(meta, |d| {
            d.child(
                row()
                    .relative()
                    .h(px(14.))
                    .gap(px(3.))
                    .text_size(px(10.5))
                    .line_height(px(14.))
                    .text_color(reset_color)
                    .when_some(reset, |d, text| {
                        d.child(icon("RefreshIcon", 10., reset_color.opacity(0.72)))
                            .child(div().min_w_0().truncate().child(text))
                    })
                    .when_some(amount, |d, amount| {
                        d.child(div().min_w_0().ml_auto().truncate().child(amount))
                    }),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn category(name: &str, tokens: u64) -> ContextCategory {
        ContextCategory {
            name: name.to_owned(),
            tokens,
            ..Default::default()
        }
    }

    #[test]
    fn real_context_rows_order_colors_and_percentages_match_the_composer() {
        let input = [
            category("System prompt", 3100),
            category("System tools", 8400),
            category("MCP tools", 640),
            category("Memory files", 900),
            category("Messages", 12000),
            category("Free space", 142000),
            category("Autocompact buffer", 33000),
        ];
        let rows = context_rows(&input);
        let (meter, scale) = context_totals(
            &rows,
            ContextMeter {
                percent: 13,
                tokens: Some((25000, 200000)),
            },
        );
        assert_eq!(meter.percent, 13);
        assert_eq!(meter.tokens, Some((25040, 200000)));
        assert_eq!(scale, 200000);
        let visible = rows
            .iter()
            .map(|row| {
                (
                    row.category.name.as_str(),
                    row.color,
                    row.share(meter).unwrap(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            visible,
            [
                ("Messages", Some("context-1"), "6%".into()),
                ("Memory files", Some("context-2"), "<1%".into()),
                ("System tools", Some("context-3"), "4%".into()),
                ("MCP tools", Some("context-4"), "<1%".into()),
                ("System prompt", Some("context-5"), "2%".into()),
                ("Autocompact buffer", None, "17%".into()),
            ]
        );
    }

    #[test]
    fn a_previous_breakdown_cannot_replace_the_current_total() {
        let report = ContextReport {
            categories: vec![category("Messages", 4)],
            stale: true,
            ..Default::default()
        };
        let rows = context_rows(&report.categories);
        let live = current_context_rows(Some(&report), &rows);
        let (meter, _) = context_totals(
            live,
            ContextMeter {
                percent: 6,
                tokens: Some((6, 100)),
            },
        );
        assert_eq!(meter.tokens, Some((6, 100)));
        assert_eq!(meter.percent, 6);
        assert!(live.is_empty());
        assert_eq!(rows[0].category.tokens, 4);
    }

    #[test]
    fn categories_keep_reserved_space_when_the_window_is_overfilled() {
        let input = [
            category("Autocompact buffer", 33),
            category("extra", 0),
            category("Skills", 4),
            category("MCP server instructions", 8),
            category("messages", 80),
            category("Another", 3),
            category("FREE SPACE", 0),
        ];
        let rows = context_rows(&input);
        let (meter, scale) = context_totals(
            &rows,
            ContextMeter {
                percent: 95,
                tokens: Some((95, 100)),
            },
        );
        assert_eq!(meter.tokens, Some((95, 100)));
        assert_eq!(scale, 128);
        assert_eq!(rows[1].category.name, "Skills");
        assert_eq!(rows[1].color, Some("context-5"));
        assert_eq!(rows[2].color, Some("context-6"));
        assert_eq!(rows[3].color, Some("context-7"));
        assert_eq!(rows[4].color, Some("context-7"));
        assert_eq!(rows[3].share(meter).as_deref(), Some("0%"));
        assert_eq!(rows[5].share(meter).as_deref(), Some("33%"));
    }

    #[test]
    fn category_percentage_uses_the_capacity_or_a_fractional_share() {
        let input = [ContextCategory {
            share: Some(0.042),
            ..category("System tools", 8400)
        }];
        let row = context_rows(&input)[0];
        assert_eq!(
            row.share(ContextMeter {
                percent: 0,
                tokens: None
            })
            .as_deref(),
            Some("4%")
        );
        assert_eq!(
            row.share(ContextMeter {
                percent: 0,
                tokens: Some((8400, 100000))
            })
            .as_deref(),
            Some("8%")
        );
    }

    #[test]
    fn item_rows_omit_memory_paths_and_use_tool_details() {
        let file = ContextItem {
            name: "Project".into(),
            detail: Some("private/CLAUDE.md".into()),
            tokens: "900".into(),
        };
        let tool = ContextItem {
            name: "mcp__fake__search".into(),
            detail: Some("fake".into()),
            tokens: "340".into(),
        };
        assert_eq!(item_label("Memory files", &file), "Project");
        assert_eq!(item_label("MCP tools", &tool), "mcp__fake__search · fake");
        assert_eq!(item_label("Skills", &tool), "mcp__fake__search");
    }

    #[test]
    fn wave_paths_stay_inside_the_same_rounded_corners_at_every_level() {
        for share in [0.01, 0.07, 0.32, 0.68, 0.98, 1.] {
            for y in [0., 1., 10., 25., 40., 49., 50.] {
                let (left, front, back) =
                    wave_edges(142., 50., y, wave_level(share, 142.), wave_phases(0., 0.));
                if y == 0. || y == 50. {
                    assert_eq!(left, 10.);
                }
                if y == 25. {
                    assert_eq!(left, 0.);
                }
                let valid = left..=142. - left;
                assert!(valid.contains(&front) && valid.contains(&back));
                if share == 1. {
                    assert_eq!(front, 142. - left);
                }
            }
        }
    }

    #[test]
    fn crests_flow_in_opposite_directions_and_repeat_without_a_jump() {
        let edges = |y, seconds| wave_edges(142., 50., y, 68., wave_phases(0.7, seconds));
        let (_, front, back) = edges(25., 0.);
        assert!((edges(25. - 40. / 5.4, 1.).1 - front).abs() < 0.001);
        assert!((edges(25. + 58. / 7.2, 1.).2 - back).abs() < 0.001);
        assert!((edges(25., 5.4).1 - front).abs() < 0.001);
        assert!((edges(25., 7.2).2 - back).abs() < 0.001);
        assert_eq!(wave_level(0.01, 142.), 12.);
        for seconds in [0., 1., 4., 9.] {
            let phases = wave_phases(0., seconds);
            assert_eq!(
                wave_edges(142., 50., 22., wave_level(0., 142.), phases),
                (0., 0., 0.)
            );
            assert_eq!(
                wave_edges(142., 50., 22., wave_level(0.99, 142.), phases),
                (0., 142., 142.)
            );
        }
    }

    fn limit(kind: &str, used: f64) -> PlanLimit {
        PlanLimit {
            kind: Some(kind.to_owned()),
            used_percent: Some(used),
            holding: true,
            ..Default::default()
        }
    }

    #[test]
    fn session_and_last_request_include_cache_once_and_keep_the_reported_total() {
        let totals = TokenTotals {
            total: 2720,
            input: 900,
            output: 420,
            cache_read: Some(1200),
            cache_write: Some(200),
            thought: Some(100),
        };
        let request = LastRequest {
            input: Some(totals.input),
            output: Some(totals.output),
            cache_read: totals.cache_read,
            cache_write: totals.cache_write,
            ..Default::default()
        };
        let expected = Figures {
            total: Some(2720),
            input: Some(2300),
            output: Some(420),
            hit: Some(52),
        };
        assert_eq!(Figures::session(&totals), expected);
        assert_eq!(Figures::last(&request), expected);
        assert_eq!(
            Figures::session(&TokenTotals {
                total: 3000,
                ..totals
            })
            .total,
            Some(3000)
        );
        assert_eq!(
            Figures::last(&LastRequest {
                output: None,
                ..request
            })
            .total,
            None
        );
    }

    #[test]
    fn missing_measurements_differ_from_recorded_zeroes() {
        let mut req = LastRequest {
            input: Some(100),
            ..Default::default()
        };
        assert_eq!(Figures::last(&req).hit, None);
        req.cache_read = Some(0);
        req.output = Some(0);
        assert_eq!(Figures::last(&req).hit, Some(0));
        assert_eq!(Figures::last(&req).total, Some(100));
        req.input = None;
        assert_eq!(Figures::last(&req).total, None);
        req.input = Some(0);
        assert_eq!(Figures::last(&req).hit, None);
    }

    #[test]
    fn language_and_count_preference_apply_to_context_and_request_totals() {
        assert_eq!(token_count(12000, true, TokenUnit::Compact), "1.2万");
        assert_eq!(token_count(200000, true, TokenUnit::Compact), "20万");
        assert_eq!(token_count(2720, true, TokenUnit::Compact), "2720");
        assert_eq!(token_count(12000, false, TokenUnit::Compact), "12K");
        assert_eq!(token_count(1234567, true, TokenUnit::Exact), "1,234,567");
        assert_eq!(token_count(123, false, TokenUnit::Exact), "123");
    }

    #[test]
    fn tray_and_popover_follow_the_local_sessions_account_model_and_refreshes() {
        let mut session = Session::new(String::new(), "Chat", "CodexMark", vec![]);
        session.live.bind_test_hierarchy("chat", None, false);
        session.live.agent_id = "codex~work".into();
        session.host_info.model = Some("gpt-5".into());
        session.context_percent = Some(37);
        let mut cards: Vec<PlanCard> = serde_json::from_value(serde_json::json!([
            {"agentId":"codex","harnessId":"codex","name":"Personal","limits":[
                {"window":"seven_day","label":"Weekly","state":"ok","usedPercent":80}
            ]},
            {"agentId":"codex~work","harnessId":"codex","name":"Work","tier":"Pro","limits":[
                {"window":"seven_day","label":"Weekly","state":"ok","usedPercent":22},
                {"window":"five_hour","label":"5-hour","state":"ok","usedPercent":98,"resetsAt":0},
                {"window":"claude","label":"Claude","state":"ok","usedPercent":99,"models":["Claude"]}
            ]}
        ])).unwrap();
        for used in [22, 42] {
            cards[1].limits[0].used_percent = Some(used as f64);
            let plan = plan_for_session(&session, Some(&cards));
            let tray = Tray::for_session(&session, [true; 5], plan.as_deref()).unwrap();
            assert_eq!(tray.context.unwrap().percent, 37);
            assert_eq!(shown_percent(tray.quota.unwrap(), false), Some(used));
            let popover = tray.plan.unwrap();
            assert_eq!(popover.label.as_deref(), Some("Pro"));
            assert!(!popover.limits[2].holding);
        }
        assert!(plan_for_session(&session, None).is_none());
        assert!(plan_for_session(&session, Some(&cards[..1])).is_none());
        cards[1].limits.drain(..2);
        assert!(plan_for_session(&session, Some(&cards)).is_none());
        session.host_info.plan = Some(UsagePlan {
            label: Some("Session".into()),
            limits: vec![limit("five_hour", 55.)],
        });
        assert_eq!(
            plan_for_session(&session, None).unwrap().label.as_deref(),
            Some("Session")
        );
    }

    #[test]
    fn tray_never_substitutes_a_different_providers_plan() {
        let mut session = Session::new(String::new(), "Chat", "CodexMark", vec![]);
        session.live.bind_test_hierarchy("chat", None, false);
        session.live.agent_id = "opencode".into();
        let cards: Vec<PlanCard> = serde_json::from_value(serde_json::json!([
            {"id":"opencode:openai","agentId":"opencode","harnessId":"opencode","name":"OpenAI",
             "limits":[{"window":"seven_day","label":"Weekly","state":"ok","usedPercent":25}]},
            {"id":"codex","agentId":"codex","harnessId":"codex","name":"Codex",
             "limits":[{"window":"seven_day","label":"Weekly","state":"ok","usedPercent":35}]}
        ]))
        .unwrap();
        session.host_info.model = Some("openai/gpt-5".into());
        assert!(plan_for_session(&session, Some(&cards)).is_some());
        session.host_info.model = Some("other/gpt-5".into());
        assert!(plan_for_session(&session, Some(&cards)).is_none());
        session.live.agent_id = "codex".into();
        session.host_info.model = Some("kettu-provider:relay/gpt-5".into());
        assert!(plan_for_session(&session, Some(&cards)).is_none());
    }

    #[test]
    fn tray_respects_indicators_and_uses_only_the_active_models_unexpired_windows() {
        let mut session =
            Session::new(String::new(), "Context", crate::session::FAKE_AGENT, vec![]);
        let mut plan = UsagePlan::default();
        plan.limits.push(PlanLimit {
            holding: false,
            ..limit("daily", 96.)
        });
        plan.limits.push(PlanLimit {
            resets_at: Some(0),
            ..limit("monthly", 99.)
        });
        session.host_info.plan = Some(plan);
        assert!(Tray::for_session(&session, [true; 5], session.host_info.plan.as_ref()).is_none());
        session
            .host_info
            .plan
            .as_mut()
            .unwrap()
            .limits
            .push(limit("seven_day", 32.));
        let plan = session.host_info.plan.as_ref();
        assert!(Tray::for_session(&session, [false; 5], plan).is_none());
        assert!(Tray::for_session(&session, [true, false, false, false, false], plan).is_none());
        let tray = Tray::for_session(&session, [true; 5], plan).unwrap();
        assert!(tray.context.is_none());
        let quota = tray.quota.unwrap();
        assert_eq!(shown_percent(quota, false), Some(32));
        assert_eq!(shown_percent(quota, true), Some(68));
        assert_eq!(tier(quota), "plan-wave-safe");
    }

    #[test]
    fn a_blocking_window_wins_until_its_last_reset() {
        let mut limits = [
            PlanLimit {
                resets_at: Some(500),
                ..limit("five_hour", 81.)
            },
            PlanLimit {
                resets_at: Some(600),
                ..limit("seven_day", 81.)
            },
        ];
        assert_eq!(active_quota(&limits, 100), Some(&limits[0]));
        limits[1].state = "reached".to_owned();
        assert_eq!(active_quota(&limits, 100), Some(&limits[1]));
        limits[0].state = "reached".to_owned();
        assert_eq!(active_quota(&limits, 100), Some(&limits[1]));
        assert_eq!(active_quota(&limits, 600), None);
        assert_eq!(reset_label(600, 600, false), None);
        assert_eq!(reset_label(601, 600, false).as_deref(), Some("1m"));
        assert_eq!(
            reset_label(133 * 60_000 + 59_999, 0, true).as_deref(),
            Some("2 小时 13 分")
        );
        assert_eq!(
            reset_label(73 * 3_600_000, 0, false).as_deref(),
            Some("3d 1h")
        );
    }

    #[test]
    fn plan_groups_order_windows_by_duration_then_separate_per_model_limits() {
        let mut limits = [
            limit("five_hour", 19.),
            limit("seven_day", 32.),
            PlanLimit {
                scope: Some("Fake".to_owned()),
                ..limit("seven_day", 7.)
            },
        ];
        let sorted = groups(&limits);
        assert_eq!(sorted.len(), 2);
        assert_eq!(sorted[0].pool, Pool::Base);
        assert_eq!(sorted[0].limits, [&limits[1], &limits[0]]);
        assert_eq!(sorted[1].pool, Pool::PerModel("seven_day"));
        assert!(sorted.iter().all(|group| !group.current));
        limits[0].holding = false;
        let current = groups(&limits);
        assert_eq!(current[0].pool, Pool::PerModel("seven_day"));
        assert!(current[0].current);
    }

    #[test]
    fn missing_or_hidden_usage_never_becomes_a_zero_or_estimated_token_total() {
        let mut session =
            Session::new(String::new(), "Context", crate::session::FAKE_AGENT, vec![]);
        assert!(ContextMeter::for_session(&session, true).is_none());
        session.context_percent = Some(34);
        assert!(ContextMeter::for_session(&session, false).is_none());
        let meter = ContextMeter::for_session(&session, true).unwrap();
        assert_eq!(meter.share(), 0.34);
        assert_eq!(meter.token_label(), None);
        session.host_info.context_used = Some(344);
        session.host_info.context_size = Some(0);
        assert_eq!(
            ContextMeter::for_session(&session, true)
                .unwrap()
                .token_label(),
            None
        );
        session.host_info.context_size = Some(1000);
        let measured = ContextMeter::for_session(&session, true).unwrap();
        assert_eq!(measured.share(), 0.344);
        assert_eq!(measured.token_label().as_deref(), Some("344 / 1000"));
    }

    #[test]
    fn context_color_tracks_the_visible_percentage_while_the_ring_uses_raw_counts() {
        for (used, percent, tone) in [
            (794, 79, "text-secondary"),
            (795, 80, "warning"),
            (944, 94, "warning"),
            (945, 95, "danger"),
            (1050, 100, "danger"),
        ] {
            let meter = ContextMeter {
                percent,
                tokens: Some((used, 1000)),
            };
            assert_eq!(meter.tone(), tone);
            assert_eq!(meter.share(), (used as f32 / 1000.).min(1.));
            assert_eq!(meter.token_label(), Some(format!("{used} / 1000")));
        }
    }
}
