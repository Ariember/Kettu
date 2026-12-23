use super::*;
use crate::files_live::{
    ChangeStatus, DiffContent, DiffDoc, DiffLine, DiffLineKind, DiffViewStyle, DirectDeletePrompt,
    LinkFolderAdd, ProjectLinkTarget, ReplaceAsk, ReplaceChoice, ShownEncoding, TextEncoding,
    TooLargeReason, UnsavedAnswer,
};
use gpui::{Div, Role, Stateful};
use gpui_component::tooltip::Tooltip;

pub(in crate::panes::files) fn live_change_badge(status: ChangeStatus, t: Theme) -> Div {
    let fg = match status {
        ChangeStatus::Added | ChangeStatus::Untracked => t.c("pane-added"),
        ChangeStatus::Modified
        | ChangeStatus::Renamed
        | ChangeStatus::Copied
        | ChangeStatus::Typechange => t.c("pane-modified"),
        ChangeStatus::Deleted | ChangeStatus::Conflicted => t.c("danger"),
    };
    row()
        .flex_none()
        .w(px(16.))
        .h(px(16.))
        .justify_center()
        .rounded(px(4.))
        .bg(fg.opacity(0.13))
        .font_family(MONO_FONT)
        .text_size(px(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(fg)
        .child(status.short_badge())
}

pub(super) fn unsaved_close_banner(
    index: usize,
    path: String,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let name = file_name(&path);
    let title = if t.zh {
        format!("保存对“{name}”的更改？")
    } else {
        format!("Save changes to “{name}”?")
    };
    col()
        .w_full()
        .flex_none()
        .px(px(10.))
        .py(px(7.))
        .gap(px(6.))
        .bg(t.c("bg-subtle"))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .text_size(px(12.))
        .text_color(t.c("text-primary"))
        .child(title)
        .child(
            row()
                .flex_wrap()
                .gap(px(6.))
                .child(
                    pane_btn(
                        "live-unsaved-cancel",
                        None,
                        t.tr("Cancel", "取消"),
                        false,
                        false,
                        t,
                    )
                    .role(Role::Button)
                    .aria_label(t.tr("Cancel", "取消"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        actions::answer_unsaved_close(
                            this,
                            index,
                            UnsavedAnswer::Cancel,
                            window,
                            cx,
                        );
                    })),
                )
                .child(
                    pane_btn(
                        "live-unsaved-discard",
                        None,
                        t.tr("Don't save", "不保存"),
                        false,
                        false,
                        t,
                    )
                    .role(Role::Button)
                    .aria_label(t.tr("Don't save", "不保存"))
                    .text_color(t.c("danger"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        actions::answer_unsaved_close(
                            this,
                            index,
                            UnsavedAnswer::Discard,
                            window,
                            cx,
                        );
                    })),
                )
                .child(
                    pane_btn(
                        "live-unsaved-save",
                        Some("FloppyDiskIcon"),
                        t.tr("Save", "保存"),
                        true,
                        false,
                        t,
                    )
                    .role(Role::Button)
                    .aria_label(t.tr("Save", "保存"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        actions::answer_unsaved_close(this, index, UnsavedAnswer::Save, window, cx);
                    })),
                ),
        )
}

