mod live;

use super::{
    SessionCtx,
    data::{ChangeKind, CommitNode, DiffHunk, ProjectData},
    widgets::{
        CheckState, DiffLayout, MONO_FONT, change_badge, checkbox, file_name, icon_tool_btn,
        isolation_badge, line_bar, line_counts, pane_btn, parent_folder, render_diff_hunks,
        segmented_pair, toggle_keyed_index,
    },
};
use crate::{
    Page, Pane, Workbench,
    ui::{Theme, col, icon, row},
};
use gpui::{
    AnyElement, ClickEvent, ClipboardItem, Context, Entity, FontWeight, SharedString, Subscription,
    Window, div, prelude::*, px,
};
use gpui_component::{
    Sizable as _, Size,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    scroll::ScrollableElement as _,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, PartialEq, Eq)]
enum GitSubTab {
    Changes,
    Commits,
    PullRequest,
}

// The same path can appear on multiple revisions, as well as in the working tree.
// The graph and the commits list are separate views of the same revision.
enum DiffSource<'a> {
    WorkingTree(&'a str),
    Stash(&'a str),
    Commit(&'a str, &'a str),
    Graph(&'a str, &'a str),
}

impl DiffSource<'_> {
    fn key(self) -> SharedString {
        match self {
            Self::WorkingTree(path) => format!("worktree:{path}"),
            Self::Stash(reference) => format!("stash:{reference}"),
            Self::Commit(oid, path) => format!("commit:{oid}:{path}"),
            Self::Graph(oid, path) => format!("graph:{oid}:{path}"),
        }
        .into()
    }
}

pub(super) struct ProjectGitUi {
    tab: GitSubTab,
    show_branch_graph: bool,
    branch_menu_open: bool,
    diff_layout: DiffLayout,
    left_out: BTreeSet<String>,
    expanded_files: BTreeSet<String>,
    folded_hunks: BTreeMap<String, BTreeSet<usize>>,
    expanded_contexts: BTreeMap<String, BTreeSet<usize>>,
    stash_open: bool,
    stash_composing: bool,
    stash_include_untracked: bool,
    expanded_stash: Option<usize>,
    expanded_commit: Option<usize>,
    expanded_commit_file: Option<(usize, usize)>,
    selected_graph_commit: usize,
    copied_branch: bool,
    commit_box: Option<Entity<TextareaState>>,
    stash_input: Option<Entity<InputState>>,
    subscriptions: Vec<Subscription>,
}

#[derive(Default)]
pub(super) struct GitPaneState {
    pub(super) per_project: Vec<ProjectGitUi>,
}

impl ProjectGitUi {
    fn toggle_hunk(&mut self, key: &str, index: usize) {
        toggle_keyed_index(&mut self.folded_hunks, key, index);
    }

    fn toggle_context(&mut self, key: &str, index: usize) {
        toggle_keyed_index(&mut self.expanded_contexts, key, index);
    }

    fn render_diff(
        &self,
        proj_idx: usize,
        prefix: &str,
        source: DiffSource<'_>,
        hunks: &[DiffHunk],
        t: Theme,
        cx: &mut Context<Workbench>,
    ) -> gpui::Div {
        let key = source.key();
        let empty = BTreeSet::new();
        let folded = self.folded_hunks.get(&*key).unwrap_or(&empty);
        let expanded = self.expanded_contexts.get(&*key).unwrap_or(&empty);
        let hunk_key = key.clone();
        render_diff_hunks(
            prefix,
            hunks,
            self.diff_layout,
            folded,
            expanded,
            t,
            cx,
            move |this, index, cx| {
                this.panes.git.per_project[proj_idx].toggle_hunk(&hunk_key, index);
                cx.notify();
            },
            move |this, index, cx| {
                this.panes.git.per_project[proj_idx].toggle_context(&key, index);
                cx.notify();
            },
        )
    }
}

#[cfg(feature = "visual-tests")]
impl Workbench {
    pub(crate) fn git_commit_diff_state(&self) -> Option<(bool, bool)> {
        let id = self
            .panes
            .projects
            .iter()
            .position(|p| p.key == self.sessions[self.active].project)?;
        let ui = &self.panes.git.per_project[id];
        let (commit, file) = ui.expanded_commit_file?;
        let commit = &self.panes.projects[id].commits[commit];
        let key = DiffSource::Commit(commit.oid, commit.files[file].path).key();
        Some((
            ui.expanded_contexts
                .get(&*key)
                .is_some_and(|s| s.contains(&0)),
            ui.folded_hunks.get(&*key).is_some_and(|s| s.contains(&0)),
        ))
    }
}

impl GitPaneState {
    fn build_project_ui(data: &ProjectData) -> ProjectGitUi {
        let mut expanded = BTreeSet::new();
        if let Some(first_changed) = data.files.iter().find(|f| f.change.is_some()) {
            expanded.insert(first_changed.path.clone());
        }
        ProjectGitUi {
            tab: GitSubTab::Changes,
            show_branch_graph: false,
            branch_menu_open: false,
            diff_layout: DiffLayout::Unified,
            left_out: BTreeSet::new(),
            expanded_files: expanded,
            folded_hunks: BTreeMap::new(),
            expanded_contexts: BTreeMap::new(),
            stash_open: false,
            stash_composing: false,
            stash_include_untracked: true,
            expanded_stash: None,
            expanded_commit: Some(0),
            expanded_commit_file: None,
            selected_graph_commit: 0,
            copied_branch: false,
            commit_box: None,
            stash_input: None,
            subscriptions: Vec::new(),
        }
    }

    pub(super) fn push_project(&mut self, data: &ProjectData) {
        self.per_project.push(Self::build_project_ui(data));
    }

    pub(super) fn reset_project(&mut self, idx: usize, data: &ProjectData) {
        if let Some(slot) = self.per_project.get_mut(idx) {
            *slot = Self::build_project_ui(data);
        }
    }

    pub(super) fn expand_path(&mut self, proj_idx: usize, path: &str) {
        if let Some(ui) = self.per_project.get_mut(proj_idx) {
            ui.show_branch_graph = false;
            ui.tab = GitSubTab::Changes;
            ui.expanded_files.insert(path.to_string());
        }
    }
}

