use super::{
    MONO_FONT, badge, empty, file_name, git_line_tab, hint, icon_tool_btn, line_bar, line_counts,
    pane_btn, parent_folder, worktree_info_btn,
};
use crate::{
    Workbench,
    git_live::{
        Diff, RepoEntry, RepoSource, Request, State, SubRepo, SubRepoPage, SubRepoSnapshot,
        SubRepoState,
    },
    ui::{Theme, col, icon, row},
};
use gpui::{
    Context, Div, FontWeight, ListHorizontalSizingBehavior, div, list, prelude::*, px, uniform_list,
};
use gpui_component::tooltip::Tooltip;
use std::ops::Range;

fn subrepo_branch_label(repo: &SubRepo, t: Theme) -> String {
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

fn readonly_pill(t: Theme) -> Div {
    div()
        .flex_none()
        .px(px(5.))
        .py(px(1.))
        .rounded(px(5.))
        .bg(t.c("bg-app"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .text_size(px(10.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("text-secondary"))
        .child(t.tr("Read-only", "只读"))
}

fn repo_meta_label(entry: &RepoEntry, width: f32, t: Theme) -> String {
    if entry.failed {
        return t.tr("Unavailable", "读取失败").to_owned();
    }
    let mut parts = Vec::new();
    if let Some(branch) = &entry.branch {
        parts.push(branch.clone());
    } else if entry.unborn {
        parts.push(t.tr("No commits", "尚无提交").to_owned());
    }
    if width >= 360. && (entry.ahead > 0 || entry.behind > 0) {
        parts.push(format!("↑{} ↓{}", entry.ahead, entry.behind));
    }
    parts.join(" · ")
}

#[derive(Clone, Copy)]
struct RepoRowOptions {
    id_prefix: &'static str,
    index: usize,
    selected: bool,
    locked: bool,
    width: f32,
}

fn repo_entry_row(
    entry: &RepoEntry,
    opts: RepoRowOptions,
    t: Theme,
    cx: &Context<Workbench>,
) -> gpui::Stateful<Div> {
    let icon_name = if opts.selected {
        "Tick02Icon"
    } else if entry.failed {
        "Alert02Icon"
    } else {
        "GitBranchIcon"
    };
    let icon_tone = if entry.failed {
        "danger"
    } else if opts.selected {
        "text-primary"
    } else {
        "text-tertiary"
    };
    let subtitle = if entry.is_root {
        Some(t.tr("Root repository", "根仓库").to_owned())
    } else if let Some(location) = &entry.location {
        Some(location.clone())
    } else if entry.source == RepoSource::Added {
        Some(t.tr("Added · Read-only", "已添加 · 只读").to_owned())
    } else {
        Some(t.tr("Read-only", "只读").to_owned())
    };
    let meta = repo_meta_label(entry, opts.width, t);
    let is_root = entry.is_root;
    let handle = entry.handle.clone();
    let clickable = !opts.locked && (is_root || handle.is_some());

    row()
        .id((opts.id_prefix, opts.index))
        .w_full()
        .min_h(px(32.))
        .px(px(7.))
        .py(px(4.))
        .gap(px(6.))
        .rounded(px(6.))
        .when(opts.selected, |d| d.bg(t.c("bg-selected")))
        .when(clickable, |d| {
            d.cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if is_root {
                        this.live_git.return_to_root();
                    } else if let Some(handle) = handle.as_deref() {
                        this.live_git.select_subrepo(handle);
                    }
                    cx.notify();
                }))
        })
        .child(icon(icon_name, 13., t.c(icon_tone)))
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(1.))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .font_weight(if opts.selected {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .child(entry.name.clone()),
                )
                .when_some(subtitle, |d, sub| d.child(hint(sub, t).text_size(px(10.5)))),
        )
        .when(!meta.is_empty() && opts.width >= 300., |d| {
            d.child(
                div()
                    .flex_none()
                    .max_w(px(120.))
                    .truncate()
                    .text_size(px(11.))
                    .text_color(t.c(if entry.failed {
                        "danger"
                    } else {
                        "text-tertiary"
                    }))
                    .child(meta),
            )
        })
        .when(entry.changed > 0, |d| {
            d.child(
                div()
                    .flex_none()
                    .px(px(5.))
                    .py(px(1.))
                    .rounded(px(5.))
                    .bg(t.c("bg-app"))
                    .text_size(px(10.5))
                    .text_color(t.c("text-secondary"))
                    .child(entry.changed.to_string()),
            )
        })
}

