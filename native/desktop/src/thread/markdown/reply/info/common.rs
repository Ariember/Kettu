//! Shared parsing, semantic styling, inline text rendering, and interactive
//! UI state for informational reply cards (`stats`, `usage`, `points`,
//! `compare`, `checks`, `steps`, `facts`, `timeline`).

use std::{collections::HashMap, ops::Range, time::Duration};

use gpui::{
    Animation, AnimationExt as _, AnyElement, Context, Div, ElementId, FontStyle, FontWeight,
    Global, HighlightStyle, Hsla, InteractiveElement as _, IntoElement as _, MouseButton,
    ParentElement as _, Role, SharedString, StatefulInteractiveElement as _, StrikethroughStyle,
    Styled as _, StyledText, div, prelude::FluentBuilder as _, px,
};

use crate::{
    Workbench,
    reply_cards::ReplyCard,
    ui::{Theme, icon, row, text_medium},
};

pub(super) const MONO_FONT: &str = "JetBrains Mono";
pub(super) const NUM_FONT: &str = "Manrope";

const MAX_STATE_ENTRIES: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum CardState {
    Ok,
    Fail,
    Warn,
    Run,
    Skip,
    Wait,
}

#[derive(Default)]
pub(super) struct InfoCardState {
    checks_open: HashMap<usize, bool>,
    checks_filter: HashMap<usize, CardState>,
    copied_fact: Option<(usize, usize, u64)>,
    copied_seq: u64,
    compare_split: HashMap<usize, f32>,
    pub(super) compare_dragging: Option<(usize, f32, f32)>,
    compare_focus_col: HashMap<usize, usize>,
}

impl Global for InfoCardState {}

fn bound_map<K, V>(map: &mut HashMap<K, V>) {
    if map.len() > MAX_STATE_ENTRIES {
        map.clear();
    }
}

impl InfoCardState {
    pub(super) fn is_checks_open(&self, id: usize) -> bool {
        self.checks_open.get(&id).copied().unwrap_or(false)
    }

    pub(super) fn toggle_checks_open(&mut self, id: usize) {
        bound_map(&mut self.checks_open);
        let next = !self.is_checks_open(id);
        self.checks_open.insert(id, next);
    }

    pub(super) fn checks_filter(&self, id: usize) -> Option<CardState> {
        self.checks_filter.get(&id).copied()
    }

    pub(super) fn toggle_checks_filter(&mut self, id: usize, state: CardState) {
        bound_map(&mut self.checks_filter);
        if self.checks_filter.get(&id).copied() == Some(state) {
            self.checks_filter.remove(&id);
        } else {
            self.checks_filter.insert(id, state);
        }
    }

    pub(super) fn is_fact_copied(&self, id: usize, row_ix: usize) -> bool {
        self.copied_fact
            .is_some_and(|(cid, r, _)| cid == id && r == row_ix)
    }

    pub(super) fn mark_fact_copied(&mut self, id: usize, row_ix: usize) -> u64 {
        self.copied_seq = self.copied_seq.wrapping_add(1).max(1);
        let seq = self.copied_seq;
        self.copied_fact = Some((id, row_ix, seq));
        seq
    }

    pub(super) fn clear_fact_copied(&mut self, id: usize, row_ix: usize, seq: u64) -> bool {
        if self.copied_fact == Some((id, row_ix, seq)) {
            self.copied_fact = None;
            true
        } else {
            false
        }
    }

    pub(super) fn compare_split(&self, id: usize) -> f32 {
        self.compare_split.get(&id).copied().unwrap_or(50.0)
    }

    pub(super) fn set_compare_split(&mut self, id: usize, pct: f32) {
        bound_map(&mut self.compare_split);
        let clamped = if pct.is_finite() {
            pct.clamp(0.0, 100.0)
        } else {
            50.0
        };
        self.compare_split.insert(id, clamped);
    }

    pub(super) fn compare_focus_col(&self, id: usize) -> Option<usize> {
        self.compare_focus_col.get(&id).copied()
    }

