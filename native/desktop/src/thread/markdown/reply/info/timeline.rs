//! `ui timeline` card: dual-mode renderer supporting chronological event
//! timelines (with incident hurt-span red rails and auto-recovery detection)
//! and day schedules / agendas (with free-gap insertion, `now:` live marker,
//! remaining time badges, and overlap clash detection).

use gpui::{
    Context, Div, FontWeight, InteractiveElement as _, ParentElement as _, Styled as _, div,
    prelude::FluentBuilder as _, px,
};

use crate::{
    Workbench,
    reply_cards::ReplyCard,
    ui::{Theme, col, icon, row, text_medium},
};

use super::common::{MONO_FONT, card_text, estimate_width, span_text, wait_bar};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MomentTone {
    Bad,
    Ok,
    Warn,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Moment {
    pub(super) time: String,
    pub(super) what: String,
    pub(super) detail: String,
    pub(super) tone: Option<MomentTone>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Slot {
    pub(super) from: i32,
    pub(super) to: i32,
    pub(super) what: String,
    pub(super) detail: String,
    pub(super) state: String,
    pub(super) free: bool,
}

/// Finds the first clock time (`H:MM` or `HH:MM`) in `text`, returning
/// `(start_byte, end_byte, minutes_since_midnight)`.
fn find_clock(text: &str) -> Option<(usize, usize, i32)> {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b':' && i > 0 && i + 2 < bytes.len() {
            if bytes[i + 1].is_ascii_digit() && bytes[i + 2].is_ascii_digit() {
                let m_end = i + 3;
                let after_ok = m_end == bytes.len() || !bytes[m_end].is_ascii_digit();
                if after_ok && bytes[i - 1].is_ascii_digit() {
                    let h_start = if i >= 2
                        && bytes[i - 2].is_ascii_digit()
                        && (i == 2 || !bytes[i - 3].is_ascii_digit())
                    {
                        i - 2
                    } else if i == 1 || !bytes[i - 2].is_ascii_digit() {
                        i - 1
                    } else {
                        i += 1;
                        continue;
                    };
                    let hour: i32 = text[h_start..i].parse().ok()?;
                    let min: i32 = text[i + 1..m_end].parse().ok()?;
                    if (0..=24).contains(&hour)
                        && (0..=59).contains(&min)
                        && !(hour == 24 && min > 0)
                    {
                        return Some((h_start, m_end, hour * 60 + min));
                    }
                }
            }
        }
        i += 1;
    }
    None
}

pub(super) fn minutes_of(text: &str) -> Option<i32> {
    find_clock(text).map(|(_, _, mins)| mins)
}

pub(super) fn clock_of(minutes: i32) -> String {
    let clamped = minutes.clamp(0, 24 * 60);
    format!("{:02}:{:02}", clamped / 60, clamped % 60)
}

pub(super) fn parse_time_range(text: &str) -> Option<(i32, i32)> {
    let (_, first_end, from) = find_clock(text)?;
    let rest = text[first_end..].trim_start();
    let after_sep = if let Some(s) = rest.strip_prefix('-') {
        s
    } else if let Some(s) = rest.strip_prefix('–') {
        s
    } else if let Some(s) = rest.strip_prefix('—') {
        s
    } else if let Some(s) = rest.strip_prefix('~') {
        s
    } else if let Some(s) = rest.strip_prefix('～') {
        s
    } else if let Some(s) = rest.strip_prefix('到') {
        s
    } else if let Some(s) = rest.strip_prefix('至') {
        s
    } else if rest.get(..2).is_some_and(|s| s.eq_ignore_ascii_case("to")) {
        let next = &rest[2..];
        if next.is_empty() || next.starts_with(char::is_whitespace) {
            next
        } else {
            return None;
        }
    } else {
        return None;
    };
    let (_, _, to) = find_clock(after_sep.trim_start())?;
    Some((from, to))
}

pub(super) fn is_agenda(card: &ReplyCard) -> bool {
    if card.rows.is_empty() {
        return false;
    }
    let range_count = card
        .rows
        .iter()
        .filter(|r| parse_time_range(r.first().map_or("", String::as_str)).is_some())
        .count();
    range_count * 2 >= card.rows.len()
}

fn is_pure_clock(text: &str) -> bool {
    let trimmed = text.trim();
    find_clock(trimmed).is_some_and(|(s, e, _)| s == 0 && e == trimmed.len())
}

pub(super) fn moment_tone(cell: &str) -> Option<MomentTone> {
    let trimmed = cell.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    for prefix in [
        "坏", "故障", "异常", "严重", "出错", "失败", "中断", "障害", "bad", "down", "error",
        "fail", "outage", "broken",
    ] {
        if trimmed.starts_with(prefix) || lower.starts_with(prefix) {
            return Some(MomentTone::Bad);
        }
    }
    for prefix in [
        "好了",
        "已恢复",
        "恢复",
        "已修好",
        "修好",
        "已修复",
        "修复",
        "已解决",
        "解决",
        "復旧",
        "fixed",
        "resolved",
        "recovered",
        "restored",
    ] {
        if trimmed.starts_with(prefix) || lower.starts_with(prefix) {
            return Some(MomentTone::Ok);
        }
    }
    if lower == "ok"
        || lower
            .strip_prefix("ok")
            .is_some_and(|rest| rest.starts_with(|c: char| !c.is_ascii_alphanumeric()))
    {
        return Some(MomentTone::Ok);
    }
    for prefix in ["注意", "变慢", "警告", "warn", "degraded", "slow"] {
        if trimmed.starts_with(prefix) || lower.starts_with(prefix) {
            return Some(MomentTone::Warn);
        }
    }
    None
}

fn is_plain_state(cell: &str) -> bool {
    let trimmed = cell.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    matches!(lower.as_str(), "done" | "normal" | "ok" | "-")
        || matches!(trimmed, "正常" | "普通" | "完成" | "已完成" | "—" | "–")
}

fn mentions_recovery(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "恢复",
        "復旧",
        "recovered",
        "restored",
        "back to normal",
        "resolved",
    ]
    .iter()
    .any(|kw| text.contains(kw) || lower.contains(kw))
}

