//! `ui facts` card: structured key-value sheet with adaptive two-column layout,
//! automatic full-width promotion for long values, semantic state pills, and
//! one-click copy buttons with transient feedback for code and token values.

use std::time::Duration;

use gpui::{
    ClipboardItem, Context, Div, InteractiveElement as _, MouseButton, ParentElement as _, Role,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _,
    px,
};
use gpui_component::tooltip::Tooltip;

use crate::{
    Workbench,
    reply_cards::ReplyCard,
    ui::{Theme, col, icon, row, text_medium},
};

use super::common::{
    InfoCardState, card_text, estimate_width, plain_cell, state_of, state_pill, wait_rows,
};

const COL_GAP: f32 = 32.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FactEntry {
    pub(super) name: String,
    pub(super) value: String,
    pub(super) plain: String,
    pub(super) copyable: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct FactsLayout {
    pub(super) two_columns: bool,
    pub(super) stacked: bool,
    pub(super) name_width: f32,
    pub(super) whole: Vec<bool>,
}

pub(super) fn is_copyable_fact(raw: &str, plain: &str, is_state: bool) -> bool {
    if is_state || plain.is_empty() {
        return false;
    }
    let trimmed = raw.trim();
    if trimmed.len() >= 3
        && trimmed.starts_with('`')
        && trimmed.ends_with('`')
        && !trimmed[1..trimmed.len() - 1].contains('`')
    {
        return true;
    }
    let p = plain.trim();
    p.chars().count() >= 6
        && !p.chars().any(char::is_whitespace)
        && p.chars().any(|c| c.is_ascii_digit())
}

pub(super) fn read_facts(card: &ReplyCard) -> Vec<FactEntry> {
    card.rows
        .iter()
        .map(|r| {
            let name = r.first().map_or("", String::as_str).trim().to_owned();
            let value = r
                .iter()
                .skip(1)
                .map(|cell| cell.trim())
                .filter(|cell| !cell.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");
            let plain = plain_cell(&value);
            let is_state = value.chars().count() < 14 && state_of(&value).is_some();
            let copyable = is_copyable_fact(&value, &plain, is_state);
            FactEntry {
                name,
                value,
                plain,
                copyable,
            }
        })
        .collect()
}

pub(super) fn compute_layout(facts: &[FactEntry], done: bool, width: f32) -> FactsLayout {
    let stacked = width < 320.0;
    let measured_names = facts
        .iter()
        .map(|f| estimate_width(&f.name, 12.5, false))
        .fold(40.0_f32, f32::max)
        .ceil()
        + 20.0;
    let two_columns = width > 540.0
        && measured_names <= ((width - COL_GAP) * 0.5 * 0.48).floor()
        && (facts.len() >= 4 || !done);
    let name_cap = (width * 0.42).floor().clamp(80.0, 220.0);
    let name_width = measured_names.min(name_cap);
    let room = (width - COL_GAP) * 0.5 - name_width - 28.0;
    let whole = facts
        .iter()
        .map(|f| two_columns && estimate_width(&f.plain, 13.0, false) > room)
        .collect();
    FactsLayout {
        two_columns,
        stacked,
        name_width,
        whole,
    }
}

enum VisualRow {
    Full(usize),
    Pair(usize, Option<usize>),
}

fn pack_rows(count: usize, layout: &FactsLayout) -> Vec<VisualRow> {
    if !layout.two_columns {
        return (0..count).map(VisualRow::Full).collect();
    }
    let mut rows = Vec::new();
    let mut pending: Option<usize> = None;
    for i in 0..count {
        if layout.whole[i] {
            if let Some(left) = pending.take() {
                rows.push(VisualRow::Pair(left, None));
            }
            rows.push(VisualRow::Full(i));
        } else if let Some(left) = pending.take() {
            rows.push(VisualRow::Pair(left, Some(i)));
        } else {
            pending = Some(i);
        }
    }
    if let Some(left) = pending {
        rows.push(VisualRow::Pair(left, None));
    }
    rows
}

pub(super) fn render(
    card: &ReplyCard,
    id: usize,
    width: f32,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let facts = read_facts(card);
    let layout = compute_layout(&facts, card.done, width);
    let visual_rows = pack_rows(facts.len(), &layout);
    let waiting = if card.done {
        0
    } else {
        3usize.saturating_sub(facts.len())
    };
    let last_visual = visual_rows.len().saturating_sub(1);

    let mut list = col().w_full().min_w_0();

    for (v_ix, vrow) in visual_rows.into_iter().enumerate() {
        let is_last = v_ix == last_visual && waiting == 0;
        match vrow {
            VisualRow::Full(ix) => {
                list = list.child(render_cell(
                    &facts[ix],
                    id,
                    ix,
                    layout.name_width,
                    layout.stacked,
                    !is_last,
                    t,
                    cx,
                ));
            }
            VisualRow::Pair(left, right) => {
                let left_el = render_cell(
                    &facts[left],
                    id,
                    left,
                    layout.name_width,
                    false,
                    !is_last,
                    t,
                    cx,
                );
                let right_el = match right {
                    Some(r_ix) => render_cell(
                        &facts[r_ix],
                        id,
                        r_ix,
                        layout.name_width,
                        false,
                        !is_last,
                        t,
                        cx,
                    ),
                    None => div().flex_1().min_w_0(),
                };
                list = list.child(
                    row()
                        .w_full()
                        .min_w_0()
                        .items_stretch()
                        .gap(px(COL_GAP))
                        .child(div().flex_1().min_w_0().child(left_el))
                        .child(div().flex_1().min_w_0().child(right_el)),
                );
            }
        }
    }

    if waiting > 0 {
        let mut waits = col().w_full().gap(px(8.0)).pt(px(6.0));
        for w in wait_rows("rc-facts-wait", id, waiting, 22.0, t) {
            waits = waits.child(w);
        }
        list = list.child(waits);
    }

    div().w_full().min_w_0().child(list)
}

#[allow(clippy::too_many_arguments)]
fn render_cell(
    fact: &FactEntry,
    card_id: usize,
    ix: usize,
    name_width: f32,
    stacked: bool,
    bottom_border: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let scale = t.ui_scale();
    let state = (fact.value.chars().count() < 14)
        .then(|| state_of(&fact.value))
        .flatten();
    let is_copied = cx
        .try_global::<InfoCardState>()
        .is_some_and(|st| st.is_fact_copied(card_id, ix));

    let label_el = div()
        .when(!stacked, |el| el.w(px(name_width)).flex_none())
        .when(stacked, |el| el.w_full())
        .min_w_0()
        .text_size(px(12.5 * scale))
        .line_height(px(18.0 * scale))
        .font_weight(text_medium(&fact.name))
        .text_color(t.c("text-tertiary"))
        .child(fact.name.clone());

    let value_body = if let Some(st) = state {
        row().min_w_0().child(state_pill(&fact.value, st, t))
    } else {
        div()
            .flex_1()
            .min_w_0()
            .text_size(px(13.0 * scale))
            .line_height(px(19.0 * scale))
            .text_color(t.c("text-primary"))
            .child(card_text(&fact.value, None, t))
    };

    let copy_btn = fact.copyable.then(|| {
        let copy_value = fact.plain.clone();
        let tip = if is_copied {
            SharedString::from(t.tr("Copied", "已复制"))
        } else if t.zh {
            SharedString::from(format!("复制 {}", fact.name))
        } else {
            SharedString::from(format!("Copy {}", fact.name))
        };
        let aria = tip.clone();
        let btn_icon = if is_copied {
            icon("Tick02Icon", 12.5, t.c("success"))
        } else {
            icon("Copy01Icon", 12.5, t.c("text-tertiary"))
        };
        div()
            .id(("rc-fact-copy", ((card_id as u64) << 12) | (ix as u64)))
            .role(Role::Button)
            .aria_label(aria)
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| s.border_1().border_color(t.c("focus-ring-color")))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(22.0))
            .rounded(px(5.0))
            .cursor_pointer()
            .hover(|s| s.bg(t.c("bg-selected")))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.stop_propagation();
                cx.write_to_clipboard(ClipboardItem::new_string(copy_value.clone()));
                let seq = cx
                    .default_global::<InfoCardState>()
                    .mark_fact_copied(card_id, ix);
                cx.notify();
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(1600))
                        .await;
                    let _ = this.update(cx, |_, cx| {
                        if cx
                            .default_global::<InfoCardState>()
                            .clear_fact_copied(card_id, ix, seq)
                        {
                            cx.notify();
                        }
                    });
                })
                .detach();
            }))
            .child(btn_icon)
    });

    let value_row = row()
        .flex_1()
        .min_w_0()
        .items_center()
        .justify_between()
        .gap(px(6.0))
        .child(value_body)
        .when_some(copy_btn, |r, btn| r.child(btn));

    let container = if stacked {
        col()
            .w_full()
            .min_w_0()
            .gap(px(2.0))
            .child(label_el)
            .child(value_row)
    } else {
        row()
            .w_full()
            .min_w_0()
            .items_center()
            .gap(px(12.0))
            .child(label_el)
            .child(value_row)
    };

    container
        .px(px(6.0))
        .py(px(7.5))
        .rounded(px(6.0))
        .hover(|s| s.bg(t.c("bg-hover")))
        .when(bottom_border, |el| {
            el.border_b_1().border_color(t.c("border-subtle"))
        })
}
