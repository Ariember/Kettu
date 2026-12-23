//! Plan limit reset credits row and explicit confirmation card (`agents.spendReset`),
//! aligned with upstream `SpendResetDialog` (irreversible spend warning, credit selection,
//! and single idempotent `requestId` per confirmation opening).
use super::*;
use crate::settings_live::LiveAgentPanel;

fn format_credit_expiry(until: Option<i64>, t: Theme) -> String {
    match until {
        None => t.tr("Never expires", "永不过期").to_owned(),
        Some(ts) => {
            if let Some(rel) = super::format_reset_time(ts, t) {
                rel
            } else if t.zh {
                "即将到期".to_owned()
            } else {
                "Expires soon".to_owned()
            }
        }
    }
}

pub(super) fn render(
    this: &Workbench,
    agent: &AgentViewItem,
    panel: &LiveAgentPanel,
    flashed: super::super::controls::RowState<'_>,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    let t = this.theme;
    let resets = panel.resets.as_ref();
    let has_resets = resets.is_some_and(|r| r.count > 0);
    let resets_err = panel.resets_error.as_deref();
    if !has_resets && resets_err.is_none() {
        return None;
    }

    let mut out = col().mt(px(8.)).gap(px(8.));
    if let Some(resets) = resets
        && resets.count > 0
    {
        let count_label = if t.zh {
            format!("{} 次可用重置额度", resets.count)
        } else if resets.count == 1 {
            "1 reset credit available".to_owned()
        } else {
            format!("{} reset credits available", resets.count)
        };
        let credits = resets.each.clone().unwrap_or_default();
        let can_spend = !credits.is_empty();
        let agent_id = agent.id.clone();
        let account_label = agent
            .account_email
            .clone()
            .unwrap_or_else(|| agent.name.clone());
        let trigger: AnyElement = if can_spend {
            secondary_btn(
                t,
                "btn-open-spend-reset",
                t.tr("Use reset", "使用重置额度"),
                None,
                cx,
                move |this, _, cx| {
                    this.live_settings.agents_extra.controls.begin_spend_reset(
                        agent_id.clone(),
                        account_label.clone(),
                        credits.clone(),
                    );
                    cx.notify();
                },
            )
            .into_any_element()
        } else {
            status_pill(t, PillTone::Neutral, &count_label).into_any_element()
        };
        out = out.child(card(t, false).child(setting_row(
            t,
            "agent-detail-reset-credits",
            flashed,
            true,
            t.tr("Reset credits", "限额重置额度"),
            Some(&count_label),
            trigger,
        )));
    }

    if let Some(dialog) = &this.live_settings.agents_extra.controls.spend_reset
        && dialog.agent_id == agent.id
    {
        let body_text = if t.zh {
            format!(
                "立即为 {} 重置套餐限额窗口。消耗一次重置额度后无法撤销。",
                dialog.account_label
            )
        } else {
            format!(
                "Restart limit windows for {} right now. Spending a reset credit cannot be undone.",
                dialog.account_label
            )
        };
        let mut confirm_card = card(t, false)
            .p(px(14.))
            .gap(px(10.))
            .border_color(t.c("warning"))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(t.ui + 0.5))
                    .text_color(t.c("shell-strong"))
                    .child(t.tr("Use a reset credit?", "使用一次重置额度？")),
            )
            .child(
                div()
                    .text_size(px(t.ui - 0.5))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(body_text)),
            );

        if dialog.credits.len() > 1 {
            let mut choices = col().gap(px(6.));
            for (idx, credit) in dialog.credits.iter().enumerate() {
                let picked = dialog.selected_credit_id == credit.id;
                let credit_id = credit.id.clone();
                let mut label = format_credit_expiry(credit.until, t);
                if idx == 0 && credit.until.is_some() {
                    label.push_str(if t.zh {
                        " · 最早到期"
                    } else {
                        " · Soonest"
                    });
                }
                choices = choices.child(
                    row()
                        .id(("spend-reset-credit", idx))
                        .role(gpui::Role::Button)
                        .aria_selected(picked)
                        .cursor_pointer()
                        .px(px(10.))
                        .py(px(7.))
                        .gap(px(8.))
                        .rounded(px(7.))
                        .bg(if picked {
                            t.c("shell-hover")
                        } else {
                            t.c("bg-app")
                        })
                        .border_1()
                        .border_color(if picked {
                            t.c("control-on")
                        } else {
                            t.c("border-subtle")
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(d) = this
                                .live_settings
                                .agents_extra
                                .controls
                                .spend_reset
                                .as_mut()
                                && !d.busy
                            {
                                d.selected_credit_id = credit_id.clone();
                                cx.notify();
                            }
                        }))
                        .child(
                            div()
                                .text_size(px(t.ui - 0.5))
                                .text_color(t.c("shell-ink"))
                                .child(SharedString::from(label)),
                        ),
                );
            }
            confirm_card = confirm_card.child(choices);
        } else if let Some(only) = dialog.credits.first() {
            confirm_card = confirm_card.child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-faint"))
                    .child(SharedString::from(format_credit_expiry(only.until, t))),
            );
        }

        if let Some(err) = &dialog.error {
            confirm_card = confirm_card.child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("danger"))
                    .child(SharedString::from(err.clone())),
            );
        }

        let busy = dialog.busy;
        confirm_card = confirm_card.child(
            row()
                .gap(px(8.))
                .justify_end()
                .child(
                    secondary_btn(
                        t,
                        "btn-cancel-spend-reset",
                        t.tr("Cancel", "取消"),
                        None,
                        cx,
                        move |this, _, cx| {
                            if !busy {
                                this.live_settings.agents_extra.controls.spend_reset = None;
                                cx.notify();
                            }
                        },
                    )
                    .when(busy, |el| el.opacity(0.5)),
                )
                .child(
                    primary_btn(
                        t,
                        "btn-confirm-spend-reset",
                        if busy {
                            t.tr("Using…", "正在使用…")
                        } else {
                            t.tr("Use reset credit", "确认使用")
                        },
                        None,
                        cx,
                        move |this, _, cx| {
                            if !busy {
                                this.confirm_live_spend_reset(cx);
                            }
                        },
                    )
                    .when(busy, |el| el.opacity(0.5)),
                ),
        );
        out = out.child(confirm_card);
    }

    if let Some(reason) = resets_err {
        let msg = match reason {
            "sign-in-expired" => t.tr(
                "Sign in again to read reset credits.",
                "登录已过期，请重新登录后读取重置额度。",
            ),
            "details" => t.tr(
                "Couldn’t read when the resets run out.",
                "无法读取重置额度的到期时间。",
            ),
            _ => t.tr(
                "Couldn’t read reset credits from the last check.",
                "上次检查未能读取重置额度。",
            ),
        };
        out = out.child(
            div()
                .px(px(2.))
                .text_size(px(t.ui - 1.))
                .text_color(t.c("shell-muted"))
                .child(msg),
        );
    }

    Some(out)
}
