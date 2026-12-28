//! `ui points` card: numbered findings, causes, or features with focus
//! highlighting, responsive two-column layout, and smart side-figure vs
//! stacked-prose placement.

use gpui::{
    Context, Div, FontWeight, InteractiveElement as _, ParentElement as _, Styled as _, div,
    prelude::FluentBuilder as _, px,
};

use crate::{
    Workbench,
    reply_cards::ReplyCard,
    ui::{Theme, col, row, text_medium},
};

use super::common::{MONO_FONT, card_text, estimate_width, focus_of, plain_cell, wait_rows};

pub(super) struct PointsLayout {
    pub(super) figures: bool,
    pub(super) two_columns: bool,
}

pub(super) fn compute_layout(card: &ReplyCard, width: f32) -> PointsLayout {
    let has_third = card
        .rows
        .iter()
        .any(|r| r.get(2).is_some_and(|cell| !cell.trim().is_empty()));
    let has_more = card
        .rows
        .iter()
        .any(|r| r.iter().skip(3).any(|cell| !cell.trim().is_empty()));
    let figure_cap = (width * 0.30).floor().clamp(72.0, 180.0);
    let figures = has_third
        && !has_more
        && width >= 300.0
        && card.rows.iter().all(|r| {
            let cell = plain_cell(r.get(2).map_or("", String::as_str));
            estimate_width(&cell, 13.0, false) <= figure_cap
        });
    let two_columns = width > 560.0
        && !has_third
        && !has_more
        && card.head.len() < 3
        && (card.rows.len() > 1 || !card.done);
    PointsLayout {
        figures,
        two_columns,
    }
}

pub(super) fn render(
    card: &ReplyCard,
    id: usize,
    width: f32,
    t: Theme,
    _cx: &mut Context<Workbench>,
) -> Div {
    let layout = compute_layout(card, width);
    let names: Vec<String> = card
        .rows
        .iter()
        .map(|r| plain_cell(r.first().map_or("", String::as_str)))
        .collect();
    let focus = focus_of(card, &names);
    let scale = t.ui_scale();
    let waiting = if card.done {
        0
    } else {
        3usize.saturating_sub(card.rows.len())
    };

    let render_item = |ix: usize, row_data: &Vec<String>| -> Div {
        let title = row_data.first().map_or("", String::as_str);
        let why = row_data.get(1).map_or("", String::as_str);
        let figure = if layout.figures {
            row_data.get(2).map_or("", String::as_str).trim()
        } else {
            ""
        };
        let extra: Vec<&str> = if layout.figures {
            Vec::new()
        } else {
            row_data
                .iter()
                .skip(2)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .collect()
        };
        let is_focus = focus.as_deref().is_some_and(|f| names[ix] == f);

        let badge = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .mt(px(1.5))
            .min_w(px(21.0))
            .h(px(21.0))
            .px(px(5.0))
            .rounded(px(999.0))
            .font_family(MONO_FONT)
            .text_size(px(11.0 * scale))
            .font_weight(FontWeight::SEMIBOLD)
            .bg(if is_focus {
                t.c("control-on")
            } else {
                t.c("bg-subtle")
            })
            .text_color(if is_focus {
                t.c("on-fill")
            } else {
                t.c("text-secondary")
            })
            .child(format!("{}", ix + 1));

        let mut body = col().flex_1().min_w_0().gap(px(3.0)).child(
            div()
                .min_w_0()
                .text_size(px(13.0 * scale))
                .line_height(px(19.0 * scale))
                .text_color(t.c("text-primary"))
                .child(card_text(title, Some(text_medium(title)), t)),
        );
        if !why.trim().is_empty() {
            body = body.child(
                div()
                    .min_w_0()
                    .text_size(px(12.5 * scale))
                    .line_height(px(18.0 * scale))
                    .text_color(t.c("text-secondary"))
                    .child(card_text(why, None, t)),
            );
        }
        for cell in extra {
            body = body.child(
                div()
                    .min_w_0()
                    .text_size(px(12.0 * scale))
                    .line_height(px(17.0 * scale))
                    .text_color(t.c("text-tertiary"))
                    .child(card_text(cell, None, t)),
            );
        }

        let item = row()
            .id(("rc-point-row", ((id as u64) << 12) | (ix as u64)))
            .w_full()
            .min_w_0()
            .items_start()
            .gap(px(10.0))
            .px(px(10.0))
            .py(px(9.0))
            .rounded(px(8.0))
            .when(layout.two_columns, |el| {
                el.bg(if is_focus {
                    t.c("control-on-tint")
                } else {
                    t.c("shell-card")
                })
                .border_1()
                .border_color(if is_focus {
                    t.c("control-on").opacity(0.42)
                } else {
                    t.c("border-subtle")
                })
                .hover(|s| s.border_color(t.c("border-default")))
            })
            .when(!layout.two_columns, |el| {
                el.when(is_focus, |d| {
                    d.bg(t.c("control-on-tint"))
                        .border_1()
                        .border_color(t.c("control-on").opacity(0.38))
                })
                .when(!is_focus && ix > 0, |d| {
                    d.border_t_1().border_color(t.c("border-subtle"))
                })
                .when(!is_focus, |d| d.hover(|s| s.bg(t.c("bg-hover"))))
            })
            .child(badge)
            .child(body)
            .when(!figure.is_empty(), |el| {
                el.child(
                    div()
                        .flex_none()
                        .ml(px(6.0))
                        .px(px(8.0))
                        .py(px(2.5))
                        .rounded(px(6.0))
                        .bg(if is_focus {
                            t.c("bg-surface")
                        } else {
                            t.c("bg-subtle")
                        })
                        .font_family(MONO_FONT)
                        .text_size(px(12.0 * scale))
                        .line_height(px(16.0 * scale))
                        .text_color(if is_focus {
                            t.c("control-on")
                        } else {
                            t.c("text-primary")
                        })
                        .child(card_text(figure, Some(FontWeight::MEDIUM), t)),
                )
            });

        div().min_w_0().child(item)
    };

    if layout.two_columns {
        let mut grid = div().grid().grid_cols(2).w_full().min_w_0().gap(px(8.0));
        for (ix, row_data) in card.rows.iter().enumerate() {
            grid = grid.child(render_item(ix, row_data));
        }
        for w in wait_rows("rc-points-wait", id, waiting, 44.0, t) {
            grid = grid.child(w);
        }
        div().w_full().min_w_0().child(grid)
    } else {
        let mut list = col().w_full().min_w_0().gap(px(2.0));
        for (ix, row_data) in card.rows.iter().enumerate() {
            list = list.child(render_item(ix, row_data));
        }
        if waiting > 0 {
            let mut waits = col().w_full().gap(px(6.0)).pt(px(4.0));
            for w in wait_rows("rc-points-wait", id, waiting, 44.0, t) {
                waits = waits.child(w);
            }
            list = list.child(waits);
        }
        div().w_full().min_w_0().child(list)
    }
}
