mod pr;
mod repositories;
mod sections;

use super::{
    CheckState, MONO_FONT, checkbox, file_name, git_line_tab, icon_tool_btn, line_bar, line_counts,
    pane_btn, parent_folder,
};
use crate::{
    Workbench,
    git_live::{Change, Confirmation, Diff, Page, Repo, Request, Snapshot, State},
    ui::{Theme, col, icon, row},
};
use gpui::{
    AnyElement, ClipboardItem, Context, Div, FontWeight, ListHorizontalSizingBehavior, Window, div,
    list, prelude::*, px, uniform_list,
};
use gpui_component::{
    Sizable as _, Size, input::Textarea, scroll::ScrollableElement as _, tooltip::Tooltip,
};
use std::ops::Range;

pub(super) fn render(
    this: &mut Workbench,
    width: f32,
    height: f32,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    this.ensure_git_pane(window, cx);
    let t = this.theme;
    let state = &this.live_git;
    let session = this.sessions.get(this.active);
    let workspace_folder = session.and_then(|s| s.workspace_folder());
    let worktree = session.and_then(|s| s.worktree.as_ref());
    let has_worktree = this.services_ready()
        && worktree.is_some_and(|wt| !wt.path.is_empty() && !wt.branch.is_empty());
    let root = col()
        .w(px(width))
        .h(px(height))
        .bg(t.c("bg-app"))
        .text_color(t.c("text-primary"))
        .text_size(px(t.ui))
        .overflow_hidden();
    let body = if !this.services_ready() {
        let error = this.live.as_ref().and_then(|l| l.error.as_deref());
        let msg = crate::host::live::label(error.unwrap_or("connecting"), t);
        empty(msg, error.is_some(), false, t, cx)
    } else if workspace_folder.is_none() {
        if let Some(wt) = worktree {
            worktree_unavailable(wt.state.as_str(), has_worktree, t, cx)
        } else {
            empty(
                t.tr("Choose a project to start.", "请选择一个本地项目。"),
                false,
                false,
                t,
                cx,
            )
        }
    } else {
        match &state.status {
            None if state.writing() => empty(
                t.tr(
                    "Waiting for Git operation to finish…",
                    "等待当前 Git 操作完成…",
                ),
                false,
                false,
                t,
                cx,
            )
            .when(has_worktree, |d| d.child(worktree_info_btn(t, cx))),
            None if state.failure.is_some() => empty(
                t.tr("Could not load Git status.", "无法读取 Git 状态。"),
                true,
                true,
                t,
                cx,
            )
            .when(has_worktree, |d| d.child(worktree_info_btn(t, cx))),
            None => empty(
                t.tr("Loading Git status…", "正在读取 Git 状态…"),
                false,
                false,
                t,
                cx,
            )
            .when(has_worktree, |d| d.child(worktree_info_btn(t, cx))),
            Some(Snapshot::Empty) => {
                if let Some(sub) = &state.active_subrepo {
                    repositories::subrepo_workspace(state, sub, has_worktree, width, height, t, cx)
                } else if let Some(container) =
                    repositories::container_root(state, has_worktree, width, t, cx)
                {
                    container
                } else {
                    empty(
                        t.tr("Not a Git repository", "不是 Git 仓库"),
                        false,
                        true,
                        t,
                        cx,
                    )
                    .when(state.repositories_loading(), |d| {
                        d.child(hint(
                            t.tr("Checking nested repositories…", "正在查找子仓库…"),
                            t,
                        ))
                    })
                    .when(has_worktree, |d| d.child(worktree_info_btn(t, cx)))
                }
            }
            Some(Snapshot::Stale) => empty(
                t.tr("Couldn’t refresh Git status.", "无法刷新 Git 状态。"),
                true,
                true,
                t,
                cx,
            )
            .when(has_worktree, |d| d.child(worktree_info_btn(t, cx))),
            Some(Snapshot::Repo(repo)) => {
                if let Some(pending) = &state.confirmation {
                    confirmation(state, repo, pending, t, cx)
                } else if let Some(sub) = &state.active_subrepo {
                    repositories::subrepo_workspace(state, sub, has_worktree, width, height, t, cx)
                } else {
                    workspace(state, repo, has_worktree, width, height, t, cx)
                }
            }
        }
    };
    // Keep a usable area for the file list when the pane is below a split.
    if height < 320. && (state.repo().is_some() || state.active_subrepo.is_some()) {
        root.child(
            div()
                .id("git-short-pane")
                .size_full()
                .overflow_y_scrollbar()
                .child(body.flex_none().h(px(320.))),
        )
        .into_any_element()
    } else {
        root.child(body).into_any_element()
    }
}