pub(super) fn switcher_bar(
    state: &State,
    width: f32,
    t: Theme,
    cx: &Context<Workbench>,
) -> Option<Div> {
    let list = state.repositories.as_ref()?;
    if !list.show_switcher {
        return None;
    }
    let locked = state.writing() || state.confirmation.is_some();
    let active_sub = state.active_subrepo.as_ref();
    let current_name = if let Some(sub) = active_sub {
        sub.name.clone()
    } else if let Some(root) = list.root_entry() {
        root.name.clone()
    } else {
        t.tr("Workspace root", "工作区根目录").to_owned()
    };
    let current_location = active_sub
        .and_then(|sub| sub.location.as_ref())
        .filter(|loc| loc.as_str() != current_name.as_str())
        .cloned();
    let count_badge = if active_sub.is_none() {
        Some(if t.zh {
            format!("{} 个仓库", list.repositories.len())
        } else {
            format!("{} repos", list.repositories.len())
        })
    } else {
        None
    };

    let trigger = row()
        .id("git-repo-switcher")
        .flex_1()
        .min_w_0()
        .h(px(28.))
        .gap(px(6.))
        .px(px(8.))
        .rounded(px(8.))
        .bg(t.c("bg-subtle"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .when(!locked, |d| {
            d.cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.live_git.toggle_repo_menu();
                    cx.notify();
                }))
        })
        .tooltip(move |window, cx| {
            let text = if locked {
                t.tr(
                    "Finish the current Git action or confirmation before switching repositories",
                    "请先完成当前 Git 操作或确认后再切换仓库",
                )
            } else {
                t.tr(
                    "Switch repository (nested repos are read-only)",
                    "切换仓库（子仓库为只读）",
                )
            };
            Tooltip::new(text).build(window, cx)
        })
        .child(icon("FolderOpenIcon", 13.5, t.c("text-tertiary")))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .child(current_name),
        )
        .when_some(current_location.filter(|_| width >= 380.), |d, loc| {
            d.child(hint(loc, t).text_size(px(11.)))
        })
        .when(active_sub.is_some(), |d| d.child(readonly_pill(t)))
        .when_some(count_badge.filter(|_| width >= 300.), |d, badge_text| {
            d.child(hint(badge_text, t).text_size(px(11.)))
        })
        .child(icon(
            if state.repo_menu_open {
                "ArrowUp01Icon"
            } else {
                "ArrowDown01Icon"
            },
            12.,
            t.c("text-placeholder"),
        ));

    let bar =
        row()
            .w_full()
            .flex_none()
            .gap(px(6.))
            .child(trigger)
            .when(active_sub.is_some(), |d| {
                d.child(
                    pane_btn(
                        "git-repo-return-root",
                        Some("ArrowTurnBackwardIcon"),
                        if width >= 340. {
                            t.tr("Back to root", "返回根项目")
                        } else {
                            t.tr("Root", "根项目")
                        },
                        false,
                        locked,
                        t,
                    )
                    .when(!locked, |b| {
                        b.on_click(cx.listener(|this, _, _, cx| {
                            this.live_git.return_to_root();
                            cx.notify();
                        }))
                    }),
                )
            });

    let mut container = col().w_full().flex_none().gap(px(5.)).child(bar);
    if state.repo_menu_open && !locked {
        let mut menu = col()
            .w_full()
            .p(px(4.))
            .gap(px(2.))
            .rounded(px(8.))
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(t.c("border-subtle"));

        if !list.root_is_repo && active_sub.is_some() {
            menu = menu.child(
                row()
                    .id("git-repo-menu-workspace-root")
                    .w_full()
                    .min_h(px(30.))
                    .px(px(7.))
                    .py(px(4.))
                    .gap(px(6.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_git.return_to_root();
                        cx.notify();
                    }))
                    .child(icon("ArrowTurnBackwardIcon", 13., t.c("text-tertiary")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .child(t.tr("Workspace root", "工作区根目录")),
                    ),
            );
        }

        for (index, entry) in list.repositories.iter().enumerate() {
            let selected = if entry.is_root {
                active_sub.is_none()
            } else {
                active_sub.is_some_and(|sub| entry.handle.as_deref() == Some(sub.handle.as_str()))
            };
            menu = menu.child(repo_entry_row(
                entry,
                RepoRowOptions {
                    id_prefix: "git-repo-menu-item",
                    index,
                    selected,
                    locked,
                    width,
                },
                t,
                cx,
            ));
        }

        menu = menu.child(
            row()
                .w_full()
                .pt(px(4.))
                .px(px(4.))
                .gap(px(6.))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .when(list.omitted > 0, |d| {
                    let count = list.omitted;
                    d.child(
                        hint(
                            if t.zh {
                                format!("另有 {count} 个仓库未显示")
                            } else {
                                format!("{count} more repositories not shown")
                            },
                            t,
                        )
                        .flex_1(),
                    )
                })
                .when(list.omitted == 0, |d| d.child(div().flex_1()))
                .child(
                    pane_btn(
                        "git-repo-refresh-list",
                        Some("RefreshIcon"),
                        t.tr("Refresh list", "刷新列表"),
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_git.refresh_repositories();
                        cx.notify();
                    })),
                ),
        );
        container = container.child(menu);
    }

    Some(container)
}

