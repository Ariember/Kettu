use super::{
    CheckState, MONO_FONT, checkbox, empty, hint, icon_tool_btn, line_counts, pane_btn,
    sections::{commit_author_avatar, pill, retry_empty},
};
use crate::{
    Workbench,
    git_live::{
        CheckOutcome, ChecksState, DefaultBranchPrStep, HostingProvider, MAX_PR_BODY_CHARS,
        MAX_PR_TITLE_CHARS, MergeBlocker, MergeFailureReason, MergeMethod, PrBlockReason,
        PrBranchValidation, PrMergeable, PrReview, PrState, PullRequestView, ReferenceItem,
        ReferenceKind, ReferenceUnavailableReason, Request, State, ToolState, avatar,
        plan_default_branch_pr_steps, validate_pr_branch_name,
    },
    ui::{Theme, col, icon, row},
};
use gpui::{ClipboardItem, Context, Div, FontWeight, SharedString, div, prelude::*, px};
use gpui_component::{
    Sizable as _, Size,
    input::{Input, Textarea},
    scroll::ScrollableElement as _,
    tooltip::Tooltip,
};

pub(super) fn render(state: &State, t: Theme, cx: &Context<Workbench>) -> Div {
    let Some(view) = state.active_pr() else {
        return if state.failure == Some(Request::PullRequest) {
            retry_empty(
                t.tr(
                    "Could not load pull request status.",
                    "无法加载拉取请求状态。",
                ),
                t,
                cx,
            )
        } else {
            empty(
                t.tr("Loading pull request…", "正在加载拉取请求…"),
                false,
                false,
                t,
                cx,
            )
        };
    };

    match view {
        PullRequestView::Unsupported => empty(
            t.tr(
                "Pull request view requires a GitHub or GitLab remote.",
                "查看拉取请求需要关联 GitHub 或 GitLab 远程仓库。",
            ),
            false,
            false,
            t,
            cx,
        ),
        PullRequestView::ToolUnavailable {
            provider,
            state: tool_state,
            login_command,
        } => render_tool_unavailable(
            *provider,
            *tool_state,
            login_command,
            state.pr_invalid_token_variable.as_deref(),
            t,
            cx,
        ),
        PullRequestView::None(info) => render_none(state, info, t, cx),
        PullRequestView::Pr(pr) => render_pr(state, pr, t, cx),
    }
}

fn pr_refresh_btn(t: Theme, cx: &Context<Workbench>) -> gpui::Stateful<Div> {
    icon_tool_btn("git-pr-refresh", "RefreshIcon", false, false, t)
        .tooltip(move |window, cx| {
            Tooltip::new(t.tr("Refresh pull request status", "刷新拉取请求状态")).build(window, cx)
        })
        .on_click(cx.listener(|this, _, _, cx| {
            this.live_git.refresh_pr();
            cx.notify();
        }))
}

fn render_tool_unavailable(
    provider: HostingProvider,
    tool_state: ToolState,
    login_command: &str,
    invalid_token_var: Option<&str>,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let (title, detail) = match (provider, tool_state) {
        (HostingProvider::Github, ToolState::NotInstalled) => (
            t.tr("GitHub CLI (gh) not installed", "未安装 GitHub CLI (gh)"),
            t.tr(
                "Install GitHub CLI (gh) locally and sign in to view or create pull requests.",
                "请先在本地安装 GitHub CLI (gh) 并完成登录后，再查看或创建拉取请求。",
            ),
        ),
        (HostingProvider::Github, ToolState::SignedOut) => (
            t.tr("GitHub CLI is signed out", "GitHub CLI 未登录"),
            t.tr(
                "Run the login command below in your terminal, then refresh PR status.",
                "请在终端中运行下方登录命令，完成后点击刷新以核验状态。",
            ),
        ),
        (HostingProvider::Gitlab, ToolState::NotInstalled) => (
            t.tr(
                "GitLab CLI (glab) not installed",
                "未安装 GitLab CLI (glab)",
            ),
            t.tr(
                "Install GitLab CLI (glab) locally and sign in to view merge requests.",
                "请先在本地安装 GitLab CLI (glab) 并完成登录后，再查看合并请求。",
            ),
        ),
        (HostingProvider::Gitlab, ToolState::SignedOut) => (
            t.tr("GitLab CLI is signed out", "GitLab CLI 未登录"),
            t.tr(
                "Run the login command below in your terminal, then refresh MR status.",
                "请在终端中运行下方登录命令，完成后点击刷新以核验状态。",
            ),
        ),
    };
    let cmd = login_command.to_owned();
    let show_cmd = tool_state == ToolState::SignedOut && !cmd.is_empty();

    col().flex_1().min_h_0().w_full().child(
        div()
            .id("git-pr-tool-scroll")
            .size_full()
            .overflow_y_scrollbar()
            .child(
                col()
                    .w_full()
                    .p(px(12.))
                    .gap(px(10.))
                    .rounded(px(12.))
                    .bg(t.c("bg-surface"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .child(
                        row()
                            .w_full()
                            .gap(px(8.))
                            .child(icon("Alert02Icon", 16., t.c("warning")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .child(pr_refresh_btn(t, cx)),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.c("text-secondary"))
                            .child(detail),
                    )
                    .when_some(invalid_token_var, |d, env_var| {
                        let msg = if t.zh {
                            format!(
                                "检测到环境变量 {env_var} 指向无效令牌，会覆盖 gh auth login 登录凭据。请取消设置或更新 {env_var} 后重试。"
                            )
                        } else {
                            format!(
                                "Environment variable {env_var} contains an invalid token and overrides gh auth login. Unset or update {env_var}, then refresh."
                            )
                        };
                        d.child(
                            row()
                                .w_full()
                                .gap(px(6.))
                                .p(px(8.))
                                .rounded(px(8.))
                                .bg(t.c("bg-subtle"))
                                .border_1()
                                .border_color(t.c("warning"))
                                .child(icon("Alert02Icon", 14., t.c("warning")))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(11.5))
                                        .text_color(t.c("warning"))
                                        .child(msg),
                                ),
                        )
                    })
                    .when(show_cmd, |d| {
                        let cmd_copy = cmd.clone();
                        d.child(
                            row()
                                .w_full()
                                .gap(px(6.))
                                .px(px(8.))
                                .py(px(6.))
                                .rounded(px(8.))
                                .bg(t.c("bg-subtle"))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .font_family(MONO_FONT)
                                        .text_size(px(11.5))
                                        .text_color(t.c("text-primary"))
                                        .child(cmd.clone()),
                                )
                                .child(
                                    pane_btn(
                                        "git-pr-copy-login",
                                        Some("Copy01Icon"),
                                        t.tr("Copy", "复制"),
                                        false,
                                        false,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                cmd_copy.clone(),
                                            ));
                                            this.notice(
                                                this.theme
                                                    .tr("Copied login command", "已复制登录命令"),
                                                cx,
                                            );
                                        },
                                    )),
                                ),
                        )
                    }),
            ),
    )
}

