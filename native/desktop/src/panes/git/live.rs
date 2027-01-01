mod diff;
mod file_list;
mod popover;
mod pr;
mod repositories;
mod sections;

use super::{
    CheckState, MONO_FONT, checkbox, file_name, git_line_tab, icon_tool_btn, line_bar, line_counts,
    pane_btn, parent_folder,
};
use crate::{
    Workbench,
    git_live::{
        ActiveRepoView, Change, CommitContextMenu, Diff, DiffEncoding, DirtyConflictOp,
        FAILURE_LOG_PAGE_SIZE, GitDialog, HostingProvider, Page, PullRequestView, RepoVisibility,
        Request, Snapshot, State, TEXT_ENCODINGS, avatar, format_commit_message,
        is_valid_branch_name, is_valid_repo_name, remote_commit_url, subrepo_file_in_workspace,
        workspace_relative_from_repo_path,
    },
    ui::{Theme, col, icon, row},
    worktrees_live::AddableWorktreeRepo,
};
use gpui::{
    AnyElement, BoxShadow, ClipboardItem, Context, Div, FontWeight, ListHorizontalSizingBehavior,
    MouseButton, MouseDownEvent, Role, SharedString, Window, anchored, deferred, div, prelude::*,
    px, uniform_list,
};
use gpui_component::{
    Sizable as _, Size,
    input::{Input, Textarea},
    scroll::ScrollableElement as _,
    tooltip::Tooltip,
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
    let has_worktree = !this.is_remote_workspace()
        && this.services_ready()
        && worktree.is_some_and(|wt| !wt.path.is_empty() && !wt.branch.is_empty());
    let can_manage_repos = !has_worktree && !this.is_remote_workspace();
    let addable_worktree_repos = if has_worktree {
        this.live_worktrees.addable_repositories()
    } else {
        &[]
    };
    let adding_worktree_repo = has_worktree && this.live_worktrees.adding_repository();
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
    } else if let Some(dialog) = &state.dialog {
        render_dialog(state, dialog, t, cx)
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
                    if let Some(view) = state.active_repo_view() {
                        workspace(
                            state,
                            &view,
                            has_worktree,
                            can_manage_repos,
                            addable_worktree_repos,
                            adding_worktree_repo,
                            width,
                            height,
                            t,
                            window,
                            cx,
                        )
                    } else {
                        repositories::subrepo_unavailable(
                            state,
                            sub,
                            can_manage_repos,
                            addable_worktree_repos,
                            adding_worktree_repo,
                            width,
                            t,
                            cx,
                        )
                    }
                } else if let Some(container) = repositories::container_root(
                    state,
                    has_worktree,
                    can_manage_repos,
                    addable_worktree_repos,
                    adding_worktree_repo,
                    width,
                    t,
                    cx,
                ) {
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
                    .when_some(
                        repositories::empty_repo_actions(state, can_manage_repos, t, cx),
                        |d, actions| d.child(actions),
                    )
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
            Some(Snapshot::Repo(_)) => {
                if let Some(sub) = &state.active_subrepo {
                    if let Some(view) = state.active_repo_view() {
                        workspace(
                            state,
                            &view,
                            has_worktree,
                            can_manage_repos,
                            addable_worktree_repos,
                            adding_worktree_repo,
                            width,
                            height,
                            t,
                            window,
                            cx,
                        )
                    } else {
                        repositories::subrepo_unavailable(
                            state,
                            sub,
                            can_manage_repos,
                            addable_worktree_repos,
                            adding_worktree_repo,
                            width,
                            t,
                            cx,
                        )
                    }
                } else if let Some(view) = state.active_repo_view() {
                    workspace(
                        state,
                        &view,
                        has_worktree,
                        can_manage_repos,
                        addable_worktree_repos,
                        adding_worktree_repo,
                        width,
                        height,
                        t,
                        window,
                        cx,
                    )
                } else {
                    empty(
                        t.tr("Loading Git status…", "正在读取 Git 状态…"),
                        false,
                        false,
                        t,
                        cx,
                    )
                }
            }
        }
    };
    let commit_menu = state
        .commit_menu
        .as_ref()
        .map(|menu| render_commit_context_menu(state, menu, t, cx));
    // Keep a usable area for the file list when the pane is below a split.
    let panel = if height < 320. && (state.repo().is_some() || state.active_subrepo.is_some()) {
        root.child(
            div()
                .id("git-short-pane")
                .size_full()
                .overflow_y_scrollbar()
                .child(body.flex_none().h(px(320.))),
        )
    } else {
        root.child(body)
    };
    panel
        .when_some(commit_menu, |d, menu| d.child(menu))
        .into_any_element()
}

fn render_commit_context_menu(
    state: &State,
    menu: &CommitContextMenu,
    t: Theme,
    cx: &Context<Workbench>,
) -> AnyElement {
    let oid_for_sha = menu.oid.clone();
    let oid_for_msg = menu.oid.clone();
    let subject_for_msg = menu.subject.clone();
    let remote_target = menu
        .pushed
        .then(|| remote_commit_url(state.active_remote(), &menu.oid))
        .flatten();
    let edge = t
        .c("border-default")
        .opacity(if t.dark { 0.85 } else { 0.65 });
    let shadows = vec![
        BoxShadow::new(px(0.), px(1.), edge).blur_radius(px(2.)),
        BoxShadow::new(px(0.), px(10.), t.c("shell-scrim")).blur_radius(px(24.)),
    ];

    let menu_item = |id: &'static str, glyph: &'static str, label: &'static str| {
        row()
            .id(id)
            .role(gpui::Role::MenuItem)
            .aria_label(label)
            .w_full()
            .h(px(28.))
            .px(px(8.))
            .gap(px(7.))
            .rounded(px(6.))
            .cursor_pointer()
            .text_size(px(12.))
            .text_color(t.c("text-primary"))
            .hover(|s| s.bg(t.c("bg-hover")))
            .active(|s| s.bg(t.c("bg-selected")))
            .child(icon(glyph, 13., t.c("text-secondary")))
            .child(div().flex_1().min_w_0().truncate().child(label))
    };

    let mut panel = col()
        .id("git-commit-context-menu")
        .w(px(196.))
        .p(px(4.))
        .gap(px(2.))
        .rounded(px(10.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-default"))
        .shadow(shadows)
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
            this.live_git.close_commit_menu();
            cx.notify();
        }))
        .child(
            menu_item(
                "git-commit-menu-copy-sha",
                "Copy01Icon",
                t.tr("Copy commit SHA", "复制提交 SHA"),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.live_git.close_commit_menu();
                cx.write_to_clipboard(ClipboardItem::new_string(oid_for_sha.clone()));
                this.notice(this.theme.tr("Commit SHA copied", "已复制提交 SHA"), cx);
                cx.notify();
            })),
        )
        .child(
            menu_item(
                "git-commit-menu-copy-msg",
                "Copy01Icon",
                t.tr("Copy commit message", "复制提交说明"),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.live_git.close_commit_menu();
                this.copy_git_commit_message(&oid_for_msg, &subject_for_msg, cx);
                cx.notify();
            })),
        );

    if let Some((provider, url)) = remote_target {
        let open_label = match provider {
            HostingProvider::Gitlab => t.tr("Open on GitLab", "在 GitLab 中打开"),
            HostingProvider::Github => t.tr("Open on GitHub", "在 GitHub 中打开"),
        };
        panel = panel
            .child(div().w_full().h(px(1.)).my(px(2.)).bg(t.c("border-subtle")))
            .child(
                menu_item(
                    "git-commit-menu-open-remote",
                    "LinkSquare02Icon",
                    open_label,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.live_git.close_commit_menu();
                    cx.open_url(&url);
                    cx.notify();
                })),
            );
    }

    deferred(
        anchored()
            .position(menu.position)
            .snap_to_window_with_margin(px(8.))
            .child(panel),
    )
    .with_priority(100)
    .into_any_element()
}