    pub(super) fn toggle_compare_focus_col(&mut self, id: usize, col: usize) {
        bound_map(&mut self.compare_focus_col);
        if self.compare_focus_col.get(&id).copied() == Some(col) {
            self.compare_focus_col.remove(&id);
        } else {
            self.compare_focus_col.insert(id, col);
        }
    }
}

pub(super) fn state_of(raw: &str) -> Option<CardState> {
    let cleaned = plain_cell(raw);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(exact) = classify_exact(&lower, trimmed) {
        return Some(exact);
    }
    // Check leading token for compound state strings such as "passed (12)" or "failed: timeout".
    let first_word = lower
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
        .find(|part| !part.is_empty())
        .unwrap_or("");
    if !first_word.is_empty()
        && first_word.len() < lower.len()
        && let Some(state) = classify_exact(first_word, first_word)
    {
        return Some(state);
    }
    // Test runners often report the count before the state, e.g. "18 passed".
    let trimmed = trimmed
        .trim_start_matches(|c: char| c.is_ascii_digit() || c == '/')
        .trim_start();
    if let Some(word) = trimmed.split_whitespace().next()
        && let Some(state) = classify_exact(&word.to_ascii_lowercase(), word)
    {
        return Some(state);
    }
    // Check CJK prefixes for compound strings like "通过 12 项" or "警告：偏慢".
    for (prefix, state) in [
        ("已通过", CardState::Ok),
        ("通过", CardState::Ok),
        ("已完成", CardState::Ok),
        ("完成", CardState::Ok),
        ("成功", CardState::Ok),
        ("已修复", CardState::Ok),
        ("已解决", CardState::Ok),
        ("正常", CardState::Ok),
        ("达标", CardState::Ok),
        ("未通过", CardState::Fail),
        ("不通过", CardState::Fail),
        ("失败", CardState::Fail),
        ("报错", CardState::Fail),
        ("错误", CardState::Fail),
        ("异常", CardState::Fail),
        ("故障", CardState::Fail),
        ("警告", CardState::Warn),
        ("注意", CardState::Warn),
        ("不稳定", CardState::Warn),
        ("部分通过", CardState::Warn),
        ("降级", CardState::Warn),
        ("运行中", CardState::Run),
        ("进行中", CardState::Run),
        ("执行中", CardState::Run),
        ("处理中", CardState::Run),
        ("正在", CardState::Run),
        ("已跳过", CardState::Skip),
        ("跳过", CardState::Skip),
        ("已忽略", CardState::Skip),
        ("忽略", CardState::Skip),
        ("等待中", CardState::Wait),
        ("等待", CardState::Wait),
        ("待处理", CardState::Wait),
        ("待执行", CardState::Wait),
        ("未开始", CardState::Wait),
        ("排队中", CardState::Wait),
        ("排队", CardState::Wait),
    ] {
        if trimmed.starts_with(prefix) {
            return Some(state);
        }
    }
    None
}

fn classify_exact(lower: &str, original: &str) -> Option<CardState> {
    match lower {
        "ok" | "pass" | "passed" | "passing" | "done" | "success" | "succeeded" | "complete"
        | "completed" | "ready" | "fixed" | "resolved" | "healthy" | "green" | "merged" | "yes" => {
            Some(CardState::Ok)
        }
        "fail" | "failed" | "failing" | "error" | "err" | "broken" | "crash" | "crashed"
        | "bad" | "down" | "rejected" | "red" => Some(CardState::Fail),
        "warn" | "warning" | "warnings" | "flaky" | "slow" | "degraded" | "partial" | "caution"
        | "attention" | "amber" | "yellow" => Some(CardState::Warn),
        "run" | "running" | "in progress" | "in-progress" | "in_progress" | "working"
        | "active" | "building" | "testing" | "deploying" | "loading" | "ongoing" | "started" => {
            Some(CardState::Run)
        }
        "skip" | "skipped" | "ignored" | "omitted" | "bypassed" | "n/a" | "na" | "muted" => {
            Some(CardState::Skip)
        }
        "wait" | "waiting" | "pending" | "queued" | "todo" | "planned" | "scheduled"
        | "upcoming" | "not started" | "not-started" | "idle" | "open" => Some(CardState::Wait),
        _ => match original {
            "✓" | "✔" | "✅" | "通过" | "已通过" | "成功" | "完成" | "已完成" | "正常"
            | "已修复" | "已解决" | "达标" | "合格" | "完了" => Some(CardState::Ok),
            "×" | "✗" | "✘" | "❌" | "失败" | "错误" | "报错" | "异常" | "不通过" | "未通过"
            | "挂了" | "故障" | "中断" => Some(CardState::Fail),
            "⚠" | "⚠️" | "警告" | "注意" | "不稳定" | "变慢" | "降级" | "部分通过" | "偏高"
            | "风险" => Some(CardState::Warn),
            "进行中" | "运行中" | "执行中" | "处理中" | "正在" | "构建中" | "测试中" | "部署中" => {
                Some(CardState::Run)
            }
            "跳过" | "已跳过" | "忽略" | "已忽略" | "未运行" | "略过" | "—" | "–" => {
                Some(CardState::Skip)
            }
            "等待" | "等待中" | "待办" | "待处理" | "排队" | "排队中" | "未开始" | "计划中"
            | "待定" | "待执行" => Some(CardState::Wait),
            _ => None,
        },
    }
}