fn render_default_branch_guide(
    state: &State,
    info: &crate::git_live::pr::PrNone,
    selected_base: Option<&str>,
    head_display: &str,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let guide = &state.draft.pr.guide;
    let writing = state.writing() || guide.phase.is_some();
    let repo = state.active_repo_view();
    let default_branch = info
        .default_branch
        .as_deref()
        .or(selected_base)
        .or_else(|| state.default_branch())
        .unwrap_or("main");
    let on_default = repo
        .as_ref()
        .is_some_and(|r| r.branch.is_some() && r.branch == Some(default_branch));
    let committable_count = repo
        .as_ref()
        .map_or(info.committable_count, |r| r.selectable_count());
    let ahead_count = info.ahead_count;
    let needs_push = repo.as_ref().is_some_and(|r| {
        r.can_push().is_some_and(|(_, _, set_up)| set_up) || r.upstream.is_some_and(|u| u.ahead > 0)
    });
    let remaining_steps = plan_default_branch_pr_steps(on_default, committable_count, needs_push);
    let needs_branch_step = remaining_steps.contains(&DefaultBranchPrStep::CreateBranch);
    let needs_commit_step = remaining_steps.contains(&DefaultBranchPrStep::Commit);
    let ambiguous = needs_commit_step && repo.as_ref().is_some_and(|r| r.ambiguous_commit(None));

    let branch_val = guide
        .branch_input
        .as_ref()
        .map(|inp| inp.read(cx).value().to_string())
        .unwrap_or_default();
    let commit_val = guide
        .commit_input
        .as_ref()
        .map(|inp| inp.read(cx).value().to_string())
        .unwrap_or_default();
    let existing_branches: Vec<String> = state
        .active_branches()
        .map(|b| b.branches.iter().map(|br| br.name.clone()).collect())
        .unwrap_or_default();
    let branch_validation = if needs_branch_step {
        validate_pr_branch_name(&branch_val, &existing_branches, Some(default_branch))
    } else {
        PrBranchValidation::Ok
    };
    let branch_error = match branch_validation {
        PrBranchValidation::Invalid => {
            Some(t.tr("Invalid Git branch name.", "无效的 Git 分支名称。"))
        }
        PrBranchValidation::Exists => Some(t.tr("Branch already exists.", "该分支名称已存在。")),
        PrBranchValidation::SameAsBase => Some(t.tr(
            "New branch must differ from the base branch.",
            "新分支不能与目标默认分支同名。",
        )),
        PrBranchValidation::Ok | PrBranchValidation::Empty => None,
    };
    let guide_valid = !remaining_steps.is_empty()
        && !ambiguous
        && branch_validation == PrBranchValidation::Ok
        && (!needs_commit_step || !commit_val.trim().is_empty())
        && repo.as_ref().is_none_or(|r| !r.blocked());

    let summary_text = if committable_count > 0 && ahead_count > 0 {
        if t.zh {
            format!(
                "当前位于默认分支 {default_branch}，共有 {committable_count} 个未提交改动和 {ahead_count} 个未推送提交。将它们迁移到新分支即可创建 PR。"
            )
        } else {
            format!(
                "You are on {default_branch} with {committable_count} uncommitted change(s) and {ahead_count} unpushed commit(s). Move them to a new branch to open a PR."
            )
        }
    } else if committable_count > 0 {
        if t.zh {
            format!(
                "当前位于默认分支 {default_branch}，有 {committable_count} 个未提交改动。新建分支并提交推送后将自动起草 PR。"
            )
        } else {
            format!(
                "You are on {default_branch} with {committable_count} uncommitted change(s). Create a branch, commit, and push to draft a PR."
            )
        }
    } else if ahead_count > 0 {
        if t.zh {
            format!(
                "当前位于默认分支 {default_branch}，有 {ahead_count} 个未推送提交。切出新分支并推送后将自动起草 PR。"
            )
        } else {
            format!(
                "You are on {default_branch} with {ahead_count} unpushed commit(s). Create a branch and push to draft a PR."
            )
        }
    } else if t.zh {
        format!("继续完成分支 {head_display} 的 PR 准备步骤。")
    } else {
        format!("Finish preparing branch {head_display} for a pull request.")
    };

    let all_steps = [
        DefaultBranchPrStep::CreateBranch,
        DefaultBranchPrStep::Commit,
        DefaultBranchPrStep::Push,
    ];
    let mut step_pills = row().w_full().flex_wrap().gap(px(5.));
    for step in all_steps {
        let shown = remaining_steps.contains(&step)
            || guide.done.contains(&step)
            || guide.failed_step == Some(step);
        if !shown {
            continue;
        }
        let is_done = guide.done.contains(&step);
        let is_running = guide.phase == Some(step);
        let is_failed = guide.failed_step == Some(step);
        let label = match step {
            DefaultBranchPrStep::CreateBranch => t.tr("Create branch", "新建分支"),
            DefaultBranchPrStep::Commit => t.tr("Commit", "提交更改"),
            DefaultBranchPrStep::Push => t.tr("Push", "推送分支"),
        };
        let tone = if is_failed {
            "danger"
        } else if is_done {
            "success"
        } else if is_running {
            "primary-from"
        } else {
            "text-tertiary"
        };
        let glyph = if is_failed {
            Some("Alert02Icon")
        } else if is_done {
            Some("CheckmarkCircle02Icon")
        } else if is_running {
            Some("RefreshIcon")
        } else {
            None
        };
        step_pills = step_pills.child(
            row()
                .flex_none()
                .px(px(7.))
                .py(px(2.))
                .gap(px(4.))
                .rounded(px(999.))
                .bg(t.c("bg-subtle"))
                .when_some(glyph, |r, g| r.child(icon(g, 11., t.c(tone))))
                .child(
                    div()
                        .text_size(px(10.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c(tone))
                        .child(label),
                ),
        );
    }
    step_pills = step_pills.child(
        row()
            .flex_none()
            .px(px(7.))
            .py(px(2.))
            .gap(px(4.))
            .rounded(px(999.))
            .bg(t.c("bg-subtle"))
            .child(icon("SparklesIcon", 11., t.c("text-tertiary")))
            .child(
                div()
                    .text_size(px(10.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Draft PR", "起草 PR")),
            ),
    );

    let mut card = col()
        .w_full()
        .p(px(12.))
        .gap(px(9.))
        .rounded(px(12.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-default"))
        .child(
            row()
                .w_full()
                .gap(px(6.))
                .child(icon("GitBranchIcon", 15., t.c("warning")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(t.tr(
                            "Move work off default branch",
                            "从默认分支迁移改动以创建 PR",
                        )),
                )
                .child(pr_refresh_btn(t, cx)),
        )
        .child(
            row()
                .w_full()
                .p(px(8.))
                .gap(px(6.))
                .rounded(px(8.))
                .bg(t.c("bg-subtle"))
                .child(icon("Alert02Icon", 13.5, t.c("warning")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.5))
                        .text_color(t.c("text-secondary"))
                        .child(summary_text),
                ),
        )
        .child(step_pills);

    if needs_branch_step && let Some(branch_input) = &guide.branch_input {
        card = card
            .child(hint(t.tr("New branch name", "新分支名称"), t))
            .child(
                div()
                    .w_full()
                    .h(px(30.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .rounded(px(7.))
                    .bg(t.c("bg-app"))
                    .border_1()
                    .border_color(
                        t.c(if !branch_val.trim().is_empty() && branch_error.is_some() {
                            "danger"
                        } else {
                            "border-default"
                        }),
                    )
                    .child(
                        Input::new(branch_input)
                            .with_size(Size::XSmall)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .text_size(px(12.))
                            .text_color(t.c("text-primary")),
                    ),
            )
            .when_some(
                branch_error.filter(|_| !branch_val.trim().is_empty()),
                |c, err| c.child(hint(err, t).text_color(t.c("danger"))),
            );
    }

    if needs_commit_step && let Some(commit_input) = &guide.commit_input {
        let ai_busy = guide.writing_commit || state.commit_message_loading;
        card = card
            .child(
                row()
                    .w_full()
                    .items_center()
                    .child(hint(t.tr("Commit message", "提交说明"), t).flex_1())
                    .child(
                        pane_btn(
                            "git-pr-guide-ai-commit",
                            Some("SparklesIcon"),
                            if ai_busy {
                                t.tr("Writing…", "生成中…")
                            } else {
                                t.tr("AI write", "AI 生成")
                            },
                            false,
                            writing || ai_busy || ambiguous,
                            t,
                        )
                        .when(!writing && !ai_busy && !ambiguous, |d| {
                            d.on_click(cx.listener(|this, _, _, cx| {
                                this.live_git.request_pr_guide_commit_message();
                                cx.notify();
                            }))
                        }),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .p(px(7.))
                    .rounded(px(7.))
                    .bg(t.c("bg-app"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .child(
                        Textarea::new(commit_input)
                            .with_size(Size::Small)
                            .appearance(false)
                            .bordered(false)
                            .h(px(64.))
                            .text_size(px(12.))
                            .text_color(t.c("text-primary")),
                    ),
            );
    }

    if ambiguous {
        card = card.child(super::ambiguous_commit_hint(t));
    } else if guide.error.is_some() {
        let failed_msg = match guide.failed_step {
            Some(DefaultBranchPrStep::CreateBranch) => t.tr(
                "Could not create branch. Check the branch name or local changes and retry.",
                "创建分支失败，请检查分支名称或本地更改后重试。",
            ),
            Some(DefaultBranchPrStep::Commit) => t.tr(
                "Commit failed. Review your changes or view the Git log and retry.",
                "提交失败，请检查工作区更改或查看失败日志后重试。",
            ),
            Some(DefaultBranchPrStep::Push) => t.tr(
                "Push failed. Check remote access or view the Git log and retry.",
                "推送分支失败，请检查远端权限或查看失败日志后重试。",
            ),
            None => t.tr("Step failed. Please try again.", "步骤执行失败，请重试。"),
        };
        card = card.child(
            row()
                .w_full()
                .flex_wrap()
                .gap(px(6.))
                .p(px(8.))
                .rounded(px(8.))
                .bg(t.c("danger-tint"))
                .border_1()
                .border_color(t.c("danger-border"))
                .child(icon("Alert02Icon", 13., t.c("danger")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.5))
                        .text_color(t.c("danger"))
                        .child(failed_msg),
                )
                .when(state.last_failure.is_some(), |r| {
                    r.child(
                        pane_btn(
                            "git-pr-guide-view-log",
                            Some("File01Icon"),
                            t.tr("View log", "查看日志"),
                            false,
                            writing,
                            t,
                        )
                        .when(!writing, |b| {
                            b.on_click(cx.listener(|this, _, _, cx| {
                                this.live_git.open_failure_log_dialog();
                                cx.notify();
                            }))
                        }),
                    )
                }),
        );
    }

    let action_label = if guide.error.is_some() {
        t.tr("Retry", "重试")
    } else if needs_commit_step {
        t.tr("Create branch, commit & push", "建分支、提交并推送")
    } else if needs_branch_step {
        t.tr("Create branch & push", "建分支并推送")
    } else {
        t.tr("Push & draft PR", "推送并起草 PR")
    };

    card = card.child(
        row()
            .w_full()
            .flex_wrap()
            .justify_end()
            .gap(px(6.))
            .when(!on_default && guide.error.is_some(), |r| {
                r.child(
                    pane_btn(
                        "git-pr-guide-continue",
                        None,
                        t.tr("Continue to PR form", "进入 PR 表单"),
                        false,
                        writing,
                        t,
                    )
                    .when(!writing, |b| {
                        b.on_click(cx.listener(|this, _, _, cx| {
                            this.live_git.continue_pr_guide_to_form();
                            cx.notify();
                        }))
                    }),
                )
            })
            .child(
                pane_btn(
                    "git-pr-guide-cancel",
                    None,
                    t.tr("Cancel", "取消"),
                    false,
                    writing,
                    t,
                )
                .when(!writing, |b| {
                    b.on_click(cx.listener(|this, _, _, cx| {
                        this.live_git.cancel_pr_guide();
                        cx.notify();
                    }))
                }),
            )
            .child(
                pane_btn(
                    "git-pr-guide-run",
                    Some("Upload04Icon"),
                    action_label,
                    true,
                    !guide_valid || writing || guide.writing_commit,
                    t,
                )
                .when(guide_valid && !writing && !guide.writing_commit, |b| {
                    b.on_click(cx.listener(|this, _, _, cx| {
                        let branch = this
                            .live_git
                            .draft
                            .pr
                            .guide
                            .branch_input
                            .as_ref()
                            .map(|inp| inp.read(cx).value().to_string())
                            .unwrap_or_default();
                        let msg = this
                            .live_git
                            .draft
                            .pr
                            .guide
                            .commit_input
                            .as_ref()
                            .map(|inp| inp.read(cx).value().to_string())
                            .unwrap_or_default();
                        this.live_git.start_default_branch_pr_guide(&branch, &msg);
                        cx.notify();
                    }))
                }),
            ),
    );

    col().flex_1().min_h_0().w_full().child(
        div()
            .id("git-pr-guide-scroll")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scrollbar()
            .child(col().w_full().gap(px(8.)).child(card)),
    )
}

fn block_reason_text(reason: PrBlockReason, t: Theme) -> &'static str {
    match reason {
        PrBlockReason::GitlabReadOnly => t.tr(
            "Creating merge requests is not enabled here. Open GitLab to create one.",
            "此处暂不提供创建 GitLab 合并请求，请在 GitLab 中创建。",
        ),
        PrBlockReason::Stale => t.tr(
            "Git status is stale. Refresh before creating a pull request.",
            "仓库状态已过期，请先刷新后再创建拉取请求。",
        ),
        PrBlockReason::OperationInProgress => t.tr(
            "Finish the in-progress Git operation or resolve conflicts before creating a pull request.",
            "当前存在进行中的 Git 操作或未解决冲突，请先处理后再创建拉取请求。",
        ),
        PrBlockReason::Detached => t.tr(
            "Checkout a local branch with commits before creating a pull request.",
            "请先切换到包含提交的本地分支，再创建拉取请求。",
        ),
        PrBlockReason::NotPublished => t.tr(
            "No GitHub remote push target is configured for this branch.",
            "当前分支未配置可用的 GitHub 远端推送目标。",
        ),
        PrBlockReason::NotPushed => t.tr(
            "Push this branch to GitHub first before creating a pull request.",
            "请先推送当前分支到 GitHub，再创建拉取请求。",
        ),
        PrBlockReason::OutOfSync => t.tr(
            "Branch is behind upstream. Pull first before creating a pull request.",
            "当前分支落后于上游，请先拉取后再创建拉取请求。",
        ),
    }
}

pub(super) fn merge_method_label(
    method: MergeMethod,
    provider: HostingProvider,
    t: Theme,
) -> &'static str {
    match (method, provider) {
        (MergeMethod::Squash, _) => t.tr("Squash", "压缩合并"),
        (MergeMethod::Merge, _) => t.tr("Merge commit", "普通合并"),
        (MergeMethod::Rebase, HostingProvider::Gitlab) => t.tr("Fast-forward", "快进合并"),
        (MergeMethod::Rebase, HostingProvider::Github) => t.tr("Rebase", "变基合并"),
    }
}

fn merge_blocker_text(blocker: MergeBlocker, t: Theme) -> &'static str {
    match blocker {
        MergeBlocker::NotOpen => t.tr(
            "This pull request is not open.",
            "该拉取请求未处于开放状态。",
        ),
        MergeBlocker::Draft => t.tr(
            "Mark as ready for review before merging.",
            "草稿状态暂不可合并。",
        ),
        MergeBlocker::Conflicts => t.tr(
            "Resolve merge conflicts before merging.",
            "存在合并冲突，需先解决。",
        ),
        MergeBlocker::ChecksFailed => {
            t.tr("Required status checks failed.", "必选 CI 检查未通过。")
        }
        MergeBlocker::ChecksPending => {
            t.tr("Status checks are still running.", "状态检查仍在运行中。")
        }
        MergeBlocker::ChecksUnknown => {
            t.tr("Check status could not be verified.", "无法确认检查状态。")
        }
        MergeBlocker::ChangesRequested => t.tr(
            "Changes were requested in review.",
            "评审要求修改后才可合并。",
        ),
        MergeBlocker::ReviewRequired => t.tr(
            "An approving review is required.",
            "需要评审批准后才可合并。",
        ),
        MergeBlocker::Discussions => t.tr(
            "Unresolved review discussions remain.",
            "仍有未解决的评审讨论。",
        ),
        MergeBlocker::Behind => t.tr(
            "Branch must be updated with base branch first.",
            "分支落后于目标分支，需先更新。",
        ),
        MergeBlocker::Permission => t.tr(
            "You do not have permission to merge this PR.",
            "当前账号无权合并该拉取请求。",
        ),
        MergeBlocker::Queued => t.tr("Already queued in the merge queue.", "已加入合并队列。"),
        MergeBlocker::Queue => t.tr(
            "Repository requires merging via merge queue.",
            "该仓库要求通过合并队列合并。",
        ),
        MergeBlocker::Methods => t.tr(
            "No merge method is enabled for this repository.",
            "该仓库未启用可用的合并方式。",
        ),
        MergeBlocker::Blocked => t.tr(
            "Blocked by repository branch protection rules.",
            "受仓库分支保护规则限制，暂不可合并。",
        ),
        MergeBlocker::Unknown => t.tr(
            "Mergeability is still being computed.",
            "平台仍在计算可合并状态。",
        ),
    }
}

fn merge_failure_text(
    reason: MergeFailureReason,
    blocker: Option<MergeBlocker>,
    t: Theme,
) -> &'static str {
    if let Some(b) = blocker {
        return merge_blocker_text(b, t);
    }
    match reason {
        MergeFailureReason::Stale => t.tr(
            "Pull request changed before merge. Refresh and verify before trying again.",
            "拉取请求在合并前发生变化，请刷新核实后再试。",
        ),
        MergeFailureReason::Blocked => t.tr(
            "Merge was blocked by repository rules or checks.",
            "合并被仓库保护规则或检查阻止。",
        ),
        MergeFailureReason::Method => t.tr(
            "Selected merge method is not allowed by this repository.",
            "该仓库不允许使用所选的合并方式。",
        ),
        MergeFailureReason::Permission => t.tr(
            "Permission denied when merging this pull request.",
            "没有权限合并此拉取请求。",
        ),
        MergeFailureReason::Rejected => t.tr(
            "Merge was rejected by the remote host.",
            "远端拒绝了本次合并请求。",
        ),
        MergeFailureReason::Unconfirmed => t.tr(
            "Merge outcome could not be confirmed. Refresh PR status to verify.",
            "无法确认是否已合并，请刷新 PR 状态核实。",
        ),
    }
}

fn render_none(
    state: &State,
    info: &crate::git_live::pr::PrNone,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    if info.provider == HostingProvider::Gitlab {
        return col()
            .flex_1()
            .min_h_0()
            .w_full()
            .p(px(12.))
            .gap(px(10.))
            .child(
                col()
                    .w_full()
                    .p(px(12.))
                    .gap(px(8.))
                    .rounded(px(12.))
                    .bg(t.c("bg-surface"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .child(
                        row()
                            .w_full()
                            .gap(px(8.))
                            .child(icon("GitPullRequestIcon", 16., t.c("text-tertiary")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(t.tr(
                                        "No merge request found for this branch.",
                                        "当前分支尚无合并请求。",
                                    )),
                            )
                            .child(pr_refresh_btn(t, cx)),
                    )
                    .child(hint(block_reason_text(PrBlockReason::GitlabReadOnly, t), t)),
            );
    }

    let selected_base = info.resolved_base(state.draft.pr.base.as_deref());
    let same_branch = selected_base.is_some_and(|b| info.is_same_branch(b));
    let verify_pending = state.draft.pr.verify_pending;
    let base_menu_open = state.draft.pr.base_menu_open;
    let draft_pr = state.draft.pr.draft_pr;
    let drafting = state.draft.pr.drafting;
    let title_text = state
        .draft
        .pr
        .title_input
        .as_ref()
        .map(|inp| inp.read(cx).value().to_string())
        .unwrap_or_default();
    let body_text = state
        .draft
        .pr
        .body_input
        .as_ref()
        .map(|inp| inp.read(cx).value().to_string())
        .unwrap_or_default();
    let title_trimmed = title_text.trim();
    let title_too_long = title_trimmed.encode_utf16().count() > MAX_PR_TITLE_CHARS;
    let title_invalid_chars = title_text.contains(['\0', '\r', '\n']);
    let body_too_long = body_text.encode_utf16().count() > MAX_PR_BODY_CHARS;
    let body_invalid_chars = body_text.contains('\0');

    let can_ai_draft = !state.writing()
        && !drafting
        && !verify_pending
        && selected_base.is_some()
        && !same_branch
        && info.block_reason.is_none();

    let submit_disabled = state.writing()
        || verify_pending
        || !info.can_create
        || info.block_reason.is_some()
        || selected_base.is_none()
        || same_branch
        || title_trimmed.is_empty()
        || title_too_long
        || title_invalid_chars
        || body_too_long
        || body_invalid_chars;

    let head_display = info
        .target
        .as_ref()
        .map(|target| target.head_ref.clone())
        .or_else(|| {
            state
                .active_repo_view()
                .and_then(|r| r.branch.map(str::to_owned))
        })
        .unwrap_or_else(|| t.tr("HEAD", "当前分支").to_owned());

    let selected_base_owned = selected_base.map(str::to_owned);

    let mut form = col()
        .w_full()
        .p(px(12.))
        .gap(px(9.))
        .rounded(px(12.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-default"))
        .child(
            row()
                .w_full()
                .gap(px(6.))
                .child(icon("GitPullRequestIcon", 15., t.c("text-secondary")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(t.tr("Create pull request", "创建拉取请求")),
                )
                .child(
                    pane_btn(
                        "git-pr-ai-draft",
                        Some("SparklesIcon"),
                        if drafting {
                            t.tr("Drafting…", "起草中…")
                        } else {
                            t.tr("AI draft", "AI 起草")
                        },
                        false,
                        !can_ai_draft,
                        t,
                    )
                    .when(can_ai_draft, |d| {
                        let base_for_draft = selected_base_owned.clone();
                        d.on_click(cx.listener(move |this, _, _, cx| {
                            this.live_git.request_pr_draft(base_for_draft.as_deref());
                            cx.notify();
                        }))
                    }),
                )
                .child(pr_refresh_btn(t, cx)),
        );

    if verify_pending {
        form = form.child(
            col()
                .w_full()
                .gap(px(6.))
                .p(px(9.))
                .rounded(px(8.))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("warning"))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("warning"))
                        .child(t.tr(
                            "Previous PR creation result was unknown. Refresh PR status to verify before trying again.",
                            "上次创建拉取请求的结果未知，请先刷新核实远端是否已创建，避免重复提交。",
                        )),
                )
                .child(
                    row().justify_end().child(
                        pane_btn(
                            "git-pr-verify-refresh",
                            Some("RefreshIcon"),
                            t.tr("Refresh & verify", "刷新核实"),
                            true,
                            state.writing(),
                            t,
                        )
                        .when(!state.writing(), |d| {
                            d.on_click(cx.listener(|this, _, _, cx| {
                                this.live_git.refresh_pr();
                                cx.notify();
                            }))
                        }),
                    ),
                ),
        );
    }

    let show_guide = info.can_guide_default || state.draft.pr.guide.active;
    if show_guide {
        return render_default_branch_guide(state, info, selected_base, &head_display, t, cx);
    }

    if let Some(reason) = info.block_reason {
        form = form.child(
            row()
                .w_full()
                .flex_wrap()
                .gap(px(6.))
                .p(px(8.))
                .rounded(px(8.))
                .bg(t.c("bg-subtle"))
                .child(icon("Alert02Icon", 14., t.c("warning")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.5))
                        .text_color(t.c("text-secondary"))
                        .child(block_reason_text(reason, t)),
                ),
        );
    } else if same_branch {
        form = form.child(
            row()
                .w_full()
                .flex_wrap()
                .gap(px(6.))
                .p(px(8.))
                .rounded(px(8.))
                .bg(t.c("bg-subtle"))
                .child(icon("Alert02Icon", 14., t.c("warning")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.5))
                        .text_color(t.c("text-secondary"))
                        .child(t.tr(
                            "Choose a base branch different from the current head branch.",
                            "目标基底分支不能与当前源分支相同，请选择其他分支。",
                        )),
                )
                .when(!state.writing(), |d| {
                    d.child(
                        pane_btn(
                            "git-pr-new-branch-same",
                            Some("Add01Icon"),
                            t.tr("New branch…", "新建分支…"),
                            false,
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_git.open_new_branch_dialog();
                            cx.notify();
                        })),
                    )
                }),
        );
    } else if info.is_default_branch {
        form = form.child(
            row()
                .w_full()
                .flex_wrap()
                .gap(px(6.))
                .items_center()
                .child(
                    hint(
                        t.tr(
                            "You are currently on the default branch.",
                            "当前处于默认分支上。",
                        ),
                        t,
                    )
                    .flex_1()
                    .text_color(t.c("warning")),
                )
                .when(!state.writing(), |d| {
                    d.child(
                        pane_btn(
                            "git-pr-new-branch-default",
                            Some("Add01Icon"),
                            t.tr("New branch…", "新建分支…"),
                            false,
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_git.open_new_branch_dialog();
                            cx.notify();
                        })),
                    )
                }),
        );
    }

    if info.pushes_first && info.can_create && !same_branch {
        form = form.child(hint(
            t.tr(
                "This branch will be pushed to GitHub automatically before creating the PR.",
                "创建前将自动推送当前分支到 GitHub。",
            ),
            t,
        ));
    }

    if info.uncommitted_count > 0 {
        let count = info.uncommitted_count;
        form = form.child(hint(
            if t.zh {
                format!("注意：工作区尚有 {count} 个未提交变更，不会包含在本次 PR 中。")
            } else {
                format!(
                    "Note: {count} uncommitted working-tree change(s) will not be included in this PR."
                )
            },
            t,
        ));
    }

    if state.draft.pr.draft_error.is_some() {
        form = form.child(
            hint(
                t.tr(
                    "Could not generate AI pull request draft.",
                    "AI 起草拉取请求内容失败。",
                ),
                t,
            )
            .text_color(t.c("danger")),
        );
    }

    let base_label = selected_base
        .map(str::to_owned)
        .unwrap_or_else(|| t.tr("Select base", "选择目标分支").to_owned());
    let has_choices = !info.base_choices.is_empty();

    form = form.child(
        row()
            .w_full()
            .flex_wrap()
            .gap(px(6.))
            .child(
                row()
                    .id("git-pr-base-trigger")
                    .h(px(26.))
                    .px(px(8.))
                    .gap(px(5.))
                    .rounded(px(7.))
                    .bg(t.c("bg-subtle"))
                    .when(has_choices, |d| {
                        d.cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_git.toggle_pr_base_menu();
                                cx.notify();
                            }))
                    })
                    .child(icon("GitBranchIcon", 13., t.c("text-tertiary")))
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .child(base_label),
                    )
                    .when(has_choices, |d| {
                        d.child(crate::ui::chevron_down_up(
                            "live-git-pr-base-chev",
                            base_menu_open,
                            11.,
                            t.c("text-placeholder"),
                            t,
                        ))
                    }),
            )
            .child(hint("←", t))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_family(MONO_FONT)
                    .text_size(px(11.5))
                    .text_color(t.c("text-secondary"))
                    .child(head_display),
            ),
    );

    if base_menu_open && has_choices {
        let mut menu = col()
            .w_full()
            .p(px(4.))
            .gap(px(2.))
            .rounded(px(8.))
            .bg(t.c("bg-app"))
            .border_1()
            .border_color(t.c("border-default"));
        for (idx, choice) in info.base_choices.iter().take(20).enumerate() {
            let chosen = selected_base == Some(choice.as_str());
            let is_same = info.is_same_branch(choice);
            let branch_name = choice.clone();
            let id: SharedString = format!("git-pr-base-opt-{idx}").into();
            menu = menu.child(
                row()
                    .id(id)
                    .w_full()
                    .h(px(26.))
                    .px(px(7.))
                    .gap(px(6.))
                    .rounded(px(6.))
                    .when(chosen, |d| d.bg(t.c("bg-selected")))
                    .when(!is_same, |d| {
                        d.cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.live_git.select_pr_base(branch_name.clone());
                                cx.notify();
                            }))
                    })
                    .when(is_same, |d| d.opacity(0.45))
                    .child(icon("GitBranchIcon", 12., t.c("text-tertiary")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(MONO_FONT)
                            .text_size(px(11.5))
                            .child(choice.clone()),
                    )
                    .when(is_same, |d| {
                        d.child(hint(t.tr("Head branch", "当前分支"), t))
                    })
                    .when(chosen && !is_same, |d| {
                        d.child(icon("Tick02Icon", 12., t.c("control-on")))
                    }),
            );
        }
        form = form.child(menu);
    }

    if let Some(title_input) = &state.draft.pr.title_input {
        form = form.child(hint(t.tr("Title", "标题"), t)).child(
            div()
                .w_full()
                .h(px(30.))
                .px(px(8.))
                .flex()
                .items_center()
                .rounded(px(7.))
                .bg(t.c("bg-app"))
                .border_1()
                .border_color(t.c("border-default"))
                .child(
                    Input::new(title_input)
                        .with_size(Size::XSmall)
                        .appearance(false)
                        .bordered(false)
                        .focus_bordered(false)
                        .text_size(px(12.))
                        .text_color(t.c("text-primary")),
                ),
        );
    }

    if let Some(body_input) = &state.draft.pr.body_input {
        form = form.child(hint(t.tr("Description", "说明"), t)).child(
            div()
                .w_full()
                .p(px(7.))
                .rounded(px(7.))
                .bg(t.c("bg-app"))
                .border_1()
                .border_color(t.c("border-default"))
                .child(
                    Textarea::new(body_input)
                        .with_size(Size::Small)
                        .appearance(false)
                        .bordered(false)
                        .aria_label(t.tr("Pull request description", "拉取请求说明"))
                        .h(px(78.))
                        .text_size(px(12.))
                        .text_color(t.c("text-primary")),
                ),
        );
    }

    if title_too_long || title_invalid_chars || body_too_long || body_invalid_chars {
        form = form.child(
            hint(
                if title_too_long || title_invalid_chars {
                    t.tr(
                        "Title must be a single line up to 256 characters.",
                        "标题须为不超过 256 字的单行文本。",
                    )
                } else {
                    t.tr(
                        "Description is too long or invalid.",
                        "说明过长或包含非法字符。",
                    )
                },
                t,
            )
            .text_color(t.c("danger")),
        );
    }

    let submit_label = if info.pushes_first {
        t.tr("Push & create PR", "推送并创建 PR")
    } else {
        t.tr("Create PR", "创建 PR")
    };

    form = form.child(
        row()
            .w_full()
            .flex_wrap()
            .gap(px(8.))
            .pt(px(2.))
            .child(
                checkbox(
                    "git-pr-draft-toggle",
                    if draft_pr {
                        CheckState::All
                    } else {
                        CheckState::None
                    },
                    false,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.live_git.toggle_pr_draft();
                    cx.notify();
                })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(80.))
                    .text_size(px(12.))
                    .text_color(t.c("text-secondary"))
                    .child(t.tr("Create as draft", "创建为草稿")),
            )
            .child(
                pane_btn(
                    "git-pr-review-create",
                    Some("GitPullRequestIcon"),
                    submit_label,
                    true,
                    submit_disabled,
                    t,
                )
                .when(!submit_disabled, |d| {
                    d.on_click(cx.listener(|this, _, _, cx| {
                        let title = this
                            .live_git
                            .draft
                            .pr
                            .title_input
                            .as_ref()
                            .map(|inp| inp.read(cx).value().to_string())
                            .unwrap_or_default();
                        let body = this
                            .live_git
                            .draft
                            .pr
                            .body_input
                            .as_ref()
                            .map(|inp| inp.read(cx).value().to_string())
                            .unwrap_or_default();
                        this.live_git.submit_create_pr(&title, &body);
                        cx.notify();
                    }))
                }),
            ),
    );

    col().flex_1().min_h_0().w_full().child(
        div()
            .id("git-live-pr-form-scroll")
            .size_full()
            .overflow_y_scrollbar()
            .child(
                col()
                    .w_full()
                    .gap(px(10.))
                    .child(form)
                    .when(info.provider == HostingProvider::Github, |d| {
                        d.child(render_references_section(state, t, cx))
                    }),
            ),
    )
}

