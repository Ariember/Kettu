//! `Archived` work view (with bulk select, restore, and permanent delete) and upstream-aligned
//! `BotWorkRecord` historical work overview (day-grouped, source & result filters, search,
//! fold >8 rows/day, bulk delete of ended records) for the live Bot `Work` tab.

use gpui::{Context, Div, FontWeight, SharedString, div, prelude::*, px};

use crate::{
    Workbench,
    bots_live::{LiveBot, request_error_kind_label, request_source_label, request_status_label},
    pages::kit::{action_btn, chip_btn, empty_card, kettu_checkbox, pill_badge, surface_card},
    ui::{col, icon, row},
};

use super::{
    super::request_status_colors,
    model::{
        RECORD_DAY_FOLD_LIMIT, WorkRecordResult, WorkRichRequest, WorkSubView, WorkUiState,
        current_utc_day_key, delivery_outcome_label, format_day_heading, group_work_record_by_day,
        matches_work_search,
    },
};

impl Workbench {
    /// Renders the `Archived` work sub-view inside the main `Work` tab.
    pub(super) fn render_work_archived_view(
        &self,
        bot: &LiveBot,
        all_requests: &[WorkRichRequest],
        ui: &WorkUiState,
        search_query: &str,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let source_filter = self.live_bots.work_source_filter;
        let items: Vec<&WorkRichRequest> = all_requests
            .iter()
            .filter(|r| r.archived && matches_work_search(r, source_filter, search_query))
            .collect();

        let deletable_items: Vec<(String, String)> = items
            .iter()
            .filter(|r| r.can_delete)
            .map(|r| (r.id.clone(), r.title.clone()))
            .collect();
        let selected_items: Vec<(String, String)> = deletable_items
            .iter()
            .filter(|(id, _)| ui.selected_archived.contains(id.as_str()))
            .cloned()
            .collect();
        let selected_ids: Vec<String> = selected_items.iter().map(|(id, _)| id.clone()).collect();
        let all_selected =
            !deletable_items.is_empty() && selected_items.len() == deletable_items.len();

        let bid_sel = bot.id.clone();
        let bid_rest = bot.id.clone();
        let bid_del = bot.id.clone();
        let all_del_ids: Vec<String> = deletable_items.iter().map(|(id, _)| id.clone()).collect();

        let bulk_bar = row()
            .w_full()
            .flex_wrap()
            .justify_between()
            .gap(px(8.0))
            .px(px(12.0))
            .py(px(8.0))
            .rounded(px(9.0))
            .border_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-surface"))
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.c("text-secondary"))
                    .child(if t.zh {
                        format!(
                            "已归档 {} 条 · 已选 {} / {} 条可删除",
                            items.len(),
                            selected_items.len(),
                            deletable_items.len()
                        )
                    } else {
                        format!(
                            "{} archived · {} of {} deletable selected",
                            items.len(),
                            selected_items.len(),
                            deletable_items.len()
                        )
                    }),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap(px(6.0))
                    .when(!deletable_items.is_empty(), |el| {
                        el.child(
                            action_btn(
                                "live-bot-work-arch-sel-all",
                                None,
                                if all_selected {
                                    t.tr("Clear selection", "取消全选")
                                } else {
                                    t.tr("Select all", "全选可删除")
                                },
                                false,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.update_work_ui(&bid_sel, cx, |st| {
                                        if all_selected {
                                            st.selected_archived.clear();
                                        } else {
                                            for id in &all_del_ids {
                                                st.selected_archived.insert(id.clone());
                                            }
                                        }
                                    });
                                },
                            )),
                        )
                    })
                    .when(!selected_ids.is_empty(), |el| {
                        let restore_ids = selected_ids.clone();
                        let del_targets = selected_items.clone();
                        el.child(
                            action_btn(
                                "live-bot-work-arch-restore-sel",
                                Some("ArrowReloadHorizontalIcon"),
                                t.tr("Restore selected", "恢复所选"),
                                false,
                                t,
                            )
                            .when(busy, |b| b.opacity(0.55))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if !busy {
                                        this.unarchive_live_bot_requests(
                                            bid_rest.clone(),
                                            restore_ids.clone(),
                                            cx,
                                        );
                                    }
                                },
                            )),
                        )
                        .child(
                            action_btn(
                                "live-bot-work-arch-del-sel",
                                Some("Delete02Icon"),
                                t.tr("Delete permanently", "永久删除"),
                                true,
                                t,
                            )
                            .bg(t.c("danger"))
                            .when(busy, |b| b.opacity(0.55))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if !busy {
                                        this.work_begin_bulk_delete(
                                            &bid_del,
                                            WorkSubView::Archived,
                                            del_targets.clone(),
                                            cx,
                                        );
                                    }
                                },
                            )),
                        )
                    }),
            );

        let mut wrap = col().w_full().gap(px(10.0)).child(bulk_bar);
        if items.is_empty() {
            return wrap.child(empty_card(
                "Archive01Icon",
                t.tr("No archived work", "暂无已归档工作"),
                t.tr(
                    "Finished or dismissed Bot work items appear here so you can restore or delete them permanently.",
                    "已归档或忽略的 Bot 工作记录会显示在这里，你可以随时恢复或永久删除。",
                ),
                t,
            ));
        }

        for (idx, req) in items.into_iter().enumerate() {
            let checked = ui.selected_archived.contains(&req.id);
            let bid_chk = bot.id.clone();
            let rid_chk = req.id.clone();
            let bid_rest_one = bot.id.clone();
            let rid_rest_one = req.id.clone();
            let bid_del_one = bot.id.clone();
            let rid_del_one = req.id.clone();
            let title_del_one = req.title.clone();
            let sid_open = req
                .session_id
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let sid_view = sid_open.clone();
            let is_inspected =
                sid_view.is_some() && self.live_bots.inspect_work_session_id == sid_view;
            let (st_bg, st_fg) = request_status_colors(&req.status, t);

            let mut badges = row()
                .flex_wrap()
                .gap(px(6.0))
                .child(pill_badge(
                    request_status_label(&req.status, t),
                    st_bg,
                    st_fg,
                ))
                .child(pill_badge(
                    request_source_label(&req.source_kind, t),
                    t.c("bg-subtle"),
                    t.c("text-secondary"),
                ));
            if !req.project_name.is_empty() {
                badges = badges.child(pill_badge(
                    req.project_name.clone(),
                    t.c("bg-subtle"),
                    t.c("text-secondary"),
                ));
            }
            if let Some(delivery) = req.delivery.as_ref() {
                badges = badges.child(pill_badge(
                    delivery_outcome_label(&delivery.outcome_kind, delivery.pr_number, t),
                    t.c("bg-subtle"),
                    t.c("text-secondary"),
                ));
            }

            wrap = wrap.child(
                surface_card(t)
                    .p(px(13.0))
                    .gap(px(7.0))
                    .child(
                        row()
                            .flex_wrap()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                row()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(8.0))
                                    .when(req.can_delete, |el| {
                                        el.child(
                                            div()
                                                .id(("live-bot-work-arch-chk", idx))
                                                .cursor_pointer()
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.update_work_ui(&bid_chk, cx, |st| {
                                                        if !st.selected_archived.remove(&rid_chk) {
                                                            st.selected_archived
                                                                .insert(rid_chk.clone());
                                                        }
                                                    });
                                                }))
                                                .child(kettu_checkbox(checked, t)),
                                        )
                                    })
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.c("text-primary"))
                                            .child(req.title.clone()),
                                    ),
                            )
                            .child(
                                row()
                                    .flex_wrap()
                                    .gap(px(6.0))
                                    .when_some(sid_open, |el, sid| {
                                        el.child(
                                            action_btn(
                                                ("live-bot-work-arch-open", idx),
                                                Some("ArrowUpRight01Icon"),
                                                t.tr("Open", "打开"),
                                                false,
                                                t,
                                            )
                                            .on_click(
                                                cx.listener(move |this, _, window, cx| {
                                                    this.open_live_bot_session_in_thread(
                                                        &sid, window, cx,
                                                    );
                                                }),
                                            ),
                                        )
                                    })
                                    .when_some(sid_view, |el, sid| {
                                        el.child(
                                            action_btn(
                                                ("live-bot-work-arch-view", idx),
                                                Some("Message01Icon"),
                                                if is_inspected {
                                                    t.tr("Viewing", "查看中")
                                                } else {
                                                    t.tr("View", "查看记录")
                                                },
                                                is_inspected,
                                                t,
                                            )
                                            .on_click(
                                                cx.listener(move |this, _, _, cx| {
                                                    this.live_bots.inspect_work_session_id =
                                                        Some(sid.clone());
                                                    this.live_bots.clear_history_view();
                                                    cx.notify();
                                                }),
                                            ),
                                        )
                                    })
                                    .child(
                                        action_btn(
                                            ("live-bot-work-arch-restore", idx),
                                            Some("ArrowReloadHorizontalIcon"),
                                            t.tr("Restore", "恢复"),
                                            false,
                                            t,
                                        )
                                        .when(busy, |b| b.opacity(0.55))
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                if !busy {
                                                    this.unarchive_live_bot_requests(
                                                        bid_rest_one.clone(),
                                                        vec![rid_rest_one.clone()],
                                                        cx,
                                                    );
                                                }
                                            }),
                                        ),
                                    )
                                    .when(req.can_delete, |el| {
                                        el.child(
                                            action_btn(
                                                ("live-bot-work-arch-del", idx),
                                                Some("Delete02Icon"),
                                                t.tr("Delete", "删除"),
                                                false,
                                                t,
                                            )
                                            .text_color(t.c("danger"))
                                            .when(busy, |b| b.opacity(0.55))
                                            .on_click(
                                                cx.listener(move |this, _, _, cx| {
                                                    if !busy {
                                                        this.work_begin_bulk_delete(
                                                            &bid_del_one,
                                                            WorkSubView::Archived,
                                                            vec![(
                                                                rid_del_one.clone(),
                                                                title_del_one.clone(),
                                                            )],
                                                            cx,
                                                        );
                                                    }
                                                }),
                                            ),
                                        )
                                    }),
                            ),
                    )
                    .child(badges)
                    .when_some(req.summary.as_deref(), |el, sum| {
                        el.child(
                            div()
                                .whitespace_normal()
                                .text_size(px(12.0))
                                .text_color(t.c("text-secondary"))
                                .child(sum.to_owned()),
                        )
                    }),
            );
        }

        wrap
    }

    /// Renders the upstream-aligned `BotWorkRecord` historical work overview (grouped by day,
    /// source & result filters, search, fold >8/day, and batch delete of ended records).
    pub(super) fn render_work_record_view(
        &self,
        bot: &LiveBot,
        all_requests: &[WorkRichRequest],
        ui: &WorkUiState,
        search_query: &str,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let source_filter = self.live_bots.work_source_filter;
        let filtered: Vec<&WorkRichRequest> = all_requests
            .iter()
            .filter(|r| {
                ui.record_result.matches(r) && matches_work_search(r, source_filter, search_query)
            })
            .collect();

        let deletable_visible: Vec<(String, String)> = filtered
            .iter()
            .filter(|r| r.can_delete)
            .map(|r| (r.id.clone(), r.title.clone()))
            .collect();
        let active_selected: Vec<(String, String)> = deletable_visible
            .iter()
            .filter(|(id, _)| ui.selected_record.contains(id.as_str()))
            .cloned()
            .collect();
        let selecting =
            (ui.record_selecting && !deletable_visible.is_empty()) || !active_selected.is_empty();
        let all_selected =
            !deletable_visible.is_empty() && active_selected.len() == deletable_visible.len();

        let mut res_chips = row().flex_wrap().gap(px(5.0));
        for (ri, res) in WorkRecordResult::ALL.into_iter().enumerate() {
            let bid = bot.id.clone();
            res_chips = res_chips.child(
                chip_btn(
                    ("live-bot-record-res", ri),
                    res.label(t),
                    ui.record_result == res,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.update_work_ui(&bid, cx, |st| {
                        st.record_result = res;
                    });
                })),
            );
        }

        let bid_toggle_sel = bot.id.clone();
        let toolbar = row()
            .w_full()
            .flex_wrap()
            .justify_between()
            .gap(px(8.0))
            .child(res_chips)
            .child(
                row()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(if t.zh {
                                format!("历史总览 · {} 条", filtered.len())
                            } else {
                                format!("Work record · {} items", filtered.len())
                            }),
                    )
                    .when(!deletable_visible.is_empty(), |el| {
                        el.child(
                            action_btn(
                                "live-bot-record-select-mode",
                                None,
                                if selecting {
                                    t.tr("Cancel select", "退出多选")
                                } else {
                                    t.tr("Select", "多选删除")
                                },
                                selecting,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.update_work_ui(&bid_toggle_sel, cx, |st| {
                                        if selecting {
                                            st.record_selecting = false;
                                            st.selected_record.clear();
                                        } else {
                                            st.record_selecting = true;
                                        }
                                    });
                                },
                            )),
                        )
                    }),
            );

        let mut wrap = col().w_full().gap(px(10.0)).child(toolbar);

        if !active_selected.is_empty() {
            let bid_all = bot.id.clone();
            let bid_clr = bot.id.clone();
            let bid_del = bot.id.clone();
            let all_ids: Vec<String> = deletable_visible.iter().map(|(id, _)| id.clone()).collect();
            let del_targets = active_selected.clone();
            wrap = wrap.child(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .px(px(12.0))
                    .py(px(8.0))
                    .rounded(px(9.0))
                    .border_1()
                    .border_color(t.c("border-strong"))
                    .bg(t.c("bg-surface"))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(if t.zh {
                                format!("已选 {} 条可删除记录", active_selected.len())
                            } else {
                                format!("{} selected", active_selected.len())
                            }),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(6.0))
                            .when(!all_selected, |el| {
                                el.child(
                                    action_btn(
                                        "live-bot-record-sel-all",
                                        None,
                                        t.tr("Select all ended", "全选已结束"),
                                        false,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.update_work_ui(&bid_all, cx, |st| {
                                                for id in &all_ids {
                                                    st.selected_record.insert(id.clone());
                                                }
                                            });
                                        },
                                    )),
                                )
                            })
                            .child(
                                action_btn(
                                    "live-bot-record-del-sel",
                                    Some("Delete02Icon"),
                                    t.tr("Delete selected", "永久删除所选"),
                                    true,
                                    t,
                                )
                                .bg(t.c("danger"))
                                .when(busy, |b| b.opacity(0.55))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        if !busy {
                                            this.work_begin_bulk_delete(
                                                &bid_del,
                                                WorkSubView::Record,
                                                del_targets.clone(),
                                                cx,
                                            );
                                        }
                                    },
                                )),
                            )
                            .child(
                                action_btn(
                                    "live-bot-record-sel-clear",
                                    Some("Cancel01Icon"),
                                    t.tr("Clear", "清空"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.update_work_ui(&bid_clr, cx, |st| {
                                            st.record_selecting = false;
                                            st.selected_record.clear();
                                        });
                                    },
                                )),
                            ),
                    ),
            );
        }

        let days = group_work_record_by_day(&filtered);
        if days.is_empty() {
            return wrap.child(empty_card(
                "Clock01Icon",
                t.tr("No matching work records", "没有匹配的历史工作记录"),
                t.tr(
                    "Adjust the search query or filters to inspect earlier Bot jobs.",
                    "调整搜索关键词或来源/结果筛选条件以查看历史工作。",
                ),
                t,
            ));
        }

        let now_day = current_utc_day_key();
        let mut row_idx = 0usize;
        for (di, day) in days.into_iter().enumerate() {
            let day_key = day.day_key;
            let day_title = format_day_heading(day_key, now_day, t);
            let total_in_day = day.requests.len();
            let expanded = ui.expanded_days.contains(&day_key);
            let shown_len = if expanded {
                total_in_day
            } else {
                total_in_day.min(RECORD_DAY_FOLD_LIMIT)
            };
            let rest = total_in_day.saturating_sub(shown_len);
            let deletable_in_day: Vec<String> = day
                .requests
                .iter()
                .filter(|r| r.can_delete)
                .map(|r| r.id.clone())
                .collect();
            let all_day_sel = !deletable_in_day.is_empty()
                && deletable_in_day
                    .iter()
                    .all(|id| ui.selected_record.contains(id.as_str()));

            let facts: SharedString = match bot.limits.max_daily {
                Some(max_daily) if t.zh => format!("{total_in_day} / {max_daily} 件").into(),
                Some(max_daily) => format!("{total_in_day} / {max_daily} jobs").into(),
                None if t.zh => format!("{total_in_day} 件").into(),
                None => format!("{total_in_day} jobs").into(),
            };

            let bid_day_chk = bot.id.clone();
            let day_del_ids = deletable_in_day.clone();
            let mut day_card = surface_card(t).p(px(12.0)).gap(px(8.0)).child(
                row().flex_wrap().justify_between().gap(px(8.0)).child(
                    row()
                        .gap(px(8.0))
                        .when(selecting && !deletable_in_day.is_empty(), |el| {
                            el.child(
                                div()
                                    .id(("live-bot-rec-day-chk", di))
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.update_work_ui(&bid_day_chk, cx, |st| {
                                            if all_day_sel {
                                                for id in &day_del_ids {
                                                    st.selected_record.remove(id);
                                                }
                                            } else {
                                                for id in &day_del_ids {
                                                    st.selected_record.insert(id.clone());
                                                }
                                            }
                                        });
                                    }))
                                    .child(kettu_checkbox(all_day_sel, t)),
                            )
                        })
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("text-primary"))
                                .child(day_title),
                        )
                        .child(pill_badge(facts, t.c("bg-subtle"), t.c("text-secondary"))),
                ),
            );

            for req in day.requests.into_iter().take(shown_len) {
                let idx = row_idx;
                row_idx += 1;
                let checked = ui.selected_record.contains(&req.id);
                let bid_chk = bot.id.clone();
                let rid_chk = req.id.clone();
                let bid_del = bot.id.clone();
                let rid_del = req.id.clone();
                let title_del = req.title.clone();
                let sid_open = req
                    .session_id
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let sid_view = sid_open.clone();
                let is_inspected =
                    sid_view.is_some() && self.live_bots.inspect_work_session_id == sid_view;
                let (st_bg, st_fg) = request_status_colors(&req.status, t);

                let mut pills = row()
                    .flex_wrap()
                    .gap(px(5.0))
                    .child(pill_badge(
                        request_status_label(&req.status, t),
                        st_bg,
                        st_fg,
                    ))
                    .child(pill_badge(
                        request_source_label(&req.source_kind, t),
                        t.c("bg-subtle"),
                        t.c("text-secondary"),
                    ));
                if req.archived {
                    pills = pills.child(pill_badge(
                        t.tr("Archived", "已归档"),
                        t.c("bg-subtle"),
                        t.c("text-tertiary"),
                    ));
                }
                if !req.project_name.is_empty() {
                    pills = pills.child(pill_badge(
                        req.project_name.clone(),
                        t.c("bg-subtle"),
                        t.c("text-secondary"),
                    ));
                }
                if let Some(delivery) = req.delivery.as_ref() {
                    pills = pills.child(pill_badge(
                        delivery_outcome_label(&delivery.outcome_kind, delivery.pr_number, t),
                        t.c("bg-subtle"),
                        t.c("text-secondary"),
                    ));
                }

                day_card = day_card.child(
                    col()
                        .w_full()
                        .p(px(10.0))
                        .gap(px(6.0))
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(if checked {
                            t.c("border-strong")
                        } else {
                            t.c("border-subtle")
                        })
                        .bg(t.c("bg-app"))
                        .child(
                            row()
                                .flex_wrap()
                                .justify_between()
                                .gap(px(8.0))
                                .child(
                                    row()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(7.0))
                                        .when(selecting && req.can_delete, |el| {
                                            el.child(
                                                div()
                                                    .id(("live-bot-rec-chk", idx))
                                                    .cursor_pointer()
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.update_work_ui(&bid_chk, cx, |st| {
                                                            if !st.selected_record.remove(&rid_chk)
                                                            {
                                                                st.selected_record
                                                                    .insert(rid_chk.clone());
                                                            }
                                                        });
                                                    }))
                                                    .child(kettu_checkbox(checked, t)),
                                            )
                                        })
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(12.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("text-primary"))
                                                .child(req.title.clone()),
                                        ),
                                )
                                .child(
                                    row()
                                        .flex_wrap()
                                        .gap(px(5.0))
                                        .when_some(sid_open, |el, sid| {
                                            el.child(
                                                action_btn(
                                                    ("live-bot-rec-open", idx),
                                                    Some("ArrowUpRight01Icon"),
                                                    t.tr("Open", "打开"),
                                                    false,
                                                    t,
                                                )
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.open_live_bot_session_in_thread(
                                                            &sid, window, cx,
                                                        );
                                                    },
                                                )),
                                            )
                                        })
                                        .when_some(sid_view, |el, sid| {
                                            el.child(
                                                action_btn(
                                                    ("live-bot-rec-view", idx),
                                                    Some("Message01Icon"),
                                                    if is_inspected {
                                                        t.tr("Viewing", "查看中")
                                                    } else {
                                                        t.tr("View", "查看记录")
                                                    },
                                                    is_inspected,
                                                    t,
                                                )
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.live_bots.inspect_work_session_id =
                                                        Some(sid.clone());
                                                    this.live_bots.clear_history_view();
                                                    cx.notify();
                                                })),
                                            )
                                        })
                                        .when(!selecting && req.can_delete, |el| {
                                            el.child(
                                                action_btn(
                                                    ("live-bot-rec-del", idx),
                                                    Some("Delete02Icon"),
                                                    t.tr("Delete", "删除"),
                                                    false,
                                                    t,
                                                )
                                                .text_color(t.c("danger"))
                                                .when(busy, |b| b.opacity(0.55))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if !busy {
                                                        this.work_begin_bulk_delete(
                                                            &bid_del,
                                                            WorkSubView::Record,
                                                            vec![(
                                                                rid_del.clone(),
                                                                title_del.clone(),
                                                            )],
                                                            cx,
                                                        );
                                                    }
                                                })),
                                            )
                                        }),
                                ),
                        )
                        .child(pills)
                        .when_some(req.error_kind.as_deref(), |el, err_kind| {
                            el.child(
                                row()
                                    .gap(px(5.0))
                                    .text_size(px(11.5))
                                    .text_color(t.c("danger"))
                                    .child(icon("Alert02Icon", 12.5, t.c("danger")))
                                    .child(request_error_kind_label(err_kind, t)),
                            )
                        }),
                );
            }

            if rest > 0 {
                let bid_more = bot.id.clone();
                day_card = day_card.child(
                    action_btn(
                        ("live-bot-rec-more-day", di),
                        Some("ArrowDown01Icon"),
                        if t.zh {
                            format!("展开另外 {rest} 条")
                        } else {
                            format!("Show {rest} more")
                        },
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.update_work_ui(&bid_more, cx, |st| {
                            st.expanded_days.insert(day_key);
                        });
                    })),
                );
            }

            wrap = wrap.child(day_card);
        }

        wrap
    }
}