pub(super) fn read_moments(card: &ReplyCard) -> Vec<Moment> {
    let mut moments: Vec<Moment> = card
        .rows
        .iter()
        .map(|r| {
            let time = r.first().map_or("", String::as_str).trim().to_owned();
            let what = r.get(1).map_or("", String::as_str).trim().to_owned();
            let detail_col = r.get(2).map_or("", String::as_str).trim();
            let state_col = r.get(3).map(|s| s.trim());
            let said = state_col.unwrap_or(detail_col);
            let tone = moment_tone(said);
            let says = if tone.is_some() || is_plain_state(said) {
                ""
            } else {
                said
            };
            let detail = if state_col.is_none() {
                says.to_owned()
            } else {
                [detail_col, says]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ")
            };
            Moment {
                time,
                what,
                detail,
                tone,
            }
        })
        .collect();

    let has_bad = moments.iter().any(|m| m.tone == Some(MomentTone::Bad));
    let has_ok = moments.iter().any(|m| m.tone == Some(MomentTone::Ok));
    if has_bad && !has_ok {
        if let Some(over) = moments.iter_mut().rev().find(|m| {
            m.tone != Some(MomentTone::Bad)
                && mentions_recovery(&format!("{} {}", m.what, m.detail))
        }) {
            over.tone = Some(MomentTone::Ok);
        }
    }
    moments
}

pub(super) fn hurt_spans(moments: &[Moment]) -> Vec<bool> {
    (0..moments.len())
        .map(|i| {
            moments[..=i]
                .iter()
                .rev()
                .find(|m| matches!(m.tone, Some(MomentTone::Bad | MomentTone::Ok)))
                .is_some_and(|m| m.tone == Some(MomentTone::Bad))
        })
        .collect()
}