fn ensure_git_inputs(
    this: &mut Workbench,
    proj_idx: usize,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let t = this.theme;
    if this.panes.git.per_project[proj_idx].commit_box.is_none() {
        let placeholder = t.tr(
            "Commit summary (isolated preview — will not write to .git)…",
            "填写提交说明（隔离预览模式 — 不会写入真实 .git）…",
        );
        let textarea = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 5)
                .placeholder(placeholder)
        });
        let sub = cx.subscribe(
            &textarea,
            move |_this: &mut Workbench, _state, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            },
        );
        let ui = &mut this.panes.git.per_project[proj_idx];
        ui.commit_box = Some(textarea);
        ui.subscriptions.push(sub);
    }

    if this.panes.git.per_project[proj_idx].stash_input.is_none() {
        let placeholder = t.tr("Optional stash note…", "暂存备注（可选）…");
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        this.panes.git.per_project[proj_idx].stash_input = Some(input);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_git_pane(
    this: &mut Workbench,
    proj_idx: usize,
    has_project: bool,
    session_ctx: &SessionCtx,
    width: f32,
    height: f32,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = this.theme;

    if this.live.is_some() {
        if this.live_worktrees.visible && this.live_worktrees.owner == Some(this.active) {
            return this.render_live_worktree_info(width, height, window, cx);
        }
        return live::render(this, width, height, window, cx);
    }

    if this.panes.projects[proj_idx].local_root.is_some() {
        return col()
            .w(px(width))
            .h(px(height))
            .p(px(24.))
            .items_center()
            .justify_center()
            .gap(px(8.))
            .bg(t.c("bg-app"))
            .child(icon("GitBranchIcon", 20., t.c("text-disabled")))
            .child(
                div()
                    .text_size(px(t.ui))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-secondary"))
                    .child(t.tr(
                        "Git disabled in local read-only mode",
                        "本地只读模式未启用 Git 读写",
                    )),
            )
            .child(
                div()
                    .max_w(px(292.))
                    .text_size(px(12.))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "Selected local folders only provide read-only file browsing and on-demand text preview without reading .git or running Git commands.",
                        "所选本地文件夹仅提供只读文件树与按需文本预览，不读取 .git 目录也不执行任何 Git 命令。",
                    )),
            )
            .into_any_element();
    }

    if !has_project || this.panes.projects[proj_idx].branches.is_empty() {
        return col()
            .w(px(width))
            .h(px(height))
            .p(px(24.))
            .items_center()
            .justify_center()
            .gap(px(8.))
            .bg(t.c("bg-app"))
            .child(icon("GitBranchIcon", 20., t.c("text-disabled")))
            .child(
                div()
                    .text_size(px(t.ui))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-secondary"))
                    .child(t.tr("No active repository", "当前无关联仓库")),
            )
            .child(
                div()
                    .max_w(px(280.))
                    .text_size(px(12.))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "Open or select a project session to inspect working tree changes and commits.",
                        "选择或打开关联项目的会话后，此处将显示更改与提交记录。",
                    )),
            )
            .into_any_element();
    }

    ensure_git_inputs(this, proj_idx, window, cx);

    if this.panes.git.per_project[proj_idx].show_branch_graph
        && !this.panes.projects[proj_idx].commits.is_empty()
    {
        return render_branch_graph_view(this, proj_idx, width, height, t, cx);
    }

    let sub_tab = this.panes.git.per_project[proj_idx].tab;
    let changed_count = this.panes.projects[proj_idx]
        .files
        .iter()
        .filter(|f| f.change.is_some())
        .count();
    let branch_name = current_branch_name(&this.panes.projects[proj_idx]);
    let copied_branch = this.panes.git.per_project[proj_idx].copied_branch;

    let ctx_bar = row()
        .flex_none()
        .w_full()
        .h(px(34.))
        .px(px(10.))
        .gap(px(12.))
        .bg(t.c("bg-app"))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .child(
            row()
                .h_full()
                .gap(px(14.))
                .child(git_line_tab(
                    "git-tab-changes",
                    t.tr("Changes", "更改"),
                    (changed_count > 0).then(|| changed_count.to_string()),
                    matches!(sub_tab, GitSubTab::Changes),
                    t,
                    cx.listener(move |this, _, _, cx| {
                        this.panes.git.per_project[proj_idx].tab = GitSubTab::Changes;
                        cx.notify();
                    }),
                ))
                .child(git_line_tab(
                    "git-tab-commits",
                    t.tr("Commits", "提交"),
                    (!this.panes.projects[proj_idx].commits.is_empty())
                        .then(|| this.panes.projects[proj_idx].commits.len().to_string()),
                    matches!(sub_tab, GitSubTab::Commits),
                    t,
                    cx.listener(move |this, _, _, cx| {
                        this.panes.git.per_project[proj_idx].tab = GitSubTab::Commits;
                        cx.notify();
                    }),
                ))
                .child(git_line_tab(
                    "git-tab-pr",
                    t.tr("Pull request", "PR"),
                    None,
                    matches!(sub_tab, GitSubTab::PullRequest),
                    t,
                    cx.listener(move |this, _, _, cx| {
                        this.panes.git.per_project[proj_idx].tab = GitSubTab::PullRequest;
                        cx.notify();
                    }),
                )),
        )
        .child(div().flex_1())
        .when(width >= 430.0, |d| d.child(isolation_badge(t)))
        .child(
            icon_tool_btn("git-fetch-btn", "RefreshIcon", false, false, t).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.notice(
                        this.theme.tr(
                            "Isolated preview: git fetch is disabled while Git host IPC is disconnected.",
                            "隔离预览模式：未接入 Git 宿主进程，不执行真实 git fetch。",
                        ),
                        cx,
                    );
                },
            )),
        )
        .child({
            let b_copy = branch_name;
            icon_tool_btn(
                "git-copy-branch",
                if copied_branch {
                    "Tick02Icon"
                } else {
                    "Copy01Icon"
                },
                copied_branch,
                false,
                t,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(b_copy.clone()));
                this.panes.git.per_project[proj_idx].copied_branch = true;
                cx.notify();
            }))
        });

    let top_controls = render_pane_top_and_sync(this, proj_idx, t, cx);

    let page_body = match sub_tab {
        GitSubTab::Changes => render_changes_page(this, proj_idx, width, t, cx),
        GitSubTab::Commits => render_commits_page(this, proj_idx, t, cx),
        GitSubTab::PullRequest => render_pr_page(this, proj_idx, session_ctx, t, cx),
    };

    col()
        .w(px(width))
        .h(px(height))
        .bg(t.c("bg-app"))
        .overflow_hidden()
        .child(ctx_bar)
        .child(
            div()
                .id(("git-pane-scroll", proj_idx))
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .overflow_y_scrollbar()
                .child(
                    col()
                        .w_full()
                        .px(px(10.))
                        .pt(px(8.))
                        .pb(px(12.))
                        .gap(px(8.))
                        .child(top_controls)
                        .child(page_body),
                ),
        )
        .into_any_element()
}

fn git_line_tab(
    id: &'static str,
    label: &'static str,
    badge: Option<String>,
    active: bool,
    t: Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    crate::ui::test_target(div(), id)
        .id(id)
        .relative()
        .flex()
        .items_center()
        .gap(px(5.))
        .h_full()
        .cursor_pointer()
        .text_size(px(12.5))
        .font_weight(if active {
            FontWeight::MEDIUM
        } else {
            FontWeight::NORMAL
        })
        .text_color(if active {
            t.c("text-primary")
        } else {
            t.c("text-tertiary")
        })
        .hover(|s| s.text_color(t.c("text-primary")))
        .on_click(on_click)
        .child(label)
        .when_some(badge, |d, b| {
            d.child(
                div()
                    .font_family(MONO_FONT)
                    .text_size(px(11.))
                    .text_color(t.c("text-tertiary"))
                    .child(b),
            )
        })
        .when(active, |d| {
            d.child(
                div()
                    .absolute()
                    .left(px(0.))
                    .right(px(0.))
                    .bottom(px(0.))
                    .h(px(2.))
                    .rounded(px(1.))
                    .bg(t.c("fill-ink")),
            )
        })
}

