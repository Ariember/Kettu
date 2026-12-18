mod live;

use gpui::prelude::*;
use gpui::{
    Animation, AnimationExt, AnyElement, Div, FontWeight, Stateful, WindowControlArea, div, px,
};
use std::time::Duration;

use crate::Workbench;
use crate::catalog::data::{
    PermLevel, RoutineExample, RoutineItem, RoutineRowState, RoutineSchedule, RunOutcomeKind,
    ScheduleKind, preview_sample_routines, preview_sample_runs, routine_examples, weekday_short,
};
use crate::catalog::widgets::{
    BtnSize, BtnVariant, PillTone, button_base, card_surface, catalog_card_shadow, kettu_input,
    kettu_textarea, status_pill, text_medium, thumb_shadow, toggle_switch, ui_medium,
};
use crate::catalog::{RoutineOwnerFilter, RoutineSubView, WorkflowEntryOrigin};
use crate::ui::{SCROLLBAR_WIDTH, Theme, col, icon, row, scrollbar};

const EXAMPLE_GAP: f32 = 12.;
const EXAMPLE_INSET: f32 = 16.;

// GPUI rounds individual half device pixels down. Accumulate paired CSS
// insets before rounding, so two 14px paddings still span 28px at 125%.
fn css_px(logical: f32, scale: f32) -> gpui::Pixels {
    px((logical * scale).round() / scale)
}

fn paired_insets(logical: f32, scale: f32) -> (gpui::Pixels, gpui::Pixels) {
    let start = css_px(logical, scale);
    (start, css_px(logical * 2., scale) - start)
}

fn example_columns(content_width: f32) -> usize {
    // repeat(auto-fill, minmax(260px, 1fr)) within the capped routines page.
    ((content_width + EXAMPLE_GAP) / (260. + EXAMPLE_GAP))
        .floor()
        .clamp(1., 3.) as usize
}

// The empty description fits on two lines in either locale at 420px. Choose
// the narrowest balanced pair using the actual font, keeping GPUI in charge
// of wrapping when the card cannot fit that pair.
fn description_width(text: &str, width: f32, x_at: impl Fn(usize) -> f32) -> f32 {
    const LIMIT: f32 = 420.;
    if width <= LIMIT {
        return LIMIT;
    }
    text.char_indices()
        .filter(|(_, c)| c.is_whitespace() || (!c.is_ascii() && !matches!(c, '，' | '。')))
        .map(|(i, c)| {
            let left = x_at(if c.is_whitespace() {
                i + c.len_utf8()
            } else {
                i
            });
            left.max(width - left)
        })
        .fold(LIMIT, f32::min)
        .ceil()
}

// .ui-as-rise in affect/app-shell.tsx. Each tile has the same duration;
// the delay affects only its start time, never its layout or tab order.
fn example_rise(index: usize) -> Animation {
    const RISE_MS: u64 = 420;
    let delay = index as u64 * 35;
    let total = RISE_MS + delay;
    let ease = gpui::ease_out_quint();
    Animation::new(Duration::from_millis(total)).with_easing(move |progress| {
        ease(((progress * total as f32 - delay as f32) / RISE_MS as f32).clamp(0., 1.))
    })
}

impl Workbench {
    pub(crate) fn render_routines_root(
        &mut self,
        width: f32,
        height: f32,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        if self.live.is_some() {
            return self.render_live_routines_root(width, height, window, cx);
        }
        match self.catalog.routine_view.clone() {
            RoutineSubView::List => self.render_routines_list(width, height, window, cx),
            RoutineSubView::Detail(id) => {
                self.render_routine_editor(Some(&id), width, height, window, cx)
            }
            RoutineSubView::NewDraft => self.render_routine_editor(None, width, height, window, cx),
            RoutineSubView::WorkflowPreview(wf_id) => {
                self.render_workflow_run_preview(&wf_id, width, height, window, cx)
            }
        }
    }

