use gpui::{
    BoxShadow, Context, Div, FontWeight, InteractiveElement as _, MouseButton, ParentElement as _,
    Role, StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _, px,
};

use crate::{
    Workbench,
    ui::{Theme, col, icon, row},
};

use super::{
    Review, ReviewAction, ReviewActionStyle, ReviewDecision, ReviewDecisionRequest, ReviewKind,
    ReviewRisk, ReviewStatus, ReviewUnsupported, State,
};

pub(crate) struct RenderOpts<'a> {
    pub session_ix: usize,
    pub msg_ix: usize,
    pub focused: bool,
    pub width: f32,
    pub t: Theme,
    pub code_family: &'static str,
    pub anchor: Option<&'a str>,
    pub live_ready: bool,
}

fn kind_icon(kind: ReviewKind) -> &'static str {
    match kind {
        ReviewKind::SettingsChange => "Settings02Icon",
        ReviewKind::Memory => "AiBrain01Icon",
        ReviewKind::RoutineChange => "TimeScheduleIcon",
        ReviewKind::BotChange
        | ReviewKind::BotTargetAccess
        | ReviewKind::BotSshAccess
        | ReviewKind::BotChannelReply
        | ReviewKind::BotDelivery
        | ReviewKind::BotWorkRequest
        | ReviewKind::BotHandoff
        | ReviewKind::BotDispatch
        | ReviewKind::BotEvent => "BotIcon",
        ReviewKind::ProjectMcp | ReviewKind::McpChange | ReviewKind::ProjectHooks => {
            "PlugSocketIcon"
        }
        ReviewKind::ExtensionChange | ReviewKind::MarketPublish => "PackageIcon",
        ReviewKind::Artifact => "Layers01Icon",
        ReviewKind::Git => "GitBranchIcon",
        ReviewKind::SshAccess
        | ReviewKind::SshExec
        | ReviewKind::SshAlert
        | ReviewKind::PluginDenial => "Shield01Icon",
        ReviewKind::Takeover | ReviewKind::TaskDelivery | ReviewKind::RemoteDelegation => {
            "SparklesIcon"
        }
        ReviewKind::Unknown => "InformationCircleIcon",
    }
}

fn kind_label(kind: ReviewKind, t: Theme) -> &'static str {
    match kind {
        ReviewKind::SettingsChange => t.tr("Settings", "设置变更"),
        ReviewKind::Memory => t.tr("Memory", "记忆"),
        ReviewKind::RoutineChange => t.tr("Routine", "自动化"),
        ReviewKind::BotChange => t.tr("Bot", "机器人变更"),
        ReviewKind::ProjectMcp => t.tr("Project config", "项目配置"),
        ReviewKind::McpChange => t.tr("MCP", "MCP 服务"),
        ReviewKind::ExtensionChange => t.tr("Extension", "扩展变更"),
        ReviewKind::Artifact => t.tr("Artifact", "产物"),
        ReviewKind::ProjectHooks => t.tr("Project hooks", "项目钩子"),
        ReviewKind::BotTargetAccess => t.tr("Bot access", "机器人权限"),
        ReviewKind::BotSshAccess => t.tr("Bot SSH", "机器人 SSH"),
        ReviewKind::SshAccess => t.tr("SSH access", "SSH 租约"),
        ReviewKind::SshExec => t.tr("SSH command", "SSH 命令"),
        ReviewKind::SshAlert => t.tr("SSH alert", "SSH 警报"),
        ReviewKind::MarketPublish => t.tr("Marketplace", "发布审批"),
        ReviewKind::BotChannelReply => t.tr("Channel reply", "渠道回复"),
        ReviewKind::BotDelivery => t.tr("Bot delivery", "机器人交付"),
        ReviewKind::BotWorkRequest => t.tr("Bot request", "工作审批"),
        ReviewKind::Git => t.tr("Git", "Git 里程碑"),
        ReviewKind::Takeover => t.tr("Handover", "交接"),
        ReviewKind::TaskDelivery => t.tr("Task", "任务交付"),
        ReviewKind::BotHandoff => t.tr("Handoff", "机器人交接"),
        ReviewKind::BotDispatch => t.tr("Dispatch", "派发记录"),
        ReviewKind::BotEvent => t.tr("Bot event", "机器人事件"),
        ReviewKind::RemoteDelegation => t.tr("Remote", "跨机委托"),
        ReviewKind::PluginDenial => t.tr("Plugin", "插件拦截"),
        ReviewKind::Unknown => t.tr("Review", "审批记录"),
    }
}

