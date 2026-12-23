//! GPUI rendering for the live session worktree detail, direct setup recovery,
//! upstream-matching remove confirmation, and task-folder repository additions
//! hosted inside `Pane::Git`.
use super::{
    FailureStage, RemovalChoice, RemoveConfirmState, Snapshot, State, WorktreeFailure,
    WorktreePhase, WorktreeRepo, WorktreeSnapshot, error_label,
};
use crate::{
    Workbench,
    ui::{Theme, col, icon, row},
};
use gpui::{
    AnyElement, ClipboardItem, Context, Div, ElementId, FontWeight, Hsla, SharedString, Stateful,
    div, prelude::*, px,
};
use gpui_component::{
    Disableable as _, checkbox::Checkbox, scroll::ScrollableElement as _, tooltip::Tooltip,
};

pub(super) const MONO_FONT: &str = "JetBrains Mono";

pub(super) fn render(
    this: &Workbench,
    width: f32,
    height: f32,
    cx: &Context<Workbench>,
) -> AnyElement {
    let t = this.theme;
    let narrow = width < 360.;
    let state = &this.live_worktrees;

    let project_path = this
        .sessions
        .get(this.active)
        .map(|s| s.project.clone())
        .filter(|p| !p.trim().is_empty());

    let body: AnyElement = if this.live.is_none() {
        empty_state(
            "InformationCircleIcon",
            t.c("text-disabled"),
            t.tr(
                "Worktree details are only available in local service mode.",
                "工作树详情仅在本机服务模式下可用。",
            ),
            None,
            false,
            t,
            cx,
        )
        .into_any_element()
    } else if !this.services_ready() {
        let error = this.live.as_ref().and_then(|l| l.error.as_deref());
        let msg = crate::host::live::label(error.unwrap_or("connecting"), t);
        empty_state(
            if error.is_some() {
                "Alert02Icon"
            } else {
                "Clock01Icon"
            },
            t.c(if error.is_some() {
                "danger"
            } else {
                "text-disabled"
            }),
            msg,
            None,
            false,
            t,
            cx,
        )
        .into_any_element()
    } else {
        match &state.snapshot {
            None if state.error.is_some() => {
                let code = state.error.as_deref().unwrap_or("request_failed");
                empty_state(
                    "Alert02Icon",
                    t.c("danger"),
                    t.tr(
                        "Couldn't inspect the session worktree.",
                        "无法读取当前会话的工作树状态。",
                    ),
                    Some(error_label(code, t)),
                    true,
                    t,
                    cx,
                )
                .into_any_element()
            }
            None => empty_state(
                "Clock01Icon",
                t.c("text-disabled"),
                t.tr("Inspecting worktree…", "正在检查工作树状态…"),
                None,
                false,
                t,
                cx,
            )
            .into_any_element(),
            Some(Snapshot::None) => empty_state(
                "GitForkIcon",
                t.c("text-disabled"),
                t.tr(
                    "This session is not using an isolated worktree.",
                    "当前会话未使用独立工作树。",
                ),
                Some(t.tr(
                    "Start a session in a new worktree to inspect its branch, status, and setup output here.",
                    "在独立工作树中启动会话后，可在此查看分支状态与初始化输出。",
                )),
                false,
                t,
                cx,
            )
            .into_any_element(),
            Some(Snapshot::Worktree(wt)) => content(state, wt, narrow, t, cx),
        }
    };

    col()
        .w(px(width))
        .h(px(height))
        .min_w_0()
        .min_h_0()
        .bg(t.c("bg-app"))
        .text_color(t.c("text-primary"))
        .text_size(px(t.ui))
        .overflow_hidden()
        .child(header(
            state,
            project_path,
            narrow,
            this.services_ready(),
            t,
            cx,
        ))
        .child(body)
        .into_any_element()
}

fn header(
    state: &State,
    project_path: Option<String>,
    narrow: bool,
    ready: bool,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let busy = state.loading || state.action_pending.is_some();
    let back_label = if narrow {
        t.tr("Git", "Git")
    } else {
        t.tr("Back to Git", "返回 Git")
    };
    let refresh_tip: SharedString = t.tr("Refresh worktree status", "刷新工作树状态").into();
    let settings_tip: SharedString = t.tr("Worktree settings", "工作树设置").into();

    row()
        .flex_none()
        .w_full()
        .min_h(px(38.))
        .px(px(10.))
        .py(px(6.))
        .gap(px(8.))
        .justify_between()
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .child(
            row()
                .flex_1()
                .min_w_0()
                .gap(px(8.))
                .child(
                    action_btn(
                        "worktrees-back-git",
                        Some("ArrowLeft01Icon"),
                        back_label,
                        BtnTone::Subtle,
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.close_live_worktree_info(cx);
                    })),
                )
                .child(
                    row()
                        .min_w_0()
                        .gap(px(5.))
                        .child(icon("GitForkIcon", 13.5, t.c("text-tertiary")))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(12.5))
                                .child(t.tr("Worktree", "独立工作树")),
                        ),
                ),
        )
        .child(
            row()
                .flex_none()
                .gap(px(4.))
                .when_some(project_path, |r, proj| {
                    r.child(
                        icon_btn("worktrees-open-settings", "Settings02Icon", !ready, t)
                            .tooltip(move |window, cx| {
                                Tooltip::new(settings_tip.clone()).build(window, cx)
                            })
                            .when(ready, |d| {
                                d.on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_project_worktree_settings(proj.clone(), window, cx);
                                }))
                            }),
                    )
                })
                .child(
                    icon_btn("worktrees-refresh", "RefreshIcon", busy || !ready, t)
                        .tooltip(move |window, cx| {
                            Tooltip::new(refresh_tip.clone()).build(window, cx)
                        })
                        .when(!busy && ready, |d| {
                            d.on_click(cx.listener(|this, _, _, cx| {
                                this.request_worktree_inspect(cx);
                            }))
                        }),
                ),
        )
}