fn render_merge_section(
    state: &State,
    pr: &crate::git_live::pr::PullRequestInfo,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let merge = state.active_merge_state();
    let loading = state.pending_request() == Some(Request::MergeOptions);
    let writing = state.writing();

    let mut sec = col()
        .w_full()
        .gap(px(8.))
        .pt(px(8.))
        .border_t_1()
        .border_color(t.c("border-subtle"));

    if loading {
        return sec.child(hint(
            t.tr("Checking merge options…", "正在检查合并选项…"),
            t,
        ));
    }

    if merge.unsupported {
        return sec.child(hint(
            t.tr(
                "Merging from Oinas is not supported by this host version.",
                "当前宿主版本暂不支持直接合并。",
            ),
            t,
        ));
    }

    if merge.failed {
        return sec.child(
            row()
                .w_full()
                .gap(px(6.))
                .child(
                    hint(
                        t.tr("Could not check merge options.", "无法获取合并选项。"),
                        t,
                    )
                    .flex_1()
                    .text_color(t.c("danger")),
                )
                .child(
                    pane_btn(
                        "git-pr-merge-retry",
                        Some("RefreshIcon"),
                        t.tr("Retry", "重试"),
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_git.request_merge_options();
                        cx.notify();
                    })),
                ),
        );
    }

    let Some(opts) = &merge.options else {
        return sec.child(
            row().w_full().justify_between().child(
                pane_btn(
                    "git-pr-load-merge",
                    Some("RefreshIcon"),
                    t.tr("Check mergeability", "检查可合并状态"),
                    false,
                    writing,
                    t,
                )
                .when(!writing, |d| {
                    d.on_click(cx.listener(|this, _, _, cx| {
                        this.live_git.request_merge_options();
                        cx.notify();
                    }))
                }),
            ),
        );
    };

    if let Some((reason, blocker)) = merge.last_failure {
        sec = sec.child(
            row()
                .w_full()
                .gap(px(6.))
                .p(px(8.))
                .rounded(px(8.))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("danger"))
                .child(icon("Alert02Icon", 14., t.c("danger")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.5))
                        .text_color(t.c("danger"))
                        .child(merge_failure_text(reason, blocker, t)),
                ),
        );
    }

    if let Some(blocker) = opts.blocker {
        sec = sec.child(
            row()
                .w_full()
                .gap(px(6.))
                .p(px(8.))
                .rounded(px(8.))
                .bg(t.c("bg-subtle"))
                .child(icon("Alert02Icon", 14., t.c("warning")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.5))
                        .text_color(t.c("text-secondary"))
                        .child(merge_blocker_text(blocker, t)),
                ),
        );
    }

    let selected = merge.resolved_method();
    if opts.methods.len() > 1 {
        let mut method_row = row().w_full().flex_wrap().gap(px(5.));
        for &method in &opts.methods {
            let active = selected == Some(method);
            let id: SharedString = format!("git-pr-merge-method-{}", method.as_str()).into();
            method_row = method_row.child(
                pane_btn(
                    id,
                    None,
                    merge_method_label(method, pr.provider, t),
                    active,
                    writing,
                    t,
                )
                .when(!writing, |d| {
                    d.on_click(cx.listener(move |this, _, _, cx| {
                        this.live_git.select_merge_method(method);
                        cx.notify();
                    }))
                }),
            );
        }
        sec = sec.child(method_row);
    }

    let can_merge = !writing && merge.can_merge();
    let merge_label = if let Some(method) = selected {
        let m = merge_method_label(method, pr.provider, t);
        if pr.provider == HostingProvider::Gitlab {
            format!("{m} MR")
        } else {
            format!("{m} PR")
        }
    } else {
        t.tr("Merge pull request", "合并拉取请求").to_owned()
    };

    sec.child(
        row().w_full().gap(px(6.)).child(
            pane_btn(
                "git-pr-merge-btn",
                Some("GitPullRequestIcon"),
                merge_label,
                pr.is_ready_to_merge(opts.blocker),
                !can_merge,
                t,
            )
            .when(can_merge, |d| {
                d.on_click(cx.listener(|this, _, _, cx| {
                    this.live_git.review_merge_pr();
                    cx.notify();
                }))
            }),
        ),
    )
}

