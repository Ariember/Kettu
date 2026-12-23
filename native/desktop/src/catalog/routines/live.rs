use gpui::prelude::*;
use gpui::{AnyElement, Div, FontWeight, Stateful, WindowControlArea, div, px};

use crate::Workbench;
use crate::catalog::RoutineOwnerFilter;
use crate::catalog::data::{PermLevel, ScheduleKind, routine_examples, weekday_short};
use crate::catalog::widgets::{
    BtnSize, BtnVariant, PillTone, button_base, card_surface, catalog_card_shadow, kettu_input,
    kettu_textarea, status_pill, text_medium, thumb_shadow, toggle_switch, ui_medium,
};
use crate::host::live::{Availability, mark};
use crate::routines_live::{
    ConfirmAction, EVERY_MINUTE_CHOICES, KEPT_SESSION_CHOICES, LiveDraft, LiveView, RoutineRunLink,
    TIME_LIMIT_CHOICES, WireRoutine, WireRun, cron_field_tokens, format_duration_ms,
    format_every_minutes, format_timestamp_short, now_ms, preview_next_runs, safe_error_label,
};
use crate::ui::{SCROLLBAR_WIDTH, Theme, col, icon, row, scrollbar};

use super::{
    EXAMPLE_GAP, EXAMPLE_INSET, css_px, description_width, example_columns, paired_insets,
    section_block, setting_row,
};

impl Workbench {
    pub(super) fn render_live_routines_root(
        &mut self,
        width: f32,
        height: f32,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        self.ensure_live_routine_inputs(window, cx);
        self.ensure_live_routines_loaded(cx);
        self.ensure_live_bots_list(cx);

        match self.live_routines.view.clone() {
            LiveView::List => self.render_live_routines_list(width, height, window, cx),
            LiveView::Detail(id) => {
                self.ensure_live_routine_runs_loaded(&id, cx);
                self.render_live_routine_editor(Some(&id), width, height, window, cx)
            }
            LiveView::NewDraft => self.render_live_routine_editor(None, width, height, window, cx),
        }
    }

    fn render_live_routines_list(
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
                        .id("live-routines-scroll")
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
                .child(scrollbar("live-routines-scrollbar", &scroll, t))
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
        let page_title = t.tr("Routines", "定时任务");
        let wrap = |inner: Div| {
            col()
                .w_full()
                .max_w(px(960.))
                .mx_auto()
                .px(px(pad_x))
                .pt(css_px(pad_top, scale))
                .pb(px(pad_bottom))
                .gap(px(18.))
                .child(inner)
        };

        if !self.services_ready() {
            let disconnected = self.live.as_ref().is_some_and(|l| l.error.is_some())
                || self.host.as_ref().is_some_and(|h| h.disconnected());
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
            let card = if disconnected {
                live_notice_card(
                    t,
                    true,
                    t.tr("Host disconnected", "主机已断开"),
                    t.tr(
                        "Reconnect to local services to load and manage routines.",
                        "请重新连接本机服务后再查看或管理定时任务。",
                    ),
                    None,
                )
            } else {
                live_loading_card(
                    t,
                    t.tr("Connecting to local services…", "正在连接本机服务…"),
                )
            };
            return page(wrap(col().gap(px(18.)).child(head).child(card)));
        }

        let loaded = self.live_routines.loaded;
        let loading = self.live_routines.is_list_loading();
        let load_err = self.live_routines.load_error.clone();
        let ex_cols = example_columns(avail.min(960.) - pad_x * 2.);

        if !loaded {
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
            let body = if let Some(code) = load_err {
                live_notice_card(
                    t,
                    true,
                    t.tr("Could not load routines", "无法加载定时任务"),
                    safe_error_label(&code, t),
                    Some(
                        button_base(
                            "live-rt-retry-load",
                            t.tr("Retry", "重试"),
                            Some("RefreshIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.request_live_routines_list(cx);
                        }))
                        .into_any_element(),
                    ),
                )
            } else {
                live_loading_card(t, t.tr("Loading routines…", "正在加载定时任务…"))
            };
            return page(wrap(col().gap(px(18.)).child(head).child(body)));
        }

        let empty = self.live_routines.routines.is_empty()
            && self.live_routines.problem.is_none()
            && load_err.is_none();