    fn render_routines_list(
        &mut self,
        width: f32,
        height: f32,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let avail = (width - SCROLLBAR_WIDTH).max(1.);
        let scroll = window.use_state(cx, |_, _| gpui::ScrollHandle::new());
        let scroll = scroll.read(cx).clone();
        let page = |content: Div| {
            div()
                .relative()
                .w(px(width))
                .h(px(height))
                .bg(t.c("bg-app"))
                .child(
                    div()
                        .id("catalog-routines-scroll")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&scroll)
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .h(px(40.))
                                .window_control_area(WindowControlArea::Drag),
                        )
                        .child(div().w_full().pr(px(SCROLLBAR_WIDTH)).child(content)),
                )
                .child(scrollbar("catalog-routines-scrollbar", &scroll, t))
                .into_any_element()
        };
        let scale = window.scale_factor();
        let viewport = window.viewport_size().width / px(1.);
        let small = viewport <= 600.;
        let (pad_x, pad_top, pad_bottom) = if small {
            (16., 52., 40.)
        } else if viewport <= 759. {
            (24., 46., 48.)
        } else {
            (32., 46., 56.)
        };
        let empty = self.catalog.routines.is_empty();
        let ex_cols = example_columns(avail.min(960.) - pad_x * 2.);
        let page_title = t.tr("Routines", "定时任务");

        // Examples are available in both an empty workspace and the demo.
        if empty {
            let head = col()
                .w_full()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(if small { 20. } else { 24. }))
                        .line_height(px(if small { 26. } else { 32. }))
                        .font_weight(text_medium(page_title))
                        .text_color(t.c("shell-strong"))
                        .child(page_title),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .line_height(px(20.))
                        .text_color(t.c("shell-text"))
                        .child(t.tr(
                            "Agent tasks that run on a schedule, inside the permissions you give them.",
                            "按计划运行的智能体任务，只在你给的权限内行事。",
                        )),
                );

            let empty_card = self.render_routines_empty_card(t, window, cx);
            let examples_block = self.render_examples_grid(ex_cols, scale, cx);

            return page(
                col()
                    .w_full()
                    .max_w(px(960.))
                    .mx_auto()
                    .px(px(pad_x))
                    .pt(css_px(pad_top, scale))
                    .pb(px(pad_bottom))
                    .child(head)
                    .child(empty_card)
                    .child(
                        div()
                            .mt(px(if small { 32. } else { 36. }))
                            .w_full()
                            .child(examples_block),
                    ),
            );
        }

        let filter = self.catalog.routine_filter;
        let query = self
            .catalog
            .inputs
            .routine_search
            .as_ref()
            .map(|s| s.read(cx).value().trim().to_lowercase())
            .unwrap_or_default();

        let all_count = self.catalog.routines.len();
        let standalone_count = self
            .catalog
            .routines
            .iter()
            .filter(|r| r.bot_owner.is_none())
            .count();
        let bot_count = all_count.saturating_sub(standalone_count);
        let unread_count = self
            .catalog
            .routines
            .iter()
            .filter(|r| r.has_unseen())
            .count();

        let filtered: Vec<RoutineItem> = self
            .catalog
            .routines
            .iter()
            .filter(|r| match filter {
                RoutineOwnerFilter::All => true,
                RoutineOwnerFilter::Standalone => r.bot_owner.is_none(),
                RoutineOwnerFilter::Bot => r.bot_owner.is_some(),
            })
            .filter(|r| {
                query.is_empty()
                    || r.name_en.to_lowercase().contains(&query)
                    || r.name_zh.to_lowercase().contains(&query)
                    || r.prompt_en.to_lowercase().contains(&query)
                    || r.prompt_zh.to_lowercase().contains(&query)
            })
            .cloned()
            .collect();

        let on_list: Vec<RoutineItem> = filtered.iter().filter(|r| r.enabled).cloned().collect();
        let off_list: Vec<RoutineItem> = filtered.iter().filter(|r| !r.enabled).cloned().collect();

        let search_box = self
            .catalog
            .inputs
            .routine_search
            .as_ref()
            .map(|s| kettu_input(s, Some("Search01Icon"), true, 30., t).w(px(210.)));

        let head = row()
            .w_full()
            .items_end()
            .justify_between()
            .flex_wrap()
            .gap(px(12.))
            .child(
                col()
                    .gap(px(4.))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(
                                div()
                                    .font_family("Manrope")
                                    .text_size(px(24.))
                                    .line_height(px(32.))
                                    .font_weight(text_medium(page_title))
                                    .text_color(t.c("shell-strong"))
                                    .child(page_title),
                            )
                            .child(status_pill(
                                t,
                                t.tr("In-memory preview", "内存预览模式"),
                                PillTone::Info,
                            )),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .line_height(px(20.))
                            .text_color(t.c("shell-text"))
                            .child(t.tr(
                                "Agent tasks that run on a schedule, inside the permissions you give them.",
                                "按计划运行的智能体任务，只在你给的权限内行事。",
                            )),
                    ),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        button_base(
                            "rt-clear-previews",
                            t.tr("Reset empty", "返回空态"),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Md,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.catalog.routines.clear();
                            cx.notify();
                        })),
                    )
                    .when(unread_count > 0, |el| {
                        el.child(
                            button_base(
                                "rt-mark-all-read",
                                t.tr("Mark all read", "全部标为已读"),
                                Some("TickDouble02Icon"),
                                BtnVariant::Secondary,
                                BtnSize::Md,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                for r in &mut this.catalog.routines {
                                    if r.has_unseen() {
                                        r.state = RoutineRowState::Scheduled;
                                    }
                                }
                                cx.notify();
                            })),
                        )
                    })
                    .child(
                        button_base(
                            "rt-toggle-examples",
                            t.tr("Examples", "示例模板"),
                            Some("Calendar03Icon"),
                            if self.catalog.show_routine_examples {
                                BtnVariant::SolidInk
                            } else {
                                BtnVariant::Secondary
                            },
                            BtnSize::Md,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.catalog.show_routine_examples =
                                !this.catalog.show_routine_examples;
                            cx.notify();
                        })),
                    )
                    .child(
                        button_base(
                            "rt-new-btn",
                            t.tr("New routine", "新建定时任务"),
                            Some("PlusSignIcon"),
                            BtnVariant::Primary,
                            BtnSize::Md,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.start_new_routine_draft(None, window, cx);
                        })),
                    ),
            );

        let filter_bar = row()
            .w_full()
            .justify_between()
            .flex_wrap()
            .gap(px(10.))
            .child(
                row()
                    .p(px(2.))
                    .gap(px(2.))
                    .rounded(px(8.))
                    .bg(t.c("segment-track"))
                    .border_1()
                    .border_color(t.c("segment-track-border"))
                    .children(
                        [
                            (RoutineOwnerFilter::All, t.tr("All", "全部"), all_count),
                            (
                                RoutineOwnerFilter::Standalone,
                                t.tr("Standalone", "独立任务"),
                                standalone_count,
                            ),
                            (
                                RoutineOwnerFilter::Bot,
                                t.tr("Bot routines", "Bot 定时任务"),
                                bot_count,
                            ),
                        ]
                        .into_iter()
                        .map(|(f, label, cnt)| {
                            let active = filter == f;
                            row()
                                .id(("rt-owner-seg", f as usize))
                                .role(gpui::Role::Tab)
                                .aria_label(label)
                                .h(px(26.))
                                .px(px(11.))
                                .gap(px(5.))
                                .rounded(px(6.))
                                .cursor_pointer()
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                                .when(active, |el| {
                                    el.bg(t.c("segment-thumb"))
                                        .border_1()
                                        .border_color(t.c("segment-thumb-border"))
                                        .shadow(thumb_shadow(t))
                                })
                                .text_size(px(12.5))
                                .font_weight(ui_medium(t))
                                .text_color(if active {
                                    t.c("segment-text-active")
                                } else {
                                    t.c("segment-text")
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.catalog.routine_filter = f;
                                    cx.notify();
                                }))
                                .child(label)
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.c("shell-faint"))
                                        .child(cnt.to_string()),
                                )
                        }),
                    ),
            )
            .when_some(search_box, |el, sb| el.child(sb));

        let mut content = col()
            .w_full()
            .max_w(px(960.))
            .mx_auto()
            .px(px(pad_x))
            .pt(css_px(pad_top, scale))
            .pb(px(pad_bottom))
            .gap(px(18.))
            .child(head)
            .child(filter_bar);

        if self.catalog.show_routine_examples {
            content = content.child(self.render_examples_grid(ex_cols, scale, cx));
        }

        if filtered.is_empty() {
            content = content.child(
                card_surface(t)
                    .items_center()
                    .py(px(28.))
                    .px(px(20.))
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-ink"))
                            .child(t.tr("No matching routines", "没有匹配的定时任务")),
                    ),
            );
        }

        if !on_list.is_empty() {
            content = content.child(
                col()
                    .gap(px(10.))
                    .child(
                        row()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(14.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-ink"))
                                    .child(t.tr("On", "开启")),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(t.c("text-tertiary"))
                                    .child(on_list.len().to_string()),
                            ),
                    )
                    .child(
                        card_surface(t).overflow_hidden().children(
                            on_list
                                .iter()
                                .enumerate()
                                .map(|(idx, r)| self.render_routine_row(r, idx > 0, cx)),
                        ),
                    ),
            );
        }

        if !off_list.is_empty() {
            content = content.child(
                col()
                    .mt(px(6.))
                    .gap(px(10.))
                    .child(
                        row()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(14.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-ink"))
                                    .child(t.tr("Off", "关闭")),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(t.c("text-tertiary"))
                                    .child(off_list.len().to_string()),
                            ),
                    )
                    .child(
                        card_surface(t).overflow_hidden().children(
                            off_list
                                .iter()
                                .enumerate()
                                .map(|(idx, r)| self.render_routine_row(r, idx > 0, cx)),
                        ),
                    ),
            );
        }

        content = content.child(
            div()
                .text_size(px(12.))
                .text_color(t.c("text-tertiary"))
                .child(t.tr(
                    "Routines run only while Kettu is open. They pause when an agent has less than 10% of a plan limit left.",
                    "定时任务只在 Kettu 打开时运行。智能体距离套餐限额不到 10% 时，定时任务会暂停。",
                )),
        );

        page(content)
    }

    fn render_routines_empty_card(
        &self,
        t: Theme,
        window: &gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let description = t.tr(
            "A routine sends a prompt to an agent on a schedule, each run in a session of its own, while Kettu is open.",
            "定时任务在 Kettu 打开时按计划把提示词发给智能体，每次运行都在一个单独的会话里。",
        );
        let mut run = window.text_style().to_run(description.len());
        run.font.family = self.settings.ui_family().into();
        let line = window
            .text_system()
            .shape_line(description.into(), px(13.), &[run], None);
        let wrap = description_width(description, line.width / px(1.), |i| {
            line.x_for_index(i) / px(1.)
        });
        let scale = window.scale_factor();
        let (title_gap, button_gap) = paired_insets(18., scale);
        let mut week_dots = div().relative().w(px(106.)).h(css_px(46., scale));
        for hour in 0usize..3 {
            for day in 0usize..7 {
                let lit = (hour == 0 && day < 5) || (hour == 2 && day == 4);
                let d = if lit { 6.8 } else { 4.8 };
                let cx_dot = 8. + (day as f32) * 15.;
                let cy_dot = 8. + (hour as f32) * 15.;
                week_dots = week_dots.child(
                    div()
                        .absolute()
                        .left(px(cx_dot - d * 0.5))
                        .top(px(cy_dot - d * 0.5))
                        .w(px(d))
                        .h(px(d))
                        .rounded(px(999.))
                        .bg(if lit {
                            t.c("shell-ink")
                        } else {
                            t.c("shell-line-strong")
                        }),
                );
            }
        }

        col()
            .w_full()
            .mt(px(28.))
            .pt(px(36.))
            .pb(px(32.))
            .px(px(24.))
            .items_center()
            .rounded(px(12.))
            .bg(t.c("shell-card"))
            .shadow(catalog_card_shadow(t, false))
            .child(week_dots)
            .child(
                div()
                    .mt(title_gap)
                    .text_size(px(13.))
                    .line_height(px(20.))
                    .font_weight(ui_medium(t))
                    .text_color(t.c("shell-strong"))
                    .child(t.tr("No routines yet", "还没有定时任务")),
            )
            .child(
                div()
                    .mt(px(4.))
                    .mb(button_gap)
                    .w_full()
                    .max_w(px(wrap))
                    .text_center()
                    .text_size(px(13.))
                    .line_height(px(20.))
                    .text_color(t.c("shell-muted"))
                    .child(description),
            )
            .child(
                button_base(
                    "rt-empty-new-btn",
                    t.tr("New routine", "新建定时任务"),
                    Some("PlusSignIcon"),
                    BtnVariant::Primary,
                    BtnSize::Md,
                    t,
                )
                .h(px(28.))
                .px(px(10.))
                .gap(px(6.))
                .rounded(px(6.))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.start_new_routine_draft(None, window, cx);
                })),
            )
    }

    fn render_examples_grid(&self, cols: usize, scale: f32, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let examples = routine_examples();
        let (top, bottom) = paired_insets(14., scale);
        let mut grid = col().mt(px(EXAMPLE_GAP)).gap(px(EXAMPLE_GAP));
        for (row_index, chunk) in examples.chunks(cols).enumerate() {
            let mut line = row().items_stretch().gap(px(EXAMPLE_GAP));
            for (column, ex) in chunk.iter().enumerate() {
                let ex_id = ex.id;
                let ex_title = t.tr(ex.name_en, ex.name_zh);
                let action = if t.zh {
                    format!("从 {ex_title} 开始")
                } else {
                    format!("Start from {ex_title}")
                };
                let perm_text = if ex.web_access {
                    format!("{} · {}", ex.perm_level.title(t), t.tr("web", "联网"))
                } else {
                    ex.perm_level.title(t).to_string()
                };

                let card = col()
                    .id(gpui::SharedString::from(format!("rt-ex-{}", ex.id)))
                    .role(gpui::Role::Button)
                    .aria_label(action)
                    .aria_description(t.tr(ex.prompt_en, ex.prompt_zh))
                    .group("routine-example")
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .px(px(EXAMPLE_INSET))
                    .pt(top)
                    .pb(bottom)
                    .gap(px(12.)) // 6px flex gap plus the badges' 6px top margin.
                    .rounded(px(12.))
                    .bg(t.c("shell-card"))
                    .shadow(catalog_card_shadow(t, false))
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                    .hover(move |s| s.shadow(catalog_card_shadow(t, true)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.start_new_routine_from_example(ex_id, window, cx);
                    }))
                    .child(
                        row()
                            .absolute()
                            .right(px(14.))
                            .top(px(14.))
                            .h(px(20.))
                            .gap(px(2.))
                            .text_size(px(12.))
                            .font_weight(ui_medium(t))
                            .text_color(t.c("shell-ink"))
                            .opacity(0.)
                            .group_hover("routine-example", |s| s.opacity(1.))
                            .child(t.tr("Use", "使用"))
                            .child(icon("ArrowRight01Icon", 13., t.c("shell-ink"))),
                    )
                    .child(
                        col()
                            .gap(css_px(6., scale))
                            .child(
                                div()
                                    .mr(px(48.))
                                    .truncate()
                                    .text_size(px(13.))
                                    .line_height(px(20.))
                                    .font_weight(text_medium(ex_title))
                                    .text_color(t.c("shell-strong"))
                                    .child(ex_title),
                            )
                            .child(
                                div()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .line_clamp(2)
                                    .text_size(px(12.5))
                                    .line_height(px(18.))
                                    .text_color(t.c("shell-muted"))
                                    .child(t.tr(ex.prompt_en, ex.prompt_zh)),
                            ),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(6.))
                            .child(
                                row()
                                    .flex_none()
                                    .h(px(20.))
                                    .px(px(7.))
                                    .gap(px(4.))
                                    .rounded(px(999.))
                                    .bg(t.c("shell-chip"))
                                    .text_size(px(11.5))
                                    .font_weight(ui_medium(t))
                                    .line_height(px(18.))
                                    .text_color(t.c("shell-muted"))
                                    .whitespace_nowrap()
                                    .child(icon("Calendar03Icon", 12., t.c("shell-muted")))
                                    .child(ex.schedule.display(t)),
                            )
                            .child(
                                row()
                                    .flex_none()
                                    .h(px(20.))
                                    .px(px(7.))
                                    .rounded(px(999.))
                                    .bg(t.c("shell-chip"))
                                    .text_size(px(11.5))
                                    .font_weight(ui_medium(t))
                                    .line_height(px(18.))
                                    .text_color(t.c("shell-muted"))
                                    .whitespace_nowrap()
                                    .child(perm_text),
                            ),
                    );
                line = if t.reduce_motion {
                    line.child(card)
                } else {
                    let index = row_index * cols + column;
                    line.child(card.with_animation(
                        ("routine-example-rise", index),
                        example_rise(index),
                        |el, progress| el.top(px((1. - progress) * 8.)).opacity(progress),
                    ))
                };
            }
            for _ in chunk.len()..cols {
                line = line.child(div().flex_1().min_w_0().px(px(EXAMPLE_INSET)));
            }
            grid = grid.child(line);
        }

        col()
            .w_full()
            .child(
                div()
                    .text_size(px(11.))
                    .line_height(px(16.))
                    .font_weight(ui_medium(t))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("START FROM AN EXAMPLE", "从示例开始")),
            )
            .child(
                div()
                    .mx(px(2.))
                    .mt(px(4.))
                    .text_size(px(12.5))
                    .line_height(css_px(18., scale))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "Opens New routine with these filled in. Nothing runs until you create it.",
                        "打开填好这些的新建定时任务，创建之前什么都不运行。",
                    )),
            )
            .child(grid)
    }

    fn render_routine_row(
        &self,
        r: &RoutineItem,
        has_top_border: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let id_open = r.id.clone();
        let id_read = r.id.clone();
        let id_dup = r.id.clone();
        let id_toggle = r.id.clone();
        let title_notice = r.name(t).to_string();

        let row_bg = match r.state {
            RoutineRowState::WaitingApproval if r.enabled => Some(t.c("tone-amber-fill")),
            RoutineRowState::UnseenFailed if r.enabled => Some(t.c("tone-red-fill")),
            _ => None,
        };
        let left_accent = match r.state {
            RoutineRowState::WaitingApproval if r.enabled => Some(t.c("tone-amber-dot")),
            RoutineRowState::UnseenFailed if r.enabled => Some(t.c("tone-red")),
            RoutineRowState::UnseenDone if r.enabled => Some(t.c("control-on")),
            _ => None,
        };

        let badge = match r.state {
            RoutineRowState::WaitingApproval if r.enabled => Some(status_pill(
                t,
                t.tr(r.status_en, r.status_zh),
                PillTone::Warn,
            )),
            RoutineRowState::UnseenFailed if r.enabled => {
                Some(status_pill(t, t.tr("1 failed", "1 次失败"), PillTone::Bad))
            }
            RoutineRowState::UnseenDone if r.enabled => Some(status_pill(
                t,
                t.tr("1 new result", "1 条新结果"),
                PillTone::Accent,
            )),
            _ => None,
        };

        let matched_session_idx = if self.demo {
            r.runs
                .first()
                .and_then(|run| run.session_title)
                .and_then(|hint| self.find_session_index(hint))
        } else {
            None
        };

        col()
            .id(gpui::SharedString::from(format!("rt-row-{}", r.id)))
            .role(gpui::Role::Button)
            .aria_label(title_notice.clone())
            .w_full()
            .px(px(16.))
            .py(px(12.))
            .gap(px(5.))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
            .when(has_top_border, |el| {
                el.border_t_1().border_color(t.c("border-subtle"))
            })
            .when_some(row_bg, |el, bg| el.bg(bg))
            .when_some(left_accent, |el, ac| el.border_l_2().border_color(ac))
            .hover(|s| s.bg(t.c("bg-hover")))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_routine_detail(&id_open, window, cx);
            }))
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(8.))
                            .when(!r.enabled, |el| el.opacity(0.58))
                            .when(r.has_unseen() && r.enabled, |el| {
                                el.child(div().w(px(7.)).h(px(7.)).rounded(px(999.)).bg(
                                    if r.state == RoutineRowState::UnseenFailed {
                                        t.c("tone-red")
                                    } else {
                                        t.c("control-on")
                                    },
                                ))
                            })
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13.))
                                    .font_weight(text_medium(&title_notice))
                                    .text_color(t.c("shell-strong"))
                                    .child(r.name(t).to_string()),
                            )
                            .when_some(badge, |el, b| el.child(b)),
                    )
                    .child(
                        row()
                            .flex_none()
                            .gap(px(6.))
                            .when(r.has_unseen(), |el| {
                                el.child(
                                    button_base(
                                        gpui::SharedString::from(format!("rt-read-{}", r.id)),
                                        t.tr("Mark read", "标为已读"),
                                        Some("Tick02Icon"),
                                        BtnVariant::Secondary,
                                        BtnSize::Sm,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            if let Some(target) = this
                                                .catalog
                                                .routines
                                                .iter_mut()
                                                .find(|x| x.id == id_read)
                                            {
                                                target.state = RoutineRowState::Scheduled;
                                            }
                                            cx.notify();
                                        },
                                    )),
                                )
                            })
                            .when_some(matched_session_idx, |el, sidx| {
                                el.child(
                                    button_base(
                                        gpui::SharedString::from(format!("rt-ses-{}", r.id)),
                                        t.tr("Open session", "查看会话"),
                                        Some("ArrowUpRight01Icon"),
                                        BtnVariant::Secondary,
                                        BtnSize::Sm,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.open_session(sidx, window, cx);
                                        },
                                    )),
                                )
                            })
                            .child(
                                button_base(
                                    gpui::SharedString::from(format!("rt-run-{}", r.id)),
                                    t.tr("Run now", "立即运行"),
                                    Some("PlayIcon"),
                                    BtnVariant::Secondary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.report_routine_host_unavailable(&title_notice, cx);
                                    },
                                )),
                            )
                            .child(
                                button_base(
                                    gpui::SharedString::from(format!("rt-dup-{}", r.id)),
                                    t.tr("Duplicate", "复制"),
                                    Some("Copy01Icon"),
                                    BtnVariant::Secondary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.start_new_routine_draft(Some(&id_dup), window, cx);
                                    },
                                )),
                            )
                            .child(
                                toggle_switch(
                                    gpui::SharedString::from(format!("rt-sw-{}", r.id)),
                                    r.enabled,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        if let Some(target) = this
                                            .catalog
                                            .routines
                                            .iter_mut()
                                            .find(|x| x.id == id_toggle)
                                        {
                                            target.enabled = !target.enabled;
                                        }
                                        cx.notify();
                                    },
                                )),
                            ),
                    ),
            )
            .child(
                col()
                    .gap(px(4.))
                    .when(!r.enabled, |el| el.opacity(0.58))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.5))
                            .text_color(t.c("text-secondary"))
                            .child(r.prompt(t).to_string()),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(6.))
                            .text_size(px(12.))
                            .text_color(t.c("text-secondary"))
                            .child(
                                row()
                                    .gap(px(4.))
                                    .child(icon("Calendar03Icon", 13., t.c("text-tertiary")))
                                    .child(r.schedule.display(t)),
                            )
                            .child("·")
                            .child(
                                row()
                                    .gap(px(4.))
                                    .child(icon("FolderMark", 13., t.c("text-tertiary")))
                                    .child(r.project.clone().unwrap_or_else(|| {
                                        t.tr("No project", "无项目").to_string()
                                    })),
                            )
                            .child("·")
                            .child(
                                row()
                                    .gap(px(4.))
                                    .child(icon(r.agent_mark, 13., t.c("shell-ink")))
                                    .child(r.agent_label),
                            )
                            .when_some(r.bot_owner, |el, (bname, bhandle)| {
                                el.child("·").child(
                                    row()
                                        .px(px(6.))
                                        .py(px(1.))
                                        .gap(px(4.))
                                        .rounded(px(999.))
                                        .bg(t.c("bg-subtle"))
                                        .text_color(t.c("shell-ink"))
                                        .child(bname)
                                        .child(
                                            div()
                                                .text_color(t.c("text-tertiary"))
                                                .child(format!("@{}", bhandle)),
                                        ),
                                )
                            })
                            .child("·")
                            .child(div().text_color(t.c("text-tertiary")).child(if r.enabled {
                                format!("{}: {}", t.tr("Next", "下次"), t.tr(r.next_en, r.next_zh))
                            } else {
                                t.tr("Off", "已关闭").to_string()
                            })),
                    ),
            )
    }

    fn render_routine_editor(
        &mut self,
        routine_id: Option<&str>,
        width: f32,
        height: f32,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        self.ensure_inputs(window, cx);

        let is_new = routine_id.is_none();
        let current: RoutineItem = if let Some(rid) = routine_id {
            let Some(found) = self.catalog.routines.iter().find(|x| x.id == rid).cloned() else {
                self.catalog.routine_view = RoutineSubView::List;
                return self.render_routines_list(width, height, window, cx);
            };
            found
        } else {
            self.catalog.new_routine_draft.clone()
        };

        let pad_x = if width >= 760. { 40. } else { 20. };
        let two_cols = width >= 880.;
        let name_inp = self
            .catalog
            .inputs
            .routine_name_input
            .as_ref()
            .map(|s| kettu_input(s, None, false, 30., t).w(px(230.)));

        let title_for_notice = current.name(t).to_string();
        let cur_id = current.id.clone();
        let dup_id = current.id.clone();
        let del_id = current.id.clone();

        let bar_actions = if is_new {
            row()
                .flex_wrap()
                .gap(px(8.))
                .child(
                    button_base(
                        "rt-load-preview-list",
                        t.tr("Load list preview", "载入列表预览样本"),
                        Some("ViewIcon"),
                        BtnVariant::Ghost,
                        BtnSize::Md,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.catalog.routines = preview_sample_routines();
                        this.catalog.routine_view = RoutineSubView::List;
                        this.notice(
                            this.theme.tr(
                                "Loaded in-memory UI preview samples (filters, badges, and layout records only; no timers scheduled).",
                                "已载入内存界面预览样本（仅展示筛选、徽标与记录布局样式，未启动定时任务）。",
                            ),
                            cx,
                        );
                        cx.notify();
                    })),
                )
                .child(
                    button_base(
                        "rt-new-cancel",
                        t.tr("Cancel", "取消"),
                        None,
                        BtnVariant::Secondary,
                        BtnSize::Md,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.catalog.routine_view = RoutineSubView::List;
                        cx.notify();
                    })),
                )
                .child(
                    button_base(
                        "rt-new-submit",
                        t.tr("Create routine", "创建定时任务"),
                        Some("PlusSignIcon"),
                        BtnVariant::Primary,
                        BtnSize::Md,
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        let seq = this.catalog.next_seq();
                        let new_id = format!("rt-draft-{seq}");
                        let mut saved = this.catalog.new_routine_draft.clone();
                        saved.id = new_id.clone();
                        if saved.name_en.trim().is_empty() && saved.name_zh.trim().is_empty() {
                            saved.name_en = format!("Preview draft #{seq}");
                            saved.name_zh = format!("本地预览草稿 #{seq}");
                        }
                        saved.status_en = "In-memory draft · Not scheduled";
                        saved.status_zh = "内存预览草稿 · 未接入调度";
                        saved.next_en = "Preview only";
                        saved.next_zh = "仅界面预览";
                        saved.runs.clear();
                        this.catalog.routines.insert(0, saved);
                        this.catalog.editing_routine_prompt = false;
                        this.catalog.routine_view = RoutineSubView::Detail(new_id);
                        this.sync_routine_inputs(window, cx);
                        this.notice(
                            this.theme.tr(
                                "Isolation preview: kept in memory only for UI browsing and search; routines.json and timers are untouched.",
                                "隔离模式预览：仅存入当前内存列表供界面浏览与搜索，未写入 routines.json，不会创建系统定时任务。",
                            ),
                            cx,
                        );
                        cx.notify();
                    })),
                )
        } else {
            let notice_run = title_for_notice;
            row()
                .flex_wrap()
                .gap(px(8.))
                .child(
                    button_base(
                        "rt-detail-wf",
                        t.tr("Preview Workflow", "工作流视图"),
                        Some("FlowIcon"),
                        BtnVariant::Ghost,
                        BtnSize::Md,
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_workflow_run_preview(
                            "wf-tdd",
                            WorkflowEntryOrigin::Routines,
                            window,
                            cx,
                        );
                    })),
                )
                .child(
                    button_base(
                        "rt-detail-run",
                        t.tr("Run now", "立即运行"),
                        Some("PlayIcon"),
                        BtnVariant::Secondary,
                        BtnSize::Md,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.report_routine_host_unavailable(&notice_run, cx);
                    })),
                )
                .child(
                    button_base(
                        "rt-detail-dup",
                        t.tr("Duplicate", "复制"),
                        Some("Copy01Icon"),
                        BtnVariant::Secondary,
                        BtnSize::Md,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.start_new_routine_draft(Some(&dup_id), window, cx);
                    })),
                )
                .child(
                    toggle_switch("rt-detail-sw", current.enabled, t).on_click(cx.listener(
                        move |this, _, _, cx| {
                            if let Some(target) =
                                this.catalog.routines.iter_mut().find(|x| x.id == cur_id)
                            {
                                target.enabled = !target.enabled;
                            }
                            cx.notify();
                        },
                    )),
                )
                .child(
                    button_base(
                        "rt-detail-del",
                        t.tr("Delete…", "删除…"),
                        Some("Delete02Icon"),
                        BtnVariant::Danger,
                        BtnSize::Md,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.catalog.routines.retain(|x| x.id != del_id);
                        this.catalog.routine_view = RoutineSubView::List;
                        this.notice(
                            this.theme.tr(
                                "Removed in-memory preview item (persistent routines.json untouched).",
                                "已移除内存预览条目（未改动持久化 routines.json）。",
                            ),
                            cx,
                        );
                        cx.notify();
                    })),
                )
        };

        let top_bar = row()
            .w_full()
            .min_h(px(52.))
            .py(px(8.))
            .px(px(20.))
            .flex_wrap()
            .gap(px(8.))
            .justify_between()
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(
                row()
                    .min_w_0()
                    .gap(px(10.))
                    .child(
                        row()
                            .id("rt-editor-back")
                            .role(gpui::Role::Button)
                            .aria_label(t.tr("Back to Routines", "返回定时任务"))
                            .h(px(28.))
                            .px(px(8.))
                            .gap(px(4.))
                            .rounded(px(7.))
                            .cursor_pointer()
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .text_size(px(13.))
                            .text_color(t.c("text-secondary"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.catalog.routine_view = RoutineSubView::List;
                                cx.notify();
                            }))
                            .child(icon("ArrowLeft01Icon", 15., t.c("text-secondary")))
                            .child(t.tr("Routines", "定时任务")),
                    )
                    .child(div().w(px(1.)).h(px(16.)).bg(t.c("border-default")))
                    .child(icon(current.agent_mark, 16., t.c("shell-ink")))
                    .when_some(name_inp, |el, inp| el.child(inp))
                    .child(status_pill(
                        t,
                        if is_new {
                            t.tr("Local preview draft", "本地预览草稿")
                        } else {
                            t.tr(current.status_en, current.status_zh)
                        },
                        if current.state == RoutineRowState::WaitingApproval && !is_new {
                            PillTone::Warn
                        } else {
                            PillTone::Info
                        },
                    )),
            )
            .child(bar_actions);

        let form_col = self.render_routine_fields(&current, is_new, cx);
        let runs_col = self.render_routine_runs_card(&current, is_new, cx);

        let grid = if two_cols {
            row()
                .w_full()
                .items_start()
                .gap(px(24.))
                .child(form_col.flex_1().min_w_0())
                .child(runs_col.w(px(320.)).flex_none())
        } else {
            col().w_full().gap(px(20.)).child(form_col).child(runs_col)
        };

        col()
            .w(px(width))
            .h(px(height))
            .bg(t.c("bg-app"))
            .child(top_bar)
            .child(
                div()
                    .id("rt-detail-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        col()
                            .w_full()
                            .max_w(px(1020.))
                            .mx_auto()
                            .px(px(pad_x))
                            .pt(px(20.))
                            .pb(px(64.))
                            .gap(px(14.))
                            .child(grid),
                    ),
            )
            .into_any_element()
    }

    fn render_routine_fields(
        &self,
        r: &RoutineItem,
        is_new: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let editing_prompt = is_new || self.catalog.editing_routine_prompt;
        let prompt_inp = self
            .catalog
            .inputs
            .routine_prompt_input
            .as_ref()
            .map(|s| kettu_textarea(s, 108., false, t));

        // Only populate projects from live demo sessions when self.demo is true; never invent projects in empty mode.
        let mut projects: Vec<Option<String>> = Vec::new();
        if self.demo {
            for ses in &self.sessions {
                let p = ses.project.trim();
                if !p.is_empty() && !projects.iter().any(|x| x.as_deref() == Some(p)) {
                    projects.push(Some(p.to_string()));
                }
            }
        }
        projects.push(None);

        let agents: [(&'static str, &'static str); 3] = [
            ("ClaudeMark", "Claude Code · Claude Opus 4.6"),
            ("CodexMark", "Codex · GPT-5.4"),
            ("OpenCodeMark", "OpenCode"),
        ];

        let target_id = if is_new { None } else { Some(r.id.clone()) };

        let task_card = card_surface(t)
            .overflow_hidden()
            .child(
                col()
                    .p(px(14.))
                    .gap(px(8.))
                    .child(
                        row()
                            .justify_between()
                            .child(
                                col()
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("shell-ink"))
                                            .child(t.tr("Prompt", "提示词")),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(t.c("text-secondary"))
                                            .child(t.tr(
                                                "Sent as written each time the routine runs.",
                                                "定时任务每次运行时原样发送。",
                                            )),
                                    ),
                            )
                            .when(!is_new, |el| {
                                el.child(
                                    button_base(
                                        "rt-prompt-edit-toggle",
                                        if editing_prompt {
                                            t.tr("Preview", "预览")
                                        } else {
                                            t.tr("Edit", "编辑")
                                        },
                                        Some(if editing_prompt {
                                            "ViewIcon"
                                        } else {
                                            "Edit02Icon"
                                        }),
                                        BtnVariant::Secondary,
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.catalog.editing_routine_prompt =
                                                !this.catalog.editing_routine_prompt;
                                            cx.notify();
                                        },
                                    )),
                                )
                            }),
                    )
                    .child(if editing_prompt {
                        div()
                            .when_some(prompt_inp, |el, i| el.child(i))
                            .into_any_element()
                    } else {
                        div()
                            .px(px(10.))
                            .py(px(8.))
                            .rounded(px(8.))
                            .bg(t.c("bg-subtle"))
                            .text_size(px(13.))
                            .line_height(px(20.))
                            .text_color(t.c("text-primary"))
                            .child(r.prompt(t).to_string())
                            .into_any_element()
                    }),
            )
            .child(setting_row(
                t.tr("Project", "项目"),
                t.tr("Where its runs work.", "选择任务运行所在的项目。"),
                row()
                    .flex_wrap()
                    .gap(px(5.))
                    .children(projects.into_iter().enumerate().map(|(pi, proj)| {
                        let active = r.project == proj;
                        let tid = target_id.clone();
                        let label = proj
                            .clone()
                            .unwrap_or_else(|| t.tr("No project", "无项目").to_string());
                        button_base(
                            ("rt-proj-opt", pi),
                            label,
                            if proj.is_some() {
                                Some("FolderMark")
                            } else {
                                None
                            },
                            if active {
                                BtnVariant::SolidInk
                            } else {
                                BtnVariant::Secondary
                            },
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let p_clone = proj.clone();
                            this.mutate_active_routine(tid.as_deref(), |item| {
                                item.project = p_clone;
                            });
                            cx.notify();
                        }))
                    })),
                t,
            ))
            .child(setting_row(
                t.tr("Agent and model", "智能体和模型"),
                t.tr(
                    "The agent its runs start, with the model they use.",
                    "它的运行使用的智能体与模型。",
                ),
                row()
                    .flex_wrap()
                    .gap(px(5.))
                    .children(agents.into_iter().enumerate().map(|(ai, (mark, label))| {
                        let active = r.agent_mark == mark;
                        let tid = target_id.clone();
                        button_base(
                            ("rt-ag-opt", ai),
                            label,
                            Some(mark),
                            if active {
                                BtnVariant::SolidInk
                            } else {
                                BtnVariant::Secondary
                            },
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.mutate_active_routine(tid.as_deref(), |item| {
                                item.agent_mark = mark;
                                item.agent_label = label;
                            });
                            cx.notify();
                        }))
                    })),
                t,
            ));

        let schedule_card = self.render_schedule_card(&r.schedule, target_id.as_deref(), cx);

        let tid_web = target_id.clone();
        let tid_sub = target_id.clone();
        let perm_card = card_surface(t)
            .overflow_hidden()
            .children(PermLevel::ALL.into_iter().enumerate().map(|(pi, lv)| {
                let selected = r.perm_level == lv;
                let tid = target_id.clone();
                row()
                    .id(("rt-perm-lv", pi))
                    .w_full()
                    .px(px(14.))
                    .py(px(11.))
                    .gap(px(12.))
                    .cursor_pointer()
                    .when(pi > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.mutate_active_routine(tid.as_deref(), |item| {
                            item.perm_level = lv;
                        });
                        cx.notify();
                    }))
                    .child(
                        row()
                            .w(px(18.))
                            .h(px(18.))
                            .rounded(px(999.))
                            .border_2()
                            .border_color(if selected {
                                t.c("switch-on")
                            } else {
                                t.c("border-strong")
                            })
                            .justify_center()
                            .when(selected, |el| {
                                el.child(
                                    div()
                                        .w(px(8.))
                                        .h(px(8.))
                                        .rounded(px(999.))
                                        .bg(t.c("switch-on")),
                                )
                            }),
                    )
                    .child(
                        col()
                            .flex_1()
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-ink"))
                                    .child(lv.title(t)),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("text-secondary"))
                                    .child(lv.desc(t)),
                            ),
                    )
            }))
            .child(setting_row(
                t.tr("Use the web", "使用网络"),
                t.tr(
                    "Fetch pages and search the web, at any level.",
                    "在任意级别下获取网页和搜索网络。",
                ),
                toggle_switch("rt-perm-web-sw", r.web_access, t).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.mutate_active_routine(tid_web.as_deref(), |item| {
                            item.web_access = !item.web_access;
                        });
                        cx.notify();
                    },
                )),
                t,
            ))
            .child(setting_row(
                t.tr("Allow sub-sessions", "允许派生子会话"),
                t.tr(
                    "Let this Routine spawn sub-sessions within its permission ceiling.",
                    "允许调用 start_session 派生子会话，权限不超过当前上限。",
                ),
                toggle_switch("rt-perm-sub-sw", r.allow_subsessions, t).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.mutate_active_routine(tid_sub.as_deref(), |item| {
                            item.allow_subsessions = !item.allow_subsessions;
                        });
                        cx.notify();
                    },
                )),
                t,
            ));

        let limits_card = card_surface(t)
            .overflow_hidden()
            .child(setting_row(
                t.tr("Time limit", "时间限制"),
                t.tr(
                    "A run stops when it reaches this time.",
                    "运行到达这个时间后自动中止。",
                ),
                row()
                    .gap(px(5.))
                    .children([15u32, 30, 60, 120].into_iter().map(|mins| {
                        let active = r.time_limit_min == mins;
                        let tid = target_id.clone();
                        button_base(
                            ("rt-lim-min", mins as usize),
                            if t.zh {
                                format!("{} 分钟", mins)
                            } else {
                                format!("{}m", mins)
                            },
                            None,
                            if active {
                                BtnVariant::SolidInk
                            } else {
                                BtnVariant::Secondary
                            },
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.mutate_active_routine(tid.as_deref(), |item| {
                                item.time_limit_min = mins;
                            });
                            cx.notify();
                        }))
                    })),
                t,
            ))
            .child(setting_row(
                t.tr("Run sessions kept", "保留的运行会话"),
                t.tr(
                    "Older run sessions are removed; their results stay in Runs.",
                    "更早的运行会话会被移除，结果仍留在运行记录里。",
                ),
                row()
                    .gap(px(5.))
                    .children([5u32, 10, 20, 50].into_iter().map(|cnt| {
                        let active = r.kept_sessions == cnt;
                        let tid = target_id.clone();
                        button_base(
                            ("rt-kept-cnt", cnt as usize),
                            if t.zh {
                                format!("最近 {} 次", cnt)
                            } else {
                                format!("Last {}", cnt)
                            },
                            None,
                            if active {
                                BtnVariant::SolidInk
                            } else {
                                BtnVariant::Secondary
                            },
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.mutate_active_routine(tid.as_deref(), |item| {
                                item.kept_sessions = cnt;
                            });
                            cx.notify();
                        }))
                    })),
                t,
            ));

        col()
            .gap(px(18.))
            .child(section_block(t.tr("Task", "任务"), None, task_card, t))
            .child(section_block(
                t.tr("Schedule", "计划"),
                Some(t.tr("In your local time", "按本地时间")),
                schedule_card,
                t,
            ))
            .child(section_block(
                t.tr("Permissions", "权限"),
                Some(t.tr(
                    "What its runs may do without asking",
                    "它的运行可以不询问就做什么",
                )),
                perm_card,
                t,
            ))
            .child(section_block(t.tr("Limits", "限制"), None, limits_card, t))
    }

    fn render_schedule_card(
        &self,
        sched: &RoutineSchedule,
        target_id: Option<&str>,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let tid_owned = target_id.map(str::to_string);
        let time_inp = self
            .catalog
            .inputs
            .routine_time_input
            .as_ref()
            .map(|s| kettu_input(s, Some("Clock01Icon"), false, 30., t).w(px(108.)));
        let cron_inp = self
            .catalog
            .inputs
            .routine_cron_input
            .as_ref()
            .map(|s| kettu_input(s, None, false, 30., t).w(px(230.)));

        let kind_switcher = row()
            .p(px(2.))
            .gap(px(2.))
            .rounded(px(8.))
            .bg(t.c("segment-track"))
            .border_1()
            .border_color(t.c("segment-track-border"))
            .children(ScheduleKind::ALL.into_iter().map(|k| {
                let active = sched.kind == k;
                let tid = tid_owned.clone();
                row()
                    .id(("rt-sched-kind", k as usize))
                    .h(px(25.))
                    .px(px(10.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(active, |el| {
                        el.bg(t.c("segment-thumb"))
                            .border_1()
                            .border_color(t.c("segment-thumb-border"))
                            .shadow(thumb_shadow(t))
                    })
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if active {
                        t.c("segment-text-active")
                    } else {
                        t.c("segment-text")
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.mutate_active_routine(tid.as_deref(), |item| {
                            item.schedule.kind = k;
                        });
                        cx.notify();
                    }))
                    .child(k.label(t))
            }));

        let mut card = card_surface(t).overflow_hidden().child(
            row()
                .w_full()
                .px(px(14.))
                .py(px(11.))
                .justify_between()
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-ink"))
                        .child(t.tr("Runs", "运行频率")),
                )
                .child(kind_switcher),
        );

        match sched.kind {
            ScheduleKind::Weekly => {
                card = card.child(setting_row(
                    t.tr("Days", "星期"),
                    "",
                    row()
                        .gap(px(4.))
                        .children([1u8, 2, 3, 4, 5, 6, 0].into_iter().map(|d| {
                            let on = sched.days.contains(&d);
                            let tid = tid_owned.clone();
                            row()
                                .id(("rt-day-btn", d as usize))
                                .min_w(px(34.))
                                .h(px(30.))
                                .px(px(6.))
                                .justify_center()
                                .rounded(px(8.))
                                .cursor_pointer()
                                .map(|el| {
                                    if on {
                                        el.bg(t.c("switch-on")).text_color(t.c("on-fill"))
                                    } else {
                                        el.bg(t.c("bg-surface"))
                                            .border_1()
                                            .border_color(t.c("border-default"))
                                            .text_color(t.c("text-secondary"))
                                            .hover(|s| s.bg(t.c("bg-hover")))
                                    }
                                })
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.mutate_active_routine(tid.as_deref(), |item| {
                                        if let Some(pos) =
                                            item.schedule.days.iter().position(|&x| x == d)
                                        {
                                            if item.schedule.days.len() > 1 {
                                                item.schedule.days.remove(pos);
                                            }
                                        } else {
                                            item.schedule.days.push(d);
                                            item.schedule.days.sort_unstable();
                                        }
                                    });
                                    cx.notify();
                                }))
                                .child(weekday_short(d, t))
                        })),
                    t,
                ));
                if let Some(inp) = time_inp {
                    card = card.child(setting_row(t.tr("Time", "时间"), "", inp, t));
                }
            }
            ScheduleKind::Daily => {
                if let Some(inp) = time_inp {
                    card = card.child(setting_row(t.tr("Time", "时间"), "", inp, t));
                }
            }
            ScheduleKind::Every => {
                card = card.child(setting_row(
                    t.tr("Every", "间隔"),
                    "",
                    row()
                        .gap(px(5.))
                        .children([1u32, 3, 6, 12].into_iter().map(|hrs| {
                            let active = sched.every_hours == hrs;
                            let tid = tid_owned.clone();
                            button_base(
                                ("rt-every-h", hrs as usize),
                                if t.zh {
                                    format!("{} 小时", hrs)
                                } else {
                                    format!("{}h", hrs)
                                },
                                None,
                                if active {
                                    BtnVariant::SolidInk
                                } else {
                                    BtnVariant::Secondary
                                },
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.mutate_active_routine(tid.as_deref(), |item| {
                                        item.schedule.every_hours = hrs;
                                    });
                                    cx.notify();
                                },
                            ))
                        })),
                    t,
                ));
                if let Some(inp) = time_inp {
                    card = card.child(setting_row(t.tr("Counted from", "起算时间"), "", inp, t));
                }
            }
            ScheduleKind::Once => {
                card = card.child(setting_row(
                    t.tr("Date", "日期"),
                    t.tr("Turns off after running", "运行之后自动关闭"),
                    status_pill(t, sched.once_date.clone(), PillTone::Neutral),
                    t,
                ));
                if let Some(inp) = time_inp {
                    card = card.child(setting_row(t.tr("Time", "时间"), "", inp, t));
                }
            }
            ScheduleKind::Cron => {
                card = card.child(
                    col()
                        .px(px(14.))
                        .py(px(11.))
                        .gap(px(8.))
                        .border_t_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            row()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("shell-ink"))
                                        .child(t.tr("Cron expression", "Cron 表达式")),
                                )
                                .when_some(cron_inp, |el, inp| el.child(inp)),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("text-tertiary"))
                                .child(t.tr(
                                    "Five fields in local time: * any · a-b range · a,b list · */n step · MON, JAN names",
                                    "五个字段（本地时间）：* 任意 · a-b 范围 · a,b 列表 · */n 每隔 n · 可用 MON、JAN 等名称",
                                )),
                        ),
                );
            }
        }

        card.child(
            row()
                .w_full()
                .px(px(14.))
                .py(px(10.))
                .justify_between()
                .bg(t.c("bg-hover"))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .text_size(px(12.5))
                .child(
                    div()
                        .text_color(t.c("text-secondary"))
                        .child(t.tr("Current schedule", "当前计划摘要")),
                )
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-ink"))
                        .child(sched.display(t)),
                ),
        )
    }

    fn render_routine_runs_card(
        &self,
        r: &RoutineItem,
        is_new: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let rid_toggle = if is_new { None } else { Some(r.id.clone()) };
        let has_sample_runs = !r.runs.is_empty();

        let mut card = card_surface(t).overflow_hidden().child(
            row()
                .px(px(16.))
                .pt(px(12.))
                .pb(px(8.))
                .justify_between()
                .gap(px(6.))
                .child(
                    row()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(ui_medium(t))
                                .text_color(t.c("shell-strong"))
                                .child(t.tr("Runs", "运行记录")),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(t.c("shell-faint"))
                                .child(r.runs.len().to_string()),
                        ),
                )
                .child(
                    button_base(
                        "rt-toggle-sample-runs",
                        if has_sample_runs {
                            t.tr("Clear samples", "清空预览样本")
                        } else {
                            t.tr("Sample records", "预览记录样式")
                        },
                        None,
                        BtnVariant::Ghost,
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.mutate_active_routine(rid_toggle.as_deref(), |item| {
                            if item.runs.is_empty() {
                                item.runs = preview_sample_runs();
                            } else {
                                item.runs.clear();
                            }
                        });
                        cx.notify();
                    })),
                ),
        );

        let preview_state_footer = (!is_new).then(|| {
            let cur_state = r.state;
            let rid = r.id.clone();
            col()
                .px(px(14.))
                .py(px(10.))
                .gap(px(6.))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-subtle"))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr(
                            "Row badge preview (in-memory UI only, no task executed):",
                            "列表徽标状态预览（仅本地内存展示，未执行真实任务）：",
                        )),
                )
                .child(
                    row().flex_wrap().gap(px(5.)).children(
                        RoutineRowState::ALL
                            .into_iter()
                            .enumerate()
                            .map(|(si, st)| {
                                let active = cur_state == st;
                                let rid_st = rid.clone();
                                button_base(
                                    ("rt-row-state-prev", si),
                                    st.preview_label(t),
                                    None,
                                    if active {
                                        BtnVariant::SolidInk
                                    } else {
                                        BtnVariant::Secondary
                                    },
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.mutate_active_routine(Some(&rid_st), |item| {
                                            item.state = st;
                                        });
                                        cx.notify();
                                    },
                                ))
                            }),
                    ),
                )
        });

        if r.runs.is_empty() {
            return card
                .child(
                    col()
                        .px(px(16.))
                        .py(px(20.))
                        .gap(px(4.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(ui_medium(t))
                                .text_color(t.c("shell-strong"))
                                .child(t.tr("No runs yet", "还没有运行")),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-muted"))
                                .child(r.schedule.display(t)),
                        ),
                )
                .when_some(preview_state_footer, |el, f| el.child(f));
        }

        if r.enabled {
            card = card.child(
                row()
                    .mx(px(8.))
                    .mb(px(6.))
                    .p(px(8.))
                    .gap(px(6.))
                    .rounded(px(8.))
                    .bg(t.c("bg-hover"))
                    .text_size(px(12.))
                    .child(icon("Clock01Icon", 13., t.c("text-tertiary")))
                    .child(
                        div()
                            .text_color(t.c("text-secondary"))
                            .child(t.tr("Next", "下次")),
                    )
                    .child(
                        div()
                            .ml_auto()
                            .font_weight(ui_medium(t))
                            .text_color(t.c("shell-ink"))
                            .child(t.tr(r.next_en, r.next_zh)),
                    ),
            );
        }

        card.children(r.runs.iter().enumerate().map(|(idx, run)| {
            let (ic, ic_col) = match run.outcome {
                RunOutcomeKind::Succeeded => ("CheckmarkCircle02Icon", t.c("tone-green")),
                RunOutcomeKind::Failed => ("Alert02Icon", t.c("tone-red")),
                RunOutcomeKind::Waiting => ("Clock01Icon", t.c("tone-amber")),
                RunOutcomeKind::Skipped => ("PauseIcon", t.c("text-tertiary")),
            };
            let matched = if self.demo {
                run.session_title
                    .and_then(|hint| self.find_session_index(hint))
            } else {
                None
            };

            row()
                .id(("rt-run-item", idx))
                .w_full()
                .items_start()
                .px(px(16.))
                .py(px(10.))
                .gap(px(10.))
                .when(idx > 0, |el| {
                    el.border_t_1().border_color(t.c("border-subtle"))
                })
                .map(|el| {
                    if let Some(sidx) = matched {
                        el.cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_session(sidx, window, cx);
                            }))
                    } else {
                        el
                    }
                })
                .child(div().mt(px(3.)).child(icon(ic, 14., ic_col)))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            row()
                                .flex_wrap()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .font_weight(ui_medium(t))
                                        .text_color(t.c("shell-ink"))
                                        .child(t.tr(run.when_en, run.when_zh)),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(t.c("text-tertiary"))
                                        .child(format!(
                                            "{} · {}",
                                            t.tr(run.trigger_en, run.trigger_zh),
                                            run.duration
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .overflow_hidden()
                                .text_ellipsis()
                                .line_clamp(2)
                                .text_size(px(12.))
                                .line_height(px(17.))
                                .text_color(match run.outcome {
                                    RunOutcomeKind::Failed => t.c("tone-red"),
                                    RunOutcomeKind::Waiting => t.c("tone-amber"),
                                    _ => t.c("text-secondary"),
                                })
                                .child(t.tr(run.summary_en, run.summary_zh)),
                        ),
                )
        }))
        .when_some(preview_state_footer, |el, f| el.child(f))
    }

    pub(crate) fn open_routine_detail(
        &mut self,
        routine_id: &str,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        if let Some(r) = self
            .catalog
            .routines
            .iter_mut()
            .find(|x| x.id == routine_id)
            && r.has_unseen()
        {
            r.state = RoutineRowState::Scheduled;
        }
        self.catalog.editing_routine_prompt = false;
        self.catalog.routine_view = RoutineSubView::Detail(routine_id.to_string());
        self.sync_routine_inputs(window, cx);
        cx.notify();
    }

    pub(crate) fn start_new_routine_draft(
        &mut self,
        duplicate_from_id: Option<&str>,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        if let Some(src_id) = duplicate_from_id
            && let Some(src) = self
                .catalog
                .routines
                .iter()
                .find(|x| x.id == src_id)
                .cloned()
        {
            let mut copy = src;
            copy.id = "draft".to_string();
            copy.name_en = format!("{} (Copy)", copy.name_en);
            copy.name_zh = format!("{}（副本）", copy.name_zh);
            copy.runs.clear();
            self.catalog.new_routine_draft = copy;
        } else {
            let mut draft = default_new_routine_draft();
            if self.demo {
                draft.project = self.sessions.iter().find_map(|s| {
                    let p = s.project.trim();
                    (!p.is_empty()).then(|| p.to_string())
                });
            }
            self.catalog.new_routine_draft = draft;
        }
        self.catalog.editing_routine_prompt = true;
        self.catalog.routine_view = RoutineSubView::NewDraft;
        self.sync_routine_inputs(window, cx);
        cx.notify();
    }

    fn start_new_routine_from_example(
        &mut self,
        example_id: &str,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        let examples = routine_examples();
        if let Some(ex) = examples.into_iter().find(|e| e.id == example_id) {
            let mut draft = apply_example_to_draft(&ex);
            if self.demo {
                draft.project = self.sessions.iter().find_map(|s| {
                    let p = s.project.trim();
                    (!p.is_empty()).then(|| p.to_string())
                });
            }
            self.catalog.new_routine_draft = draft;
            self.catalog.editing_routine_prompt = true;
            self.catalog.routine_view = RoutineSubView::NewDraft;
            self.sync_routine_inputs(window, cx);
            cx.notify();
        }
    }

    pub(crate) fn mutate_active_routine(
        &mut self,
        routine_id: Option<&str>,
        f: impl FnOnce(&mut RoutineItem),
    ) {
        if let Some(rid) = routine_id {
            if let Some(item) = self.catalog.routines.iter_mut().find(|x| x.id == rid) {
                f(item);
            }
        } else {
            f(&mut self.catalog.new_routine_draft);
        }
    }

    fn find_session_index(&self, title_hint: &str) -> Option<usize> {
        let q = title_hint.to_lowercase();
        self.sessions
            .iter()
            .position(|s| s.title.to_lowercase().contains(&q))
    }

    fn report_routine_host_unavailable(
        &mut self,
        routine_name: &str,
        cx: &mut gpui::Context<Self>,
    ) {
        self.notice(
            if self.theme.zh {
                format!(
                    "隔离模式限制：未连接 agent-host，无法对「{}」执行调度运行或持久化删除。",
                    routine_name
                )
            } else {
                format!(
                    "Isolation mode: agent-host is not connected; cannot execute or delete '{}'.",
                    routine_name
                )
            },
            cx,
        );
    }
}

