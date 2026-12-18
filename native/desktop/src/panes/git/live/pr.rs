use super::{
    CheckState, MONO_FONT, checkbox, empty, hint, icon_tool_btn, line_counts, pane_btn,
    sections::{pill, retry_empty},
};
use crate::{
    Workbench,
    git_live::{
        CheckOutcome, ChecksState, HostingProvider, MAX_PR_BODY_CHARS, MAX_PR_TITLE_CHARS,
        PrBlockReason, PrMergeable, PrReview, PrState, PullRequestView, Request, State, ToolState,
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
    let Some(view) = &state.pr else {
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
        } => render_tool_unavailable(*provider, *tool_state, login_command, t, cx),
        PullRequestView::None(info) => render_none(state, info, t, cx),
        PullRequestView::Pr(pr) => render_pr(pr, t, cx),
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
            "请先手动推送当前分支到 GitHub，再创建拉取请求。",
        ),
        PrBlockReason::OutOfSync => t.tr(
            "Branch is not in sync with upstream. Push or pull first so remote matches HEAD.",
            "当前分支与上游未同步（存在未推送或待拉取提交），请先同步后再创建拉取请求。",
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
        .or_else(|| state.repo().and_then(|r| r.branch.clone()))
        .unwrap_or_else(|| t.tr("HEAD", "当前分支").to_owned());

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

    if let Some(reason) = info.block_reason {
        form = form.child(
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
                        .child(block_reason_text(reason, t)),
                ),
        );
    } else if same_branch {
        form = form.child(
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
                        .child(t.tr(
                            "Choose a base branch different from the current head branch.",
                            "目标基底分支不能与当前源分支相同，请选择其他分支。",
                        )),
                ),
        );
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
                        d.child(icon(
                            if base_menu_open {
                                "ArrowUp01Icon"
                            } else {
                                "ArrowDown01Icon"
                            },
                            11.,
                            t.c("text-placeholder"),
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
                    t.tr("Create PR", "创建 PR"),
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
                        this.live_git.review_create_pr(&title, &body);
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
            .child(form),
    )
}

fn render_pr(pr: &crate::git_live::pr::PullRequestInfo, t: Theme, cx: &Context<Workbench>) -> Div {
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
                    d.child(hint(format!("@{author}"), t))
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
        card = card.child(
            row().w_full().gap(px(6.)).child(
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

        for (idx, run) in pr.checks.runs.iter().enumerate() {
            let (run_icon, run_tone) = match run.outcome {
                CheckOutcome::Passed => ("CheckmarkCircle02Icon", "success"),
                CheckOutcome::Failed => ("CancelCircleIcon", "danger"),
                CheckOutcome::Pending => ("Clock01Icon", "warning"),
            };
            let id: SharedString = format!("git-pr-run-{idx}").into();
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
                    ),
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
            .child(card),
    )
}
