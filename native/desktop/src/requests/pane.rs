//! Only the bounded, display-safe projection from the host belongs here,
//! including in accessibility labels.
mod json;

use super::{Part, Row};
use crate::{
    Workbench,
    settings::TokenUnit,
    ui::{
        SCROLLBAR_WIDTH, Theme, col, elevated_card_shadow, horizontal_scrollbar, icon, row,
        scrollbar, test_target,
    },
};
use gpui::{
    Animation, AnimationExt as _, AnyElement, App, BoxShadow, Context, Div, FontWeight, Hsla,
    IntoElement, RenderOnce, Role, ScrollHandle, SharedString, Transformation, Window, div,
    percentage, prelude::*, px, relative,
};
use std::{cell::Cell, time::Duration};
use time::{OffsetDateTime, UtcOffset};

const MIN_TABLE: f32 = 436.;

pub(super) fn content(
    app: &mut Workbench,
    width: f32,
    height: f32,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = app.theme;
    let data = &app.requests;
    let local = app.live.is_some();
    let mut root = col()
        .w(px(width.max(0.)))
        .h(px(height.max(0.)))
        .min_w_0()
        .min_h_0()
        .overflow_hidden()
        .text_size(px(t.ui - 1.))
        .line_height(px(18.))
        .text_color(t.c("text-tertiary"));

    // Electron's scroller reserves a gutter when the detail adds a second viewport.
    let gutter = if data.expanded.is_some() {
        SCROLLBAR_WIDTH
    } else {
        0.
    };
    let mut body = col()
        .w_full()
        .min_w_0()
        .flex_none()
        .pl(px(12.))
        .pr(px(12. + gutter))
        .pt(px(5.))
        .pb(px(20.));
    if data.rows.is_empty() {
        if data.loading {
            body = body.child(loading(t));
        } else {
            return root.child(empty(data.failed, t, cx)).into_any_element();
        }
    } else {
        let count = data.rows.len();
        let summary = if local {
            if t.zh {
                format!("最近的请求 · {count} 条")
            } else {
                format!("Recent requests · {count}")
            }
        } else if t.zh {
            format!("{count} 轮 · Kettu 这次启动以来的消息")
        } else {
            let noun = if count == 1 { "turn" } else { "turns" };
            format!("{count} {noun} · messages since Kettu started")
        };
        root = root.child(
            div()
                .flex_none()
                .px(px(16.))
                .pt(px(10.))
                .pb(px(2.))
                .truncate()
                .child(summary),
        );
        if data.failed {
            body = body.child(
                row()
                    .gap(px(8.))
                    .p(px(4.))
                    .child(icon("Alert02Icon", 14., t.c("danger")))
                    .child(div().flex_1().min_w_0().child(t.tr(
                        "Refresh failed. Showing the last available records.",
                        "刷新失败，显示上次读到的记录。",
                    )))
                    .child(retry(t, cx)),
            );
        }
        body = body
            .child(note(t, local))
            .child(totals(
                &data.rows,
                width,
                app.settings.usage_token_unit,
                t,
                local,
            ))
            .when(data.more, |body| {
                body.child(
                    div()
                        .px(px(6.))
                        .pb(px(8.))
                        .child(t.tr("Only the latest page is shown.", "这里只显示最近一页。")),
                )
            })
            .child(table(app, width, gutter, cx));
    }
    root.child(
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .child(
                div()
                    .size_full()
                    .id("requests-scroll")
                    .overflow_y_scroll()
                    .track_scroll(&data.scroll)
                    .child(body),
            )
            .child(scrollbar("requests-scrollbar", &data.scroll, t)),
    )
    .into_any_element()
}