fn render_pr(
    state: &State,
    pr: &crate::git_live::pr::PullRequestInfo,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let done = pr.is_done();
    let prefix = match pr.provider {
        HostingProvider::Github => "#",
        HostingProvider::Gitlab => "!",
    };
    let (state_label, state_tone) = match pr.state {
        PrState::Open => (t.tr("Open", "开放中"), "success"),
        PrState::Draft => (t.tr("Draft", "草稿"), "text-secondary"),
        PrState::Merged => (t.tr("Merged", "已合并"), "project-icon-purple"),
        PrState::Closed => (t.tr("Closed", "已关闭"), "danger"),
    };
    let review_badge = (!done)
        .then_some(pr.review)
        .flatten()
        .map(|review| match review {
            PrReview::Approved => (t.tr("Approved", "已批准"), "success"),
            PrReview::ChangesRequested => (t.tr("Changes requested", "需修改"), "danger"),
            PrReview::ReviewRequired => (t.tr("Review required", "待评审"), "warning"),
        });
    let merge_badge = (!done).then(|| match pr.mergeable {
        PrMergeable::Clean => (t.tr("Ready to merge", "可合并"), "success"),
        PrMergeable::Conflicting => (t.tr("Has conflicts", "存在冲突"), "danger"),
        PrMergeable::Blocked => (t.tr("Merge blocked", "合并受阻"), "warning"),
        PrMergeable::Unknown => (
            t.tr("Merge status unknown", "合并状态未知"),
            "text-tertiary",
        ),
    });

    let mut card = col()
        .w_full()
        .gap(px(10.))
        .p(px(12.))
        .rounded(px(12.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-default"))
        .child(
            row()
                .w_full()
                .flex_wrap()
                .gap(px(6.))
                .child(icon("GitPullRequestIcon", 15., t.c(state_tone)))
                .child(
                    div()
                        .font_family(MONO_FONT)
                        .text_size(px(12.))
                        .text_color(t.c("text-tertiary"))
                        .child(format!("{prefix}{}", pr.number)),
                )
                .child(pill(state_label, state_tone, t))
                .when_some(review_badge, |d, (label, tone)| {
                    d.child(pill(label, tone, t))
                })
                .when_some(merge_badge, |d, (label, tone)| {
                    d.child(pill(label, tone, t))
                })
                .child(div().flex_1())
                .child(pr_refresh_btn(t, cx)),
        )
        .child(
            div()
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("text-primary"))
                .child(pr.title.clone()),
        )
        .child(
            row()
                .w_full()
                .flex_wrap()
                .gap(px(8.))
                .child(
                    div()
                        .font_family(MONO_FONT)
                        .text_size(px(11.5))
                        .text_color(t.c("text-secondary"))
                        .child(format!("{} ← {}", pr.base, pr.head)),
                )
                .when_some(pr.author.clone(), |d, author| {
                    let initials = avatar::fallback_author_initials(&author);
                    let palette = avatar::fallback_palette_index(&author);
                    let avatar_el = commit_author_avatar(
                        &author,
                        &initials,
                        palette,
                        state.avatar_image(&author),
                        18.,
                        t,
                    );
                    d.child(
                        row()
                            .gap(px(5.))
                            .items_center()
                            .child(avatar_el)
                            .child(hint(format!("@{author}"), t))
                            .when(pr.author_bot, |b| b.child(pill("bot", "text-tertiary", t))),
                    )
                }),
        )
        .child(
            row()
                .w_full()
                .flex_wrap()
                .gap(px(8.))
                .child(line_counts(pr.additions, pr.deletions, t))
                .child(hint(
                    if t.zh {
                        format!("{} 个文件", pr.changed_files)
                    } else if pr.changed_files == 1 {
                        "1 file".to_owned()
                    } else {
                        format!("{} files", pr.changed_files)
                    },
                    t,
                )),
        );

    if let Some(url) = pr.canonical_url.clone() {
        let pr_ref_item = (pr.provider == HostingProvider::Github)
            .then(|| state.active_github_repo())
            .flatten()
            .map(|repo| ReferenceItem {
                kind: ReferenceKind::Pull,
                owner: repo.owner,
                repo: repo.repo,
                number: pr.number,
                title: pr.title.clone(),
                url: url.clone(),
                state: match pr.state {
                    PrState::Open => "open",
                    PrState::Draft => "draft",
                    PrState::Merged => "merged",
                    PrState::Closed => "closed",
                }
                .to_owned(),
                updated_at: pr.updated_at,
            });
        card = card.child(
            row()
                .w_full()
                .flex_wrap()
                .gap(px(6.))
                .when_some(pr_ref_item, |el, item| {
                    el.child(
                        pane_btn(
                            "git-pr-insert-ref",
                            Some("GitPullRequestIcon"),
                            if t.zh {
                                format!("引用 #{}", pr.number)
                            } else {
                                format!("Reference #{}", pr.number)
                            },
                            false,
                            false,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.insert_git_reference_into_composer(&item, window, cx);
                            },
                        )),
                    )
                })
                .child(
                    pane_btn(
                        "git-pr-copy-link",
                        Some("Copy01Icon"),
                        t.tr("Copy link", "复制链接"),
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
                        this.notice(
                            this.theme
                                .tr("Copied pull request link", "已复制拉取请求链接"),
                            cx,
                        );
                    })),
                ),
        );
    }

    if !done && pr.state == PrState::Open {
        card = card.child(render_merge_section(state, pr, t, cx));
    }

    if !done {
        let (checks_label, checks_tone) = match pr.checks.state {
            ChecksState::Passing => (t.tr("Checks passing", "检查已通过"), "success"),
            ChecksState::Failing => (t.tr("Checks failing", "检查失败"), "danger"),
            ChecksState::Pending => (t.tr("Checks running", "检查进行中"), "warning"),
            ChecksState::None => (t.tr("No checks", "无 CI 检查"), "text-tertiary"),
        };
        let counts_summary = if t.zh {
            format!(
                "通过 {} · 失败 {} · 进行中 {}",
                pr.checks.passed, pr.checks.failed, pr.checks.pending
            )
        } else {
            format!(
                "{} passed · {} failed · {} pending",
                pr.checks.passed, pr.checks.failed, pr.checks.pending
            )
        };

        let mut checks_box = col()
            .w_full()
            .gap(px(6.))
            .pt(px(8.))
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .child(
                row()
                    .w_full()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c(checks_tone))
                            .child(checks_label),
                    )
                    .child(div().flex_1())
                    .when(pr.checks.state != ChecksState::None, |d| {
                        d.child(hint(counts_summary, t))
                    }),
            );

        if pr.checks.unknown {
            checks_box = checks_box.child(
                hint(
                    t.tr(
                        "Some check results could not be read from the host.",
                        "部分检查结果未能完整读取。",
                    ),
                    t,
                )
                .text_color(t.c("warning")),
            );
        }

        for (idx, run) in pr.checks.runs.iter().enumerate() {
            let (run_icon, run_tone) = match run.outcome {
                CheckOutcome::Passed => ("CheckmarkCircle02Icon", "success"),
                CheckOutcome::Failed => ("CancelCircleIcon", "danger"),
                CheckOutcome::Pending => ("Clock01Icon", "warning"),
            };
            let id: SharedString = format!("git-pr-run-{idx}").into();
            let run_url = run.canonical_url.clone();
            checks_box = checks_box.child(
                row()
                    .id(id)
                    .w_full()
                    .gap(px(6.))
                    .py(px(2.))
                    .child(icon(run_icon, 13., t.c(run_tone)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(t.c("text-secondary"))
                            .child(run.name.clone()),
                    )
                    .when_some(run_url, |d, url| {
                        d.child(
                            icon_tool_btn(("git-pr-run-copy", idx), "Copy01Icon", false, false, t)
                                .tooltip(move |window, cx| {
                                    Tooltip::new(t.tr("Copy check link", "复制检查链接"))
                                        .build(window, cx)
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
                                    this.notice(
                                        this.theme.tr("Copied check link", "已复制检查链接"),
                                        cx,
                                    );
                                })),
                        )
                    }),
            );
        }

        if let Some(failed_name) = pr.first_failed_check() {
            checks_box = checks_box.child(
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(px(6.))
                    .mt(px(4.))
                    .p(px(8.))
                    .rounded(px(8.))
                    .bg(t.c("bg-subtle"))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(120.))
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(t.c("danger"))
                            .child(if t.zh {
                                format!("失败检查：{failed_name}")
                            } else {
                                format!("Failing check: {failed_name}")
                            }),
                    )
                    .child(
                        pane_btn(
                            "git-pr-handoff-failed",
                            Some("SparklesIcon"),
                            t.tr("Prefill in composer", "预填到输入框"),
                            false,
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.prefill_failed_pr_check(window, cx);
                        })),
                    ),
            );
        }

        card = card.child(checks_box);
    }

    col().flex_1().min_h_0().w_full().child(
        div()
            .id("git-live-pr-scroll")
            .size_full()
            .overflow_y_scrollbar()
            .child(
                col()
                    .w_full()
                    .gap(px(10.))
                    .child(card)
                    .when(pr.provider == HostingProvider::Github, |d| {
                        d.child(render_references_section(state, t, cx))
                    }),
            ),
    )
}

