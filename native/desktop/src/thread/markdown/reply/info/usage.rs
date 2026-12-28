//! `ui usage` card: quota and capacity meters with cross-unit normalization
//! (MB/GB, MiB/GiB, K/M, Chinese wan/yi), semantic fullness thresholds,
//! duplicate-unit elision, and narrow-window stacking.

use gpui::{
    Context, Div, FontWeight, InteractiveElement as _, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _, px, relative,
};
use gpui_component::tooltip::Tooltip;

use crate::{
    Workbench,
    reply_cards::ReplyCard,
    ui::{Theme, col, row, text_medium},
};

use super::common::{MONO_FONT, card_text, plain_cell, to_number, unit_of, wait_rows};

const WARN_PERCENT: f64 = 75.0;
const BAD_PERCENT: f64 = 90.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UsageLevel {
    Normal,
    Warn,
    Bad,
}

fn unit_scale(unit: &str) -> Option<f64> {
    match unit.trim().to_ascii_uppercase().as_str() {
        "B" => Some(1.0),
        "KB" => Some(1e3),
        "MB" => Some(1e6),
        "GB" => Some(1e9),
        "TB" => Some(1e12),
        "KIB" => Some(1024.0),
        "MIB" => Some(1024.0 * 1024.0),
        "GIB" => Some(1024.0 * 1024.0 * 1024.0),
        "TIB" => Some(1024.0 * 1024.0 * 1024.0 * 1024.0),
        "K" => Some(1e3),
        "M" => Some(1e6),
        _ => match unit.trim() {
            "万" => Some(1e4),
            "亿" => Some(1e8),
            _ => None,
        },
    }
}

/// Computes used / limit percentage, normalizing compatible units such as MB of GB.
pub(super) fn percent_of(used: &str, limit: &str) -> Option<f64> {
    let a = to_number(used)?;
    let b = to_number(limit);
    let Some(b) = b.filter(|v| v.is_finite() && *v != 0.0) else {
        return used.trim().ends_with('%').then_some(a);
    };
    let from = unit_of(used);
    let to = unit_of(limit);
    let factor = if !from.is_empty()
        && !to.is_empty()
        && !from.eq_ignore_ascii_case(&to)
        && let (Some(sf), Some(st)) = (unit_scale(&from), unit_scale(&to))
    {
        sf / st
    } else {
        1.0
    };
    let pct = ((a * factor) / b) * 100.0;
    pct.is_finite().then_some(pct)
}

pub(super) fn usage_level(percent: Option<f64>) -> UsageLevel {
    match percent {
        Some(p) if p >= BAD_PERCENT => UsageLevel::Bad,
        Some(p) if p >= WARN_PERCENT => UsageLevel::Warn,
        _ => UsageLevel::Normal,
    }
}

pub(super) fn limit_column_of(card: &ReplyCard) -> usize {
    for (idx, name) in card.head.iter().enumerate().skip(1) {
        let trimmed = name.trim();
        let lower = trimmed.to_ascii_lowercase();
        let is_limit = [
            "上限", "总量", "总共", "额度", "限额", "容量", "limit", "total", "max", "quota",
            "capacity",
        ]
        .iter()
        .any(|prefix| lower.starts_with(prefix) || trimmed.starts_with(prefix))
            || lower == "of"
            || lower.starts_with("of ");
        if is_limit {
            return idx;
        }
    }
    2
}

fn is_bare_percent(cell: &str) -> bool {
    let s = cell.trim();
    let Some(num) = s.strip_suffix('%') else {
        return false;
    };
    let num = num.trim();
    !num.is_empty() && num.chars().all(|c| c.is_ascii_digit() || c == '.')
}