pub(super) fn state_color(state: CardState, t: Theme) -> Hsla {
    match state {
        CardState::Ok => t.c("success"),
        CardState::Fail => t.c("danger"),
        CardState::Warn => t.c("tone-amber"),
        CardState::Run => t.c("thread-fox"),
        CardState::Skip => t.c("text-tertiary"),
        CardState::Wait => t.c("text-disabled"),
    }
}

pub(super) fn state_tint(state: CardState, t: Theme) -> Hsla {
    match state {
        CardState::Ok => t.c("success-tint"),
        CardState::Fail => t.c("danger-tint"),
        CardState::Warn => t.c("tone-amber-fill"),
        CardState::Run => t.c("thread-fox-halo"),
        CardState::Skip => t.c("bg-subtle"),
        CardState::Wait => t.c("bg-hover"),
    }
}

pub(super) fn state_check_label(state: CardState, t: Theme) -> &'static str {
    match state {
        CardState::Ok => t.tr("Passed", "通过"),
        CardState::Fail => t.tr("Failed", "失败"),
        CardState::Warn => t.tr("Warning", "警告"),
        CardState::Run => t.tr("Running", "运行中"),
        CardState::Skip => t.tr("Skipped", "跳过"),
        CardState::Wait => t.tr("Waiting", "等待"),
    }
}

pub(super) fn state_step_label(state: CardState, t: Theme) -> &'static str {
    match state {
        CardState::Ok => t.tr("Done", "已完成"),
        CardState::Fail => t.tr("Failed", "失败"),
        CardState::Warn => t.tr("Attention", "需注意"),
        CardState::Run => t.tr("In progress", "进行中"),
        CardState::Skip => t.tr("Skipped", "已跳过"),
        CardState::Wait => t.tr("Waiting", "等待中"),
    }
}

pub(super) fn state_icon(state: CardState, size_px: f32, t: Theme) -> Div {
    let color = state_color(state, t);
    let box_div = div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(size_px));
    match state {
        CardState::Ok => box_div.child(icon("CheckmarkCircle02Icon", size_px, color)),
        CardState::Fail => box_div.child(icon("CancelCircleIcon", size_px, color)),
        CardState::Warn => box_div.child(icon("Alert02Icon", size_px, color)),
        CardState::Run => box_div.child(icon("Loading03Icon", size_px, color)),
        CardState::Skip => {
            let ring = (size_px - 2.0).max(10.0);
            box_div.child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(ring))
                    .rounded(px(999.0))
                    .border_1()
                    .border_color(t.c("border-strong"))
                    .child(icon("MinusSignIcon", (ring * 0.62).max(8.0), color)),
            )
        }
        CardState::Wait => {
            let ring = (size_px - 2.5).max(10.0);
            box_div.child(
                div()
                    .size(px(ring))
                    .rounded(px(999.0))
                    .border(px(1.5))
                    .border_color(t.c("border-strong")),
            )
        }
    }
}