pub(crate) fn default_new_routine_draft() -> RoutineItem {
    RoutineItem {
        id: "draft".to_string(),
        name_en: String::new(),
        name_zh: String::new(),
        prompt_en: String::new(),
        prompt_zh: String::new(),
        project: None,
        agent_mark: "ClaudeMark",
        agent_label: "Claude Code · Claude Opus 4.6",
        bot_owner: None,
        enabled: true,
        state: RoutineRowState::Scheduled,
        status_en: "Not saved yet",
        status_zh: "尚未保存",
        next_en: "9:00",
        next_zh: "9:00",
        schedule: RoutineSchedule {
            kind: ScheduleKind::Weekly,
            time: "09:00".to_string(),
            days: vec![1, 2, 3, 4, 5],
            every_hours: 6,
            once_date: "2026-12-18".to_string(),
            cron_expr: "0 9 * * 1-5".to_string(),
        },
        perm_level: PermLevel::ReadOnly,
        web_access: false,
        allow_subsessions: false,
        time_limit_min: 30,
        kept_sessions: 20,
        runs: Vec::new(),
    }
}

fn apply_example_to_draft(ex: &RoutineExample) -> RoutineItem {
    let mut draft = default_new_routine_draft();
    draft.name_en = ex.name_en.to_string();
    draft.name_zh = ex.name_zh.to_string();
    draft.prompt_en = ex.prompt_en.to_string();
    draft.prompt_zh = ex.prompt_zh.to_string();
    draft.schedule = ex.schedule.clone();
    draft.perm_level = ex.perm_level;
    draft.web_access = ex.web_access;
    draft
}