fn worktree_unavailable(state: &str, inspectable: bool, t: Theme, cx: &Context<Workbench>) -> Div {
    let (failed, primary_action, title, detail, action_label) = match state {
        "creating" => (
            false,
            false,
            t.tr("Creating isolated worktree…", "正在创建独立工作树…"),
            t.tr(
                "Git stays paused until the worktree is ready. It will not fall back to the main repository.",
                "独立工作树就绪前 Git 保持暂停，不会回退到主仓库。",
            ),
            t.tr("Check worktree setup", "查看工作树状态"),
        ),
        "setup" => (
            false,
            false,
            t.tr("Running worktree setup…", "正在初始化工作树…"),
            t.tr(
                "Git is unavailable while setup runs. Inspect progress or logs in Worktree info.",
                "工作树初始化完成前不可使用 Git，可在工作树信息中查看进度与日志。",
            ),
            t.tr("Inspect setup", "查看初始化状态"),
        ),
        "setup-failed" => (
            true,
            true,
            t.tr("Worktree setup failed", "工作树初始化失败"),
            t.tr(
                "Git stays blocked on this worktree instead of falling back to the main repository. Inspect logs or retry setup.",
                "为避免误操作主仓库，Git 不会回退到主仓。请查看日志、重试或跳过初始化。",
            ),
            t.tr("Inspect & retry setup", "检查并重试初始化"),
        ),
        "missing" | "removed" | "gone" => (
            true,
            false,
            t.tr("Isolated worktree unavailable", "独立工作树不可用"),
            t.tr(
                "The bound worktree directory is missing or removed. Git will not fall back to the main repository.",
                "当前会话绑定的工作树目录已缺失或移除，Git 不会静默回退到主仓库。",
            ),
            t.tr("Worktree info", "工作树信息"),
        ),
        _ => (
            true,
            false,
            t.tr("Worktree workspace unavailable", "工作树目录不可用"),
            t.tr(
                "The session worktree is not ready or its metadata is incomplete. Git will not fall back to the main repository.",
                "会话工作树尚未就绪或信息不完整，Git 不会回退到主仓库。",
            ),
            t.tr("Worktree info", "工作树信息"),
        ),
    };
    col()
        .flex_1()
        .min_h_0()
        .w_full()
        .p(px(16.))
        .gap(px(10.))
        .items_center()
        .justify_center()
        .child(icon(
            if failed { "Alert02Icon" } else { "GitForkIcon" },
            20.,
            t.c(if failed { "danger" } else { "text-disabled" }),
        ))
        .child(
            div()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-primary"))
                .child(title),
        )
        .child(
            div()
                .max_w(px(280.))
                .text_size(px(11.5))
                .text_color(t.c("text-tertiary"))
                .child(detail),
        )
        .when(inspectable, |d| {
            d.child(
                pane_btn(
                    "git-worktree-unavailable-inspect",
                    Some("GitForkIcon"),
                    action_label,
                    primary_action,
                    false,
                    t,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_live_worktree_info(window, cx);
                })),
            )
        })
}

fn worktree_info_btn(t: Theme, cx: &Context<Workbench>) -> gpui::Stateful<Div> {
    pane_btn(
        "git-empty-worktree-info",
        Some("GitForkIcon"),
        t.tr("Worktree info", "工作树信息"),
        false,
        false,
        t,
    )
    .on_click(cx.listener(|this, _, window, cx| {
        this.open_live_worktree_info(window, cx);
    }))
}

fn empty(
    message: &'static str,
    failed: bool,
    refresh: bool,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    col()
        .flex_1()
        .min_h_0()
        .w_full()
        .p(px(16.))
        .gap(px(10.))
        .items_center()
        .justify_center()
        .child(icon(
            if failed {
                "Alert02Icon"
            } else {
                "GitBranchIcon"
            },
            20.,
            t.c(if failed { "danger" } else { "text-disabled" }),
        ))
        .child(
            div()
                .text_size(px(12.5))
                .text_color(t.c("text-secondary"))
                .child(message),
        )
        .when(refresh, |d| {
            d.child(
                pane_btn(
                    "git-retry",
                    Some("RefreshIcon"),
                    t.tr("Refresh", "刷新"),
                    false,
                    false,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.live_git.refresh();
                    cx.notify();
                })),
            )
        })
}

fn branch_label(repo: &Repo, t: Theme) -> String {
    if repo.detached {
        let oid = repo
            .oid
            .as_deref()
            .unwrap_or_default()
            .chars()
            .take(8)
            .collect::<String>();
        format!("{} {oid}", t.tr("Detached HEAD", "HEAD 已分离"))
    } else {
        repo.branch
            .clone()
            .unwrap_or_else(|| t.tr("No commits yet", "尚无提交").to_owned())
    }
}

fn hint(text: impl Into<gpui::SharedString>, t: Theme) -> Div {
    div()
        .min_w_0()
        .truncate()
        .text_size(px(11.5))
        .text_color(t.c("text-tertiary"))
        .child(text.into())
}