fn render_pane_top_and_sync(
    this: &mut Workbench,
    proj_idx: usize,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> gpui::Div {
    let menu_open = this.panes.git.per_project[proj_idx].branch_menu_open;
    let project = &this.panes.projects[proj_idx];
    let active_branch_idx = project
        .active_branch
        .min(project.branches.len().saturating_sub(1));
    let branch = project.branches[active_branch_idx].clone();
    let branches_list = project.branches.clone();
    let has_commits = !project.commits.is_empty();

    let branch_bar = row()
        .w_full()
        .gap(px(6.))
        .child(
            div()
                .id("git-branch-switcher")
                .flex()
                .items_center()
                .gap(px(6.))
                .h(px(28.))
                .px(px(9.))
                .max_w(px(250.))
                .rounded(px(8.))
                .cursor_pointer()
                .bg(t.c("bg-subtle"))
                .when(menu_open, |d| {
                    d.border_1().border_color(t.c("border-strong"))
                })
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let ui = &mut this.panes.git.per_project[proj_idx];
                    ui.branch_menu_open = !ui.branch_menu_open;
                    cx.notify();
                }))
                .child(icon("GitBranchIcon", 13.5, t.c("text-tertiary")))
                .child(
                    div()
                        .min_w(px(0.))
                        .truncate()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(branch.name.clone()),
                )
                .child(icon("ArrowDown01Icon", 12., t.c("text-placeholder"))),
        )
        .child(div().flex_1())
        .when(has_commits, |d| {
            d.child(
                pane_btn(
                    "git-open-branch-graph",
                    Some("GitForkIcon"),
                    t.tr("Branch graph", "分支图"),
                    false,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.panes.git.per_project[proj_idx].show_branch_graph = true;
                    cx.notify();
                })),
            )
        });

    let branch_dropdown = if menu_open {
        let mut menu = col()
            .w_full()
            .p(px(5.))
            .gap(px(2.))
            .rounded(px(10.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"));
        for (b_idx, item) in branches_list.into_iter().enumerate() {
            let chosen = b_idx == active_branch_idx;
            let id: SharedString = format!("branch-opt-{b_idx}").into();
            menu = menu.child(
                div()
                    .id(id)
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .w_full()
                    .h(px(28.))
                    .px(px(8.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(chosen, |d| d.bg(t.c("bg-selected")))
                    .when(!chosen, |d| d.hover(|s| s.bg(t.c("bg-hover"))))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.panes.projects[proj_idx].active_branch = b_idx;
                        this.panes.git.per_project[proj_idx].branch_menu_open = false;
                        this.panes.git.per_project[proj_idx].copied_branch = false;
                        cx.notify();
                    }))
                    .child(icon("GitBranchIcon", 13., t.c("text-tertiary")))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(px(12.5))
                            .font_weight(if chosen {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(t.c("text-primary"))
                            .child(item.name),
                    )
                    .when(item.is_default, |d| {
                        d.child(
                            div()
                                .px(px(5.))
                                .rounded(px(4.))
                                .bg(t.c("bg-subtle"))
                                .text_size(px(10.5))
                                .text_color(t.c("text-tertiary"))
                                .child("default"),
                        )
                    })
                    .when(item.ahead > 0 || item.behind > 0, |d| {
                        d.child(
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(11.))
                                .text_color(t.c("text-tertiary"))
                                .child(format!("↑{} ↓{}", item.ahead, item.behind)),
                        )
                    })
                    .when(chosen, |d| {
                        d.child(icon("Tick02Icon", 12., t.c("control-on")))
                    }),
            );
        }
        Some(menu)
    } else {
        None
    };

    let upstream_name = branch
        .upstream
        .unwrap_or_else(|| format!("origin/{}", branch.name));

    let sync_note = if branch.ahead > 0 {
        row()
            .w_full()
            .flex_wrap()
            .gap(px(8.))
            .p(px(9.))
            .rounded(px(11.))
            .bg(t.c("bg-subtle"))
            .child(icon("Upload04Icon", 14., t.c("text-secondary")))
            .child(
                div()
                    .flex_1()
                    .min_w(px(140.))
                    .text_size(px(12.))
                    .text_color(t.c("text-secondary"))
                    .child(if t.zh {
                        format!("{} 个本地合成提交（目标 {upstream_name}）", branch.ahead)
                    } else {
                        format!("{} local preview commit ({upstream_name})", branch.ahead)
                    }),
            )
            .child(
                row()
                    .gap(px(5.))
                    .child(
                        pane_btn(
                            "git-sync-pull",
                            Some("Download04Icon"),
                            t.tr("Pull", "拉取"),
                            false,
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.notice(
                                this.theme.tr(
                                    "Isolated preview: git pull is disabled without a connected Git host.",
                                    "隔离预览模式：未连接 Git 主机，不执行真实 git pull。",
                                ),
                                cx,
                            );
                        })),
                    )
                    .child(
                        pane_btn(
                            "git-sync-push",
                            Some("Upload04Icon"),
                            if t.zh {
                                format!("推送 {}", branch.ahead)
                            } else {
                                format!("Push {}", branch.ahead)
                            },
                            true,
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.notice(
                                this.theme.tr(
                                    "Isolated preview: git push is disabled so no remote or local repository is altered.",
                                    "隔离预览模式：未连接 Git 主机，不会推送或改动真实仓库。",
                                ),
                                cx,
                            );
                        })),
                    ),
            )
    } else if branch.behind > 0 {
        row()
            .w_full()
            .gap(px(8.))
            .p(px(9.))
            .rounded(px(11.))
            .bg(t.c("bg-subtle"))
            .child(icon("Download04Icon", 14., t.c("warning")))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .text_size(px(12.))
                    .text_color(t.c("text-secondary"))
                    .child(if t.zh {
                        format!("{} 个提交待从 {upstream_name} 拉取", branch.behind)
                    } else {
                        format!("{} commit to pull from {upstream_name}", branch.behind)
                    }),
            )
            .child(
                pane_btn(
                    "git-sync-pull-behind",
                    Some("Download04Icon"),
                    t.tr("Pull", "拉取"),
                    true,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.notice(
                        this.theme.tr(
                            "Isolated preview: git pull is disabled without a connected Git host.",
                            "隔离预览模式：未连接 Git 主机，不执行真实 git pull。",
                        ),
                        cx,
                    );
                })),
            )
    } else {
        row()
            .w_full()
            .gap(px(8.))
            .p(px(9.))
            .rounded(px(11.))
            .bg(t.c("bg-subtle"))
            .child(icon("GitBranchIcon", 14., t.c("text-tertiary")))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .text_size(px(12.))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "Local preview branch · remote sync disconnected",
                        "本地合成预览分支 · 未接入远程 Git 同步",
                    )),
            )
    };

    col()
        .w_full()
        .gap(px(6.))
        .child(branch_bar)
        .when_some(branch_dropdown, |d, m| d.child(m))
        .child(sync_note)
}