        if empty {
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
                        ),
                )
                .child(
                    button_base(
                        "live-rt-empty-refresh",
                        if loading {
                            t.tr("Refreshing…", "正在刷新…")
                        } else {
                            t.tr("Refresh", "刷新")
                        },
                        Some("RefreshIcon"),
                        BtnVariant::Secondary,
                        BtnSize::Md,
                        t,
                    )
                    .when(!loading, |el| {
                        el.on_click(cx.listener(|this, _, _, cx| {
                            this.request_live_routines_list(cx);
                        }))
                    }),
                );

            let mut content = col().w_full().child(head);
            if let Some(banner) = self.render_live_banners(cx) {
                content = content.child(div().mt(px(16.)).w_full().child(banner));
            }
            content = content
                .child(self.render_live_empty_card(t, window, cx))
                .child(
                    div()
                        .mt(px(if small { 32. } else { 36. }))
                        .w_full()
                        .child(self.render_live_examples_grid(ex_cols, scale, cx)),
                );
            return page(
                col()
                    .w_full()
                    .max_w(px(960.))
                    .mx_auto()
                    .px(px(pad_x))
                    .pt(css_px(pad_top, scale))
                    .pb(px(pad_bottom))
                    .child(content),
            );
        }

        let filter = self.live_routines.owner_filter();
        let bot_filter = self.live_routines.bot_filter.clone();
        let query = self
            .live_routines
            .inputs
            .as_ref()
            .map(|i| i.search.read(cx).value().trim().to_lowercase())
            .unwrap_or_default();

        let all_count = self.live_routines.routines.len();
        let bot_count = self
            .live_routines
            .routines
            .iter()
            .filter(|r| r.bot_id.is_some())
            .count();
        let standalone_count = all_count.saturating_sub(bot_count);

        let mut filtered: Vec<WireRoutine> = self
            .live_routines
            .routines
            .iter()
            .filter(|r| match filter {
                RoutineOwnerFilter::All => true,
                RoutineOwnerFilter::Standalone => r.bot_id.is_none(),
                RoutineOwnerFilter::Bot => r.bot_id.is_some(),
            })
            .filter(|r| {
                bot_filter
                    .as_deref()
                    .is_none_or(|bid| r.bot_id.as_deref() == Some(bid))
            })
            .filter(|r| {
                query.is_empty()
                    || r.name.to_lowercase().contains(&query)
                    || r.prompt.to_lowercase().contains(&query)
                    || r.project_name
                        .as_deref()
                        .is_some_and(|p| p.to_lowercase().contains(&query))
            })
            .cloned()
            .collect();

        filtered.sort_by_key(|r| {
            let active_rank = if r.active_run.as_ref().is_some_and(|a| a.status == "waiting") {
                0u8
            } else if r.active_run.is_some() {
                1
            } else if r.unseen.failed > 0 {
                2
            } else if r.unseen.ended > 0 {
                3
            } else {
                4
            };
            (active_rank, r.name.to_lowercase())
        });

        let on_list: Vec<WireRoutine> = filtered.iter().filter(|r| r.enabled).cloned().collect();
        let off_list: Vec<WireRoutine> = filtered.iter().filter(|r| !r.enabled).cloned().collect();
        let has_any_unread = self
            .live_routines
            .routines
            .iter()
            .any(|r| r.unseen.total() > 0);
        let list_busy = self.live_routines.is_mutating();

        let search_box = self
            .live_routines
            .inputs
            .as_ref()
            .map(|i| kettu_input(&i.search, Some("Search01Icon"), true, 30., t).w(px(210.)));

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
                        div()
                            .font_family("Manrope")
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
                    ),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap(px(8.))
                    .when(has_any_unread, |el| {
                        el.child(
                            button_base(
                                "live-rt-mark-all-read",
                                t.tr("Mark all read", "全部标为已读"),
                                Some("Tick02Icon"),
                                BtnVariant::Secondary,
                                BtnSize::Md,
                                t,
                            )
                            .when(!list_busy, |b| {
                                b.on_click(cx.listener(|this, _, _, cx| {
                                    this.mark_all_live_routines_seen(cx);
                                }))
                            }),
                        )
                    })
                    .child(
                        button_base(
                            "live-rt-refresh",
                            if loading {
                                t.tr("Refreshing…", "正在刷新…")
                            } else {
                                t.tr("Refresh", "刷新")
                            },
                            Some("RefreshIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Md,
                            t,
                        )
                        .when(!loading, |el| {
                            el.on_click(cx.listener(|this, _, _, cx| {
                                this.request_live_routines_list(cx);
                            }))
                        }),
                    )
                    .child(
                        button_base(
                            "live-rt-toggle-examples",
                            t.tr("Examples", "示例模板"),
                            Some("Calendar03Icon"),
                            if self.live_routines.show_examples {
                                BtnVariant::SolidInk
                            } else {
                                BtnVariant::Secondary
                            },
                            BtnSize::Md,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_routines.show_examples = !this.live_routines.show_examples;
                            cx.notify();
                        })),
                    )
                    .child(
                        button_base(
                            "live-rt-new-btn",
                            t.tr("New routine", "新建定时任务"),
                            Some("PlusSignIcon"),
                            BtnVariant::Primary,
                            BtnSize::Md,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            if let Some(bot_id) = this.live_routines.bot_filter.clone() {
                                this.open_live_new_routine_for_bot(bot_id, window, cx);
                            } else {
                                this.start_live_new_routine_draft(None, window, cx);
                            }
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
                                .id(("live-rt-owner-seg", f as usize))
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
                                    this.live_routines.filter = Some(f);
                                    if f != RoutineOwnerFilter::Bot {
                                        this.live_routines.bot_filter = None;
                                    }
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
            .when_some(bot_filter.as_ref(), |el, bid| {
                let bot_label = self.live_bot_display_name(bid);
                el.child(
                    row()
                        .id("live-rt-bot-filter-clear")
                        .px(px(9.))
                        .h(px(26.))
                        .gap(px(5.))
                        .rounded(px(999.))
                        .bg(t.c("bg-subtle"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_routines.bot_filter = None;
                            cx.notify();
                        }))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(ui_medium(t))
                                .text_color(t.c("shell-ink"))
                                .child(format!("Bot · {bot_label}")),
                        )
                        .child(icon("Cancel01Icon", 11., t.c("text-tertiary"))),
                )
            })
            .when_some(search_box, |el, sb| el.child(sb));

        let mut content = col()
            .w_full()
            .max_w(px(960.))
            .mx_auto()
            .px(px(pad_x))
            .pt(css_px(pad_top, scale))
            .pb(px(pad_bottom))
            .gap(px(18.))
            .child(head);

        if let Some(banners) = self.render_live_banners(cx) {
            content = content.child(banners);
        }
        if let Some(confirm) = self.render_live_confirmation_banner(cx) {
            content = content.child(confirm);
        }
        if !self.live_routines.routines.is_empty() {
            content = content.child(filter_bar);
        }
        if self.live_routines.show_examples {
            content = content.child(self.render_live_examples_grid(ex_cols, scale, cx));
        }

        if filtered.is_empty() && !self.live_routines.routines.is_empty() {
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
                                .map(|(idx, r)| self.render_live_routine_row(r, idx > 0, cx)),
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
                                .map(|(idx, r)| self.render_live_routine_row(r, idx > 0, cx)),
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

    fn render_live_banners(&self, cx: &mut gpui::Context<Self>) -> Option<Div> {
        let t = self.theme;
        let mut items: Vec<Div> = Vec::new();

        if let Some(problem) = &self.live_routines.problem {
            let body = if let Some(backup) = &problem.backup_name {
                if t.zh {
                    format!(
                        "定时任务文件状态异常（{}），原文件已备份为 {}。你仍可新建定时任务。",
                        problem.reason, backup
                    )
                } else {
                    format!(
                        "The routines file could not be read ({}). A backup was saved as {}. You can still create new routines.",
                        problem.reason, backup
                    )
                }
            } else if t.zh {
                format!(
                    "定时任务文件状态异常（{}），未能读取原有内容。你仍可新建定时任务。",
                    problem.reason
                )
            } else {
                format!(
                    "The routines file could not be read ({}). You can still create new routines.",
                    problem.reason
                )
            };
            items.push(live_notice_card(
                t,
                true,
                t.tr("Routines file could not be read", "无法读取定时任务文件"),
                body,
                None,
            ));
        }

        if let Some(code) = &self.live_routines.load_error {
            items.push(live_notice_card(
                t,
                true,
                t.tr("Failed to refresh routines", "刷新定时任务失败"),
                safe_error_label(code, t),
                Some(
                    button_base(
                        "live-rt-retry-banner",
                        t.tr("Retry", "重试"),
                        Some("RefreshIcon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.request_live_routines_list(cx);
                    }))
                    .into_any_element(),
                ),
            ));
        }

        if let Some(code) = &self.live_routines.refresh_error {
            let msg = if t.zh {
                format!(
                    "操作已在主机生效，但刷新列表失败（{}）。请勿重复提交，点击刷新同步最新状态。",
                    safe_error_label(code, t)
                )
            } else {
                format!(
                    "Your change was saved, but refreshing the list failed ({}). Do not submit again—click Refresh to sync.",
                    safe_error_label(code, t)
                )
            };
            items.push(live_notice_card(
                t,
                false,
                t.tr(
                    "Saved, but list refresh failed",
                    "操作已生效，但列表刷新失败",
                ),
                msg,
                Some(
                    row()
                        .gap(px(6.))
                        .child(
                            button_base(
                                "live-rt-refresh-after-err",
                                t.tr("Refresh", "刷新"),
                                Some("RefreshIcon"),
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_routines.refresh_error = None;
                                this.request_live_routines_list(cx);
                            })),
                        )
                        .child(
                            button_base(
                                "live-rt-dismiss-refresh-err",
                                "",
                                Some("Cancel01Icon"),
                                BtnVariant::Ghost,
                                BtnSize::Sm,
                                t,
                            )
                            .aria_label(t.tr("Dismiss", "关闭"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_routines.refresh_error = None;
                                cx.notify();
                            })),
                        )
                        .into_any_element(),
                ),
            ));
        }

        if let Some(err) = self.live_routines.validation_error {
            items.push(live_notice_card(
                t,
                true,
                t.tr("Check form fields", "请检查表单项"),
                err.label(t),
                Some(
                    button_base(
                        "live-rt-dismiss-val",
                        "",
                        Some("Cancel01Icon"),
                        BtnVariant::Ghost,
                        BtnSize::Sm,
                        t,
                    )
                    .aria_label(t.tr("Dismiss", "关闭"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_routines.validation_error = None;
                        cx.notify();
                    }))
                    .into_any_element(),
                ),
            ));
        }

        if let Some(code) = &self.live_routines.action_error {
            items.push(live_notice_card(
                t,
                true,
                t.tr("Action failed", "操作失败"),
                safe_error_label(code, t),
                Some(
                    button_base(
                        "live-rt-dismiss-act",
                        "",
                        Some("Cancel01Icon"),
                        BtnVariant::Ghost,
                        BtnSize::Sm,
                        t,
                    )
                    .aria_label(t.tr("Dismiss", "关闭"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_routines.action_error = None;
                        cx.notify();
                    }))
                    .into_any_element(),
                ),
            ));
        }

        if items.is_empty() {
            None
        } else {
            Some(col().w_full().gap(px(10.)).children(items))
        }
    }

    fn render_live_confirmation_banner(&self, cx: &mut gpui::Context<Self>) -> Option<Div> {
        let t = self.theme;
        let busy = self.live_routines.is_mutating();
        let confirm = self.live_routines.confirm.as_ref()?;
        let card = match confirm {
            ConfirmAction::Delete {
                routine_id,
                name,
                sessions,
            } => {
                let rid = routine_id.clone();
                let sessions_cnt = *sessions;
                let title = if t.zh {
                    format!("确认删除「{name}」？")
                } else {
                    format!("Delete \"{name}\"?")
                };
                let body = if sessions_cnt > 0 {
                    if t.zh {
                        format!(
                            "此操作不可撤销，并会一并删除该定时任务关联的 {sessions_cnt} 个运行会话。"
                        )
                    } else {
                        format!(
                            "This cannot be undone and will also delete {sessions_cnt} run session(s)."
                        )
                    }
                } else {
                    t.tr(
                        "This permanently deletes the routine and its run history.",
                        "此操作将永久删除该定时任务及其运行记录。",
                    )
                    .to_owned()
                };
                live_notice_card(
                    t,
                    true,
                    title,
                    body,
                    Some(
                        row()
                            .gap(px(8.))
                            .child(
                                button_base(
                                    "live-rt-confirm-del-cancel",
                                    t.tr("Cancel", "取消"),
                                    None,
                                    BtnVariant::Secondary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.live_routines.confirm = None;
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                button_base(
                                    "live-rt-confirm-del",
                                    if busy {
                                        t.tr("Deleting…", "正在删除…")
                                    } else {
                                        t.tr("Confirm delete", "确认删除")
                                    },
                                    Some("Delete02Icon"),
                                    BtnVariant::Danger,
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(!busy, |el| {
                                    el.on_click(cx.listener(move |this, _, _, cx| {
                                        this.confirm_live_delete_routine(&rid, cx);
                                    }))
                                }),
                            )
                            .into_any_element(),
                    ),
                )
            }
            ConfirmAction::TrimKept {
                routine_id,
                kept,
                removing,
            } => {
                let rid = routine_id.clone();
                let title = if t.zh {
                    format!("确认仅保留最近 {kept} 次运行会话？")
                } else {
                    format!("Keep only the latest {kept} run sessions?")
                };
                let body = if t.zh {
                    format!("保存后将立即移除较早的 {removing} 个运行会话（运行记录仍会保留）。")
                } else {
                    format!(
                        "Saving will remove {removing} older run session(s) immediately. Their results stay in Runs."
                    )
                };
                live_notice_card(
                    t,
                    false,
                    title,
                    body,
                    Some(
                        row()
                            .gap(px(8.))
                            .child(
                                button_base(
                                    "live-rt-confirm-trim-cancel",
                                    t.tr("Cancel", "取消"),
                                    None,
                                    BtnVariant::Secondary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.live_routines.confirm = None;
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                button_base(
                                    "live-rt-confirm-trim",
                                    t.tr("Save and trim", "确认保存并清理"),
                                    None,
                                    BtnVariant::Primary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(!busy, |el| {
                                    el.on_click(cx.listener(move |this, _, _, cx| {
                                        this.submit_live_update_routine(&rid, true, cx);
                                    }))
                                }),
                            )
                            .into_any_element(),
                    ),
                )
            }
        };
        Some(card)
    }

    fn render_live_empty_card(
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
                    "live-rt-empty-new-btn",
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
                    this.start_live_new_routine_draft(None, window, cx);
                })),
            )
    }

    fn render_live_examples_grid(
        &self,
        cols: usize,
        scale: f32,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let examples = routine_examples();
        let (top, bottom) = paired_insets(14., scale);
        let mut grid = col().mt(px(EXAMPLE_GAP)).gap(px(EXAMPLE_GAP));
        for chunk in examples.chunks(cols) {
            let mut line = row().items_stretch().gap(px(EXAMPLE_GAP));
            for ex in chunk {
                let ex_id = ex.id;
                let ex_title = t.tr(ex.name_en, ex.name_zh);
                let perm_text = if ex.web_access {
                    format!("{} · {}", ex.perm_level.title(t), t.tr("web", "联网"))
                } else {
                    ex.perm_level.title(t).to_owned()
                };
                let card = col()
                    .id(gpui::SharedString::from(format!("live-rt-ex-{ex_id}")))
                    .role(gpui::Role::Button)
                    .aria_label(ex_title)
                    .group("live-routine-example")
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .px(px(EXAMPLE_INSET))
                    .pt(top)
                    .pb(bottom)
                    .gap(px(12.))
                    .rounded(px(12.))
                    .bg(t.c("shell-card"))
                    .shadow(catalog_card_shadow(t, false))
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                    .hover(move |s| s.shadow(catalog_card_shadow(t, true)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(found) = routine_examples().into_iter().find(|e| e.id == ex_id)
                        {
                            this.start_live_routine_from_example(&found, window, cx);
                        }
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
                            .group_hover("live-routine-example", |s| s.opacity(1.))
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
                                    .text_color(t.c("shell-muted"))
                                    .whitespace_nowrap()
                                    .child(perm_text),
                            ),
                    );
                line = line.child(card);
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

    fn render_live_routine_row(
        &self,
        r: &WireRoutine,
        has_top_border: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let busy = self.live_routines.is_mutating();
        let id_open = r.id.clone();
        let id_seen = r.id.clone();
        let id_last = r.id.clone();
        let id_run = r.id.clone();
        let id_dup = r.id.clone();
        let id_toggle = r.id.clone();
        let id_del = r.id.clone();
        let next_enabled = !r.enabled;
        let display_name = if r.name.trim().is_empty() {
            t.tr("Untitled routine", "未命名定时任务").to_owned()
        } else {
            r.name.clone()
        };

        let waiting = r
            .active_run
            .as_ref()
            .is_some_and(|run| run.status == "waiting");
        let has_unseen = r.unseen.total() > 0;
        let row_bg = if waiting && r.enabled {
            Some(t.c("tone-amber-fill"))
        } else if r.unseen.failed > 0 && r.enabled {
            Some(t.c("tone-red-fill"))
        } else {
            None
        };
        let left_accent = if waiting && r.enabled {
            Some(t.c("tone-amber-dot"))
        } else if r.unseen.failed > 0 && r.enabled {
            Some(t.c("tone-red"))
        } else if r.unseen.ended > 0 && r.enabled {
            Some(t.c("control-on"))
        } else {
            None
        };

        let badge = if let Some(active) = &r.active_run {
            let (label, tone) = match active.status.as_str() {
                "waiting" => (t.tr("Waiting for approval", "等待审批"), PillTone::Warn),
                "queued" => (t.tr("Queued", "排队中"), PillTone::Neutral),
                _ => (t.tr("Running", "运行中"), PillTone::Accent),
            };
            Some(status_pill(t, label, tone))
        } else if r.state == "paused" {
            Some(status_pill(
                t,
                t.tr("Paused at limit", "限额暂停"),
                PillTone::Warn,
            ))
        } else if r.unseen.failed > 0 {
            let lbl = if t.zh {
                format!("{} 次失败", r.unseen.failed)
            } else {
                format!("{} failed", r.unseen.failed)
            };
            Some(status_pill(t, lbl, PillTone::Bad))
        } else if r.unseen.ended > 0 {
            let lbl = if t.zh {
                format!("{} 条新结果", r.unseen.ended)
            } else {
                format!("{} new", r.unseen.ended)
            };
            Some(status_pill(t, lbl, PillTone::Accent))
        } else {
            None
        };

        let active_session_link = r.active_run.as_ref().and_then(|run| {
            run.session_id
                .clone()
                .map(|sid| (r.id.clone(), run.id.clone(), sid, run.session_archived))
        });
        let last_session_link = if r.active_run.is_none() {
            r.last_run.as_ref().and_then(|run| {
                run.session_id
                    .clone()
                    .map(|sid| (r.id.clone(), run.id.clone(), sid, run.session_archived))
            })
        } else {
            None
        };
        let active_cancel = r
            .active_run
            .as_ref()
            .map(|run| (r.id.clone(), run.id.clone()));

        let last_run_summary = r
            .last_run
            .as_ref()
            .filter(|_| r.active_run.is_none())
            .map(|last| {
                let outcome = match last.status.as_str() {
                    "succeeded" => t.tr("Last: succeeded", "上次：成功"),
                    "failed" => t.tr("Last: failed", "上次：失败"),
                    "timed_out" => t.tr("Last: timed out", "上次：超时"),
                    "cancelled" => t.tr("Last: cancelled", "上次：已取消"),
                    "skipped" => t.tr("Last: skipped", "上次：已跳过"),
                    _ => t.tr("Last: ended", "上次：已结束"),
                };
                outcome.to_owned()
            });

        let status_summary = if let Some(pause) = &r.pause {
            if t.zh {
                format!("已暂停（{}）", pause.window)
            } else {
                format!("Paused ({})", pause.window)
            }
        } else if r.enabled {
            if let Some(next_at) = r.next_run_at {
                format!(
                    "{}: {}",
                    t.tr("Next", "下次"),
                    format_timestamp_short(next_at, t)
                )
            } else {
                t.tr("On", "开启").to_owned()
            }
        } else if r.state == "done" {
            t.tr("Done", "已完成").to_owned()
        } else {
            t.tr("Off", "已关闭").to_owned()
        };

        let agent_label = self.live_routines.agent_name(&r.agent_id).to_owned();
        let agent_icon = mark(&r.agent_id);

        col()
            .id(gpui::SharedString::from(format!("live-rt-row-{}", r.id)))
            .role(gpui::Role::Button)
            .aria_label(display_name.clone())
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
                this.open_live_routine_detail(&id_open, window, cx);
            }))
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(10.))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(8.))
                            .when(!r.enabled, |el| el.opacity(0.58))
                            .when(has_unseen && r.enabled, |el| {
                                el.child(div().w(px(7.)).h(px(7.)).rounded(px(999.)).bg(
                                    if r.unseen.failed > 0 {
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
                                    .font_weight(text_medium(&display_name))
                                    .text_color(t.c("shell-strong"))
                                    .child(display_name),
                            )
                            .when_some(badge, |el, b| el.child(b)),
                    )
                    .child(
                        row()
                            .flex_none()
                            .flex_wrap()
                            .gap(px(6.))
                            .when(has_unseen, |el| {
                                el.child(
                                    button_base(
                                        gpui::SharedString::from(format!("live-rt-read-{}", r.id)),
                                        t.tr("Mark read", "标为已读"),
                                        Some("Tick02Icon"),
                                        BtnVariant::Secondary,
                                        BtnSize::Sm,
                                        t,
                                    )
                                    .when(!busy, |b| {
                                        b.on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.mark_live_routine_seen(&id_seen, cx);
                                        }))
                                    }),
                                )
                            })
                            .when_some(active_session_link, |el, (rid, run_id, sid, archived)| {
                                el.child(
                                    button_base(
                                        gpui::SharedString::from(format!("live-rt-ses-{}", r.id)),
                                        t.tr("Open session", "查看会话"),
                                        Some("ArrowUpRight01Icon"),
                                        BtnVariant::Secondary,
                                        BtnSize::Sm,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.open_live_routine_linked_session(
                                                RoutineRunLink {
                                                    routine_id: &rid,
                                                    run_id: &run_id,
                                                    session_id: &sid,
                                                    archived,
                                                    mark_seen: false,
                                                },
                                                window,
                                                cx,
                                            );
                                        },
                                    )),
                                )
                            })
                            .when_some(last_session_link, |el, (_rid, run_id, sid, archived)| {
                                let rid_last = id_last.clone();
                                el.child(
                                    button_base(
                                        gpui::SharedString::from(format!("live-rt-last-{}", r.id)),
                                        if archived {
                                            t.tr("Last run history", "查看上次历史")
                                        } else {
                                            t.tr("Last run", "查看上次")
                                        },
                                        Some("ArrowUpRight01Icon"),
                                        BtnVariant::Secondary,
                                        BtnSize::Sm,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.open_live_routine_linked_session(
                                                RoutineRunLink {
                                                    routine_id: &rid_last,
                                                    run_id: &run_id,
                                                    session_id: &sid,
                                                    archived,
                                                    mark_seen: true,
                                                },
                                                window,
                                                cx,
                                            );
                                        },
                                    )),
                                )
                            })
                            .map(|el| {
                                if let Some((rid, run_id)) = active_cancel {
                                    el.child(
                                        button_base(
                                            gpui::SharedString::from(format!(
                                                "live-rt-stop-{}",
                                                r.id
                                            )),
                                            t.tr("Stop", "停止"),
                                            Some("StopCircleIcon"),
                                            BtnVariant::Danger,
                                            BtnSize::Sm,
                                            t,
                                        )
                                        .when(!busy, |b| {
                                            b.on_click(cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.cancel_live_routine_run(&rid, &run_id, cx);
                                            }))
                                        }),
                                    )
                                } else {
                                    el.child(
                                        button_base(
                                            gpui::SharedString::from(format!(
                                                "live-rt-run-{}",
                                                r.id
                                            )),
                                            t.tr("Run now", "立即运行"),
                                            Some("PlayIcon"),
                                            BtnVariant::Secondary,
                                            BtnSize::Sm,
                                            t,
                                        )
                                        .when(!busy, |b| {
                                            b.on_click(cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.run_live_routine_now(&id_run, cx);
                                            }))
                                        }),
                                    )
                                }
                            })
                            .child(
                                button_base(
                                    gpui::SharedString::from(format!("live-rt-dup-{}", r.id)),
                                    t.tr("Duplicate", "复制"),
                                    Some("Copy01Icon"),
                                    BtnVariant::Secondary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.start_live_new_routine_draft(
                                            Some(&id_dup),
                                            window,
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .child(
                                toggle_switch(
                                    gpui::SharedString::from(format!("live-rt-sw-{}", r.id)),
                                    r.enabled,
                                    t,
                                )
                                .when(!busy, |sw| {
                                    sw.on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.toggle_live_routine(&id_toggle, next_enabled, cx);
                                    }))
                                }),
                            )
                            .child(
                                button_base(
                                    gpui::SharedString::from(format!("live-rt-del-{}", r.id)),
                                    t.tr("Delete…", "删除…"),
                                    Some("Delete02Icon"),
                                    BtnVariant::Ghost,
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(!busy, |b| {
                                    b.on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.prompt_live_delete_routine(&id_del, cx);
                                    }))
                                }),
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
                            .child(r.prompt.clone()),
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
                                    .child(r.project_name.clone().unwrap_or_else(|| {
                                        t.tr("No project", "无项目").to_owned()
                                    })),
                            )
                            .child("·")
                            .child(
                                row()
                                    .gap(px(4.))
                                    .child(icon(agent_icon, 13., t.c("shell-ink")))
                                    .child(agent_label),
                            )
                            .when_some(r.bot_id.as_ref(), |el, bot_id| {
                                let bot_label = self.live_bot_display_name(bot_id);
                                let filter_bid = bot_id.clone();
                                el.child("·").child(
                                    row()
                                        .id(gpui::SharedString::from(format!(
                                            "live-rt-row-bot-{}",
                                            r.id
                                        )))
                                        .px(px(6.))
                                        .py(px(1.))
                                        .rounded(px(999.))
                                        .bg(t.c("bg-subtle"))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(t.c("bg-hover")))
                                        .text_color(t.c("shell-ink"))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.open_live_routines_for_bot(
                                                filter_bid.clone(),
                                                window,
                                                cx,
                                            );
                                        }))
                                        .child(format!("Bot · {bot_label}")),
                                )
                            })
                            .when_some(last_run_summary, |el, last| {
                                el.child("·")
                                    .child(div().text_color(t.c("text-tertiary")).child(last))
                            })
                            .child("·")
                            .child(div().text_color(t.c("text-tertiary")).child(status_summary)),
                    ),
            )
    }

    fn render_live_routine_editor(
        &mut self,
        routine_id: Option<&str>,
        width: f32,
        height: f32,
        _window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let is_new = routine_id.is_none();
        let existing = routine_id.and_then(|rid| self.live_routines.routine(rid).cloned());
        if !is_new && existing.is_none() {
            let body = if !self.live_routines.loaded {
                live_loading_card(t, t.tr("Loading routine…", "正在加载定时任务…"))
            } else {
                live_notice_card(
                    t,
                    true,
                    t.tr("Routine not found", "未找到该定时任务"),
                    t.tr(
                        "It may have been deleted or belongs to a disconnected host.",
                        "它可能已被删除，或当前主机已断开。",
                    ),
                    Some(
                        button_base(
                            "live-rt-missing-back",
                            t.tr("Back to Routines", "返回定时任务"),
                            Some("ArrowLeft01Icon"),
                            BtnVariant::Secondary,
                            BtnSize::Md,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_routines.view = LiveView::List;
                            cx.notify();
                        }))
                        .into_any_element(),
                    ),
                )
            };
            return col()
                .w(px(width))
                .h(px(height))
                .bg(t.c("bg-app"))
                .p(px(28.))
                .child(div().w_full().max_w(px(720.)).mx_auto().child(body))
                .into_any_element();
        }

        let pad_x = if width >= 760. { 40. } else { 16. };
        let two_cols = width >= 880.;
        let busy = self.live_routines.is_mutating();
        let draft = self.live_routines.draft.clone();
        let dirty = existing.as_ref().is_some_and(|orig| draft.is_dirty(orig));
        let name_inp = self
            .live_routines
            .inputs
            .as_ref()
            .map(|i| kettu_input(&i.name, None, false, 30., t).w(px(220.)));

        let state_pill = if let Some(ref r) = existing {
            if let Some(active) = &r.active_run {
                match active.status.as_str() {
                    "waiting" => {
                        status_pill(t, t.tr("Waiting for approval", "等待审批"), PillTone::Warn)
                    }
                    "queued" => status_pill(t, t.tr("Queued", "排队中"), PillTone::Neutral),
                    _ => status_pill(t, t.tr("Running", "运行中"), PillTone::Accent),
                }
            } else {
                match r.state.as_str() {
                    "on" => status_pill(t, t.tr("On", "开启"), PillTone::Ok),
                    "paused" => status_pill(t, t.tr("Paused at limit", "限额暂停"), PillTone::Warn),
                    "done" => status_pill(t, t.tr("Done", "已完成"), PillTone::Neutral),
                    _ => status_pill(t, t.tr("Off", "已关闭"), PillTone::Neutral),
                }
            }
        } else {
            status_pill(t, t.tr("New routine", "新建定时任务"), PillTone::Info)
        };

        let bar_actions = match existing.as_ref() {
            None => row()
                .flex_wrap()
                .gap(px(8.))
                .child(
                    button_base(
                        "live-rt-new-cancel",
                        t.tr("Cancel", "取消"),
                        None,
                        BtnVariant::Secondary,
                        BtnSize::Md,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_routines.view = LiveView::List;
                        this.live_routines.validation_error = None;
                        this.live_routines.action_error = None;
                        cx.notify();
                    })),
                )
                .child(
                    button_base(
                        "live-rt-new-submit",
                        if busy {
                            t.tr("Creating…", "正在创建…")
                        } else {
                            t.tr("Create routine", "创建定时任务")
                        },
                        Some("PlusSignIcon"),
                        BtnVariant::Primary,
                        BtnSize::Md,
                        t,
                    )
                    .when(!busy, |el| {
                        el.on_click(cx.listener(|this, _, _, cx| {
                            this.submit_live_create_routine(cx);
                        }))
                    }),
                ),
            Some(r) => {
                let rid_save = r.id.clone();
                let rid_discard = r.id.clone();
                let rid_run = r.id.clone();
                let rid_dup = r.id.clone();
                let rid_sw = r.id.clone();
                let rid_del = r.id.clone();
                let next_enabled = !r.enabled;
                let active_session = r.active_run.as_ref().and_then(|run| {
                    run.session_id
                        .clone()
                        .map(|sid| (r.id.clone(), run.id.clone(), sid, run.session_archived))
                });
                let active_cancel = r
                    .active_run
                    .as_ref()
                    .map(|run| (r.id.clone(), run.id.clone()));

                row()
                    .flex_wrap()
                    .gap(px(8.))
                    .when(dirty, |el| {
                        el.child(
                            button_base(
                                "live-rt-detail-discard",
                                t.tr("Discard", "撤销修改"),
                                None,
                                BtnVariant::Ghost,
                                BtnSize::Md,
                                t,
                            )
                            .when(!busy, |b| {
                                b.on_click(cx.listener(move |this, _, window, cx| {
                                    if let Some(orig) =
                                        this.live_routines.routine(&rid_discard).cloned()
                                    {
                                        this.live_routines.draft = LiveDraft::from_routine(&orig);
                                        this.live_routines.validation_error = None;
                                        this.live_routines.confirm = None;
                                        this.sync_live_routine_inputs(window, cx);
                                        cx.notify();
                                    }
                                }))
                            }),
                        )
                        .child(
                            button_base(
                                "live-rt-detail-save",
                                if busy {
                                    t.tr("Saving…", "正在保存…")
                                } else {
                                    t.tr("Save changes", "保存修改")
                                },
                                Some("Tick02Icon"),
                                BtnVariant::Primary,
                                BtnSize::Md,
                                t,
                            )
                            .when(!busy, |b| {
                                b.on_click(cx.listener(move |this, _, _, cx| {
                                    this.submit_live_update_routine(&rid_save, false, cx);
                                }))
                            }),
                        )
                    })
                    .when_some(active_session, |el, (rid, run_id, sid, archived)| {
                        el.child(
                            button_base(
                                "live-rt-detail-open-ses",
                                t.tr("Open session", "查看会话"),
                                Some("ArrowUpRight01Icon"),
                                BtnVariant::Secondary,
                                BtnSize::Md,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.open_live_routine_linked_session(
                                        RoutineRunLink {
                                            routine_id: &rid,
                                            run_id: &run_id,
                                            session_id: &sid,
                                            archived,
                                            mark_seen: false,
                                        },
                                        window,
                                        cx,
                                    );
                                },
                            )),
                        )
                    })
                    .map(|el| {
                        if let Some((rid, run_id)) = active_cancel {
                            el.child(
                                button_base(
                                    "live-rt-detail-stop",
                                    t.tr("Stop run", "停止运行"),
                                    Some("StopCircleIcon"),
                                    BtnVariant::Danger,
                                    BtnSize::Md,
                                    t,
                                )
                                .when(!busy, |b| {
                                    b.on_click(cx.listener(move |this, _, _, cx| {
                                        this.cancel_live_routine_run(&rid, &run_id, cx);
                                    }))
                                }),
                            )
                        } else {
                            el.child(
                                button_base(
                                    "live-rt-detail-run",
                                    t.tr("Run now", "立即运行"),
                                    Some("PlayIcon"),
                                    BtnVariant::Secondary,
                                    BtnSize::Md,
                                    t,
                                )
                                .when(!busy, |b| {
                                    b.on_click(cx.listener(move |this, _, _, cx| {
                                        this.run_live_routine_now(&rid_run, cx);
                                    }))
                                }),
                            )
                        }
                    })
                    .child(
                        button_base(
                            "live-rt-detail-dup",
                            t.tr("Duplicate", "复制"),
                            Some("Copy01Icon"),
                            BtnVariant::Secondary,
                            BtnSize::Md,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.start_live_new_routine_draft(Some(&rid_dup), window, cx);
                            },
                        )),
                    )
                    .child(
                        toggle_switch("live-rt-detail-sw", r.enabled, t).when(!busy, |sw| {
                            sw.on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_live_routine(&rid_sw, next_enabled, cx);
                            }))
                        }),
                    )
                    .child(
                        button_base(
                            "live-rt-detail-del",
                            t.tr("Delete…", "删除…"),
                            Some("Delete02Icon"),
                            BtnVariant::Danger,
                            BtnSize::Md,
                            t,
                        )
                        .when(!busy, |b| {
                            b.on_click(cx.listener(move |this, _, _, cx| {
                                this.prompt_live_delete_routine(&rid_del, cx);
                            }))
                        }),
                    )
            }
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
                    .flex_wrap()
                    .gap(px(10.))
                    .child(
                        row()
                            .id("live-rt-editor-back")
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
                                this.live_routines.view = LiveView::List;
                                this.live_routines.confirm = None;
                                this.live_routines.validation_error = None;
                                cx.notify();
                            }))
                            .child(icon("ArrowLeft01Icon", 15., t.c("text-secondary")))
                            .child(t.tr("Routines", "定时任务")),
                    )
                    .child(div().w(px(1.)).h(px(16.)).bg(t.c("border-default")))
                    .child(icon(mark(&draft.agent_id), 16., t.c("shell-ink")))
                    .when_some(name_inp, |el, inp| el.child(inp))
                    .child(state_pill),
            )
            .child(bar_actions);

        let form_col = self.render_live_routine_fields(&draft, existing.as_ref(), is_new, cx);
        let runs_col = self.render_live_runs_card(existing.as_ref(), is_new, cx);
        let grid = if two_cols {
            row()
                .w_full()
                .items_start()
                .gap(px(24.))
                .child(form_col.flex_1().min_w_0())
                .child(runs_col.w(px(330.)).flex_none())
        } else {
            col().w_full().gap(px(20.)).child(form_col).child(runs_col)
        };

        let mut stack = col()
            .w_full()
            .max_w(px(1020.))
            .mx_auto()
            .px(px(pad_x))
            .pt(px(20.))
            .pb(px(64.))
            .gap(px(14.));

        if let Some(banners) = self.render_live_banners(cx) {
            stack = stack.child(banners);
        }
        if let Some(confirm) = self.render_live_confirmation_banner(cx) {
            stack = stack.child(confirm);
        }
        if let Some(ref r) = existing {
            if let Some(active) = r.active_run.as_ref().filter(|a| a.status == "waiting") {
                let open_waiting_btn = active.session_id.clone().map(|sid| {
                    let rid_w = r.id.clone();
                    let run_id_w = active.id.clone();
                    let archived_w = active.session_archived;
                    button_base(
                        "live-rt-waiting-open",
                        t.tr("Open run", "打开运行会话"),
                        Some("ArrowUpRight01Icon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_live_routine_linked_session(
                            RoutineRunLink {
                                routine_id: &rid_w,
                                run_id: &run_id_w,
                                session_id: &sid,
                                archived: archived_w,
                                mark_seen: false,
                            },
                            window,
                            cx,
                        );
                    }))
                    .into_any_element()
                });
                stack = stack.child(live_notice_card(
                    t,
                    false,
                    t.tr("Waiting for approval", "等待审批确认"),
                    t.tr(
                        "This routine's active run asked for permission or confirmation in its session.",
                        "此定时任务的当前运行正在会话中等待你的权限或操作确认。",
                    ),
                    open_waiting_btn,
                ));
            }
            if let Some(pause) = &r.pause {
                let agent_name = self.live_routines.agent_name(&pause.agent_id);
                let pct = pause
                    .used_percent
                    .map(|p| format!("{:.0}%", p))
                    .unwrap_or_else(|| t.tr("limit reached", "已达上限").to_owned());
                let reset = pause
                    .resets_at
                    .map(|ts| format_timestamp_short(ts, t))
                    .unwrap_or_else(|| t.tr("later", "稍后").to_owned());
                let body = if t.zh {
                    format!(
                        "{agent_name} 的 {} 窗口当前用量 {pct}，定时任务将在 {reset} 恢复。",
                        pause.window
                    )
                } else {
                    format!(
                        "{agent_name}'s {} window is at {pct}. Scheduled runs resume around {reset}.",
                        pause.window
                    )
                };
                stack = stack.child(live_notice_card(
                    t,
                    false,
                    t.tr("Paused near plan limit", "因接近套餐限额而暂停"),
                    body,
                    None,
                ));
            }
            if r.has_advanced_fields() {
                let mut parts: Vec<String> = Vec::new();
                if let Some(bot_id) = &r.bot_id {
                    let bot_label = self.live_bot_display_name(bot_id);
                    let inherit = if r.inherit_bot_agent {
                        t.tr(" (inherits Bot agent)", "（继承 Bot 智能体）")
                    } else {
                        ""
                    };
                    parts.push(format!("Bot: {bot_label}{inherit}"));
                }
                if r.read_roots_count > 0 {
                    parts.push(if t.zh {
                        format!("{} 个额外只读目录", r.read_roots_count)
                    } else {
                        format!("{} extra read root(s)", r.read_roots_count)
                    });
                }
                if let Some(pm) = &r.permission_mode {
                    parts.push(format!("{}: {pm}", t.tr("Permission preset", "权限预设")));
                }
                if r.options_count > 0 {
                    parts.push(if t.zh {
                        format!("{} 项智能体选项", r.options_count)
                    } else {
                        format!("{} agent option(s)", r.options_count)
                    });
                }
                stack = stack.child(
                    row()
                        .w_full()
                        .px(px(14.))
                        .py(px(10.))
                        .gap(px(8.))
                        .rounded(px(10.))
                        .bg(t.c("bg-subtle"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .text_size(px(12.))
                        .text_color(t.c("text-secondary"))
                        .child(status_pill(
                            t,
                            t.tr("Host settings preserved", "保留高级配置"),
                            PillTone::Info,
                        ))
                        .child(div().flex_1().min_w_0().child(parts.join(" · "))),
                );
            }
        }
        stack = stack.child(grid);

        col()
            .w(px(width))
            .h(px(height))
            .bg(t.c("bg-app"))
            .child(top_bar)
            .child(
                div()
                    .id("live-rt-detail-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(stack),
            )
            .into_any_element()
    }

    fn render_live_routine_fields(
        &self,
        draft: &LiveDraft,
        existing: Option<&WireRoutine>,
        is_new: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let editing_prompt = is_new || self.live_routines.editing_prompt;
        let prompt_inp = self
            .live_routines
            .inputs
            .as_ref()
            .map(|i| kettu_textarea(&i.prompt, 112., false, t));

        // Real registered projects from host + "No project" (None).
        let mut project_opts: Vec<(Option<String>, String, bool)> = self
            .live_routines
            .projects
            .iter()
            .map(|p| (Some(p.path.clone()), p.name.clone(), p.missing))
            .collect();
        if let Some(cur) = &draft.project_path
            && !project_opts
                .iter()
                .any(|(p, _, _)| p.as_deref() == Some(cur.as_str()))
        {
            let label = existing
                .and_then(|r| r.project_name.clone())
                .unwrap_or_else(|| cur.clone());
            project_opts.insert(0, (Some(cur.clone()), label, true));
        }
        project_opts.push((None, t.tr("No project", "无项目").to_owned(), false));

        // Real available agents from host.
        let mut agent_opts: Vec<(String, String, &'static str, bool)> = self
            .live_routines
            .agents
            .iter()
            .map(|a| {
                let warn = !matches!(a.state, Availability::Available | Availability::Unchecked);
                (a.id.clone(), a.name.clone(), mark(&a.harness_id), warn)
            })
            .collect();
        if !draft.agent_id.is_empty()
            && !agent_opts.iter().any(|(id, _, _, _)| id == &draft.agent_id)
        {
            agent_opts.insert(
                0,
                (
                    draft.agent_id.clone(),
                    draft.agent_id.clone(),
                    mark(&draft.agent_id),
                    true,
                ),
            );
        }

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
                                        "live-rt-prompt-edit",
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
                                            this.live_routines.editing_prompt =
                                                !this.live_routines.editing_prompt;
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
                            .child(draft.prompt.clone())
                            .into_any_element()
                    }),
            )
            .child(setting_row(
                t.tr("Project", "项目"),
                t.tr("Where its runs work.", "选择任务运行所在的项目。"),
                row()
                    .flex_wrap()
                    .gap(px(5.))
                    .children(project_opts.into_iter().enumerate().map(
                        |(pi, (path_opt, name, missing))| {
                            let active = draft.project_path == path_opt;
                            let label = if missing {
                                format!("{name} ({})", t.tr("missing", "缺失"))
                            } else {
                                name
                            };
                            button_base(
                                ("live-rt-proj", pi),
                                label,
                                path_opt.as_ref().map(|_| "FolderMark"),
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
                                    this.live_routines.draft.project_path = path_opt.clone();
                                    this.live_routines.validation_error = None;
                                    cx.notify();
                                },
                            ))
                        },
                    )),
                t,
            ))
            .child(setting_row(
                t.tr("Agent", "智能体"),
                t.tr(
                    "The local agent its runs start.",
                    "任务运行时启动的本机智能体。",
                ),
                if agent_opts.is_empty() {
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("tone-red"))
                        .child(t.tr("No available agents found", "未检测到可用智能体"))
                        .into_any_element()
                } else {
                    row()
                        .flex_wrap()
                        .gap(px(5.))
                        .children(agent_opts.into_iter().enumerate().map(
                            |(ai, (aid, name, ic, warn))| {
                                let active = draft.agent_id == aid;
                                let label = if warn {
                                    format!("{name} ({})", t.tr("unavailable", "不可用"))
                                } else {
                                    name
                                };
                                button_base(
                                    ("live-rt-ag", ai),
                                    label,
                                    Some(ic),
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
                                        this.live_routines.draft.agent_id = aid.clone();
                                        this.live_routines.validation_error = None;
                                        cx.notify();
                                    },
                                ))
                            },
                        ))
                        .into_any_element()
                },
                t,
            ));

        let schedule_card = self.render_live_schedule_card(draft, cx);

        let perm_card = card_surface(t)
            .overflow_hidden()
            .children(PermLevel::ALL.into_iter().enumerate().map(|(pi, lv)| {
                let selected = draft.perm_level == lv;
                row()
                    .id(("live-rt-perm", pi))
                    .w_full()
                    .px(px(14.))
                    .py(px(11.))
                    .gap(px(12.))
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                    .when(pi > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_routines.draft.perm_level = lv;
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
                toggle_switch("live-rt-perm-web", draft.web_access, t).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.live_routines.draft.web_access = !this.live_routines.draft.web_access;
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
                toggle_switch("live-rt-perm-sub", draft.allow_subsessions, t).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.live_routines.draft.allow_subsessions =
                            !this.live_routines.draft.allow_subsessions;
                        cx.notify();
                    }),
                ),
                t,
            ))
            .child(setting_row(
                t.tr("Permission preset", "权限模式预设"),
                t.tr(
                    "Optional cross-harness permission mode; Default uses the scope ceiling above.",
                    "可选跨智能体权限预设；默认遵循上方权限上限。",
                ),
                row().flex_wrap().gap(px(5.)).children(
                    [
                        (None, "Default", "默认"),
                        (Some("ask"), "Ask", "询问确认"),
                        (Some("accept-edits"), "Accept edits", "自动同意编辑"),
                        (Some("auto"), "Auto", "自动执行"),
                        (Some("full-access"), "Full access", "完全权限"),
                    ]
                    .into_iter()
                    .enumerate()
                    .map(|(idx, (mode, en, zh))| {
                        let active = draft.permission_mode.as_deref() == mode;
                        let next_mode = mode.map(str::to_owned);
                        button_base(
                            ("live-rt-perm-mode", idx),
                            t.tr(en, zh),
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
                            this.live_routines.draft.permission_mode = next_mode.clone();
                            cx.notify();
                        }))
                    }),
                ),
                t,
            ))
            .child(setting_row(
                t.tr("Extra read-only folders", "额外只读目录"),
                t.tr(
                    "Additional local folders this routine may read and search outside the project.",
                    "允许定时任务在项目目录外只读和搜索的额外本地目录。",
                ),
                col()
                    .gap(px(6.))
                    .items_end()
                    .when(!draft.read_roots.is_empty(), |el| {
                        el.child(row().flex_wrap().gap(px(5.)).children(
                            draft.read_roots.iter().enumerate().map(|(ri, path)| {
                                let label = std::path::Path::new(path)
                                    .file_name()
                                    .map(|n| n.to_string_lossy().to_string())
                                    .filter(|n| !n.is_empty())
                                    .unwrap_or_else(|| path.clone());
                                row()
                                    .id(("live-rt-root-chip", ri))
                                    .h(px(24.))
                                    .px(px(8.))
                                    .gap(px(5.))
                                    .rounded(px(6.))
                                    .bg(t.c("bg-subtle"))
                                    .border_1()
                                    .border_color(t.c("border-subtle"))
                                    .text_size(px(11.5))
                                    .text_color(t.c("shell-ink"))
                                    .child(icon("Folder01Icon", 12., t.c("text-tertiary")))
                                    .child(label)
                                    .child(
                                        row()
                                            .id(("live-rt-root-rm", ri))
                                            .size(px(16.))
                                            .justify_center()
                                            .rounded(px(4.))
                                            .cursor_pointer()
                                            .hover(|s| s.bg(t.c("bg-hover")))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if ri < this.live_routines.draft.read_roots.len() {
                                                    this.live_routines.draft.read_roots.remove(ri);
                                                    cx.notify();
                                                }
                                            }))
                                            .child(icon("Cancel01Icon", 10., t.c("text-tertiary"))),
                                    )
                            }),
                        ))
                    })
                    .child(
                        button_base(
                            "live-rt-add-root",
                            t.tr("Add folder", "添加目录"),
                            Some("Folder01Icon"),
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.prompt_add_live_routine_read_root(cx);
                        })),
                    ),
                t,
            ))
            .child({
                let available_bots = self.live_bots.bots.clone();
                let selected_bot_id = draft.bot_id.clone();
                let unknown_selected = selected_bot_id
                    .as_ref()
                    .filter(|bid| !available_bots.iter().any(|b| &b.id == *bid))
                    .cloned();
                let grant_warning = selected_bot_id
                    .as_deref()
                    .and_then(|bid| available_bots.iter().find(|b| b.id == bid))
                    .and_then(|bot| {
                        let perm_mode = draft.permission_mode.as_deref()?;
                        let grant = crate::bots_live::bot_routine_grant_level(
                            bot,
                            draft.project_path.as_deref(),
                        );
                        if crate::bots_live::bot_routine_permission_allowed(perm_mode, grant) {
                            None
                        } else {
                            let max_mode = grant
                                .map(crate::bots_live::workflow_permission_of_grant_level)
                                .unwrap_or("none");
                            Some(if t.zh {
                                format!(
                                    "当前权限预设（{perm_mode}）超出该 Bot 在此项目的授权上限（{max_mode}）。"
                                )
                            } else {
                                format!(
                                    "Permission preset ({perm_mode}) exceeds this Bot's grant on the selected folder (max: {max_mode})."
                                )
                            })
                        }
                    });
                col()
                    .w_full()
                    .child(setting_row(
                        t.tr("Assigned Bot", "所属 Bot"),
                        t.tr(
                            "Run standalone or attach to an existing Bot to inherit its agent and report completions.",
                            "可作为独立定时任务运行，或绑定到已有 Bot 以继承其智能体并汇报结果。",
                        ),
                        row()
                            .flex_wrap()
                            .gap(px(5.))
                            .child(
                                button_base(
                                    "live-rt-bot-none",
                                    t.tr("Standalone", "独立任务"),
                                    None,
                                    if selected_bot_id.is_none() {
                                        BtnVariant::Primary
                                    } else {
                                        BtnVariant::Secondary
                                    },
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.live_routines.draft.bot_id = None;
                                    this.live_routines.draft.inherit_bot_agent = false;
                                    cx.notify();
                                })),
                            )
                            .children(available_bots.into_iter().enumerate().map(|(bi, bot)| {
                                let active = selected_bot_id.as_deref() == Some(bot.id.as_str());
                                let label = if !bot.name.trim().is_empty() {
                                    bot.name.clone()
                                } else if !bot.handle.trim().is_empty() {
                                    format!("@{}", bot.handle.trim())
                                } else {
                                    bot.id.clone()
                                };
                                let bot_id = bot.id.clone();
                                let bot_agent = bot.agent_id.clone();
                                let bot_limit = bot.limits.time_limit_minutes;
                                button_base(
                                    ("live-rt-bot-pick", bi),
                                    label,
                                    None,
                                    if active {
                                        BtnVariant::Primary
                                    } else {
                                        BtnVariant::Secondary
                                    },
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.live_routines.draft.bot_id = Some(bot_id.clone());
                                    this.live_routines.draft.inherit_bot_agent = true;
                                    if !bot_agent.trim().is_empty() {
                                        this.live_routines.draft.agent_id = bot_agent.clone();
                                    }
                                    if let Some(limit) = bot_limit {
                                        let capped = limit.min(60) as u32;
                                        if TIME_LIMIT_CHOICES.contains(&capped)
                                            && this.live_routines.draft.time_limit_minutes > capped
                                        {
                                            this.live_routines.draft.time_limit_minutes = capped;
                                        }
                                    }
                                    cx.notify();
                                }))
                            }))
                            .when_some(unknown_selected, |el, bid| {
                                el.child(status_pill(t, format!("Bot · {bid}"), PillTone::Info))
                            }),
                        t,
                    ))
                    .when_some(grant_warning, |el, msg| {
                        el.child(
                            div()
                                .mt(px(4.))
                                .px(px(10.))
                                .py(px(6.))
                                .rounded(px(8.))
                                .bg(t.c("warning-tint"))
                                .border_1()
                                .border_color(t.c("warning").opacity(0.35))
                                .text_size(px(11.5))
                                .text_color(t.c("warning"))
                                .child(msg),
                        )
                    })
            })
            .when(draft.bot_id.is_some(), |el| {
                el.child(setting_row(
                    t.tr("Inherit Bot agent", "继承 Bot 智能体"),
                    t.tr(
                        "Use the owning Bot's current agent, model, and effort at runtime.",
                        "运行时动态继承所属 Bot 当前的智能体、模型和推理强度。",
                    ),
                    toggle_switch("live-rt-bot-inherit", draft.inherit_bot_agent, t).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.live_routines.draft.inherit_bot_agent =
                                !this.live_routines.draft.inherit_bot_agent;
                            cx.notify();
                        }),
                    ),
                    t,
                ))
                .child(setting_row(
                    t.tr("Bot completion report", "Bot 完成汇报策略"),
                    t.tr(
                        "Choose when finished runs wake the owning Bot's main session.",
                        "控制定时任务结束后何时唤醒所属 Bot 主会话进行汇报。",
                    ),
                    row().flex_wrap().gap(px(5.)).children(
                        [
                            ("always", "Always", "总是汇报"),
                            ("on_error", "On error", "仅失败时"),
                            ("never", "Never", "不汇报"),
                        ]
                        .into_iter()
                        .enumerate()
                        .map(|(idx, (val, en, zh))| {
                            let active = draft.report_policy == val;
                            let next_val = val.to_owned();
                            button_base(
                                ("live-rt-report-policy", idx),
                                t.tr(en, zh),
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
                                this.live_routines.draft.report_policy = next_val.clone();
                                cx.notify();
                            }))
                        }),
                    ),
                    t,
                ))
            });

        let limits_card = card_surface(t)
            .overflow_hidden()
            .child(setting_row(
                t.tr("Time limit", "时间限制"),
                t.tr(
                    "A run stops when it reaches this time.",
                    "运行到达这个时间后自动中止。",
                ),
                row()
                    .flex_wrap()
                    .gap(px(5.))
                    .children(TIME_LIMIT_CHOICES.into_iter().map(|mins| {
                        let active = draft.time_limit_minutes == mins;
                        button_base(
                            ("live-rt-lim", mins as usize),
                            if t.zh {
                                format!("{mins} 分钟")
                            } else {
                                format!("{mins}m")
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
                            this.live_routines.draft.time_limit_minutes = mins;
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
                    .flex_wrap()
                    .gap(px(5.))
                    .children(KEPT_SESSION_CHOICES.into_iter().map(|cnt| {
                        let active = draft.kept_run_sessions == cnt;
                        button_base(
                            ("live-rt-kept", cnt as usize),
                            if t.zh {
                                format!("最近 {cnt} 次")
                            } else {
                                format!("Last {cnt}")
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
                            this.live_routines.draft.kept_run_sessions = cnt;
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

    fn render_live_schedule_card(&self, draft: &LiveDraft, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let time_inp = self
            .live_routines
            .inputs
            .as_ref()
            .map(|i| kettu_input(&i.time, Some("Clock01Icon"), false, 30., t).w(px(108.)));
        let date_inp =
            self.live_routines.inputs.as_ref().map(|i| {
                kettu_input(&i.once_date, Some("Calendar03Icon"), false, 30., t).w(px(136.))
            });
        let cron_inp = self
            .live_routines
            .inputs
            .as_ref()
            .map(|i| kettu_input(&i.cron, None, false, 30., t).w(px(230.)));

        let kind_switcher = row()
            .p(px(2.))
            .gap(px(2.))
            .rounded(px(8.))
            .bg(t.c("segment-track"))
            .border_1()
            .border_color(t.c("segment-track-border"))
            .children(ScheduleKind::ALL.into_iter().map(|k| {
                let active = draft.schedule_kind == k;
                row()
                    .id(("live-rt-sched-kind", k as usize))
                    .h(px(25.))
                    .px(px(10.))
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
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if active {
                        t.c("segment-text-active")
                    } else {
                        t.c("segment-text")
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_routines.draft.schedule_kind = k;
                        if k == ScheduleKind::Weekly && this.live_routines.draft.days.is_empty() {
                            this.live_routines.draft.days = vec![1, 2, 3, 4, 5];
                        }
                        this.live_routines.validation_error = None;
                        cx.notify();
                    }))
                    .child(k.label(t))
            }));

        let mut card = card_surface(t).overflow_hidden().child(
            row()
                .w_full()
                .px(px(14.))
                .py(px(11.))
                .flex_wrap()
                .gap(px(8.))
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

        match draft.schedule_kind {
            ScheduleKind::Weekly => {
                card = card.child(setting_row(
                    t.tr("Days", "星期"),
                    "",
                    row().flex_wrap().gap(px(4.)).children(
                        [1u8, 2, 3, 4, 5, 6, 0].into_iter().map(|d| {
                            let on = draft.days.contains(&d);
                            row()
                                .id(("live-rt-day", d as usize))
                                .min_w(px(34.))
                                .h(px(30.))
                                .px(px(6.))
                                .justify_center()
                                .rounded(px(8.))
                                .cursor_pointer()
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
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
                                    let days = &mut this.live_routines.draft.days;
                                    if let Some(pos) = days.iter().position(|&x| x == d) {
                                        if days.len() > 1 {
                                            days.remove(pos);
                                        }
                                    } else {
                                        days.push(d);
                                        days.sort_unstable();
                                    }
                                    this.live_routines.validation_error = None;
                                    cx.notify();
                                }))
                                .child(weekday_short(d, t))
                        }),
                    ),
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
                        .flex_wrap()
                        .gap(px(5.))
                        .children(EVERY_MINUTE_CHOICES.into_iter().map(|mins| {
                            let active = draft.every_minutes == mins;
                            button_base(
                                ("live-rt-every-m", mins as usize),
                                format_every_minutes(mins, t),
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
                                    this.live_routines.draft.every_minutes = mins;
                                    this.live_routines.validation_error = None;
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
                if let Some(inp) = date_inp {
                    card = card.child(setting_row(
                        t.tr("Date", "日期"),
                        t.tr("Turns off after running", "运行之后自动关闭"),
                        inp,
                        t,
                    ));
                }
                if let Some(inp) = time_inp {
                    card = card.child(setting_row(t.tr("Time", "时间"), "", inp, t));
                }
            }
            ScheduleKind::Cron => {
                let tokens = cron_field_tokens(&draft.cron_expr);
                let field_names: [(&str, &str); 5] = [
                    ("Min", "分"),
                    ("Hour", "时"),
                    ("Day", "日"),
                    ("Month", "月"),
                    ("Weekday", "周"),
                ];
                let bad_count = tokens.as_ref().is_some_and(|toks| toks.len() != 5);
                card = card.child(
                    col()
                        .px(px(14.))
                        .py(px(11.))
                        .gap(px(8.))
                        .border_t_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            row()
                                .flex_wrap()
                                .gap(px(8.))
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
                        .when_some(tokens, |el, toks| {
                            el.child(row().flex_wrap().gap(px(6.)).children(
                                field_names.into_iter().enumerate().map(|(fi, (en, zh))| {
                                    let tok = toks.get(fi).copied().unwrap_or("–");
                                    let missing = toks.get(fi).is_none();
                                    col()
                                        .px(px(8.))
                                        .py(px(4.))
                                        .rounded(px(6.))
                                        .bg(if bad_count && missing {
                                            t.c("tone-red-fill")
                                        } else {
                                            t.c("bg-subtle")
                                        })
                                        .border_1()
                                        .border_color(if bad_count && missing {
                                            t.c("tone-red-edge")
                                        } else {
                                            t.c("border-subtle")
                                        })
                                        .child(
                                            div()
                                                .font_family("JetBrains Mono")
                                                .text_size(px(11.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(if bad_count && missing {
                                                    t.c("tone-red")
                                                } else {
                                                    t.c("shell-ink")
                                                })
                                                .child(tok.to_owned()),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(10.5))
                                                .text_color(t.c("text-tertiary"))
                                                .child(t.tr(en, zh)),
                                        )
                                }),
                            ))
                        })
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("text-tertiary"))
                                .child(t.tr(
                                    "Five fields in local time (at least 5 minutes apart): * any · a-b range · a,b list · */n step",
                                    "五个字段（本地时间，间隔不少于 5 分钟）：* 任意 · a-b 范围 · a,b 列表 · */n 步长",
                                )),
                        ),
                );
            }
        }

        let now_val = now_ms();
        let sched_result = draft.build_schedule(now_val);
        let upcoming = preview_next_runs(draft, now_val);
        let tz_note = if self.live_routines.time_zone.is_empty() {
            t.tr("Current schedule", "当前计划摘要").to_owned()
        } else {
            format!(
                "{} ({})",
                t.tr("Current schedule", "当前计划摘要"),
                self.live_routines.time_zone
            )
        };
        let mut footer = col()
            .w_full()
            .px(px(14.))
            .py(px(10.))
            .gap(px(6.))
            .bg(if sched_result.is_err() {
                t.c("tone-red-fill")
            } else {
                t.c("bg-hover")
            })
            .border_t_1()
            .border_color(if sched_result.is_err() {
                t.c("tone-red-edge")
            } else {
                t.c("border-subtle")
            })
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(px(8.))
                    .justify_between()
                    .text_size(px(12.5))
                    .child(div().text_color(t.c("text-secondary")).child(tz_note))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if sched_result.is_err() {
                                t.c("tone-red")
                            } else {
                                t.c("shell-ink")
                            })
                            .child(draft.preview_schedule_text(t)),
                    ),
            );
        if !upcoming.is_empty() {
            let formatted: Vec<String> = upcoming
                .iter()
                .map(|&ts| format_timestamp_short(ts, t))
                .collect();
            footer = footer.child(
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(px(6.))
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(icon("Clock01Icon", 12., t.c("text-tertiary")))
                    .child(if draft.schedule_kind == ScheduleKind::Once {
                        t.tr("Runs once:", "单次运行：")
                    } else {
                        t.tr("Next runs:", "后续运行：")
                    })
                    .child(
                        div()
                            .text_color(t.c("text-secondary"))
                            .child(formatted.join(" · ")),
                    ),
            );
        }
        card.child(footer)
    }

    fn render_live_runs_card(
        &self,
        existing: Option<&WireRoutine>,
        is_new: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let Some(r) = existing.filter(|_| !is_new) else {
            return card_surface(t).overflow_hidden().child(
                col()
                    .px(px(16.))
                    .py(px(20.))
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(ui_medium(t))
                            .text_color(t.c("shell-strong"))
                            .child(t.tr("Runs", "运行记录")),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Runs appear here after the routine is created and executed.",
                                "创建并运行定时任务后，运行记录会显示在这里。",
                            )),
                    ),
            );
        };

        let rid = r.id.clone();
        let cache = self.live_routines.runs_by_id.get(&r.id);
        let loading = cache.is_some_and(|c| c.loading);
        let runs_error = cache.and_then(|c| c.error.clone());
        let runs: &[WireRun] = cache.map_or(&[], |c| c.runs.as_slice());
        let older = cache.and_then(|c| c.older);

        let rid_refresh = rid.clone();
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
                                .child(r.runs.to_string()),
                        ),
                )
                .child(
                    button_base(
                        "live-rt-runs-refresh",
                        if loading {
                            t.tr("Loading…", "加载中…")
                        } else {
                            t.tr("Refresh", "刷新")
                        },
                        Some("RefreshIcon"),
                        BtnVariant::Ghost,
                        BtnSize::Xs,
                        t,
                    )
                    .when(!loading, |b| {
                        b.on_click(cx.listener(move |this, _, _, cx| {
                            this.request_live_routine_runs(&rid_refresh, None, cx);
                        }))
                    }),
                ),
        );

        if r.enabled
            && let Some(next_at) = r.next_run_at
        {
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
                            .child(format_timestamp_short(next_at, t)),
                    ),
            );
        }

        if let Some(code) = runs_error {
            let rid_retry = rid.clone();
            return card.child(
                col()
                    .px(px(16.))
                    .py(px(14.))
                    .gap(px(8.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("tone-red"))
                            .child(safe_error_label(&code, t)),
                    )
                    .child(
                        button_base(
                            "live-rt-runs-retry",
                            t.tr("Retry", "重试"),
                            Some("RefreshIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request_live_routine_runs(&rid_retry, None, cx);
                        })),
                    ),
            );
        }

        if runs.is_empty() {
            let msg = if loading {
                t.tr("Loading runs…", "正在加载运行记录…")
            } else {
                t.tr("No runs yet", "还没有运行")
            };
            return card.child(
                col()
                    .px(px(16.))
                    .py(px(20.))
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(ui_medium(t))
                            .text_color(t.c("shell-strong"))
                            .child(msg),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.c("shell-muted"))
                            .child(r.schedule.display(t)),
                    ),
            );
        }

        card = card.children(runs.iter().enumerate().map(|(idx, run)| {
            let (ic, ic_col) = match run.status.as_str() {
                "succeeded" => ("CheckmarkCircle02Icon", t.c("tone-green")),
                "failed" | "timed_out" => ("Alert02Icon", t.c("tone-red")),
                "waiting" | "queued" | "starting" | "running" => ("Clock01Icon", t.c("tone-amber")),
                _ => ("PauseIcon", t.c("text-tertiary")),
            };
            let when_ms = run.started_at.or(run.ended_at).or(run.scheduled_for);
            let when = when_ms
                .map(|ms| format_timestamp_short(ms, t))
                .unwrap_or_else(|| "—".to_owned());
            let trigger_lbl = match run.trigger.as_str() {
                "manual" => t.tr("Manual", "手动"),
                "catch-up" => t.tr("Catch-up", "补跑"),
                _ => t.tr("Scheduled", "定时"),
            };
            let meta = if run.working_ms > 0 {
                format!("{trigger_lbl} · {}", format_duration_ms(run.working_ms, t))
            } else if run.count > 1 {
                format!("{trigger_lbl} · ×{}", run.count)
            } else {
                trigger_lbl.to_owned()
            };
            let summary = if let Some(text) = &run.summary {
                text.clone()
            } else if run.has_error || matches!(run.status.as_str(), "failed" | "timed_out") {
                if run.status == "timed_out" {
                    t.tr("Run reached its time limit.", "运行超出时间限制。")
                        .to_owned()
                } else {
                    t.tr("Run failed.", "运行失败。").to_owned()
                }
            } else if let Some(reason) = &run.reason {
                match reason.as_str() {
                    "overlap" => t
                        .tr(
                            "Skipped: previous run still active.",
                            "已跳过：上次运行尚未结束。",
                        )
                        .to_owned(),
                    "plan_limit" => t
                        .tr(
                            "Skipped: paused near plan limit.",
                            "已跳过：接近套餐限额暂停。",
                        )
                        .to_owned(),
                    "bot_limit" => t
                        .tr(
                            "Skipped: Bot concurrency limit reached.",
                            "已跳过：达到 Bot 并发上限。",
                        )
                        .to_owned(),
                    "bot_unavailable" => t
                        .tr("Skipped: Bot unavailable.", "已跳过：Bot 不可用。")
                        .to_owned(),
                    _ => t.tr("Skipped.", "已跳过。").to_owned(),
                }
            } else if let Some(title) = &run.session_title {
                title.clone()
            } else {
                run.status.clone()
            };
            let files_note = (run.changed_files_count > 0).then(|| {
                if t.zh {
                    format!("修改了 {} 个文件", run.changed_files_count)
                } else {
                    format!("{} file(s) changed", run.changed_files_count)
                }
            });
            let run_session_id = run.session_id.clone();
            let is_archived_session = run.session_archived
                || run_session_id.as_deref().is_some_and(|sid| {
                    self.sessions
                        .iter()
                        .any(|s| s.archived && s.live.session_key() == Some(sid))
                });
            let expands_failed = run_session_id.is_none() && run.is_failed_without_session();
            let expanded_failed = expands_failed
                && self.live_routines.expanded_failed_run_id.as_deref() == Some(run.id.as_str());
            let expanded_history = run_session_id.is_some()
                && self.live_routines.expanded_history_run_id.as_deref() == Some(run.id.as_str());
            let run_id_toggle = run.id.clone();
            let run_id_open = run.id.clone();
            let rid_open = rid.clone();
            let rid_rerun = rid.clone();
            let agent_for_rerun = self.live_routines.agent_name(&r.agent_id).to_owned();
            let can_rerun = !self.live_routines.is_mutating() && r.active_run.is_none();

            let header_row = row()
                .id(("live-rt-run-item", idx))
                .w_full()
                .items_start()
                .px(px(16.))
                .py(px(10.))
                .gap(px(10.))
                .map(|el| {
                    if let Some(sid) = run_session_id.clone() {
                        el.cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_live_routine_linked_session(
                                    RoutineRunLink {
                                        routine_id: &rid_open,
                                        run_id: &run_id_open,
                                        session_id: &sid,
                                        archived: is_archived_session,
                                        mark_seen: false,
                                    },
                                    window,
                                    cx,
                                );
                            }))
                    } else if expands_failed {
                        el.cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.live_routines.expanded_failed_run_id.as_deref()
                                    == Some(run_id_toggle.as_str())
                                {
                                    this.live_routines.expanded_failed_run_id = None;
                                } else {
                                    this.live_routines.expanded_failed_run_id =
                                        Some(run_id_toggle.clone());
                                }
                                cx.notify();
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
                                        .child(when),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(t.c("text-tertiary"))
                                        .child(meta),
                                )
                                .when(is_archived_session, |el| {
                                    el.child(status_pill(
                                        t,
                                        t.tr("Archived · Read-only", "已归档 · 只读"),
                                        PillTone::Warn,
                                    ))
                                }),
                        )
                        .child(
                            div()
                                .overflow_hidden()
                                .text_ellipsis()
                                .line_clamp(2)
                                .text_size(px(12.))
                                .line_height(px(17.))
                                .text_color(
                                    if run.has_error
                                        || run.status == "failed"
                                        || run.status == "timed_out"
                                    {
                                        t.c("tone-red")
                                    } else if run.status == "waiting" {
                                        t.c("tone-amber")
                                    } else {
                                        t.c("text-secondary")
                                    },
                                )
                                .child(summary),
                        )
                        .when_some(files_note, |el, note| {
                            el.child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(note),
                            )
                        }),
                )
                .when(expands_failed || is_archived_session, |el| {
                    el.child(div().mt(px(3.)).child(icon(
                        if expanded_failed || expanded_history {
                            "ArrowUp01Icon"
                        } else {
                            "ArrowDown01Icon"
                        },
                        13.,
                        t.c("text-tertiary"),
                    )))
                });

            let mut item = col().w_full().when(idx > 0, |el| {
                el.border_t_1().border_color(t.c("border-subtle"))
            });
            item = item.child(header_row);
            if expanded_history && let Some(sid_hist) = run_session_id {
                let loading_hist = self.live_routines.is_run_session_loading(&run.id);
                let hist_snap = self
                    .live_routines
                    .run_session_preview
                    .as_ref()
                    .filter(|s| {
                        s.routine_id == rid && s.run_id == run.id && s.session_id == sid_hist
                    });
                let hist_err = self.live_routines.run_session_error.as_deref();
                let rid_hist = rid.clone();
                let run_id_hist = run.id.clone();
                let sid_retry = sid_hist.clone();

                let mut hist_panel = col()
                    .w_full()
                    .px(px(16.))
                    .pb(px(12.))
                    .pt(px(8.))
                    .gap(px(6.))
                    .bg(t.c("bg-subtle"))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .w_full()
                            .flex_wrap()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                row()
                                    .gap(px(6.))
                                    .child(icon("Archive02Icon", 12.5, t.c("text-tertiary")))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(ui_medium(t))
                                            .text_color(t.c("shell-ink"))
                                            .child(
                                                hist_snap
                                                    .filter(|s| !s.title.is_empty())
                                                    .map(|s| s.title.clone())
                                                    .unwrap_or_else(|| {
                                                        t.tr(
                                                            "Archived run history (read-only)",
                                                            "已归档运行历史（只读）",
                                                        )
                                                        .to_owned()
                                                    }),
                                            ),
                                    )
                                    .when_some(hist_snap, |el, snap| {
                                        el.child(status_pill(
                                            t,
                                            if snap.archived {
                                                format!("{} · {}", snap.status, t.tr("Archived", "已归档"))
                                            } else {
                                                snap.status.clone()
                                            },
                                            PillTone::Neutral,
                                        ))
                                    }),
                            )
                            .child(
                                button_base(
                                    gpui::SharedString::from(format!("live-rt-hist-close-{}", run.id)),
                                    t.tr("Hide", "收起"),
                                    None,
                                    BtnVariant::Ghost,
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.live_routines.expanded_history_run_id = None;
                                    cx.notify();
                                })),
                            ),
                    );

                if let Some(code) = hist_err {
                    hist_panel = hist_panel.child(
                        row()
                            .w_full()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("tone-red"))
                                    .child(safe_error_label(code, t)),
                            )
                            .child(
                                button_base(
                                    gpui::SharedString::from(format!("live-rt-hist-retry-{}", run.id)),
                                    t.tr("Retry", "重试"),
                                    Some("RefreshIcon"),
                                    BtnVariant::Secondary,
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_live_routine_run_history(
                                        rid_hist.clone(),
                                        run_id_hist.clone(),
                                        sid_retry.clone(),
                                        true,
                                        cx,
                                    );
                                })),
                            ),
                    );
                } else if loading_hist {
                    hist_panel = hist_panel.child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Loading archived history…", "正在加载历史记录…")),
                    );
                } else if let Some(snap) = hist_snap {
                    if snap.total_entries > snap.entries.len() {
                        hist_panel = hist_panel.child(
                            div()
                                .text_size(px(11.))
                                .text_color(t.c("text-tertiary"))
                                .child(if t.zh {
                                    format!(
                                        "显示最近 {} / 共 {} 条消息（只读，未取消归档）",
                                        snap.entries.len(),
                                        snap.total_entries
                                    )
                                } else {
                                    format!(
                                        "Showing last {} of {} messages (read-only, stays archived)",
                                        snap.entries.len(),
                                        snap.total_entries
                                    )
                                }),
                        );
                    }
                    if snap.entries.is_empty() {
                        hist_panel = hist_panel.child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("text-secondary"))
                                .child(t.tr(
                                    "No messages recorded in this archived run.",
                                    "该归档运行未包含可展示的消息。",
                                )),
                        );
                    } else {
                        for msg in &snap.entries {
                            let role_lbl = match msg.role.as_str() {
                                "user" => t.tr("You", "你"),
                                "kettu" => t.tr("Routine prompt", "定时指令"),
                                "assistant" => t.tr("Agent", "智能体"),
                                "thought" => t.tr("Thinking", "思考"),
                                "tool" => t.tr("Tool", "工具"),
                                _ => t.tr("Notice", "提示"),
                            };
                            hist_panel = hist_panel.child(
                                col()
                                    .id(gpui::SharedString::from(format!(
                                        "live-rt-hist-msg-{}-{}",
                                        run.id, msg.id
                                    )))
                                    .w_full()
                                    .p(px(8.))
                                    .gap(px(3.))
                                    .rounded(px(7.))
                                    .bg(t.c("shell-card"))
                                    .border_1()
                                    .border_color(t.c("border-subtle"))
                                    .child(
                                        row()
                                            .w_full()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .text_size(px(11.))
                                                    .font_weight(ui_medium(t))
                                                    .text_color(t.c("text-secondary"))
                                                    .child(role_lbl),
                                            )
                                            .when_some(msg.at, |el, ts| {
                                                el.child(
                                                    div()
                                                        .text_size(px(10.5))
                                                        .text_color(t.c("text-tertiary"))
                                                        .child(format_timestamp_short(ts, t)),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .line_height(px(17.))
                                            .text_color(t.c("shell-ink"))
                                            .child(msg.text.clone()),
                                    ),
                            );
                        }
                    }
                }
                item = item.child(hist_panel);
            }
            if expanded_failed {
                let stop_detail = run
                    .stop_reason
                    .as_deref()
                    .map(|sr| format!(" ({sr})"))
                    .unwrap_or_default();
                let fail_heading = match run.status.as_str() {
                    "timed_out" => format!(
                        "{}{stop_detail}",
                        t.tr("Timed out before finishing", "运行超时中止")
                    ),
                    "interrupted" => format!(
                        "{}{stop_detail}",
                        t.tr("Interrupted before session opened", "会话建立前被中断")
                    ),
                    _ => format!(
                        "{}{stop_detail}",
                        t.tr("Failed before starting a session", "启动会话前失败")
                    ),
                };
                item = item.child(
                    col()
                        .mx(px(12.))
                        .mb(px(10.))
                        .p(px(10.))
                        .gap(px(6.))
                        .rounded(px(8.))
                        .bg(t.c("tone-red-fill"))
                        .border_1()
                        .border_color(t.c("tone-red-edge"))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("tone-red"))
                                .child(fail_heading),
                        )
                        .when_some(run.scheduled_for, |el, sched_ms| {
                            el.child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-secondary"))
                                    .child(format!(
                                        "{}: {}",
                                        t.tr("Scheduled for", "计划时间"),
                                        format_timestamp_short(sched_ms, t)
                                    )),
                            )
                        })
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("text-secondary"))
                                .child(format!(
                                    "{}: {agent_for_rerun}",
                                    t.tr("Will run with", "重试使用智能体")
                                )),
                        )
                        .child(
                            row().pt(px(2.)).child(
                                button_base(
                                    ("live-rt-failed-rerun", idx),
                                    t.tr("Run again", "重新运行"),
                                    Some("PlayIcon"),
                                    BtnVariant::Secondary,
                                    BtnSize::Xs,
                                    t,
                                )
                                .when(can_rerun, |b| {
                                    b.on_click(cx.listener(move |this, _, _, cx| {
                                        this.run_live_routine_now(&rid_rerun, cx);
                                    }))
                                })
                                .when(!can_rerun, |b| b.opacity(0.55)),
                            ),
                        ),
                );
            }
            item
        }));

        if let Some(cursor) = older {
            let rid_more = rid.clone();
            let shown_label = if t.zh {
                format!("已显示 {} / {} 次", runs.len(), r.runs)
            } else {
                format!("{} of {} shown", runs.len(), r.runs)
            };
            card = card.child(
                row()
                    .w_full()
                    .justify_between()
                    .px(px(14.))
                    .py(px(10.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(shown_label),
                    )
                    .child(
                        button_base(
                            "live-rt-runs-more",
                            if loading {
                                t.tr("Loading…", "加载中…")
                            } else {
                                t.tr("Show more", "加载更多")
                            },
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .when(!loading, |b| {
                            b.on_click(cx.listener(move |this, _, _, cx| {
                                this.request_live_routine_runs(&rid_more, Some(cursor), cx);
                            }))
                        }),
                    ),
            );
        }

        card
    }
}

