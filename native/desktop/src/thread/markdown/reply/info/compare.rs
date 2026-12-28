//! `ui compare` card: side-by-side option matrix with framed suggested column,
//! automatic numeric winner bolding, yes/no semantic marks, interactive column
//! spotlighting, and host-authorized interactive Before/After image wipe slider.

use std::{cell::Cell, rc::Rc};

use gpui::{
    Bounds, ClipboardItem, Context, Div, FontWeight, InteractiveElement as _, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, ParentElement as _,
    Pixels, Role, SharedString, StatefulInteractiveElement as _, Styled as _, StyledImage as _,
    canvas, div, img, prelude::FluentBuilder as _, px,
};
use gpui_component::tooltip::Tooltip;

use crate::{
    Workbench,
    reply_cards::ReplyCard,
    thread::images::{Picture, Preview},
    ui::{Theme, col, icon, row, text_medium},
};

use super::common::{
    InfoCardState, MONO_FONT, card_text, estimate_width, less_is_better, plain_cell, to_number,
    unit_of, wait_bar, wait_rows,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CompareMark {
    Yes,
    NoDash,
    NoText,
    Plain,
}

pub(super) fn classify_cell(raw: &str) -> CompareMark {
    let cleaned = plain_cell(raw);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return CompareMark::Plain;
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(lower.as_str(), "yes" | "true" | "supported")
        || matches!(
            trimmed,
            "✓" | "✔" | "✅" | "是" | "有" | "支持" | "可以" | "能" | "はい"
        )
    {
        return CompareMark::Yes;
    }
    if matches!(trimmed, "×" | "✗" | "✘" | "❌" | "—" | "–" | "-") {
        return CompareMark::NoDash;
    }
    if matches!(lower.as_str(), "no" | "none" | "false" | "n/a")
        || matches!(
            trimmed,
            "否" | "无" | "不支持" | "没有" | "不行" | "不能" | "いいえ"
        )
    {
        return CompareMark::NoText;
    }
    CompareMark::Plain
}

/// Returns the 0-based option index (relative to `row[1..]`) when a row holds
/// comparable numeric values with a single unit where less is better and a
/// strictly unique minimum exists.
pub(super) fn winner_index(row: &[String]) -> Option<usize> {
    if row.len() < 3 {
        return None;
    }
    let cells = &row[1..];
    let mut common_unit: Option<String> = None;
    let mut values = Vec::with_capacity(cells.len());
    for cell in cells {
        let num = to_number(cell)?;
        let unit = unit_of(cell).to_ascii_lowercase();
        if !less_is_better(&unit) {
            return None;
        }
        match &common_unit {
            None => common_unit = Some(unit),
            Some(prev) if prev == &unit => {}
            Some(_) => return None,
        }
        values.push(num);
    }
    let min = values.iter().copied().fold(f64::INFINITY, f64::min);
    let mut winners = values
        .iter()
        .enumerate()
        .filter(|&(_, &v)| (v - min).abs() <= 1e-12);
    let (idx, _) = winners.next()?;
    if winners.next().is_some() {
        None
    } else {
        Some(idx)
    }
}

pub(super) fn render(
    card: &ReplyCard,
    id: usize,
    width: f32,
    ctx: &super::super::MarkdownRenderCtx<'_>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = ctx.theme;
    let mut images = card.images();
    if let (Some(before), Some(after)) = (images.next(), images.next()) {
        return render_before_after(id, before, after, width, ctx, cx);
    }
    if card.head.is_empty() {
        if card.done {
            return div();
        }
        let mut waits = col().w_full().gap(px(8.0));
        for w in wait_rows("rc-cmp-wait", id, 4, 38.0, t) {
            waits = waits.child(w);
        }
        return waits;
    }
    render_matrix(card, id, width, t, cx)
}

fn render_matrix(
    card: &ReplyCard,
    id: usize,
    width: f32,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let options: &[String] = if card.head.len() > 1 {
        &card.head[1..]
    } else {
        &[]
    };
    let best_name = card.option("best").trim();
    let best_idx = (!best_name.is_empty())
        .then(|| options.iter().position(|opt| opt.trim() == best_name))
        .flatten();
    let focus_col = cx
        .try_global::<InfoCardState>()
        .and_then(|st| st.compare_focus_col(id));
    let scale = t.ui_scale();

    let label_max = card
        .rows
        .iter()
        .map(|r| {
            estimate_width(
                &plain_cell(r.first().map_or("", String::as_str)),
                12.5,
                false,
            )
        })
        .fold(76.0_f32, f32::max)
        .ceil()
        + 24.0;
    let label_w = if width < 400.0 {
        label_max.clamp(78.0, 128.0)
    } else {
        label_max.clamp(96.0, 172.0)
    };
    let opt_min_w = if width < 400.0 { 96.0 } else { 114.0 };
    let natural_w = label_w + options.len() as f32 * opt_min_w;
    let needs_scroll = natural_w > width + 2.0 && options.len() > 1;
    let opt_fixed_w = if needs_scroll { Some(opt_min_w) } else { None };
    let best_edge = t.c("control-on").opacity(if t.dark { 0.50 } else { 0.42 });

    let mut table = col()
        .min_w_0()
        .when(needs_scroll, |el| el.w(px(natural_w)))
        .when(!needs_scroll, |el| el.w_full());

    // Header row.
    let mut header = row().w_full().min_w_0().items_stretch();
    header = header.child(
        div()
            .w(px(label_w))
            .flex_none()
            .px(px(10.0))
            .py(px(9.0))
            .border_b_1()
            .border_color(t.c("border-default"))
            .text_size(px(11.5 * scale))
            .text_color(t.c("text-tertiary"))
            .child(card.head.first().cloned().unwrap_or_default()),
    );
    for (opt_ix, name) in options.iter().enumerate() {
        let is_best = best_idx == Some(opt_ix);
        let is_focused = focus_col == Some(opt_ix) && !is_best;
        let tip = if t.zh {
            SharedString::from("点击高亮该方案列")
        } else {
            SharedString::from("Click to spotlight this column")
        };
        let mut cell = col()
            .id(("rc-cmp-head", ((id as u64) << 8) | (opt_ix as u64)))
            .role(Role::Button)
            .aria_label(name.clone())
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| s.border_1().border_color(t.c("focus-ring-color")))
            .cursor_pointer()
            .when_some(opt_fixed_w, |el, w| el.w(px(w)).flex_none())
            .when(opt_fixed_w.is_none(), |el| el.flex_1().min_w_0())
            .px(px(10.0))
            .py(px(9.0))
            .gap(px(4.0))
            .justify_center()
            .items_start()
            .border_b_1()
            .border_color(t.c("border-default"))
            .when(is_best, |el| {
                el.rounded_t(px(8.0))
                    .bg(t.c("control-on-tint"))
                    .border_t_1()
                    .border_l_1()
                    .border_r_1()
                    .border_color(best_edge)
            })
            .when(is_focused, |el| {
                el.rounded_t(px(8.0)).bg(t.c("bg-selected"))
            })
            .when(!is_best && !is_focused, |el| {
                el.hover(|s| s.bg(t.c("bg-hover")))
            })
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.stop_propagation();
                cx.default_global::<InfoCardState>()
                    .toggle_compare_focus_col(id, opt_ix);
                cx.notify();
            }))
            .child(
                div()
                    .min_w_0()
                    .text_size(px(12.5 * scale))
                    .line_height(px(17.0 * scale))
                    .text_color(if is_best {
                        t.c("control-on")
                    } else {
                        t.c("text-primary")
                    })
                    .child(card_text(name, Some(FontWeight::SEMIBOLD), t)),
            );

        if is_best {
            cell = cell.child(
                div()
                    .px(px(6.5))
                    .py(px(1.5))
                    .rounded(px(999.0))
                    .bg(t.c("control-on"))
                    .text_size(px(10.5 * scale))
                    .line_height(px(13.0 * scale))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("on-fill"))
                    .child(t.tr("Suggested", "推荐")),
            );
        }
        header = header.child(cell);
    }
    table = table.child(header);

    // Body rows.
    let row_count = card.rows.len();
    for (r_ix, row_data) in card.rows.iter().enumerate() {
        let is_last = r_ix + 1 == row_count;
        let wins = winner_index(row_data);
        let row_label = row_data.first().map_or("", String::as_str);

        let mut line = row()
            .w_full()
            .min_w_0()
            .items_stretch()
            .hover(|s| s.bg(t.c("bg-hover")));

        line = line.child(
            div()
                .w(px(label_w))
                .flex_none()
                .px(px(10.0))
                .py(px(8.5))
                .flex()
                .items_center()
                .when(!is_last, |el| {
                    el.border_b_1().border_color(t.c("border-subtle"))
                })
                .text_size(px(12.5 * scale))
                .line_height(px(17.5 * scale))
                .font_weight(text_medium(row_label))
                .text_color(t.c("text-secondary"))
                .child(row_label.to_owned()),
        );

        for opt_ix in 0..options.len() {
            let text = row_data.get(opt_ix + 1).map_or("", String::as_str);
            let is_best = best_idx == Some(opt_ix);
            let is_focused = focus_col == Some(opt_ix) && !is_best;
            let is_winner = wins == Some(opt_ix);

            let cell_body = render_compare_cell(id, r_ix, opt_ix, text, is_winner, t);
            let cell = div()
                .when_some(opt_fixed_w, |el, w| el.w(px(w)).flex_none())
                .when(opt_fixed_w.is_none(), |el| el.flex_1().min_w_0())
                .px(px(10.0))
                .py(px(8.5))
                .flex()
                .items_center()
                .when(!is_last && !is_best, |el| {
                    el.border_b_1().border_color(t.c("border-subtle"))
                })
                .when(is_best, |el| {
                    el.bg(t.c("control-on-tint"))
                        .border_l_1()
                        .border_r_1()
                        .border_color(best_edge)
                        .when(!is_last, |d| {
                            d.border_b_1().border_color(t.c("border-subtle"))
                        })
                        .when(is_last, |d| {
                            d.rounded_b(px(8.0)).border_b_1().border_color(best_edge)
                        })
                })
                .when(is_focused, |el| {
                    el.bg(t.c("bg-selected"))
                        .when(is_last, |d| d.rounded_b(px(8.0)))
                })
                .child(cell_body);

            line = line.child(cell);
        }
        table = table.child(line);
    }

    let wrapped = if needs_scroll {
        div().w_full().min_w_0().child(
            div()
                .id(("rc-cmp-scroll", id))
                .w_full()
                .overflow_x_scroll()
                .child(table),
        )
    } else {
        table
    };

    let mut root = col().w_full().min_w_0().child(wrapped);
    if !card.done {
        let remaining = 3usize.saturating_sub(row_count);
        if remaining > 0 {
            let mut waits = col().w_full().gap(px(6.0)).pt(px(6.0));
            for w in wait_rows("rc-cmp-row-wait", id, remaining, 36.0, t) {
                waits = waits.child(w);
            }
            root = root.child(waits);
        }
    }
    root
}