pub(super) fn direct_delete_banner(
    index: usize,
    prompt: &DirectDeletePrompt,
    busy: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let permanently = prompt.permanently;
    let title = prompt.title(t.zh);
    let description = if permanently {
        t.tr(
            "This cannot be undone. Selected items will be permanently removed.",
            "将永久删除所选项目及其全部内容，此操作无法撤销。",
        )
    } else if cfg!(target_os = "macos") {
        t.tr(
            "You can put it back from the Trash.",
            "之后可以从废纸篓里找回。",
        )
    } else if cfg!(target_os = "windows") {
        t.tr(
            "You can put it back from the Recycle Bin.",
            "之后可以从回收站里找回。",
        )
    } else {
        t.tr(
            "You can put it back from the Trash.",
            "之后可以从回收站里找回。",
        )
    };
    let confirm_label = if permanently {
        t.tr("Delete permanently", "永久删除")
    } else if cfg!(target_os = "macos") {
        t.tr("Move to Trash", "移到废纸篓")
    } else if cfg!(target_os = "windows") {
        t.tr("Move to Recycle Bin", "移到回收站")
    } else {
        t.tr("Move to Trash", "移到回收站")
    };
    let unsaved_note = if prompt.unsaved.is_empty() {
        None
    } else {
        let names: Vec<&str> = prompt
            .unsaved
            .iter()
            .take(3)
            .map(|p| file_name(p))
            .collect();
        let joined = names.join(if t.zh { "、" } else { ", " });
        Some(if t.zh {
            format!("以下未保存的修改也将一并丢弃：{joined}")
        } else {
            format!("Unsaved edits will also be lost: {joined}")
        })
    };
    let summary_path = if prompt.paths.len() == 1 {
        prompt.paths[0].clone()
    } else if t.zh {
        format!("{} 等 {} 项", prompt.paths[0], prompt.paths.len())
    } else {
        format!("{} (+{} more)", prompt.paths[0], prompt.paths.len() - 1)
    };

    col()
        .w_full()
        .min_w_0()
        .flex_none()
        .gap(px(6.))
        .p(px(9.))
        .bg(t.c("bg-subtle"))
        .border_b_1()
        .border_color(t.c(if permanently {
            "danger"
        } else {
            "border-subtle"
        }))
        .text_size(px(12.))
        .text_color(t.c("text-primary"))
        .child(
            row()
                .w_full()
                .min_w_0()
                .gap(px(5.))
                .when(permanently, |d| {
                    d.child(icon("Alert02Icon", 13., t.c("danger")))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_weight(FontWeight::MEDIUM)
                        .child(title),
                ),
        )
        .child(
            div()
                .w_full()
                .min_w_0()
                .text_size(px(11.5))
                .text_color(t.c("text-secondary"))
                .child(description),
        )
        .when_some(unsaved_note, |d, note| {
            d.child(
                div()
                    .w_full()
                    .px(px(6.))
                    .py(px(4.))
                    .rounded(px(5.))
                    .bg(t.c("warning").opacity(0.14))
                    .text_size(px(11.))
                    .text_color(t.c("text-primary"))
                    .child(note),
            )
        })
        .child(
            div()
                .w_full()
                .min_w_0()
                .truncate()
                .font_family(MONO_FONT)
                .text_size(px(11.5))
                .text_color(t.c(if permanently {
                    "danger"
                } else {
                    "text-secondary"
                }))
                .child(summary_path),
        )
        .child(
            row()
                .w_full()
                .flex_wrap()
                .gap(px(5.))
                .child(
                    pane_btn(
                        "live-direct-del-cancel",
                        None,
                        t.tr("Cancel", "取消"),
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(ws) = this.live_files.projects.get_mut(&index) {
                            ws.operations.direct_delete = None;
                        }
                        cx.notify();
                    })),
                )
                .child(
                    pane_btn(
                        "live-direct-del-confirm",
                        None,
                        confirm_label,
                        false,
                        busy,
                        t,
                    )
                    .role(Role::Button)
                    .aria_label(confirm_label)
                    .text_color(t.c("danger"))
                    .when(permanently, |d| d.border_color(t.c("danger")))
                    .when(!busy, |d| {
                        d.on_click(cx.listener(move |this, _, _, cx| {
                            actions::confirm_direct_delete(this, index, cx);
                        }))
                    }),
                ),
        )
}