fn render_changes_page(
    this: &mut Workbench,
    proj_idx: usize,
    width: f32,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> gpui::Div {
    let changed_files: Vec<(String, ChangeKind, usize, usize, &'static [DiffHunk])> =
        this.panes.projects[proj_idx]
            .files
            .iter()
            .filter_map(|f| {
                f.change
                    .map(|st| (f.path.clone(), st, f.insertions, f.deletions, f.hunks))
            })
            .collect();

    if changed_files.is_empty() {
        return col()
            .w_full()
            .py(px(36.))
            .items_center()
            .gap(px(6.))
            .child(icon("GitBranchIcon", 20., t.c("text-disabled")))
            .child(
                div()
                    .text_size(px(t.ui))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-primary"))
                    .child(t.tr("No changes", "没有更改")),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "Files you or the agent change show up here, ready to commit.",
                        "你或智能体改动的文件会出现在这里，等待提交。",
                    )),
            );
    }

    let total_ins: usize = changed_files.iter().map(|f| f.2).sum();
    let total_del: usize = changed_files.iter().map(|f| f.3).sum();
    let total_count = changed_files.len();

    let ticked_count = changed_files
        .iter()
        .filter(|f| !this.panes.git.per_project[proj_idx].left_out.contains(&f.0))
        .count();

    let master_check = if ticked_count == 0 {
        CheckState::None
    } else if ticked_count == total_count {
        CheckState::All
    } else {
        CheckState::Some
    };

    let all_paths: Vec<String> = changed_files.iter().map(|f| f.0.clone()).collect();
    let all_paths_for_expand = all_paths.clone();
    let all_expanded = all_paths.iter().all(|p| {
        this.panes.git.per_project[proj_idx]
            .expanded_files
            .contains(p)
    });
    let diff_layout = this.panes.git.per_project[proj_idx].diff_layout;

    let header_bar = row()
        .w_full()
        .flex_wrap()
        .min_h(px(28.))
        .px(px(4.))
        .gap(px(7.))
        .child(
            checkbox("git-tick-all", master_check, false, t).on_click(cx.listener(
                move |this, _, _, cx| {
                    let ui = &mut this.panes.git.per_project[proj_idx];
                    if matches!(master_check, CheckState::All) {
                        for p in &all_paths {
                            ui.left_out.insert(p.clone());
                        }
                    } else {
                        ui.left_out.clear();
                    }
                    cx.notify();
                },
            )),
        )
        .child(
            div()
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-primary"))
                .child(if t.zh {
                    format!("{total_count} 个文件")
                } else {
                    format!("{total_count} files")
                }),
        )
        .child(line_counts(total_ins, total_del, t))
        .child(div().flex_1())
        .child(segmented_pair(
            "git-diff-unified",
            t.tr("Unified", "统一"),
            None,
            "git-diff-split",
            t.tr("Split", "并排"),
            None,
            matches!(diff_layout, DiffLayout::Split),
            t,
            cx.listener(move |this, _, _, cx| {
                this.panes.git.per_project[proj_idx].diff_layout = DiffLayout::Unified;
                cx.notify();
            }),
            cx.listener(move |this, _, _, cx| {
                this.panes.git.per_project[proj_idx].diff_layout = DiffLayout::Split;
                cx.notify();
            }),
        ))
        .child(
            div()
                .id("git-expand-collapse-all")
                .flex()
                .items_center()
                .h(px(22.))
                .px(px(7.))
                .rounded(px(5.))
                .cursor_pointer()
                .text_size(px(11.5))
                .text_color(t.c("text-secondary"))
                .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let ui = &mut this.panes.git.per_project[proj_idx];
                    if all_expanded {
                        ui.expanded_files.clear();
                    } else {
                        for p in &all_paths_for_expand {
                            ui.expanded_files.insert(p.clone());
                        }
                    }
                    cx.notify();
                }))
                .child(if all_expanded {
                    t.tr("Collapse all", "全部收起")
                } else {
                    t.tr("Expand all", "全部展开")
                }),
        );

    let mut files_col = col().w_full().gap(px(3.));

    for (f_idx, (path, status, ins, del, hunks)) in changed_files.iter().enumerate() {
        let ticked = !this.panes.git.per_project[proj_idx].left_out.contains(path);
        let expanded = this.panes.git.per_project[proj_idx]
            .expanded_files
            .contains(path);
        let folder = parent_folder(path);
        let base = file_name(path);

        let chk_id: SharedString = format!("git-chk-{f_idx}").into();
        let row_toggle_id: SharedString = format!("git-row-{f_idx}").into();
        let open_file_id: SharedString = format!("git-open-file-{f_idx}").into();
        let open_diff_id: SharedString = format!("git-open-diff-{f_idx}").into();

        let p_tick = path.clone();
        let p_toggle = path.clone();
        let p_open_file = path.clone();
        let p_open_diff = path.clone();
        let proj_key_file = this.panes.projects[proj_idx].key.clone();
        let proj_key_diff = proj_key_file.clone();

        let row_head = row()
            .w_full()
            .h(px(32.))
            .px(px(8.))
            .gap(px(7.))
            .rounded(px(9.))
            .when(!expanded, |d| d.hover(|s| s.bg(t.c("bg-hover"))))
            .child(
                checkbox(
                    chk_id,
                    if ticked {
                        CheckState::All
                    } else {
                        CheckState::None
                    },
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let ui = &mut this.panes.git.per_project[proj_idx];
                    if !ui.left_out.remove(&p_tick) {
                        ui.left_out.insert(p_tick.clone());
                    }
                    cx.notify();
                })),
            )
            .child(
                div()
                    .id(row_toggle_id)
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let ui = &mut this.panes.git.per_project[proj_idx];
                        if !ui.expanded_files.remove(&p_toggle) {
                            ui.expanded_files.insert(p_toggle.clone());
                        }
                        cx.notify();
                    }))
                    .child(crate::ui::chevron(
                        SharedString::from(format!("git-change-chev:{proj_idx}:{path}")),
                        expanded,
                        12.,
                        t.c("text-placeholder"),
                        t,
                    ))
                    .child(change_badge(*status, t))
                    .child(
                        div()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(px(t.ui))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(base.to_string()),
                    )
                    .when(!folder.is_empty() && width >= 340.0, |d| {
                        d.child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .text_size(px(11.5))
                                .text_color(t.c("text-tertiary"))
                                .child(folder.to_string()),
                        )
                    }),
            )
            .child(
                icon_tool_btn(open_diff_id, "GitCompareIcon", false, false, t).on_click(
                    cx.listener(move |this, _, window, cx| {
                        this.panes.open_project_file(
                            &proj_key_diff,
                            &p_open_diff,
                            true,
                            true,
                            window,
                            cx,
                        );
                        this.show_pane(Some(Pane::Files), cx);
                    }),
                ),
            )
            .child(
                icon_tool_btn(open_file_id, "File01Icon", false, false, t).on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.panes.open_project_file(
                            &proj_key_file,
                            &p_open_file,
                            true,
                            false,
                            window,
                            cx,
                        );
                        this.show_pane(Some(Pane::Files), cx);
                    },
                )),
            )
            .child(line_counts(*ins, *del, t))
            .when(!expanded && width >= 380.0, |d| {
                d.child(line_bar(*ins, *del, t))
            });

        let mut card = col().w_full().rounded(px(10.)).when(expanded, |d| {
            d.my(px(2.))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-default"))
                .overflow_hidden()
        });

        card = card.child(row_head);

        if expanded {
            let inline_diff = this.panes.git.per_project[proj_idx].render_diff(
                proj_idx,
                &format!("git-chg-{f_idx}"),
                DiffSource::WorkingTree(path),
                hunks,
                t,
                cx,
            );
            card = card.child(
                div()
                    .w_full()
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(inline_diff),
            );
        }

        files_col = files_col.child(card);
    }

    let stash_section = render_stash_section(this, proj_idx, t, cx);
    let commit_box = render_commit_box(this, proj_idx, total_count, ticked_count, t, cx);

    col()
        .w_full()
        .gap(px(8.))
        .child(header_bar)
        .child(files_col)
        .child(stash_section)
        .child(commit_box)
}

