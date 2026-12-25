//! Dedicated live Diff preview pane backed by `git_live::State`'s
//! session- and workspace-bound `DiffPreview`.
use super::{
    MONO_FONT, badge, empty, hint, icon_tool_btn, line_counts, pane_btn, render_diff_row,
    worktree_info_btn, worktree_unavailable,
};
use crate::{
    Workbench,
    git_live::{
        Change, Diff, DiffPreview, DiffPreviewResolution, Repo, Request, Snapshot, State,
        SubRepoSnapshot, subrepo_file_in_workspace, workspace_relative_from_repo_path,
    },
    ui::{Theme, col, icon, row},
};
use gpui::{
    AnyElement, ClipboardItem, Context, Div, FontWeight, ListHorizontalSizingBehavior,
    SharedString, Window, div, prelude::*, px, uniform_list,
};
use gpui_component::tooltip::Tooltip;
use std::ops::Range;

#[derive(Debug, PartialEq, Eq)]
struct HeaderMeta {
    status: Option<Change>,
    display_path: String,
    copy_path: String,
    counts: Option<(usize, usize)>,
    open_file_path: Option<String>,
}

fn header_meta(
    preview: &DiffPreview,
    workspace: &str,
    repo: Option<&Repo>,
    version: u32,
) -> HeaderMeta {
    let resolved = preview.resolved_version == version && version != 0;
    if resolved
        && let DiffPreviewResolution::Matched {
            repo_path,
            old_path,
            status,
            insertions,
            deletions,
        } = &preview.resolution
    {
        let display_path = old_path
            .as_ref()
            .map_or_else(|| repo_path.clone(), |old| format!("{old} → {repo_path}"));
        let open_file_path = if *status == Change::Deleted {
            None
        } else if preview.subrepo_handle.is_some() {
            subrepo_file_in_workspace(preview.subrepo_location.as_deref(), repo_path)
        } else {
            let prefix = repo.and_then(|r| r.workspace_prefix.as_deref());
            workspace_relative_from_repo_path(workspace, prefix, repo_path).map(str::to_owned)
        };
        return HeaderMeta {
            status: Some(*status),
            display_path,
            copy_path: repo_path.clone(),
            counts: insertions.zip(*deletions),
            open_file_path,
        };
    }
    let fallback_open = if preview.subrepo_handle.is_some() {
        preview
            .subrepo_target_path
            .as_deref()
            .and_then(|p| subrepo_file_in_workspace(preview.subrepo_location.as_deref(), p))
    } else {
        Some(preview.workspace_path.clone())
    };
    let path = preview
        .subrepo_target_path
        .as_deref()
        .unwrap_or(&preview.workspace_path);
    HeaderMeta {
        status: None,
        display_path: path.to_owned(),
        copy_path: path.to_owned(),
        counts: None,
        open_file_path: fallback_open,
    }
}

impl Workbench {
    pub(crate) fn render_live_diff_pane(
        &mut self,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let root = col()
            .w(px(width))
            .h(px(height))
            .bg(t.c("bg-app"))
            .text_color(t.c("text-primary"))
            .text_size(px(t.ui))
            .overflow_hidden();

        self.ensure_git_pane(window, cx);
        let state = &self.live_git;
        let session = self.sessions.get(self.active);
        let workspace_folder = session.and_then(|s| s.workspace_folder());
        let worktree = session.and_then(|s| s.worktree.as_ref());
        let has_worktree =
            this_has_worktree(self.services_ready(), self.is_remote_workspace(), worktree);

        if !self.services_ready() {
            let error = self.live.as_ref().and_then(|l| l.error.as_deref());
            let msg = crate::host::live::label(error.unwrap_or("connecting"), t);
            return root
                .child(empty(msg, error.is_some(), false, t, cx))
                .into_any_element();
        }

        let Some(workspace) = workspace_folder else {
            let body = if let Some(wt) = worktree {
                worktree_unavailable(wt.state.as_str(), has_worktree, t, cx)
            } else {
                empty(
                    t.tr("Choose a project to start.", "请选择一个本地项目。"),
                    false,
                    false,
                    t,
                    cx,
                )
            };
            return root.child(body).into_any_element();
        };

        let Some(preview) = state
            .diff_preview
            .as_ref()
            .filter(|_| state.matches_target(self.active, workspace))
        else {
            return root
                .child(
                    centered_notice(
                        "GitBranchIcon",
                        false,
                        t.tr("No file diff selected", "尚未选择文件差异"),
                        t.tr(
                            "Select a changed file from the conversation or open Git to inspect working tree diffs.",
                            "从会话改动中选择文件，或打开 Git 面板查看工作区差异。",
                        ),
                        t,
                    )
                    .child(open_git_btn("live-diff-empty-open-git", t, cx)),
                )
                .into_any_element();
        };

        if let Some(dialog) = &state.dialog {
            return root
                .child(super::render_dialog(state, dialog, t, cx))
                .into_any_element();
        }

        let header = render_header(state, workspace, preview, width, t, cx);
        let encoding_picker = preview
            .diff_encoding
            .as_ref()
            .filter(|_| state.preview_encoding_menu_open)
            .map(|enc| super::render_encoding_picker("live-diff-enc", enc, true, t, cx));
        let body = render_body(state, preview, has_worktree, t, cx);
        root.child(header)
            .when_some(encoding_picker, |d, picker| d.child(picker))
            .child(body)
            .into_any_element()
    }
}

