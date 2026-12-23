//! Delivery card wrapper (reusing `Workbench::render_bot_space_delivery_card` directly, plus
//! `Open PR` link), fallback Move-to-computer host picker, and upstream-aligned cleanup &
//! bulk-delete confirmation cards for the Bot `Work` tab.

use gpui::{Context, Div, FontWeight, SharedString, div, prelude::*, px};

use crate::{
    Workbench,
    pages::kit::{action_btn, pill_badge},
    ui::{col, icon, row},
};

use super::model::{
    BulkDeleteConfirmState, CleanupConfirmState, WorkDeliveryInfo, WorkHostTarget, WorkRichRequest,
    WorkSubView, delivery_outcome_label, safe_external_http_url,
};

impl Workbench {
    /// Renders the delivery card for `req` by reusing `Workbench::render_bot_space_delivery_card`
    /// directly so Merge / Push & PR / Discard / Hold / Continue share one implementation, and
    /// appends an `Open PR` button whenever a PR number or validated PR URL is available.
    pub(super) fn render_work_delivery_section(
        &self,
        req: &WorkRichRequest,
        delivery: &WorkDeliveryInfo,
        idx: usize,
        id_prefix: &'static str,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let safe_pr_url = delivery
            .pr_url
            .as_deref()
            .and_then(safe_external_http_url)
            .map(str::to_owned);
        let can_open_pr = safe_pr_url.is_some()
            || (delivery.pr_number.is_some()
                && req.session_id.as_deref().is_some_and(|s| !s.is_empty()));

        let open_pr_btn = can_open_pr.then(|| {
            let pr_label: SharedString = match delivery.pr_number {
                Some(n) if t.zh => format!("打开 PR #{n}").into(),
                Some(n) => format!("Open PR #{n}").into(),
                None => t.tr("Open PR", "打开 PR").into(),
            };
            let url_clone = safe_pr_url.clone();
            let sid_clone = req.session_id.clone();
            action_btn(
                (
                    SharedString::from(format!("{id_prefix}-deliv-open-pr")),
                    idx,
                ),
                Some("GitPullRequestIcon"),
                pr_label,
                false,
                t,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.work_open_pr_or_session(
                    url_clone.as_deref(),
                    sid_clone.as_deref(),
                    window,
                    cx,
                );
            }))
        });

        if let Some(space_card) = self.render_bot_space_delivery_card(&req.bot_id, &req.id, cx) {
            return match open_pr_btn {
                Some(btn) => col()
                    .w_full()
                    .gap(px(6.0))
                    .child(space_card)
                    .child(row().flex_wrap().gap(px(6.0)).child(btn)),
                None => space_card,
            };
        }

        // Compact fallback summary when a request with delivery info is not in `space.tasks`.
        let outcome = delivery_outcome_label(&delivery.outcome_kind, delivery.pr_number, t);
        let (out_bg, out_fg) = if delivery.needs_choice || delivery.outcome_kind == "stuck" {
            (t.c("warning-tint"), t.c("warning"))
        } else if delivery.outcome_kind == "merged" {
            (t.c("success-tint"), t.c("success"))
        } else {
            (t.c("bg-subtle"), t.c("text-secondary"))
        };
        col()
            .w_full()
            .p(px(10.0))
            .gap(px(6.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(if delivery.needs_choice {
                t.c("warning")
            } else {
                t.c("border-subtle")
            })
            .bg(t.c("bg-app"))
            .when(!delivery.summary.is_empty(), |el| {
                el.child(
                    div()
                        .whitespace_normal()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(delivery.summary.clone()),
                )
            })
            .child(
                row()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(pill_badge(outcome, out_bg, out_fg))
                    .when_some(open_pr_btn, |el, btn| el.child(btn)),
            )
    }

    /// Renders an inline computer target selector for a `waiting_host` request (`space.moveRequest`)
    /// when `render_bot_space_request_extra_actions` is not yet hydrated for this request.
    pub(super) fn render_work_move_host_picker(
        &self,
        req: &WorkRichRequest,
        targets: &[WorkHostTarget],
        idx: usize,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let bot_id = req.bot_id.as_str();
        let t = self.theme;
        let online_targets: Vec<&WorkHostTarget> = targets
            .iter()
            .filter(|target| target.online && target.host_id != req.target_host_id)
            .collect();
        let bid_close = bot_id.to_owned();

        let mut list = row().flex_wrap().gap(px(6.0));
        if online_targets.is_empty() {
            list = list.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "No other online computer is available for this Bot.",
                        "当前没有其他在线电脑可接手此任务。",
                    )),
            );
        } else {
            for (ti, target) in online_targets.into_iter().enumerate() {
                let bot = bot_id.to_owned();
                let rid = req.id.clone();
                let target_host = target.host_id.clone();
                let label: SharedString = if target.self_host {
                    if t.zh {
                        format!("{}（本机）", target.name).into()
                    } else {
                        format!("{} (This computer)", target.name).into()
                    }
                } else {
                    target.name.clone().into()
                };
                list = list.child(
                    action_btn(
                        ("live-bot-work-move-target", idx * 16 + ti),
                        Some("ComputerIcon"),
                        label,
                        false,
                        t,
                    )
                    .when(busy, |el| el.opacity(0.55))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !busy {
                            this.work_send_move_request(&bot, rid.clone(), target_host.clone(), cx);
                        }
                    })),
                );
            }
        }

        col()
            .w_full()
            .p(px(10.0))
            .gap(px(6.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(t.c("border-default"))
            .bg(t.c("bg-app"))
            .child(
                row()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        row()
                            .gap(px(6.0))
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-secondary"))
                            .child(icon(
                                "ArrowDataTransferHorizontalIcon",
                                13.0,
                                t.c("text-secondary"),
                            ))
                            .child(t.tr("Move to another computer", "换到其他电脑执行")),
                    )
                    .child(
                        action_btn(
                            ("live-bot-work-move-close", idx),
                            Some("Cancel01Icon"),
                            t.tr("Close", "收起"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.update_work_ui(&bid_close, cx, |st| {
                                st.move_picker_req_id = None;
                            });
                        })),
                    ),
            )
            .child(list)
    }

    /// Renders an upstream-aligned inline confirmation card before fallback `space.cleanupRequests`
    /// removes an undelivered worktree or stops active work.
    pub(super) fn render_work_cleanup_confirm(
        &self,
        confirm: &CleanupConfirmState,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let bid_cancel = confirm.bot_id.clone();
        let bid_ok = confirm.bot_id.clone();
        let detail: SharedString = if confirm.has_undelivered_worktree {
            match confirm.branch.as_deref() {
                Some(branch) if t.zh => format!(
                    "将停止残余会话、删除未交付的工作树「{branch}」，并将「{}」清理出清单（工作记录仍保留）。",
                    confirm.title
                )
                .into(),
                Some(branch) => format!(
                    "Stops any residual session, removes the undelivered worktree \"{branch}\", and clears \"{}\" from the list (kept in work record).",
                    confirm.title
                )
                .into(),
                None => t
                    .tr(
                        "Stops any residual session, removes the undelivered worktree, and clears this task from the list.",
                        "将停止残余会话、删除未交付工作树，并将此任务清理出清单。",
                    )
                    .into(),
            }
        } else {
            t.tr(
                "Stops active execution, cancels pending approvals, and clears this task from the list.",
                "将立即停止运行、取消待批请求，并将此任务清理出清单。",
            )
            .into()
        };

        col()
            .w_full()
            .p(px(12.0))
            .gap(px(8.0))
            .rounded(px(9.0))
            .border_1()
            .border_color(t.c("danger-border"))
            .bg(t.c("danger-tint"))
            .child(
                row()
                    .gap(px(6.0))
                    .child(icon("Alert02Icon", 14.0, t.c("danger")))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("danger"))
                            .child(t.tr("Stop and clean up task?", "确认停止并清理此任务？")),
                    ),
            )
            .child(
                div()
                    .whitespace_normal()
                    .text_size(px(11.5))
                    .line_height(px(17.0))
                    .text_color(t.c("text-secondary"))
                    .child(detail),
            )
            .child(
                row()
                    .justify_end()
                    .gap(px(6.0))
                    .child(
                        action_btn(
                            "live-bot-work-cleanup-cancel",
                            None,
                            t.tr("Cancel", "取消"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.update_work_ui(&bid_cancel, cx, |st| {
                                st.confirm_cleanup = None;
                            });
                        })),
                    )
                    .child(
                        action_btn(
                            "live-bot-work-cleanup-confirm",
                            Some("Delete02Icon"),
                            t.tr("Stop & clean up", "确认停止并清理"),
                            true,
                            t,
                        )
                        .bg(t.c("danger"))
                        .when(busy, |el| el.opacity(0.55))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !busy {
                                this.work_confirm_cleanup(&bid_ok, cx);
                            }
                        })),
                    ),
            )
    }

    /// Renders an upstream-aligned permanent delete confirmation card for batch or single deletion
    /// from the `Archived` or `Work record` sub-views.
    pub(super) fn render_work_bulk_delete_confirm(
        &self,
        confirm: &BulkDeleteConfirmState,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let count = confirm.items.len();
        let bid_cancel = confirm.bot_id.clone();
        let bid_ok = confirm.bot_id.clone();
        let title: SharedString = if count == 1 {
            let name = confirm
                .items
                .first()
                .map(|(_, title)| title.as_str())
                .unwrap_or("");
            if t.zh {
                format!("永久删除工作记录「{name}」？").into()
            } else {
                format!("Permanently delete \"{name}\"?").into()
            }
        } else if t.zh {
            format!("永久删除 {count} 条工作记录？").into()
        } else {
            format!("Permanently delete {count} work records?").into()
        };
        let scope_hint = match confirm.from_view {
            WorkSubView::Archived => t.tr(
                "These archived records and their linked work sessions will be deleted permanently.",
                "这些已归档记录及其关联的工作会话会一起永久删除，无法找回。",
            ),
            WorkSubView::Record | WorkSubView::Tasks => t.tr(
                "These finished records and their linked work sessions will be deleted permanently.",
                "这些已结束的工作记录及其关联工作会话会一起永久删除，无法找回。",
            ),
        };

        let mut card = col()
            .w_full()
            .p(px(12.0))
            .gap(px(8.0))
            .rounded(px(9.0))
            .border_1()
            .border_color(t.c("danger-border"))
            .bg(t.c("danger-tint"))
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("danger"))
                    .child(title),
            )
            .child(
                div()
                    .whitespace_normal()
                    .text_size(px(11.5))
                    .text_color(t.c("text-secondary"))
                    .child(scope_hint),
            );

        if count > 1 {
            let mut list = col()
                .gap(px(3.0))
                .p(px(8.0))
                .rounded(px(7.0))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-subtle"));
            for (_, item_title) in confirm.items.iter().take(6) {
                list = list.child(
                    div()
                        .truncate()
                        .text_size(px(11.5))
                        .text_color(t.c("text-primary"))
                        .child(item_title.clone()),
                );
            }
            if count > 6 {
                let extra = count - 6;
                list = list.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(t.c("text-tertiary"))
                        .child(if t.zh {
                            format!("以及另外 {extra} 条记录")
                        } else {
                            format!("and {extra} more")
                        }),
                );
            }
            card = card.child(list);
        }

        card.child(
            row()
                .justify_end()
                .gap(px(6.0))
                .child(
                    action_btn(
                        "live-bot-work-bdel-cancel",
                        None,
                        t.tr("Cancel", "取消"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.update_work_ui(&bid_cancel, cx, |st| {
                            st.confirm_bulk_delete = None;
                        });
                    })),
                )
                .child(
                    action_btn(
                        "live-bot-work-bdel-confirm",
                        Some("Delete02Icon"),
                        if t.zh {
                            format!("永久删除 ({count})")
                        } else {
                            format!("Delete ({count})")
                        },
                        true,
                        t,
                    )
                    .bg(t.c("danger"))
                    .when(busy, |el| el.opacity(0.55))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !busy {
                            this.work_confirm_bulk_delete(&bid_ok, cx);
                        }
                    })),
                ),
        )
    }
}
