//! `ui checks` card: test/check/review summary with discrete cells or
//! proportional bar, interactive state-filter legend, quiet-pass folding, and
//! expected/received diff-tinted output blocks.

use gpui::{
    Context, Div, FontWeight, InteractiveElement as _, MouseButton, ParentElement as _, Role,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _,
    px, relative,
};
use gpui_component::tooltip::Tooltip;

use crate::{
    Workbench,
    reply_cards::ReplyCard,
    ui::{Theme, col, icon, row, text_medium},
};

use super::common::{
    CardState, InfoCardState, MONO_FONT, card_text, more_button, state_check_label, state_color,
    state_icon, state_of, state_tint, wait_rows,
};

pub(super) const PARTS: [CardState; 6] = [
    CardState::Ok,
    CardState::Warn,
    CardState::Fail,
    CardState::Run,
    CardState::Skip,
    CardState::Wait,
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CheckItem {
    pub(super) name: String,
    pub(super) state: CardState,
    pub(super) count: usize,
    pub(super) parts: bool,
    pub(super) detail: String,
    pub(super) aside: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct CheckCounts {
    pub(super) ok: u128,
    pub(super) warn: u128,
    pub(super) fail: u128,
    pub(super) run: u128,
    pub(super) skip: u128,
    pub(super) wait: u128,
}

impl CheckCounts {
    pub(super) fn get(&self, state: CardState) -> u128 {
        match state {
            CardState::Ok => self.ok,
            CardState::Warn => self.warn,
            CardState::Fail => self.fail,
            CardState::Run => self.run,
            CardState::Skip => self.skip,
            CardState::Wait => self.wait,
        }
    }

    fn add(&mut self, state: CardState, n: usize) {
        // A card can contain multiple individually valid machine-sized counts.
        let n = n as u128;
        match state {
            CardState::Ok => self.ok += n,
            CardState::Warn => self.warn += n,
            CardState::Fail => self.fail += n,
            CardState::Run => self.run += n,
            CardState::Skip => self.skip += n,
            CardState::Wait => self.wait += n,
        }
    }

    pub(super) fn total(&self) -> u128 {
        self.ok + self.warn + self.fail + self.run + self.skip + self.wait
    }
}

fn looks_like_duration(cell: &str) -> bool {
    let s = cell.trim();
    if s.is_empty() || s.len() > 24 || !s.chars().any(|c| c.is_ascii_digit()) {
        return false;
    }
    let lower = s.to_ascii_lowercase();
    let suffixes = ["ms", "s", "sec", "min", "m", "h", "毫秒", "秒", "分钟"];
    suffixes.iter().any(|suf| {
        lower.strip_suffix(suf).map(str::trim).is_some_and(|head| {
            !head.is_empty()
                && head
                    .chars()
                    .all(|c| c.is_ascii_digit() || matches!(c, '.' | ':' | ' ' | 'm' | 'h'))
        })
    })
}

/// Extracts an aggregate count from a state/count cell such as "12 passed", "3/3", or "24 通过".
fn extract_count(cell: &str) -> Option<(usize, bool)> {
    let s = cell.trim();
    if s.is_empty() {
        return None;
    }
    // Check ratio form "12/12" or "12 / 12".
    if let Some((left, right)) = s.split_once('/') {
        let a = first_uint(left);
        let b = first_uint(right);
        if let (Some(n), Some(total)) = (a, b)
            && n > 0
            && total > 0
        {
            return Some((n, true));
        }
    }
    let n = first_uint(s)?;
    if n > 1 && !looks_like_duration(s) {
        Some((n, false))
    } else {
        None
    }
}

fn first_uint(s: &str) -> Option<usize> {
    let mut digits = String::new();
    for ch in s.chars() {
        if ch.is_ascii_digit() {
            digits.push(ch);
        } else if !digits.is_empty() {
            break;
        }
    }
    digits.parse::<usize>().ok()
}

pub(super) fn read_checks(card: &ReplyCard) -> Vec<CheckItem> {
    card.rows
        .iter()
        .map(|r| {
            let name = r.first().map_or("", String::as_str).trim().to_owned();
            let col1 = r.get(1).map_or("", String::as_str).trim();
            let col2 = r.get(2).map_or("", String::as_str).trim();

            let (state_col, state) = if let Some(st) = state_of(col1) {
                (1usize, st)
            } else if let Some(st) = state_of(col2) {
                (2usize, st)
            } else {
                (1usize, CardState::Wait)
            };

            let state_cell = r.get(state_col).map_or("", String::as_str).trim();
            let (mut count, mut parts) = extract_count(state_cell).unwrap_or((1, false));

            let mut details = Vec::new();
            let mut asides = Vec::new();

            for (c_ix, raw) in r.iter().enumerate().skip(1) {
                if c_ix == state_col {
                    continue;
                }
                let cell = raw.trim();
                if cell.is_empty() {
                    continue;
                }
                if count == 1
                    && cell.chars().all(|c| c.is_ascii_digit())
                    && let Ok(n) = cell.parse::<usize>()
                    && n > 1
                {
                    count = n;
                    parts = true;
                    continue;
                }
                if looks_like_duration(cell) {
                    asides.push(cell.to_owned());
                } else {
                    details.push(cell.to_owned());
                }
            }

            CheckItem {
                name,
                state,
                count: count.max(1),
                parts,
                detail: details.join(" · "),
                aside: asides.join(" · "),
            }
        })
        .collect()
}

pub(super) fn count_checks(checks: &[CheckItem]) -> CheckCounts {
    let mut sum = CheckCounts::default();
    for check in checks {
        sum.add(check.state, check.count);
    }
    sum
}

pub(super) fn split_detail_lines(detail: &str) -> Vec<String> {
    if detail.is_empty() {
        return Vec::new();
    }
    let normalized = detail
        .replace("\\n", "\n")
        .replace("<br/>", "\n")
        .replace("<br />", "\n")
        .replace("<br>", "\n")
        .replace("<BR>", "\n");
    normalized
        .split('\n')
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

pub(super) fn is_received_line(line: &str) -> bool {
    let trimmed = line.trim();
    let lower = trimmed.to_ascii_lowercase();
    trimmed.starts_with('+')
        || trimmed.starts_with("实际")
        || trimmed.starts_with("收到")
        || trimmed.starts_with("得到")
        || lower.starts_with("received")
        || lower.starts_with("actual")
        || lower == "got"
        || lower.starts_with("got ")
        || lower.starts_with("got:")
}

fn is_expected_line(line: &str) -> bool {
    let trimmed = line.trim();
    let lower = trimmed.to_ascii_lowercase();
    trimmed.starts_with('-')
        || trimmed.starts_with("期望")
        || trimmed.starts_with("预期")
        || lower.starts_with("expected")
        || lower.starts_with("want")
}

pub(super) fn render(
    card: &ReplyCard,
    id: usize,
    width: f32,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let checks = read_checks(card);
    let sum = count_checks(&checks);
    let active_parts: Vec<CardState> = PARTS
        .into_iter()
        .filter(|part| sum.get(*part) > 0)
        .collect();
    let total = sum.total();

    let (open_all, active_filter) = cx
        .try_global::<InfoCardState>()
        .map_or((false, None), |st| {
            (st.is_checks_open(id), st.checks_filter(id))
        });
    let active_filter = active_filter.filter(|f| sum.get(*f) > 0);

    let loud: Vec<&CheckItem> = checks.iter().filter(|c| c.state != CardState::Ok).collect();
    let quiet: Vec<&CheckItem> = checks.iter().filter(|c| c.state == CardState::Ok).collect();
    let folds = active_filter.is_none()
        && card.done
        && !loud.is_empty()
        && !quiet.is_empty()
        && !card.option("open").eq_ignore_ascii_case("all");

    let shown: Vec<&CheckItem> = if let Some(filter) = active_filter {
        checks.iter().filter(|c| c.state == filter).collect()
    } else if folds && !open_all {
        loud.clone()
    } else {
        loud.iter().chain(quiet.iter()).copied().collect()
    };

    let quiet_count: u128 = quiet
        .iter()
        .map(|c| if c.parts { 1 } else { c.count as u128 })
        .sum();
    let scale = t.ui_scale();
    let narrow = width < 360.0;

    let mut root = col().w_full().min_w_0().gap(px(8.0));

    // Top health strip: discrete cells when <= 90, proportional bar when > 90.
    if total > 0 {
        let strip = if total > 90 {
            let mut bar = row()
                .w_full()
                .h(px(7.5))
                .rounded(px(999.0))
                .overflow_hidden()
                .bg(t.c("bg-subtle"));
            for part in &active_parts {
                let frac = sum.get(*part) as f32 / total as f32;
                bar = bar.child(
                    div()
                        .h_full()
                        .w(relative(frac))
                        .min_w(px(2.0))
                        .bg(state_color(*part, t)),
                );
            }
            bar
        } else {
            let gap = if total > 45 { 1.0 } else { 2.0 };
            let mut cells = row().w_full().h(px(8.0)).gap(px(gap));
            for part in &active_parts {
                let color = state_color(*part, t);
                for _ in 0..sum.get(*part) {
                    cells = cells.child(div().flex_1().h_full().rounded(px(2.0)).bg(color));
                }
            }
            cells
        };
        root = root.child(strip);
    }

    // Interactive legend + optional run time.
    let time_setting = card.option("time").trim();
    if !active_parts.is_empty() || !time_setting.is_empty() {
        let mut legend = row().w_full().min_w_0().flex_wrap().gap(px(6.0));
        for (p_ix, part) in active_parts.iter().copied().enumerate() {
            let count = sum.get(part);
            let selected = active_filter == Some(part);
            let fg = state_color(part, t);
            let label = state_check_label(part, t);
            let tip = if selected {
                SharedString::from(t.tr("Show all checks", "显示全部检查项"))
            } else if t.zh {
                SharedString::from(format!("仅看{label}"))
            } else {
                SharedString::from(format!("Filter: {label}"))
            };
            legend = legend.child(
                row()
                    .id(("rc-chk-leg", ((id as u64) << 4) | (p_ix as u64)))
                    .role(Role::Button)
                    .aria_label(format!("{label} {count}"))
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.border_1().border_color(t.c("focus-ring-color")))
                    .gap(px(5.0))
                    .px(px(7.0))
                    .py(px(2.5))
                    .rounded(px(999.0))
                    .cursor_pointer()
                    .when(selected, |d| {
                        d.bg(state_tint(part, t))
                            .border_1()
                            .border_color(fg.opacity(0.45))
                    })
                    .when(!selected, |d| {
                        d.bg(t.c("bg-subtle"))
                            .border_1()
                            .border_color(t.c("border-subtle"))
                            .hover(|s| s.bg(t.c("bg-hover")))
                    })
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.stop_propagation();
                        cx.default_global::<InfoCardState>()
                            .toggle_checks_filter(id, part);
                        cx.notify();
                    }))
                    .child(div().size(px(6.5)).rounded(px(999.0)).bg(fg))
                    .child(
                        div()
                            .text_size(px(11.5 * scale))
                            .text_color(t.c("text-secondary"))
                            .child(label),
                    )
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(11.5 * scale))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(count.to_string()),
                    ),
            );
        }
        if !time_setting.is_empty() {
            legend = legend.child(
                row()
                    .ml_auto()
                    .flex_none()
                    .gap(px(4.0))
                    .text_size(px(11.5 * scale))
                    .font_family(MONO_FONT)
                    .text_color(t.c("text-tertiary"))
                    .child(icon("Clock01Icon", 12.0, t.c("text-tertiary")))
                    .child(time_setting.to_owned()),
            );
        }
        root = root.child(legend);
    }

    // Check rows.
    let mut rows_col = col().w_full().min_w_0();
    for (r_ix, check) in shown.iter().enumerate() {
        rows_col = rows_col.child(render_check_row(check, r_ix > 0, narrow, t));
    }
    if !card.done {
        for w in wait_rows("rc-chk-wait", id, 1, 38.0, t) {
            rows_col = rows_col.child(div().pt(px(6.0)).child(w));
        }
    }
    root = root.child(rows_col);

    // Fold / expand quiet passing checks.
    if folds {
        let more_label = if t.zh {
            format!("展开 {quiet_count} 项通过")
        } else {
            format!("Show {quiet_count} passed")
        };
        root = root.child(more_button(
            ("rc-chk-more", id),
            open_all,
            more_label,
            t,
            move |_, cx| {
                cx.default_global::<InfoCardState>().toggle_checks_open(id);
                cx.notify();
            },
            cx,
        ));
    }

    root
}

