use super::{CheckState, MONO_FONT, checkbox, empty, hint, icon_tool_btn, pane_btn};
use crate::{
    Workbench,
    git_live::{
        ActiveRepoView, CommitContextMenu, GraphRefKind, Page, PushTarget, Request, State, avatar,
        continue_command_for,
    },
    ui::{Theme, col, icon, row},
};
use gpui::{
    ClipboardItem, Context, Div, FontWeight, Image, MouseButton, MouseDownEvent, div, img,
    prelude::*, px, uniform_list,
};
use gpui_component::{Sizable as _, Size, input::Input, tooltip::Tooltip};
use std::{ops::Range, sync::Arc};

pub(super) fn commit_author_avatar(
    name: &str,
    initials: &str,
    palette: usize,
    image: Option<&Arc<Image>>,
    size: f32,
    t: Theme,
) -> Div {
    let (bg_tok, fg_tok) = avatar::author_palette_tokens(palette);
    let badge = div()
        .flex_none()
        .size(px(size))
        .rounded_full()
        .overflow_hidden()
        .border_1()
        .border_color(t.c("border-subtle"))
        .flex()
        .items_center()
        .justify_center();
    if let Some(picture) = image {
        badge
            .bg(t.c("bg-subtle"))
            .child(img(picture.clone()).size_full().rounded_full())
    } else {
        let label = if initials.is_empty() {
            avatar::fallback_author_initials(name)
        } else {
            initials.to_owned()
        };
        let font_size = if size >= 20. { 9.5 } else { 8.5 };
        badge
            .bg(t.c(bg_tok))
            .text_color(t.c(fg_tok))
            .text_size(px(font_size))
            .font_weight(FontWeight::SEMIBOLD)
            .child(label)
    }
}

const LANE_TOKENS: [&str; 6] = [
    "project-icon-blue",
    "project-icon-green",
    "project-icon-purple",
    "project-icon-orange",
    "project-icon-pink",
    "project-icon-yellow",
];