fn status_badge(status: ReviewStatus, t: Theme) -> (&'static str, &'static str, &'static str) {
    match status {
        ReviewStatus::Pending => (t.tr("Needs review", "待确认"), "Clock01Icon", "attention"),
        ReviewStatus::Applied => (
            t.tr("Applied", "已应用"),
            "CheckmarkCircle02Icon",
            "success",
        ),
        ReviewStatus::Undone => (
            t.tr("Undone", "已撤销"),
            "ArrowTurnBackwardIcon",
            "thread-muted",
        ),
        ReviewStatus::Declined => (t.tr("Declined", "已拒绝"), "Cancel01Icon", "thread-muted"),
        ReviewStatus::Expired => (t.tr("Expired", "已过期"), "Clock01Icon", "thread-muted"),
        ReviewStatus::Ended => (
            t.tr("Ended", "已结束"),
            "InformationCircleIcon",
            "thread-muted",
        ),
        ReviewStatus::Failed => (t.tr("Failed", "失败"), "Alert02Icon", "danger"),
        ReviewStatus::Info | ReviewStatus::Unknown => (
            t.tr("Recorded", "已记录"),
            "InformationCircleIcon",
            "thread-muted",
        ),
    }
}

fn action_label(review: &Review, decision: ReviewDecision, t: Theme) -> &'static str {
    match decision {
        ReviewDecision::Change => t.tr("Change", "应用修改"),
        ReviewDecision::Keep => t.tr("Don't change", "保持不变"),
        ReviewDecision::Remember => match review.op.as_deref() {
            Some("forget") => t.tr("Forget", "确认遗忘"),
            Some("update") => t.tr("Update", "确认更新"),
            _ => t.tr("Remember", "确认记住"),
        },
        ReviewDecision::Skip => t.tr("Skip", "跳过"),
        ReviewDecision::Confirm => match (review.kind, review.op.as_deref()) {
            (ReviewKind::RoutineChange, Some("delete"))
            | (ReviewKind::BotChange, Some("delete")) => t.tr("Delete", "确认删除"),
            (ReviewKind::RoutineChange, Some("run")) => t.tr("Run now", "立即运行"),
            (ReviewKind::ExtensionChange, Some("install")) => t.tr("Install", "确认安装"),
            (ReviewKind::McpChange, Some("add")) => t.tr("Add server", "添加服务"),
            _ => t.tr("Confirm", "确认"),
        },
        ReviewDecision::Decline => t.tr("Decline", "拒绝"),
        ReviewDecision::Use => t.tr("Allow listed", "允许以上项"),
        ReviewDecision::All => t.tr("Allow all", "始终允许此目录"),
        ReviewDecision::Undo => t.tr("Undo", "撤销"),
        ReviewDecision::Open => t.tr("Open artifact", "打开产物"),
    }
}

fn confirm_prompt(review: &Review, decision: ReviewDecision, t: Theme) -> &'static str {
    match decision {
        ReviewDecision::All => t.tr(
            "Confirm allowing all current and future config in this folder?",
            "再次确认：允许此目录当前及后续所有配置？",
        ),
        ReviewDecision::Undo => t.tr("Confirm undoing this change?", "再次确认撤销此项更改？"),
        ReviewDecision::Confirm if review.op.as_deref() == Some("delete") => t.tr(
            "Confirm permanent deletion after reviewing scope above?",
            "已核对上方影响范围，再次确认删除？",
        ),
        ReviewDecision::Remember if review.op.as_deref() == Some("forget") => t.tr(
            "Confirm forgetting this memory entry?",
            "已核对上方内容，再次确认遗忘此条记忆？",
        ),
        _ => t.tr(
            "Reviewed the scope above — confirm applying this action?",
            "已核对上方影响范围，再次确认执行此操作？",
        ),
    }
}