pub(super) fn worktree_unavailable(
    state: &str,
    inspectable: bool,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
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
                "会话工作树尚未就绪或信息不完整，Git 不会静默回退到主仓库。",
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

pub(super) fn worktree_info_btn(t: Theme, cx: &Context<Workbench>) -> gpui::Stateful<Div> {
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

pub(super) fn empty(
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

fn branch_label(detached: bool, oid: Option<&str>, branch: Option<&str>, t: Theme) -> String {
    if detached {
        let short = oid.unwrap_or_default().chars().take(8).collect::<String>();
        format!("{} {short}", t.tr("Detached HEAD", "HEAD 已分离"))
    } else {
        branch
            .map(str::to_owned)
            .unwrap_or_else(|| t.tr("No commits yet", "尚无提交").to_owned())
    }
}

pub(super) fn hint(text: impl Into<SharedString>, t: Theme) -> Div {
    div()
        .min_w_0()
        .truncate()
        .text_size(px(11.5))
        .text_color(t.c("text-tertiary"))
        .child(text.into())
}

#[allow(clippy::too_many_arguments)]
fn workspace(
    state: &State,
    repo: &ActiveRepoView<'_>,
    has_worktree: bool,
    can_manage_repos: bool,
    addable_worktree_repos: &[AddableWorktreeRepo],
    adding_worktree_repo: bool,
    width: f32,
    height: f32,
    t: Theme,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Div {
    let active_page = state.active_page();
    let on_changes = *active_page == Page::Changes;
    let on_commits = matches!(
        active_page,
        Page::Commits
            | Page::Commit {
                from_graph: false,
                ..
            }
    );
    let on_graph = matches!(
        active_page,
        Page::Graph
            | Page::Commit {
                from_graph: true,
                ..
            }
    );
    let on_pr = *active_page == Page::PullRequest;
    let branches = *active_page == Page::Branches;
    let label = branch_label(repo.detached, repo.oid, repo.branch, t);
    let count = repo.files.len() + repo.omitted;
    let is_subrepo = repo.is_subrepo;
    let writing = state.writing();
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
        .when_some(
            repo.branch.map(str::to_owned).filter(|_| width >= 330.),
            |d, name| {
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
            },
        )
        .child(
            icon_tool_btn("git-refresh", "RefreshIcon", false, writing, t)
                .tooltip(move |window, cx| Tooltip::new(t.tr("Refresh", "刷新")).build(window, cx))
                .when(!writing, |d| {
                    d.on_click(cx.listener(move |this, _, _, cx| {
                        if is_subrepo {
                            this.live_git.refresh_subrepo();
                        } else {
                            this.live_git.refresh();
                        }
                        cx.notify();
                    }))
                }),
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
                    Tooltip::new(t.tr("Switch or create branch", "切换或新建分支"))
                        .build(window, cx)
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
                .child(crate::ui::chevron_down_up(
                    "live-git-branches-chev",
                    branches,
                    12.,
                    t.c("text-placeholder"),
                    t,
                )),
        )
        .when_some(
            repo.location.map(str::to_owned).filter(|_| width >= 370.),
            |d, loc| d.child(hint(loc, t)),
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
        .when_some(repo.upstream, |d, upstream| {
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
            .map(|op| format!("{} · {op}", t.tr("In progress", "操作进行中")))
    };
    let sync_strip = match active_page {
        Page::Changes | Page::Commits | Page::Graph => {
            sections::remote_sync_strip(state, repo, width, t, cx)
        }
        _ => None,
    };
    let has_sync_strip = sync_strip.is_some();
    let page = match active_page {
        Page::Branches => branch_list(state, repo, t, cx),
        Page::Commits => commits(state, repo, t, cx),
        Page::Graph => sections::graph_view(state, width, t, cx),
        Page::PullRequest => pr::render(state, t, cx),
        Page::Changes | Page::Commit { .. } => changes(state, repo, width, height, t, window, cx),
    };
    col().size_full().min_h_0().child(tabs).child(
        col()
            .w_full()
            .flex_1()
            .min_h_0()
            .px(px(10.))
            .py(px(8.))
            .gap(px(6.))
            .when_some(
                repositories::switcher_bar(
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
            .child(header)
            .when_some(
                state
                    .last_failure
                    .as_ref()
                    .filter(|f| f.subrepo_handle.as_deref() == state.active_handle()),
                |d, fail| {
                    let op_name = failure_operation_label(fail.operation, t);
                    let summary = if t.zh {
                        format!("上次 Git {op_name}失败")
                    } else {
                        format!("Last Git {op_name} failed")
                    };
                    d.child(
                        row()
                            .w_full()
                            .flex_none()
                            .flex_wrap()
                            .gap(px(6.))
                            .px(px(9.))
                            .py(px(6.))
                            .rounded(px(8.))
                            .bg(t.c("danger-tint"))
                            .border_1()
                            .border_color(t.c("danger-border"))
                            .child(icon("Alert02Icon", 13., t.c("danger")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(t.c("danger"))
                                    .child(summary),
                            )
                            .child(
                                pane_btn(
                                    "git-last-failure-view-log",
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
                            .child(
                                icon_tool_btn(
                                    "git-last-failure-dismiss",
                                    "Cancel01Icon",
                                    false,
                                    false,
                                    t,
                                )
                                .tooltip(move |window, cx| {
                                    Tooltip::new(t.tr("Dismiss", "关闭提示")).build(window, cx)
                                })
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.live_git.dismiss_last_failure();
                                        cx.notify();
                                    },
                                )),
                            ),
                    )
                },
            )
            .when(writing, |d| {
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
            .when(!has_sync_strip, |d| {
                d.when_some(blocked, |d, msg| {
                    d.child(hint(msg, t).text_color(t.c("danger")))
                })
            })
            .child(page),
    )
}

fn branch_list(state: &State, repo: &ActiveRepoView<'_>, t: Theme, cx: &Context<Workbench>) -> Div {
    let blocked = repo.blocked() || state.writing();
    let top = row()
        .w_full()
        .flex_none()
        .gap(px(6.))
        .items_center()
        .child(hint(t.tr("Branches", "分支"), t).flex_1())
        .child(
            pane_btn(
                "git-branch-new",
                Some("Add01Icon"),
                t.tr("New branch", "新建分支"),
                false,
                blocked,
                t,
            )
            .when(!blocked, |d| {
                d.on_click(cx.listener(|this, _, _, cx| {
                    this.live_git.open_new_branch_dialog();
                    cx.notify();
                }))
            }),
        );

    let Some(list) = state.active_branches() else {
        return col()
            .flex_1()
            .min_h_0()
            .w_full()
            .gap(px(5.))
            .child(top)
            .child(if state.failure.is_some() {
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
            });
    };
    if list.branches.is_empty() && list.omitted == 0 {
        return col()
            .flex_1()
            .min_h_0()
            .w_full()
            .gap(px(5.))
            .child(top)
            .child(empty(
                t.tr("No branches yet", "尚无分支"),
                false,
                false,
                t,
                cx,
            ));
    }
    let rows = uniform_list(
        "git-live-branches",
        list.branches.len(),
        cx.processor(move |this, range: Range<usize>, _, cx| {
            let Some(list) = this.live_git.active_branches() else {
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
        .child(top)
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

fn commits(state: &State, repo: &ActiveRepoView<'_>, t: Theme, cx: &Context<Workbench>) -> Div {
    let behind = repo.upstream.map_or(0, |up| up.behind);
    let unpushed_count = repo.commits.iter().filter(|c| !c.pushed).count();
    let pushed_count = repo.commits.len().saturating_sub(unpushed_count);
    let default_branch = state.default_branch();
    let on_default = repo.branch.is_some() && repo.branch == default_branch;
    let writing = state.writing();
    let pull_target = repo.can_pull();
    let can_push_or_publish = behind == 0
        && !repo.blocked()
        && (repo.can_push().is_some()
            || repo.can_publish_repo()
            || (repo.can_publish_unknown_remote()
                && state
                    .active_branches()
                    .is_some_and(|b| !b.remotes.is_empty())));

    if repo.commits.is_empty() && behind == 0 {
        let msg = if let Some(base) = default_branch.filter(|_| !on_default) {
            if t.zh {
                format!("当前分支相对 {base} 尚无新提交")
            } else {
                format!("No commits ahead of {base}")
            }
        } else {
            t.tr(
                "No commits ahead of the base branch",
                "当前分支没有领先基准分支的提交",
            )
            .to_owned()
        };
        return col()
            .flex_1()
            .min_h_0()
            .w_full()
            .p(px(16.))
            .gap(px(10.))
            .items_center()
            .justify_center()
            .child(icon("GitCommitIcon", 20., t.c("text-disabled")))
            .child(hint(msg, t));
    }

    let mut container = col().flex_1().min_h_0().w_full().gap(px(6.));
    if behind > 0 {
        let label = if t.zh {
            format!("待拉取 · {behind}")
        } else {
            format!("To pull · {behind}")
        };
        container = container.child(
            row()
                .w_full()
                .flex_none()
                .px(px(8.))
                .py(px(6.))
                .rounded(px(8.))
                .bg(t.c("bg-subtle"))
                .gap(px(6.))
                .child(icon("Download04Icon", 13., t.c("warning")))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("warning"))
                        .child(label),
                )
                .when(pull_target.is_some(), |d| {
                    d.child(
                        pane_btn(
                            "git-commits-pull",
                            Some("Download04Icon"),
                            t.tr("Pull", "拉取"),
                            true,
                            writing,
                            t,
                        )
                        .when(!writing, |d| {
                            d.on_click(cx.listener(|this, _, _, cx| {
                                this.live_git.review_pull();
                                cx.notify();
                            }))
                        }),
                    )
                }),
        );
    }

    if unpushed_count > 0 || pushed_count > 0 {
        let summary = if unpushed_count > 0 && pushed_count > 0 {
            if t.zh {
                format!("未推送 {unpushed_count} · 已推送 {pushed_count}")
            } else {
                format!("{unpushed_count} not pushed · {pushed_count} pushed")
            }
        } else if unpushed_count > 0 {
            if t.zh {
                format!("未推送 {unpushed_count}")
            } else {
                format!("{unpushed_count} not pushed")
            }
        } else if t.zh {
            format!("已推送 {pushed_count}")
        } else {
            format!("{pushed_count} pushed")
        };
        let push_label = match repo.can_push() {
            Some((_, _, true)) => t.tr("Publish", "发布分支").to_owned(),
            Some(_) => {
                if t.zh {
                    format!("推送 {unpushed_count}")
                } else {
                    format!("Push {unpushed_count}")
                }
            }
            None if repo.can_publish_repo() => t.tr("Publish repo", "发布仓库").to_owned(),
            None => t.tr("Publish branch", "发布分支").to_owned(),
        };
        container = container.child(
            row()
                .w_full()
                .flex_none()
                .px(px(6.))
                .gap(px(6.))
                .items_center()
                .child(hint(summary, t).flex_1())
                .when(unpushed_count > 0 && can_push_or_publish, |d| {
                    d.child(
                        pane_btn(
                            "git-commits-push",
                            Some("Upload04Icon"),
                            push_label,
                            true,
                            writing,
                            t,
                        )
                        .when(!writing, |d| {
                            d.on_click(cx.listener(|this, _, _, cx| {
                                this.live_git.push_now();
                                cx.notify();
                            }))
                        }),
                    )
                }),
        );
    }

    if !repo.commits.is_empty() {
        let list = uniform_list(
            "git-live-commits",
            repo.commits.len(),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let Some(repo) = this.live_git.active_repo_view() else {
                    return Vec::new();
                };
                range
                    .filter_map(|index| {
                        let commit = repo.commits.get(index)?;
                        let oid = commit.oid.clone();
                        let oid_menu = oid.clone();
                        let subject_menu = commit.subject.clone();
                        let pushed_menu = commit.pushed;
                        let short: String = oid.chars().take(8).collect();
                        let status = if commit.pushed {
                            t.tr("Pushed", "已推送")
                        } else {
                            t.tr("Not pushed", "未推送")
                        };
                        let author = this.live_git.commit_author_display(commit);
                        let mut meta = match &author {
                            Some(info) => format!("{short} · {} · {status}", info.name),
                            None => format!("{short} · {status}"),
                        };
                        if let Some(when) = commit.authored_at.filter(|ms| *ms != 0) {
                            meta.push_str(" · ");
                            meta.push_str(&popover::short_ago_ms(
                                when,
                                popover::now_epoch_ms(),
                                t.zh,
                            ));
                        }
                        let leading = match author {
                            Some(info) => sections::commit_author_avatar(
                                info.name,
                                &info.initials,
                                info.palette,
                                info.image,
                                18.,
                                t,
                            )
                            .into_any_element(),
                            None => icon(
                                "GitCommitIcon",
                                14.,
                                t.c(if commit.pushed {
                                    "text-tertiary"
                                } else {
                                    "primary-from"
                                }),
                            )
                            .into_any_element(),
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
                                .on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                        cx.stop_propagation();
                                        this.live_git.open_commit_menu(CommitContextMenu {
                                            oid: oid_menu.clone(),
                                            subject: subject_menu.clone(),
                                            pushed: pushed_menu,
                                            position: ev.position,
                                        });
                                        cx.notify();
                                    }),
                                )
                                .child(leading)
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
                                        .child(hint(meta, t)),
                                )
                                .child(icon("ArrowRight01Icon", 12., t.c("text-tertiary"))),
                        )
                    })
                    .collect::<Vec<_>>()
            }),
        );
        container = container.child(list.w_full().flex_1().min_h_0());
    }

    if let Some(base) = default_branch.filter(|_| !on_default) {
        container = container.child(
            row()
                .w_full()
                .flex_none()
                .px(px(6.))
                .gap(px(5.))
                .child(icon("GitBranchIcon", 12., t.c("text-tertiary")))
                .child(hint(
                    if t.zh {
                        format!("基于 {base}")
                    } else {
                        format!("From {base}")
                    },
                    t,
                )),
        );
    }

    container
}

fn changes(
    state: &State,
    repo: &ActiveRepoView<'_>,
    width: f32,
    height: f32,
    t: Theme,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Div {
    let mut body = col().w_full().flex_1().min_h_0().gap(px(5.));
    let active_page = state.active_page();
    let working = *active_page == Page::Changes;
    let omitted = if working {
        repo.omitted
    } else {
        let (commit_oid, from_graph) = match active_page {
            Page::Commit { oid, from_graph } => (Some(oid.clone()), *from_graph),
            _ => (None, false),
        };
        let back_label = if from_graph {
            t.tr("Graph", "分支图")
        } else {
            t.tr("Commits", "提交")
        };
        let detail_actions = commit_oid.as_deref().map(|oid| {
            let oid_sha = oid.to_owned();
            let detail_msg = state
                .active_details()
                .map(|d| format_commit_message(&d.subject, &d.body));
            let remote_link = state
                .is_commit_pushed(oid)
                .then(|| remote_commit_url(state.active_remote(), oid))
                .flatten();
            row()
                .flex_none()
                .gap(px(2.))
                .child(
                    icon_tool_btn("git-commit-copy-sha", "Copy01Icon", false, false, t)
                        .tooltip(move |window, cx| {
                            Tooltip::new(t.tr("Copy commit SHA", "复制提交 SHA")).build(window, cx)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(oid_sha.clone()));
                            this.notice(this.theme.tr("Commit SHA copied", "已复制提交 SHA"), cx);
                        })),
                )
                .when_some(detail_msg, |r, msg| {
                    r.child(
                        icon_tool_btn("git-commit-copy-msg", "File01Icon", false, false, t)
                            .tooltip(move |window, cx| {
                                Tooltip::new(t.tr("Copy commit message", "复制提交说明"))
                                    .build(window, cx)
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(msg.clone()));
                                this.notice(
                                    this.theme.tr("Commit message copied", "已复制提交说明"),
                                    cx,
                                );
                            })),
                    )
                })
                .when_some(remote_link, |r, (provider, url)| {
                    let tip = match provider {
                        HostingProvider::Gitlab => t.tr("Open on GitLab", "在 GitLab 中打开"),
                        HostingProvider::Github => t.tr("Open on GitHub", "在 GitHub 中打开"),
                    };
                    r.child(
                        icon_tool_btn(
                            "git-commit-open-remote",
                            "LinkSquare02Icon",
                            false,
                            false,
                            t,
                        )
                        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                        .on_click(move |_, _, cx| {
                            cx.open_url(&url);
                        }),
                    )
                })
        });
        body = body.child(
            row()
                .w_full()
                .gap(px(6.))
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
                .when_some(state.active_details(), |d, detail| {
                    let img = detail
                        .avatar_key
                        .as_deref()
                        .and_then(|k| state.commit_avatar_image(k));
                    let initials = if detail.author_initials.is_empty() {
                        avatar::fallback_author_initials(&detail.author)
                    } else {
                        detail.author_initials.clone()
                    };
                    let palette = if detail.author_initials.is_empty() {
                        avatar::fallback_palette_index(&detail.author)
                    } else {
                        detail.author_palette
                    };
                    d.child(sections::commit_author_avatar(
                        &detail.author,
                        &initials,
                        palette,
                        img,
                        18.,
                        t,
                    ))
                    .child(
                        hint(format!("{} · {}", detail.author, detail.subject), t)
                            .flex_1()
                            .min_w_0(),
                    )
                })
                .when(state.active_details().is_none(), |d| {
                    d.child(div().flex_1())
                })
                .when_some(detail_actions, |d, actions| d.child(actions)),
        );
        if let Some(detail) = state.active_details()
            && !detail.body.trim().is_empty()
        {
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
                    .child(detail.body.trim().to_owned()),
            );
        }
        let Some(details) = state.active_details() else {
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
    if state.active_files().is_empty() {
        if omitted == 0 {
            body = body.child(empty(t.tr("No changes", "没有更改"), false, false, t, cx));
        }
        if working {
            body = body.child(sections::stash_section(state, repo, width, t, cx));
        }
        return body;
    }
    let total = repo.selectable_count();
    let blocked = repo.blocked() || state.writing();
    if working {
        let n = state.active_selected().len();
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
                .gap(px(6.))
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
                .when(n > 0 && !blocked, |d| {
                    d.child(
                        pane_btn(
                            "git-discard-selected",
                            Some("Delete02Icon"),
                            if width >= 330. {
                                t.tr("Discard", "还原所选")
                            } else {
                                t.tr("Discard", "还原")
                            },
                            false,
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_git.review_discard_selected();
                            cx.notify();
                        })),
                    )
                })
                .child(div().flex_1())
                .child(line_counts(repo.insertions, repo.deletions, t))
                .when(width > 340., |d| {
                    d.child(line_bar(repo.insertions, repo.deletions, t))
                }),
        );
    }
    if let Some(scroll) = state.active_list() {
        body = body.child(file_list::render(
            state, scroll, width, height, t, window, cx,
        ));
    }
    if working {
        body = body.child(sections::stash_section(state, repo, width, t, cx));
    }
    if working && !repo.blocked() {
        body = body.child(commit_box(state, repo, total, width, height, t, cx));
    }
    body
}

pub(super) fn badge(status: Change, t: Theme) -> Div {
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
    focused: bool,
    width: f32,
    height: f32,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let Some(file) = state.active_files().get(index) else {
        return div();
    };
    let working = *state.active_page() == Page::Changes;
    let is_subrepo = state.active_subrepo.is_some();
    let blocked = state.writing() || state.active_repo_view().is_none_or(|r| r.blocked());
    let open = state.active_expanded() == Some(index);
    let check = if state.active_selected().contains(&file.key()) {
        CheckState::All
    } else {
        CheckState::None
    };
    let conflict = file.status == Change::Conflicted;
    let name = file_name(&file.path).to_owned();
    let folder = parent_folder(&file.path).to_owned();
    let tip: SharedString = file
        .old_path
        .as_ref()
        .map_or_else(|| file.path.clone(), |p| format!("{p} → {}", file.path))
        .into();
    let mut line = row()
        .w_full()
        .h(px(file_list::ROW_HEIGHT))
        .gap(px(5.))
        .px(px(5.))
        .rounded(px(6.))
        .when(open, |d| d.bg(t.c("bg-selected")));
    if working {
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
        .role(Role::Button)
        .aria_label(tip.clone())
        .aria_expanded(open)
        .when(focused, |d| {
            d.aria_active_descendant().shadow(vec![
                BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color"))
                    .spread_radius(px(1.))
                    .inset(),
            ])
        })
        .flex_1()
        .min_w_0()
        .h_full()
        .gap(px(6.))
        .cursor_pointer()
        .rounded(px(6.))
        .hover(|s| s.bg(t.c("bg-hover")))
        .tooltip(move |window, cx| {
            Tooltip::new(format!("{tip}\n{}", file_list::navigation_hint(t))).build(window, cx)
        })
        .on_click(cx.listener(move |this, _, _, cx| {
            this.live_git.toggle_active_diff(index);
            cx.notify();
        }))
        .child(crate::ui::chevron(
            ("live-git-diff-chev", index),
            open,
            11.,
            t.c("text-placeholder"),
            t,
        ))
        .child(badge(file.status, t))
        .child(
            row()
                .min_w_0()
                .flex_1()
                .gap(px(5.))
                .child(div().min_w_0().truncate().text_size(px(12.5)).child(name))
                .when(!folder.is_empty() && width > 310., |d| {
                    d.child(hint(folder, t))
                }),
        )
        .when_some(
            file.insertions.zip(file.deletions),
            |d, (added, deleted)| d.child(line_counts(added, deleted, t)),
        );
    line = line.child(entry);
    if working && !conflict && !blocked {
        line = line.child(
            icon_tool_btn(
                ("git-discard-file", index),
                "ArrowTurnBackwardIcon",
                false,
                false,
                t,
            )
            .tooltip(move |window, cx| {
                Tooltip::new(t.tr("Discard changes", "还原此文件更改")).build(window, cx)
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.live_git.review_discard_file(index);
                cx.notify();
            })),
        );
    }
    if working {
        if is_subrepo {
            if let Some(handle) = state.active_handle().map(str::to_owned) {
                let diff_path = file.path.clone();
                line = line.child(
                    icon_tool_btn(
                        ("git-open-diff-pane", index),
                        "GitCompareIcon",
                        false,
                        false,
                        t,
                    )
                    .tooltip(move |window, cx| {
                        Tooltip::new(t.tr("Open full diff", "在差异面板中打开")).build(window, cx)
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_live_subrepo_diff(&handle, &diff_path, window, cx);
                    })),
                );
            }
            if file.status != Change::Deleted
                && let Some(open_path) = subrepo_file_in_workspace(
                    state
                        .active_subrepo
                        .as_ref()
                        .and_then(|s| s.location.as_deref()),
                    &file.path,
                )
            {
                line = line.child(
                    icon_tool_btn(("git-open-file", index), "FolderOpenIcon", false, false, t)
                        .tooltip(move |window, cx| {
                            Tooltip::new(t.tr("Open file", "打开文件")).build(window, cx)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_live_file(&open_path, true, cx);
                        })),
                );
            }
        } else {
            let prefix = state.repo().and_then(|r| r.workspace_prefix.as_deref());
            let rel_path =
                workspace_relative_from_repo_path(state.project_path(), prefix, &file.path)
                    .map(str::to_owned);
            if let Some(diff_path) = rel_path.clone() {
                line = line.child(
                    icon_tool_btn(
                        ("git-open-diff-pane", index),
                        "GitCompareIcon",
                        false,
                        false,
                        t,
                    )
                    .tooltip(move |window, cx| {
                        Tooltip::new(t.tr("Open full diff", "在差异面板中打开")).build(window, cx)
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_live_git_diff(this.active, &diff_path, window, cx);
                    })),
                );
            }
            if file.status != Change::Deleted
                && let Some(open_path) = rel_path
            {
                line = line.child(
                    icon_tool_btn(("git-open-file", index), "FolderOpenIcon", false, false, t)
                        .tooltip(move |window, cx| {
                            Tooltip::new(t.tr("Open file", "打开文件")).build(window, cx)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_live_file(&open_path, true, cx);
                        })),
                );
            }
        }
    }
    col()
        .w_full()
        .child(line)
        .when(open, |d| d.child(inline_diff(state, height, t, cx)))
}