fn this_has_worktree(
    services_ready: bool,
    remote_workspace: bool,
    worktree: Option<&crate::composer::worktree::SessionWorktree>,
) -> bool {
    services_ready
        && !remote_workspace
        && worktree.is_some_and(|wt| !wt.path.is_empty() && !wt.branch.is_empty())
}

fn render_header(
    state: &State,
    workspace: &str,
    preview: &DiffPreview,
    width: f32,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let meta = header_meta(preview, workspace, state.repo(), state.version);
    let writing = state.writing();
    let discard_target = (preview.resolved_version == state.version
        && state.version != 0
        && !writing
        && state.active_repo_view().is_some_and(|r| !r.blocked()))
    .then(|| match &preview.resolution {
        DiffPreviewResolution::Matched {
            repo_path, status, ..
        } if *status != Change::Conflicted => Some((repo_path.clone(), *status)),
        _ => None,
    })
    .flatten();
    let is_subrepo_preview = preview.subrepo_handle.is_some();
    let copy_path = meta.copy_path;
    let copy_tip: SharedString = format!(
        "{} · {}",
        meta.display_path,
        t.tr("Click to copy path", "点击复制路径")
    )
    .into();
    let path_btn = row()
        .id("live-diff-copy-path")
        .min_w_0()
        .h(px(24.))
        .px(px(6.))
        .gap(px(6.))
        .rounded(px(6.))
        .overflow_hidden()
        .cursor_pointer()
        .text_color(t.c("text-secondary"))
        .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
        .tooltip(move |window, cx| Tooltip::new(copy_tip.clone()).build(window, cx))
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(copy_path.clone()));
            this.notice(this.theme.tr("Path copied", "已复制路径"), cx);
        }))
        .when_some(meta.status, |d, status| d.child(badge(status, t)))
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_family(MONO_FONT)
                .text_size(px(11.5))
                .child(meta.display_path),
        );

    let git_btn: AnyElement = if width >= 340. {
        pane_btn(
            "live-diff-open-git",
            Some("GitBranchIcon"),
            if width >= 430. {
                t.tr("Back to Git", "返回 Git")
            } else {
                t.tr("Git", "Git")
            },
            false,
            false,
            t,
        )
        .on_click(cx.listener(|this, _, window, cx| {
            this.open_git_from_live_diff(window, cx);
        }))
        .into_any_element()
    } else {
        icon_tool_btn("live-diff-open-git", "GitBranchIcon", false, false, t)
            .tooltip(move |window, cx| {
                Tooltip::new(t.tr("Open in Git", "在 Git 中查看")).build(window, cx)
            })
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_git_from_live_diff(window, cx);
            }))
            .into_any_element()
    };

    row()
        .w_full()
        .flex_none()
        .h(px(34.))
        .px(px(10.))
        .gap(px(6.))
        .bg(t.c("bg-app"))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .child(path_btn)
        .child(div().flex_1())
        .when_some(
            meta.counts.filter(|_| width >= 300.),
            |d, (added, deleted)| d.child(line_counts(added, deleted, t)),
        )
        .when(matches!(preview.diff, Some(Diff::Text { .. })), |d| {
            let split_mode = state.diff_split_mode;
            d.child(
                icon_tool_btn("live-diff-prev-change", "ArrowUp01Icon", false, false, t)
                    .tooltip(move |window, cx| {
                        Tooltip::new(t.tr("Previous change", "上一处改动")).build(window, cx)
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_git.step_diff_change(-1);
                        cx.notify();
                    })),
            )
            .child(
                icon_tool_btn("live-diff-next-change", "ArrowDown01Icon", false, false, t)
                    .tooltip(move |window, cx| {
                        Tooltip::new(t.tr("Next change", "下一处改动")).build(window, cx)
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_git.step_diff_change(1);
                        cx.notify();
                    })),
            )
            .child(
                icon_tool_btn(
                    "live-diff-split-toggle",
                    "Layout2ColumnIcon",
                    split_mode,
                    false,
                    t,
                )
                .tooltip(move |window, cx| {
                    let label = if split_mode {
                        t.tr("Switch to unified diff", "切换为合并差异")
                    } else {
                        t.tr("Switch to side-by-side diff", "切换为左右分栏差异")
                    };
                    Tooltip::new(label).build(window, cx)
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.live_git.toggle_diff_split_mode();
                    cx.notify();
                })),
            )
        })
        .when_some(preview.diff_encoding.as_ref(), |d, enc| {
            let label = enc
                .active_label()
                .unwrap_or_else(|| t.tr("Encoding", "编码").to_owned());
            d.child(
                pane_btn(
                    "live-diff-encoding",
                    Some("TextFontIcon"),
                    if width >= 380. { label } else { String::new() },
                    state.preview_encoding_menu_open,
                    writing,
                    t,
                )
                .tooltip(move |window, cx| {
                    Tooltip::new(t.tr("File encoding", "文件编码")).build(window, cx)
                })
                .when(!writing, |b| {
                    b.on_click(cx.listener(|this, _, _, cx| {
                        this.live_git.toggle_preview_encoding_menu();
                        cx.notify();
                    }))
                }),
            )
        })
        .child(
            icon_tool_btn("live-diff-refresh", "RefreshIcon", false, writing, t)
                .tooltip(move |window, cx| Tooltip::new(t.tr("Refresh", "刷新")).build(window, cx))
                .when(!writing, |d| {
                    d.on_click(cx.listener(move |this, _, _, cx| {
                        if is_subrepo_preview {
                            this.live_git.refresh_subrepo();
                        } else {
                            this.live_git.refresh();
                        }
                        cx.notify();
                    }))
                }),
        )
        .when_some(discard_target, |d, (repo_path, status)| {
            d.child(
                icon_tool_btn(
                    "live-diff-discard-file",
                    "ArrowTurnBackwardIcon",
                    false,
                    false,
                    t,
                )
                .tooltip(move |window, cx| {
                    Tooltip::new(t.tr("Discard changes", "还原此文件更改")).build(window, cx)
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.live_git.review_discard_path(&repo_path, status);
                    cx.notify();
                })),
            )
        })
        .when_some(meta.open_file_path, |d, open_path| {
            d.child(
                icon_tool_btn("live-diff-open-file", "FolderOpenIcon", false, false, t)
                    .tooltip(move |window, cx| {
                        Tooltip::new(t.tr("Open file", "打开文件")).build(window, cx)
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_live_file(&open_path, true, cx);
                    })),
            )
        })
        .child(git_btn)
}