pub(super) fn upload_conflict_banner(
    index: usize,
    ask: &ReplaceAsk,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let title = if ask.folder {
        if t.zh {
            format!("合并文件夹“{}”？", ask.name)
        } else {
            format!("Merge folder “{}”?", ask.name)
        }
    } else if t.zh {
        format!("替换文件“{}”？", ask.name)
    } else {
        format!("Replace “{}”?", ask.name)
    };
    let desc = if t.zh {
        format!("{} 中已有同名项目。", ask.place)
    } else {
        format!(
            "An item with the same name already exists in {}.",
            ask.place
        )
    };
    let apply_all = ask.apply_to_rest;
    let replace_label = if ask.folder {
        t.tr("Merge", "合并")
    } else {
        t.tr("Replace", "替换")
    };

    col()
        .w_full()
        .min_w_0()
        .flex_none()
        .gap(px(6.))
        .p(px(9.))
        .bg(t.c("bg-subtle"))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .text_size(px(12.))
        .text_color(t.c("text-primary"))
        .child(div().font_weight(FontWeight::MEDIUM).child(title))
        .child(
            div()
                .text_size(px(11.5))
                .text_color(t.c("text-secondary"))
                .child(desc),
        )
        .when(ask.remaining > 0, |d| {
            let label = if t.zh {
                format!("对剩余 {} 项应用此选择", ask.remaining)
            } else {
                format!("Apply to the remaining {} items", ask.remaining)
            };
            d.child(
                row()
                    .id("live-upload-apply-rest")
                    .gap(px(6.))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(ws) = this.live_files.projects.get_mut(&index) {
                            ws.upload.set_apply_to_rest(!apply_all);
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .w(px(13.))
                            .h(px(13.))
                            .rounded(px(3.))
                            .border_1()
                            .border_color(t.c(if apply_all {
                                "accent"
                            } else {
                                "border-default"
                            }))
                            .when(apply_all, |b| b.bg(t.c("accent")))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(apply_all, |b| {
                                b.child(icon("Tick02Icon", 9., t.c("primary-foreground")))
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(t.c("text-secondary"))
                            .child(label),
                    ),
            )
        })
        .child(
            row()
                .w_full()
                .flex_wrap()
                .gap(px(5.))
                .child(
                    pane_btn(
                        "live-upload-stop",
                        None,
                        t.tr("Stop", "停止"),
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        actions::answer_upload_conflict(
                            this,
                            index,
                            ReplaceChoice::Stop,
                            false,
                            cx,
                        );
                    })),
                )
                .child(
                    pane_btn(
                        "live-upload-skip",
                        None,
                        t.tr("Skip", "跳过"),
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        actions::answer_upload_conflict(
                            this,
                            index,
                            ReplaceChoice::Skip,
                            apply_all,
                            cx,
                        );
                    })),
                )
                .child(
                    pane_btn("live-upload-replace", None, replace_label, true, false, t).on_click(
                        cx.listener(move |this, _, _, cx| {
                            actions::answer_upload_conflict(
                                this,
                                index,
                                ReplaceChoice::Replace,
                                apply_all,
                                cx,
                            );
                        }),
                    ),
                ),
        )
}