fn render_compare_cell(
    card_id: usize,
    row_ix: usize,
    opt_ix: usize,
    text: &str,
    wins: bool,
    t: Theme,
) -> Div {
    let scale = t.ui_scale();
    match classify_cell(text) {
        CompareMark::Yes => {
            let tip = SharedString::from(plain_cell(text));
            div().child(
                div()
                    .id((
                        "rc-cmp-yes",
                        ((card_id as u64) << 16) | ((row_ix as u64) << 6) | (opt_ix as u64),
                    ))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(20.0))
                    .rounded(px(999.0))
                    .bg(t.c("success-tint"))
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .child(icon("Tick02Icon", 13.0, t.c("success"))),
            )
        }
        CompareMark::NoDash => div()
            .text_size(px(13.0 * scale))
            .text_color(t.c("text-disabled"))
            .child("—"),
        CompareMark::NoText => div()
            .text_size(px(12.5 * scale))
            .line_height(px(17.5 * scale))
            .text_color(t.c("text-tertiary"))
            .child(plain_cell(text)),
        CompareMark::Plain if wins => row()
            .min_w_0()
            .gap(px(5.0))
            .items_center()
            .child(
                div()
                    .flex_none()
                    .size(px(5.5))
                    .rounded(px(999.0))
                    .bg(t.c("success")),
            )
            .child(
                div()
                    .min_w_0()
                    .text_size(px(12.5 * scale))
                    .line_height(px(17.5 * scale))
                    .text_color(t.c("shell-strong"))
                    .child(card_text(text, Some(FontWeight::SEMIBOLD), t)),
            ),
        CompareMark::Plain => div()
            .min_w_0()
            .text_size(px(12.5 * scale))
            .line_height(px(17.5 * scale))
            .text_color(t.c("text-primary"))
            .child(card_text(text, None, t)),
    }
}