fn empty_state(
    icon_name: &'static str,
    icon_color: Hsla,
    title: &'static str,
    detail: Option<&'static str>,
    allow_retry: bool,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    col()
        .flex_1()
        .min_h_0()
        .w_full()
        .p(px(18.))
        .gap(px(10.))
        .items_center()
        .justify_center()
        .child(icon(icon_name, 22., icon_color))
        .child(
            div()
                .max_w(px(320.))
                .text_center()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-primary"))
                .child(title),
        )
        .when_some(detail, |d, note| {
            d.child(
                div()
                    .max_w(px(320.))
                    .text_center()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(note),
            )
        })
        .child(
            row()
                .flex_wrap()
                .justify_center()
                .gap(px(8.))
                .pt(px(2.))
                .when(allow_retry, |r| {
                    r.child(
                        action_btn(
                            "worktrees-empty-retry",
                            Some("RefreshIcon"),
                            t.tr("Retry", "重试"),
                            BtnTone::Primary,
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.request_worktree_inspect(cx);
                        })),
                    )
                })
                .child(
                    action_btn(
                        "worktrees-empty-back",
                        Some("ArrowLeft01Icon"),
                        t.tr("Back to Git", "返回 Git"),
                        BtnTone::Outline,
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.close_live_worktree_info(cx);
                    })),
                ),
        )
}

fn content(
    state: &State,
    wt: &WorktreeSnapshot,
    narrow: bool,
    t: Theme,
    cx: &Context<Workbench>,
) -> AnyElement {
    let mut inner = col().w_full().min_w_0().p(px(12.)).gap(px(10.));

    if let Some(code) = state.error.as_deref() {
        inner = inner.child(error_banner(
            "worktrees-refresh-error",
            error_label(code, t),
            true,
            t,
            cx,
        ));
    }

    if let Some(code) = state.action_error.as_deref() {
        inner = inner.child(error_banner(
            "worktrees-action-error",
            error_label(code, t),
            code == "conflict",
            t,
            cx,
        ));
    }

    inner = inner.child(status_card(wt, t));

    if let Some(confirm) = &state.remove_confirm {
        inner = inner.child(remove_confirm_card(state, wt, confirm, narrow, t, cx));
    } else if wt.can_retry_setup || wt.can_skip_setup || wt.can_view_setup_log || wt.can_remove {
        inner = inner.child(actions_row(state, wt, t, cx));
    }

    inner = inner.child(details_card(wt, narrow, t, cx));

    if !wt.repositories.is_empty() || !wt.addable_repositories.is_empty() {
        inner = inner.child(repos_card(state, wt, t, cx));
    }

    if state.log_open && wt.can_view_setup_log {
        inner = inner.child(setup_log_card(state, t, cx));
    }

    div()
        .id("worktrees-scroll")
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scrollbar()
        .child(inner)
        .into_any_element()
}

fn error_banner(
    id: &'static str,
    message: &'static str,
    with_retry: bool,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    row()
        .w_full()
        .min_w_0()
        .p(px(9.))
        .gap(px(8.))
        .rounded(px(8.))
        .bg(t.c("danger-tint"))
        .border_1()
        .border_color(t.c("danger-border"))
        .child(icon("AlertCircleIcon", 14., t.c("danger")))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.))
                .text_color(t.c("danger"))
                .child(message),
        )
        .when(with_retry, |r| {
            r.child(
                action_btn(
                    id,
                    Some("RefreshIcon"),
                    t.tr("Check again", "重新检查"),
                    BtnTone::Outline,
                    false,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.request_worktree_inspect(cx);
                })),
            )
        })
}