fn render_body(
    state: &State,
    preview: &DiffPreview,
    has_worktree: bool,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    if state.writing() {
        return empty(
            t.tr(
                "Waiting for Git operation to finish…",
                "等待当前 Git 操作完成…",
            ),
            false,
            false,
            t,
            cx,
        )
        .when(has_worktree, |d| d.child(worktree_info_btn(t, cx)));
    }
    if let Some(handle) = preview.subrepo_handle.as_deref() {
        let sub = state.active_subrepo.as_ref().filter(|s| s.handle == handle);
        return match sub.and_then(|s| s.status.as_ref()) {
            None if state.failure == Some(Request::SubrepoStatus) => empty(
                t.tr("Could not load Git status.", "无法读取 Git 状态。"),
                true,
                true,
                t,
                cx,
            )
            .when(has_worktree, |d| d.child(worktree_info_btn(t, cx))),
            None => loading_skeleton(t.tr("Loading Git status…", "正在读取 Git 状态…"), t),
            Some(SubRepoSnapshot::Stale) => empty(
                t.tr("Couldn’t refresh Git status.", "无法刷新 Git 状态。"),
                true,
                true,
                t,
                cx,
            )
            .when(has_worktree, |d| d.child(worktree_info_btn(t, cx))),
            Some(SubRepoSnapshot::Empty) => centered_notice(
                "GitBranchIcon",
                false,
                t.tr("Not a Git repository", "不是 Git 仓库"),
                t.tr(
                    "This repository folder is not available as a Git repository.",
                    "该子仓库目录当前不是可用的 Git 仓库。",
                ),
                t,
            )
            .child(open_git_btn("live-diff-subrepo-empty-git", t, cx)),
            Some(SubRepoSnapshot::Repo(_)) => {
                if preview.resolved_version != state.version {
                    return loading_skeleton(t.tr("Loading diff…", "正在加载差异…"), t);
                }
                match &preview.resolution {
                    DiffPreviewResolution::Pending => {
                        loading_skeleton(t.tr("Loading diff…", "正在加载差异…"), t)
                    }
                    DiffPreviewResolution::NotGitRepo => centered_notice(
                        "GitBranchIcon",
                        false,
                        t.tr("Not a Git repository", "不是 Git 仓库"),
                        t.tr(
                            "This repository folder is not available as a Git repository.",
                            "该子仓库目录当前不是可用的 Git 仓库。",
                        ),
                        t,
                    )
                    .child(open_git_btn("live-diff-subrepo-not-repo-git", t, cx)),
                    DiffPreviewResolution::NotInWorkingTree => centered_notice(
                        "FileNotFoundIcon",
                        false,
                        t.tr("No working tree changes", "工作区没有未提交改动"),
                        t.tr(
                            "This file currently matches HEAD or is no longer modified in the working tree.",
                            "该文件当前与 HEAD 一致，或已不在工作区更改列表中。",
                        ),
                        t,
                    )
                    .child(open_git_btn("live-diff-subrepo-missing-git", t, cx)),
                    DiffPreviewResolution::Matched { status, .. } => {
                        render_matched_diff(state, preview, *status, t, cx)
                    }
                }
            }
        };
    }
    match &state.status {
        None if state.failure == Some(Request::Status) => empty(
            t.tr("Could not load Git status.", "无法读取 Git 状态。"),
            true,
            true,
            t,
            cx,
        )
        .when(has_worktree, |d| d.child(worktree_info_btn(t, cx))),
        None => loading_skeleton(t.tr("Loading Git status…", "正在读取 Git 状态…"), t),
        Some(Snapshot::Stale) => empty(
            t.tr("Couldn’t refresh Git status.", "无法刷新 Git 状态。"),
            true,
            true,
            t,
            cx,
        )
        .when(has_worktree, |d| d.child(worktree_info_btn(t, cx))),
        Some(Snapshot::Empty) => centered_notice(
            "GitBranchIcon",
            false,
            t.tr("Not a Git repository", "不是 Git 仓库"),
            t.tr(
                "This workspace folder is not a Git repository.",
                "当前工作区目录不是 Git 仓库。",
            ),
            t,
        )
        .child(
            row()
                .gap(px(6.))
                .child(refresh_btn("live-diff-empty-refresh", t, cx))
                .child(open_git_btn("live-diff-not-repo-git", t, cx)),
        )
        .when(has_worktree, |d| d.child(worktree_info_btn(t, cx))),
        Some(Snapshot::Repo(_)) => {
            if preview.resolved_version != state.version {
                return loading_skeleton(t.tr("Loading diff…", "正在加载差异…"), t);
            }
            match &preview.resolution {
                DiffPreviewResolution::Pending => {
                    loading_skeleton(t.tr("Loading diff…", "正在加载差异…"), t)
                }
                DiffPreviewResolution::NotGitRepo => centered_notice(
                    "GitBranchIcon",
                    false,
                    t.tr("Not a Git repository", "不是 Git 仓库"),
                    t.tr(
                        "This workspace folder is not a Git repository.",
                        "当前工作区目录不是 Git 仓库。",
                    ),
                    t,
                )
                .child(
                    row()
                        .gap(px(6.))
                        .child(refresh_btn("live-diff-repo-refresh", t, cx))
                        .child(open_git_btn("live-diff-repo-git", t, cx)),
                ),
                DiffPreviewResolution::NotInWorkingTree => centered_notice(
                    "FileNotFoundIcon",
                    false,
                    t.tr("No working tree changes", "工作区没有未提交改动"),
                    t.tr(
                        "This file currently matches HEAD or is no longer modified in the working tree.",
                        "该文件当前与 HEAD 一致，或已不在工作区更改列表中。",
                    ),
                    t,
                )
                .child(
                    row()
                        .gap(px(6.))
                        .child(refresh_btn("live-diff-missing-refresh", t, cx))
                        .child(open_git_btn("live-diff-missing-git", t, cx)),
                ),
                DiffPreviewResolution::Matched { status, .. } => {
                    render_matched_diff(state, preview, *status, t, cx)
                }
            }
        }
    }
}