fn section_block(title: &'static str, note: Option<&'static str>, card: Div, t: Theme) -> Div {
    col()
        .gap(px(8.))
        .child(
            row()
                .justify_between()
                .child(
                    div()
                        .text_size(px(14.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-ink"))
                        .child(title),
                )
                .when_some(note, |el, n| {
                    el.child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.c("text-tertiary"))
                            .child(n),
                    )
                }),
        )
        .child(card)
}

fn setting_row(
    title: &'static str,
    note: &'static str,
    control: impl IntoElement,
    t: Theme,
) -> Div {
    row()
        .w_full()
        .px(px(14.))
        .py(px(11.))
        .justify_between()
        .gap(px(12.))
        .border_t_1()
        .border_color(t.c("border-subtle"))
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(1.))
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-ink"))
                        .child(title),
                )
                .when(!note.is_empty(), |el| {
                    el.child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.c("text-secondary"))
                            .child(note),
                    )
                }),
        )
        .child(div().flex_none().child(control))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_cards_and_drafts_match_the_renderer_in_both_languages() {
        let en: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../src/shared/locales/en/routines.json"
        ))
        .unwrap();
        let zh: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../src/shared/locales/zh-CN/routines.json"
        ))
        .unwrap();
        let examples = routine_examples();
        assert_eq!(
            examples.iter().map(|ex| ex.id).collect::<Vec<_>>(),
            [
                "triage",
                "tests",
                "dependencies",
                "changelog",
                "links",
                "review"
            ]
        );
        for ex in &examples {
            let draft = apply_example_to_draft(ex);
            for (locale, title, prompt, draft_title, draft_prompt) in [
                (
                    &en,
                    ex.name_en,
                    ex.prompt_en,
                    &draft.name_en,
                    &draft.prompt_en,
                ),
                (
                    &zh,
                    ex.name_zh,
                    ex.prompt_zh,
                    &draft.name_zh,
                    &draft.prompt_zh,
                ),
            ] {
                let entry = &locale["examples"][ex.id];
                assert_eq!(entry["name"], title, "{}", ex.id);
                assert_eq!(entry["prompt"], prompt, "{}", ex.id);
                assert_eq!(draft_title, title);
                assert_eq!(draft_prompt, prompt);
            }
        }
    }

    #[test]
    fn routine_card_insets_preserve_combined_size_at_fractional_scale() {
        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            for size in [14., 18.] {
                let (start, end) = paired_insets(size, scale);
                let physical = |length: gpui::Pixels| ((length / px(1.)) * scale).round();
                assert_eq!(physical(start) + physical(end), (2. * size * scale).round());
                assert!((physical(start) - physical(end)).abs() <= 1.);
            }
        }
    }

    #[test]
    fn routine_examples_include_the_gaps_in_their_minimum_width() {
        for (width, expected) in [
            (210., 1),
            (531., 1),
            (532., 2),
            (803., 2),
            (804., 3),
            (896., 3),
        ] {
            assert_eq!(example_columns(width), expected, "width {width}");
        }
    }

    #[test]
    fn routine_copy_balances_without_splitting_words_or_leading_with_punctuation() {
        // Measured boundaries are UTF-8 byte offsets, not character counts.
        let zh = "定时，跑";
        let width = description_width(zh, 480., |i| zh[..i].chars().count() as f32 * 120.);
        assert_eq!(width, 360.);
        let en = "Open a new session";
        let width = description_width(en, 540., |i| i as f32 * 30.);
        assert_eq!(width, 330.);
        assert_eq!(description_width(en, 320., |_| unreachable!()), 420.);
    }
}