fn status_card(wt: &WorktreeSnapshot, t: Theme) -> Div {
    let (icon_name, fg, bg, border, title, subtitle) = match wt.state {
        WorktreePhase::Ready => (
            "CheckmarkCircle02Icon",
            t.c("success"),
            t.c("success-tint"),
            t.c("success").opacity(0.28),
            t.tr("Worktree ready", "工作树已就绪"),
            t.tr(
                "This session works in its own branch and isolated folder.",
                "当前会话正在独立分支和隔离目录中工作。",
            ),
        ),
        WorktreePhase::Creating => (
            "Clock01Icon",
            t.c("text-secondary"),
            t.c("bg-subtle"),
            t.c("border-default"),
            t.tr("Creating the worktree…", "正在建工作树…"),
            t.tr(
                "Setting up the isolated folder and branch.",
                "正在创建隔离目录与独立分支。",
            ),
        ),
        WorktreePhase::Setup => (
            "Clock01Icon",
            t.c("warning"),
            t.c("warning-tint"),
            t.c("warning").opacity(0.32),
            t.tr("Preparing the worktree…", "正在准备工作树…"),
            t.tr(
                "Running the project's worktree setup command. You can inspect output or skip setup.",
                "正在执行项目的初始化命令；可按需查看脱敏输出或跳过初始化。",
            ),
        ),
        WorktreePhase::SetupFailed => (
            "Alert02Icon",
            t.c("danger"),
            t.c("danger-tint"),
            t.c("danger-border"),
            t.tr("Couldn't prepare the worktree", "工作树没能准备好"),
            t.tr(
                "Your first message waits until the worktree is ready.",
                "第一条消息会等工作树准备好再发给智能体。",
            ),
        ),
        WorktreePhase::Missing => (
            "InformationCircleIcon",
            t.c("warning"),
            t.c("warning-tint"),
            t.c("warning").opacity(0.32),
            t.tr(
                "The worktree folder was deleted outside Kettu",
                "工作树的文件夹在 Kettu 之外被删掉了",
            ),
            t.tr(
                "Your next message recreates it from the session's branch.",
                "下一条消息会按该分支重新创建工作树目录。",
            ),
        ),
        WorktreePhase::Removed => (
            "InformationCircleIcon",
            t.c("text-secondary"),
            t.c("bg-subtle"),
            t.c("border-default"),
            t.tr("The worktree folder was removed", "工作树的文件夹已删除"),
            t.tr(
                "Your next message recreates it from the kept branch.",
                "下一条消息会按保留的分支重新创建工作树目录。",
            ),
        ),
        WorktreePhase::Gone => (
            "AlertCircleIcon",
            t.c("danger"),
            t.c("danger-tint"),
            t.c("danger-border"),
            t.tr("Worktree and branch removed", "原工作树和分支已删除"),
            t.tr(
                "This session's worktree and branch are both gone.",
                "该会话的原工作树与分支均已不存在。",
            ),
        ),
    };

    let mut card = col()
        .w_full()
        .min_w_0()
        .p(px(11.))
        .gap(px(6.))
        .rounded(px(9.))
        .bg(bg)
        .border_1()
        .border_color(border)
        .child(
            row()
                .w_full()
                .min_w_0()
                .gap(px(7.))
                .child(icon(icon_name, 15., fg))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(12.5))
                        .text_color(fg)
                        .child(title),
                ),
        )
        .child(
            div()
                .w_full()
                .min_w_0()
                .text_size(px(11.5))
                .text_color(t.c("text-secondary"))
                .child(subtitle),
        );

    if let Some(failure) = &wt.failure {
        card = card.child(failure_note(failure, t));
    }

    card
}

fn failure_note(failure: &WorktreeFailure, t: Theme) -> Div {
    let summary = match failure.stage {
        FailureStage::Copy => t
            .tr("Copying the local files failed.", "复制本地文件失败。")
            .to_owned(),
        FailureStage::Setup => match failure.exit_code {
            Some(code) => {
                if t.zh {
                    format!("初始化命令退出，退出码 {code}。")
                } else {
                    format!("The setup command exited with code {code}.")
                }
            }
            None => t
                .tr(
                    "The setup command was stopped before it finished.",
                    "初始化命令没跑完就被结束了。",
                )
                .to_owned(),
        },
    };
    let tail = last_lines(&failure.message, 6);

    col()
        .w_full()
        .min_w_0()
        .pt(px(4.))
        .gap(px(5.))
        .child(
            div()
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("danger"))
                .child(summary),
        )
        .when(!tail.is_empty(), |d| {
            d.child(
                div()
                    .w_full()
                    .min_w_0()
                    .p(px(8.))
                    .rounded(px(6.))
                    .bg(t.c("bg-code-block"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .font_family(MONO_FONT)
                    .text_size(px(11.))
                    .text_color(t.c("text-secondary"))
                    .child(tail),
            )
        })
        .when(failure.truncated, |d| {
            d.child(
                div()
                    .text_size(px(10.5))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "Failure output redacted and truncated.",
                        "失败输出已脱敏并截断。",
                    )),
            )
        })
}

fn actions_row(state: &State, wt: &WorktreeSnapshot, t: Theme, cx: &Context<Workbench>) -> Div {
    let busy = state.loading || state.action_pending.is_some();
    row()
        .w_full()
        .flex_wrap()
        .gap(px(7.))
        .when(wt.can_retry_setup, |r| {
            r.child(
                action_btn(
                    "worktrees-retry-setup",
                    Some("RefreshIcon"),
                    t.tr("Retry", "重试初始化"),
                    BtnTone::Primary,
                    busy,
                    t,
                )
                .when(!busy, |d| {
                    d.on_click(cx.listener(|this, _, _, cx| {
                        this.retry_worktree_setup(cx);
                    }))
                }),
            )
        })
        .when(wt.can_skip_setup, |r| {
            r.child(
                action_btn(
                    "worktrees-skip-setup",
                    None,
                    t.tr("Skip", "跳过初始化"),
                    BtnTone::Outline,
                    busy,
                    t,
                )
                .when(!busy, |d| {
                    d.on_click(cx.listener(|this, _, _, cx| {
                        this.skip_worktree_setup(cx);
                    }))
                }),
            )
        })
        .when(wt.can_view_setup_log, |r| {
            let label = if state.log_open {
                t.tr("Hide output", "收起输出")
            } else {
                t.tr("Show output", "查看输出")
            };
            r.child(
                action_btn(
                    "worktrees-toggle-log",
                    Some("CommandLineIcon"),
                    label,
                    BtnTone::Subtle,
                    false,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_worktree_setup_log(cx);
                })),
            )
        })
        .when(wt.can_remove, |r| {
            r.child(
                action_btn(
                    "worktrees-ask-remove",
                    Some("Delete02Icon"),
                    t.tr("Remove worktree…", "删除工作树…"),
                    BtnTone::Danger,
                    busy,
                    t,
                )
                .when(!busy, |d| {
                    d.on_click(cx.listener(|this, _, _, cx| {
                        this.open_remove_worktree_confirm(cx);
                    }))
                }),
            )
        })
}