pub(super) fn state_pill(text: &str, state: CardState, t: Theme) -> Div {
    let fg = state_color(state, t);
    let bg = state_tint(state, t);
    let label = plain_cell(text);
    row()
        .flex_none()
        .gap(px(5.0))
        .px(px(7.5))
        .py(px(2.0))
        .rounded(px(999.0))
        .bg(bg)
        .border_1()
        .border_color(fg.opacity(if t.dark { 0.28 } else { 0.18 }))
        .child(div().flex_none().size(px(6.0)).rounded(px(999.0)).bg(fg))
        .child(
            div()
                .text_size(px(11.5 * t.ui_scale()))
                .line_height(px(15.0 * t.ui_scale()))
                .font_weight(text_medium(&label))
                .text_color(fg)
                .child(label),
        )
}

/// Strips inline Markdown formatting for plain-text measuring, comparison, and copy.
pub(super) fn plain_cell(raw: &str) -> String {
    let (plain, _) = parse_inline_markdown(raw);
    plain
}

/// Parses the first signed decimal number from a formatted cell (e.g. "$1,240.5", "−12%", "512 MB").
pub(super) fn to_number(raw: &str) -> Option<f64> {
    let cleaned = plain_cell(raw);
    let s = cleaned.trim();
    if s.is_empty() {
        return None;
    }
    let mut chars = s.char_indices().peekable();
    let mut sign = 1.0_f64;
    let mut found_digit = false;
    let mut buf = String::new();

    while let Some(&(_, ch)) = chars.peek() {
        if ch.is_ascii_digit() {
            break;
        }
        if matches!(ch, '-' | '−' | '–') {
            chars.next();
            if chars
                .peek()
                .is_some_and(|&(_, next)| next.is_ascii_digit() || next == '.')
            {
                sign = -1.0;
                break;
            }
            continue;
        }
        if ch == '+' {
            chars.next();
            if chars
                .peek()
                .is_some_and(|&(_, next)| next.is_ascii_digit() || next == '.')
            {
                break;
            }
            continue;
        }
        if ch == '.' {
            let mut lookahead = chars.clone();
            lookahead.next();
            if lookahead
                .peek()
                .is_some_and(|&(_, next)| next.is_ascii_digit())
            {
                break;
            }
        }
        chars.next();
    }

    let mut seen_dot = false;
    for (_, ch) in chars {
        if ch.is_ascii_digit() {
            found_digit = true;
            buf.push(ch);
        } else if ch == ',' && found_digit {
            continue;
        } else if ch == '.' && !seen_dot {
            seen_dot = true;
            buf.push(ch);
        } else {
            break;
        }
    }
    if !found_digit {
        return None;
    }
    let val = buf.parse::<f64>().ok()?;
    val.is_finite().then_some(val * sign)
}