fn render_stash_section(
    this: &mut Workbench,
    proj_idx: usize,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> gpui::Div {
    let stash_open = this.panes.git.per_project[proj_idx].stash_open;
    let composing = this.panes.git.per_project[proj_idx].stash_composing;
    let inc_untracked = this.panes.git.per_project[proj_idx].stash_include_untracked;
    let expanded_stash = this.panes.git.per_project[proj_idx].expanded_stash;
    let stash_input = this.panes.git.per_project[proj_idx].stash_input.clone();
    let stashes = this.panes.projects[proj_idx].stashes;

    let head = row()
        .w_full()
        .h(px(28.))
        .gap(px(6.))
        .child(
            div()
                .id("git-stash-toggle")
                .flex()
                .items_center()
                .gap(px(6.))
                .h(px(26.))
                .px(px(6.))
                .rounded(px(7.))
                .cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let ui = &mut this.panes.git.per_project[proj_idx];
                    ui.stash_open = !ui.stash_open;
                    cx.notify();
                }))
                .child(crate::ui::chevron(
                    ("git-stash-chev", proj_idx),
                    stash_open,
                    12.,
                    t.c("text-placeholder"),
                    t,
                ))
                .child(icon("Archive02Icon", 13.5, t.c("text-tertiary")))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-secondary"))
                        .child("Stash"),
                )
                .child(
                    div()
                        .px(px(5.))
                        .rounded(px(999.))
                        .bg(t.c("bg-selected"))
                        .font_family(MONO_FONT)
                        .text_size(px(10.5))
                        .text_color(t.c("text-tertiary"))
                        .child(stashes.len().to_string()),
                ),
        )
        .child(div().flex_1())
        .child(
            div()
                .id("git-stash-new")
                .flex()
                .items_center()
                .gap(px(4.))
                .h(px(24.))
                .px(px(7.))
                .rounded(px(6.))
                .cursor_pointer()
                .text_size(px(11.5))
                .text_color(t.c("text-secondary"))
                .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let ui = &mut this.panes.git.per_project[proj_idx];
                    ui.stash_open = true;
                    ui.stash_composing = !ui.stash_composing;
                    cx.notify();
                }))
                .child(icon("ArchiveArrowDownIcon", 13., t.c("text-tertiary")))
                .child(t.tr("Stash", "暂存")),
        );

    let mut sec = col()
        .w_full()
        .pt(px(6.))
        .border_t_1()
        .border_color(t.c("border-subtle"))
        .gap(px(6.))
        .child(head);

    if stash_open {
        if composing {
            sec = sec.child(
                col()
                    .w_full()
                    .p(px(8.))
                    .gap(px(7.))
                    .rounded(px(10.))
                    .bg(t.c("bg-surface"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .when_some(stash_input, |d, inp| {
                        d.child(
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
                                    Input::new(&inp)
                                        .with_size(Size::XSmall)
                                        .appearance(false)
                                        .bordered(false)
                                        .focus_bordered(false)
                                        .text_size(px(12.))
                                        .text_color(t.c("text-primary")),
                                ),
                        )
                    })
                    .child(
                        row()
                            .w_full()
                            .gap(px(6.))
                            .child(
                                checkbox(
                                    "stash-inc-untracked",
                                    if inc_untracked {
                                        CheckState::All
                                    } else {
                                        CheckState::None
                                    },
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let ui = &mut this.panes.git.per_project[proj_idx];
                                    ui.stash_include_untracked = !ui.stash_include_untracked;
                                    cx.notify();
                                })),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-secondary"))
                                    .child(t.tr("Include untracked", "包含未跟踪文件")),
                            )
                            .child(
                                pane_btn(
                                    "stash-cancel",
                                    None,
                                    t.tr("Cancel", "取消"),
                                    false,
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.panes.git.per_project[proj_idx].stash_composing = false;
                                    cx.notify();
                                })),
                            )
                            .child(
                                pane_btn(
                                    "stash-save-btn",
                                    Some("ArchiveArrowDownIcon"),
                                    t.tr("Save stash", "保存暂存"),
                                    true,
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.notice(
                                        this.theme.tr(
                                            "Isolated preview: git stash push requires a connected Git host.",
                                            "隔离预览模式：未连接 Git 主机，不执行真实 git stash。",
                                        ),
                                        cx,
                                    );
                                })),
                            ),
                    ),
            );
        }

        for (s_idx, entry) in stashes.iter().enumerate() {
            let is_exp = expanded_stash == Some(s_idx);
            let age = if t.zh { entry.age_zh } else { entry.age_en };
            let row_id: SharedString = format!("stash-row-{s_idx}").into();
            let apply_id: SharedString = format!("stash-apply-{s_idx}").into();
            let pop_id: SharedString = format!("stash-pop-{s_idx}").into();

            let mut item_card = col()
                .w_full()
                .rounded(px(9.))
                .when(is_exp, |d| {
                    d.bg(t.c("bg-surface"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .overflow_hidden()
                })
                .child(
                    row()
                        .w_full()
                        .px(px(8.))
                        .py(px(6.))
                        .gap(px(6.))
                        .rounded(px(9.))
                        .when(!is_exp, |d| d.hover(|s| s.bg(t.c("bg-hover"))))
                        .child(
                            div()
                                .id(row_id)
                                .flex_1()
                                .min_w(px(0.))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let ui = &mut this.panes.git.per_project[proj_idx];
                                    ui.expanded_stash = if ui.expanded_stash == Some(s_idx) {
                                        None
                                    } else {
                                        Some(s_idx)
                                    };
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.5))
                                        .text_color(t.c("text-primary"))
                                        .child(entry.message),
                                )
                                .child(
                                    row()
                                        .gap(px(5.))
                                        .text_size(px(11.))
                                        .text_color(t.c("text-tertiary"))
                                        .child(
                                            div()
                                                .font_family(MONO_FONT)
                                                .text_color(t.c("text-secondary"))
                                                .child(entry.stash_ref),
                                        )
                                        .child("·")
                                        .child(entry.branch)
                                        .child("·")
                                        .child(age),
                                ),
                        )
                        .child(
                            icon_tool_btn(apply_id, "ArrowTurnBackwardIcon", false, false, t)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.notice(
                                        this.theme.tr(
                                            "Isolated preview: stash apply is disabled while Git host is disconnected.",
                                            "隔离预览模式：未连接 Git 主机，不执行真实 stash apply。",
                                        ),
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            icon_tool_btn(pop_id, "ArchiveArrowUpIcon", false, false, t).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.notice(
                                        this.theme.tr(
                                            "Isolated preview: stash pop is disabled while Git host is disconnected.",
                                            "隔离预览模式：未连接 Git 主机，不执行真实 stash pop。",
                                        ),
                                        cx,
                                    );
                                }),
                            ),
                        ),
                );

            if is_exp {
                let diff = this.panes.git.per_project[proj_idx].render_diff(
                    proj_idx,
                    &format!("stash-diff-{s_idx}"),
                    DiffSource::Stash(entry.stash_ref),
                    entry.hunks,
                    t,
                    cx,
                );
                item_card = item_card.child(
                    div()
                        .w_full()
                        .border_t_1()
                        .border_color(t.c("border-subtle"))
                        .child(diff),
                );
            }

            sec = sec.child(item_card);
        }
    }

    sec
}