fn retry(t: Theme, cx: &mut Context<Workbench>) -> impl IntoElement {
    let label = t.tr("Retry", "重试");
    test_target(row(), "request-retry")
        .id("request-retry")
        .role(Role::Button)
        .aria_label(label)
        .focusable()
        .tab_stop(true)
        .cursor_pointer()
        .flex_none()
        .px(px(10.))
        .h(px(28.))
        .rounded(px(6.))
        .border_1()
        .border_color(t.c("border-default"))
        .text_color(t.c("text-primary"))
        .bg(t.c("bg-surface"))
        .hover(|s| s.bg(t.c("bg-hover")))
        .active(|s| s.bg(t.c("bg-selected")))
        .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
        .on_click(cx.listener(|app, _, _, cx| {
            if app.requests.failed && !app.requests.loading {
                app.refresh_requests(cx);
            }
        }))
        .child(label)
}

fn empty(failed: bool, t: Theme, cx: &mut Context<Workbench>) -> Div {
    let (glyph, title, text) = if failed {
        (
            "Alert02Icon",
            t.tr("Couldn't read the requests", "读不到请求"),
            t.tr(
                "The agent’s request log is unavailable or could not be read.",
                "此智能体未提供请求记录，或记录暂时无法读取。",
            ),
        )
    } else {
        (
            "Activity01Icon",
            t.tr("No requests yet", "还没有请求"),
            t.tr(
                "Turns show here as Kettu exchanges messages with the agent, from now on.",
                "从现在起，Kettu 和这个智能体收发消息时，每一轮会列在这里。",
            ),
        )
    };
    col()
        .flex_1()
        .min_h_0()
        .p(px(24.))
        .gap(px(4.))
        .items_center()
        .justify_center()
        .text_center()
        .child(
            row()
                .h(px(24.))
                .mb(px(8.))
                .child(icon(glyph, 15., t.c("text-disabled"))),
        )
        .child(
            div()
                .text_size(px(t.ui))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-primary"))
                .child(title),
        )
        .child(
            div()
                .max_w(px(280.))
                .text_size(px(t.ui - 0.5))
                .line_height(px(19.))
                .child(text),
        )
        .when(failed, |empty| {
            empty.child(div().mt(px(8.)).child(retry(t, cx)))
        })
}

fn loading(t: Theme) -> impl IntoElement {
    col()
        .id("requests-loading")
        .aria_label(t.tr("Reading…", "正在读取…"))
        .child(
            div()
                .mx(px(2.))
                .mt(px(2.))
                .mb(px(12.))
                .h(px(58.))
                .rounded(px(12.))
                .bg(t.c("bg-subtle")),
        )
        .children((0..6).map(|_| {
            div()
                .mx(px(6.))
                .my(px(8.))
                .h(px(24.))
                .rounded(px(6.))
                .bg(t.c("bg-subtle"))
        }))
}

fn inset(edge: Hsla) -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.), px(0.), edge)
            .spread_radius(px(0.5))
            .inset(),
    ]
}

fn note(t: Theme, local: bool) -> Div {
    row().items_start().gap(px(8.)).mx(px(2.)).mt(px(2.)).mb(px(12.))
        .px(px(10.5)).py(px(9.)).rounded(px(12.))
        .bg(t.c("bg-subtle")).border(px(0.5)).border_color(t.c("border-subtle"))
        .text_color(t.c("text-secondary"))
        .child(icon("InformationCircleIcon", 14., t.c("text-tertiary")).mt(px(2.)))
        .child(div().flex_1().min_w_0().child(if local { t.tr(
            "Counts come from the agent’s log. Some agents report one record per turn. Raw messages and tool inputs stay private.",
            "统计来自智能体日志，部分智能体仅按轮次记录。此处不显示消息原文和工具输入。",
        ) } else { t.tr(
            "This agent speaks ACP, which reports each turn rather than each request to the model, and rarely any tokens. Kettu shows the messages it exchanged since it started. Earlier turns are not kept.",
            "这个智能体走 ACP，只报每一轮，不报每次请求，也很少报 token。这里是 Kettu 这次启动以来和它收发的消息，更早的轮没有留下。",
        ) }))
}

fn card(t: Theme) -> Div {
    col()
        .min_w_0()
        .rounded(px(12.))
        .bg(t.c("shell-card"))
        .shadow(elevated_card_shadow(t, t.c("border-subtle")))
}