fn render_references_section(state: &State, t: Theme, cx: &Context<Workbench>) -> Div {
    let refs = &state.references;
    let open = refs.open;
    let loading = refs.loading;

    let mut box_div = col()
        .w_full()
        .p(px(10.))
        .gap(px(8.))
        .rounded(px(12.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-default"))
        .child(
            row()
                .w_full()
                .gap(px(6.))
                .child(
                    row()
                        .id("git-pr-refs-toggle")
                        .flex_1()
                        .min_w_0()
                        .h(px(24.))
                        .gap(px(6.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_git.toggle_references_panel();
                            if this.live_git.references.open && !this.live_git.references.loaded {
                                let query = this
                                    .live_git
                                    .draft
                                    .ref_search_input
                                    .as_ref()
                                    .map(|inp| inp.read(cx).value().to_string())
                                    .unwrap_or_else(|| this.live_git.references.query.clone());
                                this.search_git_references(&query, cx);
                            } else {
                                cx.notify();
                            }
                        }))
                        .child(crate::ui::chevron(
                            "live-git-refs-chev",
                            open,
                            11.,
                            t.c("text-placeholder"),
                            t,
                        ))
                        .child(icon("Search01Icon", 13., t.c("text-tertiary")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(t.tr("Issues & PRs (#)", "Issue 与 PR 引用 (#)")),
                        ),
                )
                .when(open, |d| {
                    d.child(
                        icon_tool_btn("git-pr-refs-refresh", "RefreshIcon", false, loading, t)
                            .tooltip(move |window, cx| {
                                Tooltip::new(t.tr("Refresh references", "刷新引用列表"))
                                    .build(window, cx)
                            })
                            .when(!loading, |b| {
                                b.on_click(cx.listener(|this, _, _, cx| {
                                    let query = this
                                        .live_git
                                        .draft
                                        .ref_search_input
                                        .as_ref()
                                        .map(|inp| inp.read(cx).value().to_string())
                                        .unwrap_or_default();
                                    this.search_git_references(&query, cx);
                                }))
                            }),
                    )
                }),
        );

    if !open {
        return box_div;
    }

    if let Some(input) = &state.draft.ref_search_input {
        box_div = box_div.child(
            row()
                .w_full()
                .gap(px(5.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(px(28.))
                        .px(px(7.))
                        .flex()
                        .items_center()
                        .rounded(px(6.))
                        .bg(t.c("bg-app"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .child(
                            Input::new(input)
                                .with_size(Size::XSmall)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .text_size(px(12.))
                                .text_color(t.c("text-primary")),
                        ),
                )
                .child(
                    pane_btn(
                        "git-pr-refs-search-btn",
                        Some("Search01Icon"),
                        t.tr("Search", "搜索"),
                        false,
                        loading,
                        t,
                    )
                    .when(!loading, |d| {
                        d.on_click(cx.listener(|this, _, _, cx| {
                            let query = this
                                .live_git
                                .draft
                                .ref_search_input
                                .as_ref()
                                .map(|inp| inp.read(cx).value().to_string())
                                .unwrap_or_default();
                            this.search_git_references(&query, cx);
                        }))
                    }),
                ),
        );
    }

    let github_repos = state.github_repositories();
    if github_repos.len() > 1 {
        let mut repo_row = row().w_full().flex_wrap().gap(px(4.));
        repo_row = repo_row.child(
            div()
                .id("git-pr-refs-repo-all")
                .px(px(7.))
                .py(px(2.))
                .rounded(px(999.))
                .cursor_pointer()
                .bg(t.c("bg-subtle"))
                .hover(|s| s.bg(t.c("bg-hover")))
                .text_size(px(11.))
                .text_color(t.c("text-secondary"))
                .on_click(cx.listener(|this, _, _, cx| {
                    let query = this
                        .live_git
                        .draft
                        .ref_search_input
                        .as_ref()
                        .map(|inp| inp.read(cx).value().to_string())
                        .unwrap_or_default();
                    this.search_git_references(&query, cx);
                }))
                .child(t.tr("All repos", "全部仓库")),
        );
        for (idx, repo) in github_repos.iter().enumerate() {
            let duplicate_name = github_repos
                .iter()
                .filter(|other| other.repo.eq_ignore_ascii_case(&repo.repo))
                .count()
                > 1;
            let chip_label = if duplicate_name {
                repo.slug()
            } else {
                repo.repo.clone()
            };
            let owner = repo.owner.clone();
            let repo_name = repo.repo.clone();
            repo_row = repo_row.child(
                div()
                    .id(("git-pr-refs-repo", idx))
                    .max_w(px(150.))
                    .px(px(7.))
                    .py(px(2.))
                    .rounded(px(999.))
                    .cursor_pointer()
                    .truncate()
                    .bg(t.c("bg-subtle"))
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .text_size(px(11.))
                    .text_color(t.c("text-secondary"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let query = this
                            .live_git
                            .draft
                            .ref_search_input
                            .as_ref()
                            .map(|inp| inp.read(cx).value().to_string())
                            .unwrap_or_default();
                        this.search_git_references_for(&owner, &repo_name, &query, cx);
                    }))
                    .child(SharedString::from(chip_label)),
            );
        }
        box_div = box_div.child(repo_row);
    }

    if loading && refs.items.is_empty() {
        return box_div.child(hint(
            t.tr("Searching issues & pull requests…", "正在搜索 Issue 与 PR…"),
            t,
        ));
    }

    if let Some(reason) = refs.unavailable {
        let msg = match reason {
            ReferenceUnavailableReason::GhMissing => t.tr(
                "Install GitHub CLI (gh) to search issues and PRs.",
                "请先安装 GitHub CLI (gh) 以搜索 Issue 与 PR。",
            ),
            ReferenceUnavailableReason::GhSignedOut => t.tr(
                "Sign in to GitHub CLI (gh auth login) to search references.",
                "请先登录 GitHub CLI（gh auth login）以搜索引用。",
            ),
            ReferenceUnavailableReason::Timeout => t.tr(
                "GitHub reference search timed out. Try again.",
                "搜索超时，请重试。",
            ),
            ReferenceUnavailableReason::Failed => t.tr(
                "Could not load GitHub references.",
                "无法加载 GitHub 引用列表。",
            ),
        };
        return box_div.child(hint(msg, t).text_color(t.c("warning")));
    }

    if refs.partial_failure {
        box_div = box_div.child(
            hint(
                t.tr(
                    "Some repositories could not be queried.",
                    "部分仓库的引用未能加载。",
                ),
                t,
            )
            .text_color(t.c("warning")),
        );
    }

    if refs.items.is_empty() {
        return box_div.child(hint(
            if refs.query.is_empty() {
                t.tr(
                    "No recent issues or pull requests.",
                    "暂无近期 Issue 或 PR。",
                )
            } else {
                t.tr(
                    "No matching issues or pull requests.",
                    "没有匹配的 Issue 或 PR。",
                )
            },
            t,
        ));
    }

    let current_repo = state.active_github_repo();
    let multi_repo = state.github_repositories().len() > 1;
    let mut list_col = col().w_full().gap(px(3.));
    for (idx, item) in refs.items.iter().take(20).enumerate() {
        let item_for_insert = item.clone();
        let url_for_copy = item.url.clone();
        let (kind_icon, tone) = match (item.kind, item.state.as_str()) {
            (ReferenceKind::Pull, "open") => ("GitPullRequestIcon", "success"),
            (ReferenceKind::Pull, "draft") => ("GitPullRequestIcon", "text-tertiary"),
            (ReferenceKind::Pull, "merged") => ("GitPullRequestIcon", "project-icon-purple"),
            (ReferenceKind::Pull, _) => ("GitPullRequestIcon", "danger"),
            (ReferenceKind::Issue, "open") => ("CheckmarkCircle02Icon", "success"),
            (ReferenceKind::Issue, "completed") => ("CheckmarkCircle02Icon", "project-icon-purple"),
            (ReferenceKind::Issue, _) => ("CancelCircleIcon", "text-tertiary"),
        };
        let label = if multi_repo
            && current_repo
                .as_ref()
                .is_none_or(|cur| !cur.same_repo(&item.owner, &item.repo))
        {
            format!("{}#{}", item.repo_slug(), item.number)
        } else {
            item.short_label()
        };
        let row_id: SharedString = format!("git-pr-ref-item-{idx}").into();
        let copy_id: SharedString = format!("git-pr-ref-copy-{idx}").into();
        list_col = list_col.child(
            row()
                .w_full()
                .gap(px(4.))
                .items_center()
                .child(
                    row()
                        .id(row_id)
                        .flex_1()
                        .min_w_0()
                        .min_h(px(28.))
                        .px(px(6.))
                        .py(px(3.))
                        .gap(px(6.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .tooltip(move |window, cx| {
                            Tooltip::new(t.tr("Insert reference into composer", "插入引用到输入框"))
                                .build(window, cx)
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.insert_git_reference_into_composer(&item_for_insert, window, cx);
                        }))
                        .child(icon(kind_icon, 13., t.c(tone)))
                        .child(
                            div()
                                .flex_none()
                                .font_family(MONO_FONT)
                                .text_size(px(11.))
                                .text_color(t.c("text-tertiary"))
                                .child(label),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(t.c("text-primary"))
                                .child(item.title.clone()),
                        ),
                )
                .child(
                    icon_tool_btn(copy_id, "Copy01Icon", false, false, t)
                        .tooltip(move |window, cx| {
                            Tooltip::new(t.tr("Copy link", "复制链接")).build(window, cx)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(url_for_copy.clone()));
                            this.notice(this.theme.tr("Copied link", "已复制链接"), cx);
                        })),
                ),
        );
    }

    box_div.child(list_col)
}