fn render_commit_box(
    this: &mut Workbench,
    proj_idx: usize,
    total_files: usize,
    ticked_files: usize,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> gpui::Div {
    let textarea = this.panes.git.per_project[proj_idx].commit_box.clone();
    let msg_non_empty = textarea
        .as_ref()
        .is_some_and(|ta| !ta.read(cx).value().trim().is_empty());

    let ticked_names: Vec<String> = this.panes.projects[proj_idx]
        .files
        .iter()
        .filter(|f| {
            f.change.is_some()
                && !this.panes.git.per_project[proj_idx]
                    .left_out
                    .contains(&f.path)
        })
        .map(|f| file_name(&f.path).to_string())
        .collect();

    let ta_for_draft = textarea.clone();

    col()
        .w_full()
        .mt(px(4.))
        .p(px(10.))
        .gap(px(8.))
        .rounded(px(14.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-default"))
        .child(
            row()
                .items_start()
                .w_full()
                .gap(px(6.))
                .when_some(textarea, |d, ta| {
                    d.child(
                        div().flex_1().min_w(px(0.)).min_h(px(58.)).child(
                            Textarea::new(&ta)
                                .with_size(Size::Small)
                                .appearance(false)
                                .bordered(false)
                                .text_size(px(t.ui))
                                .text_color(t.c("text-primary")),
                        ),
                    )
                })
                .child(
                    icon_tool_btn(
                        "git-draft-commit-msg",
                        "SparklesIcon",
                        false,
                        ticked_files == 0,
                        t,
                    )
                    .on_click(cx.listener(move |_, _, window, cx| {
                        if ticked_names.is_empty() {
                            return;
                        }
                        let summary = format!("feat: update {}", ticked_names.join(", "));
                        if let Some(ref ta) = ta_for_draft {
                            ta.update(cx, |s, cx| s.set_value(summary, window, cx));
                        }
                        cx.notify();
                    })),
                ),
        )
        .child(
            row()
                .w_full()
                .flex_wrap()
                .gap(px(6.))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(90.))
                        .text_size(px(11.5))
                        .text_color(t.c("text-tertiary"))
                        .child(if t.zh {
                            format!("已勾选 {ticked_files} / {total_files} 个文件")
                        } else {
                            format!("{ticked_files} of {total_files} files ticked")
                        }),
                )
                .child(
                    pane_btn(
                        "git-commit-only",
                        None,
                        t.tr("Commit", "提交"),
                        false,
                        ticked_files == 0 || !msg_non_empty,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.notice(
                            this.theme.tr(
                                "Isolated preview: git commit is disabled so repository history is neither altered nor fabricated.",
                                "隔离预览模式：未连接 Git 主机，不执行也不伪造真实提交结果。",
                            ),
                            cx,
                        );
                    })),
                )
                .child(
                    pane_btn(
                        "git-commit-and-push",
                        Some("Upload04Icon"),
                        t.tr("Commit & push", "提交并推送"),
                        true,
                        ticked_files == 0 || !msg_non_empty,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.notice(
                            this.theme.tr(
                                "Isolated preview: commit & push are disabled while Git host IPC is disconnected.",
                                "隔离预览模式：未连接 Git 宿主，不执行提交与推送。",
                            ),
                            cx,
                        );
                    })),
                ),
        )
}

fn render_commits_page(
    this: &mut Workbench,
    proj_idx: usize,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> gpui::Div {
    let commits = this.panes.projects[proj_idx].commits;
    if commits.is_empty() {
        return col()
            .w_full()
            .py(px(32.))
            .items_center()
            .gap(px(6.))
            .child(icon("GitBranchIcon", 20., t.c("text-disabled")))
            .child(
                div()
                    .text_size(px(t.ui))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-secondary"))
                    .child(t.tr("No commits on this branch", "这个分支还没有提交")),
            );
    }

    let ui = &this.panes.git.per_project[proj_idx];

    let local_count = commits.iter().filter(|c| !c.pushed).count();
    let older_count = commits.len().saturating_sub(local_count);

    let mut list = col().w_full().gap(px(6.));

    if local_count > 0 {
        list = list.child(
            row()
                .w_full()
                .h(px(24.))
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-secondary"))
                        .child(t.tr("Not pushed", "未推送")),
                )
                .child(
                    div()
                        .px(px(5.))
                        .rounded(px(999.))
                        .bg(t.c("bg-selected"))
                        .font_family(MONO_FONT)
                        .text_size(px(10.5))
                        .text_color(t.c("text-tertiary"))
                        .child(local_count.to_string()),
                ),
        );
    }

    let mut divider_drawn = false;
    for (c_idx, commit) in commits.iter().enumerate() {
        if commit.pushed && !divider_drawn {
            divider_drawn = true;
            list = list.child(
                row()
                    .w_full()
                    .py(px(4.))
                    .gap(px(8.))
                    .child(div().flex_1().h(px(1.)).bg(t.c("border-subtle")))
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-tertiary"))
                            .child(if t.zh {
                                format!("基线历史 · {older_count}")
                            } else {
                                format!("Baseline history · {older_count}")
                            }),
                    )
                    .child(div().flex_1().h(px(1.)).bg(t.c("border-subtle"))),
            );
        }

        list = list.child(render_commit_card(c_idx, commit, ui, proj_idx, t, cx));
    }

    list
}