fn totals(rows: &[Row], width: f32, unit: TokenUnit, t: Theme, local: bool) -> Div {
    let sum = |f: fn(&Row) -> u64| rows.iter().map(f).fold(0u64, u64::saturating_add);
    let mut used = rows.iter().filter_map(Row::token_total);
    let total = used
        .next()
        .map(|first| used.fold(first, u64::saturating_add));
    let cells = [
        (
            if local {
                t.tr("Requests", "请求")
            } else {
                t.tr("Turns", "轮")
            },
            exact(rows.len() as u64),
        ),
        (t.tr("Messages", "消息"), exact(sum(|r| r.records))),
        (t.tr("Tools", "工具"), exact(sum(|r| r.tools))),
        (
            t.tr("Took", "用时"),
            duration(sum(|r| r.elapsed.unwrap_or_default()), false, t.zh),
        ),
        (
            t.tr("Tokens", "Token"),
            total
                .map(|n| tokens(n, unit, t.zh))
                .unwrap_or_else(|| "—".into()),
        ),
    ];
    let columns = if width <= 320. {
        2
    } else if width <= 460. {
        3
    } else {
        5
    };
    let narrow = columns < 5;
    let mut result = card(t)
        .mx(px(2.))
        .mb(px(12.))
        .px(px(4.))
        .py(px(if narrow { 4. } else { 10.5 }))
        .overflow_hidden();
    for (line, group) in cells.chunks(columns).enumerate() {
        let mut grid = row().w_full().items_stretch();
        for (i, (label, value)) in group.iter().enumerate() {
            let span = if line * columns + i == 4 {
                if narrow { 2. } else { 1.55 }
            } else {
                1.
            };
            grid = grid.child(
                col()
                    .w(relative(span / if narrow { columns as f32 } else { 5.55 }))
                    .min_w_0()
                    .px(px(if columns == 3 { 10. } else { 8. }))
                    .when(narrow, |d| d.py(px(6.)))
                    .when(i != 0, |d| d.border_l_1())
                    .when(line > 0, |d| d.border_t_1())
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(t.ui - 1.5))
                            .line_height(px(16.))
                            .child(*label),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(14.))
                            .line_height(px(20.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(value.clone()),
                    ),
            );
        }
        result = result.child(grid);
    }
    result
}

// The headings and buttons scroll together. Only the open detail card stays
// anchored at the visible left edge, as in .kr-table-wrap > .kr-detail.
#[derive(IntoElement)]
struct Table {
    session: usize,
    available: f32,
    rows: Vec<AnyElement>,
    detail: Option<(usize, Div)>,
    theme: Theme,
}

impl RenderOnce for Table {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let handle = window.use_keyed_state(("request-horizontal", self.session), cx, |_, _| {
            ScrollHandle::new()
        });
        let handle = handle.read(cx).clone();
        let overflow = (MIN_TABLE - self.available).max(0.);
        if let Some((index, detail)) = self.detail {
            self.rows.insert(
                index,
                detail
                    .relative()
                    .left((-handle.offset().x).min(px(overflow)))
                    .into_any_element(),
            );
        }
        col()
            .relative()
            .min_w_0()
            .w_full()
            .flex_none()
            .child(
                col()
                    .id(("request-table", self.session))
                    .w_full()
                    .min_w_0()
                    .flex_none()
                    .overflow_x_scroll()
                    .track_scroll(&handle)
                    .when(overflow > 0., |d| d.pb(px(10.)))
                    .children(self.rows),
            )
            .when(overflow > 0., |table| {
                table.child(horizontal_scrollbar("request-columns", &handle, self.theme))
            })
    }
}

fn grid() -> Div {
    row()
        .w_full()
        .min_w(px(MIN_TABLE))
        .flex_none()
        .gap(px(8.))
        .pl(px(6.))
        .pr(px(8.))
}