pub(super) fn render_diff_row(a: Option<usize>, b: Option<usize>, line: &str, t: Theme) -> Div {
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
        .child(number(a))
        .child(number(b))
        .child(div().flex_none().text_color(t.c(ink)).child(sign))
        .child(div().flex_none().pr(px(8.)).child(content))
}

pub(super) fn render_encoding_picker(
    id_prefix: &'static str,
    encoding: &DiffEncoding,
    for_preview: bool,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let recognized = encoding.recognized_label();
    let auto_selected = encoding.chosen.is_none();
    let mut menu = col()
        .w_full()
        .flex_none()
        .p(px(6.))
        .gap(px(2.))
        .bg(t.c("bg-subtle"))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .child(
            row()
                .id((id_prefix, 0usize))
                .w_full()
                .h(px(26.))
                .px(px(7.))
                .gap(px(6.))
                .rounded(px(6.))
                .when(auto_selected, |d| d.bg(t.c("bg-selected")))
                .cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.live_git.set_diff_encoding(None, for_preview);
                    cx.notify();
                }))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(11.5))
                        .font_weight(if auto_selected {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .child(t.tr("Automatic", "自动检测")),
                )
                .when_some(recognized, |r, rec| {
                    r.child(hint(rec, t).text_size(px(10.5)))
                })
                .when(auto_selected, |r| {
                    r.child(icon("Tick02Icon", 12., t.c("control-on")))
                }),
        );
    let mut options = row().w_full().flex_wrap().gap(px(4.)).pt(px(4.));
    for (idx, (code, display)) in TEXT_ENCODINGS.iter().enumerate() {
        let selected = encoding.chosen.as_deref() == Some(*code);
        let code_owned = (*code).to_owned();
        options = options.child(
            pane_btn((id_prefix, idx + 1), None, *display, selected, false, t).on_click(
                cx.listener(move |this, _, _, cx| {
                    this.live_git
                        .set_diff_encoding(Some(&code_owned), for_preview);
                    cx.notify();
                }),
            ),
        );
    }
    menu = menu.child(options);
    menu
}