fn unsupported_text(reason: ReviewUnsupported, t: Theme) -> &'static str {
    match reason {
        ReviewUnsupported::IncompleteScope => t.tr(
            "Full scope cannot be shown safely here, so confirmation is disabled. You can decline safely.",
            "无法在此完整展示全部影响范围，已禁止确认操作；可安全拒绝。",
        ),
        ReviewUnsupported::LegacyClosed => t.tr(
            "Legacy project hooks entry (read-only).",
            "旧版项目钩子记录（仅只读展示）。",
        ),
        ReviewUnsupported::UnsupportedKind | ReviewUnsupported::Unknown => t.tr(
            "This operation is not supported for execution in this view.",
            "当前视图暂不支持直接执行此操作。",
        ),
    }
}

fn error_text(code: &str, t: Theme) -> &'static str {
    match code {
        "permission_already_answered" => {
            t.tr("Already answered elsewhere.", "该请求已在别处处理。")
        }
        "conflict" => t.tr(
            "State changed since this card was shown.",
            "卡片状态已变化或已过期，请以最新状态为准。",
        ),
        "not_found" => t.tr(
            "This request or target is no longer available.",
            "该请求或目标已不存在。",
        ),
        "operation_restricted" => t.tr(
            "This action is not allowed in the current state.",
            "当前状态不允许此操作。",
        ),
        "session_busy" => t.tr(
            "Session is busy; try again shortly.",
            "会话正忙，请稍后重试。",
        ),
        "auth_required" => t.tr(
            "Sign-in is required before continuing.",
            "请先完成登录后再试。",
        ),
        _ => t.tr(
            "Request failed. Check connection and retry.",
            "请求失败，请检查连接后重试。",
        ),
    }
}

fn preview_excerpt(preview: &str, expanded: bool) -> (String, bool) {
    let lines: Vec<&str> = preview.lines().collect();
    if expanded || (lines.len() <= 6 && preview.chars().count() <= 360) {
        return (
            preview.to_owned(),
            lines.len() > 6 || preview.chars().count() > 360,
        );
    }
    let taken: String = lines.into_iter().take(6).collect::<Vec<_>>().join("\n");
    let clipped: String = taken.chars().take(360).collect();
    (format!("{clipped}…"), true)
}