pub(super) fn link_target_banner(
    index: usize,
    link: &ProjectLinkTarget,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    let ProjectLinkTarget::Outside { path, target, add } = link else {
        return None;
    };
    let status_note = match add {
        LinkFolderAdd::Ok => t.tr(
            "Points to a folder outside this project. Add it as a project folder to inspect it.",
            "此符号链接指向项目外目录，如需浏览请将该目录添加到项目。",
        ),
        LinkFolderAdd::Added { .. } => t.tr(
            "This folder is already part of the workspace.",
            "该目标目录已在当前工作区中。",
        ),
        LinkFolderAdd::OtherProject { .. } => t.tr(
            "This folder belongs to another project.",
            "该目标目录属于另一个项目。",
        ),
        LinkFolderAdd::Restricted => t.tr(
            "This target is a protected system folder and cannot be added.",
            "目标属于受保护的系统目录，无法添加。",
        ),
        LinkFolderAdd::NoProject => t.tr(
            "This worktree cannot add external folders.",
            "当前工作树不支持添加外部目录。",
        ),
    };
    Some(
        col()
            .w_full()
            .flex_none()
            .px(px(9.))
            .py(px(7.))
            .gap(px(4.))
            .bg(t.c("bg-subtle"))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .text_size(px(11.5))
            .text_color(t.c("text-primary"))
            .child(
                row()
                    .w_full()
                    .gap(px(5.))
                    .child(icon("Link01Icon", 13., t.c("text-secondary")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(path.clone()),
                    )
                    .child(
                        icon_tool_btn("live-link-target-close", "Cancel01Icon", false, false, t)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(ws) = this.live_files.projects.get_mut(&index) {
                                    ws.operations.link_target = None;
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .truncate()
                    .font_family(MONO_FONT)
                    .text_size(px(11.))
                    .text_color(t.c("text-secondary"))
                    .child(format!("→ {target}")),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(t.c("text-tertiary"))
                    .child(status_note),
            ),
    )
}

pub(super) fn large_html_banner(
    index: usize,
    path: String,
    size: u64,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let msg = if t.zh {
        format!(
            "较大的 HTML 文件（{}），编辑或预览可能稍慢。",
            format_bytes(size)
        )
    } else {
        format!(
            "Large HTML file ({}). Editing or previewing may be slower.",
            format_bytes(size)
        )
    };
    row()
        .w_full()
        .flex_none()
        .px(px(10.))
        .py(px(6.))
        .gap(px(6.))
        .bg(t.c("bg-subtle"))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .child(icon("Alert02Icon", 13., t.c("warning")))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(11.5))
                .text_color(t.c("text-primary"))
                .child(msg),
        )
        .child(
            icon_tool_btn("live-large-html-dismiss", "Cancel01Icon", false, false, t).on_click(
                cx.listener(move |this, _, _, cx| {
                    this.live_files
                        .projects
                        .entry(index)
                        .or_default()
                        .html_large_dismissed
                        .insert(path.clone());
                    cx.notify();
                }),
            ),
        )
}

pub(super) fn join_project_path(project_root: &str, rel_path: &str) -> String {
    let bare_root = crate::files_live::strip_host_prefix(project_root);
    if bare_root.is_empty() {
        return rel_path.to_owned();
    }
    let sep = if bare_root.contains('\\') { '\\' } else { '/' };
    let clean_root = bare_root.trim_end_matches(['/', '\\']);
    let rel = if sep == '\\' {
        rel_path.replace('/', "\\")
    } else {
        rel_path.to_owned()
    };
    format!("{clean_root}{sep}{rel}")
}

#[allow(clippy::too_many_arguments)]
pub(super) fn stage_more_panel(
    index: usize,
    path: String,
    project_root: String,
    local_actions: bool,
    encoding_disabled: bool,
    current_enc: Option<&ShownEncoding>,
    encoding_open: bool,
    in_diff: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let copy_rel = path.clone();
    let parsed_more = crate::files_live::parse_root_file_tab_id(&project_root, &path);
    let copy_abs = join_project_path(parsed_more.root, parsed_more.path);
    let term_folder = if parsed_more.is_external {
        None
    } else {
        Some(parent_folder(parsed_more.path).to_owned())
    };
    let reveal_p = path.clone();
    let open_p = path.clone();
    let auto_path = path.clone();

    let mut panel = col()
        .w_full()
        .flex_none()
        .px(px(10.))
        .py(px(6.))
        .gap(px(5.))
        .bg(t.c("bg-subtle"))
        .border_b_1()
        .border_color(t.c("border-subtle"));

    panel = panel.child(
        row()
            .flex_wrap()
            .gap(px(5.))
            .child(
                pane_btn(
                    "live-more-copy-abs",
                    Some("Link01Icon"),
                    t.tr("Copy path", "复制路径"),
                    false,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy_abs.clone()));
                    if let Some(ws) = this.live_files.projects.get_mut(&index) {
                        ws.stage_menu_open = false;
                    }
                    this.notice(this.theme.tr("Path copied", "已复制路径"), cx);
                    cx.notify();
                })),
            )
            .child(
                pane_btn(
                    "live-more-copy-rel",
                    Some("Copy01Icon"),
                    t.tr("Copy relative path", "复制相对路径"),
                    false,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy_rel.clone()));
                    if let Some(ws) = this.live_files.projects.get_mut(&index) {
                        ws.stage_menu_open = false;
                    }
                    this.notice(this.theme.tr("Relative path copied", "已复制相对路径"), cx);
                    cx.notify();
                })),
            )
            .when(local_actions, |d| {
                d.child(
                    pane_btn(
                        "live-more-reveal",
                        Some("FolderOpenIcon"),
                        if cfg!(target_os = "macos") {
                            t.tr("Show in Finder", "在访达中显示")
                        } else if cfg!(target_os = "windows") {
                            t.tr("Show in Explorer", "在资源管理器中显示")
                        } else {
                            t.tr("Show in file manager", "在文件管理器中显示")
                        },
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(ws) = this.live_files.projects.get_mut(&index) {
                            ws.stage_menu_open = false;
                        }
                        reveal_in_file_manager(this, index, reveal_p.clone(), cx);
                    })),
                )
                .child(
                    pane_btn(
                        "live-more-open-app",
                        Some("LinkSquare02Icon"),
                        t.tr("Open with default app", "使用默认应用打开"),
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(ws) = this.live_files.projects.get_mut(&index) {
                            ws.stage_menu_open = false;
                        }
                        actions::open_in_default_app(this, index, open_p.clone(), cx);
                    })),
                )
            })
            .when_some(term_folder, |d, folder| {
                d.child(
                    pane_btn(
                        "live-more-terminal",
                        Some("ComputerTerminal01Icon"),
                        t.tr("Open terminal here", "在此打开终端"),
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(ws) = this.live_files.projects.get_mut(&index) {
                            ws.stage_menu_open = false;
                        }
                        actions::open_terminal_in_folder(this, index, &folder, window, cx);
                    })),
                )
            })
            .child(
                pane_btn(
                    "live-more-encoding-toggle",
                    Some("CodeIcon"),
                    t.tr("Encoding", "文件编码"),
                    encoding_open,
                    encoding_disabled,
                    t,
                )
                .when(!encoding_disabled, |d| {
                    d.on_click(cx.listener(move |this, _, _, cx| {
                        let ws = this.live_files.projects.entry(index).or_default();
                        ws.encoding_menu_open = !ws.encoding_menu_open;
                        cx.notify();
                    }))
                }),
            ),
    );

    if encoding_open && !encoding_disabled {
        let chosen = current_enc.and_then(|e| e.chosen);
        let auto_label = match current_enc.and_then(|e| e.used) {
            Some(used) if chosen.is_none() => format!(
                "{} ({})",
                t.tr("Automatic", "自动识别"),
                used.display_name()
            ),
            _ => t.tr("Automatic", "自动识别").to_owned(),
        };
        let mut enc_row = row().flex_wrap().gap(px(4.)).child(
            pane_btn(
                "live-enc-auto",
                None,
                auto_label,
                chosen.is_none(),
                false,
                t,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                actions::set_file_encoding(this, index, auto_path.clone(), None, in_diff, cx);
            })),
        );
        for &enc in TextEncoding::ALL {
            let enc_path = path.clone();
            let id: SharedString = format!("live-enc-{}", enc.wire_label()).into();
            enc_row = enc_row.child(
                div()
                    .id(id)
                    .px(px(6.))
                    .py(px(3.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .text_size(px(11.))
                    .when(chosen == Some(enc), |d| {
                        d.bg(t.c("bg-selected"))
                            .text_color(t.c("text-primary"))
                            .font_weight(FontWeight::MEDIUM)
                    })
                    .when(chosen != Some(enc), |d| {
                        d.text_color(t.c("text-secondary"))
                            .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        actions::set_file_encoding(
                            this,
                            index,
                            enc_path.clone(),
                            Some(enc),
                            in_diff,
                            cx,
                        );
                    }))
                    .child(enc.display_name()),
            );
        }
        panel = panel.child(enc_row);
    }

    panel
}