pub(super) fn timeline_summary(moments: &[Moment], t: Theme) -> Option<(String, bool)> {
    let bad_ix = moments.iter().position(|m| m.tone == Some(MomentTone::Bad));
    if let Some(b) = bad_ix
        && let Some(over) = moments[b + 1..]
            .iter()
            .rev()
            .find(|m| m.tone == Some(MomentTone::Ok))
        && let (Some(start), Some(end)) = (minutes_of(&moments[b].time), minutes_of(&over.time))
        && end > start
    {
        let span = span_text(end - start, t);
        let text = if t.zh {
            format!("故障持续 {span}")
        } else {
            format!("Down {span}")
        };
        return Some((text, true));
    }
    if moments.len() >= 2
        && moments.iter().all(|m| is_pure_clock(&m.time))
        && let (Some(first), Some(last)) = (
            minutes_of(&moments[0].time),
            minutes_of(&moments[moments.len() - 1].time),
        )
        && last > first
    {
        let span = span_text(last - first, t);
        let text = if t.zh {
            format!("总耗时 {span}")
        } else {
            format!("Total {span}")
        };
        return Some((text, false));
    }
    None
}

fn is_free_what(what: &str) -> bool {
    let trimmed = what.trim();
    if trimmed.is_empty() {
        return false;
    }
    let stripped = trimmed
        .strip_suffix("时间")
        .or_else(|| trimmed.strip_suffix(" time"))
        .or_else(|| trimmed.strip_suffix(" Time"))
        .unwrap_or(trimmed)
        .trim();
    let lower = stripped.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "free" | "break" | "buffer" | "gap" | "lunch break"
    ) || matches!(
        stripped,
        "空档" | "空" | "空闲" | "空着" | "休息" | "午休" | "缓冲" | "空き" | "休憩"
    )
}

fn is_free_state(state: &str) -> bool {
    let trimmed = state.trim();
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("free")
        || trimmed.starts_with("空档")
        || trimmed.starts_with("空闲")
        || trimmed.starts_with("空着")
}

fn is_settled_state(state: &str) -> bool {
    let trimmed = state.trim();
    let lower = trimmed.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "fixed" | "planned" | "confirmed" | "scheduled" | "-"
    ) || matches!(trimmed, "固定" | "计划" | "已定" | "已确认" | "—" | "–")
}

fn is_clash_state(state: &str) -> bool {
    let lower = state.to_ascii_lowercase();
    state.contains("冲突")
        || state.contains('撞')
        || lower.contains("conflict")
        || lower.contains("clash")
        || lower.contains("overlap")
}

pub(super) fn read_slots(card: &ReplyCard) -> Vec<Slot> {
    card.rows
        .iter()
        .filter_map(|r| {
            let time = r.first().map_or("", String::as_str).trim();
            let what = r.get(1).map_or("", String::as_str).trim().to_owned();
            let detail = r.get(2).map_or("", String::as_str).trim().to_owned();
            let state = r.get(3).map_or("", String::as_str).trim().to_owned();
            let (from, to) = if let Some((a, b)) = parse_time_range(time) {
                (a, b.max(a))
            } else {
                let a = minutes_of(time)?;
                (a, a)
            };
            let free = is_free_what(&what) || is_free_state(&state);
            Some(Slot {
                from,
                to,
                what,
                detail,
                state,
                free,
            })
        })
        .collect()
}

pub(super) fn agenda_summary(slots: &[Slot], t: Theme) -> Option<String> {
    let busy_slots: Vec<&Slot> = slots.iter().filter(|s| !s.free).collect();
    if busy_slots.is_empty() {
        return None;
    }
    let busy_mins: i32 = busy_slots.iter().map(|s| (s.to - s.from).max(0)).sum();
    let span = span_text(busy_mins, t);
    let count = busy_slots.len();
    Some(if t.zh {
        format!("{count} 项日程 · 共 {span}")
    } else if count == 1 {
        format!("1 item · {span}")
    } else {
        format!("{count} items · {span}")
    })
}

