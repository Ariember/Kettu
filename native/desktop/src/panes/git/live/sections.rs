use super::{CheckState, MONO_FONT, checkbox, empty, hint, icon_tool_btn, line_counts, pane_btn};
use crate::{
    Workbench,
    git_live::{
        CheckOutcome, ChecksState, GraphRefKind, HostingProvider, Page, PrMergeable, PrReview,
        PrState, PullRequestView, PushTarget, Repo, Request, State,
    },
    ui::{Theme, col, icon, row},
};
use gpui::{Context, Div, FontWeight, SharedString, div, prelude::*, px, uniform_list};
use gpui_component::{
    Sizable as _, Size, input::Input, scroll::ScrollableElement as _, tooltip::Tooltip,
};
use std::ops::Range;

const LANE_TOKENS: [&str; 6] = [
    "project-icon-blue",
    "project-icon-green",
    "project-icon-purple",
    "project-icon-orange",
    "project-icon-pink",
    "project-icon-yellow",
];

pub(super) fn remote_sync_strip(
    repo: &Repo,
    width: f32,
    t: Theme,
    cx: &Context<Workbench>,
) -> Option<Div> {
    let fetch_remote = repo.fetch_remote();
    let pull_target = repo.can_pull();
    let push_target = repo.can_push();
    if fetch_remote.is_none() && repo.upstream.is_none() && repo.push.is_none() {
        return None;
    }

    let (glyph, tone, summary) = if let Some(upstream) = &repo.upstream {
        if upstream.ahead > 0 && upstream.behind > 0 {
            let text = if t.zh {
                format!(
                    "与 {} 分叉（↑{} ↓{}）· 请先在本地处理后再同步",
                    upstream.name, upstream.ahead, upstream.behind
                )
            } else {
                format!(
                    "Diverged from {} (↑{} ↓{}) · resolve locally first",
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
            format!("尚未推送到 {remote}/{branch}")
        } else {
            format!("Not tracked on {remote}/{branch}")
        };
        ("Upload04Icon", "text-secondary", text)
    } else {
        match &repo.push {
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
        Some((_, _, true)) => t.tr("Push", "推送").to_owned(),
        Some(_) => {
            let ahead = repo.upstream.as_ref().map_or(0, |up| up.ahead);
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

    let pull_primary = pull_target.is_some_and(|(_, behind)| behind > 0);
    let push_primary = !pull_primary
        && push_target.is_some_and(|(_, _, set_up)| {
            set_up || repo.upstream.as_ref().is_some_and(|up| up.ahead > 0)
        });

    let mut actions = row().flex_none().gap(px(5.));
    if fetch_remote.is_some() {
        actions = actions.child(
            pane_btn(
                "git-live-fetch",
                Some("RefreshIcon"),
                t.tr("Fetch", "获取"),
                false,
                false,
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.live_git.review_fetch();
                cx.notify();
            })),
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
                false,
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.live_git.review_pull();
                cx.notify();
            })),
        );
    }
    if push_target.is_some() {
        actions = actions.child(
            pane_btn(
                "git-live-push",
                Some("Upload04Icon"),
                push_label,
                push_primary,
                false,
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.live_git.review_push();
                cx.notify();
            })),
        );
    }

    Some(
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
    )
}

pub(super) fn graph_view(state: &State, width: f32, t: Theme, cx: &Context<Workbench>) -> Div {
    let Some(graph) = &state.graph else {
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
            let Some(graph) = &this.live_git.graph else {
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
                            .child(lanes)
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
    repo: &Repo,
    width: f32,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let open = state.draft.stash_open;
    let composing = state.draft.stash_composing;
    let include_untracked = state.draft.stash_include_untracked;
    let blocked = repo.blocked();
    let can_open_save = !blocked && repo.oid.is_some() && repo.has_stashable_changes(true);
    let can_save = repo.has_stashable_changes(include_untracked);
    let count = state.stashes.as_ref().map_or(0, |s| s.entries.len());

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
                .child(icon(
                    if open {
                        "ArrowDown01Icon"
                    } else {
                        "ArrowRight01Icon"
                    },
                    11.,
                    t.c("text-placeholder"),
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

    let Some(stashes) = &state.stashes else {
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
    let entries_list = uniform_list(
        "git-live-stashes",
        stashes.entries.len(),
        cx.processor(move |this, range: Range<usize>, _, cx| {
            let Some(stashes) = &this.live_git.stashes else {
                return Vec::new();
            };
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
                            .gap(px(6.))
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
                                    ("git-live-stash-apply", index),
                                    Some("ArrowTurnBackwardIcon"),
                                    t.tr("Apply", "应用"),
                                    false,
                                    blocked,
                                    t,
                                )
                                .when(!blocked, |d| {
                                    d.on_click(cx.listener(move |this, _, _, cx| {
                                        this.live_git.review_stash_apply(index);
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

pub(super) fn pull_request_view(state: &State, t: Theme, cx: &Context<Workbench>) -> Div {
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
        PullRequestView::None { provider } => empty(
            match provider {
                HostingProvider::Github => t.tr(
                    "No pull request found for this branch.",
                    "当前分支尚无拉取请求。",
                ),
                HostingProvider::Gitlab => t.tr(
                    "No merge request found for this branch.",
                    "当前分支尚无合并请求。",
                ),
            },
            false,
            true,
            t,
            cx,
        ),
        PullRequestView::Pr(pr) => {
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
            let review_badge = pr.review.map(|review| match review {
                PrReview::Approved => (t.tr("Approved", "已批准"), "success"),
                PrReview::ChangesRequested => (t.tr("Changes requested", "需修改"), "danger"),
                PrReview::ReviewRequired => (t.tr("Review required", "待评审"), "warning"),
            });
            let (merge_label, merge_tone) = match pr.mergeable {
                PrMergeable::Clean => (t.tr("Ready to merge", "可合并"), "success"),
                PrMergeable::Conflicting => (t.tr("Has conflicts", "存在冲突"), "danger"),
                PrMergeable::Blocked => (t.tr("Merge blocked", "合并受阻"), "warning"),
                PrMergeable::Unknown => (
                    t.tr("Merge status unknown", "合并状态未知"),
                    "text-tertiary",
                ),
            };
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
                        .child(pill(merge_label, merge_tone, t)),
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

            card = card.child(checks_box);

            col().flex_1().min_h_0().w_full().child(
                div()
                    .id("git-live-pr-scroll")
                    .size_full()
                    .overflow_y_scrollbar()
                    .child(col().w_full().gap(px(8.)).child(card).child(hint(
                        t.tr(
                            "Read-only status view from the connected Git host.",
                            "仅展示已连接 Git 宿主返回的只读状态。",
                        ),
                        t,
                    ))),
            )
        }
    }
}

fn pill(label: &'static str, tone: &'static str, t: Theme) -> Div {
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

fn retry_empty(message: &'static str, t: Theme, cx: &Context<Workbench>) -> Div {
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
