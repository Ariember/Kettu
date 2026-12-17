use super::{
    ProjectInfo,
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
use gpui::{Context, Div, FontWeight, div, prelude::*, px, relative};
use gpui_component::tooltip::Tooltip;

impl ProjectInfo {
    pub(super) fn changes(&self, t: Theme) -> String {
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

impl Workbench {
    pub(super) fn board_project_card(&self, width: f32, cx: &mut Context<Self>) -> Div {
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
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-primary"))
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
            .child(icon(
                if open {
                    "ArrowUp01Icon"
                } else {
                    "ArrowDown01Icon"
                },
                12.,
                t.c("text-tertiary"),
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
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .bg(mix(t.c("bg-app"), t.c("bg-surface"), 0.38))
            .child(trigger)
            .when(open, |d| {
                let fact = |label: &'static str, value: String| {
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
                };
                let mut facts = col()
                    .w_full()
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .px(px(14.))
                    .pt(px(8.))
                    .pb(px(11.))
                    .gap(px(4.))
                    .when_some(path, |d, p| {
                        d.child(fact(t.tr("Path", "完整路径"), p.clone()))
                    })
                    .child(fact(t.tr("Workspace", "工作区"), scope.into()))
                    .when_some(branch, |d, b| {
                        d.child(fact(
                            t.tr("Git", "Git 状态"),
                            format!("{b} · {}", info.changes(t)),
                        ))
                    })
                    .when_some(context, |d, c| {
                        d.child(fact(t.tr("Context", "上下文"), format!("{c}%")))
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
                let actions = detail_actions()
                    .mt(px(4.))
                    .when(branch.is_some(), |d| {
                        d.child(
                            action("board-git", None, t.tr("Open Git", "打开 Git"), t).on_click(
                                cx.listener(|this, _, _, cx| this.show_pane(Some(Pane::Git), cx)),
                            ),
                        )
                    })
                    .child(
                        action("board-terminal", None, t.tr("Terminal", "打开终端"), t).on_click(
                            cx.listener(|this, _, _, cx| this.show_pane(Some(Pane::Terminal), cx)),
                        ),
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
                d.child(facts.child(actions))
            })
    }

    pub(super) fn board_git(&self, cx: &mut Context<Self>) -> Div {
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
}