pub(super) fn container_root(
    state: &State,
    has_worktree: bool,
    width: f32,
    t: Theme,
    cx: &Context<Workbench>,
) -> Option<Div> {
    let list = state.repositories.as_ref()?;
    if !list.show_switcher {
        return None;
    }
    let locked = state.writing() || state.confirmation.is_some();
    let mut rows = col().w_full().gap(px(3.));
    for (index, entry) in list.repositories.iter().enumerate() {
        rows = rows.child(repo_entry_row(
            entry,
            RepoRowOptions {
                id_prefix: "git-container-repo",
                index,
                selected: false,
                locked,
                width,
            },
            t,
            cx,
        ));
    }
    Some(
        col()
            .size_full()
            .min_h_0()
            .p(px(10.))
            .gap(px(8.))
            .when_some(switcher_bar(state, width, t, cx), |d, bar| d.child(bar))
            .child(
                col()
                    .w_full()
                    .p(px(10.))
                    .gap(px(4.))
                    .rounded(px(8.))
                    .bg(t.c("bg-subtle"))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .child(t.tr(
                                "Workspace root is not a Git repository",
                                "工作区根目录不是 Git 仓库",
                            )),
                    )
                    .child(hint(
                        t.tr(
                            "Select a nested repository below to inspect status, diffs, and commits read-only.",
                            "可选择下方子仓库以只读方式查看状态、差异与提交记录。",
                        ),
                        t,
                    )),
            )
            .child(
                col()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .gap(px(4.))
                    .child(hint(
                        t.tr("Repositories (read-only)", "子仓库（只读）"),
                        t,
                    ))
                    .child(rows),
            )
            .child(
                row()
                    .w_full()
                    .flex_none()
                    .gap(px(6.))
                    .child(
                        pane_btn(
                            "git-container-refresh",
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
                    .when(has_worktree, |d| d.child(worktree_info_btn(t, cx))),
            ),
    )
}

pub(super) fn subrepo_workspace(
    state: &State,
    sub: &SubRepoState,
    has_worktree: bool,
    width: f32,
    height: f32,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let locked = state.writing() || state.confirmation.is_some();
    let on_changes = sub.page == SubRepoPage::Changes;
    let on_commits = matches!(sub.page, SubRepoPage::Commits | SubRepoPage::Commit { .. });
    let change_count = sub.repo().map_or(0, |repo| repo.files.len() + repo.omitted);
    let commit_count = sub.repo().map_or(0, |repo| repo.commits.len());

    let tabs = row()
        .w_full()
        .flex_none()
        .h(px(34.))
        .gap(px(if width >= 340. { 12. } else { 8. }))
        .px(px(10.))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .child(git_line_tab(
            "git-subrepo-tab-changes",
            t.tr("Changes", "更改"),
            (change_count > 0 && width >= 320.).then(|| change_count.to_string()),
            on_changes,
            t,
            cx.listener(|this, _, _, cx| {
                this.live_git.subrepo_navigate(SubRepoPage::Changes);
                cx.notify();
            }),
        ))
        .child(git_line_tab(
            "git-subrepo-tab-commits",
            t.tr("Commits", "提交"),
            (commit_count > 0 && width >= 360.).then(|| commit_count.to_string()),
            on_commits,
            t,
            cx.listener(|this, _, _, cx| {
                this.live_git.subrepo_navigate(SubRepoPage::Commits);
                cx.notify();
            }),
        ))
        .child(div().flex_1())
        .when(has_worktree, |d| {
            d.child(
                icon_tool_btn("git-subrepo-worktree-info", "GitForkIcon", false, false, t)
                    .tooltip(move |window, cx| {
                        Tooltip::new(t.tr("Worktree info", "工作树信息")).build(window, cx)
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_live_worktree_info(window, cx);
                    })),
            )
        })
        .child(
            icon_tool_btn("git-subrepo-refresh", "RefreshIcon", false, locked, t)
                .tooltip(move |window, cx| {
                    Tooltip::new(t.tr("Refresh repository", "刷新子仓库")).build(window, cx)
                })
                .when(!locked, |b| {
                    b.on_click(cx.listener(|this, _, _, cx| {
                        this.live_git.refresh_subrepo();
                        cx.notify();
                    }))
                }),
        );

    let readonly_notice = row()
        .w_full()
        .flex_none()
        .gap(px(6.))
        .px(px(8.))
        .py(px(6.))
        .rounded(px(8.))
        .bg(t.c("bg-subtle"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(readonly_pill(t))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(11.))
                .text_color(t.c("text-secondary"))
                .child(t.tr(
                    "Nested repo is read-only. Return to root to commit, switch, or sync.",
                    "子仓库仅支持只读查看；提交、切换分支或同步请返回根项目。",
                )),
        );

    let content = match &sub.status {
        None if state.failure == Some(Request::SubrepoStatus) => subrepo_error(
            t.tr("Could not load repository status.", "无法读取子仓库状态。"),
            true,
            t,
            cx,
        ),
        None => empty(
            t.tr("Loading repository status…", "正在读取子仓库状态…"),
            false,
            false,
            t,
            cx,
        ),
        Some(SubRepoSnapshot::Empty) => subrepo_error(
            t.tr(
                "Selected folder is not a Git repository.",
                "所选子目录不是 Git 仓库。",
            ),
            false,
            t,
            cx,
        ),
        Some(SubRepoSnapshot::Stale) => subrepo_error(
            t.tr(
                "Couldn’t refresh repository status.",
                "无法刷新子仓库状态。",
            ),
            true,
            t,
            cx,
        ),
        Some(SubRepoSnapshot::Repo(repo)) => subrepo_body(state, sub, repo, width, height, t, cx),
    };

    col().size_full().min_h_0().child(tabs).child(
        col()
            .w_full()
            .flex_1()
            .min_h_0()
            .px(px(10.))
            .py(px(8.))
            .gap(px(6.))
            .when_some(switcher_bar(state, width, t, cx), |d, bar| d.child(bar))
            .child(readonly_notice)
            .child(content),
    )
}