fn numbers(mut grid: Div, values: [String; 4], t: Theme) -> Div {
    for (i, (width, value)) in [52., 48., 44., 64.].into_iter().zip(values).enumerate() {
        grid = grid.child(
            div()
                .flex_none()
                .w(px(width))
                .truncate()
                .text_right()
                .when(i == 3, |d| d.text_color(t.c("text-tertiary")))
                .child(value),
        );
    }
    grid
}

fn table(app: &Workbench, width: f32, gutter: f32, cx: &mut Context<Workbench>) -> Table {
    let t = app.theme;
    let session = app.active;
    let mut rows = Vec::with_capacity(app.requests.rows.len() + 2);
    rows.push(
        numbers(
            grid()
                .pt(px(2.))
                .pb(px(4.))
                .text_size(px(t.ui - 2.))
                .line_height(px(16.))
                .child(div().w(px(14.)).flex_none())
                .child(div().w(px(56.)).flex_none())
                .child(div().flex_1().min_w_0().child(if app.live.is_some() {
                    t.tr("Model", "模型")
                } else {
                    t.tr("Turn", "轮")
                })),
            [
                t.tr("Sent", "发出").into(),
                t.tr("Updates", "更新").into(),
                t.tr("Tools", "工具").into(),
                t.tr("Took", "用时").into(),
            ],
            t,
        )
        .into_any_element(),
    );
    let mut detail = None;
    for (ix, request) in app.requests.rows.iter().enumerate() {
        let open = app.requests.expanded.as_ref() == Some(&request.id);
        let live = request.status == "running" && app.sessions[session].running;
        let failed = request.status == "failed";
        let id = request.id.clone();
        let prompt = if request.prompt.is_empty() && app.live.is_some() {
            t.tr("Not reported", "未提供").to_owned()
        } else if request.prompt.is_empty() {
            t.tr("Earlier turn", "更早的一轮").to_owned()
        } else {
            request.prompt.clone()
        };
        let label = if failed {
            format!("{} · {prompt}", t.tr("Failed", "失败"))
        } else if live {
            format!("{} · {prompt}", t.tr("Running", "进行中"))
        } else {
            prompt.clone()
        };
        let line = grid()
            .h(px(32.))
            .text_color(if open {
                t.c("text-primary")
            } else {
                t.c("text-secondary")
            })
            .child(
                row()
                    .w(px(14.))
                    .flex_none()
                    .child(marker(ix, live, open, t)),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(56.))
                    .whitespace_nowrap()
                    .text_color(t.c("text-tertiary"))
                    .when_some(request.sent_at, |d, at| d.child(Clock(at))),
            )
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .gap(px(6.))
                    .overflow_hidden()
                    .text_color(t.c("text-primary"))
                    .text_size(px(t.ui - 0.5))
                    .when(failed, |d| d.child(icon("Alert02Icon", 13., t.c("danger"))))
                    .child(div().flex_1().min_w_0().truncate().child(prompt)),
            );
        let counts = [
            count(&request.sent).to_string(),
            count(&request.received).to_string(),
            request.tools.to_string(),
            duration(request.elapsed.unwrap_or_default(), live, t.zh),
        ];
        // Keep keyboard focus on the same turn when a new page shifts the row indices.
        let button = test_target(row(), &format!("request-turn-{ix}"))
            .id(SharedString::from(format!("request-{session}-{id}")))
            .role(Role::Button)
            .aria_label(label)
            .aria_expanded(open)
            .focusable()
            .tab_stop(true)
            .cursor_pointer()
            .w_full()
            .min_w(px(MIN_TABLE))
            .flex_none()
            .rounded(px(4.8))
            .map(|d| {
                if open {
                    d.bg(t.c("bg-selected"))
                } else {
                    d.hover(|s| s.bg(t.c("bg-hover")))
                }
            })
            .active(|s| s.bg(t.c("bg-selected")))
            .focus_visible(|s| s.shadow(inset(t.c("focus-ring-color"))))
            .on_click(cx.listener(move |app, _, _, cx| {
                if app.active != session || app.requests.rows.get(ix).is_none_or(|row| row.id != id)
                {
                    return;
                }
                app.toggle_request(id.clone(), cx);
            }))
            .child(numbers(line, counts, t));
        rows.push(button.into_any_element());
        if open {
            detail = Some((rows.len(), request_detail(request, width, app, cx)));
        }
    }
    Table {
        session,
        available: width - 24. - gutter,
        rows,
        detail,
        theme: t,
    }
}