/// Strips a redundant leading percentage clause from a note because the percentage
/// already sits beside the progress meter.
pub(super) fn clean_usage_note(raw: &str) -> String {
    let mut s = raw.trim();
    for prefix in ["已占用", "占用", "已用", "used", "Used", "USED"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.trim_start();
            break;
        }
    }
    if let Some(rest) = s.strip_prefix('约') {
        s = rest.trim_start();
    }
    let bytes = s.as_bytes();
    let mut idx = 0usize;
    let mut digits = false;
    while idx < bytes.len() && (bytes[idx].is_ascii_digit() || bytes[idx] == b'.') {
        if bytes[idx].is_ascii_digit() {
            digits = true;
        }
        idx += 1;
    }
    if digits {
        let after_num = s[idx..].trim_start();
        if let Some(after_pct) = after_num.strip_prefix('%') {
            let after_pct = after_pct.trim_start();
            if let Some(first) = after_pct.chars().next()
                && matches!(first, '，' | ',' | '。' | ';' | '；' | ':' | '：')
            {
                let tail = after_pct[first.len_utf8()..].trim_start();
                if !tail.is_empty() {
                    return tail.to_owned();
                }
            }
        }
    }
    raw.trim().to_owned()
}

fn strip_duplicate_unit(used: &str) -> String {
    let trimmed = used.trim();
    let mut seen_digit = false;
    let mut end = 0usize;
    for (idx, ch) in trimmed.char_indices() {
        if !seen_digit {
            if ch.is_ascii_digit() {
                seen_digit = true;
                end = idx + ch.len_utf8();
            }
        } else if ch.is_ascii_digit() || matches!(ch, '.' | ',') {
            end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if seen_digit && end > 0 {
        trimmed[..end].trim().to_owned()
    } else {
        trimmed.to_owned()
    }
}

pub(super) fn render(
    card: &ReplyCard,
    id: usize,
    width: f32,
    t: Theme,
    _cx: &mut Context<Workbench>,
) -> Div {
    let limit_col = limit_column_of(card);
    let compact = width < 360.0;
    let scale = t.ui_scale();

    let mut list = col().w_full().min_w_0().gap(px(2.0));

    for (ix, row_data) in card.rows.iter().enumerate() {
        let name = row_data.first().map_or("", String::as_str);
        let used = row_data.get(1).map_or("", String::as_str);
        let limit = row_data.get(limit_col).map_or("", String::as_str);
        let percent = percent_of(used, limit);
        let level = usage_level(percent);

        let used_unit = unit_of(used);
        let limit_unit = unit_of(limit);
        let same_unit = !used_unit.is_empty() && used_unit.eq_ignore_ascii_case(&limit_unit);
        let has_numeric_limit = !limit.is_empty() && to_number(limit).is_some();

        let used_shown = if has_numeric_limit && same_unit {
            strip_duplicate_unit(used)
        } else {
            used.trim().to_owned()
        };

        let raw_note: Vec<&str> = row_data
            .iter()
            .enumerate()
            .filter_map(|(c, cell)| {
                (c > 1 && c != limit_col && !cell.trim().is_empty() && !is_bare_percent(cell))
                    .then_some(cell.trim())
            })
            .collect();
        let note = if raw_note.is_empty() {
            String::new()
        } else {
            clean_usage_note(&raw_note.join(" · "))
        };

        let bar_color = match level {
            UsageLevel::Bad => t.c("limit-bad"),
            UsageLevel::Warn => t.c("limit-warn"),
            UsageLevel::Normal => t.c("limit-ok"),
        };
        let pct_color = match level {
            UsageLevel::Bad => t.c("danger"),
            UsageLevel::Warn => t.c("tone-amber"),
            UsageLevel::Normal => t.c("text-primary"),
        };
        let pct_label =
            percent.map_or_else(|| "—".to_owned(), |p| format!("{}%", p.round() as i64));
        let frac = percent.map_or(0.0_f32, |p| (p as f32 / 100.0).clamp(0.0, 1.0));

        let tip = meter_tooltip(name, used, limit, percent, t);

        let ratio_el = row()
            .flex_none()
            .gap(px(8.0))
            .items_baseline()
            .when(has_numeric_limit, |r| {
                r.child(
                    row()
                        .gap(px(3.0))
                        .items_baseline()
                        .font_family(MONO_FONT)
                        .text_size(px(12.0 * scale))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("text-primary"))
                                .child(used_shown),
                        )
                        .child(
                            div()
                                .text_color(t.c("text-tertiary"))
                                .child(format!("/ {}", limit.trim())),
                        ),
                )
            })
            .child(
                div()
                    .min_w(px(36.0))
                    .text_right()
                    .font_family(MONO_FONT)
                    .text_size(px(12.0 * scale))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pct_color)
                    .child(pct_label),
            );

        let header = if compact {
            col()
                .w_full()
                .min_w_0()
                .gap(px(2.0))
                .child(
                    div()
                        .min_w_0()
                        .text_size(px(13.0 * scale))
                        .line_height(px(18.0 * scale))
                        .text_color(t.c("text-primary"))
                        .child(card_text(name, Some(text_medium(name)), t)),
                )
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .child(div())
                        .child(ratio_el),
                )
        } else {
            row()
                .w_full()
                .min_w_0()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(13.0 * scale))
                        .line_height(px(18.0 * scale))
                        .text_color(t.c("text-primary"))
                        .child(card_text(name, Some(text_medium(name)), t)),
                )
                .child(ratio_el)
        };

        let track = div()
            .w_full()
            .h(px(6.5))
            .rounded(px(999.0))
            .bg(t.c("bg-subtle"))
            .overflow_hidden()
            .when(frac > 0.0, |el| {
                el.child(
                    div()
                        .h_full()
                        .w(relative(frac))
                        .min_w(px(4.0))
                        .rounded(px(999.0))
                        .bg(bar_color),
                )
            });

        let item = col()
            .id(("rc-usage-row", ((id as u64) << 12) | (ix as u64)))
            .w_full()
            .min_w_0()
            .px(px(8.0))
            .py(px(8.0))
            .gap(px(6.0))
            .rounded(px(8.0))
            .hover(|s| s.bg(t.c("bg-hover")))
            .when(ix > 0, |el| {
                el.border_t_1().border_color(t.c("border-subtle"))
            })
            .when_some(tip, |el, text| {
                el.tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
            })
            .child(header)
            .child(track)
            .when(!note.is_empty(), |el| {
                el.child(
                    div()
                        .min_w_0()
                        .text_size(px(12.0 * scale))
                        .line_height(px(17.0 * scale))
                        .text_color(t.c("text-tertiary"))
                        .child(card_text(&note, None, t)),
                )
            });

        list = list.child(item);
    }

    if !card.done {
        let remaining = 3usize.saturating_sub(card.rows.len());
        if remaining > 0 {
            let mut waits = col().w_full().gap(px(8.0)).pt(px(4.0));
            for w in wait_rows("rc-usage-wait", id, remaining, 36.0, t) {
                waits = waits.child(w);
            }
            list = list.child(waits);
        }
    }

    div().w_full().min_w_0().child(list)
}