pub(super) fn remote_sync_strip(
    state: &State,
    repo: &ActiveRepoView<'_>,
    width: f32,
    t: Theme,
    cx: &Context<Workbench>,
) -> Option<Div> {
    let writing = state.writing();
    if repo.conflicts > 0 || repo.operation.is_some() {
        let op_name = repo.operation.map(|op| match (op, t.zh) {
            ("merge", true) => "合并",
            ("rebase", true) => "变基",
            ("cherry-pick", true) => "拣选",
            ("revert", true) => "回退",
            (other, _) => other,
        });
        let summary = if repo.conflicts > 0 {
            match (op_name, t.zh) {
                (Some(op), true) => format!("{op}中有 {} 个冲突文件", repo.conflicts),
                (Some(op), false) => format!("{} conflict(s) during {op}", repo.conflicts),
                (None, true) => format!("工作区有 {} 个冲突文件", repo.conflicts),
                (None, false) => format!("{} conflicted file(s)", repo.conflicts),
            }
        } else {
            match (op_name, t.zh) {
                (Some(op), true) => format!("{op}正在进行中，冲突已全部解决"),
                (Some(op), false) => format!("{op} in progress · ready to continue"),
                _ => t
                    .tr("Git operation in progress", "Git 操作正在进行中")
                    .to_owned(),
            }
        };
        let continue_cmd = repo.operation.and_then(continue_command_for);
        let mut actions = row().flex_none().flex_wrap().gap(px(5.));
        if repo.conflicts > 0 {
            actions = actions.child(
                pane_btn(
                    "git-live-handoff-conflicts",
                    Some("SparklesIcon"),
                    t.tr("Resolve with agent", "让智能体解决"),
                    true,
                    false,
                    t,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.prefill_git_conflicts_handoff(window, cx);
                })),
            );
        }
        if let Some(cmd) = continue_cmd {
            actions = actions.child(
                pane_btn(
                    "git-live-copy-continue",
                    Some("Copy01Icon"),
                    cmd,
                    repo.conflicts == 0,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(cmd.to_owned()));
                    this.notice(
                        this.theme.tr("Copied continue command", "已复制继续命令"),
                        cx,
                    );
                })),
            );
        }
        return Some(
            col().w_full().flex_none().child(
                row()
                    .w_full()
                    .flex_none()
                    .flex_wrap()
                    .gap(px(6.))
                    .px(px(9.))
                    .py(px(7.))
                    .rounded(px(10.))
                    .bg(t.c("danger-tint"))
                    .border_1()
                    .border_color(t.c("danger-border"))
                    .child(icon("Alert02Icon", 13.5, t.c("danger")))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(if width >= 340. { 120. } else { 80. }))
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(t.c("danger"))
                            .child(summary),
                    )
                    .child(actions),
            ),
        );
    }

    let fetch_remote = repo.fetch_remote();
    let pull_target = repo.can_pull();
    let push_target = repo.can_push();
    let can_publish_repo = repo.can_publish_repo();
    let can_publish_unknown = repo.can_publish_unknown_remote()
        && state
            .active_branches()
            .is_some_and(|b| !b.remotes.is_empty());
    if fetch_remote.is_none() && repo.upstream.is_none() && repo.push.is_none() {
        return None;
    }

    let diverged = repo
        .upstream
        .is_some_and(|up| up.ahead > 0 && up.behind > 0);
    let (glyph, tone, summary) = if let Some(upstream) = repo.upstream {
        if diverged {
            let text = if t.zh {
                format!(
                    "与 {} 分叉（↑{} ↓{}）",
                    upstream.name, upstream.ahead, upstream.behind
                )
            } else {
                format!(
                    "Diverged from {} (↑{} ↓{})",
                    upstream.name, upstream.ahead, upstream.behind
                )
            };
            ("Alert02Icon", "warning", text)
        } else if upstream.behind > 0 {
            let text = if t.zh {
                format!("落后 {} 共 {} 个提交", upstream.name, upstream.behind)
            } else {
                format!(
                    "{} behind {} (pull available)",
                    upstream.behind, upstream.name
                )
            };
            ("Download04Icon", "warning", text)
        } else if upstream.ahead > 0 {
            let text = if t.zh {
                format!("领先 {} 共 {} 个提交", upstream.name, upstream.ahead)
            } else {
                format!("{} ahead of {}", upstream.ahead, upstream.name)
            };
            ("Upload04Icon", "text-secondary", text)
        } else {
            let text = if t.zh {
                format!("已与 {} 同步", upstream.name)
            } else {
                format!("Up to date with {}", upstream.name)
            };
            ("CheckmarkCircle02Icon", "success", text)
        }
    } else if let Some((remote, branch, true)) = push_target {
        let text = if t.zh {
            format!("尚未发布到 {remote}/{branch}")
        } else {
            format!("Not published to {remote}/{branch}")
        };
        ("Upload04Icon", "text-secondary", text)
    } else {
        match repo.push {
            Some(PushTarget::NoRemote) => (
                "GitBranchIcon",
                "text-tertiary",
                t.tr("No remote configured", "未配置远程仓库").to_owned(),
            ),
            Some(PushTarget::UnknownRemote) => (
                "Alert02Icon",
                "warning",
                t.tr(
                    "Multiple remotes configured; set an upstream branch first",
                    "存在多个远程仓库，请先设置上游分支",
                )
                .to_owned(),
            ),
            Some(PushTarget::LocalUpstream) => (
                "GitBranchIcon",
                "text-tertiary",
                t.tr("Upstream points to a local branch", "上游指向本地分支")
                    .to_owned(),
            ),
            Some(PushTarget::OtherName { upstream }) => (
                "Alert02Icon",
                "warning",
                if t.zh {
                    format!("上游分支名称不同（{upstream}）")
                } else {
                    format!("Upstream name differs ({upstream})")
                },
            ),
            _ => (
                "GitBranchIcon",
                "text-tertiary",
                fetch_remote.as_ref().map_or_else(
                    || t.tr("Local branch", "本地分支").to_owned(),
                    |remote| {
                        if t.zh {
                            format!("远程仓库：{remote}")
                        } else {
                            format!("Remote: {remote}")
                        }
                    },
                ),
            ),
        }
    };

    let push_label = match push_target {
        Some((_, _, true)) => t.tr("Publish", "发布分支").to_owned(),
        Some(_) => {
            let ahead = repo.upstream.map_or(0, |up| up.ahead);
            if ahead > 0 {
                if t.zh {
                    format!("推送 {ahead}")
                } else {
                    format!("Push {ahead}")
                }
            } else {
                t.tr("Push", "推送").to_owned()
            }
        }
        None => String::new(),
    };

    let behind_count = repo.upstream.map_or(0, |up| up.behind);
    let pull_primary = pull_target.is_some_and(|(_, behind)| behind > 0);
    let push_primary = !pull_primary
        && push_target
            .is_some_and(|(_, _, set_up)| set_up || repo.upstream.is_some_and(|up| up.ahead > 0));

    let mut actions = row().flex_none().gap(px(5.));
    if diverged {
        actions = actions.child(
            pane_btn(
                "git-live-handoff-rebase",
                Some("SparklesIcon"),
                t.tr("Rebase with agent", "让智能体变基"),
                true,
                false,
                t,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.prefill_git_rebase_handoff(window, cx);
            })),
        );
    }
    if behind_count > 0 {
        actions = actions.child(
            pane_btn(
                "git-live-incoming",
                Some("GitCommitIcon"),
                if state.draft.incoming_open {
                    t.tr("Hide incoming", "收起待拉取")
                } else {
                    t.tr("Incoming", "待拉取")
                },
                false,
                false,
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.live_git.toggle_incoming_panel();
                cx.notify();
            })),
        );
    }
    if fetch_remote.is_some() {
        actions = actions.child(
            pane_btn(
                "git-live-fetch",
                Some("RefreshIcon"),
                t.tr("Fetch", "获取"),
                false,
                writing,
                t,
            )
            .when(!writing, |d| {
                d.on_click(cx.listener(|this, _, _, cx| {
                    this.live_git.review_fetch();
                    cx.notify();
                }))
            }),
        );
    }
    if let Some((_, behind)) = pull_target {
        let label = if behind > 0 {
            if t.zh {
                format!("拉取 {behind}")
            } else {
                format!("Pull {behind}")
            }
        } else {
            t.tr("Pull", "拉取").to_owned()
        };
        actions = actions.child(
            pane_btn(
                "git-live-pull",
                Some("Download04Icon"),
                label,
                pull_primary,
                writing,
                t,
            )
            .when(!writing, |d| {
                d.on_click(cx.listener(|this, _, _, cx| {
                    this.live_git.review_pull();
                    cx.notify();
                }))
            }),
        );
    }
    if push_target.is_some() {
        actions = actions.child(
            pane_btn(
                "git-live-push",
                Some("Upload04Icon"),
                push_label,
                push_primary,
                writing,
                t,
            )
            .when(!writing, |d| {
                d.on_click(cx.listener(|this, _, _, cx| {
                    this.live_git.push_now();
                    cx.notify();
                }))
            }),
        );
    } else if can_publish_unknown {
        actions = actions.child(
            pane_btn(
                "git-live-publish-unknown-remote",
                Some("Upload04Icon"),
                t.tr("Publish branch", "发布分支"),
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
        );
    } else if can_publish_repo {
        actions = actions.child(
            pane_btn(
                "git-live-publish-repo",
                Some("Upload04Icon"),
                t.tr("Publish repo", "发布到 GitHub"),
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
        );
    }
    if let Some(url) = state.remote_web_url().map(str::to_owned) {
        actions = actions.child(
            icon_tool_btn("git-live-copy-remote-url", "Copy01Icon", false, false, t)
                .tooltip(move |window, cx| {
                    Tooltip::new(t.tr("Copy remote repository URL", "复制远程仓库链接"))
                        .build(window, cx)
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
                    this.notice(
                        this.theme
                            .tr("Copied remote repository URL", "已复制远程仓库链接"),
                        cx,
                    );
                })),
        );
    }

    let mut strip = col().w_full().flex_none().gap(px(5.)).child(
        row()
            .w_full()
            .flex_none()
            .flex_wrap()
            .gap(px(6.))
            .px(px(9.))
            .py(px(7.))
            .rounded(px(10.))
            .bg(t.c("bg-subtle"))
            .child(icon(glyph, 13.5, t.c(tone)))
            .child(
                div()
                    .flex_1()
                    .min_w(px(if width >= 340. { 120. } else { 80. }))
                    .truncate()
                    .text_size(px(11.5))
                    .text_color(t.c("text-secondary"))
                    .child(summary),
            )
            .child(actions),
    );

    if behind_count > 0 && state.draft.incoming_open {
        strip = strip.child(incoming_commits_panel(state, t));
    }

    Some(strip)
}