fn marker(ix: usize, live: bool, open: bool, t: Theme) -> AnyElement {
    if !live {
        return Chevron { open, t }.into_any_element();
    }
    let spin = icon("Loading03Icon", 12., t.c("text-secondary"));
    if t.reduce_motion {
        return spin.into_any_element();
    }
    spin.with_animation(
        ("request-spinner", ix),
        Animation::new(Duration::from_millis(900))
            .repeat_synced()
            .with_steps(24),
        |svg, phase| svg.with_transformation(Transformation::rotate(percentage(phase))),
    )
    .into_any_element()
}

#[derive(IntoElement)]
struct Chevron {
    open: bool,
    t: Theme,
}

impl RenderOnce for Chevron {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let open = self.open;
        let arrow = icon("ArrowRight01Icon", 12., self.t.c("text-tertiary"));
        // Never animate the initial mount or a freshly loaded page of turns.
        let state = window.use_keyed_state("request-chevron", cx, |_, _| Cell::new((open, false)));
        let (previous, changed) = state.read(cx).get();
        let animate = !self.t.reduce_motion && (changed || previous != open);
        state.read(cx).set((open, animate));
        if !animate {
            return arrow
                .with_transformation(Transformation::rotate(percentage(if open {
                    0.25
                } else {
                    0.
                })))
                .into_any_element();
        }
        arrow
            .with_animation(
                if open {
                    "request-open"
                } else {
                    "request-close"
                },
                Animation::new(Duration::from_millis(150)).with_easing(gpui::ease_out_quint()),
                move |svg, phase| {
                    let turn = if open { phase } else { 1. - phase };
                    svg.with_transformation(Transformation::rotate(percentage(turn * 0.25)))
                },
            )
            .into_any_element()
    }
}

// Resolve the zone once per mounted timestamp, not for every frame of a stream.
#[derive(IntoElement)]
struct Clock(i64);

impl RenderOnce for Clock {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let clock = window.use_keyed_state(("request-clock", self.0 as u64), cx, |_, _| {
            let local = OffsetDateTime::from_unix_timestamp_nanos(i128::from(self.0) * 1_000_000)
                .ok()
                .and_then(|dt| dt.checked_to_offset(UtcOffset::local_offset_at(dt).ok()?));
            SharedString::from(
                local
                    .map(|at| format!("{:02}:{:02}:{:02}", at.hour(), at.minute(), at.second()))
                    .unwrap_or_else(|| "—".into()),
            )
        });
        clock.read(cx).clone()
    }
}

fn request_detail(request: &Row, width: f32, app: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = app.theme;
    let mut body = card(t).gap(px(12.)).p(px(12.));
    if let Some(stop) = request.stop.as_ref().filter(|s| !s.is_empty()) {
        body = body.child(
            row().child(
                row()
                    .max_w_full()
                    .min_w_0()
                    .h(px(22.))
                    .gap(px(4.))
                    .px(px(6.5))
                    .rounded(px(4.2))
                    .bg(t.c("bg-subtle"))
                    .border(px(0.5))
                    .border_color(t.c("border-strong"))
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("text-secondary"))
                    .child(t.tr("stop", "停止原因"))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(stop.clone()),
                    ),
            ),
        );
    }
    if let Some(total) = request.token_total().filter(|&n| n > 0) {
        body = body.child(token_split(request, total, width, t));
    }
    let label = format!("{} · {}", t.tr("Messages", "消息"), request.records);
    let mut groups = section(label, t.tr("grouped by kind", "按种类归在一起"), t);
    if request.sent.is_empty() && request.received.is_empty() {
        groups = groups.child(t.tr("Nothing yet", "还没有"));
    } else {
        for (parts, glyph) in [
            (&request.sent, "ArrowUpRight01Icon"),
            (&request.received, "ArrowDownLeft01Icon"),
        ] {
            groups = groups.children(parts.iter().map(|part| group(part, glyph, t)));
        }
    }
    body = body.child(groups);
    if app.live.is_none() {
        body = body.child(
            section(
                t.tr("Raw", "原文").to_owned(),
                t.tr("JSON-RPC as Kettu exchanged it", "Kettu 收发的 JSON-RPC"),
                t,
            )
            .child(json::block(app, cx)),
        );
    }
    test_target(col(), "request-detail")
        .w_full()
        .min_w_0()
        .flex_none()
        .pl(px(if width <= 360. { 10. } else { 26. }))
        .pr(px(2.))
        .pt(px(2.))
        .pb(px(8.))
        .child(body)
}