fn render_matched_diff(
    state: &State,
    preview: &DiffPreview,
    status: Change,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let mut container = col().flex_1().min_h_0().w_full().overflow_hidden();
    if status == Change::Conflicted {
        container = container.child(
            row()
                .w_full()
                .flex_none()
                .px(px(10.))
                .py(px(6.))
                .gap(px(6.))
                .bg(t.c("bg-subtle"))
                .border_b_1()
                .border_color(t.c("border-subtle"))
                .child(icon("Alert02Icon", 13., t.c("danger")))
                .child(
                    hint(
                        t.tr(
                            "This file has merge conflicts. Open Git to review repository state.",
                            "此文件存在合并冲突，请打开 Git 面板查看仓库状态。",
                        ),
                        t,
                    )
                    .text_color(t.c("danger")),
                ),
        );
    }
    let content = match (&preview.diff, preview.diff_failed) {
        (None, true) => centered_notice(
            "Alert02Icon",
            true,
            t.tr("Could not load diff.", "差异加载失败。"),
            t.tr(
                "Git could not read the working tree diff for this file.",
                "无法读取该文件的工作区差异。",
            ),
            t,
        )
        .child(
            row()
                .gap(px(6.))
                .child(
                    pane_btn(
                        "live-diff-retry",
                        Some("RefreshIcon"),
                        t.tr("Retry", "重试"),
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_git.retry_diff_preview();
                        cx.notify();
                    })),
                )
                .child(open_git_btn("live-diff-failed-git", t, cx)),
        ),
        (None, false) => loading_skeleton(t.tr("Loading diff…", "正在加载差异…"), t),
        (Some(Diff::Binary), _) => centered_notice(
            "FileNotFoundIcon",
            false,
            t.tr("Binary file", "二进制文件"),
            t.tr(
                "A binary file's change is not shown.",
                "不显示二进制文件的更改。",
            ),
            t,
        ),
        (Some(Diff::Large), _) => centered_notice(
            "FileNotFoundIcon",
            false,
            t.tr("Too large to preview", "改动过大，无法预览"),
            t.tr(
                "This file's change exceeds the inline diff preview limit.",
                "此文件的改动超过差异预览大小限制。",
            ),
            t,
        ),
        (Some(Diff::Renamed), _) => centered_notice(
            "GitBranchIcon",
            false,
            t.tr(
                "Renamed with no content changes",
                "文件已重命名，内容无变化",
            ),
            t.tr(
                "Only the file path changed; both sides have identical content.",
                "仅文件路径发生变化，两侧内容完全相同。",
            ),
            t,
        ),
        (Some(Diff::EmptyAdded), _) => centered_notice(
            "File01Icon",
            false,
            t.tr("Empty file added", "已新增空文件"),
            t.tr(
                "This newly added file has no lines to display.",
                "此新增文件没有可显示的行。",
            ),
            t,
        ),
        (Some(Diff::EmptyDeleted), _) => centered_notice(
            "File01Icon",
            false,
            t.tr("Empty file deleted", "已删除空文件"),
            t.tr(
                "This deleted file had no lines to display.",
                "此已删除文件原本没有内容行。",
            ),
            t,
        ),
        (Some(Diff::Same), _) => centered_notice(
            "File01Icon",
            false,
            t.tr("No text difference to show", "没有可显示的文本差异"),
            t.tr(
                "Both sides of this file have the same text.",
                "此文件两侧的文本内容相同。",
            ),
            t,
        ),
        (Some(Diff::Masked), _) => centered_notice(
            "Alert02Icon",
            false,
            t.tr("Sensitive content hidden", "已隐藏敏感内容"),
            t.tr(
                "Potential secrets in this file are hidden from diff preview.",
                "为保护敏感信息，此文件的差异内容已隐藏。",
            ),
            t,
        ),
        (
            Some(Diff::Text {
                rows,
                truncated,
                masked,
            }),
            _,
        ) => {
            let revision = preview.revision;
            let split_mode = state.diff_split_mode;
            let lines = if split_mode {
                let paired_count = crate::git_live::build_split_diff_rows(rows).len();
                uniform_list(
                    ("git-live-preview-diff-split", revision as usize),
                    paired_count,
                    cx.processor(move |this, range: Range<usize>, _, _| {
                        let Some(Diff::Text { rows, .. }) = this
                            .live_git
                            .diff_preview
                            .as_ref()
                            .filter(|p| p.revision == revision)
                            .and_then(|p| p.diff.as_ref())
                        else {
                            return Vec::new();
                        };
                        let paired = crate::git_live::build_split_diff_rows(rows);
                        range
                            .filter_map(|i| paired.get(i))
                            .map(|pair| render_split_diff_row(pair, t))
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&state.diff_preview_scroll)
                .flex_1()
                .min_h_0()
                .w_full()
                .min_w_0()
                .bg(t.c("bg-code-block"))
                .font_family(MONO_FONT)
                .text_size(px(11.5))
                .line_height(px(21.))
                .whitespace_nowrap()
            } else {
                let widest = rows
                    .iter()
                    .enumerate()
                    .max_by_key(|(_, r)| r.2.len())
                    .map(|(i, _)| i);
                uniform_list(
                    ("git-live-preview-diff", revision as usize),
                    rows.len(),
                    cx.processor(move |this, range: Range<usize>, _, _| {
                        let Some(Diff::Text { rows, .. }) = this
                            .live_git
                            .diff_preview
                            .as_ref()
                            .filter(|p| p.revision == revision)
                            .and_then(|p| p.diff.as_ref())
                        else {
                            return Vec::new();
                        };
                        range
                            .filter_map(|i| rows.get(i))
                            .map(|(a, b, line)| render_diff_row(*a, *b, line, t))
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&state.diff_preview_scroll)
                .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                .with_width_from_item(widest)
                .flex_1()
                .min_h_0()
                .w_full()
                .min_w_0()
                .bg(t.c("bg-code-block"))
                .font_family(MONO_FONT)
                .text_size(px(11.5))
                .line_height(px(21.))
                .whitespace_nowrap()
            };

            col()
                .flex_1()
                .min_h_0()
                .w_full()
                .bg(t.c("bg-code-block"))
                .child(lines)
                .when(*masked || *truncated, |d| {
                    let mut bar = row()
                        .w_full()
                        .flex_none()
                        .px(px(10.))
                        .py(px(6.))
                        .gap(px(10.))
                        .bg(t.c("bg-app"))
                        .border_t_1()
                        .border_color(t.c("border-subtle"));
                    if *masked {
                        bar = bar.child(hint(
                            t.tr("Sensitive content hidden.", "已隐藏敏感内容。"),
                            t,
                        ));
                    }
                    if *truncated {
                        bar =
                            bar.child(hint(t.tr("Diff preview truncated.", "仅显示部分差异。"), t));
                    }
                    d.child(bar)
                })
        }
    };
    container.child(content)
}

fn render_split_diff_row(pair: &crate::git_live::SplitDiffRow<'_>, t: Theme) -> Div {
    if pair.marker.is_some() {
        return row()
            .w_full()
            .px(px(10.))
            .bg(t.c("diff-separator-bg"))
            .text_color(t.c("text-tertiary"))
            .child(t.tr("No newline at end of file", "文件末尾没有换行符"));
    }
    let left_changed = pair.paired_edit || (pair.left.is_some() && pair.right.is_none());
    let right_changed = pair.paired_edit || (pair.right.is_some() && pair.left.is_none());
    let left_bg = if pair.paired_edit {
        t.c("diff-mod")
    } else if left_changed {
        t.c("diff-del")
    } else {
        t.c("bg-code-block")
    };
    let right_bg = if pair.paired_edit {
        t.c("diff-mod")
    } else if right_changed {
        t.c("diff-add")
    } else {
        t.c("bg-code-block")
    };
    let side = |cell: Option<(usize, &str)>, sign: &'static str, ink: &'static str, bg| {
        let (ln_text, text) = match cell {
            Some((ln, line)) => (ln.to_string(), line.to_owned()),
            None => (String::new(), String::new()),
        };
        row()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .px(px(6.))
            .gap(px(6.))
            .bg(bg)
            .child(
                div()
                    .w(px(34.))
                    .flex_none()
                    .text_right()
                    .text_color(t.c("diff-gutter-fg"))
                    .child(ln_text),
            )
            .child(
                div()
                    .w(px(10.))
                    .flex_none()
                    .text_color(t.c(ink))
                    .child(sign),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(t.c("text-primary"))
                    .child(text),
            )
    };
    row()
        .w_full()
        .min_w_0()
        .child(
            side(
                pair.left,
                if left_changed { "−" } else { " " },
                if pair.paired_edit {
                    "diff-mod-accent"
                } else if left_changed {
                    "code-danger"
                } else {
                    "text-tertiary"
                },
                left_bg,
            )
            .border_r_1()
            .border_color(t.c("border-subtle")),
        )
        .child(side(
            pair.right,
            if right_changed { "+" } else { " " },
            if pair.paired_edit {
                "diff-mod-accent"
            } else if right_changed {
                "code-success"
            } else {
                "text-tertiary"
            },
            right_bg,
        ))
}

fn loading_skeleton(label: &'static str, t: Theme) -> Div {
    col()
        .flex_1()
        .min_h_0()
        .w_full()
        .p(px(16.))
        .gap(px(10.))
        .child(hint(label, t))
        .children([0.44, 0.65, 0.75, 0.48, 0.68, 0.37].map(|w| {
            div()
                .h(px(9.))
                .w(gpui::relative(w))
                .rounded(px(3.))
                .bg(t.c("border-subtle"))
        }))
}

fn centered_notice(
    icon_name: &'static str,
    danger: bool,
    title: &'static str,
    detail: &'static str,
    t: Theme,
) -> Div {
    col()
        .flex_1()
        .min_h_0()
        .w_full()
        .items_center()
        .justify_center()
        .text_center()
        .gap(px(6.))
        .p(px(24.))
        .child(icon(
            icon_name,
            20.,
            t.c(if danger { "danger" } else { "text-disabled" }),
        ))
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_size(px(12.5))
                .text_color(t.c("text-primary"))
                .child(title),
        )
        .child(
            div()
                .max_w(px(280.))
                .text_color(t.c("text-tertiary"))
                .line_height(px(18.))
                .text_size(px(11.5))
                .child(detail),
        )
}

fn refresh_btn(id: &'static str, t: Theme, cx: &Context<Workbench>) -> gpui::Stateful<Div> {
    pane_btn(
        id,
        Some("RefreshIcon"),
        t.tr("Refresh", "刷新"),
        false,
        false,
        t,
    )
    .on_click(cx.listener(|this, _, _, cx| {
        this.live_git.refresh();
        cx.notify();
    }))
}

fn open_git_btn(id: &'static str, t: Theme, cx: &Context<Workbench>) -> gpui::Stateful<Div> {
    pane_btn(
        id,
        Some("GitBranchIcon"),
        t.tr("Open Git", "打开 Git"),
        false,
        false,
        t,
    )
    .on_click(cx.listener(|this, _, window, cx| {
        this.open_git_from_live_diff(window, cx);
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_repo(prefix: Option<&str>) -> Repo {
        Repo {
            workspace_prefix: prefix.map(str::to_owned),
            branch: Some("main".into()),
            oid: Some("abc".into()),
            detached: false,
            upstream: None,
            remote: None,
            push: None,
            operation: None,
            conflicts: 0,
            tracked: 1,
            untracked: 0,
            insertions: 2,
            deletions: 1,
            files: Vec::new(),
            omitted: 0,
            commits: Vec::new(),
        }
    }

    #[test]
    fn header_meta_disables_open_file_for_deleted_and_strips_subdir_prefix_for_renames() {
        let workspace = "/srv/repo/packages/app";
        let repo = sample_repo(Some("packages/app"));
        let renamed = DiffPreview::for_test(
            "src/old.rs",
            1,
            9,
            DiffPreviewResolution::Matched {
                repo_path: "packages/app/src/new.rs".into(),
                old_path: Some("packages/app/src/old.rs".into()),
                status: Change::Renamed,
                insertions: Some(3),
                deletions: Some(1),
            },
        );
        let meta = header_meta(&renamed, workspace, Some(&repo), 9);
        assert_eq!(meta.status, Some(Change::Renamed));
        assert_eq!(
            meta.display_path,
            "packages/app/src/old.rs → packages/app/src/new.rs"
        );
        assert_eq!(meta.copy_path, "packages/app/src/new.rs");
        assert_eq!(meta.counts, Some((3, 1)));
        assert_eq!(meta.open_file_path.as_deref(), Some("src/new.rs"));

        // Stale resolution version falls back to workspace path without stale counts/status.
        let stale = header_meta(&renamed, workspace, Some(&repo), 10);
        assert_eq!(stale.status, None);
        assert_eq!(stale.display_path, "src/old.rs");
        assert_eq!(stale.counts, None);

        // Deleted files must not expose an Open file path.
        let deleted = DiffPreview::for_test(
            "src/gone.rs",
            2,
            9,
            DiffPreviewResolution::Matched {
                repo_path: "packages/app/src/gone.rs".into(),
                old_path: None,
                status: Change::Deleted,
                insertions: Some(0),
                deletions: Some(12),
            },
        );
        let del_meta = header_meta(&deleted, workspace, Some(&repo), 9);
        assert_eq!(del_meta.status, Some(Change::Deleted));
        assert_eq!(del_meta.open_file_path, None);

        // Renamed file moved outside the subdirectory workspace cannot open via workspace-relative path.
        let escaped = DiffPreview::for_test(
            "src/old.rs",
            3,
            9,
            DiffPreviewResolution::Matched {
                repo_path: "packages/other/src/new.rs".into(),
                old_path: Some("packages/app/src/old.rs".into()),
                status: Change::Renamed,
                insertions: Some(1),
                deletions: Some(1),
            },
        );
        let escaped_meta = header_meta(&escaped, workspace, Some(&repo), 9);
        assert_eq!(escaped_meta.open_file_path, None);

        // Remote workspaces hide the local-only worktree info action even if metadata is present.
        let wt = crate::composer::worktree::SessionWorktree {
            branch: "kettu/feat".into(),
            path: "/srv/wt/feat".into(),
            cwd: None,
            base: "main".into(),
            state: "ready".into(),
        };
        assert!(this_has_worktree(true, false, Some(&wt)));
        assert!(!this_has_worktree(true, true, Some(&wt)));
        assert!(!this_has_worktree(false, false, Some(&wt)));
    }

    #[test]
    fn header_meta_resolves_nested_subrepo_file_and_hides_external_or_deleted() {
        let mut sub_preview = DiffPreview::for_test(
            "packages/web/src/app.tsx",
            4,
            9,
            DiffPreviewResolution::Matched {
                repo_path: "src/app.tsx".into(),
                old_path: None,
                status: Change::Modified,
                insertions: Some(5),
                deletions: Some(2),
            },
        );
        sub_preview.subrepo_handle = Some("aaaaaaaaaaaaaaaa".into());
        sub_preview.subrepo_location = Some("packages/web".into());
        sub_preview.subrepo_target_path = Some("src/app.tsx".into());

        let meta = header_meta(&sub_preview, "/multi", None, 9);
        assert_eq!(meta.display_path, "src/app.tsx");
        assert_eq!(
            meta.open_file_path.as_deref(),
            Some("packages/web/src/app.tsx")
        );

        // Externally added subrepo (location == None) keeps Diff openable but hides Open file.
        sub_preview.subrepo_location = None;
        let ext_meta = header_meta(&sub_preview, "/multi", None, 9);
        assert_eq!(ext_meta.open_file_path, None);
    }
}