fn workspace(
    state: &State,
    repo: &Repo,
    has_worktree: bool,
    width: f32,
    height: f32,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let on_changes = state.page == Page::Changes;
    let on_commits = matches!(
        state.page,
        Page::Commits
            | Page::Commit {
                from_graph: false,
                ..
            }
    );
    let on_graph = matches!(
        state.page,
        Page::Graph
            | Page::Commit {
                from_graph: true,
                ..
            }
    );
    let on_pr = state.page == Page::PullRequest;
    let branches = state.page == Page::Branches;
    let label = branch_label(repo, t);
    let count = repo.files.len() + repo.omitted;
    let tabs = row()
        .w_full()
        .flex_none()
        .h(px(34.))
        .gap(px(if width >= 340. { 12. } else { 8. }))
        .px(px(10.))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .child(git_line_tab(
            "git-tab-changes",
            t.tr("Changes", "更改"),
            (count > 0 && width >= 320.).then(|| count.to_string()),
            on_changes,
            t,
            cx.listener(|this, _, _, cx| {
                this.live_git.navigate(Page::Changes);
                cx.notify();
            }),
        ))
        .child(git_line_tab(
            "git-tab-commits",
            t.tr("Commits", "提交"),
            (!repo.commits.is_empty() && width >= 380.).then(|| repo.commits.len().to_string()),
            on_commits,
            t,
            cx.listener(|this, _, _, cx| {
                this.live_git.navigate(Page::Commits);
                cx.notify();
            }),
        ))
        .child(git_line_tab(
            "git-tab-graph",
            t.tr("Graph", "分支图"),
            None,
            on_graph,
            t,
            cx.listener(|this, _, _, cx| {
                this.live_git.navigate(Page::Graph);
                cx.notify();
            }),
        ))
        .child(git_line_tab(
            "git-tab-pr",
            if width >= 410. {
                t.tr("Pull request", "PR")
            } else {
                t.tr("PR", "PR")
            },
            None,
            on_pr,
            t,
            cx.listener(|this, _, _, cx| {
                this.live_git.navigate(Page::PullRequest);
                cx.notify();
            }),
        ))
        .child(div().flex_1())
        .when(has_worktree, |d| {
            d.child(
                icon_tool_btn("git-worktree-info", "GitForkIcon", false, false, t)
                    .tooltip(move |window, cx| {
                        Tooltip::new(t.tr("Worktree info", "工作树信息")).build(window, cx)
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_live_worktree_info(window, cx);
                    })),
            )
        })
        .when_some(repo.branch.clone().filter(|_| width >= 330.), |d, name| {
            d.child(
                icon_tool_btn("git-copy-branch", "Copy01Icon", false, false, t)
                    .tooltip(move |window, cx| {
                        Tooltip::new(t.tr("Copy branch name", "复制分支名")).build(window, cx)
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(name.clone()));
                        this.notice(this.theme.tr("Copied branch name", "已复制分支名"), cx);
                    })),
            )
        })
        .child(
            icon_tool_btn("git-refresh", "RefreshIcon", false, false, t)
                .tooltip(move |window, cx| Tooltip::new(t.tr("Refresh", "刷新")).build(window, cx))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.live_git.refresh();
                    cx.notify();
                })),
        );
    let header = row()
        .w_full()
        .flex_none()
        .h(px(30.))
        .gap(px(6.))
        .child(
            row()
                .id("git-branch-switcher")
                .min_w_0()
                .h(px(28.))
                .gap(px(6.))
                .px(px(8.))
                .rounded(px(8.))
                .bg(t.c("bg-subtle"))
                .cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .tooltip(move |window, cx| {
                    Tooltip::new(t.tr("Switch branch", "切换分支")).build(window, cx)
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.live_git.navigate(if branches {
                        Page::Changes
                    } else {
                        Page::Branches
                    });
                    cx.notify();
                }))
                .child(icon(
                    if repo.detached {
                        "GitCommitIcon"
                    } else {
                        "GitBranchIcon"
                    },
                    14.,
                    t.c("text-tertiary"),
                ))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(px(12.5))
                        .child(label),
                )
                .child(icon(
                    if branches {
                        "ArrowUp01Icon"
                    } else {
                        "ArrowDown01Icon"
                    },
                    12.,
                    t.c("text-placeholder"),
                )),
        )
        .child(div().flex_1())
        .when(repo.upstream.is_none() && !repo.detached, |d| {
            d.child(hint(
                if repo.oid.is_none() {
                    t.tr("No commits yet", "尚无提交")
                } else {
                    t.tr("No upstream", "无上游分支")
                },
                t,
            ))
        })
        .when_some(repo.upstream.as_ref(), |d, upstream| {
            let name = if width >= 380. {
                upstream.name.as_str()
            } else {
                ""
            };
            d.child(hint(
                format!("{name}  ↑{}  ↓{}", upstream.ahead, upstream.behind),
                t,
            ))
        });
    let blocked = if repo.conflicts != 0 {
        Some(format!(
            "{} · {}",
            t.tr("Conflicts", "冲突"),
            repo.conflicts
        ))
    } else {
        repo.operation
            .as_ref()
            .map(|op| format!("{} · {op}", t.tr("In progress", "操作进行中")))
    };
    let sync_strip = match &state.page {
        Page::Changes | Page::Commits | Page::Graph => {
            sections::remote_sync_strip(repo, width, t, cx)
        }
        _ => None,
    };
    let page = match &state.page {
        Page::Branches => branch_list(state, repo, t, cx),
        Page::Commits => commits(repo, t, cx),
        Page::Graph => sections::graph_view(state, width, t, cx),
        Page::PullRequest => pr::render(state, t, cx),
        Page::Changes | Page::Commit { .. } => changes(state, repo, width, height, t, cx),
    };
    col().size_full().min_h_0().child(tabs).child(
        col()
            .w_full()
            .flex_1()
            .min_h_0()
            .px(px(10.))
            .py(px(8.))
            .gap(px(6.))
            .when_some(repositories::switcher_bar(state, width, t, cx), |d, bar| {
                d.child(bar)
            })
            .child(header)
            .when(state.writing(), |d| {
                d.child(
                    hint(
                        t.tr(
                            "A Git operation is in progress…",
                            "有 Git 写操作正在进行中…",
                        ),
                        t,
                    )
                    .text_color(t.c("warning")),
                )
            })
            .when_some(sync_strip, |d, strip| d.child(strip))
            .when_some(blocked, |d, msg| {
                d.child(hint(msg, t).text_color(t.c("danger")))
            })
            .child(page),
    )
}

fn branch_list(state: &State, repo: &Repo, t: Theme, cx: &Context<Workbench>) -> Div {
    let Some(list) = &state.branches else {
        return if state.failure.is_some() {
            empty(
                t.tr("Could not load branches.", "无法加载分支。"),
                true,
                true,
                t,
                cx,
            )
        } else {
            empty(
                t.tr("Loading branches…", "正在加载分支…"),
                false,
                false,
                t,
                cx,
            )
        };
    };
    if list.branches.is_empty() && list.omitted == 0 {
        return empty(t.tr("No branches yet", "尚无分支"), false, false, t, cx);
    }
    let blocked = repo.blocked();
    let rows = uniform_list(
        "git-live-branches",
        list.branches.len(),
        cx.processor(move |this, range: Range<usize>, _, cx| {
            let Some(list) = &this.live_git.branches else {
                return Vec::new();
            };
            range
                .filter_map(|index| {
                    let b = list.branches.get(index)?;
                    let selectable = b.selectable && !blocked;
                    Some(
                        row()
                            .id(("git-branch", index))
                            .w_full()
                            .h(px(30.))
                            .px(px(7.))
                            .gap(px(6.))
                            .rounded(px(6.))
                            .when(b.current, |d| d.bg(t.c("bg-selected")))
                            .when(selectable, |d| {
                                d.cursor_pointer()
                                    .hover(|s| s.bg(t.c("bg-hover")))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.live_git.review_switch(index);
                                        cx.notify();
                                    }))
                            })
                            .child(icon(
                                if b.current {
                                    "Tick02Icon"
                                } else {
                                    "GitBranchIcon"
                                },
                                13.,
                                t.c("text-tertiary"),
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .child(b.name.clone()),
                            )
                            .when(b.remote, |d| d.child(hint(t.tr("Remote", "远程"), t)))
                            .when(!b.current && !b.remote && !b.selectable, |d| {
                                d.child(hint(t.tr("Unavailable", "不可切换"), t))
                            }),
                    )
                })
                .collect::<Vec<_>>()
        }),
    );
    col()
        .flex_1()
        .min_h_0()
        .w_full()
        .gap(px(5.))
        .child(hint(t.tr("Branches", "分支"), t))
        .when(list.omitted > 0, |d| {
            let count = list.omitted;
            d.child(hint(
                if t.zh {
                    format!("另有 {count} 个分支未显示")
                } else {
                    format!("{count} more branches not shown")
                },
                t,
            ))
        })
        .child(rows.w_full().flex_1().min_h_0())
}