fn token_split(request: &Row, total: u64, width: f32, t: Theme) -> Div {
    let values = &request.tokens;
    let parts = [
        (
            t.tr("Cache read", "缓存读"),
            values.cache_read,
            t.c("usage-green"),
        ),
        (
            t.tr("Cache write", "缓存写"),
            values.cache_write,
            t.c("usage-orange"),
        ),
        (t.tr("New input", "新输入"), values.input, t.c("usage-blue")),
        (t.tr("Output", "输出"), values.output, t.c("chart-4")),
    ];
    let mut bar = row()
        .h(px(6.))
        .gap(px(1.5))
        .rounded_full()
        .overflow_hidden()
        .bg(t.c("border-subtle"));
    let mut segments = parts
        .iter()
        .filter_map(|&(_, n, color)| n.filter(|&n| n > 0).map(|n| (n, color)))
        .peekable();
    let mut first = true;
    while let Some((n, color)) = segments.next() {
        bar = bar.child(
            div()
                .h_full()
                .min_w(px(3.))
                .w(relative(n as f32 / total as f32))
                .when(first, |d| d.rounded_l(px(3.)))
                .when(segments.peek().is_none(), |d| d.rounded_r(px(3.)))
                .bg(color),
        );
        first = false;
    }
    let mut split = col().gap(px(6.));
    let columns = if width <= 360. { 2 } else { 4 };
    for (line, chunk) in parts.chunks(columns).enumerate() {
        let mut cells = row().w_full().gap(px(6.)).items_start();
        for (i, &(label, value, color)) in chunk.iter().enumerate() {
            let mut item = row()
                .gap(px(4.))
                .flex_wrap()
                .text_size(px(t.ui))
                .line_height(px(19.))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(value.map(exact).unwrap_or_else(|| "—".into())),
                );
            if line * columns + i == 3
                && let Some(n) = values.reasoning.filter(|&n| n > 0)
            {
                let n = exact(n);
                item = item.child(div().text_size(px(t.ui - 2.)).line_height(px(16.)).child(
                    if t.zh {
                        format!("其中思考 {n}")
                    } else {
                        format!("{n} thinking")
                    },
                ));
            }
            cells = cells.child(
                col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        row()
                            .gap(px(5.))
                            .text_size(px(t.ui - 1.5))
                            .line_height(px(16.))
                            .child(div().flex_none().size(px(7.)).rounded(px(2.)).bg(color))
                            .child(div().min_w_0().child(label)),
                    )
                    .child(item),
            );
        }
        split = split.child(cells);
    }
    col().gap(px(8.)).child(bar).child(split)
}

