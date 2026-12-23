use super::{empty, hint, pane_btn, worktree_info_btn};
use crate::{
    Workbench,
    git_live::{RepoEntry, RepoSource, Request, State, SubRepoSnapshot, SubRepoState},
    ui::{Theme, col, icon, row},
    worktrees_live::AddableWorktreeRepo,
};
use gpui::{Context, Div, FontWeight, div, prelude::*, px};
use gpui_component::tooltip::Tooltip;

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
        Some(t.tr("Added repository", "已添加仓库").to_owned())
    } else {
        None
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

fn scan_controls(
    id_prefix: &'static str,
    state: &State,
    can_manage_repos: bool,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let locked = state.writing() || state.dialog.is_some();
    let scanning = state.deep_scan.as_ref();

    let mut actions = row().w_full().flex_wrap().gap(px(5.)).items_center();

    if let Some(progress) = scanning {
        let status = if t.zh {
            format!(
                "正在深度扫描… 已扫 {} / {} 目录 · 发现 {}",
                progress.scanned_dirs, progress.max_dirs, progress.found_count
            )
        } else {
            format!(
                "Deep scanning… {}/{} dirs · {} found",
                progress.scanned_dirs, progress.max_dirs, progress.found_count
            )
        };
        actions = actions.child(hint(status, t).flex_1()).child(
            pane_btn(
                (id_prefix, 1usize),
                Some("Cancel01Icon"),
                t.tr("Cancel", "取消"),
                false,
                false,
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.live_git.cancel_deep_scan();
                cx.notify();
            })),
        );
        return actions;
    }

    if can_manage_repos {
        actions = actions
            .child(
                pane_btn(
                    (id_prefix, 2usize),
                    Some("FolderOpenIcon"),
                    t.tr("Add repository…", "添加仓库…"),
                    false,
                    locked,
                    t,
                )
                .when(!locked, |d| {
                    d.on_click(cx.listener(|this, _, _, cx| {
                        this.pick_git_repository(cx);
                    }))
                }),
            )
            .child(
                pane_btn(
                    (id_prefix, 3usize),
                    Some("Search01Icon"),
                    t.tr("Deep scan", "深度扫描"),
                    false,
                    locked,
                    t,
                )
                .when(!locked, |d| {
                    d.on_click(cx.listener(|this, _, _, cx| {
                        this.live_git.deep_scan_repositories();
                        cx.notify();
                    }))
                }),
            )
            .child(
                pane_btn(
                    (id_prefix, 4usize),
                    Some("RefreshIcon"),
                    t.tr("Rescan", "重新扫描"),
                    false,
                    locked,
                    t,
                )
                .when(!locked, |d| {
                    d.on_click(cx.listener(|this, _, _, cx| {
                        this.live_git.rescan_repositories();
                        cx.notify();
                    }))
                }),
            );
    } else {
        actions = actions.child(
            pane_btn(
                (id_prefix, 5usize),
                Some("RefreshIcon"),
                t.tr("Refresh list", "刷新列表"),
                false,
                locked,
                t,
            )
            .when(!locked, |d| {
                d.on_click(cx.listener(|this, _, _, cx| {
                    this.live_git.refresh_repositories();
                    cx.notify();
                }))
            }),
        );
    }

    actions
}

pub(super) fn empty_repo_actions(
    state: &State,
    can_manage_repos: bool,
    t: Theme,
    cx: &Context<Workbench>,
) -> Option<Div> {
    if !can_manage_repos && state.deep_scan.is_none() {
        return None;
    }
    Some(
        col()
            .w_full()
            .max_w(px(320.))
            .gap(px(6.))
            .items_center()
            .child(scan_controls(
                "git-empty-repo-scan",
                state,
                can_manage_repos,
                t,
                cx,
            )),
    )
}