fn subrepo_error(message: &'static str, failed: bool, t: Theme, cx: &Context<Workbench>) -> Div {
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
        .child(
            row()
                .gap(px(8.))
                .child(
                    pane_btn(
                        "git-subrepo-retry",
                        Some("RefreshIcon"),
                        t.tr("Retry", "重试"),
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_git.refresh_subrepo();
                        cx.notify();
                    })),
                )
                .child(
                    pane_btn(
                        "git-subrepo-error-back",
                        Some("ArrowTurnBackwardIcon"),
                        t.tr("Back to root", "返回根项目"),
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_git.return_to_root();
                        cx.notify();
                    })),
                ),
        )
}

fn subrepo_body(
    state: &State,
    sub: &SubRepoState,
    repo: &SubRepo,
    width: f32,
    height: f32,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let branch_header = row()
        .w_full()
        .flex_none()
        .h(px(28.))
        .gap(px(6.))
        .child(
            row()
                .min_w_0()
                .h(px(26.))
                .gap(px(6.))
                .px(px(8.))
                .rounded(px(8.))
                .bg(t.c("bg-subtle"))
                .child(icon(
                    if repo.detached {
                        "GitCommitIcon"
                    } else {
                        "GitBranchIcon"
                    },
                    13.5,
                    t.c("text-tertiary"),
                ))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(px(12.))
                        .child(subrepo_branch_label(repo, t)),
                ),
        )
        .when_some(
            repo.location.as_ref().filter(|_| width >= 350.),
            |d, location| d.child(hint(location.clone(), t)),
        )
        .child(div().flex_1())
        .when_some(repo.upstream.as_ref(), |d, upstream| {
            let name = if width >= 390. {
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

    let page = match &sub.page {
        SubRepoPage::Commits => subrepo_commits(repo, t, cx),
        SubRepoPage::Changes | SubRepoPage::Commit { .. } => {
            subrepo_files(state, sub, repo, width, height, t, cx)
        }
    };

    col()
        .flex_1()
        .min_h_0()
        .w_full()
        .gap(px(6.))
        .child(branch_header)
        .when_some(blocked, |d, msg| {
            d.child(hint(msg, t).text_color(t.c("danger")))
        })
        .child(page)
}

fn subrepo_commits(repo: &SubRepo, t: Theme, cx: &Context<Workbench>) -> Div {
    if repo.commits.is_empty() {
        return empty(
            t.tr("No commits in repository yet", "仓库中尚无提交"),
            false,
            false,
            t,
            cx,
        );
    }
    let rows = uniform_list(
        "git-subrepo-commits",
        repo.commits.len(),
        cx.processor(move |this, range: Range<usize>, _, cx| {
            let Some(repo) = this
                .live_git
                .active_subrepo
                .as_ref()
                .and_then(SubRepoState::repo)
            else {
                return Vec::new();
            };
            range
                .filter_map(|index| {
                    let commit = repo.commits.get(index)?;
                    let oid = commit.oid.clone();
                    let short: String = commit.oid.chars().take(7).collect();
                    Some(
                        row()
                            .id(("git-subrepo-commit", index))
                            .w_full()
                            .h(px(34.))
                            .px(px(6.))
                            .gap(px(8.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.live_git
                                    .subrepo_navigate(SubRepoPage::Commit { oid: oid.clone() });
                                cx.notify();
                            }))
                            .child(icon("GitCommitIcon", 14., t.c("text-tertiary")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .child(commit.subject.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.))
                                    .text_color(t.c(if commit.pushed {
                                        "text-tertiary"
                                    } else {
                                        "warning"
                                    }))
                                    .child(short),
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
        .gap(px(4.))
        .child(hint(t.tr("Recent commits", "最近提交"), t))
        .child(rows.flex_1().w_full())
}

fn subrepo_files(
    state: &State,
    sub: &SubRepoState,
    repo: &SubRepo,
    width: f32,
    height: f32,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let working = sub.page == SubRepoPage::Changes;
    let mut body = col().flex_1().min_h_0().w_full().gap(px(6.));
    if !working {
        body = body.child(
            row().w_full().flex_none().gap(px(6.)).child(
                pane_btn(
                    "git-subrepo-back-commits",
                    Some("ArrowTurnBackwardIcon"),
                    t.tr("Commits", "提交"),
                    false,
                    false,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.live_git.subrepo_navigate(SubRepoPage::Commits);
                    cx.notify();
                })),
            ),
        );
        let Some(details) = &sub.details else {
            return body.child(if state.failure == Some(Request::SubrepoDetails) {
                col()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap(px(8.))
                    .child(hint(
                        t.tr("Could not load commit details.", "无法加载提交详情。"),
                        t,
                    ))
                    .child(
                        pane_btn(
                            "git-subrepo-retry-details",
                            Some("RefreshIcon"),
                            t.tr("Retry", "重试"),
                            false,
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_git.retry_read();
                            cx.notify();
                        })),
                    )
            } else {
                empty(
                    t.tr("Loading commit details…", "正在加载提交详情…"),
                    false,
                    false,
                    t,
                    cx,
                )
            });
        };
        body = body.child(
            col()
                .w_full()
                .flex_none()
                .gap(px(3.))
                .p(px(8.))
                .rounded(px(8.))
                .bg(t.c("bg-subtle"))
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .child(details.subject.clone()),
                )
                .child(hint(details.author.clone(), t))
                .when(!details.body.trim().is_empty(), |d| {
                    d.child(
                        div()
                            .pt(px(4.))
                            .text_size(px(11.5))
                            .text_color(t.c("text-secondary"))
                            .child(details.body.clone()),
                    )
                }),
        );
    }

    let files = sub.files();
    let omitted = if working {
        repo.omitted
    } else {
        sub.details.as_ref().map_or(0, |d| d.omitted)
    };
    if files.is_empty() && omitted == 0 {
        return body.child(empty(
            if working {
                t.tr("Working tree is clean", "工作区干净，没有未提交更改")
            } else {
                t.tr("No file changes in this commit", "该提交没有文件更改")
            },
            false,
            false,
            t,
            cx,
        ));
    }

    if working {
        body = body.child(
            row()
                .w_full()
                .flex_none()
                .h(px(24.))
                .gap(px(7.))
                .px(px(5.))
                .child(hint(t.tr("Changed files", "更改的文件"), t))
                .child(div().flex_1())
                .child(line_counts(repo.insertions, repo.deletions, t))
                .when(width > 300., |d| {
                    d.child(line_bar(repo.insertions, repo.deletions, t))
                }),
        );
    }
    if omitted > 0 {
        body = body.child(hint(
            if t.zh {
                format!("另有 {omitted} 个文件未显示")
            } else {
                format!("{omitted} more files not shown")
            },
            t,
        ));
    }
    if let Some(scroll) = &sub.list {
        let rows = list(
            scroll.clone(),
            cx.processor(move |this, index: usize, _, cx| {
                subrepo_file_row(&this.live_git, index, width, height, t, cx).into_any_element()
            }),
        );
        body = body.child(
            div()
                .w_full()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .child(rows.size_full()),
        );
    }
    body
}

fn subrepo_file_row(
    state: &State,
    index: usize,
    width: f32,
    height: f32,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let Some(sub) = &state.active_subrepo else {
        return div();
    };
    let Some(file) = sub.files().get(index) else {
        return div();
    };
    let open = sub.expanded == Some(index);
    let name = file_name(&file.path).to_owned();
    let folder = parent_folder(&file.path).to_owned();
    let tip = file
        .old_path
        .as_ref()
        .map_or_else(|| file.path.clone(), |p| format!("{p} → {}", file.path));

    let entry = row()
        .id(("git-subrepo-file-diff", index))
        .w_full()
        .h(px(30.))
        .gap(px(6.))
        .px(px(5.))
        .rounded(px(6.))
        .cursor_pointer()
        .when(open, |d| d.bg(t.c("bg-selected")))
        .hover(|s| s.bg(t.c("bg-hover")))
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.live_git.subrepo_toggle_diff(index);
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

    col().w_full().child(entry).when(open, |d| {
        d.child(subrepo_inline_diff(state, sub, height, t, cx))
    })
}

fn subrepo_inline_diff(
    state: &State,
    sub: &SubRepoState,
    height: f32,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let frame = col()
        .w_full()
        .min_w_0()
        .mb(px(6.))
        .rounded(px(7.))
        .border_1()
        .border_color(t.c("border-subtle"))
        .bg(t.c("bg-code-block"))
        .overflow_hidden();

    let note = match &sub.diff {
        None if state.failure == Some(Request::SubrepoDiff) => {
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
                            "git-subrepo-retry-diff",
                            None,
                            t.tr("Retry", "重试"),
                            false,
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_git.retry_read();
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
                ("git-subrepo-diff", sub.expanded.unwrap_or_default()),
                rows.len(),
                cx.processor(move |this, range: Range<usize>, _, _| {
                    let Some(Diff::Text { rows, .. }) = this
                        .live_git
                        .active_subrepo
                        .as_ref()
                        .and_then(|s| s.diff.as_ref())
                    else {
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