fn render_check_row(check: &CheckItem, top_border: bool, narrow: bool, t: Theme) -> Div {
    let scale = t.ui_scale();
    let lines = split_detail_lines(&check.detail);
    let first_line = lines.first().map(String::as_str).unwrap_or("");
    let output_lines = if lines.len() > 1 { &lines[1..] } else { &[] };

    let mut aside_parts = Vec::new();
    if check.count > 1 {
        aside_parts.push(if t.zh {
            format!("{} 项", check.count)
        } else {
            format!("{} checks", check.count)
        });
    }
    if !check.aside.is_empty() {
        aside_parts.push(check.aside.clone());
    }
    let aside = aside_parts.join(" · ");

    let mut body = col().flex_1().min_w_0().gap(px(3.0)).child(
        div()
            .min_w_0()
            .text_size(px(13.0 * scale))
            .line_height(px(18.5 * scale))
            .text_color(if check.state == CardState::Skip {
                t.c("text-secondary")
            } else {
                t.c("text-primary")
            })
            .child(card_text(&check.name, Some(text_medium(&check.name)), t)),
    );

    if !first_line.is_empty() {
        body = body.child(
            div()
                .min_w_0()
                .text_size(px(12.0 * scale))
                .line_height(px(17.5 * scale))
                .text_color(t.c("text-secondary"))
                .child(card_text(first_line, None, t)),
        );
    }

    if !output_lines.is_empty() {
        let mut out_box = col()
            .w_full()
            .min_w_0()
            .mt(px(3.0))
            .p(px(7.0))
            .gap(px(2.0))
            .rounded(px(6.0))
            .bg(t.c("bg-code-block"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .font_family(MONO_FONT)
            .text_size(px(11.5 * scale))
            .line_height(px(16.5 * scale));
        for line in output_lines {
            let received = is_received_line(line);
            let expected = !received && is_expected_line(line);
            out_box = out_box.child(
                div()
                    .w_full()
                    .min_w_0()
                    .px(px(5.0))
                    .py(px(1.0))
                    .rounded(px(4.0))
                    .when(received, |d| {
                        d.bg(t.c("danger-tint")).text_color(t.c("code-danger"))
                    })
                    .when(expected, |d| d.text_color(t.c("code-success")))
                    .when(!received && !expected, |d| {
                        d.text_color(t.c("text-secondary"))
                    })
                    .child(line.clone()),
            );
        }
        body = body.child(out_box);
    }

    if narrow && !aside.is_empty() {
        body = body.child(
            div()
                .font_family(MONO_FONT)
                .text_size(px(11.0 * scale))
                .text_color(t.c("text-tertiary"))
                .child(aside.clone()),
        );
    }

    let row_tint = match check.state {
        CardState::Fail => Some(t.c("danger-tint").opacity(0.45)),
        CardState::Warn => Some(t.c("tone-amber-fill").opacity(0.55)),
        _ => None,
    };

    row()
        .w_full()
        .min_w_0()
        .items_start()
        .gap(px(9.0))
        .px(px(8.0))
        .py(px(8.0))
        .rounded(px(7.0))
        .when_some(row_tint, |el, bg| el.bg(bg))
        .hover(|s| s.bg(t.c("bg-hover")))
        .when(top_border, |el| {
            el.border_t_1().border_color(t.c("border-subtle"))
        })
        .child(div().pt(px(1.5)).child(state_icon(check.state, 15.5, t)))
        .child(body)
        .when(!narrow && !aside.is_empty(), |el| {
            el.child(
                div()
                    .flex_none()
                    .pt(px(2.0))
                    .font_family(MONO_FONT)
                    .text_size(px(11.5 * scale))
                    .text_color(t.c("text-tertiary"))
                    .child(aside),
            )
        })
}