pub(super) fn render(
    card: &ReplyCard,
    id: usize,
    width: f32,
    t: Theme,
    _cx: &mut Context<Workbench>,
) -> Div {
    if is_agenda(card) {
        render_agenda(card, id, width, t)
    } else {
        render_events(card, id, width, t)
    }
}

fn render_events(card: &ReplyCard, id: usize, width: f32, t: Theme) -> Div {
    let moments = read_moments(card);
    let hurt = hurt_spans(&moments);
    let summary = timeline_summary(&moments, t);
    let narrow = width < 340.0;
    let time_cap = (width * 0.34).floor().clamp(60.0, 140.0);
    let time_w = if narrow {
        0.0
    } else {
        let widest = moments
            .iter()
            .map(|m| estimate_width(&m.time, 12.0, false))
            .fold(38.0_f32, f32::max)
            .ceil()
            + 4.0;
        widest.min(time_cap)
    };
    let waiting = if card.done {
        0
    } else {
        3usize.saturating_sub(moments.len())
    };
    let scale = t.ui_scale();

    let mut root = col().w_full().min_w_0().gap(px(6.0));

    if let Some((label, is_down)) = summary {
        root = root.child(
            row()
                .w_full()
                .justify_between()
                .pb(px(2.0))
                .child(div())
                .child(
                    row()
                        .gap(px(5.0))
                        .px(px(8.0))
                        .py(px(2.5))
                        .rounded(px(999.0))
                        .bg(if is_down {
                            t.c("danger-tint")
                        } else {
                            t.c("bg-subtle")
                        })
                        .border_1()
                        .border_color(if is_down {
                            t.c("danger-border")
                        } else {
                            t.c("border-subtle")
                        })
                        .child(icon(
                            "Clock01Icon",
                            11.5,
                            if is_down {
                                t.c("danger")
                            } else {
                                t.c("text-tertiary")
                            },
                        ))
                        .child(
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(11.0 * scale))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if is_down {
                                    t.c("danger")
                                } else {
                                    t.c("text-secondary")
                                })
                                .child(label),
                        ),
                ),
        );
    }

    let mut list = col().w_full().min_w_0();
    let total = moments.len();
    for (ix, moment) in moments.iter().enumerate() {
        let has_next = ix + 1 < total || waiting > 0;
        let prev_hurt = ix.checked_sub(1).is_some_and(|p| hurt[p]);
        let curr_hurt = hurt[ix];

        let top_line = (ix > 0).then(|| {
            if prev_hurt {
                t.c("danger").opacity(0.75)
            } else {
                t.c("border-default")
            }
        });
        let bottom_line = has_next.then(|| {
            if curr_hurt {
                t.c("danger").opacity(0.75)
            } else {
                t.c("border-default")
            }
        });

        let (dot_color, halo_color) = match moment.tone {
            Some(MomentTone::Bad) => (t.c("danger"), Some(t.c("danger-tint"))),
            Some(MomentTone::Ok) => (t.c("success"), Some(t.c("success-tint"))),
            Some(MomentTone::Warn) => (t.c("tone-amber"), Some(t.c("tone-amber-fill"))),
            None => (
                if curr_hurt {
                    t.c("danger").opacity(0.85)
                } else {
                    t.c("text-tertiary")
                },
                None,
            ),
        };

        let node = if let Some(halo) = halo_color {
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(16.0))
                .rounded(px(999.0))
                .bg(halo)
                .child(div().size(px(8.0)).rounded(px(999.0)).bg(dot_color))
        } else {
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(16.0))
                .child(div().size(px(7.0)).rounded(px(999.0)).bg(dot_color))
        };

        let rail = col()
            .w(px(18.0))
            .flex_none()
            .items_center()
            .child(
                div()
                    .w(px(2.0))
                    .h(px(6.0))
                    .when_some(top_line, |el, c| el.bg(c)),
            )
            .child(node)
            .child(
                div()
                    .flex_1()
                    .min_h(px(if has_next { 12.0 } else { 4.0 }))
                    .w(px(2.0))
                    .when_some(bottom_line, |el, c| el.bg(c)),
            );

        let what_color = match moment.tone {
            Some(MomentTone::Bad) => t.c("danger"),
            Some(MomentTone::Ok) => t.c("success"),
            Some(MomentTone::Warn) => t.c("tone-amber"),
            None => t.c("text-primary"),
        };

        let body = col()
            .flex_1()
            .min_w_0()
            .pt(px(3.5))
            .pb(px(if has_next { 10.0 } else { 4.0 }))
            .gap(px(2.5))
            .when(narrow && !moment.time.is_empty(), |el| {
                el.child(
                    div()
                        .font_family(MONO_FONT)
                        .text_size(px(11.0 * scale))
                        .text_color(t.c("text-tertiary"))
                        .child(moment.time.clone()),
                )
            })
            .child(
                div()
                    .min_w_0()
                    .text_size(px(13.0 * scale))
                    .line_height(px(18.5 * scale))
                    .text_color(what_color)
                    .child(card_text(
                        &moment.what,
                        Some(if moment.tone.is_some() {
                            FontWeight::SEMIBOLD
                        } else {
                            text_medium(&moment.what)
                        }),
                        t,
                    )),
            )
            .when(!moment.detail.is_empty(), |el| {
                el.child(
                    div()
                        .min_w_0()
                        .text_size(px(12.5 * scale))
                        .line_height(px(18.0 * scale))
                        .text_color(t.c("text-secondary"))
                        .child(card_text(&moment.detail, None, t)),
                )
            });

        list = list.child(
            row()
                .w_full()
                .min_w_0()
                .items_stretch()
                .gap(px(10.0))
                .px(px(4.0))
                .rounded(px(7.0))
                .hover(|s| s.bg(t.c("bg-hover")))
                .when(!narrow, |r| {
                    r.child(
                        div()
                            .w(px(time_w))
                            .flex_none()
                            .pt(px(4.5))
                            .text_right()
                            .font_family(MONO_FONT)
                            .text_size(px(12.0 * scale))
                            .line_height(px(17.0 * scale))
                            .text_color(t.c("text-tertiary"))
                            .child(moment.time.clone()),
                    )
                })
                .child(rail)
                .child(body),
        );
    }

    for i in 0..waiting {
        list = list.child(
            row()
                .w_full()
                .min_w_0()
                .items_center()
                .gap(px(10.0))
                .px(px(4.0))
                .py(px(4.0))
                .when(!narrow, |r| r.child(div().w(px(time_w)).flex_none()))
                .child(
                    div().w(px(18.0)).flex_none().flex().justify_center().child(
                        div()
                            .size(px(6.0))
                            .rounded(px(999.0))
                            .bg(t.c("border-strong")),
                    ),
                )
                .child(div().flex_1().child(wait_bar(
                    ("rc-tl-wait", ((id as u64) << 8) | (i as u64)),
                    None,
                    20.0,
                    t,
                ))),
        );
    }

    root.child(list)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum AgendaItem {
    Now(i32),
    Free {
        start: Option<i32>,
        span_mins: i32,
        detail: String,
        explicit: bool,
    },
    Event {
        slot: Slot,
        ongoing: bool,
        past: bool,
        clash: bool,
        remaining_mins: Option<i32>,
    },
}