fn meter_tooltip(
    name: &str,
    used: &str,
    limit: &str,
    percent: Option<f64>,
    t: Theme,
) -> Option<SharedString> {
    let clean_name = plain_cell(name);
    let mut parts = Vec::new();
    if !clean_name.is_empty() {
        parts.push(clean_name);
    }
    if !used.trim().is_empty() && !limit.trim().is_empty() {
        parts.push(format!("{} / {}", used.trim(), limit.trim()));
    } else if !used.trim().is_empty() {
        parts.push(used.trim().to_owned());
    }
    if let Some(p) = percent {
        let pct_str = if (p - p.round()).abs() < 0.05 {
            format!("{}%", p.round() as i64)
        } else {
            format!("{p:.1}%")
        };
        if p < 100.0 {
            let rem = (100.0 - p).max(0.0);
            let rem_str = if (rem - rem.round()).abs() < 0.05 {
                format!("{}%", rem.round() as i64)
            } else {
                format!("{rem:.1}%")
            };
            parts.push(if t.zh {
                format!("已用 {pct_str} · 剩余 {rem_str}")
            } else {
                format!("{pct_str} used · {rem_str} left")
            });
        } else {
            parts.push(if t.zh {
                format!("已用 {pct_str}")
            } else {
                format!("{pct_str} used")
            });
        }
    }
    (!parts.is_empty()).then(|| SharedString::from(parts.join(" · ")))
}