/// Upstream-matching `RemoveWorktreeDialog` confirmation card.
fn remove_confirm_card(
    state: &State,
    wt: &WorktreeSnapshot,
    confirm: &RemoveConfirmState,
    narrow: bool,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let busy = state.action_pending.is_some() || state.remove_killing_terminals;
    let shared = wt.other_sessions > 0;
    let ready = !busy && !confirm.conflict && (!shared || confirm.stop_others);
    let choice = wt.removal_choice;

    let branch_meta = match choice {
        RemovalChoice::Branch => Some(if t.zh {
            format!("已合并到 {}", wt.base)
        } else {
            format!("Merged into {}", wt.base)
        }),
        RemovalChoice::Worktree if wt.branch_exists => Some(if t.zh {
            format!("尚未合并到 {}", wt.base)
        } else {
            format!("Not merged into {}", wt.base)
        }),
        _ => None,
    };

    let primary_label = match choice {
        RemovalChoice::Branch => t.tr("Remove worktree & branch", "删除工作树和分支"),
        RemovalChoice::Worktree => {
            t.tr("Remove worktree (keep branch)", "仅删除工作树（保留分支）")
        }
        RemovalChoice::AtStake => t.tr("Remove anyway", "仍然删除"),
    };

    let mut card = col()
        .w_full()
        .min_w_0()
        .p(px(11.))
        .gap(px(8.))
        .rounded(px(9.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("danger-border"))
        .child(
            row()
                .gap(px(6.))
                .child(icon("Delete02Icon", 14., t.c("danger")))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(12.5))
                        .child(t.tr("Remove worktree?", "删除此工作树？")),
                ),
        )
        .child(
            div()
                .text_size(px(11.5))
                .text_color(t.c("text-secondary"))
                .child(t.tr(
                    "The conversation stays in Kettu; only the worktree folder (and merged branch if chosen) is removed.",
                    "会话记录会保留在 Kettu 中；仅删除工作树目录（及所选的已合并分支）。",
                )),
        )
        .child(
            col()
                .w_full()
                .min_w_0()
                .p(px(8.))
                .gap(px(4.))
                .rounded(px(7.))
                .bg(t.c("bg-subtle"))
                .child(kv_line(
                    t.tr("Folder", "目录"),
                    wt.path_display.clone(),
                    true,
                    narrow,
                    t,
                ))
                .child(kv_line(
                    t.tr("Branch", "分支"),
                    match branch_meta {
                        Some(meta) => format!("{} · {meta}", wt.branch),
                        None => wt.branch.clone(),
                    },
                    true,
                    narrow,
                    t,
                )),
        );

    if shared {
        let header_msg = if t.zh {
            format!("还有 {} 个会话正在使用此工作树：", wt.other_sessions)
        } else {
            format!(
                "{} other session(s) are using this worktree:",
                wt.other_sessions
            )
        };
        let mut warn = col()
            .w_full()
            .p(px(8.))
            .gap(px(4.))
            .rounded(px(7.))
            .bg(t.c("warning-tint"))
            .border_1()
            .border_color(t.c("warning").opacity(0.32))
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("warning"))
                    .child(header_msg),
            );
        for title in &wt.other_session_titles {
            warn = warn.child(
                div()
                    .truncate()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-primary"))
                    .child(format!("• {title}")),
            );
        }
        card = card.child(warn).child(
            Checkbox::new("worktrees-remove-stop-others")
                .label(t.tr(
                    "Stop other sessions using this worktree",
                    "停止正在使用此工作树的其他会话",
                ))
                .checked(confirm.stop_others)
                .disabled(busy)
                .on_change(cx.listener(|this, &checked, _, cx| {
                    this.toggle_remove_stop_others(checked, cx);
                })),
        );
    }

    if choice == RemovalChoice::AtStake {
        let mut risk_lines: Vec<String> = Vec::new();
        if wt.uncommitted > 0 {
            risk_lines.push(if t.zh {
                format!("{} 个未提交文件将会丢失。", wt.uncommitted)
            } else {
                format!("{} uncommitted file(s) will be lost.", wt.uncommitted)
            });
        }
        if wt.unpushed > 0 && !wt.merged {
            risk_lines.push(if t.zh {
                format!("{} 个未推送提交尚未合并。", wt.unpushed)
            } else {
                format!("{} unpushed commit(s) are not merged.", wt.unpushed)
            });
        }
        if wt.unsaved_head {
            risk_lines.push(
                t.tr(
                    "The checked-out commit is not on the branch and is not pushed or merged.",
                    "当前检出的提交不在该分支上，且尚未推送或合并。",
                )
                .to_owned(),
            );
        }
        if wt.unlisted {
            risk_lines.push(
                t.tr(
                    "Git no longer lists this folder as a worktree, so its files could not be checked.",
                    "Git 已不再将此目录列为工作树，因此无法检查其中的文件变更。",
                )
                .to_owned(),
            );
        }
        let mut risk = col()
            .w_full()
            .p(px(8.))
            .gap(px(3.))
            .rounded(px(7.))
            .bg(t.c("danger-tint"))
            .border_1()
            .border_color(t.c("danger-border"));
        for line in risk_lines {
            risk = risk.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("danger"))
                    .child(line),
            );
        }
        card = card.child(risk);
    }

    if confirm.conflict {
        card = card.child(
            div()
                .w_full()
                .p(px(8.))
                .rounded(px(7.))
                .bg(t.c("danger-tint"))
                .border_1()
                .border_color(t.c("danger-border"))
                .text_size(px(11.5))
                .text_color(t.c("danger"))
                .child(t.tr(
                    "The worktree changed while this dialog was open. Check again before removing.",
                    "确认期间工作树内容已变化，请重新检查后再删除。",
                )),
        );
    }

    if let Some(refused) = &confirm.git_refused {
        let detail = last_lines(&refused.message, 8);
        card = card.child(
            col()
                .w_full()
                .min_w_0()
                .p(px(8.))
                .gap(px(5.))
                .rounded(px(7.))
                .bg(t.c("danger-tint"))
                .border_1()
                .border_color(t.c("danger-border"))
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("danger"))
                        .child(t.tr(
                            "Git refused to remove this worktree:",
                            "Git 拒绝删除此工作树：",
                        )),
                )
                .when(!detail.is_empty(), |c| {
                    c.child(
                        div()
                            .w_full()
                            .min_w_0()
                            .p(px(7.))
                            .rounded(px(6.))
                            .bg(t.c("bg-code-block"))
                            .border_1()
                            .border_color(t.c("border-subtle"))
                            .font_family(MONO_FONT)
                            .text_size(px(11.))
                            .text_color(t.c("text-primary"))
                            .child(detail),
                    )
                })
                .when(refused.truncated, |c| {
                    c.child(
                        div()
                            .text_size(px(10.5))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Output redacted and truncated.", "输出已脱敏并截断。")),
                    )
                })
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("danger"))
                        .child(t.tr(
                            "Close any terminal or program using this folder, then try again.",
                            "请关闭占用此目录的终端或程序后重试。",
                        )),
                ),
        );
    }

    let mut footer = row().w_full().flex_wrap().justify_end().gap(px(7.));

    if choice == RemovalChoice::Branch && !confirm.conflict {
        footer = footer.child(
            action_btn(
                "worktrees-remove-keep-branch",
                None,
                t.tr("Keep branch", "保留分支"),
                BtnTone::Outline,
                !ready,
                t,
            )
            .when(ready, |d| {
                d.on_click(cx.listener(|this, _, _, cx| {
                    this.submit_remove_worktree(false, cx);
                }))
            }),
        );
    }

    footer = footer.child(
        action_btn(
            "worktrees-remove-cancel",
            None,
            t.tr("Cancel", "取消"),
            BtnTone::Outline,
            busy,
            t,
        )
        .when(!busy, |d| {
            d.on_click(cx.listener(|this, _, _, cx| {
                this.cancel_remove_worktree_confirm(cx);
            }))
        }),
    );

    if confirm.conflict || confirm.git_refused.is_some() {
        footer = footer.child(
            action_btn(
                "worktrees-remove-recheck",
                Some("RefreshIcon"),
                t.tr("Check again", "重新检查"),
                if confirm.conflict {
                    BtnTone::Primary
                } else {
                    BtnTone::Outline
                },
                busy,
                t,
            )
            .when(!busy, |d| {
                d.on_click(cx.listener(|this, _, _, cx| {
                    this.request_worktree_inspect(cx);
                }))
            }),
        );
    }

    if !confirm.conflict {
        let delete_branch = choice == RemovalChoice::Branch;
        let submit_label = if busy {
            t.tr("Removing…", "正在删除…")
        } else if confirm.git_refused.is_some() {
            t.tr("Retry", "重试删除")
        } else {
            primary_label
        };
        footer = footer.child(
            action_btn(
                "worktrees-remove-submit",
                Some("Delete02Icon"),
                submit_label,
                BtnTone::Danger,
                !ready,
                t,
            )
            .when(ready, |d| {
                d.on_click(cx.listener(move |this, _, _, cx| {
                    this.submit_remove_worktree(delete_branch, cx);
                }))
            }),
        );
    }

    card.child(footer)
}