fn live_loading_card(t: Theme, label: &'static str) -> Div {
    card_surface(t)
        .p(px(20.))
        .gap(px(10.))
        .child(
            div()
                .text_size(px(13.))
                .font_weight(ui_medium(t))
                .text_color(t.c("shell-muted"))
                .child(label),
        )
        .child(
            div()
                .w_full()
                .h(px(14.))
                .rounded(px(6.))
                .bg(t.c("shell-chip")),
        )
        .child(
            div()
                .w(px(260.))
                .h(px(14.))
                .rounded(px(6.))
                .bg(t.c("shell-chip")),
        )
}

fn live_notice_card(
    t: Theme,
    danger: bool,
    title: impl Into<gpui::SharedString>,
    body: impl Into<gpui::SharedString>,
    action: Option<AnyElement>,
) -> Div {
    let (bg, edge, fg) = if danger {
        (t.c("tone-red-fill"), t.c("tone-red-edge"), t.c("tone-red"))
    } else {
        (
            t.c("tone-amber-fill"),
            t.c("tone-amber-edge"),
            t.c("tone-amber"),
        )
    };
    row()
        .w_full()
        .px(px(14.))
        .py(px(12.))
        .gap(px(12.))
        .flex_wrap()
        .justify_between()
        .rounded(px(10.))
        .bg(bg)
        .border_1()
        .border_color(edge)
        .child(
            row()
                .flex_1()
                .min_w_0()
                .items_start()
                .gap(px(10.))
                .child(div().mt(px(2.)).child(icon("Alert02Icon", 15., fg)))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(ui_medium(t))
                                .text_color(fg)
                                .child(title.into()),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .line_height(px(18.))
                                .text_color(t.c("shell-ink"))
                                .child(body.into()),
                        ),
                ),
        )
        .when_some(action, |el, act| el.child(act))
}