pub(super) fn diff_stage(
    this: &Workbench,
    index: usize,
    path: &str,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let ws = &this.live_files.projects[&index];
    let diff = ws.diffs.get(path);
    let style = match this.panes.files.per_project[index].diff_layout {
        DiffLayout::Unified => DiffViewStyle::Unified,
        DiffLayout::Split => DiffViewStyle::Split,
    };
    let primary_root = this
        .panes
        .projects
        .get(index)
        .map(|p| p.key.as_str())
        .unwrap_or("");
    let display_path = crate::files_live::root_file_display_path(primary_root, path);
    let copy_path = display_path.clone();
    let open_path = path.to_owned();
    let history_path = path.to_owned();
    let working_path = path.to_owned();
    let prev_path = path.to_owned();
    let next_path = path.to_owned();
    let style_path_u = path.to_owned();
    let style_path_s = path.to_owned();
    let history_open = ws.history.open && ws.history.tab_id == path;

    let (counts, hunk_count, active_hunk, shown_title, active_ref) = match diff {
        Some(doc) => {
            let title = match &doc.old_path {
                Some(old) => format!("{old} → {}", doc.path),
                None => display_path.clone(),
            };
            let counts = match &doc.content {
                DiffContent::Text {
                    additions,
                    deletions,
                    ..
                } => Some((*additions, *deletions)),
                _ => None,
            };
            let git_ref = doc.git_ref.as_ref().map(|r| {
                let s = r.as_ref();
                s.get(..7).unwrap_or(s).to_owned()
            });
            (counts, doc.hunk_count(), doc.active_hunk, title, git_ref)
        }
        None => (None, 0, None, display_path.clone(), None),
    };

    let header = row()
        .flex_none()
        .h(px(34.))
        .w_full()
        .px(px(6.))
        .gap(px(4.))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .child(
            div()
                .id("live-diff-copy-path")
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(4.))
                .px(px(5.))
                .py(px(4.))
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .tooltip({
                    let tip = shown_title.clone();
                    move |window, cx| Tooltip::new(tip.clone()).build(window, cx)
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy_path.clone()));
                    this.notice(this.theme.tr("Path copied", "已复制路径"), cx);
                }))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_family(MONO_FONT)
                        .text_size(px(11.5))
                        .text_color(t.c("text-secondary"))
                        .child(shown_title),
                ),
        )
        .when_some(active_ref, |d, short_ref| {
            d.child(
                row()
                    .flex_none()
                    .px(px(5.))
                    .py(px(2.))
                    .gap(px(4.))
                    .rounded(px(5.))
                    .bg(t.c("control-on").opacity(0.14))
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(10.5))
                            .text_color(t.c("control-on"))
                            .child(short_ref),
                    )
                    .child(
                        icon_tool_btn("live-diff-reset-head", "Cancel01Icon", false, false, t)
                            .tooltip(move |w, cx| {
                                Tooltip::new(t.tr("Back to working tree diff", "返回工作区差异"))
                                    .build(w, cx)
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                actions::open_working_diff_for_file(this, index, &working_path, cx);
                            })),
                    ),
            )
        })
        .when_some(counts, |d, (add, del)| d.child(line_counts(add, del, t)))
        .child(
            icon_tool_btn("live-diff-history", "GitCommitIcon", history_open, false, t)
                .tooltip(move |w, cx| {
                    Tooltip::new(t.tr("File Git history", "单文件 Git 历史")).build(w, cx)
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    actions::toggle_file_history(this, index, &history_path, cx);
                })),
        )
        .child(
            row()
                .flex_none()
                .p(px(1.5))
                .gap(px(1.))
                .rounded(px(5.))
                .bg(t.c("bg-hover"))
                .child(diff_style_chip(
                    "live-diff-unified",
                    t.tr("Unified", "合并"),
                    style == DiffViewStyle::Unified,
                    t,
                    cx.listener(move |this, _, _, cx| {
                        this.panes.files.per_project[index].diff_layout = DiffLayout::Unified;
                        if let Some(doc) = this
                            .live_files
                            .projects
                            .entry(index)
                            .or_default()
                            .diffs
                            .get_mut(&style_path_u)
                        {
                            doc.style = DiffViewStyle::Unified;
                        }
                        cx.notify();
                    }),
                ))
                .child(diff_style_chip(
                    "live-diff-split",
                    t.tr("Split", "并排"),
                    style == DiffViewStyle::Split,
                    t,
                    cx.listener(move |this, _, _, cx| {
                        this.panes.files.per_project[index].diff_layout = DiffLayout::Split;
                        if let Some(doc) = this
                            .live_files
                            .projects
                            .entry(index)
                            .or_default()
                            .diffs
                            .get_mut(&style_path_s)
                        {
                            doc.style = DiffViewStyle::Split;
                        }
                        cx.notify();
                    }),
                )),
        )
        .when(hunk_count > 0, |d| {
            let pos_label = match active_hunk {
                Some(cur) => format!("{}/{hunk_count}", cur + 1),
                None => format!("{hunk_count}"),
            };
            d.child(
                div()
                    .px(px(4.))
                    .font_family(MONO_FONT)
                    .text_size(px(11.))
                    .text_color(t.c("text-tertiary"))
                    .child(pos_label),
            )
            .child(
                icon_tool_btn("live-diff-prev", "ArrowUp01Icon", false, false, t).on_click(
                    cx.listener(move |this, _, _, cx| {
                        if let Some(doc) = this
                            .live_files
                            .projects
                            .entry(index)
                            .or_default()
                            .diffs
                            .get_mut(&prev_path)
                        {
                            doc.step_hunk(false);
                        }
                        cx.notify();
                    }),
                ),
            )
            .child(
                icon_tool_btn("live-diff-next", "ArrowDown01Icon", false, false, t).on_click(
                    cx.listener(move |this, _, _, cx| {
                        if let Some(doc) = this
                            .live_files
                            .projects
                            .entry(index)
                            .or_default()
                            .diffs
                            .get_mut(&next_path)
                        {
                            doc.step_hunk(true);
                        }
                        cx.notify();
                    }),
                ),
            )
        })
        .child(
            pane_btn(
                "live-diff-open-file",
                Some("File01Icon"),
                t.tr("Open file", "打开文件"),
                false,
                false,
                t,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                let ui = &mut this.panes.files.per_project[index];
                if let Some(tab) = ui.tabs.iter_mut().find(|tab| tab.path == open_path) {
                    tab.view_mode = DocViewMode::Code;
                }
                cx.notify();
            })),
        );

    let body: AnyElement = match diff {
        None => empty_diff_state(t.tr("Loading diff…", "正在加载差异…"), None, t),
        Some(doc) => match &doc.content {
            DiffContent::Binary { .. } => empty_diff_state(
                t.tr("Binary file changed", "二进制文件已更改"),
                Some(t.tr("No text diff available.", "无法显示二进制文本差异。")),
                t,
            ),
            DiffContent::Same { .. } => empty_diff_state(
                t.tr("No changes", "没有改动"),
                Some(t.tr("File matches HEAD.", "文件内容与 HEAD 一致。")),
                t,
            ),
            DiffContent::TooLarge { reason } => {
                let detail = match reason {
                    TooLargeReason::DiffTooLarge => {
                        t.tr("Diff is too large to render.", "差异内容过大，无法渲染。")
                    }
                    TooLargeReason::LongLines => {
                        t.tr("File has very long lines.", "包含过长单行，无法预览差异。")
                    }
                    TooLargeReason::FileTooLarge => t.tr(
                        "File exceeds diff size limit.",
                        "文件超出差异预览大小上限。",
                    ),
                };
                empty_diff_state(t.tr("Diff unavailable", "无法预览差异"), Some(detail), t)
            }
            DiffContent::Failed(err) => empty_diff_state(
                t.tr("Failed to load diff", "加载差异失败"),
                Some(err.message(t)),
                t,
            ),
            DiffContent::Text {
                hunks,
                partial,
                truncated,
                ..
            } => render_live_diff_body(index, doc, hunks, *partial, *truncated, style, t, cx),
        },
    };

    let history_strip = history_view::history_panel(this, index, path, t, cx);
    let dock = review_view::review_dock(this, index, t, cx);

    col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .h_full()
        .overflow_hidden()
        .bg(t.c("bg-surface"))
        .child(header)
        .when_some(history_strip, |d, panel| d.child(panel))
        .child(body)
        .when_some(dock, |d, dock| d.child(dock))
}