fn details_card(wt: &WorktreeSnapshot, narrow: bool, t: Theme, cx: &Context<Workbench>) -> Div {
    let base_text = match wt.base_oid.as_deref() {
        Some(oid) => format!("{} ({})", wt.base, short_oid(oid)),
        None => wt.base.clone(),
    };
    let head_text = match wt.head.as_deref() {
        Some(oid) => short_oid(oid).to_owned(),
        None => t.tr("No commits", "尚无提交").to_owned(),
    };
    let copy_path = wt.path_display.clone();
    let copy_tip: SharedString = t.tr("Copy display path", "复制显示路径").into();

    let mut chips = row().w_full().flex_wrap().gap(px(6.));
    chips = chips
        .child(metric_chip(
            t.tr("Folder", "目录"),
            if wt.exists {
                t.tr("Present", "存在")
            } else {
                t.tr("Missing", "缺失")
            },
            if wt.exists {
                t.c("success")
            } else {
                t.c("warning")
            },
            t,
        ))
        .child(metric_chip(
            t.tr("Branch", "分支"),
            if wt.branch_exists {
                t.tr("Active", "存在")
            } else {
                t.tr("Deleted", "已删除")
            },
            if wt.branch_exists {
                t.c("text-primary")
            } else {
                t.c("danger")
            },
            t,
        ))
        .child(metric_chip(
            t.tr("Uncommitted", "未提交"),
            wt.uncommitted.to_string(),
            if wt.uncommitted > 0 {
                t.c("warning")
            } else {
                t.c("text-secondary")
            },
            t,
        ))
        .child(metric_chip(
            t.tr("Unpushed", "未推送"),
            wt.unpushed.to_string(),
            if wt.unpushed > 0 {
                t.c("warning")
            } else {
                t.c("text-secondary")
            },
            t,
        ))
        .child(metric_chip(
            t.tr("Merged", "已合并"),
            if wt.merged {
                t.tr("Yes", "是")
            } else {
                t.tr("No", "否")
            },
            if wt.merged {
                t.c("success")
            } else {
                t.c("text-secondary")
            },
            t,
        ));

    if wt.other_sessions > 0 {
        chips = chips.child(metric_chip(
            t.tr("Other sessions", "其他会话"),
            wt.other_sessions.to_string(),
            t.c("text-primary"),
            t,
        ));
    }
    if wt.kept_count > 0 {
        chips = chips.child(metric_chip(
            t.tr("Kept repos", "保留仓库"),
            wt.kept_count.to_string(),
            t.c("warning"),
            t,
        ));
    }

    col()
        .w_full()
        .min_w_0()
        .p(px(11.))
        .gap(px(8.))
        .rounded(px(9.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(
            row()
                .gap(px(6.))
                .child(icon("GitBranchIcon", 13.5, t.c("text-tertiary")))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(12.))
                        .text_color(t.c("text-secondary"))
                        .child(t.tr("Workspace details", "工作树信息")),
                ),
        )
        .child(kv_line(
            t.tr("Branch", "分支"),
            wt.branch.clone(),
            true,
            narrow,
            t,
        ))
        .child(kv_line(t.tr("Base", "基线"), base_text, true, narrow, t))
        .child(kv_line(
            t.tr("HEAD", "当前提交"),
            head_text,
            true,
            narrow,
            t,
        ))
        .child(
            row()
                .w_full()
                .min_w_0()
                .gap(px(6.))
                .items_center()
                .child(
                    div()
                        .flex_none()
                        .w(px(if narrow { 56. } else { 78. }))
                        .text_size(px(11.5))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Folder", "目录")),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(MONO_FONT)
                        .text_size(px(11.5))
                        .text_color(t.c("text-primary"))
                        .child(wt.path_display.clone()),
                )
                .child(
                    icon_btn("worktrees-copy-path", "Copy01Icon", false, t)
                        .tooltip(move |window, cx| Tooltip::new(copy_tip.clone()).build(window, cx))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy_path.clone()));
                            this.notice(
                                this.theme.tr("Worktree path copied", "已复制工作树路径"),
                                cx,
                            );
                        })),
                ),
        )
        .child(div().w_full().h(px(1.)).bg(t.c("border-subtle")))
        .child(chips)
}