pub(super) fn build_agenda_items(slots: &[Slot], now: Option<i32>) -> Vec<AgendaItem> {
    let mut items = Vec::new();
    let mut end: Option<i32> = None;
    let mut now_shown = now.is_none();

    for slot in slots {
        if slot.free {
            if let Some(n) = now
                && !now_shown
                && n < slot.from
            {
                items.push(AgendaItem::Now(n));
                now_shown = true;
            }
            if let Some(n) = now
                && n < slot.to
            {
                now_shown = true;
            }
            items.push(AgendaItem::Free {
                start: Some(slot.from),
                span_mins: (slot.to - slot.from).max(0),
                detail: slot.detail.clone(),
                explicit: true,
            });
            end = Some(end.map_or(slot.to, |e| e.max(slot.to)));
            continue;
        }

        if let Some(n) = now
            && !now_shown
            && n < slot.from
        {
            items.push(AgendaItem::Now(n));
            now_shown = true;
        }

        if let Some(prev_end) = end {
            let gap = slot.from - prev_end;
            if gap >= 30 {
                let left = match now {
                    Some(n) if n > prev_end && n < slot.from => slot.from - n,
                    _ => gap,
                };
                items.push(AgendaItem::Free {
                    start: None,
                    span_mins: left,
                    detail: String::new(),
                    explicit: false,
                });
            }
        }

        let ongoing = now.is_some_and(|n| n >= slot.from && n < slot.to);
        if ongoing {
            now_shown = true;
        }
        let past = !ongoing && now.is_some_and(|n| n >= slot.to);
        let clash = end.is_some_and(|e| slot.from < e) || is_clash_state(&slot.state);
        let remaining_mins = ongoing.then(|| now.map_or(0, |n| (slot.to - n).max(0)));

        items.push(AgendaItem::Event {
            slot: slot.clone(),
            ongoing,
            past,
            clash,
            remaining_mins,
        });
        end = Some(end.map_or(slot.to, |e| e.max(slot.to)));
    }

    items
}