fn diff_style_chip(
    id: &'static str,
    label: &'static str,
    active: bool,
    t: Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(6.))
        .py(px(2.))
        .rounded(px(4.))
        .cursor_pointer()
        .text_size(px(11.))
        .when(active, |d| {
            d.bg(t.c("bg-surface"))
                .text_color(t.c("text-primary"))
                .font_weight(FontWeight::MEDIUM)
        })
        .when(!active, |d| {
            d.text_color(t.c("text-tertiary"))
                .hover(|s| s.text_color(t.c("text-primary")))
        })
        .on_click(on_click)
        .child(label)
}

fn empty_diff_state(title: &'static str, detail: Option<&'static str>, t: Theme) -> AnyElement {
    col()
        .flex_1()
        .min_h_0()
        .w_full()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .p(px(16.))
        .child(icon("GitCompareIcon", 22., t.c("text-disabled")))
        .child(
            div()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-secondary"))
                .child(title),
        )
        .when_some(detail, |d, msg| {
            d.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(msg),
            )
        })
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_live_diff_body(
    index: usize,
    doc: &DiffDoc,
    hunks: &[crate::files_live::DiffHunk],
    partial: bool,
    truncated: bool,
    style: DiffViewStyle,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let mut inner = col()
        .w_full()
        .bg(t.c("bg-code-block"))
        .font_family(MONO_FONT)
        .text_size(px(11.5));

    if partial || truncated {
        inner = inner.child(
            div()
                .w_full()
                .px(px(10.))
                .py(px(5.))
                .bg(t.c("bg-subtle"))
                .border_b_1()
                .border_color(t.c("border-subtle"))
                .text_size(px(11.))
                .text_color(t.c("text-tertiary"))
                .child(t.tr(
                    "Showing a bounded diff preview for this large change.",
                    "更改较大，当前仅显示有界差异预览。",
                )),
        );
    }

    for (h_idx, hunk) in hunks.iter().enumerate() {
        let folded = doc.folded_hunks.contains(&h_idx);
        let active = doc.active_hunk == Some(h_idx);
        let toggle_path = doc.path.to_string();
        let hdr_id: SharedString = format!("live-diff-hunk-{index}-{h_idx}").into();
        inner = inner.child(
            row()
                .id(hdr_id)
                .w_full()
                .px(px(10.))
                .py(px(4.))
                .gap(px(6.))
                .cursor_pointer()
                .bg(t.c(if active { "bg-selected" } else { "bg-subtle" }))
                .border_y_1()
                .border_color(t.c("border-subtle"))
                .text_size(px(11.))
                .text_color(t.c("text-secondary"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(d) = this
                        .live_files
                        .projects
                        .entry(index)
                        .or_default()
                        .diffs
                        .get_mut(&toggle_path)
                    {
                        d.toggle_hunk_fold(h_idx);
                    }
                    cx.notify();
                }))
                .child(div().flex_1().truncate().child(hunk.header()))
                .child(div().text_color(t.c("text-tertiary")).child(if folded {
                    t.tr("Expand", "展开")
                } else {
                    t.tr("Fold", "折叠")
                })),
        );
        if folded {
            continue;
        }
        match style {
            DiffViewStyle::Unified => {
                for line in &hunk.lines {
                    inner = inner.child(render_unified_line(line, t));
                }
            }
            DiffViewStyle::Split => {
                for pair in doc.split_rows(h_idx) {
                    inner = inner.child(
                        row()
                            .w_full()
                            .items_stretch()
                            .child(render_split_cell(pair.left.as_ref(), true, t))
                            .child(div().w(px(1.)).bg(t.c("border-subtle")))
                            .child(render_split_cell(pair.right.as_ref(), false, t)),
                    );
                }
            }
        }
    }

    div()
        .id(("live-diff-scroll", index))
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scrollbar()
        .child(inner)
        .into_any_element()
}