fn commits(repo: &Repo, t: Theme, cx: &Context<Workbench>) -> Div {
    if repo.commits.is_empty() {
        return empty(
            t.tr(
                "No commits ahead of the base branch",
                "当前分支没有领先基准分支的提交",
            ),
            false,
            false,
            t,
            cx,
        );
    }
    let list = uniform_list(
        "git-live-commits",
        repo.commits.len(),
        cx.processor(move |this, range: Range<usize>, _, cx| {
            let Some(repo) = this.live_git.repo() else {
                return Vec::new();
            };
            range
                .filter_map(|index| {
                    let commit = repo.commits.get(index)?;
                    let oid = commit.oid.clone();
                    let short: String = oid.chars().take(8).collect();
                    let status = if commit.pushed {
                        t.tr("Pushed", "已推送")
                    } else {
                        t.tr("Not pushed", "未推送")
                    };
                    Some(
                        row()
                            .id(("git-live-commit", index))
                            .w_full()
                            .h(px(50.))
                            .px(px(6.))
                            .gap(px(8.))
                            .rounded(px(7.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.live_git.navigate(Page::Commit {
                                    oid: oid.clone(),
                                    from_graph: false,
                                });
                                cx.notify();
                            }))
                            .child(icon("GitCommitIcon", 14., t.c("text-tertiary")))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(3.))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(commit.subject.clone()),
                                    )
                                    .child(hint(format!("{short} · {status}"), t)),
                            )
                            .child(icon("ArrowRight01Icon", 12., t.c("text-tertiary"))),
                    )
                })
                .collect::<Vec<_>>()
        }),
    );
    col()
        .flex_1()
        .min_h_0()
        .w_full()
        .child(list.w_full().flex_1().min_h_0())
}

fn changes(
    state: &State,
    repo: &Repo,
    width: f32,
    height: f32,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let mut body = col().w_full().flex_1().min_h_0().gap(px(5.));
    let working = state.page == Page::Changes;
    let omitted = if working {
        repo.omitted
    } else {
        let from_graph = matches!(
            state.page,
            Page::Commit {
                from_graph: true,
                ..
            }
        );
        let back_label = if from_graph {
            t.tr("Graph", "分支图")
        } else {
            t.tr("Commits", "提交")
        };
        body = body.child(
            row()
                .w_full()
                .gap(px(8.))
                .flex_none()
                .child(
                    pane_btn(
                        "git-history-back",
                        Some("ArrowTurnBackwardIcon"),
                        back_label,
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_git.navigate(if from_graph {
                            Page::Graph
                        } else {
                            Page::Commits
                        });
                        cx.notify();
                    })),
                )
                .when_some(state.details.as_ref(), |d, detail| {
                    d.child(hint(format!("{} · {}", detail.author, detail.subject), t))
                }),
        );
        let Some(details) = &state.details else {
            return body.child(if state.failure.is_some() {
                empty(
                    t.tr("Could not load this commit.", "无法加载这条提交。"),
                    true,
                    true,
                    t,
                    cx,
                )
            } else {
                empty(
                    t.tr("Loading commit…", "正在加载提交…"),
                    false,
                    false,
                    t,
                    cx,
                )
            });
        };
        if !details.body.is_empty() {
            body = body.child(
                div()
                    .w_full()
                    .flex_none()
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(8.))
                    .bg(t.c("bg-subtle"))
                    .text_size(px(11.5))
                    .text_color(t.c("text-secondary"))
                    .child(details.body.clone()),
            );
        }
        details.omitted
    };
    if omitted > 0 {
        let msg = if t.zh {
            format!("有 {omitted} 个文件无法在此列出")
        } else {
            format!("{omitted} files could not be listed here")
        };
        body = body.child(hint(msg, t).text_color(t.c("danger")));
    }
    if state.files().is_empty() {
        if omitted == 0 {
            body = body.child(empty(t.tr("No changes", "没有更改"), false, false, t, cx));
        }
        if working {
            body = body.child(sections::stash_section(state, repo, width, t, cx));
        }
        return body;
    }
    let total = repo.selectable().count();
    if working {
        let n = state.draft.selected.len();
        let check = if n == 0 {
            CheckState::None
        } else if n == total {
            CheckState::All
        } else {
            CheckState::Some
        };
        body = body.child(
            row()
                .w_full()
                .flex_none()
                .h(px(26.))
                .gap(px(7.))
                .px(px(5.))
                .child(
                    checkbox("git-tick-all", check, total == 0, t).when(total > 0, |d| {
                        d.on_click(cx.listener(|this, _, _, cx| {
                            this.live_git.select(None);
                            cx.notify();
                        }))
                    }),
                )
                .child(hint(t.tr("Select all", "全选"), t))
                .child(div().flex_1())
                .child(line_counts(repo.insertions, repo.deletions, t))
                .when(width > 300., |d| {
                    d.child(line_bar(repo.insertions, repo.deletions, t))
                }),
        );
    }
    if let Some(scroll) = &state.list {
        let files = list(
            scroll.clone(),
            cx.processor(move |this, index: usize, _, cx| {
                file_row(&this.live_git, index, width, height, t, cx).into_any_element()
            }),
        );
        body = body.child(
            div()
                .w_full()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .child(files.size_full()),
        );
    }
    if working {
        body = body.child(sections::stash_section(state, repo, width, t, cx));
    }
    if working && !repo.blocked() {
        body = body.child(commit_box(state, total, height, t, cx));
    }
    body
}

