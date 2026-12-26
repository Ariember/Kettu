use super::{
    ProjectInfo,
    live::{LiveGitState, LiveProjectView, LiveRepoSummary, LiveWorkspace},
    model::{
        ContextLevel, ProjectCardRowMetrics, classify_context_level,
        compute_project_card_row_layout, estimate_text_px, shorten_display_path,
    },
    widgets::*,
};
use crate::{
    Pane, Workbench,
    pages::kit::mix,
    ui::{Theme, col, icon, row},
};
use gpui::{Context, Div, FontWeight, Window, div, prelude::*, px, relative};
use gpui_component::tooltip::Tooltip;

impl ProjectInfo {
    pub(super) fn changes(&self, t: Theme) -> String {
        if self.branch.is_none() {
            return t.tr("Status unavailable", "状态暂不可用").into();
        }
        let mut parts = Vec::new();
        if self.ahead > 0 {
            parts.push(format!("↑{}", self.ahead));
        }
        if self.behind > 0 {
            parts.push(format!("↓{}", self.behind));
        }
        parts.push(match (self.changed, t.zh) {
            (0, _) => t.tr("Clean", "工作区干净").into(),
            (n, true) => format!("{n} 处改动"),
            (1, false) => "1 change".into(),
            (n, false) => format!("{n} changes"),
        });
        parts.join(" · ")
    }
}

fn context_meter(percent: u8, t: Theme) -> Div {
    let (bg, fg) = match classify_context_level(percent) {
        ContextLevel::Ok => (t.c("bg-hover"), t.c("text-secondary")),
        ContextLevel::Warn => (t.c("warning-tint"), t.c("warning")),
        ContextLevel::Full => (t.c("danger-tint"), t.c("danger")),
    };
    row()
        .flex_none()
        .gap(px(5.))
        .px(px(6.))
        .py(px(2.))
        .rounded_full()
        .bg(bg)
        .text_size(px(t.ui - 2.))
        .line_height(px(t.ui + 1.))
        .text_color(fg)
        .child(format!("{percent}%"))
        .child(
            row()
                .w(px(22.))
                .h(px(8.))
                .p(px(1.5))
                .rounded_full()
                .bg(t.c("bg-selected"))
                .child(
                    div()
                        .h_full()
                        .w(relative(f32::from(percent) / 100.))
                        .rounded_full()
                        .bg(fg),
                ),
        )
}

fn fact_row(label: &'static str, value: String, t: Theme) -> Div {
    row()
        .w_full()
        .gap(px(12.))
        .child(hint(label, t).w(px(70.)).flex_none())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(t.ui - 1.5))
                .text_color(t.c("text-secondary"))
                .child(value),
        )
}

fn live_git_fact(view: &LiveProjectView, remote: bool, t: Theme) -> Option<String> {
    match &view.git {
        LiveGitState::Repo(repo) => Some(format!(
            "{} · {}",
            repo.display_branch(t),
            repo.summary_text(t)
        )),
        LiveGitState::Loading => Some(t.tr("Loading Git status…", "正在读取 Git 状态…").into()),
        LiveGitState::BusyWriting => Some(
            t.tr(
                "Waiting for Git operation to finish…",
                "等待当前 Git 操作完成…",
            )
            .into(),
        ),
        LiveGitState::Error => Some(
            t.tr("Could not load Git status", "无法读取 Git 状态")
                .into(),
        ),
        LiveGitState::Stale => Some(t.tr("Git status is out of date", "Git 状态已过期").into()),
        LiveGitState::NotARepo => Some(t.tr("Not a Git repository", "不是 Git 仓库").into()),
        LiveGitState::DeferredOtherSession => Some(
            t.tr(
                "Paused (another session has active Git work)",
                "已暂停（另一会话有进行中的 Git 工作）",
            )
            .into(),
        ),
        LiveGitState::Connecting => Some(
            if remote {
                t.tr("Connecting to remote host…", "正在连接远端主机…")
            } else {
                t.tr("Connecting to local services…", "正在连接本机服务…")
            }
            .into(),
        ),
        LiveGitState::Disconnected => Some(
            if remote {
                t.tr("Remote host disconnected", "远端主机已断开")
            } else {
                t.tr("Local services disconnected", "本机服务已断开")
            }
            .into(),
        ),
        LiveGitState::Archived => Some(t.tr("Archived session", "已归档会话").into()),
        LiveGitState::WorkspaceBlocked => match &view.workspace {
            LiveWorkspace::WorktreeUnavailable { issue, .. } => Some(issue.pill_label(t).into()),
            LiveWorkspace::FolderMissing { .. } => {
                Some(t.tr("Folder missing on disk", "磁盘上缺少该文件夹").into())
            }
            LiveWorkspace::Unauthorized => {
                Some(t.tr("Project not authorized", "项目未授权").into())
            }
            LiveWorkspace::NoProject
            | LiveWorkspace::MainReady { .. }
            | LiveWorkspace::WorktreeReady { .. } => None,
        },
    }
}