fn render_unified_line(line: &DiffLine, t: Theme) -> Div {
    let (bg, marker, marker_color) = match line.kind {
        DiffLineKind::Add => (Some(t.c("diff-add")), "+", t.c("code-success")),
        DiffLineKind::Remove => (Some(t.c("diff-del")), "−", t.c("code-danger")),
        DiffLineKind::Context => (None, " ", t.c("text-disabled")),
    };
    let old_no = line
        .old_line
        .map(|n| format!("{n:>4}"))
        .unwrap_or_else(|| "    ".to_owned());
    let new_no = line
        .new_line
        .map(|n| format!("{n:>4}"))
        .unwrap_or_else(|| "    ".to_owned());
    row()
        .w_full()
        .min_h(px(20.))
        .px(px(6.))
        .gap(px(6.))
        .when_some(bg, |d, color| d.bg(color))
        .child(
            div()
                .flex_none()
                .w(px(30.))
                .text_color(t.c("text-disabled"))
                .child(old_no),
        )
        .child(
            div()
                .flex_none()
                .w(px(30.))
                .text_color(t.c("text-disabled"))
                .child(new_no),
        )
        .child(
            div()
                .flex_none()
                .w(px(10.))
                .text_color(marker_color)
                .child(marker),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(t.c("text-primary"))
                .child(line.text.clone()),
        )
}