fn render_commit_card(
    c_idx: usize,
    commit: &CommitNode,
    ui: &ProjectGitUi,
    proj_idx: usize,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> gpui::Div {
    let expanded = ui.expanded_commit == Some(c_idx);
    let when = if t.zh { commit.time_zh } else { commit.time_en };
    let head_id: SharedString = format!("commit-row-{c_idx}").into();
    let copy_id: SharedString = format!("commit-copy-{c_idx}").into();
    let full_oid = commit.oid.to_string();

    let mut card = col()
        .w_full()
        .rounded(px(10.))
        .when(expanded, |d| {
            d.bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-default"))
                .overflow_hidden()
        })
        .child(
            row()
                .w_full()
                .px(px(8.))
                .py(px(7.))
                .gap(px(8.))
                .rounded(px(10.))
                .when(!expanded, |d| d.hover(|s| s.bg(t.c("bg-hover"))))
                .child(
                    div()
                        .flex_none()
                        .w(px(10.))
                        .h(px(10.))
                        .rounded(px(999.))
                        .when(!commit.pushed, |d| {
                            d.bg(t.c("bg-surface"))
                                .border_2()
                                .border_color(t.c("primary-foreground"))
                        })
                        .when(commit.pushed, |d| d.bg(t.c("text-tertiary"))),
                )
                .child(
                    div()
                        .id(head_id)
                        .flex_1()
                        .min_w(px(0.))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let ui = &mut this.panes.git.per_project[proj_idx];
                            ui.expanded_commit = if ui.expanded_commit == Some(c_idx) {
                                None
                            } else {
                                Some(c_idx)
                            };
                            cx.notify();
                        }))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(t.ui))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-primary"))
                                .child(commit.subject),
                        )
                        .child(
                            row()
                                .gap(px(6.))
                                .text_size(px(11.))
                                .text_color(t.c("text-tertiary"))
                                .child(
                                    div()
                                        .font_family(MONO_FONT)
                                        .text_color(t.c("text-secondary"))
                                        .child(commit.short_oid),
                                )
                                .child("·")
                                .child(commit.author)
                                .child("·")
                                .child(when),
                        ),
                )
                .child(
                    icon_tool_btn(copy_id, "Copy01Icon", false, false, t).on_click(cx.listener(
                        move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(full_oid.clone()));
                            this.notice(this.theme.tr("Copied commit SHA", "已复制提交 SHA"), cx);
                        },
                    )),
                ),
        );

    if expanded {
        let mut detail = col()
            .w_full()
            .px(px(10.))
            .py(px(8.))
            .gap(px(6.))
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .child(
                div()
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .text_color(t.c("text-secondary"))
                    .child(commit.body),
            );

        for (f_idx, cf) in commit.files.iter().enumerate() {
            let file_open = ui.expanded_commit_file == Some((c_idx, f_idx));
            let cf_id: SharedString = format!("commit-file-{c_idx}-{f_idx}").into();
            detail = detail.child(
                crate::ui::test_target(div(), &cf_id)
                    .id(cf_id)
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .w_full()
                    .h(px(28.))
                    .px(px(6.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let ui = &mut this.panes.git.per_project[proj_idx];
                        ui.expanded_commit_file = if ui.expanded_commit_file == Some((c_idx, f_idx))
                        {
                            None
                        } else {
                            Some((c_idx, f_idx))
                        };
                        cx.notify();
                    }))
                    .child(crate::ui::chevron(
                        SharedString::from(format!("git-commit-file-chev:{c_idx}:{f_idx}")),
                        file_open,
                        11.,
                        t.c("text-placeholder"),
                        t,
                    ))
                    .child(change_badge(cf.status, t))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .font_family(MONO_FONT)
                            .text_size(px(11.5))
                            .text_color(t.c("text-primary"))
                            .child(cf.path),
                    )
                    .child(line_counts(cf.insertions, cf.deletions, t)),
            );

            let diff_el = file_open.then(|| {
                let diff = ui.render_diff(
                    proj_idx,
                    &format!("commit-diff-{c_idx}-{f_idx}"),
                    DiffSource::Commit(commit.oid, cf.path),
                    cf.hunks,
                    t,
                    cx,
                );
                div()
                    .w_full()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .overflow_hidden()
                    .child(diff)
                    .into_any_element()
            });
            detail = detail.child(crate::ui::disclosure_enter(
                SharedString::from(format!("git-commit-diff-body:{c_idx}:{f_idx}")),
                file_open,
                t,
                diff_el,
            ));
        }

        card = card.child(detail);
    }

    card
}

fn render_pr_page(
    this: &mut Workbench,
    proj_idx: usize,
    session_ctx: &SessionCtx,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> gpui::Div {
    let branch_name = current_branch_name(&this.panes.projects[proj_idx]);
    let on_chat = session_ctx.on_chat_page;

    col()
        .w_full()
        .p(px(16.))
        .gap(px(10.))
        .rounded(px(12.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-default"))
        .child(
            row()
                .gap(px(8.))
                .child(icon("GitPullRequestIcon", 18., t.c("text-disabled")))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(t.tr(
                            "Pull request status unavailable",
                            "当前未加载拉取请求状态",
                        )),
                ),
        )
        .child(
            div()
                .text_size(px(12.))
                .line_height(px(18.))
                .text_color(t.c("text-tertiary"))
                .child(t.tr(
                    "Isolated preview mode does not connect to GitHub or GitLab, and no CI check or review approval status is fabricated.",
                    "隔离预览模式不连接 GitHub / GitLab 主机，也不伪造任何 CI 检查通过或评审批准状态。",
                )),
        )
        .child(
            row()
                .flex_wrap()
                .gap(px(6.))
                .pt(px(2.))
                .child(
                    pane_btn(
                        "pr-copy-branch",
                        Some("Copy01Icon"),
                        t.tr("Copy branch name", "复制分支名"),
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(branch_name.clone()));
                        this.notice(this.theme.tr("Copied branch name", "已复制分支名"), cx);
                    })),
                )
                .when(!on_chat, |d| {
                    d.child(
                        pane_btn(
                            "pr-back-chat",
                            Some("BubbleChatIcon"),
                            t.tr("Back to session", "回到会话"),
                            false,
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.navigate(Page::Chat, window, cx);
                        })),
                    )
                }),
        )
}