fn inline_diff(state: &State, height: f32, t: Theme, cx: &Context<Workbench>) -> Div {
    let mut frame = col()
        .w_full()
        .min_w_0()
        .mb(px(6.))
        .rounded(px(7.))
        .border_1()
        .border_color(t.c("border-subtle"))
        .bg(t.c("bg-code-block"))
        .overflow_hidden();
    if let Some(enc) = state.active_diff_encoding() {
        let label = enc
            .active_label()
            .unwrap_or_else(|| t.tr("Automatic", "自动检测").to_owned());
        frame = frame.child(
            row()
                .w_full()
                .h(px(26.))
                .px(px(6.))
                .gap(px(6.))
                .bg(t.c("bg-subtle"))
                .border_b_1()
                .border_color(t.c("border-subtle"))
                .child(div().flex_1())
                .child(
                    pane_btn(
                        "git-inline-diff-encoding",
                        Some("TextFontIcon"),
                        label,
                        state.encoding_menu_open,
                        state.writing(),
                        t,
                    )
                    .when(!state.writing(), |b| {
                        b.on_click(cx.listener(|this, _, _, cx| {
                            this.live_git.toggle_encoding_menu();
                            cx.notify();
                        }))
                    }),
                ),
        );
        if state.encoding_menu_open {
            frame = frame.child(render_encoding_picker("git-inline-enc", enc, false, t, cx));
        }
    }
    let diff_failed = matches!(state.failure, Some(Request::Diff | Request::SubrepoDiff));
    let note = match state.active_diff() {
        None if diff_failed => {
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
                ("git-live-diff", state.active_expanded().unwrap_or_default()),
                rows.len(),
                cx.processor(move |this, range: Range<usize>, _, _| {
                    let Some(Diff::Text { rows, .. }) = this.live_git.active_diff() else {
                        return Vec::new();
                    };
                    range
                        .filter_map(|i| rows.get(i))
                        .map(|(a, b, line)| render_diff_row(*a, *b, line, t))
                        .collect::<Vec<_>>()
                }),
            )
            .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
            .with_width_from_item(widest)
            .h(px(viewport))
            .w_full()
            .min_w_0()
            .font_family(gpui_component::Theme::global(cx).mono_font_family.clone())
            .text_size(gpui_component::Theme::global(cx).mono_font_size)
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

fn commit_box(
    state: &State,
    repo: &ActiveRepoView<'_>,
    total: usize,
    width: f32,
    height: f32,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let Some(input) = &state.draft.input else {
        return div();
    };
    let count = state.active_selected().len();
    let text = input.read(cx).value();
    let message = text.trim();
    let too_long = message.encode_utf16().count() > 65_536;
    let writing = state.writing();
    let ai_loading = state.commit_message_loading;
    let ambiguous = repo.ambiguous_commit(Some(state.active_selected()));
    let can_ai = !ambiguous && !writing && !ai_loading && count > 0 && count <= 1000;
    let disabled = writing
        || ambiguous
        || message.is_empty()
        || count == 0
        || count > 1000
        || too_long
        || message.contains('\0');
    let can_push = repo.can_push().is_some();
    let has_pr = matches!(state.active_pr(), Some(PullRequestView::Pr(_)));
    let can_commit_pr = can_push
        && !has_pr
        && state.active_github_repo().is_some()
        && repo.branch.is_some()
        && state.default_branch().is_some()
        && state.default_branch() != repo.branch;
    let compact_actions = width < 360.;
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
        .when(ambiguous, |d| d.child(ambiguous_commit_hint(t)))
        .child(
            row()
                .w_full()
                .flex_wrap()
                .gap(px(5.))
                .child(hint(label, t).flex_1())
                .child(
                    icon_tool_btn("git-commit-ai-msg", "SparklesIcon", ai_loading, !can_ai, t)
                        .tooltip(move |window, cx| {
                            let tip = if ai_loading {
                                t.tr("Generating commit message…", "正在生成提交说明…")
                            } else {
                                t.tr("Generate commit message with AI", "AI 生成提交说明")
                            };
                            Tooltip::new(tip).build(window, cx)
                        })
                        .when(can_ai, |d| {
                            d.on_click(cx.listener(|this, _, _, cx| {
                                this.live_git.request_commit_message();
                                cx.notify();
                            }))
                        }),
                )
                .when(can_push, |d| {
                    d.child(
                        pane_btn(
                            "git-commit-and-push",
                            Some("Upload04Icon"),
                            if compact_actions {
                                t.tr("Push", "并推送")
                            } else {
                                t.tr("Commit & Push", "提交并推送")
                            },
                            false,
                            disabled,
                            t,
                        )
                        .when(!disabled, |b| {
                            b.on_click(cx.listener(|this, _, _, cx| {
                                if let Some(input) = &this.live_git.draft.input {
                                    let message = input.read(cx).value();
                                    this.live_git.submit_commit_and_push(&message, false);
                                    cx.notify();
                                }
                            }))
                        }),
                    )
                })
                .when(can_commit_pr, |d| {
                    d.child(
                        pane_btn(
                            "git-commit-and-pr",
                            Some("GitPullRequestIcon"),
                            if compact_actions {
                                t.tr("PR", "建 PR")
                            } else {
                                t.tr("Commit & PR", "提交并建 PR")
                            },
                            false,
                            disabled,
                            t,
                        )
                        .when(!disabled, |b| {
                            b.on_click(cx.listener(|this, _, _, cx| {
                                if let Some(input) = &this.live_git.draft.input {
                                    let message = input.read(cx).value();
                                    this.live_git.submit_commit_and_push(&message, true);
                                    cx.notify();
                                }
                            }))
                        }),
                    )
                })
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
                                this.live_git.submit_commit(&message);
                                cx.notify();
                            }
                        }))
                    }),
                ),
        )
}