impl Workbench {
    pub(super) fn board_project_card(
        &self,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        if let Some(live_view) = &self.board.live_project {
            return self.board_live_project_card(live_view, width, window, cx);
        }
        let t = self.theme;
        let s = &self.sessions[self.active];
        let info = &self.board.project;
        let open = self.board.project_open();
        let name = if s.project.is_empty() {
            t.tr("No project", "无项目")
        } else {
            s.project.trim()
        };
        let path = info.path.as_ref();
        let scope = if s.branch {
            t.tr("Local · Worktree", "本机 · Worktree")
        } else {
            t.tr("Local · Main workspace", "本机 · 主工作区")
        };
        let context = s.context_percent.map(|n| n.min(100));
        let branch = info.branch.as_ref();
        let code = self.settings.code_family();
        let layout = compute_project_card_row_layout(ProjectCardRowMetrics {
            row_width: width - 28.,
            row_gap: 7.,
            tags_gap: 6.,
            mark_width: 22.,
            name_natural: estimate_text_px(name, t.ui + 0.5),
            scope_width: 12. + estimate_text_px(scope, t.ui - 2.5),
            branch_width: branch.map_or(0., |b| 27. + estimate_text_px(b, t.ui - 1.5)),
            end_width: if context.is_some() { 86. } else { 12. },
        });
        let tags = row()
            .min_w_0()
            .when(layout.wrap_tags, |d| d.w_full())
            .gap(px(6.))
            .child(pill(scope, t.c("bg-hover"), t.c("text-tertiary"), t))
            .when_some(branch, |d, b| {
                d.child(
                    row()
                        .min_w_0()
                        .gap(px(4.))
                        .px(px(6.))
                        .h(px(t.ui + 5.))
                        .rounded(px(5.))
                        .bg(t.c("bg-hover"))
                        .child(icon("GitBranchIcon", 11., t.c("text-secondary")))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_family(code)
                                .text_size(px(t.ui - 2.))
                                .text_color(t.c("text-secondary"))
                                .child(b.clone()),
                        ),
                )
            });
        let mut first = row()
            .w_full()
            .min_w_0()
            .gap(px(7.))
            .child(mark(
                if s.branch {
                    "GitForkIcon"
                } else {
                    "FolderMark"
                },
                t.c("info-tint"),
                t.c("info"),
            ))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(t.ui + 0.5))
                    .font_weight(if self.board.floating {
                        crate::ui::text_medium(name)
                    } else {
                        FontWeight::SEMIBOLD
                    })
                    .text_color(t.c(if self.board.floating {
                        "shell-strong"
                    } else {
                        "text-primary"
                    }))
                    .child(name.to_owned()),
            );
        let wrapped = if layout.wrap_tags {
            Some(tags)
        } else {
            first = first.child(tags);
            None
        };
        let end = row()
            .ml_auto()
            .flex_none()
            .gap(px(6.))
            .when_some(context, |d, percent| d.child(context_meter(percent, t)))
            .child(crate::ui::chevron_down_up(
                "board-project-chev",
                open,
                12.,
                t.c("text-tertiary"),
                t,
            ));
        let mut tip = vec![name.to_owned()];
        if let Some(path) = path {
            tip.push(path.clone());
        }
        if let Some(branch) = branch {
            tip.push(branch.clone());
        }
        if let Some(percent) = context {
            tip.push(format!(
                "{} {percent}%",
                t.tr("Session context window usage", "当前会话上下文窗口占比")
            ));
        }
        let tip = tip.join(" · ");
        let trigger = trigger("board-project", tip.clone(), t)
            .aria_expanded(open)
            .flex_col()
            .items_start()
            .w_full()
            .min_w_0()
            .px(px(14.))
            .py(px(10.))
            .gap(px(6.))
            .rounded_none()
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(|this, _, _, cx| {
                this.board.toggle_project();
                cx.notify();
            }))
            .child(first.child(end))
            .children(wrapped)
            .when_some(path, |d, p| {
                d.child(
                    hint(shorten_display_path(p), t)
                        .w_full()
                        .truncate()
                        .font_family(code),
                )
            });

        col()
            .w_full()
            .flex_none()
            .when(!self.board.floating, |d| {
                d.border_b_1().border_color(t.c("border-subtle")).bg(mix(
                    t.c("bg-app"),
                    t.c("bg-surface"),
                    0.38,
                ))
            })
            .child(trigger)
            .children(crate::ui::disclosure_opt(
                "board-project-body",
                open,
                t,
                window,
                cx,
                |_, cx| {
                    let mut facts = col()
                        .w_full()
                        .map(|d| {
                            if self.board.floating {
                                d.bg(t.c("bg-surface"))
                            } else {
                                d.border_t_1().border_color(t.c("border-subtle"))
                            }
                        })
                        .px(px(14.))
                        .pt(px(8.))
                        .pb(px(11.))
                        .gap(px(4.))
                        .when_some(path, |d, p| {
                            d.child(fact_row(t.tr("Path", "完整路径"), p.clone(), t))
                        })
                        .child(fact_row(t.tr("Workspace", "工作区"), scope.into(), t))
                        .when_some(branch, |d, b| {
                            d.child(fact_row(
                                t.tr("Git", "Git 状态"),
                                format!("{b} · {}", info.changes(t)),
                                t,
                            ))
                        })
                        .when_some(context, |d, c| {
                            d.child(fact_row(t.tr("Context", "上下文"), format!("{c}%"), t))
                        });
                    if path.is_some() && branch.is_none() {
                        facts = facts.child(hint(
                            t.tr(
                                "Read-only folder · Git status unavailable",
                                "只读目录 · 暂无 Git 状态",
                            ),
                            t,
                        ));
                    }
                    let actions = crate::ui::test_target(detail_actions(), "board-project-actions")
                        .mt(px(4.))
                        .when(branch.is_some(), |d| {
                            d.child(
                                action("board-git", None, t.tr("Open Git", "打开 Git"), t)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.show_pane(Some(Pane::Git), cx)
                                    })),
                            )
                        })
                        .child(
                            action("board-terminal", None, t.tr("Terminal", "打开终端"), t)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.show_pane(Some(Pane::Terminal), cx)
                                })),
                        )
                        .when_some(path, |d, p| {
                            d.child(copy_button(
                                "board-copy-path",
                                t.tr("Copy path", "复制路径"),
                                p.clone(),
                                t,
                                cx,
                            ))
                        });
                    facts.child(actions).into_any_element()
                },
            ))
    }

    fn board_live_project_card(
        &self,
        view: &LiveProjectView,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let s = &self.sessions[self.active];
        let open = self.board.project_open();
        let name = view
            .project_name
            .as_deref()
            .unwrap_or(t.tr("No project", "无项目"));
        let path = view.display_path();
        let ready_folder = view.ready_folder();
        let (mark_icon, mark_bg, mark_fg) = match &view.workspace {
            LiveWorkspace::WorktreeUnavailable { issue, .. } if issue.is_error() => {
                ("Alert02Icon", t.c("danger-tint"), t.c("danger"))
            }
            LiveWorkspace::WorktreeUnavailable { .. } => {
                ("GitForkIcon", t.c("warning-tint"), t.c("warning"))
            }
            LiveWorkspace::WorktreeReady { .. } => ("GitForkIcon", t.c("info-tint"), t.c("info")),
            LiveWorkspace::FolderMissing { .. } | LiveWorkspace::Unauthorized => {
                ("Alert02Icon", t.c("warning-tint"), t.c("warning"))
            }
            LiveWorkspace::MainReady { .. } | LiveWorkspace::NoProject => {
                ("FolderMark", t.c("info-tint"), t.c("info"))
            }
        };
        let remote = self.is_remote_workspace();
        let worktree_scope = if remote {
            t.tr("Remote · Worktree", "远端 · Worktree")
        } else {
            t.tr("Local · Worktree", "本机 · Worktree")
        };
        let main_scope = if remote {
            t.tr("Remote · Main workspace", "远端 · 主工作区")
        } else {
            t.tr("Local · Main workspace", "本机 · 主工作区")
        };
        let (scope, scope_bg, scope_fg) = match &view.workspace {
            LiveWorkspace::WorktreeReady { .. } => {
                (worktree_scope, t.c("bg-hover"), t.c("text-tertiary"))
            }
            LiveWorkspace::WorktreeUnavailable { issue, .. } if issue.is_error() => {
                (issue.pill_label(t), t.c("danger-tint"), t.c("danger"))
            }
            LiveWorkspace::WorktreeUnavailable { issue, .. } => {
                (issue.pill_label(t), t.c("warning-tint"), t.c("warning"))
            }
            LiveWorkspace::FolderMissing { .. } => (
                t.tr("Folder missing", "文件夹不存在"),
                t.c("warning-tint"),
                t.c("warning"),
            ),
            LiveWorkspace::Unauthorized => (
                t.tr("Project unavailable", "项目不可用"),
                t.c("warning-tint"),
                t.c("warning"),
            ),
            LiveWorkspace::MainReady { .. } | LiveWorkspace::NoProject => {
                (main_scope, t.c("bg-hover"), t.c("text-tertiary"))
            }
        };
        let context = s.context_percent.map(|n| n.min(100));
        let branch = view.card_branch(t);
        let code = self.settings.code_family();
        let layout = compute_project_card_row_layout(ProjectCardRowMetrics {
            row_width: width - 28.,
            row_gap: 7.,
            tags_gap: 6.,
            mark_width: 22.,
            name_natural: estimate_text_px(name, t.ui + 0.5),
            scope_width: 12. + estimate_text_px(scope, t.ui - 2.5),
            branch_width: branch
                .as_deref()
                .map_or(0., |b| 27. + estimate_text_px(b, t.ui - 1.5)),
            end_width: if context.is_some() { 86. } else { 12. },
        });
        let tags = row()
            .min_w_0()
            .when(layout.wrap_tags, |d| d.w_full())
            .gap(px(6.))
            .child(pill(scope, scope_bg, scope_fg, t))
            .when_some(branch.clone(), |d, b| {
                d.child(
                    row()
                        .min_w_0()
                        .gap(px(4.))
                        .px(px(6.))
                        .h(px(t.ui + 5.))
                        .rounded(px(5.))
                        .bg(t.c("bg-hover"))
                        .child(icon("GitBranchIcon", 11., t.c("text-secondary")))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_family(code)
                                .text_size(px(t.ui - 2.))
                                .text_color(t.c("text-secondary"))
                                .child(b),
                        ),
                )
            });
        let mut first = row()
            .w_full()
            .min_w_0()
            .gap(px(7.))
            .child(mark(mark_icon, mark_bg, mark_fg))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(t.ui + 0.5))
                    .font_weight(if self.board.floating {
                        crate::ui::text_medium(name)
                    } else {
                        FontWeight::SEMIBOLD
                    })
                    .text_color(t.c(if self.board.floating {
                        "shell-strong"
                    } else {
                        "text-primary"
                    }))
                    .child(name.to_owned()),
            );
        let wrapped = if layout.wrap_tags {
            Some(tags)
        } else {
            first = first.child(tags);
            None
        };
        let end = row()
            .ml_auto()
            .flex_none()
            .gap(px(6.))
            .when_some(context, |d, percent| d.child(context_meter(percent, t)))
            .child(crate::ui::chevron_down_up(
                "board-live-project-chev",
                open,
                12.,
                t.c("text-tertiary"),
                t,
            ));
        let mut tip = vec![name.to_owned()];
        if let Some(p) = path {
            tip.push(p.to_owned());
        }
        if let Some(b) = &branch {
            tip.push(b.clone());
        }
        if let Some(percent) = context {
            tip.push(format!(
                "{} {percent}%",
                t.tr("Session context window usage", "当前会话上下文窗口占比")
            ));
        }
        let tip = tip.join(" · ");
        let subtitle_path = path.map(shorten_display_path);
        let trigger = trigger("board-project", tip.clone(), t)
            .aria_expanded(open)
            .flex_col()
            .items_start()
            .w_full()
            .min_w_0()
            .px(px(14.))
            .py(px(10.))
            .gap(px(6.))
            .rounded_none()
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(|this, _, _, cx| {
                this.board.toggle_project();
                cx.notify();
            }))
            .child(first.child(end))
            .children(wrapped)
            .when_some(subtitle_path, |d, p| {
                d.child(hint(p, t).w_full().truncate().font_family(code))
            });

        let workspace_detail = match &view.workspace {
            LiveWorkspace::WorktreeReady { .. } => worktree_scope.to_owned(),
            LiveWorkspace::WorktreeUnavailable { issue, .. } => {
                format!("{worktree_scope} · {}", issue.pill_label(t))
            }
            LiveWorkspace::FolderMissing { .. } => {
                format!("{main_scope} · {}", t.tr("Missing", "缺失"))
            }
            LiveWorkspace::Unauthorized => t.tr("Project unavailable", "项目不可用").to_owned(),
            LiveWorkspace::MainReady { .. } | LiveWorkspace::NoProject => main_scope.to_owned(),
        };
        let git_fact = live_git_fact(view, remote, t);
        let can_open_git = ready_folder.is_some()
            && !matches!(view.git, LiveGitState::NotARepo | LiveGitState::Archived);
        let can_open_terminal =
            ready_folder.is_some() && !matches!(view.git, LiveGitState::Archived);
        let inspectable_worktree = view.worktree_inspectable() && self.services_ready();

        col()
            .w_full()
            .flex_none()
            .when(!self.board.floating, |d| {
                d.border_b_1().border_color(t.c("border-subtle")).bg(mix(
                    t.c("bg-app"),
                    t.c("bg-surface"),
                    0.38,
                ))
            })
            .child(trigger)
            .children(crate::ui::disclosure_opt(
                "board-live-project-body",
                open,
                t,
                window,
                cx,
                |_, cx| {
                    let mut facts = col()
                        .w_full()
                        .map(|d| {
                            if self.board.floating {
                                d.bg(t.c("bg-surface"))
                            } else {
                                d.border_t_1().border_color(t.c("border-subtle"))
                            }
                        })
                        .px(px(14.))
                        .pt(px(8.))
                        .pb(px(11.))
                        .gap(px(4.))
                        .when_some(path, |d, p| {
                            d.child(fact_row(t.tr("Path", "完整路径"), p.to_owned(), t))
                        })
                        .child(fact_row(t.tr("Workspace", "工作区"), workspace_detail, t))
                        .when_some(git_fact, |d, g| {
                            d.child(fact_row(t.tr("Git", "Git 状态"), g, t))
                        })
                        .when_some(context, |d, c| {
                            d.child(fact_row(t.tr("Context", "上下文"), format!("{c}%"), t))
                        });
                    if let LiveWorkspace::WorktreeUnavailable { issue, .. } = &view.workspace {
                        facts = facts.child(
                            hint(issue.detail(t), t)
                                .when(issue.is_error(), |h| h.text_color(t.c("danger"))),
                        );
                    }
                    let actions = detail_actions()
                        .mt(px(4.))
                        .when(ready_folder.is_some(), |d| {
                            d.child(
                                action(
                                    "board-files",
                                    Some("Folder01Icon"),
                                    t.tr("Files", "打开文件"),
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| this.show_pane(Some(Pane::Files), cx),
                                )),
                            )
                        })
                        .when(can_open_git, |d| {
                            d.child(
                                action("board-git", None, t.tr("Open Git", "打开 Git"), t)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.show_pane(Some(Pane::Git), cx)
                                    })),
                            )
                        })
                        .when(inspectable_worktree, |d| {
                            d.child(
                                action(
                                    "board-worktree-info",
                                    Some("GitForkIcon"),
                                    t.tr("Worktree info", "工作树信息"),
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.open_live_worktree_info(window, cx);
                                    },
                                )),
                            )
                        })
                        .when(can_open_terminal, |d| {
                            d.child(
                                action("board-terminal", None, t.tr("Terminal", "打开终端"), t)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.show_pane(Some(Pane::Terminal), cx)
                                    })),
                            )
                        })
                        .when_some(path, |d, p| {
                            d.child(copy_button(
                                "board-copy-path",
                                t.tr("Copy path", "复制路径"),
                                p.to_owned(),
                                t,
                                cx,
                            ))
                        });
                    facts.child(actions).into_any_element()
                },
            ))
    }

    pub(super) fn board_git(&self, cx: &mut Context<Self>) -> Div {
        if let Some(live_view) = &self.board.live_project {
            return self.board_live_git(live_view, cx);
        }
        let t = self.theme;
        let info = &self.board.project;
        let worktree = self.sessions[self.active].branch;
        let tree = if worktree {
            t.tr("Worktree", "在工作树")
        } else {
            t.tr("Main tree", "主工作区")
        };
        let git = trigger("board-open-git", t.tr("Open Git", "打开 Git"), t)
            .w_full()
            .p(px(8.))
            .gap(px(10.))
            .child(mark(
                if worktree {
                    "GitForkIcon"
                } else {
                    "GitBranchIcon"
                },
                t.c("bg-hover"),
                t.c("text-tertiary"),
            ))
            .child(
                col()
                    .min_w_0()
                    .flex_1()
                    .gap(px(3.))
                    .child(
                        row()
                            .gap(px(6.))
                            .child(
                                title(info.branch.clone().unwrap_or_default(), t)
                                    .font_family(self.settings.code_family()),
                            )
                            .child(pill(tree, t.c("bg-hover"), t.c("text-tertiary"), t)),
                    )
                    .child(
                        row()
                            .gap(px(5.))
                            .child(hint(info.changes(t), t).truncate())
                            .when(info.changed > 0, |d| {
                                d.child(
                                    hint(format!("+{}", info.insertions), t)
                                        .text_color(t.c("code-success")),
                                )
                                .child(
                                    hint(format!("−{}", info.deletions), t)
                                        .text_color(t.c("code-danger")),
                                )
                            }),
                    ),
            )
            .on_click(cx.listener(|this, _, _, cx| this.show_pane(Some(Pane::Git), cx)));
        col().w_full().gap(px(4.)).child(git).child(
            detail_actions()
                .px(px(8.))
                .pb(px(6.))
                .child(
                    action(
                        "board-diff",
                        Some("GitCompareIcon"),
                        format!("Diff · {}", info.changed),
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.show_pane(Some(Pane::Git), cx))),
                )
                .child(
                    hint(
                        t.tr("Preview · no remote operations", "预览 · 不执行远端操作"),
                        t,
                    )
                    .truncate(),
                ),
        )
    }

    fn board_live_git(&self, view: &LiveProjectView, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let active = self.active;
        let worktree = view.is_worktree();
        let inspectable = view.worktree_inspectable() && self.services_ready();
        let tree = if worktree {
            t.tr("Worktree", "在工作树")
        } else {
            t.tr("Main tree", "主工作区")
        };

        match &view.git {
            LiveGitState::Repo(repo) => self.board_live_git_repo(view, repo, cx),
            LiveGitState::Loading | LiveGitState::BusyWriting => {
                let message = if matches!(view.git, LiveGitState::BusyWriting) {
                    t.tr(
                        "Waiting for Git operation to finish…",
                        "等待当前 Git 操作完成…",
                    )
                } else {
                    t.tr("Loading Git status…", "正在读取 Git 状态…")
                };
                col()
                    .w_full()
                    .gap(px(4.))
                    .child(
                        row()
                            .w_full()
                            .p(px(8.))
                            .gap(px(10.))
                            .child(mark(
                                if worktree {
                                    "GitForkIcon"
                                } else {
                                    "GitBranchIcon"
                                },
                                t.c("bg-hover"),
                                t.c("text-tertiary"),
                            ))
                            .child(
                                col()
                                    .min_w_0()
                                    .flex_1()
                                    .gap(px(3.))
                                    .child(
                                        row()
                                            .gap(px(6.))
                                            .child(title(message, t))
                                            .child(working_dots(t.c("info"), t)),
                                    )
                                    .child(hint(tree, t).truncate()),
                            ),
                    )
                    .child(
                        detail_actions()
                            .px(px(8.))
                            .pb(px(6.))
                            .child(
                                action(
                                    "board-git-open-loading",
                                    Some("GitBranchIcon"),
                                    t.tr("Open Git", "打开 Git"),
                                    t,
                                )
                                .on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.show_pane(Some(Pane::Git), cx)
                                    }),
                                ),
                            )
                            .when(inspectable, |d| {
                                d.child(
                                    action(
                                        "board-git-worktree",
                                        Some("GitForkIcon"),
                                        t.tr("Worktree info", "工作树信息"),
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, window, cx| {
                                            this.open_live_worktree_info(window, cx);
                                        },
                                    )),
                                )
                            }),
                    )
            }
            LiveGitState::Error | LiveGitState::Stale => {
                let stale = matches!(view.git, LiveGitState::Stale);
                let heading = if stale {
                    t.tr("Git status is out of date", "Git 状态已过期")
                } else {
                    t.tr("Could not load Git status", "无法读取 Git 状态")
                };
                let subtitle = if stale {
                    t.tr(
                        "Refresh to read the latest working tree status.",
                        "点击刷新重新读取当前工作区状态。",
                    )
                } else {
                    t.tr(
                        "Check the workspace or retry reading Git status.",
                        "请检查工作目录或重试读取 Git 状态。",
                    )
                };
                col()
                    .w_full()
                    .gap(px(4.))
                    .child(
                        row()
                            .w_full()
                            .p(px(8.))
                            .gap(px(10.))
                            .child(mark("Alert02Icon", t.c("danger-tint"), t.c("danger")))
                            .child(
                                col()
                                    .min_w_0()
                                    .flex_1()
                                    .gap(px(3.))
                                    .child(title(heading, t))
                                    .child(hint(subtitle, t).truncate()),
                            ),
                    )
                    .child(
                        detail_actions()
                            .px(px(8.))
                            .pb(px(6.))
                            .child(
                                action(
                                    "board-git-retry",
                                    Some("RefreshIcon"),
                                    if stale {
                                        t.tr("Refresh", "刷新")
                                    } else {
                                        t.tr("Retry", "重试")
                                    },
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.refresh_live_board_git(active, window, cx);
                                    },
                                )),
                            )
                            .child(
                                action(
                                    "board-git-open-error",
                                    Some("GitBranchIcon"),
                                    t.tr("Open Git", "打开 Git"),
                                    t,
                                )
                                .on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.show_pane(Some(Pane::Git), cx)
                                    }),
                                ),
                            )
                            .when(inspectable, |d| {
                                d.child(
                                    action(
                                        "board-git-worktree",
                                        Some("GitForkIcon"),
                                        t.tr("Worktree info", "工作树信息"),
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, window, cx| {
                                            this.open_live_worktree_info(window, cx);
                                        },
                                    )),
                                )
                            }),
                    )
            }
            LiveGitState::DeferredOtherSession => col()
                .w_full()
                .gap(px(4.))
                .child(
                    row()
                        .w_full()
                        .p(px(8.))
                        .gap(px(10.))
                        .child(mark(
                            if worktree {
                                "GitForkIcon"
                            } else {
                                "GitBranchIcon"
                            },
                            t.c("bg-hover"),
                            t.c("text-tertiary"),
                        ))
                        .child(
                            col()
                                .min_w_0()
                                .flex_1()
                                .gap(px(3.))
                                .child(
                                    row()
                                        .gap(px(6.))
                                        .child(title(
                                            t.tr("Git status paused", "Git 状态已暂停"),
                                            t,
                                        ))
                                        .child(pill(
                                            tree,
                                            t.c("bg-hover"),
                                            t.c("text-tertiary"),
                                            t,
                                        )),
                                )
                                .child(hint(
                                    t.tr(
                                        "Another session has active Git work. Open Git to switch.",
                                        "另一会话有进行中的 Git 工作，暂不自动切换。",
                                    ),
                                    t,
                                )),
                        ),
                )
                .child(
                    detail_actions()
                        .px(px(8.))
                        .pb(px(6.))
                        .child(
                            action(
                                "board-git-open-deferred",
                                Some("GitBranchIcon"),
                                t.tr("Open Git", "打开 Git"),
                                t,
                            )
                            .on_click(
                                cx.listener(|this, _, _, cx| this.show_pane(Some(Pane::Git), cx)),
                            ),
                        )
                        .when(inspectable, |d| {
                            d.child(
                                action(
                                    "board-git-worktree",
                                    Some("GitForkIcon"),
                                    t.tr("Worktree info", "工作树信息"),
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.open_live_worktree_info(window, cx);
                                    },
                                )),
                            )
                        }),
                ),
            LiveGitState::WorkspaceBlocked => {
                let LiveWorkspace::WorktreeUnavailable { issue, branch, .. } = &view.workspace
                else {
                    return div();
                };
                let (glyph, bg, fg) = if issue.is_error() {
                    ("Alert02Icon", t.c("danger-tint"), t.c("danger"))
                } else {
                    ("GitForkIcon", t.c("warning-tint"), t.c("warning"))
                };
                col()
                    .w_full()
                    .gap(px(4.))
                    .child(
                        row()
                            .w_full()
                            .p(px(8.))
                            .gap(px(10.))
                            .child(mark(glyph, bg, fg))
                            .child(
                                col()
                                    .min_w_0()
                                    .flex_1()
                                    .gap(px(3.))
                                    .child(
                                        row()
                                            .gap(px(6.))
                                            .child(title(issue.pill_label(t), t))
                                            .when_some(branch.clone(), |d, b| {
                                                d.child(pill(
                                                    b,
                                                    t.c("bg-hover"),
                                                    t.c("text-tertiary"),
                                                    t,
                                                ))
                                            }),
                                    )
                                    .child(hint(issue.detail(t), t)),
                            ),
                    )
                    .when(inspectable, |d| {
                        d.child(
                            detail_actions().px(px(8.)).pb(px(6.)).child(
                                action(
                                    "board-git-worktree-blocked",
                                    Some("GitForkIcon"),
                                    t.tr("Worktree info", "工作树信息"),
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.open_live_worktree_info(window, cx);
                                    },
                                )),
                            ),
                        )
                    })
            }
            LiveGitState::NotARepo
            | LiveGitState::Connecting
            | LiveGitState::Disconnected
            | LiveGitState::Archived => div(),
        }
    }

    fn board_live_git_repo(
        &self,
        view: &LiveProjectView,
        repo: &LiveRepoSummary,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let active = self.active;
        let worktree = view.is_worktree();
        let inspectable = view.worktree_inspectable() && self.services_ready();
        let tree = if worktree {
            t.tr("Worktree", "在工作树")
        } else {
            t.tr("Main tree", "主工作区")
        };
        let (glyph, bg, fg) = if repo.has_warning() {
            ("Alert02Icon", t.c("danger-tint"), t.c("danger"))
        } else if worktree {
            ("GitForkIcon", t.c("bg-hover"), t.c("text-tertiary"))
        } else {
            ("GitBranchIcon", t.c("bg-hover"), t.c("text-tertiary"))
        };
        let show_lines = repo.changed > 0 || repo.insertions > 0 || repo.deletions > 0;
        let diff_label = if repo.changed > 0 {
            format!("Diff · {}", repo.changed)
        } else {
            t.tr("Open Git", "打开 Git").to_owned()
        };
        let git = trigger("board-open-git", t.tr("Open Git", "打开 Git"), t)
            .w_full()
            .p(px(8.))
            .gap(px(10.))
            .child(mark(glyph, bg, fg))
            .child(
                col()
                    .min_w_0()
                    .flex_1()
                    .gap(px(3.))
                    .child(
                        row()
                            .gap(px(6.))
                            .child(
                                title(repo.display_branch(t), t)
                                    .font_family(self.settings.code_family()),
                            )
                            .child(pill(tree, t.c("bg-hover"), t.c("text-tertiary"), t)),
                    )
                    .child(
                        row()
                            .gap(px(5.))
                            .child(hint(repo.summary_text(t), t).truncate())
                            .when(show_lines, |d| {
                                d.child(
                                    hint(format!("+{}", repo.insertions), t)
                                        .text_color(t.c("code-success")),
                                )
                                .child(
                                    hint(format!("−{}", repo.deletions), t)
                                        .text_color(t.c("code-danger")),
                                )
                            }),
                    ),
            )
            .tab_stop(true)
            .on_click(
                cx.listener(|this, event, window, cx| this.open_branch_tray(event, window, cx)),
            );

        col().w_full().gap(px(4.)).child(git).child(
            detail_actions()
                .px(px(8.))
                .pb(px(6.))
                .child(
                    action("board-diff", Some("GitCompareIcon"), diff_label, t).on_click(
                        cx.listener(|this, _, _, cx| this.show_pane(Some(Pane::Git), cx)),
                    ),
                )
                .child(
                    action(
                        "board-git-refresh",
                        Some("RefreshIcon"),
                        t.tr("Refresh", "刷新"),
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.refresh_live_board_git(active, window, cx);
                    })),
                )
                .when(inspectable, |d| {
                    d.child(
                        action(
                            "board-git-worktree",
                            Some("GitForkIcon"),
                            t.tr("Worktree info", "工作树信息"),
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_live_worktree_info(window, cx);
                        })),
                    )
                }),
        )
    }
}