fn badge(status: Change, t: Theme) -> Div {
    let (letter, color) = match status {
        Change::Added => ("A", "pane-added"),
        Change::Deleted => ("D", "danger"),
        Change::Modified => ("M", "pane-modified"),
        Change::Copied => ("C", "pane-added"),
        Change::Typechange => ("T", "pane-modified"),
        Change::Renamed => ("R", "pane-modified"),
        Change::Conflicted => ("U", "danger"),
        Change::Untracked => ("?", "pane-added"),
    };
    let fg = t.c(color);
    row()
        .flex_none()
        .size(px(16.))
        .justify_center()
        .rounded(px(4.))
        .bg(fg.opacity(0.13))
        .font_family(MONO_FONT)
        .text_size(px(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(fg)
        .child(letter)
}

fn file_row(
    state: &State,
    index: usize,
    width: f32,
    height: f32,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let Some(file) = state.files().get(index) else {
        return div();
    };
    let open = state.expanded == Some(index);
    let check = if state.draft.selected.contains(&file.path) {
        CheckState::All
    } else {
        CheckState::None
    };
    let conflict = file.status == Change::Conflicted;
    let name = file_name(&file.path).to_owned();
    let folder = parent_folder(&file.path).to_owned();
    let tip = file
        .old_path
        .as_ref()
        .map_or_else(|| file.path.clone(), |p| format!("{p} → {}", file.path));
    let mut line = row()
        .w_full()
        .h(px(30.))
        .gap(px(6.))
        .px(px(5.))
        .rounded(px(6.))
        .when(open, |d| d.bg(t.c("bg-selected")));
    if state.page == Page::Changes {
        line = line.child(
            checkbox(("git-file-check", index), check, conflict, t).when(!conflict, |d| {
                d.on_click(cx.listener(move |this, _, _, cx| {
                    this.live_git.select(Some(index));
                    cx.notify();
                }))
            }),
        );
    }
    let entry = row()
        .id(("git-file-diff", index))
        .flex_1()
        .min_w_0()
        .h_full()
        .gap(px(6.))
        .cursor_pointer()
        .rounded(px(6.))
        .hover(|s| s.bg(t.c("bg-hover")))
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.live_git.toggle_diff(index);
            cx.notify();
        }))
        .child(icon(
            if open {
                "ArrowDown01Icon"
            } else {
                "ArrowRight01Icon"
            },
            11.,
            t.c("text-placeholder"),
        ))
        .child(badge(file.status, t))
        .child(
            row()
                .min_w_0()
                .flex_1()
                .gap(px(5.))
                .child(div().min_w_0().truncate().text_size(px(12.5)).child(name))
                .when(!folder.is_empty() && width > 300., |d| {
                    d.child(hint(folder, t))
                }),
        )
        .when_some(
            file.insertions.zip(file.deletions),
            |d, (added, deleted)| d.child(line_counts(added, deleted, t)),
        );
    line = line.child(entry);
    if state.page == Page::Changes && file.status != Change::Deleted {
        let path = file.path.clone();
        line = line.child(
            icon_tool_btn(("git-open-file", index), "FolderOpenIcon", false, false, t)
                .tooltip(move |window, cx| {
                    Tooltip::new(t.tr("Open file", "打开文件")).build(window, cx)
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_live_file(&path, true, cx);
                })),
        );
    }
    col()
        .w_full()
        .child(line)
        .when(open, |d| d.child(inline_diff(state, height, t, cx)))
}