pub(super) fn switcher_bar(
    state: &State,
    can_manage_repos: bool,
    addable_worktree_repos: &[AddableWorktreeRepo],
    adding_worktree_repo: bool,
    width: f32,
    t: Theme,
    cx: &Context<Workbench>,
) -> Option<Div> {
    let list = state.repositories.as_ref()?;
    if !list.show_switcher && state.deep_scan.is_none() && addable_worktree_repos.is_empty() {
        return None;
    }
    let locked = state.writing() || state.dialog.is_some();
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
                t.tr("Switch repository", "切换仓库")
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
        .when_some(current_location.filter(|_| width >= 360.), |d, loc| {
            d.child(hint(loc, t).text_size(px(11.)))
        })
        .when_some(count_badge.filter(|_| width >= 300.), |d, badge_text| {
            d.child(hint(badge_text, t).text_size(px(11.)))
        })
        .child(crate::ui::chevron_down_up(
            "live-git-repo-menu-chev",
            state.repo_menu_open,
            12.,
            t.c("text-placeholder"),
            t,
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
    if state.deep_scan.is_some() && !state.repo_menu_open {
        container = container.child(scan_controls(
            "git-repo-inline-scan",
            state,
            can_manage_repos,
            t,
            cx,
        ));
    }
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

        if !addable_worktree_repos.is_empty() {
            menu = menu.child(addable_worktree_section(
                "git-repo-menu-add-wt",
                addable_worktree_repos,
                adding_worktree_repo || locked,
                t,
                cx,
            ));
        }

        menu = menu.child(
            col()
                .w_full()
                .pt(px(5.))
                .px(px(4.))
                .gap(px(4.))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .when(list.omitted > 0, |d| {
                    let count = list.omitted;
                    d.child(hint(
                        if t.zh {
                            format!("另有 {count} 个仓库未显示")
                        } else {
                            format!("{count} more repositories not shown")
                        },
                        t,
                    ))
                })
                .child(scan_controls(
                    "git-repo-menu-scan",
                    state,
                    can_manage_repos,
                    t,
                    cx,
                )),
        );
        container = container.child(menu);
    }

    Some(container)
}

fn addable_worktree_section(
    id_prefix: &'static str,
    repos: &[AddableWorktreeRepo],
    disabled: bool,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let mut section = col()
        .w_full()
        .pt(px(5.))
        .gap(px(2.))
        .border_t_1()
        .border_color(t.c("border-subtle"))
        .child(
            div()
                .px(px(6.))
                .py(px(2.))
                .text_size(px(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("text-tertiary"))
                .child(t.tr("Other project repositories", "项目中的其他仓库")),
        );
    for (idx, repo) in repos.iter().enumerate() {
        let handle = repo.handle.clone();
        let location = repo.location.clone();
        let name = repo.name.clone();
        section = section.child(
            row()
                .id((id_prefix, idx))
                .w_full()
                .min_h(px(30.))
                .px(px(7.))
                .py(px(4.))
                .gap(px(6.))
                .rounded(px(6.))
                .when(!disabled, |d| {
                    d.cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.live_git.repo_menu_open = false;
                            this.add_worktree_repository(handle.clone(), cx);
                        }))
                })
                .when(disabled, |d| d.opacity(0.55))
                .child(icon("Add01Icon", 13., t.c("text-tertiary")))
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
                                .font_weight(FontWeight::MEDIUM)
                                .child(name),
                        )
                        .when_some(location, |d, loc| d.child(hint(loc, t).text_size(px(10.5)))),
                )
                .child(hint(t.tr("Add", "添加"), t).text_size(px(10.5))),
        );
    }
    section
}

#[allow(clippy::too_many_arguments)]
pub(super) fn container_root(
    state: &State,
    has_worktree: bool,
    can_manage_repos: bool,
    addable_worktree_repos: &[AddableWorktreeRepo],
    adding_worktree_repo: bool,
    width: f32,
    t: Theme,
    cx: &Context<Workbench>,
) -> Option<Div> {
    let list = state.repositories.as_ref()?;
    if !list.show_switcher && addable_worktree_repos.is_empty() {
        return None;
    }
    let locked = state.writing() || state.dialog.is_some();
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
    if !addable_worktree_repos.is_empty() {
        rows = rows.child(addable_worktree_section(
            "git-container-add-wt",
            addable_worktree_repos,
            adding_worktree_repo || locked,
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
            .when_some(
                switcher_bar(
                    state,
                    can_manage_repos,
                    addable_worktree_repos,
                    adding_worktree_repo,
                    width,
                    t,
                    cx,
                ),
                |d, bar| d.child(bar),
            )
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
                            "Select a repository below to inspect diffs, switch branches, commit, sync, or manage PRs.",
                            "选择下方子仓库即可查看差异、切换分支、提交、同步或管理拉取请求。",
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
                    .child(hint(t.tr("Repositories", "仓库列表"), t))
                    .child(rows),
            )
            .child(scan_controls(
                "git-container-scan",
                state,
                can_manage_repos,
                t,
                cx,
            ))
            .when(has_worktree, |d| {
                d.child(row().w_full().child(worktree_info_btn(t, cx)))
            }),
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn subrepo_unavailable(
    state: &State,
    sub: &SubRepoState,
    can_manage_repos: bool,
    addable_worktree_repos: &[AddableWorktreeRepo],
    adding_worktree_repo: bool,
    width: f32,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let body = match &sub.status {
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
        Some(SubRepoSnapshot::Repo(_)) => div(),
    };
    col()
        .size_full()
        .min_h_0()
        .px(px(10.))
        .py(px(8.))
        .gap(px(6.))
        .when_some(
            switcher_bar(
                state,
                can_manage_repos,
                addable_worktree_repos,
                adding_worktree_repo,
                width,
                t,
                cx,
            ),
            |d, bar| d.child(bar),
        )
        .child(body)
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