fn render_branch_graph_view(
    this: &mut Workbench,
    proj_idx: usize,
    width: f32,
    height: f32,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let commits = this.panes.projects[proj_idx].commits;
    let ui = &this.panes.git.per_project[proj_idx];
    let selected = ui
        .selected_graph_commit
        .min(commits.len().saturating_sub(1));

    let lane_tokens = [
        "project-icon-blue",
        "project-icon-green",
        "project-icon-purple",
        "project-icon-orange",
    ];

    let head = row()
        .flex_none()
        .w_full()
        .h(px(34.))
        .px(px(10.))
        .gap(px(8.))
        .bg(t.c("bg-app"))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .child(
            pane_btn(
                "graph-back",
                Some("ArrowTurnBackwardIcon"),
                t.tr("Back to Git", "返回 Git"),
                false,
                false,
                t,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.panes.git.per_project[proj_idx].show_branch_graph = false;
                cx.notify();
            })),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .truncate()
                .text_size(px(12.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("text-primary"))
                .child(t.tr("Branch graph", "分支提交图")),
        )
        .child(isolation_badge(t));

    let mut graph_rows = col().w_full().py(px(4.));
    for (idx, commit) in commits.iter().enumerate() {
        let chosen = idx == selected;
        let when = if t.zh { commit.time_zh } else { commit.time_en };
        let row_id: SharedString = format!("graph-commit-{idx}").into();

        let mut lanes_box = row()
            .flex_none()
            .w(px(38.))
            .h(px(36.))
            .gap(px(6.))
            .pl(px(4.));
        for lane_i in 0..2 {
            let active = commit.active_lanes.contains(&lane_i);
            let is_node = commit.lane == lane_i;
            let color = t.c(lane_tokens[lane_i % lane_tokens.len()]);
            lanes_box = lanes_box.child(
                div()
                    .relative()
                    .w(px(12.))
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(active, |d| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(0.))
                                .bottom(px(0.))
                                .w(px(2.))
                                .bg(color.opacity(0.55)),
                        )
                    })
                    .when(is_node, |d| {
                        d.child(
                            div()
                                .w(px(9.))
                                .h(px(9.))
                                .rounded(px(999.))
                                .bg(color)
                                .border_2()
                                .border_color(t.c("bg-app")),
                        )
                    }),
            );
        }

        graph_rows = graph_rows.child(
            div()
                .id(row_id)
                .flex()
                .items_center()
                .gap(px(6.))
                .w_full()
                .h(px(36.))
                .px(px(8.))
                .cursor_pointer()
                .when(chosen, |d| d.bg(t.c("bg-selected")))
                .when(!chosen, |d| d.hover(|s| s.bg(t.c("bg-hover"))))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.panes.git.per_project[proj_idx].selected_graph_commit = idx;
                    cx.notify();
                }))
                .child(lanes_box)
                .children(commit.refs.iter().take(2).map(|r| {
                    let is_head = r.starts_with("HEAD");
                    div()
                        .flex_none()
                        .px(px(5.))
                        .py(px(1.))
                        .rounded(px(5.))
                        .bg(if is_head {
                            t.c("primary-from")
                        } else {
                            t.c("bg-subtle")
                        })
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .font_family(MONO_FONT)
                        .text_size(px(10.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if is_head {
                            t.c("primary-foreground")
                        } else {
                            t.c("text-secondary")
                        })
                        .child(*r)
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .text_size(px(12.5))
                        .font_weight(if chosen {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(t.c("text-primary"))
                        .child(commit.subject),
                )
                .child(
                    row()
                        .flex_none()
                        .w(px(20.))
                        .h(px(20.))
                        .justify_center()
                        .rounded(px(999.))
                        .bg(t.c("bg-subtle"))
                        .text_size(px(9.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-secondary"))
                        .child(commit.initials),
                )
                .child(
                    div()
                        .flex_none()
                        .font_family(MONO_FONT)
                        .text_size(px(11.))
                        .text_color(t.c("text-tertiary"))
                        .child(commit.short_oid),
                )
                .when(width >= 420.0, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(t.c("text-tertiary"))
                            .child(when),
                    )
                }),
        );
    }

    let picked = &commits[selected];
    let mut inspector = col()
        .w_full()
        .p(px(12.))
        .gap(px(8.))
        .bg(t.c("bg-surface"))
        .border_t_1()
        .border_color(t.c("border-subtle"))
        .child(
            row()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-primary"))
                        .child(picked.subject),
                )
                .child(
                    div()
                        .font_family(MONO_FONT)
                        .text_size(px(11.))
                        .text_color(t.c("text-tertiary"))
                        .child(picked.short_oid),
                ),
        )
        .child(
            div()
                .text_size(px(12.))
                .line_height(px(18.))
                .text_color(t.c("text-secondary"))
                .child(picked.body),
        );

    for (f_i, cf) in picked.files.iter().enumerate() {
        inspector = inspector
            .child(
                row()
                    .gap(px(6.))
                    .pt(px(2.))
                    .child(change_badge(cf.status, t))
                    .child(
                        div()
                            .flex_1()
                            .font_family(MONO_FONT)
                            .text_size(px(11.5))
                            .text_color(t.c("text-primary"))
                            .child(cf.path),
                    )
                    .child(line_counts(cf.insertions, cf.deletions, t)),
            )
            .child(
                div()
                    .w_full()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .overflow_hidden()
                    .child(ui.render_diff(
                        proj_idx,
                        &format!("graph-diff-{selected}-{f_i}"),
                        DiffSource::Graph(picked.oid, cf.path),
                        cf.hunks,
                        t,
                        cx,
                    )),
            );
    }

    col()
        .w(px(width))
        .h(px(height))
        .bg(t.c("bg-app"))
        .overflow_hidden()
        .child(head)
        .child(
            div()
                .id(("graph-scroll", proj_idx))
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .overflow_y_scrollbar()
                .child(col().w_full().child(graph_rows).child(inspector)),
        )
        .into_any_element()
}

fn current_branch_name(project: &ProjectData) -> String {
    project
        .branches
        .get(project.active_branch)
        .or_else(|| project.branches.first())
        .map(|b| b.name.clone())
        .unwrap_or_else(|| "main".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commit_folding_and_context_are_independent_of_other_views_and_revisions() {
        let project = ProjectData::seed("habit-tracker", true);
        let mut ui = GitPaneState::build_project_ui(&project);
        let commit = &project.commits[0];
        let file = &commit.files[0];
        assert!(!file.hunks[0].hidden_context.is_empty());
        let key = DiffSource::Commit(commit.oid, file.path).key();
        ui.toggle_context(&key, 0);
        ui.toggle_hunk(&key, 0);
        ui.diff_layout = DiffLayout::Split;
        assert!(ui.expanded_contexts[&*key].contains(&0));
        assert!(ui.folded_hunks[&*key].contains(&0));
        for other in [
            DiffSource::WorkingTree(file.path),
            DiffSource::Graph(commit.oid, file.path),
            DiffSource::Commit(project.commits[1].oid, file.path),
            DiffSource::Commit(commit.oid, commit.files[1].path),
        ] {
            let other_key = other.key();
            assert!(!ui.expanded_contexts.contains_key(&*other_key));
            assert!(!ui.folded_hunks.contains_key(&*other_key));
        }
        ui.toggle_hunk(&key, 0);
        assert!(!ui.folded_hunks[&*key].contains(&0));
        assert!(ui.expanded_contexts[&*key].contains(&0));
        ui.toggle_context(&key, 0);
        assert!(!ui.expanded_contexts[&*key].contains(&0));
    }

    #[test]
    fn identical_stash_refs_are_scoped_to_their_project_and_reset_on_rebind() {
        let notes = ProjectData::seed("notes-api", true);
        let habit = ProjectData::seed("habit-tracker", true);
        assert!(!notes.stashes[0].hunks[0].hidden_context.is_empty());
        assert_eq!(notes.stashes[0].stash_ref, habit.stashes[0].stash_ref);
        let key = DiffSource::Stash(notes.stashes[0].stash_ref).key();
        let mut git = GitPaneState::default();
        git.push_project(&notes);
        git.push_project(&habit);
        git.per_project[0].toggle_context(&key, 0);
        git.per_project[0].toggle_hunk(&key, 0);
        assert!(git.per_project[0].expanded_contexts[&*key].contains(&0));
        assert!(git.per_project[0].folded_hunks[&*key].contains(&0));
        assert!(git.per_project[1].expanded_contexts.is_empty());
        assert!(git.per_project[1].folded_hunks.is_empty());
        git.reset_project(0, &notes);
        assert!(git.per_project[0].expanded_contexts.is_empty());
        assert!(git.per_project[0].folded_hunks.is_empty());
    }
}