fn ambiguous_commit_hint(t: Theme) -> Div {
    div()
        .w_full()
        .text_size(px(11.5))
        .text_color(t.c("danger"))
        .child(t.tr(
            "Two changes share a path. Resolve the deletion and replacement before committing this path.",
            "同一路径有两项更改。提交该路径前，请先处理删除项和替换文件。",
        ))
}

pub(super) fn render_dialog(
    state: &State,
    dialog: &GitDialog,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let busy = state.writing();
    let repo_label = state
        .active_subrepo
        .as_ref()
        .map(|s| s.name.clone())
        .unwrap_or_else(|| state.project_path().to_owned());
    let branch_text = state
        .active_repo_view()
        .map(|r| branch_label(r.detached, r.oid, r.branch, t))
        .unwrap_or_default();

    let context_card = col()
        .w_full()
        .flex_none()
        .gap(px(3.))
        .p(px(8.))
        .rounded(px(8.))
        .bg(t.c("bg-subtle"))
        .child(hint(
            format!("{}: {repo_label}", t.tr("Repository", "仓库")),
            t,
        ))
        .when(!branch_text.is_empty(), |d| {
            d.child(hint(
                format!("{}: {branch_text}", t.tr("Branch", "当前分支")),
                t,
            ))
        });

    let mut content = col().w_full().gap(px(10.));
    let mut secondary_btn: Option<gpui::Stateful<Div>> = None;
    let confirm_btn: gpui::Stateful<Div>;

    match dialog {
        GitDialog::ConfirmPush {
            remote,
            branch,
            ahead,
            to_default_branch,
            tags,
        } => {
            let has_tags = !tags.is_empty();
            let title = if *to_default_branch {
                t.tr("Push directly to default branch?", "直接推送到默认分支？")
            } else {
                t.tr("Push commits and tags?", "推送提交与标签？")
            };
            let summary = if *ahead > 0 {
                if t.zh {
                    format!("将 {ahead} 个本地提交推送到 {remote}/{branch}。")
                } else {
                    format!("Push {ahead} local commit(s) to {remote}/{branch}.")
                }
            } else if t.zh {
                format!("将当前分支推送到 {remote}/{branch}。")
            } else {
                format!("Push current branch to {remote}/{branch}.")
            };
            content = content
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                .child(context_card)
                .child(
                    div()
                        .font_family(MONO_FONT)
                        .text_size(px(12.))
                        .child(format!("{branch_text} → {remote}/{branch}")),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("text-secondary"))
                        .child(summary),
                );
            if *to_default_branch {
                content = content.child(
                    div()
                        .p(px(8.))
                        .rounded(px(8.))
                        .bg(t.c("bg-subtle"))
                        .border_1()
                        .border_color(t.c("warning"))
                        .text_size(px(11.5))
                        .text_color(t.c("warning"))
                        .child(t.tr(
                            "This pushes straight to the repository's default branch without a pull request.",
                            "此操作会直接推送到默认分支，不经过拉取请求。",
                        )),
                );
            }
            if has_tags {
                let tag_names: String = tags
                    .iter()
                    .take(6)
                    .map(|tg| tg.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                content = content.child(
                    col()
                        .w_full()
                        .gap(px(4.))
                        .p(px(8.))
                        .rounded(px(8.))
                        .bg(t.c("bg-subtle"))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(if t.zh {
                                    format!("{} 个未推送本地标签（原子推送）", tags.len())
                                } else {
                                    format!("{} unpushed local tag(s) (atomic push)", tags.len())
                                }),
                        )
                        .child(hint(tag_names, t)),
                );
                secondary_btn = Some(
                    pane_btn(
                        "git-dialog-push-branch-only",
                        None,
                        t.tr("Push branch only", "仅推送分支"),
                        false,
                        busy,
                        t,
                    )
                    .when(!busy, |d| {
                        d.on_click(cx.listener(|this, _, _, cx| {
                            this.live_git.confirm_push_dialog(false);
                            cx.notify();
                        }))
                    }),
                );
            }
            confirm_btn = pane_btn(
                "git-dialog-confirm",
                Some("Upload04Icon"),
                if has_tags {
                    t.tr("Push with tags", "连同标签推送")
                } else {
                    t.tr("Push", "确认推送")
                },
                true,
                busy,
                t,
            )
            .when(!busy, |d| {
                d.on_click(cx.listener(move |this, _, _, cx| {
                    this.live_git.confirm_push_dialog(has_tags);
                    cx.notify();
                }))
            });
        }
        GitDialog::Discard { entries } => {
            let count = entries.len();
            let has_untracked = entries
                .iter()
                .any(|e| matches!(e.status, Change::Untracked | Change::Added));
            let title = if t.zh {
                format!("还原 {count} 个文件的更改？")
            } else if count == 1 {
                "Discard changes in 1 file?".to_owned()
            } else {
                format!("Discard changes in {count} files?")
            };
            let mut file_list = col().w_full().gap(px(3.));
            for entry in entries.iter().take(20) {
                file_list = file_list.child(
                    row()
                        .w_full()
                        .gap(px(6.))
                        .child(badge(entry.status, t))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family(MONO_FONT)
                                .text_size(px(11.5))
                                .child(entry.path.clone()),
                        ),
                );
            }
            if entries.len() > 20 {
                let extra = entries.len() - 20;
                file_list = file_list.child(hint(
                    if t.zh {
                        format!("另有 {extra} 个文件")
                    } else {
                        format!("{extra} more file(s)")
                    },
                    t,
                ));
            }
            content = content
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                .child(context_card)
                .child(
                    col()
                        .w_full()
                        .p(px(8.))
                        .rounded(px(8.))
                        .bg(t.c("bg-subtle"))
                        .child(file_list),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("danger"))
                        .child(if has_untracked {
                            t.tr(
                                "Tracked edits will revert to HEAD and untracked/added files will be permanently deleted.",
                                "已跟踪文件的改动将恢复至 HEAD，未跟踪或新增文件将被永久删除，且无法撤销。",
                            )
                        } else {
                            t.tr(
                                "Selected working-tree changes will be permanently discarded and cannot be undone.",
                                "所选工作区改动将被永久丢弃且无法撤销。",
                            )
                        }),
                );
            confirm_btn = pane_btn(
                "git-dialog-confirm",
                Some("Delete02Icon"),
                t.tr("Discard changes", "确认还原"),
                true,
                busy,
                t,
            )
            .when(!busy, |d| {
                d.on_click(cx.listener(|this, _, _, cx| {
                    this.live_git.confirm_discard();
                    cx.notify();
                }))
            });
        }
        GitDialog::DropStash {
            stash_ref,
            oid,
            message,
        } => {
            let short: String = oid.chars().take(8).collect();
            content = content
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(t.tr("Drop stash permanently?", "永久删除这条暂存？")),
                )
                .child(context_card)
                .child(
                    col()
                        .w_full()
                        .gap(px(4.))
                        .p(px(8.))
                        .rounded(px(8.))
                        .bg(t.c("bg-subtle"))
                        .child(
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(12.))
                                .child(format!("{stash_ref} · {short}")),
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
                        .text_size(px(12.))
                        .text_color(t.c("danger"))
                        .child(t.tr(
                            "This permanently removes the stash entry from the stack.",
                            "此操作会将该暂存条目从暂存栈永久移除，无法恢复。",
                        )),
                );
            confirm_btn = pane_btn(
                "git-dialog-confirm",
                Some("Delete02Icon"),
                t.tr("Drop stash", "确认删除"),
                true,
                busy,
                t,
            )
            .when(!busy, |d| {
                d.on_click(cx.listener(|this, _, _, cx| {
                    this.live_git.confirm_stash_drop();
                    cx.notify();
                }))
            });
        }
        GitDialog::MergePr {
            number,
            head_oid,
            base,
            method,
            is_merge_request,
        } => {
            let provider = if *is_merge_request {
                HostingProvider::Gitlab
            } else {
                HostingProvider::Github
            };
            let prefix = if *is_merge_request { "!" } else { "#" };
            let short: String = head_oid.chars().take(8).collect();
            let method_str = pr::merge_method_label(*method, provider, t);
            let title = if *is_merge_request {
                if t.zh {
                    format!("合并合并请求 {prefix}{number}？")
                } else {
                    format!("Merge merge request {prefix}{number}?")
                }
            } else if t.zh {
                format!("合并拉取请求 {prefix}{number}？")
            } else {
                format!("Merge pull request {prefix}{number}?")
            };
            content = content
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                .child(context_card)
                .child(
                    col()
                        .w_full()
                        .gap(px(4.))
                        .p(px(8.))
                        .rounded(px(8.))
                        .bg(t.c("bg-subtle"))
                        .child(
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(12.))
                                .child(format!("{prefix}{number} ({short}) → {base}")),
                        )
                        .child(hint(
                            format!("{}: {method_str}", t.tr("Method", "合并方式")),
                            t,
                        )),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("text-secondary"))
                        .child(t.tr(
                            "The remote host will verify the head commit and base branch match before merging.",
                            "远端将核对当前提交哈希与目标分支一致后再执行合并。",
                        )),
                );
            confirm_btn = pane_btn(
                "git-dialog-confirm",
                Some("GitPullRequestIcon"),
                t.tr("Confirm merge", "确认合并"),
                true,
                busy,
                t,
            )
            .when(!busy, |d| {
                d.on_click(cx.listener(|this, _, _, cx| {
                    this.live_git.confirm_merge_pr();
                    cx.notify();
                }))
            });
        }
        GitDialog::DirtyConflict {
            operation,
            files,
            mentions_untracked,
        } => {
            let include_untracked = state.draft.dirty_include_untracked;
            let op_desc = match operation {
                DirtyConflictOp::Switch { branch, .. } => {
                    if t.zh {
                        format!("切换到分支 {branch}")
                    } else {
                        format!("switch to {branch}")
                    }
                }
                DirtyConflictOp::Pull { upstream } => {
                    if t.zh {
                        format!("从 {upstream} 拉取更新")
                    } else {
                        format!("pull from {upstream}")
                    }
                }
            };
            content = content
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(t.tr("Local changes would be overwritten", "本地更改会被覆盖")),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("text-secondary"))
                        .child(if t.zh {
                            format!("您可以先暂存这些改动，再自动继续{op_desc}。")
                        } else {
                            format!(
                                "Stash these local changes and automatically continue to {op_desc}."
                            )
                        }),
                );
            if !files.is_empty() {
                let mut fl = col()
                    .w_full()
                    .gap(px(2.))
                    .p(px(8.))
                    .rounded(px(8.))
                    .bg(t.c("bg-subtle"));
                for f in files.iter().take(12) {
                    fl = fl.child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(11.5))
                            .truncate()
                            .child(f.clone()),
                    );
                }
                content = content.child(fl);
            }
            if let Some(stash_input) = &state.draft.stash_input {
                content = content.child(
                    div()
                        .w_full()
                        .h(px(28.))
                        .px(px(7.))
                        .flex()
                        .items_center()
                        .rounded(px(6.))
                        .bg(t.c("bg-app"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .child(
                            Input::new(stash_input)
                                .with_size(Size::XSmall)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .text_size(px(12.))
                                .text_color(t.c("text-primary")),
                        ),
                );
            }
            content = content.child(
                row()
                    .w_full()
                    .gap(px(6.))
                    .child(
                        checkbox(
                            "git-dialog-dirty-untracked",
                            if include_untracked {
                                CheckState::All
                            } else {
                                CheckState::None
                            },
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_git.draft.dirty_include_untracked =
                                !this.live_git.draft.dirty_include_untracked;
                            cx.notify();
                        })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.))
                            .text_color(t.c("text-secondary"))
                            .child(if *mentions_untracked {
                                t.tr(
                                    "Include untracked files (recommended)",
                                    "包含未跟踪文件（推荐）",
                                )
                            } else {
                                t.tr("Include untracked files", "包含未跟踪文件")
                            }),
                    ),
            );
            confirm_btn = pane_btn(
                "git-dialog-confirm",
                Some("ArchiveArrowDownIcon"),
                t.tr("Stash & continue", "暂存并继续"),
                true,
                busy,
                t,
            )
            .when(!busy, |d| {
                d.on_click(cx.listener(|this, _, _, cx| {
                    let msg = this
                        .live_git
                        .draft
                        .stash_input
                        .as_ref()
                        .map(|inp| inp.read(cx).value().to_string())
                        .unwrap_or_default();
                    let include = this.live_git.draft.dirty_include_untracked;
                    this.live_git.confirm_dirty_conflict(&msg, include);
                    cx.notify();
                }))
            });
        }
        GitDialog::PublishBranch {
            remote,
            branch,
            remotes,
            tags,
        } => {
            let has_tags = !tags.is_empty();
            let selected_remote = remote.clone();
            let selected_remote_only = remote.clone();
            content = content
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(t.tr("Publish branch to remote?", "发布分支到远程仓库？")),
                )
                .child(context_card)
                .child(
                    div()
                        .font_family(MONO_FONT)
                        .text_size(px(12.))
                        .child(format!("{branch} → {remote}/{branch}")),
                );
            if remotes.len() > 1 {
                let mut choices = row().w_full().flex_wrap().gap(px(5.));
                for (idx, choice) in remotes.iter().enumerate() {
                    let active = choice.name == *remote;
                    let rname = choice.name.clone();
                    let id: SharedString = format!("git-dialog-remote-{idx}").into();
                    choices = choices.child(
                        pane_btn(id, None, choice.name.clone(), active, busy, t).when(!busy, |d| {
                            d.on_click(cx.listener(move |this, _, _, cx| {
                                this.live_git.set_publish_branch_remote(rname.clone());
                                cx.notify();
                            }))
                        }),
                    );
                }
                content = content.child(choices);
            }
            if has_tags {
                let tag_names: String = tags
                    .iter()
                    .take(6)
                    .map(|tg| tg.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                content = content.child(
                    col()
                        .w_full()
                        .gap(px(4.))
                        .p(px(8.))
                        .rounded(px(8.))
                        .bg(t.c("bg-subtle"))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(if t.zh {
                                    format!("发现 {} 个未推送本地标签", tags.len())
                                } else {
                                    format!("{} unpushed local tag(s) found", tags.len())
                                }),
                        )
                        .child(hint(tag_names, t)),
                );
                secondary_btn = Some(
                    pane_btn(
                        "git-dialog-publish-branch-only",
                        None,
                        t.tr("Publish branch only", "仅发布分支"),
                        false,
                        busy,
                        t,
                    )
                    .when(!busy, |d| {
                        d.on_click(cx.listener(move |this, _, _, cx| {
                            this.live_git
                                .confirm_publish_branch(&selected_remote_only, false);
                            cx.notify();
                        }))
                    }),
                );
            }
            confirm_btn = pane_btn(
                "git-dialog-confirm",
                Some("Upload04Icon"),
                if has_tags {
                    t.tr("Publish with tags", "连同标签发布")
                } else {
                    t.tr("Publish branch", "发布分支")
                },
                true,
                busy,
                t,
            )
            .when(!busy, |d| {
                d.on_click(cx.listener(move |this, _, _, cx| {
                    this.live_git
                        .confirm_publish_branch(&selected_remote, has_tags);
                    cx.notify();
                }))
            });
        }
        GitDialog::PublishRepo {
            suggested_name,
            visibility,
        } => {
            let current_name = state
                .draft
                .publish_repo_input
                .as_ref()
                .map(|inp| inp.read(cx).value().to_string())
                .unwrap_or_else(|| suggested_name.clone());
            let valid_name = is_valid_repo_name(current_name.trim());
            let current_vis = *visibility;
            content = content
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(t.tr("Publish repository to GitHub", "发布仓库到 GitHub")),
                )
                .child(context_card);
            if let Some(input) = &state.draft.publish_repo_input {
                content = content
                    .child(hint(t.tr("Repository name", "仓库名称"), t))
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
                    );
            }
            if !valid_name {
                content = content.child(
                    hint(
                        t.tr(
                            "Use letters, numbers, '.', '-' or '_'.",
                            "仅支持字母、数字、'.'、'-' 或 '_'。",
                        ),
                        t,
                    )
                    .text_color(t.c("danger")),
                );
            }
            content = content.child(
                row()
                    .w_full()
                    .gap(px(6.))
                    .child(
                        pane_btn(
                            "git-dialog-vis-private",
                            None,
                            t.tr("Private", "私有仓库"),
                            current_vis == RepoVisibility::Private,
                            busy,
                            t,
                        )
                        .when(!busy, |d| {
                            d.on_click(cx.listener(|this, _, _, cx| {
                                this.live_git
                                    .set_publish_repo_visibility(RepoVisibility::Private);
                                cx.notify();
                            }))
                        }),
                    )
                    .child(
                        pane_btn(
                            "git-dialog-vis-public",
                            None,
                            t.tr("Public", "公开仓库"),
                            current_vis == RepoVisibility::Public,
                            busy,
                            t,
                        )
                        .when(!busy, |d| {
                            d.on_click(cx.listener(|this, _, _, cx| {
                                this.live_git
                                    .set_publish_repo_visibility(RepoVisibility::Public);
                                cx.notify();
                            }))
                        }),
                    ),
            );
            confirm_btn = pane_btn(
                "git-dialog-confirm",
                Some("Upload04Icon"),
                t.tr("Publish to GitHub", "确认发布"),
                true,
                busy || !valid_name,
                t,
            )
            .when(!busy && valid_name, |d| {
                d.on_click(cx.listener(move |this, _, _, cx| {
                    let name = this
                        .live_git
                        .draft
                        .publish_repo_input
                        .as_ref()
                        .map(|inp| inp.read(cx).value().to_string())
                        .unwrap_or_default();
                    this.live_git.confirm_publish_repo(&name, current_vis);
                    cx.notify();
                }))
            });
        }
        GitDialog::NewBranch => {
            let current_name = state
                .draft
                .branch_input
                .as_ref()
                .map(|inp| inp.read(cx).value().to_string())
                .unwrap_or_default();
            let trimmed = current_name.trim();
            let valid = is_valid_branch_name(trimmed);
            content = content
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(t.tr("Create new branch", "新建分支")),
                )
                .child(context_card);
            if let Some(input) = &state.draft.branch_input {
                content = content
                    .child(hint(t.tr("Branch name", "分支名称"), t))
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
                    );
            }
            if !trimmed.is_empty() && !valid {
                content = content.child(
                    hint(t.tr("Invalid Git branch name.", "无效的 Git 分支名称。"), t)
                        .text_color(t.c("danger")),
                );
            }
            confirm_btn = pane_btn(
                "git-dialog-confirm",
                Some("Add01Icon"),
                t.tr("Create & switch", "创建并切换"),
                true,
                busy || !valid,
                t,
            )
            .when(!busy && valid, |d| {
                d.on_click(cx.listener(|this, _, _, cx| {
                    let name = this
                        .live_git
                        .draft
                        .branch_input
                        .as_ref()
                        .map(|inp| inp.read(cx).value().to_string())
                        .unwrap_or_default();
                    this.live_git.create_branch(&name);
                    cx.notify();
                }))
            });
        }
        GitDialog::FailureLog => {
            let log_view = &state.failure_log;
            let op_name = if !log_view.operation.is_empty() {
                failure_wire_operation_label(&log_view.operation, t)
            } else if let Some(fail) = &state.last_failure {
                failure_operation_label(fail.operation, t)
            } else {
                t.tr("operation", "操作")
            };
            let title = if t.zh {
                format!("Git {op_name}失败日志")
            } else {
                format!("Git {op_name} output")
            };
            content = content
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                .child(context_card);
            if log_view.truncated {
                content = content.child(hint(
                    t.tr(
                        "Older output trimmed in memory; credentials and auth URLs redacted.",
                        "较早输出已在内存中截断；凭据、密钥及认证 URL 已脱敏。",
                    ),
                    t,
                ));
            }
            let body_box = if log_view.loading {
                div()
                    .w_full()
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(t.c("bg-code-block"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(hint(t.tr("Loading Git output…", "正在加载日志…"), t))
            } else if log_view.failed {
                div()
                    .w_full()
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(t.c("danger-tint"))
                    .border_1()
                    .border_color(t.c("danger-border"))
                    .text_size(px(11.5))
                    .text_color(t.c("danger"))
                    .child(t.tr("Could not load failure log.", "无法加载失败日志。"))
            } else if log_view.empty || log_view.lines.is_empty() {
                div()
                    .w_full()
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(t.c("bg-code-block"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(hint(
                        t.tr("No output from Git.", "Git 没有返回额外输出。"),
                        t,
                    ))
            } else {
                let mut pre = col()
                    .w_full()
                    .p(px(10.))
                    .gap(px(2.))
                    .rounded(px(8.))
                    .bg(t.c("bg-code-block"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .font_family(MONO_FONT)
                    .text_size(px(11.));
                for line in &log_view.lines {
                    pre = pre.child(
                        div()
                            .w_full()
                            .text_color(t.c("text-primary"))
                            .child(line.clone()),
                    );
                }
                pre
            };
            content = content.child(body_box);
            if log_view.total_lines > FAILURE_LOG_PAGE_SIZE {
                let start = log_view.offset + 1;
                let end = (log_view.offset + log_view.lines.len()).min(log_view.total_lines);
                let total = log_view.total_lines;
                let prev_offset = log_view.offset.saturating_sub(FAILURE_LOG_PAGE_SIZE);
                let next_offset = log_view.offset + log_view.lines.len();
                let has_prev = log_view.offset > 0 && !log_view.loading;
                let has_next = log_view.has_more && !log_view.loading;
                let range_label = if t.zh {
                    format!("第 {start}–{end} 行，共 {total} 行")
                } else {
                    format!("Lines {start}–{end} of {total}")
                };
                content = content.child(
                    row()
                        .w_full()
                        .items_center()
                        .gap(px(6.))
                        .child(hint(range_label, t).flex_1())
                        .child(
                            pane_btn(
                                "git-log-prev-page",
                                None,
                                t.tr("Previous", "上一页"),
                                false,
                                !has_prev,
                                t,
                            )
                            .when(has_prev, |b| {
                                b.on_click(cx.listener(move |this, _, _, cx| {
                                    this.live_git.load_failure_log_page(prev_offset);
                                    cx.notify();
                                }))
                            }),
                        )
                        .child(
                            pane_btn(
                                "git-log-next-page",
                                None,
                                t.tr("Next", "下一页"),
                                false,
                                !has_next,
                                t,
                            )
                            .when(has_next, |b| {
                                b.on_click(cx.listener(move |this, _, _, cx| {
                                    this.live_git.load_failure_log_page(next_offset);
                                    cx.notify();
                                }))
                            }),
                        ),
                );
            }
            let copy_text = log_view.joined_text();
            let can_copy = !copy_text.is_empty() && !log_view.loading;
            confirm_btn = pane_btn(
                "git-dialog-confirm",
                Some("Copy01Icon"),
                t.tr("Copy log", "复制日志"),
                true,
                !can_copy,
                t,
            )
            .when(can_copy, |d| {
                d.on_click(cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                    this.notice(
                        this.theme
                            .tr("Copied sanitized Git log", "已复制脱敏后的 Git 日志"),
                        cx,
                    );
                }))
            });
        }
    }

    col()
        .size_full()
        .min_h_0()
        .p(px(12.))
        .gap(px(10.))
        .child(
            div()
                .id("git-dialog-scroll")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scrollbar()
                .child(content),
        )
        .child(
            row()
                .w_full()
                .flex_none()
                .flex_wrap()
                .justify_end()
                .gap(px(6.))
                .when_some(secondary_btn, |r, btn| r.child(btn))
                .child(
                    pane_btn(
                        "git-dialog-cancel",
                        None,
                        if matches!(dialog, GitDialog::FailureLog) {
                            t.tr("Close", "关闭")
                        } else {
                            t.tr("Cancel", "取消")
                        },
                        false,
                        busy,
                        t,
                    )
                    .when(!busy, |d| {
                        d.on_click(cx.listener(|this, _, _, cx| {
                            this.live_git.dismiss_dialog();
                            cx.notify();
                        }))
                    }),
                )
                .child(confirm_btn),
        )
}

fn failure_operation_label(op: Request, t: Theme) -> &'static str {
    match op {
        Request::Fetch => t.tr("fetch", "获取"),
        Request::Pull => t.tr("pull", "拉取"),
        Request::Push => t.tr("push", "推送"),
        Request::PublishBranch => t.tr("publish branch", "发布分支"),
        Request::PublishRepo => t.tr("publish repo", "发布仓库"),
        Request::Switch | Request::CreateBranch => t.tr("switch branch", "切换分支"),
        Request::Commit => t.tr("commit", "提交"),
        Request::Discard => t.tr("discard", "还原"),
        Request::StashPush => t.tr("stash", "暂存"),
        Request::StashApply => t.tr("apply stash", "应用暂存"),
        Request::StashPop => t.tr("pop stash", "弹出暂存"),
        Request::StashDrop => t.tr("drop stash", "删除暂存"),
        _ => t.tr("operation", "操作"),
    }
}

fn failure_wire_operation_label(op: &str, t: Theme) -> &'static str {
    match op {
        "fetch" => t.tr("fetch", "获取"),
        "pull" => t.tr("pull", "拉取"),
        "push" => t.tr("push", "推送"),
        "publishBranch" => t.tr("publish branch", "发布分支"),
        "publishRepo" => t.tr("publish repo", "发布仓库"),
        "switch" => t.tr("switch branch", "切换分支"),
        "commit" => t.tr("commit", "提交"),
        "discard" => t.tr("discard", "还原"),
        "stashPush" => t.tr("stash", "暂存"),
        "stashApply" => t.tr("apply stash", "应用暂存"),
        "stashPop" => t.tr("pop stash", "弹出暂存"),
        "stashDrop" => t.tr("drop stash", "删除暂存"),
        _ => t.tr("operation", "操作"),
    }
}