fn render_before_after(
    id: usize,
    before_path: &str,
    after_path: &str,
    width: f32,
    ctx: &super::super::MarkdownRenderCtx<'_>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = ctx.theme;
    let mut preview = |path: &str| match ctx.images {
        Some(cache) => cache.preview(ctx.session_ix, &Picture::file(path.to_owned()), t, cx),
        None => Preview::Failed(t.tr("Image not available", "图片不可用")),
    };
    let before = preview(before_path);
    let after = preview(after_path);
    let scale = t.ui_scale();

    match (before, after) {
        (Preview::Ready(before_img), Preview::Ready(after_img)) => {
            let (iw, ih) = after_img.dimensions().unwrap_or((16, 9));
            let ratio = if iw > 0 && ih > 0 {
                ih as f32 / iw as f32
            } else {
                9.0 / 16.0
            };
            let frame_w = width.max(220.0);
            let frame_h = (frame_w * ratio).clamp(160.0, 420.0).round();
            let split_pct = cx
                .try_global::<InfoCardState>()
                .map_or(50.0, |st| st.compare_split(id));
            let split_x = (frame_w * (split_pct / 100.0)).clamp(0.0, frame_w);

            let bounds_slot: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::new(Cell::new(None));
            let bounds_down = bounds_slot.clone();
            let bounds_paint = bounds_slot.clone();

            let before_label = t.tr("Before", "更改前");
            let after_label = t.tr("After", "更改后");
            let swipe_aria = t.tr("Compare before and after", "拖动对比前后效果");

            let stage = div()
                .id(("rc-cmp-swipe", id))
                .role(Role::Button)
                .aria_label(swipe_aria)
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.border_2().border_color(t.c("focus-ring-color")))
                .relative()
                .w(px(frame_w))
                .h(px(frame_h))
                .rounded(px(10.0))
                .overflow_hidden()
                .border_1()
                .border_color(t.c("border-default"))
                .bg(t.c("bg-subtle"))
                .cursor(gpui::CursorStyle::ResizeColumn)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |_, event: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        if let Some(bounds) = bounds_down.get() {
                            let ox = bounds.origin.x / px(1.0);
                            let bw = (bounds.size.width / px(1.0)).max(1.0);
                            let mx = event.position.x / px(1.0);
                            let pct = ((mx - ox) / bw * 100.0).clamp(0.0, 100.0);
                            let st = cx.default_global::<InfoCardState>();
                            st.set_compare_split(id, pct);
                            st.compare_dragging = Some((id, ox, bw));
                            cx.notify();
                        }
                    }),
                )
                .on_mouse_move(cx.listener(move |_, event: &MouseMoveEvent, _, cx| {
                    let dragging = cx
                        .try_global::<InfoCardState>()
                        .and_then(|st| st.compare_dragging);
                    let Some((cid, ox, bw)) = dragging else {
                        return;
                    };
                    if cid != id {
                        return;
                    }
                    if !event.dragging() {
                        cx.default_global::<InfoCardState>().compare_dragging = None;
                        return;
                    }
                    let mx = event.position.x / px(1.0);
                    let pct = ((mx - ox) / bw.max(1.0) * 100.0).clamp(0.0, 100.0);
                    cx.default_global::<InfoCardState>()
                        .set_compare_split(id, pct);
                    cx.notify();
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |_, _: &MouseUpEvent, _, cx| {
                        let st = cx.default_global::<InfoCardState>();
                        if st.compare_dragging.is_some_and(|(cid, _, _)| cid == id) {
                            st.compare_dragging = None;
                        }
                    }),
                )
                .on_key_down(cx.listener(move |_, event: &KeyDownEvent, _, cx| {
                    let delta = match event.keystroke.key.as_str() {
                        "left" => Some(-5.0_f32),
                        "right" => Some(5.0_f32),
                        "home" => Some(-100.0_f32),
                        "end" => Some(100.0_f32),
                        _ => None,
                    };
                    if let Some(step) = delta {
                        cx.stop_propagation();
                        let st = cx.default_global::<InfoCardState>();
                        let next = (st.compare_split(id) + step).clamp(0.0, 100.0);
                        st.set_compare_split(id, next);
                        cx.notify();
                    }
                }))
                // Full "After" base image.
                .child(
                    div().absolute().inset_0().child(
                        img(after_img.image())
                            .size_full()
                            .object_fit(ObjectFit::Cover),
                    ),
                )
                // Clipped "Before" overlay image.
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .bottom_0()
                        .w(px(split_x))
                        .overflow_hidden()
                        .child(
                            div().w(px(frame_w)).h(px(frame_h)).child(
                                img(before_img.image())
                                    .size_full()
                                    .object_fit(ObjectFit::Cover),
                            ),
                        ),
                )
                // Corner labels.
                .child(
                    div()
                        .absolute()
                        .top(px(10.0))
                        .left(px(10.0))
                        .px(px(8.0))
                        .py(px(3.0))
                        .rounded(px(999.0))
                        .bg(t.c("media-badge"))
                        .text_size(px(11.0 * scale))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("media-foreground"))
                        .child(before_label),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(10.0))
                        .right(px(10.0))
                        .px(px(8.0))
                        .py(px(3.0))
                        .rounded(px(999.0))
                        .bg(t.c("media-badge"))
                        .text_size(px(11.0 * scale))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("media-foreground"))
                        .child(after_label),
                )
                // Vertical divider line + centered handle.
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(px((split_x - 1.0).clamp(0.0, frame_w - 2.0)))
                        .w(px(2.0))
                        .bg(t.c("media-control")),
                )
                .child(
                    row()
                        .absolute()
                        .top(px((frame_h * 0.5 - 14.0).max(4.0)))
                        .left(px((split_x - 16.0).clamp(2.0, (frame_w - 34.0).max(2.0))))
                        .w(px(32.0))
                        .h(px(28.0))
                        .rounded(px(999.0))
                        .justify_center()
                        .gap(px(1.0))
                        .bg(t.c("media-control"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .child(icon("ArrowLeft01Icon", 12.0, t.c("media-control-ink")))
                        .child(icon("ArrowRight01Icon", 12.0, t.c("media-control-ink"))),
                )
                // Non-painting bounds tracker for accurate drag coordinate projection.
                .child(
                    canvas(
                        move |bounds, _, _| {
                            bounds_paint.set(Some(bounds));
                        },
                        |_, _, _, _| (),
                    )
                    .absolute()
                    .inset_0(),
                );

            let quick_btn = |key: u64, label: &'static str, target_pct: f32, active: bool| {
                div()
                    .id(("rc-cmp-preset", ((id as u64) << 4) | key))
                    .role(Role::Button)
                    .aria_label(label)
                    .focusable()
                    .tab_stop(true)
                    .px(px(7.0))
                    .py(px(2.5))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .text_size(px(11.0 * scale))
                    .when(active, |d| {
                        d.bg(t.c("bg-selected"))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                    })
                    .when(!active, |d| {
                        d.text_color(t.c("text-tertiary"))
                            .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.stop_propagation();
                        cx.default_global::<InfoCardState>()
                            .set_compare_split(id, target_pct);
                        cx.notify();
                    }))
                    .child(label)
            };

            let controls = row()
                .w_full()
                .justify_between()
                .pt(px(6.0))
                .child(
                    row()
                        .gap(px(4.0))
                        .child(quick_btn(0, before_label, 100.0, split_pct >= 98.0))
                        .child(quick_btn(1, "50%", 50.0, (split_pct - 50.0).abs() <= 2.0))
                        .child(quick_btn(2, after_label, 0.0, split_pct <= 2.0)),
                )
                .child(
                    div()
                        .font_family(MONO_FONT)
                        .text_size(px(11.0 * scale))
                        .text_color(t.c("text-tertiary"))
                        .child(format!("{}%", split_pct.round() as i32)),
                );

            col().w_full().min_w_0().child(stage).child(controls)
        }
        (Preview::Loading, _) | (_, Preview::Loading) => col()
            .w_full()
            .min_w_0()
            .gap(px(6.0))
            .child(wait_bar(("rc-cmp-img-wait", id), None, 190.0, t))
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .text_size(px(11.5 * scale))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Loading before/after images...", "正在加载前后对比图片..."))
                    .child(format!(
                        "{} · {}",
                        basename(before_path),
                        basename(after_path)
                    )),
            ),
        _ => {
            // Host media unavailable or unauthorized: present both file references clearly.
            let stacked = width < 380.0;
            let card_pair = |slot_ix: u64, badge: &'static str, path: &str| {
                let name = basename(path).to_owned();
                let full_path = path.to_owned();
                let tip = SharedString::from(path.to_owned());
                col()
                    .flex_1()
                    .min_w_0()
                    .p(px(10.0))
                    .gap(px(6.0))
                    .rounded(px(8.0))
                    .bg(t.c("shell-card"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .px(px(6.5))
                                    .py(px(1.5))
                                    .rounded(px(999.0))
                                    .bg(t.c("bg-subtle"))
                                    .text_size(px(11.0 * scale))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-secondary"))
                                    .child(badge),
                            )
                            .child(
                                div()
                                    .id(("rc-cmp-path-copy", ((id as u64) << 4) | slot_ix))
                                    .role(Role::Button)
                                    .aria_label(t.tr("Copy image path", "复制图片路径"))
                                    .focusable()
                                    .tab_stop(true)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(22.0))
                                    .rounded(px(5.0))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(t.c("bg-hover")))
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(tip.clone()).build(window, cx)
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.stop_propagation();
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            full_path.clone(),
                                        ));
                                    }))
                                    .child(icon("Copy01Icon", 12.5, t.c("text-tertiary"))),
                            ),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(MONO_FONT)
                            .text_size(px(12.0 * scale))
                            .text_color(t.c("text-primary"))
                            .child(name),
                    )
            };

            let before_card = card_pair(0, t.tr("Before", "更改前"), before_path);
            let after_card = card_pair(1, t.tr("After", "更改后"), after_path);
            if stacked {
                col()
                    .w_full()
                    .min_w_0()
                    .gap(px(8.0))
                    .child(before_card)
                    .child(after_card)
            } else {
                row()
                    .w_full()
                    .min_w_0()
                    .gap(px(8.0))
                    .child(before_card)
                    .child(after_card)
            }
        }
    }
}

fn basename(path: &str) -> &str {
    path.rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(path)
}