fn section(title: String, meta: &'static str, t: Theme) -> Div {
    col().gap(px(6.)).min_w_0().child(
        row()
            .gap(px(8.))
            .line_height(px(16.))
            .child(
                div()
                    .flex_none()
                    .text_size(px(t.ui - 2.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title.to_uppercase()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_right()
                    .text_size(px(t.ui - 1.5))
                    .child(meta),
            ),
    )
}

fn group(part: &Part, glyph: &'static str, t: Theme) -> Div {
    let label = match part.label.as_str() {
        "prompt" => t.tr("Prompt", "提示词"),
        "tool-result" => t.tr("Tool result", "工具结果"),
        "attachment" => t.tr("Attachment", "附件"),
        "thinking" => t.tr("Reasoning", "推理"),
        "text" => t.tr("Text", "文本"),
        "tool-call" => t.tr("Tool call", "工具调用"),
        "other" => t.tr("Other", "其他"),
        other => other,
    };
    row()
        .min_w_0()
        .gap(px(8.))
        .py(px(5.5))
        .px(px(8.5))
        .line_height(px(18.))
        .rounded(px(4.8))
        .bg(t.c("bg-subtle"))
        .border(px(0.5))
        .border_color(t.c("border-subtle"))
        .child(icon(glyph, 13., t.c("text-tertiary")))
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .text_color(if part.error {
                    t.c("danger")
                } else {
                    t.c("text-primary")
                })
                .child(label.to_owned()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(t.c("text-secondary"))
                .child(part.preview.clone()),
        )
        .when(part.count > 1, |line| {
            line.child(div().flex_none().child(format!("×{}", part.count)))
        })
}

fn count(parts: &[Part]) -> u64 {
    parts
        .iter()
        .map(|part| part.count)
        .fold(0, u64::saturating_add)
}

fn exact(n: u64) -> String {
    let mut s = n.to_string();
    for index in (1..s.len()).rev().skip(2).step_by(3) {
        s.insert(index, ',');
    }
    s
}

fn tokens(n: u64, unit: TokenUnit, zh: bool) -> String {
    if unit == TokenUnit::Exact {
        return exact(n);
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
    for (index, &(base, suffix)) in units.iter().enumerate() {
        if n >= base {
            let tenths = n.saturating_add(base / 20) / (base / 10);
            if index > 0 && tenths == 10 * (units[index - 1].0 / base) {
                return format!("1{}", units[index - 1].1);
            }
            return if tenths.is_multiple_of(10) {
                format!("{}{suffix}", tenths / 10)
            } else {
                format!("{}.{}{suffix}", tenths / 10, tenths % 10)
            };
        }
    }
    n.to_string()
}

fn duration(ms: u64, live: bool, zh: bool) -> String {
    if ms == 0 {
        return if live { "…" } else { "—" }.into();
    }
    let seconds = ms.saturating_add(500) / 1000;
    let minutes = seconds / 60;
    let hours = minutes / 60;
    match (zh, seconds) {
        (true, 0..60) => format!("{seconds} 秒"),
        (true, 60..3600) => format!("{minutes} 分 {} 秒", seconds % 60),
        (true, _) => format!("{hours} 小时 {} 分", minutes % 60),
        (false, 0..60) => format!("{seconds}s"),
        (false, 60..3600) => format!("{minutes}m {}s", seconds % 60),
        (false, _) => format!("{hours}h {}m", minutes % 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_and_split_use_different_precision() {
        assert_eq!(tokens(2720, TokenUnit::Compact, true), "2720");
        assert_eq!(tokens(2720, TokenUnit::Compact, false), "2.7K");
        assert_eq!(tokens(999_999, TokenUnit::Compact, false), "1M");
        assert_eq!(tokens(27_600, TokenUnit::Compact, true), "2.8万");
        assert_eq!(tokens(23_456_780, TokenUnit::Exact, false), "23,456,780");
        assert_eq!(exact(1200), "1,200");
    }

    #[test]
    fn only_an_active_unfinished_turn_shows_the_ellipsis() {
        assert_eq!(duration(0, true, true), "…");
        assert_eq!(duration(0, false, false), "—");
        assert_eq!(duration(1_100, false, true), "1 秒");
        assert_eq!(duration(59_500, false, false), "1m 0s");
        assert_eq!(duration(3_660_000, false, true), "1 小时 1 分");
    }
}