fn inline_diff(state: &State, height: f32, t: Theme, cx: &Context<Workbench>) -> Div {
    let frame = col()
        .w_full()
        .min_w_0()
        .mb(px(6.))
        .rounded(px(7.))
        .border_1()
        .border_color(t.c("border-subtle"))
        .bg(t.c("bg-code-block"))
        .overflow_hidden();
    let note = match &state.diff {
        None if state.failure == Some(Request::Diff) => {
            return frame.child(
                row()
                    .p(px(8.))
                    .gap(px(6.))
                    .child(
                        hint(t.tr("Could not load diff.", "差异加载失败。"), t)
                            .text_color(t.c("danger")),
                    )
                    .child(
                        pane_btn(
                            "git-retry-diff",
                            None,
                            t.tr("Retry", "重试"),
                            false,
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_git.failure = None;
                            cx.notify();
                        })),
                    ),
            );
        }
        None => t.tr("Loading diff…", "正在加载差异…"),
        Some(Diff::Binary) => t.tr(
            "Binary file, no inline preview.",
            "二进制文件，无法行内预览。",
        ),
        Some(Diff::Large) => t.tr(
            "Too large for an inline preview.",
            "改动过大，无法行内预览。",
        ),
        Some(Diff::Renamed) => t.tr(
            "Renamed with no content changes.",
            "文件已重命名，内容无变化。",
        ),
        Some(Diff::EmptyAdded) => t.tr("Empty file added.", "已新增空文件。"),
        Some(Diff::EmptyDeleted) => t.tr("Empty file deleted.", "已删除空文件。"),
        Some(Diff::Same) => t.tr("No text difference to show.", "没有可显示的文本差异。"),
        Some(Diff::Masked) => t.tr("Sensitive content hidden.", "已隐藏敏感内容。"),
        Some(Diff::Text {
            rows,
            truncated,
            masked,
        }) => {
            let widest = rows
                .iter()
                .enumerate()
                .max_by_key(|(_, r)| r.2.len())
                .map(|(i, _)| i);
            let viewport = (rows.len() as f32 * 21.).min((height * 0.45).clamp(84., 360.));
            let lines = uniform_list(
                ("git-live-diff", state.expanded.unwrap_or_default()),
                rows.len(),
                cx.processor(move |this, range: Range<usize>, _, _| {
                    let Some(Diff::Text { rows, .. }) = &this.live_git.diff else {
                        return Vec::new();
                    };
                    range
                        .filter_map(|i| rows.get(i))
                        .map(|(a, b, line)| {
                            let (sign, ink, tint) = match (a, b) {
                                (None, Some(_)) => ("+", "code-success", "diff-add"),
                                (Some(_), None) => ("−", "code-danger", "diff-del"),
                                _ => (" ", "text-tertiary", "bg-code-block"),
                            };
                            let content = if a.is_none() && b.is_none() {
                                t.tr("No newline at end of file", "文件末尾没有换行符")
                                    .to_owned()
                            } else {
                                line.replace('\t', "    ")
                            };
                            let number = |n: Option<usize>| {
                                div()
                                    .flex_none()
                                    .w(px(36.))
                                    .text_right()
                                    .text_color(t.c(ink))
                                    .child(n.map_or_else(String::new, |n| n.to_string()))
                            };
                            row()
                                .h(px(21.))
                                .w_full()
                                .gap(px(6.))
                                .bg(t.c(tint))
                                .child(number(*a))
                                .child(number(*b))
                                .child(div().flex_none().text_color(t.c(ink)).child(sign))
                                .child(div().flex_none().pr(px(8.)).child(content))
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
            .with_width_from_item(widest)
            .h(px(viewport))
            .w_full()
            .min_w_0()
            .font_family(MONO_FONT)
            .text_size(px(11.5))
            .line_height(px(21.))
            .whitespace_nowrap();
            return frame
                .child(lines)
                .when(*masked, |d| {
                    d.child(
                        hint(t.tr("Sensitive content hidden.", "已隐藏敏感内容。"), t).p(px(6.)),
                    )
                })
                .when(*truncated, |d| {
                    d.child(hint(t.tr("Diff preview truncated.", "仅显示部分差异。"), t).p(px(6.)))
                });
        }
    };
    frame.child(hint(note, t).p(px(8.)))
}

fn commit_box(state: &State, total: usize, height: f32, t: Theme, cx: &Context<Workbench>) -> Div {
    let Some(input) = &state.draft.input else {
        return div();
    };
    let count = state.draft.selected.len();
    let text = input.read(cx).value();
    let message = text.trim();
    let too_long = message.encode_utf16().count() > 65_536;
    let disabled =
        message.is_empty() || count == 0 || count > 1000 || too_long || message.contains('\0');
    let label = if count > 1000 {
        t.tr("Select up to 1,000 files", "最多选择 1,000 个文件")
            .to_owned()
    } else if too_long {
        t.tr("Message too long", "提交说明过长").to_owned()
    } else if t.zh {
        format!("已选 {count} / {total} 个文件")
    } else {
        let noun = if total == 1 { "file" } else { "files" };
        format!("{count} of {total} {noun}")
    };
    col()
        .w_full()
        .flex_none()
        .gap(px(6.))
        .p(px(9.))
        .rounded(px(14.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-default"))
        .child(
            Textarea::new(input)
                .with_size(Size::Small)
                .appearance(false)
                .bordered(false)
                .aria_label(t.tr("Commit message", "提交说明"))
                .h(px(if height >= 460. { 62. } else { 40. }))
                .text_size(px(t.ui))
                .text_color(t.c("text-primary")),
        )
        .child(
            row()
                .w_full()
                .gap(px(6.))
                .child(hint(label, t).flex_1())
                .child(
                    pane_btn(
                        "git-commit-only",
                        Some("GitCommitIcon"),
                        t.tr("Commit", "提交"),
                        true,
                        disabled,
                        t,
                    )
                    .when(!disabled, |d| {
                        d.on_click(cx.listener(|this, _, _, cx| {
                            if let Some(input) = &this.live_git.draft.input {
                                let message = input.read(cx).value();
                                this.live_git.review_commit(&message);
                                cx.notify();
                            }
                        }))
                    }),
                ),
        )
}

fn confirmation(
    state: &State,
    repo: &Repo,
    pending: &Confirmation,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let version = state.version;
    let busy = state.writing();
    let mut body = col().size_full().min_h_0().p(px(12.)).gap(px(10.));
    let source = branch_label(repo, t);
    let project_path = state.project_path().to_owned();
    let snapshot_card = col()
        .w_full()
        .flex_none()
        .gap(px(3.))
        .p(px(8.))
        .rounded(px(8.))
        .bg(t.c("bg-subtle"))
        .child(hint(
            format!("{}: {project_path}", t.tr("Repository", "仓库路径")),
            t,
        ))
        .child(hint(
            format!("{}: {source}", t.tr("Current branch", "当前分支")),
            t,
        ));
    let label = match pending {
        Confirmation::Commit { message, paths } => {
            let count = paths.len();
            let title = if t.zh {
                format!("将 {count} 个文件提交到 {source}")
            } else {
                format!("Commit {count} files to {source}")
            };
            body = body
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                .child(snapshot_card)
                .child(
                    div()
                        .id("git-confirm-message")
                        .max_h(px(88.))
                        .overflow_y_scrollbar()
                        .rounded(px(8.))
                        .p(px(8.))
                        .bg(t.c("bg-subtle"))
                        .child(message.clone()),
                )
                .child(
                    uniform_list(
                        "git-confirm-files",
                        count,
                        cx.processor(move |this, range: Range<usize>, _, _| {
                            let Some(Confirmation::Commit { paths, .. }) =
                                &this.live_git.confirmation
                            else {
                                return Vec::new();
                            };
                            range
                                .filter_map(|i| paths.get(i))
                                .map(|path| {
                                    let path = path.clone();
                                    row()
                                        .h(px(25.))
                                        .w_full()
                                        .gap(px(6.))
                                        .child(icon("Tick02Icon", 12., t.c("code-success")))
                                        .child(
                                            div()
                                                .font_family(MONO_FONT)
                                                .text_size(px(11.5))
                                                .flex_none()
                                                .child(path),
                                        )
                                })
                                .collect::<Vec<_>>()
                        }),
                    )
                    .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                    .with_width_from_item(
                        paths
                            .iter()
                            .enumerate()
                            .max_by_key(|(_, p)| p.len())
                            .map(|(i, _)| i),
                    )
                    .w_full()
                    .flex_1()
                    .min_h_0(),
                );
            if busy {
                t.tr("Committing…", "正在提交…")
            } else {
                t.tr("Confirm commit", "确认提交")
            }
        }
        Confirmation::Switch(branch) => {
            body = body
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(t.tr("Switch branch?", "切换分支？")),
                )
                .child(snapshot_card)
                .child(
                    div()
                        .font_family(MONO_FONT)
                        .child(format!("{source} → {branch}")),
                )
                .child(
                    div()
                        .flex_1()
                        .text_size(px(12.))
                        .text_color(t.c("text-secondary"))
                        .child(t.tr(
                            "Git will update files in your working tree after re-checking the current snapshot.",
                            "确认前将再次核对当前分支与快照，Git 将更新工作区中的文件。",
                        )),
                );
            if busy {
                t.tr("Switching…", "正在切换…")
            } else {
                t.tr("Switch branch", "切换分支")
            }
        }
        Confirmation::StashPush {
            message,
            include_untracked,
        } => {
            let note = message.clone().unwrap_or_else(|| {
                t.tr("(Default stash message)", "（使用默认暂存说明）")
                    .to_owned()
            });
            let scope = if *include_untracked {
                t.tr(
                    "Tracked changes and untracked files will be saved to the stash stack and removed from the working tree.",
                    "已跟踪更改与未跟踪文件将被保存到暂存栈，并从当前工作区移除。",
                )
            } else {
                t.tr(
                    "Tracked working tree changes will be saved to the stash stack; untracked files stay untouched.",
                    "已跟踪的工作区更改将被保存到暂存栈，未跟踪文件保持不变。",
                )
            };
            body = body
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(t.tr("Save changes to stash?", "保存更改到暂存？")),
                )
                .child(snapshot_card)
                .child(
                    div()
                        .rounded(px(8.))
                        .p(px(8.))
                        .bg(t.c("bg-subtle"))
                        .text_size(px(12.))
                        .child(note),
                )
                .child(
                    div()
                        .flex_1()
                        .text_size(px(12.))
                        .text_color(t.c("text-secondary"))
                        .child(scope),
                );
            if busy {
                t.tr("Stashing…", "正在暂存…")
            } else {
                t.tr("Save stash", "确认暂存")
            }
        }
        Confirmation::StashApply {
            stash_ref,
            oid,
            message,
        } => {
            let short_oid: String = oid.chars().take(8).collect();
            body = body
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(t.tr("Apply stash onto working tree?", "将暂存应用到工作区？")),
                )
                .child(snapshot_card)
                .child(
                    col()
                        .w_full()
                        .gap(px(4.))
                        .rounded(px(8.))
                        .p(px(8.))
                        .bg(t.c("bg-subtle"))
                        .child(
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(12.))
                                .child(format!("{stash_ref} · {short_oid}")),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("text-secondary"))
                                .child(message.clone()),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .text_size(px(12.))
                        .text_color(t.c("text-secondary"))
                        .child(t.tr(
                            "Git will re-verify this stash OID and apply it onto your working tree while keeping the stash entry on the stack.",
                            "执行前将再次核对该暂存条目 OID，并将其应用到当前工作区（不会删除暂存栈中的原记录）。",
                        )),
                );
            if busy {
                t.tr("Applying…", "正在应用…")
            } else {
                t.tr("Apply stash", "确认应用")
            }
        }
        Confirmation::Fetch { remote } => {
            body = body
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(t.tr("Fetch remote updates?", "获取远端更新？")),
                )
                .child(snapshot_card)
                .child(
                    div()
                        .font_family(MONO_FONT)
                        .text_size(px(12.))
                        .child(format!("{}: {remote}", t.tr("Remote", "远程仓库"))),
                )
                .child(
                    div()
                        .flex_1()
                        .text_size(px(12.))
                        .text_color(t.c("text-secondary"))
                        .child(t.tr(
                            "Git will contact the configured remote to update remote-tracking refs without modifying your working tree.",
                            "Git 将连接所配置的远程仓库并更新远程跟踪引用，不会修改当前工作区文件。",
                        )),
                );
            if busy {
                t.tr("Fetching…", "正在获取…")
            } else {
                t.tr("Confirm fetch", "确认获取")
            }
        }
        Confirmation::Pull { upstream, behind } => {
            let detail = if *behind > 0 {
                if t.zh {
                    format!("将从 {upstream} 拉取约 {behind} 个上游提交到当前分支，并更新工作区。")
                } else {
                    format!(
                        "Pull {behind} incoming commit(s) from {upstream} into the current branch and update the working tree."
                    )
                }
            } else if t.zh {
                format!(
                    "将从 {upstream} 拉取并合并最新提交到当前分支，执行前会再次核对路径、分支与快照。"
                )
            } else {
                format!(
                    "Pull latest commits from {upstream} into the current branch after re-verifying path, branch and snapshot."
                )
            };
            body = body
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(t.tr("Pull from upstream?", "从上游拉取更新？")),
                )
                .child(snapshot_card)
                .child(
                    div()
                        .font_family(MONO_FONT)
                        .text_size(px(12.))
                        .child(format!("{upstream} → {source}")),
                )
                .child(
                    div()
                        .flex_1()
                        .text_size(px(12.))
                        .text_color(t.c("text-secondary"))
                        .child(detail),
                );
            if busy {
                t.tr("Pulling…", "正在拉取…")
            } else {
                t.tr("Confirm pull", "确认拉取")
            }
        }
        Confirmation::Push {
            remote,
            branch,
            ahead,
            set_upstream,
        } => {
            let summary = if *set_upstream {
                if t.zh {
                    format!(
                        "将当前分支推送到 {remote}/{branch} 并设置为上游跟踪分支（不使用 force push）。"
                    )
                } else {
                    format!(
                        "Push this branch to {remote}/{branch} and set upstream tracking (never force pushes)."
                    )
                }
            } else if *ahead > 0 {
                if t.zh {
                    format!(
                        "将 {ahead} 个本地提交推送到 {remote}/{branch}（普通推送，不使用 force push）。"
                    )
                } else {
                    format!(
                        "Push {ahead} local commit(s) to {remote}/{branch} (standard push, never force pushes)."
                    )
                }
            } else if t.zh {
                format!("将当前分支推送到 {remote}/{branch}（普通推送，不使用 force push）。")
            } else {
                format!(
                    "Push current branch to {remote}/{branch} (standard push, never force pushes)."
                )
            };
            body = body
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(t.tr("Push to remote?", "推送到远端？")),
                )
                .child(snapshot_card)
                .child(
                    div()
                        .font_family(MONO_FONT)
                        .text_size(px(12.))
                        .child(format!("{source} → {remote}/{branch}")),
                )
                .child(
                    div()
                        .flex_1()
                        .text_size(px(12.))
                        .text_color(t.c("text-secondary"))
                        .child(summary),
                );
            if busy {
                t.tr("Pushing…", "正在推送…")
            } else {
                t.tr("Confirm push", "确认推送")
            }
        }
        Confirmation::CreatePullRequest(plan) => {
            let short_oid: String = plan.expected.head_oid.chars().take(8).collect();
            let head_label = if plan.expected.head_repo == plan.expected.base_repo {
                plan.expected.head_ref.clone()
            } else {
                format!("{}:{}", plan.expected.head_repo, plan.expected.head_ref)
            };
            let kind_label = if plan.draft {
                t.tr("Draft pull request", "草稿拉取请求")
            } else {
                t.tr("Ready for review", "正式拉取请求")
            };
            let has_body = !plan.body.trim().is_empty();
            body = body
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(t.tr("Publish pull request to GitHub?", "在 GitHub 上发布拉取请求？")),
                )
                .child(snapshot_card)
                .child(
                    col()
                        .w_full()
                        .flex_none()
                        .gap(px(4.))
                        .p(px(8.))
                        .rounded(px(8.))
                        .bg(t.c("bg-subtle"))
                        .child(hint(
                            format!(
                                "{}: {}",
                                t.tr("Target repository", "目标仓库"),
                                plan.expected.base_repo
                            ),
                            t,
                        ))
                        .child(
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(11.5))
                                .child(format!(
                                    "{head_label} ({short_oid}) → {}",
                                    plan.base
                                )),
                        )
                        .child(hint(kind_label, t)),
                )
                .child(
                    col()
                        .w_full()
                        .flex_1()
                        .min_h_0()
                        .gap(px(6.))
                        .child(
                            div()
                                .rounded(px(8.))
                                .p(px(8.))
                                .bg(t.c("bg-subtle"))
                                .font_weight(FontWeight::MEDIUM)
                                .text_size(px(12.5))
                                .child(plan.title.clone()),
                        )
                        .when(has_body, |d| {
                            d.child(
                                div()
                                    .id("git-confirm-pr-body")
                                    .max_h(px(96.))
                                    .overflow_y_scrollbar()
                                    .rounded(px(8.))
                                    .p(px(8.))
                                    .bg(t.c("bg-subtle"))
                                    .text_size(px(12.))
                                    .text_color(t.c("text-secondary"))
                                    .child(plan.body.clone()),
                            )
                        })
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("warning"))
                                .child(t.tr(
                                    "External publish: gh will create a pull request on GitHub after re-checking branch, commit, upstream sync, and auth. This cannot be undone locally.",
                                    "外部发布提示：确认后将再次核对分支、提交、上游同步与登录态并通过 gh 在 GitHub 创建拉取请求，无法在本地撤回。",
                                )),
                        ),
                );
            if busy {
                t.tr("Creating PR…", "正在创建 PR…")
            } else {
                t.tr("Confirm & create PR", "确认创建 PR")
            }
        }
    };
    body.child(
        row()
            .w_full()
            .flex_none()
            .justify_end()
            .gap(px(6.))
            .child(
                pane_btn(
                    "git-cancel-write",
                    None,
                    t.tr("Cancel", "取消"),
                    false,
                    busy,
                    t,
                )
                .when(!busy, |d| {
                    d.on_click(cx.listener(|this, _, _, cx| {
                        if !this.live_git.writing() {
                            this.live_git.confirmation = None;
                            cx.notify();
                        }
                    }))
                }),
            )
            .child(
                pane_btn("git-confirm-write", None, label, true, busy, t).when(!busy, |d| {
                    d.on_click(cx.listener(move |this, _, _, cx| {
                        this.confirm_git(version, cx);
                    }))
                }),
            ),
    )
}