fn repos_card(state: &State, wt: &WorktreeSnapshot, t: Theme, cx: &Context<Workbench>) -> Div {
    let busy = state.loading || state.action_pending.is_some();
    let mut card = col()
        .w_full()
        .min_w_0()
        .p(px(11.))
        .gap(px(7.))
        .rounded(px(9.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(
            row()
                .gap(px(6.))
                .child(icon("Folder01Icon", 13.5, t.c("text-tertiary")))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(12.))
                        .text_color(t.c("text-secondary"))
                        .child(t.tr("Linked repositories", "关联仓库")),
                ),
        );

    for repo in &wt.repositories {
        card = card.child(repo_row(repo, t));
    }

    if wt.repositories_omitted > 0 {
        let omitted = wt.repositories_omitted;
        let note = if t.zh {
            format!("另有 {omitted} 个仓库未展开。")
        } else {
            format!("{omitted} more repositories omitted.")
        };
        card = card.child(
            div()
                .text_size(px(11.))
                .text_color(t.c("text-tertiary"))
                .child(note),
        );
    }

    if !wt.addable_repositories.is_empty() {
        card = card
            .child(div().w_full().h(px(1.)).bg(t.c("border-subtle")))
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-secondary"))
                    .child(t.tr(
                        "Add another project repository to this worktree",
                        "添加项目中的其他仓库到此工作树",
                    )),
            );
        for (idx, repo) in wt.addable_repositories.iter().enumerate() {
            let handle = repo.handle.clone();
            card = card.child(
                row()
                    .w_full()
                    .min_w_0()
                    .justify_between()
                    .gap(px(8.))
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(7.))
                    .bg(t.c("bg-subtle"))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(
                                div()
                                    .truncate()
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(repo.name.clone()),
                            )
                            .when_some(repo.location.clone(), |c, loc| {
                                c.child(
                                    div()
                                        .truncate()
                                        .font_family(MONO_FONT)
                                        .text_size(px(10.5))
                                        .text_color(t.c("text-tertiary"))
                                        .child(loc),
                                )
                            }),
                    )
                    .child(
                        action_btn(
                            ("worktrees-add-repo", idx),
                            Some("Add01Icon"),
                            t.tr("Add", "添加"),
                            BtnTone::Outline,
                            busy,
                            t,
                        )
                        .when(!busy, |d| {
                            d.on_click(cx.listener(move |this, _, _, cx| {
                                this.add_worktree_repository(handle.clone(), cx);
                            }))
                        }),
                    ),
            );
        }
    }

    card
}