/// Extracts the unit from a formatted numeric cell (trailing unit preferred, else leading currency).
pub(super) fn unit_of(raw: &str) -> String {
    let cleaned = plain_cell(raw);
    let s = cleaned.trim();
    if s.is_empty() {
        return String::new();
    }
    let mut start = None;
    let mut end = 0usize;
    let mut seen_dot = false;
    for (idx, ch) in s.char_indices() {
        if start.is_none() {
            if ch.is_ascii_digit() {
                start = Some(idx);
                end = idx + ch.len_utf8();
            }
        } else if ch.is_ascii_digit() || ch == ',' {
            end = idx + ch.len_utf8();
        } else if ch == '.' && !seen_dot {
            seen_dot = true;
            end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    let Some(num_start) = start else {
        return String::new();
    };
    let trailing = s[end..].trim();
    if !trailing.is_empty() {
        return trailing.to_owned();
    }
    let leading = s[..num_start]
        .trim()
        .trim_end_matches(['-', '−', '–', '+'])
        .trim();
    if is_currency(leading) {
        return leading.to_owned();
    }
    String::new()
}

pub(super) fn is_currency(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    matches!(
        trimmed,
        "$" | "€"
            | "£"
            | "¥"
            | "￥"
            | "₩"
            | "₹"
            | "US$"
            | "HK$"
            | "NT$"
            | "CA$"
            | "AU$"
            | "C$"
            | "A$"
            | "S$"
    ) || matches!(
        trimmed.to_ascii_uppercase().as_str(),
        "USD" | "EUR" | "GBP" | "CNY" | "RMB" | "JPY" | "CHF"
    )
}

/// Returns true for units where a strictly smaller numeric value is better (latency, size, cost).
pub(super) fn less_is_better(unit: &str) -> bool {
    let u = unit.trim();
    if u.is_empty() {
        return false;
    }
    if is_currency(u) {
        return true;
    }
    let lower = u.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "ns" | "us"
            | "µs"
            | "μs"
            | "ms"
            | "s"
            | "sec"
            | "secs"
            | "second"
            | "seconds"
            | "min"
            | "mins"
            | "minute"
            | "minutes"
            | "h"
            | "hr"
            | "hrs"
            | "hour"
            | "hours"
            | "b"
            | "byte"
            | "bytes"
            | "kb"
            | "mb"
            | "gb"
            | "tb"
            | "kib"
            | "mib"
            | "gib"
            | "tib"
            | "w"
            | "mw"
            | "kw"
            | "g"
            | "kg"
            | "usd"
            | "cny"
            | "rmb"
            | "eur"
            | "gbp"
            | "jpy"
            | "errors"
            | "error"
            | "bugs"
            | "bug"
            | "hops"
    ) {
        return true;
    }
    if lower.starts_with("$/")
        || lower.starts_with("€/")
        || lower.starts_with("£/")
        || lower.starts_with("¥/")
        || lower.starts_with("￥/")
        || lower.starts_with("usd/")
    {
        return true;
    }
    matches!(
        u,
        "毫秒" | "秒" | "分钟" | "小时" | "字节" | "元" | "元/月" | "元/年" | "美元" | "美元/月"
    )
}

pub(super) fn focus_of(card: &ReplyCard, names: &[String]) -> Option<String> {
    let focus = card.option("focus").trim();
    if !focus.is_empty() && names.iter().any(|n| n == focus) {
        return Some(focus.to_owned());
    }
    let title = card.title();
    if title.is_empty() {
        return None;
    }
    let mut matched = names
        .iter()
        .filter(|name| name.chars().count() > 1 && title.contains(name.as_str()));
    let first = matched.next()?;
    if matched.next().is_some() {
        None
    } else {
        Some(first.clone())
    }
}

pub(super) fn estimate_width(text: &str, font_px: f32, bold: bool) -> f32 {
    let mut units = 0.0_f32;
    for ch in text.chars() {
        units += if is_wide_char(ch) {
            1.0
        } else if ch.is_ascii_digit() {
            0.60
        } else if matches!(ch, 'W' | 'M' | '@' | '%' | '#' | '&') {
            0.80
        } else if matches!(
            ch,
            'i' | 'l' | 'I' | '!' | '|' | '.' | ',' | ':' | ';' | '\'' | ' ' | '`'
        ) {
            0.34
        } else if ch.is_ascii_uppercase() {
            0.68
        } else {
            0.56
        };
    }
    units * font_px * if bold { 1.06 } else { 1.0 }
}

fn is_wide_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x1100..=0x115F
            | 0x2E80..=0x303E
            | 0x3041..=0x33FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE6F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct InlineSpan {
    pub(super) range: Range<usize>,
    pub(super) bold: bool,
    pub(super) italic: bool,
    pub(super) strike: bool,
    pub(super) code: bool,
    pub(super) link: bool,
}

/// Parses lightweight inline Markdown (`**bold**`, `*italic*`, `` `code` ``, `~~strike~~`, `[label](url)`).
pub(super) fn parse_inline_markdown(input: &str) -> (String, Vec<InlineSpan>) {
    let mut out = String::with_capacity(input.len());
    let mut spans = Vec::new();
    let mut i = 0usize;
    let bytes = input.as_bytes();

    while i < input.len() {
        let rest = &input[i..];

        // Inline code: `...`
        if rest.starts_with('`') {
            if let Some(rel_end) = rest[1..].find('`') {
                let inner = &rest[1..1 + rel_end];
                if !inner.is_empty() {
                    let start = out.len();
                    out.push_str(inner);
                    spans.push(InlineSpan {
                        range: start..out.len(),
                        bold: false,
                        italic: false,
                        strike: false,
                        code: true,
                        link: false,
                    });
                    i += rel_end + 2;
                    continue;
                }
            }
        }

        // Bold: **...** or __...__
        if rest.starts_with("**") || rest.starts_with("__") {
            let delim = &rest[..2];
            if let Some(rel_end) = rest[2..].find(delim) {
                let inner = &rest[2..2 + rel_end];
                if !inner.is_empty() && !inner.starts_with(' ') && !inner.ends_with(' ') {
                    let start = out.len();
                    out.push_str(inner);
                    spans.push(InlineSpan {
                        range: start..out.len(),
                        bold: true,
                        italic: false,
                        strike: false,
                        code: false,
                        link: false,
                    });
                    i += rel_end + 4;
                    continue;
                }
            }
        }

        // Strikethrough: ~~...~~
        if rest.starts_with("~~") {
            if let Some(rel_end) = rest[2..].find("~~") {
                let inner = &rest[2..2 + rel_end];
                if !inner.is_empty() {
                    let start = out.len();
                    out.push_str(inner);
                    spans.push(InlineSpan {
                        range: start..out.len(),
                        bold: false,
                        italic: false,
                        strike: true,
                        code: false,
                        link: false,
                    });
                    i += rel_end + 4;
                    continue;
                }
            }
        }

        // Link: [label](url)
        if rest.starts_with('[') {
            if let Some(close_bracket) = rest[1..].find("](") {
                let label = &rest[1..1 + close_bracket];
                let after_open = &rest[1 + close_bracket + 2..];
                if let Some(close_paren) = after_open.find(')') {
                    let url = after_open[..close_paren].trim();
                    if !label.is_empty() && !url.is_empty() {
                        let start = out.len();
                        out.push_str(label);
                        spans.push(InlineSpan {
                            range: start..out.len(),
                            bold: false,
                            italic: false,
                            strike: false,
                            code: false,
                            link: true,
                        });
                        i += 1 + close_bracket + 2 + close_paren + 1;
                        continue;
                    }
                }
            }
        }

        // Italic: *...* (avoid breaking arithmetic like "2 * 3")
        if rest.starts_with('*') && !rest.starts_with("**") {
            let prev_space = i == 0 || bytes[i - 1].is_ascii_whitespace();
            if prev_space {
                if let Some(rel_end) = rest[1..].find('*') {
                    let inner = &rest[1..1 + rel_end];
                    if !inner.is_empty()
                        && !inner.starts_with(' ')
                        && !inner.ends_with(' ')
                        && !inner.contains('\n')
                    {
                        let start = out.len();
                        out.push_str(inner);
                        spans.push(InlineSpan {
                            range: start..out.len(),
                            bold: false,
                            italic: true,
                            strike: false,
                            code: false,
                            link: false,
                        });
                        i += rel_end + 2;
                        continue;
                    }
                }
            }
        }

        let Some(ch) = rest.chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }

    (out, spans)
}

pub(super) fn card_text(raw: &str, base_weight: Option<FontWeight>, t: Theme) -> StyledText {
    let (plain, spans) = parse_inline_markdown(raw);
    if spans.is_empty() && base_weight.is_none() {
        return StyledText::new(SharedString::from(plain));
    }
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> =
        Vec::with_capacity(spans.len() * 2 + 1);
    let mut cursor = 0usize;

    for span in spans {
        if span.range.start >= span.range.end || span.range.end > plain.len() {
            continue;
        }
        if let Some(weight) = base_weight
            && cursor < span.range.start
        {
            highlights.push((
                cursor..span.range.start,
                HighlightStyle {
                    font_weight: Some(weight),
                    ..Default::default()
                },
            ));
        }
        let mut hs = HighlightStyle::default();
        if span.code {
            hs.color = Some(t.c("code-inline"));
            hs.background_color = Some(t.c("bg-code-inline"));
        } else if span.link {
            hs.color = Some(t.c("link"));
        } else if span.bold {
            hs.color = Some(t.c("shell-strong"));
        }
        if span.bold {
            hs.font_weight = Some(FontWeight::SEMIBOLD);
        } else if let Some(weight) = base_weight {
            hs.font_weight = Some(weight);
        }
        if span.italic {
            hs.font_style = Some(FontStyle::Italic);
        }
        if span.strike {
            hs.color = Some(t.c("text-tertiary"));
            hs.strikethrough = Some(StrikethroughStyle {
                thickness: px(1.0),
                color: Some(t.c("text-tertiary")),
            });
        }
        if hs != HighlightStyle::default() {
            highlights.push((span.range.clone(), hs));
        }
        cursor = span.range.end;
    }

    if let Some(weight) = base_weight
        && cursor < plain.len()
    {
        highlights.push((
            cursor..plain.len(),
            HighlightStyle {
                font_weight: Some(weight),
                ..Default::default()
            },
        ));
    }

    if highlights.is_empty() {
        StyledText::new(SharedString::from(plain))
    } else {
        StyledText::new(SharedString::from(plain)).with_highlights(highlights)
    }
}

pub(super) fn wait_bar(
    id: impl Into<ElementId>,
    width_px: Option<f32>,
    height_px: f32,
    t: Theme,
) -> AnyElement {
    let base = div()
        .h(px(height_px))
        .rounded(px((height_px * 0.32).clamp(4.0, 8.0)))
        .when_some(width_px, |el, w| el.w(px(w)))
        .when(width_px.is_none(), |el| el.w_full());
    let fill = t.c("bg-subtle");
    if t.reduce_motion {
        return base.bg(fill).into_any_element();
    }
    base.with_animation(
        id,
        Animation::new(Duration::from_millis(1450))
            .repeat_synced()
            .with_steps(24),
        move |el, p| {
            let wave = 1.0 - (p * 2.0 - 1.0).abs();
            let alpha = 0.48 + 0.44 * wave;
            el.bg(fill.opacity(alpha))
        },
    )
    .into_any_element()
}

pub(super) fn wait_rows(
    id_prefix: &'static str,
    card_id: usize,
    count: usize,
    height_px: f32,
    t: Theme,
) -> Vec<AnyElement> {
    (0..count)
        .map(|i| {
            wait_bar(
                (id_prefix, ((card_id as u64) << 8) | (i as u64)),
                None,
                height_px,
                t,
            )
        })
        .collect()
}

pub(super) fn more_button(
    id: impl Into<ElementId>,
    open: bool,
    more_label: String,
    t: Theme,
    on_toggle: impl Fn(&mut Workbench, &mut Context<Workbench>) + 'static,
    cx: &mut Context<Workbench>,
) -> Div {
    let label = if open {
        t.tr("Show less", "收起").to_owned()
    } else {
        more_label
    };
    let chevron = if open {
        "ArrowUp01Icon"
    } else {
        "ArrowDown01Icon"
    };
    div().pt(px(4.0)).child(
        row()
            .id(id)
            .role(Role::Button)
            .aria_label(label.clone())
            .aria_expanded(open)
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| s.border_1().border_color(t.c("focus-ring-color")))
            .gap(px(5.0))
            .px(px(9.0))
            .py(px(5.0))
            .rounded(px(7.0))
            .cursor_pointer()
            .text_size(px(12.0 * t.ui_scale()))
            .line_height(px(16.0 * t.ui_scale()))
            .font_weight(text_medium(&label))
            .text_color(t.c("text-secondary"))
            .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                on_toggle(this, cx);
            }))
            .child(label)
            .child(icon(chevron, 13.0, t.c("text-tertiary"))),
    )
}

pub(super) fn span_text(minutes: i32, t: Theme) -> String {
    let total = minutes.max(0);
    let hours = total / 60;
    let rest = total % 60;
    if hours == 0 {
        if t.zh {
            format!("{rest} 分钟")
        } else {
            format!("{rest} min")
        }
    } else if rest == 0 {
        if t.zh {
            format!("{hours} 小时")
        } else {
            format!("{hours}h")
        }
    } else if t.zh {
        format!("{hours} 小时 {rest} 分钟")
    } else {
        format!("{hours}h {rest}m")
    }
}