fn render_action_button(
    review: &Review,
    action: &ReviewAction,
    opts: &RenderOpts<'_>,
    anchor: Option<String>,
    disabled: bool,
    idx: usize,
    cx: &mut Context<Workbench>,
) -> gpui::Stateful<Div> {
    let t = opts.t;
    let label = action_label(review, action.id, t);
    let (bg, fg, border) = match action.style {
        ReviewActionStyle::Primary => (
            t.c("control-on"),
            t.c("primary-foreground"),
            t.c("control-on"),
        ),
        ReviewActionStyle::Danger => (t.c("danger"), t.c("primary-foreground"), t.c("danger")),
        ReviewActionStyle::Secondary => {
            (t.c("bg-subtle"), t.c("text-primary"), t.c("border-default"))
        }
    };
    let glyph = match action.id {
        ReviewDecision::Undo => Some("ArrowTurnBackwardIcon"),
        ReviewDecision::Open => Some("ArrowUpRight01Icon"),
        ReviewDecision::Keep | ReviewDecision::Skip | ReviewDecision::Decline => {
            Some("Cancel01Icon")
        }
        _ => Some("Tick02Icon"),
    };
    let key = ((opts.session_ix as u64) << 32) | ((opts.msg_ix as u64) << 8) | (idx as u64);
    let session_ix = opts.session_ix;
    let msg_ix = opts.msg_ix;
    let digest = review.digest.clone();
    let decision = action.id;
    let needs_confirm = action.confirm;

    row()
        .id(("rv-act", key))
        .role(Role::Button)
        .aria_label(label)
        .gap(px(5.0))
        .h(px(28.0))
        .px(px(10.0))
        .rounded(px(6.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_size(px(t.ui - 0.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .when(disabled, |d| d.opacity(0.45))
        .when(!disabled, |d| {
            d.cursor_pointer()
                .hover(|s| s.opacity(0.9))
                .when(opts.focused, |b| {
                    b.focusable()
                        .tab_stop(true)
                        .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
                })
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    let Some(anchor) = anchor.clone() else {
                        return;
                    };
                    if needs_confirm {
                        this.arm_review_confirm(session_ix, anchor, digest.clone(), decision, cx);
                    } else {
                        this.send_review_decision(
                            ReviewDecisionRequest {
                                session_ix,
                                msg_ix,
                                anchor,
                                digest: digest.clone(),
                                decision,
                                confirmed: false,
                            },
                            cx,
                        );
                    }
                }))
        })
        .when_some(glyph, |d, g| d.child(icon(g, 13.0, fg)))
        .child(label)
}

pub(crate) fn render_card(
    title: &str,
    review: &Review,
    state: &State,
    opts: RenderOpts<'_>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = opts.t;
    let narrow = opts.width < 460.0;
    let pending = review.status == ReviewStatus::Pending;
    let (badge_text, badge_icon, badge_color_token) = status_badge(review.status, t);
    let badge_color = t.c(badge_color_token);

    let anchor_str = opts.anchor;
    let in_flight =
        anchor_str.is_some_and(|a| state.is_in_flight(opts.session_ix, a, &review.digest));
    let armed = anchor_str.and_then(|a| state.armed_for(opts.session_ix, a, &review.digest));
    let card_error = anchor_str.and_then(|a| state.error_for(opts.session_ix, a, &review.digest));
    let awaiting = anchor_str.and_then(|a| state.awaiting_for(opts.session_ix, a, &review.digest));
    let preview_expanded = anchor_str.is_some_and(|a| state.preview_expanded(opts.session_ix, a));

    let border_color = if pending {
        match review.risk {
            ReviewRisk::High => t.c("danger").opacity(0.45),
            ReviewRisk::Caution => t.c("attention").opacity(0.42),
            _ => t.c("border-default"),
        }
    } else {
        t.c("border-subtle")
    };

    let bg_color = if pending {
        t.c("bg-surface")
    } else {
        t.c("bg-code-block")
    };

    let mut card = col()
        .w_full()
        .min_w_0()
        .rounded(px(10.0))
        .bg(bg_color)
        .border_1()
        .border_color(border_color)
        .px(px(14.0))
        .py(px(12.0))
        .gap(px(8.0))
        .when(pending, |d| {
            d.shadow(vec![
                BoxShadow::new(px(0.0), px(1.0), t.c("border-subtle")).blur_radius(px(4.0)),
            ])
        });

    // Header row: icon + kind chip + title + status badge
    let header = row()
        .w_full()
        .min_w_0()
        .gap(px(8.0))
        .items_center()
        .child(
            div()
                .flex_none()
                .size(px(22.0))
                .rounded(px(6.0))
                .bg(t.c("bg-subtle"))
                .flex()
                .items_center()
                .justify_center()
                .child(icon(
                    kind_icon(review.kind),
                    13.5,
                    if pending {
                        t.c("text-primary")
                    } else {
                        t.c("thread-muted")
                    },
                )),
        )
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(1.0))
                .child(
                    row()
                        .min_w_0()
                        .gap(px(6.0))
                        .items_center()
                        .child(
                            div()
                                .flex_none()
                                .px(px(6.0))
                                .py(px(1.0))
                                .rounded(px(4.0))
                                .bg(t.c("bg-subtle"))
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-secondary"))
                                .child(kind_label(review.kind, t)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(t.ui))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("thread-ink"))
                                .child(title.to_owned()),
                        ),
                )
                .when_some(review.summary.as_ref().filter(|s| !s.is_empty()), |d, s| {
                    d.child(
                        div()
                            .min_w_0()
                            .text_size(px(t.ui - 1.0))
                            .text_color(t.c("thread-muted"))
                            .child(s.clone()),
                    )
                }),
        )
        .child(
            row()
                .flex_none()
                .gap(px(4.0))
                .px(px(7.0))
                .py(px(2.0))
                .rounded(px(999.0))
                .bg(t.c("bg-subtle"))
                .items_center()
                .child(icon(badge_icon, 12.0, badge_color))
                .child(
                    div()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(badge_color)
                        .child(badge_text),
                ),
        );
    card = card.child(header);

    // Warning banner
    if let Some(warning) = review.warning.as_ref().filter(|w| !w.is_empty()) {
        let warn_color = if review.risk == ReviewRisk::High {
            t.c("danger")
        } else {
            t.c("attention")
        };
        card = card.child(
            row()
                .w_full()
                .min_w_0()
                .gap(px(6.0))
                .px(px(10.0))
                .py(px(7.0))
                .rounded(px(6.0))
                .bg(t.c("bg-subtle"))
                .border_l_2()
                .border_color(warn_color)
                .items_start()
                .child(
                    div()
                        .pt(px(1.5))
                        .child(icon("Shield01Icon", 13.5, warn_color)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(t.ui - 1.0))
                        .text_color(t.c("text-primary"))
                        .child(warning.clone()),
                ),
        );
    }

    // Structured impact rows
    if !review.rows.is_empty() {
        let mut rows_box = col()
            .w_full()
            .min_w_0()
            .rounded(px(7.0))
            .bg(if pending {
                t.c("bg-code-block")
            } else {
                t.c("bg-surface")
            })
            .border_1()
            .border_color(t.c("border-subtle"))
            .px(px(10.0))
            .py(px(8.0))
            .gap(px(6.0));

        for r in &review.rows {
            let value_el = if let Some(before) = r.before.as_ref() {
                row()
                    .min_w_0()
                    .flex_wrap()
                    .gap(px(5.0))
                    .items_center()
                    .child(
                        div()
                            .min_w_0()
                            .text_color(t.c("thread-muted"))
                            .child(before.clone()),
                    )
                    .child(div().text_color(t.c("thread-faint")).child("→"))
                    .child(
                        div()
                            .min_w_0()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(r.value.clone()),
                    )
            } else {
                row().min_w_0().child(
                    div()
                        .min_w_0()
                        .text_color(t.c("text-primary"))
                        .when(r.mono, |d| d.font_family(opts.code_family))
                        .child(r.value.clone()),
                )
            };

            let item_row = if narrow {
                col()
                    .w_full()
                    .min_w_0()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("thread-muted"))
                            .child(r.label.clone()),
                    )
                    .child(div().min_w_0().text_size(px(t.ui - 0.5)).child(value_el))
            } else {
                row()
                    .w_full()
                    .min_w_0()
                    .gap(px(10.0))
                    .items_start()
                    .child(
                        div()
                            .w(px(132.0))
                            .flex_none()
                            .text_size(px(t.ui - 1.0))
                            .text_color(t.c("thread-muted"))
                            .child(r.label.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(t.ui - 0.5))
                            .child(value_el),
                    )
            };

            rows_box = rows_box.child(item_row);
            if let Some(row_warn) = r.warning.as_ref() {
                rows_box = rows_box.child(
                    row()
                        .w_full()
                        .min_w_0()
                        .gap(px(5.0))
                        .pl(px(if narrow { 0.0 } else { 142.0 }))
                        .items_center()
                        .child(icon("Alert02Icon", 12.0, t.c("attention")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(t.ui - 1.5))
                                .text_color(t.c("attention"))
                                .child(row_warn.clone()),
                        ),
                );
            }
        }

        card = card.child(rows_box);
    }

    // Optional bounded preview block (memory body / routine prompt / bot role)
    if let Some(preview) = review.preview.as_ref().filter(|p| !p.is_empty()) {
        let (shown_text, collapsible) = preview_excerpt(preview, preview_expanded);
        let toggle_key = ((opts.session_ix as u64) << 32) | (opts.msg_ix as u64);
        let toggle_anchor = anchor_str.map(str::to_owned);
        let session_ix = opts.session_ix;
        let toggle_label = if preview_expanded {
            t.tr("Show less", "收起预览")
        } else {
            t.tr("Show full content", "展开完整内容")
        };

        card = card.child(
            col()
                .w_full()
                .min_w_0()
                .rounded(px(6.0))
                .bg(t.c("bg-subtle"))
                .px(px(10.0))
                .py(px(8.0))
                .gap(px(6.0))
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .font_family(opts.code_family)
                        .text_size(px((t.ui - 1.0).max(11.0)))
                        .line_height(px(18.0))
                        .text_color(t.c("text-secondary"))
                        .child(shown_text),
                )
                .when(collapsible && toggle_anchor.is_some(), |d| {
                    d.child(
                        row()
                            .id(("rv-prev", toggle_key))
                            .role(Role::Button)
                            .aria_label(toggle_label)
                            .gap(px(4.0))
                            .items_center()
                            .cursor_pointer()
                            .text_size(px(11.5))
                            .text_color(t.c("control-on"))
                            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                window.prevent_default();
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if let Some(anchor) = toggle_anchor.clone() {
                                    this.toggle_review_preview(session_ix, anchor, cx);
                                }
                            }))
                            .child(icon(
                                if preview_expanded {
                                    "ArrowDown01Icon"
                                } else {
                                    "ArrowRight01Icon"
                                },
                                12.0,
                                t.c("control-on"),
                            ))
                            .child(toggle_label),
                    )
                }),
        );
    }

    // Unsupported / incomplete scope notice
    if let Some(reason) = review.unsupported {
        card = card.child(
            row()
                .w_full()
                .min_w_0()
                .gap(px(6.0))
                .items_center()
                .text_size(px(t.ui - 1.0))
                .text_color(t.c("thread-muted"))
                .child(icon("InformationCircleIcon", 13.0, t.c("thread-muted")))
                .child(div().flex_1().min_w_0().child(unsupported_text(reason, t))),
        );
    }

    // Error state with explicit Retry button
    if let Some(err) = card_error {
        let retry_key = ((opts.session_ix as u64) << 32) | (opts.msg_ix as u64);
        let retry_anchor = anchor_str.map(str::to_owned);
        let retry_digest = review.digest.clone();
        let retry_decision = err.decision;
        let session_ix = opts.session_ix;
        let msg_ix = opts.msg_ix;
        let retry_needs_confirm = review
            .actions
            .iter()
            .find(|a| a.id == retry_decision)
            .is_some_and(|a| a.confirm);
        let can_retry = opts.live_ready
            && retry_anchor.is_some()
            && !in_flight
            && review.actions.iter().any(|a| a.id == retry_decision);

        card = card.child(
            row()
                .w_full()
                .min_w_0()
                .gap(px(8.0))
                .px(px(10.0))
                .py(px(7.0))
                .rounded(px(6.0))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("danger").opacity(0.4))
                .items_center()
                .child(icon("Alert02Icon", 13.5, t.c("danger")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(t.ui - 1.0))
                        .text_color(t.c("danger"))
                        .child(error_text(&err.code, t)),
                )
                .when(can_retry, |d| {
                    let retry_label = t.tr("Retry", "重试");
                    d.child(
                        row()
                            .id(("rv-retry", retry_key))
                            .role(Role::Button)
                            .aria_label(retry_label)
                            .gap(px(4.0))
                            .h(px(24.0))
                            .px(px(8.0))
                            .rounded(px(5.0))
                            .bg(t.c("bg-surface"))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .cursor_pointer()
                            .text_size(px(11.5))
                            .text_color(t.c("text-primary"))
                            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                window.prevent_default();
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                let Some(anchor) = retry_anchor.clone() else {
                                    return;
                                };
                                if retry_needs_confirm {
                                    this.arm_review_confirm(
                                        session_ix,
                                        anchor,
                                        retry_digest.clone(),
                                        retry_decision,
                                        cx,
                                    );
                                } else {
                                    this.send_review_decision(
                                        ReviewDecisionRequest {
                                            session_ix,
                                            msg_ix,
                                            anchor,
                                            digest: retry_digest.clone(),
                                            decision: retry_decision,
                                            confirmed: false,
                                        },
                                        cx,
                                    );
                                }
                            }))
                            .child(icon("RefreshIcon", 12.0, t.c("text-secondary")))
                            .child(retry_label),
                    )
                }),
        );
    }

    // Footer: loading, awaiting host sync, 2-step confirmation bar, or action buttons
    if in_flight {
        card = card.child(
            row()
                .w_full()
                .gap(px(6.0))
                .items_center()
                .text_size(px(t.ui - 1.0))
                .text_color(t.c("thread-muted"))
                .child(icon("Clock01Icon", 13.0, t.c("thread-muted")))
                .child(t.tr("Submitting decision…", "正在提交到主机…")),
        );
    } else if awaiting.is_some() {
        card = card.child(
            row()
                .w_full()
                .gap(px(6.0))
                .items_center()
                .text_size(px(t.ui - 1.0))
                .text_color(t.c("success"))
                .child(icon("CheckmarkCircle02Icon", 13.0, t.c("success")))
                .child(t.tr(
                    "Submitted to host, waiting for thread update…",
                    "主机已应答，等待会话状态同步…",
                )),
        );
    } else if let Some(armed_decision) = armed
        && let Some(anchor) = anchor_str.map(str::to_owned)
        && opts.live_ready
    {
        let key = ((opts.session_ix as u64) << 32) | (opts.msg_ix as u64);
        let session_ix = opts.session_ix;
        let msg_ix = opts.msg_ix;
        let cancel_anchor = anchor.clone();
        let confirm_digest = review.digest.clone();
        let is_danger = review
            .actions
            .iter()
            .find(|a| a.id == armed_decision)
            .is_some_and(|a| a.style == ReviewActionStyle::Danger)
            || review.risk == ReviewRisk::High;
        let cancel_label = t.tr("Cancel", "取消");
        let ok_label = action_label(review, armed_decision, t);

        card = card.child(
            col()
                .w_full()
                .min_w_0()
                .gap(px(8.0))
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(7.0))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(if is_danger {
                    t.c("danger").opacity(0.45)
                } else {
                    t.c("attention").opacity(0.45)
                })
                .child(
                    div()
                        .min_w_0()
                        .text_size(px(t.ui - 0.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(confirm_prompt(review, armed_decision, t)),
                )
                .child(
                    row()
                        .w_full()
                        .flex_wrap()
                        .justify_end()
                        .gap(px(8.0))
                        .child(
                            row()
                                .id(("rv-cancel", key))
                                .role(Role::Button)
                                .aria_label(cancel_label)
                                .h(px(28.0))
                                .px(px(10.0))
                                .rounded(px(6.0))
                                .bg(t.c("bg-surface"))
                                .border_1()
                                .border_color(t.c("border-default"))
                                .cursor_pointer()
                                .text_size(px(t.ui - 0.5))
                                .text_color(t.c("text-primary"))
                                .when(opts.focused, |b| {
                                    b.focusable()
                                        .tab_stop(true)
                                        .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
                                })
                                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.cancel_review_confirm(session_ix, &cancel_anchor, cx);
                                }))
                                .child(cancel_label),
                        )
                        .child(
                            row()
                                .id(("rv-confirm", key))
                                .role(Role::Button)
                                .aria_label(ok_label)
                                .gap(px(5.0))
                                .h(px(28.0))
                                .px(px(12.0))
                                .rounded(px(6.0))
                                .bg(if is_danger {
                                    t.c("danger")
                                } else {
                                    t.c("control-on")
                                })
                                .cursor_pointer()
                                .text_size(px(t.ui - 0.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("primary-foreground"))
                                .when(opts.focused, |b| {
                                    b.focusable()
                                        .tab_stop(true)
                                        .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
                                })
                                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.send_review_decision(
                                        ReviewDecisionRequest {
                                            session_ix,
                                            msg_ix,
                                            anchor: anchor.clone(),
                                            digest: confirm_digest.clone(),
                                            decision: armed_decision,
                                            confirmed: true,
                                        },
                                        cx,
                                    );
                                }))
                                .child(icon("Tick02Icon", 13.0, t.c("primary-foreground")))
                                .child(ok_label),
                        ),
                ),
        );
    } else if !review.actions.is_empty() {
        let disabled = !opts.live_ready || anchor_str.is_none() || !opts.focused;
        let anchor_owned = anchor_str.map(str::to_owned);
        let mut bar = row().w_full().flex_wrap().justify_end().gap(px(8.0));
        for (idx, action) in review.actions.iter().enumerate() {
            bar = bar.child(render_action_button(
                review,
                action,
                &opts,
                anchor_owned.clone(),
                disabled,
                idx,
                cx,
            ));
        }
        card = card.child(bar);
    }

    card
}