fn render_agenda(card: &ReplyCard, id: usize, width: f32, t: Theme) -> Div {
    let slots = read_slots(card);
    let now = minutes_of(card.option("now"));
    let items = build_agenda_items(&slots, now);
    let summary = agenda_summary(&slots, t);
    let narrow = width < 350.0;
    let scale = t.ui_scale();
    let waiting = if card.done {
        0
    } else {
        3usize.saturating_sub(slots.len())
    };

    let mut root = col().w_full().min_w_0().gap(px(6.0));

    if let Some(summary_text) = summary {
        root = root.child(
            row()
                .w_full()
                .justify_between()
                .pb(px(2.0))
                .child(div())
                .child(
                    row()
                        .gap(px(5.0))
                        .px(px(8.0))
                        .py(px(2.5))
                        .rounded(px(999.0))
                        .bg(t.c("bg-subtle"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .child(icon("Clock01Icon", 11.5, t.c("text-tertiary")))
                        .child(
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(11.0 * scale))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-secondary"))
                                .child(summary_text),
                        ),
                ),
        );
    }

    let mut list = col().w_full().min_w_0().gap(px(6.0));

    for item in items {
        match item {
            AgendaItem::Now(mins) => {
                list = list.child(
                    row()
                        .w_full()
                        .min_w_0()
                        .items_center()
                        .gap(px(8.0))
                        .py(px(2.0))
                        .child(
                            div()
                                .when(!narrow, |el| el.w(px(50.0)).text_right())
                                .flex_none()
                                .font_family(MONO_FONT)
                                .text_size(px(11.0 * scale))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("thread-fox"))
                                .child(clock_of(mins)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .size(px(7.0))
                                .rounded(px(999.0))
                                .bg(t.c("thread-fox")),
                        )
                        .child(
                            div()
                                .flex_1()
                                .h(px(1.5))
                                .bg(t.c("thread-fox").opacity(0.75)),
                        ),
                );
            }
            AgendaItem::Free {
                start,
                span_mins,
                detail,
                explicit,
            } => {
                let free_text = if t.zh {
                    format!("空档 {}", span_text(span_mins, t))
                } else {
                    format!("Free · {}", span_text(span_mins, t))
                };
                let time_text = start.map(clock_of).unwrap_or_default();
                list = list.child(
                    row()
                        .w_full()
                        .min_w_0()
                        .items_center()
                        .gap(px(10.0))
                        .when(!narrow, |r| {
                            r.child(
                                div()
                                    .w(px(50.0))
                                    .flex_none()
                                    .text_right()
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.0 * scale))
                                    .text_color(t.c("text-disabled"))
                                    .child(time_text.clone()),
                            )
                        })
                        .child(
                            row()
                                .flex_1()
                                .min_w_0()
                                .gap(px(6.0))
                                .px(px(10.0))
                                .py(px(5.0))
                                .rounded(px(7.0))
                                .bg(if explicit {
                                    t.c("bg-subtle")
                                } else {
                                    t.c("bg-hover")
                                })
                                .border_1()
                                .border_color(t.c("border-subtle"))
                                .when(narrow && !time_text.is_empty(), |r| {
                                    r.child(
                                        div()
                                            .flex_none()
                                            .font_family(MONO_FONT)
                                            .text_size(px(11.0 * scale))
                                            .text_color(t.c("text-disabled"))
                                            .child(time_text),
                                    )
                                })
                                .child(
                                    div()
                                        .text_size(px(11.5 * scale))
                                        .text_color(t.c("text-tertiary"))
                                        .child(free_text),
                                )
                                .when(!detail.is_empty(), |r| {
                                    r.child(
                                        div()
                                            .min_w_0()
                                            .text_size(px(11.5 * scale))
                                            .text_color(t.c("text-tertiary"))
                                            .child(card_text(&format!("· {detail}"), None, t)),
                                    )
                                }),
                        ),
                );
            }
            AgendaItem::Event {
                slot,
                ongoing,
                past,
                clash,
                remaining_mins,
            } => {
                let dur = (slot.to - slot.from).max(0);
                let base_h = (40.0 + ((dur - 30).max(0) as f32) * 0.32).min(92.0).round();
                let min_h = if !slot.detail.is_empty() {
                    base_h.max(48.0)
                } else {
                    base_h
                };

                let accent = if ongoing {
                    t.c("thread-fox")
                } else if clash {
                    t.c("tone-amber")
                } else if past {
                    t.c("border-strong")
                } else {
                    t.c("control-on")
                };
                let card_bg = if ongoing {
                    t.c("thread-fox-halo")
                } else if clash {
                    t.c("tone-amber-fill")
                } else {
                    t.c("shell-card")
                };
                let card_border = if ongoing {
                    t.c("thread-fox").opacity(0.45)
                } else if clash {
                    t.c("tone-amber-edge")
                } else {
                    t.c("border-subtle")
                };

                let status_badge: Option<Div> = if ongoing {
                    let rem = remaining_mins.unwrap_or(0);
                    let text = if t.zh {
                        format!("剩余 {}", span_text(rem, t))
                    } else {
                        format!("{} left", span_text(rem, t))
                    };
                    Some(
                        div()
                            .flex_none()
                            .px(px(7.0))
                            .py(px(2.0))
                            .rounded(px(999.0))
                            .bg(t.c("thread-fox"))
                            .text_size(px(10.5 * scale))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("on-fill"))
                            .child(text),
                    )
                } else if clash {
                    Some(
                        row()
                            .flex_none()
                            .gap(px(4.0))
                            .px(px(7.0))
                            .py(px(2.0))
                            .rounded(px(999.0))
                            .bg(t.c("tone-amber-fill"))
                            .border_1()
                            .border_color(t.c("tone-amber-edge"))
                            .child(icon("Alert02Icon", 11.5, t.c("tone-amber")))
                            .child(
                                div()
                                    .text_size(px(10.5 * scale))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("tone-amber"))
                                    .child(t.tr("Clash", "时间冲突")),
                            ),
                    )
                } else if !slot.state.is_empty() && !is_settled_state(&slot.state) {
                    Some(
                        div()
                            .flex_none()
                            .px(px(7.0))
                            .py(px(2.0))
                            .rounded(px(999.0))
                            .bg(t.c("bg-subtle"))
                            .text_size(px(10.5 * scale))
                            .text_color(t.c("text-secondary"))
                            .child(slot.state.clone()),
                    )
                } else {
                    None
                };

                let from_str = clock_of(slot.from);
                let to_str = (slot.to > slot.from).then(|| clock_of(slot.to));
                let range_str = match &to_str {
                    Some(end_s) => format!("{from_str}–{end_s}"),
                    None => from_str.clone(),
                };

                let slot_box = row()
                    .flex_1()
                    .min_w_0()
                    .min_h(px(min_h))
                    .items_stretch()
                    .rounded(px(8.0))
                    .overflow_hidden()
                    .bg(card_bg)
                    .border_1()
                    .border_color(card_border)
                    .hover(|s| s.border_color(t.c("border-default")))
                    .child(div().w(px(3.0)).flex_none().bg(accent))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .px(px(10.0))
                            .py(px(7.5))
                            .justify_center()
                            .gap(px(3.0))
                            .when(narrow, |el| {
                                el.child(
                                    div()
                                        .font_family(MONO_FONT)
                                        .text_size(px(11.0 * scale))
                                        .text_color(if ongoing {
                                            t.c("thread-fox")
                                        } else {
                                            t.c("text-tertiary")
                                        })
                                        .child(range_str),
                                )
                            })
                            .child(
                                row()
                                    .w_full()
                                    .min_w_0()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(px(13.0 * scale))
                                            .line_height(px(18.0 * scale))
                                            .text_color(t.c("text-primary"))
                                            .child(card_text(
                                                &slot.what,
                                                Some(text_medium(&slot.what)),
                                                t,
                                            )),
                                    )
                                    .when_some(status_badge, |r, badge| r.child(badge)),
                            )
                            .when(!slot.detail.is_empty(), |el| {
                                el.child(
                                    div()
                                        .min_w_0()
                                        .text_size(px(12.0 * scale))
                                        .line_height(px(17.0 * scale))
                                        .text_color(t.c("text-secondary"))
                                        .child(card_text(&slot.detail, None, t)),
                                )
                            }),
                    );

                let row_el = row()
                    .w_full()
                    .min_w_0()
                    .items_stretch()
                    .gap(px(10.0))
                    .when(past, |el| el.opacity(0.62))
                    .when(!narrow, |r| {
                        r.child(
                            col()
                                .w(px(50.0))
                                .flex_none()
                                .pt(px(6.0))
                                .items_end()
                                .font_family(MONO_FONT)
                                .child(
                                    div()
                                        .text_size(px(12.0 * scale))
                                        .line_height(px(16.0 * scale))
                                        .font_weight(if ongoing {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .text_color(if ongoing {
                                            t.c("thread-fox")
                                        } else {
                                            t.c("text-primary")
                                        })
                                        .child(from_str),
                                )
                                .when_some(to_str, |c, end_s| {
                                    c.child(
                                        div()
                                            .text_size(px(10.5 * scale))
                                            .line_height(px(14.0 * scale))
                                            .text_color(t.c("text-disabled"))
                                            .child(end_s),
                                    )
                                }),
                        )
                    })
                    .child(slot_box);

                list = list.child(row_el);
            }
        }
    }

    for i in 0..waiting {
        list = list.child(
            row()
                .w_full()
                .min_w_0()
                .gap(px(10.0))
                .when(!narrow, |r| r.child(div().w(px(50.0)).flex_none()))
                .child(div().flex_1().child(wait_bar(
                    ("rc-ag-wait", ((id as u64) << 8) | (i as u64)),
                    None,
                    46.0,
                    t,
                ))),
        );
    }

    root.child(list)
}