fn render_split_cell(line: Option<&DiffLine>, is_left: bool, t: Theme) -> Div {
    let Some(line) = line else {
        return div()
            .flex_1()
            .min_w_0()
            .min_h(px(20.))
            .bg(t.c("bg-subtle").opacity(0.4));
    };
    let (bg, marker, marker_color) = match line.kind {
        DiffLineKind::Add => (Some(t.c("diff-add")), "+", t.c("code-success")),
        DiffLineKind::Remove => (Some(t.c("diff-del")), "−", t.c("code-danger")),
        DiffLineKind::Context => (None, " ", t.c("text-disabled")),
    };
    let num = if is_left {
        line.old_line
    } else {
        line.new_line
    }
    .map(|n| format!("{n:>4}"))
    .unwrap_or_else(|| "    ".to_owned());
    row()
        .flex_1()
        .min_w_0()
        .min_h(px(20.))
        .px(px(5.))
        .gap(px(5.))
        .when_some(bg, |d, color| d.bg(color))
        .child(
            div()
                .flex_none()
                .w(px(30.))
                .text_color(t.c("text-disabled"))
                .child(num),
        )
        .child(
            div()
                .flex_none()
                .w(px(10.))
                .text_color(marker_color)
                .child(marker),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(t.c("text-primary"))
                .child(line.text.clone()),
        )
}

#[cfg(test)]
mod tests {
    use super::join_project_path;

    #[test]
    fn join_project_path_preserves_platform_separators() {
        assert_eq!(
            join_project_path("/repo/project/", "src/main.rs"),
            "/repo/project/src/main.rs"
        );
        assert_eq!(
            join_project_path(r"E:\code\Kettu\", "src/main.rs"),
            r"E:\code\Kettu\src\main.rs"
        );
        assert_eq!(
            join_project_path(
                "kettu-host:0123456789abcdef0123456789abcdef:/srv/repo/",
                "src/main.rs"
            ),
            "/srv/repo/src/main.rs"
        );
        assert_eq!(join_project_path("", "src/main.rs"), "src/main.rs");
    }
}