fn repo_row(repo: &WorktreeRepo, t: Theme) -> Div {
    let meta = if t.zh {
        format!(
            "未提交 {} · 未推送 {} · {}",
            repo.uncommitted,
            repo.unpushed,
            if repo.merged {
                "已合并"
            } else {
                "未合并"
            }
        )
    } else {
        format!(
            "{} uncommitted · {} unpushed · {}",
            repo.uncommitted,
            repo.unpushed,
            if repo.merged { "merged" } else { "unmerged" }
        )
    };
    row()
        .w_full()
        .min_w_0()
        .flex_wrap()
        .justify_between()
        .gap(px(6.))
        .px(px(8.))
        .py(px(6.))
        .rounded(px(7.))
        .bg(t.c("bg-subtle"))
        .child(
            row()
                .min_w_0()
                .gap(px(6.))
                .child(icon(
                    if repo.exists && repo.branch_exists {
                        "GitBranchIcon"
                    } else {
                        "Alert02Icon"
                    },
                    12.5,
                    t.c(if repo.exists && repo.branch_exists {
                        "text-tertiary"
                    } else {
                        "warning"
                    }),
                ))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_family(MONO_FONT)
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .child(repo.name.clone()),
                )
                .when_some(repo.head.as_deref(), |r, oid| {
                    r.child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(10.5))
                            .text_color(t.c("text-tertiary"))
                            .child(short_oid(oid).to_owned()),
                    )
                }),
        )
        .child(
            div()
                .text_size(px(11.))
                .text_color(t.c("text-tertiary"))
                .child(meta),
        )
}

fn setup_log_card(state: &State, t: Theme, cx: &Context<Workbench>) -> Div {
    let refresh_tip: SharedString = t.tr("Refresh setup output", "刷新初始化输出").into();
    let close_tip: SharedString = t.tr("Close output", "收起输出").into();

    let body: AnyElement = if let Some(code) = state.log_error.as_deref() {
        col()
            .w_full()
            .gap(px(8.))
            .p(px(10.))
            .rounded(px(7.))
            .bg(t.c("danger-tint"))
            .border_1()
            .border_color(t.c("danger-border"))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(t.c("danger"))
                    .child(error_label(code, t)),
            )
            .child(
                row().child(
                    action_btn(
                        "worktrees-log-retry",
                        Some("RefreshIcon"),
                        t.tr("Retry", "重试"),
                        BtnTone::Outline,
                        state.log_loading,
                        t,
                    )
                    .when(!state.log_loading, |d| {
                        d.on_click(cx.listener(|this, _, _, cx| {
                            this.request_worktree_setup_log(true, cx);
                        }))
                    }),
                ),
            )
            .into_any_element()
    } else if state.log_loading && state.log_text.is_none() {
        div()
            .w_full()
            .p(px(10.))
            .rounded(px(7.))
            .bg(t.c("bg-code-block"))
            .text_size(px(11.5))
            .text_color(t.c("text-tertiary"))
            .child(t.tr("Loading setup output…", "正在读取初始化输出…"))
            .into_any_element()
    } else {
        let text = state.log_text.as_deref().unwrap_or_default();
        if text.trim().is_empty() {
            div()
                .w_full()
                .p(px(10.))
                .rounded(px(7.))
                .bg(t.c("bg-code-block"))
                .text_size(px(11.5))
                .text_color(t.c("text-tertiary"))
                .child(t.tr("No output yet.", "还没有输出。"))
                .into_any_element()
        } else {
            div()
                .id("worktrees-setup-log")
                .w_full()
                .max_h(px(260.))
                .min_h(px(72.))
                .rounded(px(7.))
                .bg(t.c("bg-code-block"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .overflow_y_scrollbar()
                .child(
                    div()
                        .w_full()
                        .p(px(9.))
                        .font_family(MONO_FONT)
                        .text_size(px(11.))
                        .text_color(t.c("text-primary"))
                        .child(text.to_owned()),
                )
                .into_any_element()
        }
    };

    col()
        .w_full()
        .min_w_0()
        .p(px(11.))
        .gap(px(8.))
        .rounded(px(9.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(
            row()
                .w_full()
                .min_w_0()
                .justify_between()
                .gap(px(6.))
                .child(
                    row()
                        .min_w_0()
                        .gap(px(6.))
                        .child(icon("CommandLineIcon", 13.5, t.c("text-tertiary")))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(12.))
                                .text_color(t.c("text-secondary"))
                                .child(t.tr("Worktree setup output", "工作树准备的输出")),
                        )
                        .child(
                            div()
                                .flex_none()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(t.c("bg-subtle"))
                                .text_size(px(10.))
                                .text_color(t.c("text-tertiary"))
                                .child(t.tr("Redacted", "已脱敏")),
                        ),
                )
                .child(
                    row()
                        .flex_none()
                        .gap(px(4.))
                        .child(
                            icon_btn("worktrees-log-refresh", "RefreshIcon", state.log_loading, t)
                                .tooltip(move |window, cx| {
                                    Tooltip::new(refresh_tip.clone()).build(window, cx)
                                })
                                .when(!state.log_loading, |d| {
                                    d.on_click(cx.listener(|this, _, _, cx| {
                                        this.request_worktree_setup_log(false, cx);
                                    }))
                                }),
                        )
                        .child(
                            icon_btn("worktrees-log-close", "Cancel01Icon", false, t)
                                .tooltip(move |window, cx| {
                                    Tooltip::new(close_tip.clone()).build(window, cx)
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_worktree_setup_log(cx);
                                })),
                        ),
                ),
        )
        .child(body)
        .when(state.log_truncated, |d| {
            d.child(
                div()
                    .text_size(px(10.5))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "Showing the latest redacted output (length capped).",
                        "仅展示最近一段已脱敏输出（已限长）。",
                    )),
            )
        })
}