fn incoming_commits_panel(state: &State, t: Theme) -> Div {
    let mut box_div = col()
        .w_full()
        .p(px(8.))
        .gap(px(4.))
        .rounded(px(8.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-subtle"));

    let Some(incoming) = &state.incoming else {
        return box_div.child(hint(
            if state.failure == Some(Request::Incoming) {
                t.tr("Could not load incoming commits.", "无法加载待拉取提交。")
            } else {
                t.tr("Loading incoming commits…", "正在加载待拉取提交…")
            },
            t,
        ));
    };

    if incoming.commits.is_empty() {
        return box_div.child(hint(t.tr("No incoming commits.", "暂无待拉取提交。"), t));
    }

    for commit in incoming.commits.iter().take(8) {
        let short: String = commit.oid.chars().take(7).collect();
        box_div = box_div.child(
            row()
                .w_full()
                .gap(px(6.))
                .child(
                    div()
                        .flex_none()
                        .font_family(MONO_FONT)
                        .text_size(px(11.))
                        .text_color(t.c("text-tertiary"))
                        .child(short),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(11.5))
                        .text_color(t.c("text-primary"))
                        .child(commit.subject.clone()),
                )
                .when(!commit.author.is_empty(), |d| {
                    let img = commit
                        .avatar_key
                        .as_deref()
                        .and_then(|key| state.commit_avatar_image(key));
                    let initials = if commit.author_initials.is_empty() {
                        avatar::fallback_author_initials(&commit.author)
                    } else {
                        commit.author_initials.clone()
                    };
                    let palette = if commit.author_initials.is_empty() {
                        avatar::fallback_palette_index(&commit.author)
                    } else {
                        commit.author_palette
                    };
                    d.child(commit_author_avatar(
                        &commit.author,
                        &initials,
                        palette,
                        img,
                        16.,
                        t,
                    ))
                    .child(hint(commit.author.clone(), t).text_size(px(10.5)))
                }),
        );
    }

    let remaining = incoming
        .commits
        .len()
        .saturating_sub(8)
        .saturating_add(incoming.omitted);
    if remaining > 0 {
        box_div = box_div.child(hint(
            if t.zh {
                format!("另有 {remaining} 条待拉取提交")
            } else {
                format!("{remaining} more incoming commit(s)")
            },
            t,
        ));
    }

    box_div
}

pub(super) fn graph_view(state: &State, width: f32, t: Theme, cx: &Context<Workbench>) -> Div {
    let Some(graph) = state.active_graph() else {
        return if state.failure == Some(Request::Graph) {
            retry_empty(
                t.tr("Could not load branch graph.", "无法加载分支提交图。"),
                t,
                cx,
            )
        } else {
            empty(
                t.tr("Loading branch graph…", "正在加载分支提交图…"),
                false,
                false,
                t,
                cx,
            )
        };
    };

    if graph.commits.is_empty() {
        return empty(
            t.tr("No commits in repository yet", "仓库中尚无提交"),
            false,
            false,
            t,
            cx,
        );
    }

    let lane_cols = graph.max_lanes.clamp(1, 5);
    let lane_width = lane_cols as f32 * 14. + 6.;
    let show_author = width >= 370.;
    let max_refs = if width >= 340. { 2 } else { 1 };
    let count = graph.commits.len();

    let rows = uniform_list(
        "git-live-graph",
        count,
        cx.processor(move |this, range: Range<usize>, _, cx| {
            let Some(graph) = this.live_git.active_graph() else {
                return Vec::new();
            };
            range
                .filter_map(|index| {
                    let commit = graph.commits.get(index)?;
                    let layout = graph.rows.get(index)?;
                    let oid = commit.oid.clone();

                    let mut lanes = row()
                        .flex_none()
                        .w(px(lane_width))
                        .h(px(40.))
                        .items_center()
                        .pl(px(2.));
                    for col_idx in 0..lane_cols {
                        let active = layout.active_lanes.iter().find(|lane| lane.col == col_idx);
                        let is_node = layout.col == col_idx;
                        let rail_color =
                            active.map(|lane| t.c(LANE_TOKENS[lane.color % LANE_TOKENS.len()]));
                        let node_color = t.c(LANE_TOKENS[layout.color % LANE_TOKENS.len()]);
                        let mut cell = div()
                            .relative()
                            .w(px(14.))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center();
                        if let Some(color) = rail_color {
                            let rail = div()
                                .absolute()
                                .top(px(0.))
                                .w(px(2.))
                                .bg(color.opacity(0.55));
                            cell = cell.child(if is_node && layout.is_root {
                                rail.h(px(20.))
                            } else {
                                rail.bottom(px(0.))
                            });
                        }
                        if is_node {
                            cell = cell.child(
                                div()
                                    .w(px(if layout.is_merge { 10. } else { 8. }))
                                    .h(px(if layout.is_merge { 10. } else { 8. }))
                                    .rounded(px(999.))
                                    .when(layout.is_merge, |d| {
                                        d.bg(t.c("bg-app")).border_2().border_color(node_color)
                                    })
                                    .when(!layout.is_merge, |d| {
                                        d.bg(node_color).border_2().border_color(t.c("bg-app"))
                                    }),
                            );
                        }
                        lanes = lanes.child(cell);
                    }

                    let mut ref_badges = row().flex_none().gap(px(4.));
                    for r in commit.refs.iter().take(max_refs) {
                        let highlight = r.current || r.kind == GraphRefKind::Head;
                        let tag_tint = r.kind == GraphRefKind::Tag;
                        ref_badges = ref_badges.child(
                            div()
                                .flex_none()
                                .max_w(px(96.))
                                .truncate()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(5.))
                                .bg(if highlight {
                                    t.c("primary-from")
                                } else {
                                    t.c("bg-subtle")
                                })
                                .border_1()
                                .border_color(if tag_tint {
                                    t.c("warning")
                                } else {
                                    t.c("border-subtle")
                                })
                                .font_family(MONO_FONT)
                                .text_size(px(10.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if highlight {
                                    t.c("primary-foreground")
                                } else {
                                    t.c("text-secondary")
                                })
                                .child(r.name.clone()),
                        );
                    }

                    let avatar_img = commit
                        .avatar_key
                        .as_deref()
                        .and_then(|key| this.live_git.commit_avatar_image(key));
                    let avatar_initials = if commit.author_initials.is_empty() {
                        avatar::fallback_author_initials(&commit.author)
                    } else {
                        commit.author_initials.clone()
                    };
                    let avatar_palette = if commit.author_initials.is_empty() {
                        avatar::fallback_palette_index(&commit.author)
                    } else {
                        commit.author_palette
                    };

                    let oid_menu = oid.clone();
                    let subject_menu = commit.subject.clone();
                    let pushed_menu = this.live_git.is_commit_pushed(&oid);

                    Some(
                        row()
                            .id(("git-graph-row", index))
                            .w_full()
                            .h(px(40.))
                            .px(px(6.))
                            .gap(px(6.))
                            .rounded(px(7.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.live_git.navigate(Page::Commit {
                                    oid: oid.clone(),
                                    from_graph: true,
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
                            .child(lanes)
                            .child(commit_author_avatar(
                                &commit.author,
                                &avatar_initials,
                                avatar_palette,
                                avatar_img,
                                18.,
                                t,
                            ))
                            .when(!commit.refs.is_empty(), |d| d.child(ref_badges))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(commit.subject.clone()),
                                    )
                                    .child(
                                        row()
                                            .gap(px(5.))
                                            .child(
                                                div()
                                                    .font_family(MONO_FONT)
                                                    .text_size(px(11.))
                                                    .text_color(t.c("text-tertiary"))
                                                    .child(commit.short_oid.clone()),
                                            )
                                            .when(show_author && !commit.author.is_empty(), |d| {
                                                d.child(hint(format!("· {}", commit.author), t))
                                            }),
                                    ),
                            )
                            .child(icon("ArrowRight01Icon", 12., t.c("text-tertiary"))),
                    )
                })
                .collect::<Vec<_>>()
        }),
    );

    let mut body = col()
        .flex_1()
        .min_h_0()
        .w_full()
        .gap(px(5.))
        .when(graph.omitted > 0, |d| {
            let omitted = graph.omitted;
            d.child(hint(
                if t.zh {
                    format!("另有 {omitted} 条提交未显示")
                } else {
                    format!("{omitted} more commits not shown")
                },
                t,
            ))
        })
        .child(rows.w_full().flex_1().min_h_0());

    if state.failure == Some(Request::Graph) {
        body = body.child(
            row()
                .w_full()
                .flex_none()
                .gap(px(6.))
                .child(
                    hint(
                        t.tr("Could not load more commits.", "加载更多提交失败。"),
                        t,
                    )
                    .flex_1()
                    .text_color(t.c("danger")),
                )
                .child(
                    pane_btn(
                        "git-graph-retry-more",
                        None,
                        t.tr("Retry", "重试"),
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_git.request_more_graph();
                        cx.notify();
                    })),
                ),
        );
    } else if graph.has_more {
        let loading = graph.loading_more;
        body = body.child(
            row()
                .w_full()
                .flex_none()
                .justify_center()
                .pt(px(2.))
                .child(
                    pane_btn(
                        "git-graph-load-more",
                        None,
                        if loading {
                            t.tr("Loading more…", "正在加载更多…")
                        } else {
                            t.tr("Load more commits", "加载更多提交")
                        },
                        false,
                        loading,
                        t,
                    )
                    .when(!loading, |d| {
                        d.on_click(cx.listener(|this, _, _, cx| {
                            this.live_git.request_more_graph();
                            cx.notify();
                        }))
                    }),
                ),
        );
    }

    body
}

pub(super) fn stash_section(
    state: &State,
    repo: &ActiveRepoView<'_>,
    width: f32,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let open = state.draft.stash_open;
    let composing = state.draft.stash_composing;
    let include_untracked = state.draft.stash_include_untracked;
    let blocked = repo.blocked() || state.writing();
    let can_open_save = !blocked && repo.oid.is_some() && repo.has_stashable_changes(true);
    let can_save = !blocked && repo.has_stashable_changes(include_untracked);
    let count = state.active_stashes().map_or(0, |s| s.entries.len());

    let mut head = row()
        .w_full()
        .flex_none()
        .h(px(28.))
        .gap(px(5.))
        .px(px(2.))
        .child(
            row()
                .id("git-live-stash-toggle")
                .flex_1()
                .min_w_0()
                .h(px(26.))
                .px(px(5.))
                .gap(px(5.))
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.live_git.toggle_stash_open();
                    cx.notify();
                }))
                .child(crate::ui::chevron(
                    "live-git-stash-chev",
                    open,
                    11.,
                    t.c("text-placeholder"),
                    t,
                ))
                .child(icon("Archive02Icon", 13., t.c("text-tertiary")))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-secondary"))
                        .child(t.tr("Stash", "暂存")),
                )
                .when(count > 0, |d| {
                    d.child(
                        div()
                            .px(px(5.))
                            .rounded(px(999.))
                            .bg(t.c("bg-selected"))
                            .font_family(MONO_FONT)
                            .text_size(px(10.5))
                            .text_color(t.c("text-tertiary"))
                            .child(count.to_string()),
                    )
                }),
        );

    if open {
        head = head.child(
            icon_tool_btn("git-live-stash-refresh", "RefreshIcon", false, false, t)
                .tooltip(move |window, cx| {
                    Tooltip::new(t.tr("Refresh stashes", "刷新暂存")).build(window, cx)
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.live_git.refresh_stashes();
                    cx.notify();
                })),
        );
    }

    head = head.child(
        pane_btn(
            "git-live-stash-new",
            Some("ArchiveArrowDownIcon"),
            if width >= 300. {
                t.tr("Stash", "暂存")
            } else {
                t.tr("Save", "存")
            },
            false,
            !can_open_save,
            t,
        )
        .when(can_open_save, |d| {
            d.on_click(cx.listener(|this, _, _, cx| {
                this.live_git.open_stash_composer();
                cx.notify();
            }))
        }),
    );

    let mut sec = col()
        .w_full()
        .flex_none()
        .pt(px(4.))
        .border_t_1()
        .border_color(t.c("border-subtle"))
        .gap(px(5.))
        .child(head);

    if !open {
        return sec;
    }

    if composing {
        let note_text = state
            .draft
            .stash_input
            .as_ref()
            .map(|inp| inp.read(cx).value().to_string())
            .unwrap_or_default();
        let invalid_note = note_text.contains('\0')
            || note_text.contains('\r')
            || note_text.contains('\n')
            || note_text.encode_utf16().count() > 500;
        let save_disabled = !can_save || invalid_note;

        let mut composer = col()
            .w_full()
            .p(px(8.))
            .gap(px(6.))
            .rounded(px(10.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"));

        if let Some(input) = &state.draft.stash_input {
            composer = composer.child(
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

        composer = composer.child(
            row()
                .w_full()
                .flex_wrap()
                .gap(px(6.))
                .child(
                    checkbox(
                        "git-live-stash-untracked",
                        if include_untracked {
                            CheckState::All
                        } else {
                            CheckState::None
                        },
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_git.draft.stash_include_untracked =
                            !this.live_git.draft.stash_include_untracked;
                        cx.notify();
                    })),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(90.))
                        .text_size(px(11.5))
                        .text_color(t.c("text-secondary"))
                        .child(t.tr("Include untracked", "包含未跟踪文件")),
                )
                .child(
                    pane_btn(
                        "git-live-stash-cancel",
                        None,
                        t.tr("Cancel", "取消"),
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_git.draft.stash_composing = false;
                        cx.notify();
                    })),
                )
                .child(
                    pane_btn(
                        "git-live-stash-save",
                        Some("ArchiveArrowDownIcon"),
                        t.tr("Save stash", "保存暂存"),
                        true,
                        save_disabled,
                        t,
                    )
                    .when(!save_disabled, |d| {
                        d.on_click(cx.listener(|this, _, _, cx| {
                            let message = this
                                .live_git
                                .draft
                                .stash_input
                                .as_ref()
                                .map(|inp| inp.read(cx).value().to_string())
                                .unwrap_or_default();
                            let include = this.live_git.draft.stash_include_untracked;
                            this.live_git.review_stash_push(&message, include);
                            cx.notify();
                        }))
                    }),
                ),
        );
        sec = sec.child(composer);
    }

    let Some(stashes) = state.active_stashes() else {
        if state.failure == Some(Request::Stashes) {
            return sec.child(
                row()
                    .w_full()
                    .px(px(6.))
                    .py(px(4.))
                    .gap(px(6.))
                    .child(
                        hint(t.tr("Could not load stashes.", "无法加载暂存列表。"), t)
                            .flex_1()
                            .text_color(t.c("danger")),
                    )
                    .child(
                        pane_btn(
                            "git-live-stash-retry",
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
        return sec.child(hint(t.tr("Loading stashes…", "正在加载暂存…"), t).px(px(6.)));
    };

    if stashes.entries.is_empty() {
        return sec.child(hint(t.tr("No stashes saved", "暂无暂存记录"), t).px(px(6.)));
    }

    let list_h = (stashes.entries.len() as f32 * 40.).min(128.);
    let compact = width < 330.;
    let entries_list = uniform_list(
        "git-live-stashes",
        stashes.entries.len(),
        cx.processor(move |this, range: Range<usize>, _, cx| {
            let Some(stashes) = this.live_git.active_stashes() else {
                return Vec::new();
            };
            let writing = this.live_git.writing();
            range
                .filter_map(|index| {
                    let entry = stashes.entries.get(index)?;
                    let meta = match &entry.branch {
                        Some(branch) => format!("{} · {branch}", entry.stash_ref),
                        None => entry.stash_ref.clone(),
                    };
                    Some(
                        row()
                            .id(("git-live-stash-row", index))
                            .w_full()
                            .h(px(40.))
                            .px(px(6.))
                            .gap(px(4.))
                            .rounded(px(7.))
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.))
                                            .text_color(t.c("text-primary"))
                                            .child(entry.message.clone()),
                                    )
                                    .child(hint(meta, t)),
                            )
                            .child(
                                pane_btn(
                                    ("git-live-stash-pop", index),
                                    None,
                                    t.tr("Pop", "弹出"),
                                    false,
                                    blocked,
                                    t,
                                )
                                .when(!blocked, |d| {
                                    d.on_click(cx.listener(move |this, _, _, cx| {
                                        this.live_git.stash_pop(index);
                                        cx.notify();
                                    }))
                                }),
                            )
                            .when(!compact, |d| {
                                d.child(
                                    pane_btn(
                                        ("git-live-stash-apply", index),
                                        None,
                                        t.tr("Apply", "应用"),
                                        false,
                                        blocked,
                                        t,
                                    )
                                    .when(!blocked, |b| {
                                        b.on_click(cx.listener(move |this, _, _, cx| {
                                            this.live_git.review_stash_apply(index);
                                            cx.notify();
                                        }))
                                    }),
                                )
                            })
                            .child(
                                icon_tool_btn(
                                    ("git-live-stash-drop", index),
                                    "Delete02Icon",
                                    false,
                                    writing,
                                    t,
                                )
                                .tooltip(move |window, cx| {
                                    Tooltip::new(t.tr("Drop stash", "删除暂存")).build(window, cx)
                                })
                                .when(!writing, |d| {
                                    d.on_click(cx.listener(move |this, _, _, cx| {
                                        this.live_git.review_stash_drop(index);
                                        cx.notify();
                                    }))
                                }),
                            ),
                    )
                })
                .collect::<Vec<_>>()
        }),
    )
    .w_full()
    .h(px(list_h));

    sec.when(stashes.omitted > 0, |d| {
        let omitted = stashes.omitted;
        d.child(
            hint(
                if t.zh {
                    format!("另有 {omitted} 条暂存未显示")
                } else {
                    format!("{omitted} more stashes not shown")
                },
                t,
            )
            .px(px(6.)),
        )
    })
    .child(entries_list)
}

pub(super) fn pill(label: &'static str, tone: &'static str, t: Theme) -> Div {
    let fg = t.c(tone);
    div()
        .flex_none()
        .px(px(6.))
        .py(px(1.5))
        .rounded(px(999.))
        .bg(fg.opacity(0.13))
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .child(label)
}

pub(super) fn retry_empty(message: &'static str, t: Theme, cx: &Context<Workbench>) -> Div {
    col()
        .flex_1()
        .min_h_0()
        .w_full()
        .p(px(16.))
        .gap(px(10.))
        .items_center()
        .justify_center()
        .child(icon("Alert02Icon", 20., t.c("danger")))
        .child(
            div()
                .text_size(px(12.5))
                .text_color(t.c("text-secondary"))
                .child(message),
        )
        .child(
            pane_btn(
                "git-section-retry",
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
}