#[derive(Clone, Copy)]
pub(super) enum BtnTone {
    Primary,
    Outline,
    Subtle,
    Danger,
}

pub(super) fn action_btn(
    id: impl Into<ElementId>,
    icon_name: Option<&'static str>,
    label: impl Into<SharedString>,
    tone: BtnTone,
    disabled: bool,
    t: Theme,
) -> Stateful<Div> {
    let (bg, hover_bg, fg, border) = match tone {
        BtnTone::Primary => (
            t.c("primary-from"),
            t.c("primary-hover-from"),
            t.c("primary-foreground"),
            t.c("primary-from"),
        ),
        BtnTone::Outline => (
            t.c("bg-surface"),
            t.c("bg-hover"),
            t.c("text-primary"),
            t.c("border-default"),
        ),
        BtnTone::Subtle => (
            t.c("bg-subtle"),
            t.c("bg-hover"),
            t.c("text-secondary"),
            t.c("border-subtle"),
        ),
        BtnTone::Danger => (
            t.c("danger-tint"),
            t.c("danger").opacity(0.16),
            t.c("danger"),
            t.c("danger-border"),
        ),
    };
    div()
        .id(id)
        .flex_none()
        .flex()
        .items_center()
        .gap(px(5.))
        .h(px(26.))
        .px(px(9.))
        .rounded(px(7.))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .when(disabled, |d| d.opacity(0.42))
        .when(!disabled, |d| d.cursor_pointer().hover(|s| s.bg(hover_bg)))
        .when_some(icon_name, |d, ic| d.child(icon(ic, 13., fg)))
        .child(label.into())
}

pub(super) fn icon_btn(
    id: impl Into<ElementId>,
    icon_name: &'static str,
    disabled: bool,
    t: Theme,
) -> Stateful<Div> {
    let fg = if disabled {
        t.c("text-disabled")
    } else {
        t.c("text-secondary")
    };
    div()
        .id(id)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(24.))
        .rounded(px(6.))
        .when(disabled, |d| d.opacity(0.42))
        .when(!disabled, |d| {
            d.cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
        })
        .child(icon(icon_name, 13.5, fg))
}

fn kv_line(label: &'static str, value: String, mono: bool, narrow: bool, t: Theme) -> Div {
    let mut val = div()
        .flex_1()
        .min_w_0()
        .truncate()
        .text_size(px(11.5))
        .text_color(t.c("text-primary"));
    if mono {
        val = val.font_family(MONO_FONT);
    }
    row()
        .w_full()
        .min_w_0()
        .gap(px(8.))
        .child(
            div()
                .flex_none()
                .w(px(if narrow { 56. } else { 78. }))
                .text_size(px(11.5))
                .text_color(t.c("text-tertiary"))
                .child(label),
        )
        .child(val.child(value))
}

fn metric_chip(
    label: &'static str,
    value: impl Into<SharedString>,
    value_color: Hsla,
    t: Theme,
) -> Div {
    row()
        .flex_none()
        .gap(px(5.))
        .px(px(7.))
        .py(px(3.))
        .rounded(px(6.))
        .bg(t.c("bg-subtle"))
        .child(
            div()
                .text_size(px(11.))
                .text_color(t.c("text-tertiary"))
                .child(label),
        )
        .child(
            div()
                .font_family(MONO_FONT)
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(value_color)
                .child(value.into()),
        )
}

fn short_oid(oid: &str) -> &str {
    let end = oid
        .char_indices()
        .nth(7)
        .map_or(oid.len(), |(index, _)| index);
    &oid[..end]
}

fn last_lines(text: &str, count: usize) -> String {
    let trimmed = text.trim_end();
    if trimmed.is_empty() {
        return String::new();
    }
    let lines: Vec<&str> = trimmed.lines().collect();
    let start = lines.len().saturating_sub(count);
    lines[start..].join("\n")
}
