use super::*;
use crate::files_live::{
    MediaDoc, MediaKind, Note, PreviewReason, Row, SearchRow, SearchStatus, Visible,
    split_highlight,
};
use gpui::{
    ClipboardEntry, Div, KeyDownEvent, ObjectFit, Role, ScrollStrategy, Stateful, uniform_list,
};
use gpui_component::tooltip::Tooltip;

impl Failure {
    pub(super) fn message(self, t: Theme) -> &'static str {
        match self {
            Self::Conflict => t.tr(
                "Changed on disk. Copy your edits before reloading.",
                "磁盘文件已更改。重新加载前请先复制你的修改。",
            ),
            Self::Taken => t.tr("This name is already in use.", "已有同名文件或文件夹。"),
            Self::Invalid => t.tr(
                "Use a valid path inside this project.",
                "请使用项目内的有效路径。",
            ),
            Self::Restricted => t.tr("This operation is restricted.", "此操作受限。"),
            Self::Unavailable => t.tr("This action is unavailable here.", "当前环境不支持此操作。"),
            Self::Missing => t.tr("This item no longer exists.", "此项目已不存在。"),
            Self::Large => t.tr(
                "Input or file exceeds the size limit.",
                "输入或文件超出大小上限。",
            ),
            Self::Disconnected => t.tr("The file service is unavailable.", "文件服务当前不可用。"),
            Self::Dirty => t.tr("Save or discard your edits first.", "请先保存或放弃修改。"),
            Self::Changed => t.tr(
                "Files changed. Check the selection and try again.",
                "文件已发生变化，请核对后重试。",
            ),
            Self::TrashUnavailable => {
                if cfg!(target_os = "macos") {
                    t.tr(
                        "Moving to Trash is unavailable here. Nothing was deleted.",
                        "当前无法移到废纸篓，文件未被删除。",
                    )
                } else if cfg!(target_os = "windows") {
                    t.tr(
                        "Moving to the Recycle Bin is unavailable here. Nothing was deleted.",
                        "当前无法移到回收站，文件未被删除。",
                    )
                } else {
                    t.tr(
                        "Moving to Trash is unavailable here. Nothing was deleted.",
                        "当前无法移到回收站，文件未被删除。",
                    )
                }
            }
            Self::TrashFailed => {
                if cfg!(target_os = "macos") {
                    t.tr(
                        "Couldn't move this item to Trash. Nothing was deleted.",
                        "无法将此项移到废纸篓，文件未被删除。",
                    )
                } else if cfg!(target_os = "windows") {
                    t.tr(
                        "Couldn't move this item to the Recycle Bin. Nothing was deleted.",
                        "无法将此项移到回收站，文件未被删除。",
                    )
                } else {
                    t.tr(
                        "Couldn't move this item to Trash. Nothing was deleted.",
                        "无法将此项移到回收站，文件未被删除。",
                    )
                }
            }
            Self::DeleteFailed => t.tr(
                "Couldn't permanently delete this item. Try again.",
                "无法永久删除此项，请重试。",
            ),
            Self::RevealUnavailable => {
                if cfg!(target_os = "macos") {
                    t.tr(
                        "Showing items in Finder is unavailable here.",
                        "当前无法在访达中定位此项。",
                    )
                } else if cfg!(target_os = "windows") {
                    t.tr(
                        "Showing items in Explorer is unavailable here.",
                        "当前无法在资源管理器中定位此项。",
                    )
                } else {
                    t.tr(
                        "Showing items in the file manager is unavailable here.",
                        "当前无法在文件管理器中定位此项。",
                    )
                }
            }
            Self::RevealFailed => {
                if cfg!(target_os = "macos") {
                    t.tr(
                        "Couldn't show this item in Finder.",
                        "无法在访达中显示此项。",
                    )
                } else if cfg!(target_os = "windows") {
                    t.tr(
                        "Couldn't show this item in Explorer.",
                        "无法在资源管理器中显示此项。",
                    )
                } else {
                    t.tr(
                        "Couldn't show this item in the file manager.",
                        "无法在文件管理器中显示此项。",
                    )
                }
            }
            Self::Failed => t.tr(
                "The file operation failed. Try again.",
                "文件操作失败，请重试。",
            ),
        }
    }
}

fn show_in_file_manager_label(t: Theme) -> &'static str {
    if cfg!(target_os = "macos") {
        t.tr("Show in Finder", "在访达中显示")
    } else if cfg!(target_os = "windows") {
        t.tr("Show in Explorer", "在资源管理器中显示")
    } else {
        t.tr("Show in the file manager", "在文件管理器中显示")
    }
}

fn move_to_trash_label(t: Theme) -> &'static str {
    if cfg!(target_os = "macos") {
        t.tr("Move to Trash", "移到废纸篓")
    } else if cfg!(target_os = "windows") {
        t.tr("Move to Recycle Bin", "移到回收站")
    } else {
        t.tr("Move to Trash", "移到回收站")
    }
}

fn move_to_trash_action_label(t: Theme) -> &'static str {
    if cfg!(target_os = "macos") {
        t.tr("Move to Trash…", "移到废纸篓…")
    } else if cfg!(target_os = "windows") {
        t.tr("Move to Recycle Bin…", "移到回收站…")
    } else {
        t.tr("Move to Trash…", "移到回收站…")
    }
}

fn to_trash_description(t: Theme) -> &'static str {
    if cfg!(target_os = "macos") {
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
    }
}

fn working_status_label(ws: &Workspace, busy: bool, t: Theme) -> Option<&'static str> {
    if let Some(permanently) = ws.deleting_mode() {
        return Some(if permanently {
            t.tr("Deleting permanently…", "正在永久删除…")
        } else if cfg!(target_os = "macos") {
            t.tr("Moving to Trash…", "正在移到废纸篓…")
        } else if cfg!(target_os = "windows") {
            t.tr("Moving to Recycle Bin…", "正在移到回收站…")
        } else {
            t.tr("Moving to Trash…", "正在移到回收站…")
        });
    }
    if ws.preparing_delete() {
        return Some(t.tr("Preparing delete…", "正在准备删除…"));
    }
    if ws.revealing() {
        return Some(if cfg!(target_os = "macos") {
            t.tr("Opening in Finder…", "正在访达中显示…")
        } else if cfg!(target_os = "windows") {
            t.tr("Opening in Explorer…", "正在资源管理器中显示…")
        } else {
            t.tr("Opening in file manager…", "正在文件管理器中显示…")
        });
    }
    if busy
        && !ws
            .pending
            .values()
            .any(|p| matches!(p.action, Action::Write { .. }))
    {
        return Some(t.tr("Working…", "正在处理…"));
    }
    None
}

fn reveal_doc_button(
    index: usize,
    path: String,
    revealing: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let label = show_in_file_manager_label(t);
    pane_btn(
        "live-doc-reveal-manager",
        Some("FolderOpenIcon"),
        label,
        false,
        revealing,
        t,
    )
    .role(Role::Button)
    .aria_label(label)
    .when(!revealing, |d| {
        d.on_click(cx.listener(move |this, _, _, cx| {
            reveal_in_file_manager(this, index, path.clone(), cx);
        }))
    })
}

fn tool(
    id: &'static str,
    glyph: &'static str,
    label: &'static str,
    active: bool,
    disabled: bool,
    t: Theme,
) -> Stateful<Div> {
    icon_tool_btn(id, glyph, active, disabled, t)
        .role(Role::Button)
        .aria_label(label)
        .when(!disabled, |d| {
            d.focusable()
                .tab_stop(true)
                .focus_visible(|s| s.border_1().border_color(t.c("focus-ring-color")))
        })
        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
}

fn hint(label: impl Into<SharedString>, t: Theme, error: bool) -> Div {
    div()
        .w_full()
        .min_w_0()
        .px(px(10.))
        .py(px(6.))
        .text_size(px(12.))
        .text_color(t.c(if error { "danger" } else { "text-tertiary" }))
        .child(label.into())
}

fn empty(label: impl Into<SharedString>, t: Theme) -> Div {
    empty_with_icon("Folder01Icon", t.c("text-disabled"), label, t)
}

fn empty_with_icon(
    glyph: &'static str,
    color: gpui::Hsla,
    label: impl Into<SharedString>,
    t: Theme,
) -> Div {
    col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .items_center()
        .justify_center()
        .gap(px(9.))
        .p(px(12.))
        .text_size(px(12.5))
        .text_color(t.c("text-tertiary"))
        .child(icon(glyph, 22., color))
        .child(label.into())
}

fn image_display_size(dimensions: (u32, u32), zoom_pct: Option<u16>) -> (f32, f32) {
    let (iw, ih) = (dimensions.0 as f32, dimensions.1 as f32);
    match zoom_pct {
        Some(pct) => {
            let scale = f32::from(pct) / 100.0;
            ((iw * scale).round().max(16.), (ih * scale).round().max(16.))
        }
        None => {
            let fit = (520.0 / iw).min(380.0 / ih).min(1.0);
            ((iw * fit).round().max(16.), (ih * fit).round().max(16.))
        }
    }
}

fn media_summary(media: &MediaDoc, t: Theme) -> (&'static str, String) {
    let title = match (media.reason, media.media_kind) {
        (PreviewReason::Animated, _) => t.tr(
            "Animated image preview is disabled for safety.",
            "为防止内存占用过高，暂不支持内联预览动图。",
        ),
        (PreviewReason::TooLarge, MediaKind::Image) => t.tr(
            "This image exceeds safe preview limits.",
            "此图片超出安全预览上限，无法内联显示。",
        ),
        (PreviewReason::TooLarge, _) => {
            t.tr("This file is too large to preview.", "文件过大，无法预览。")
        }
        (PreviewReason::Unsupported, MediaKind::Image) => t.tr(
            "This image cannot be previewed safely.",
            "无法安全预览此图片。",
        ),
        (PreviewReason::Unsupported, MediaKind::Audio) => t.tr(
            "Audio preview is not available in this pane.",
            "暂不支持在此面板内联播放音频。",
        ),
        (PreviewReason::Unsupported, MediaKind::Video) => t.tr(
            "Video preview is not available in this pane.",
            "暂不支持在此面板内联播放视频。",
        ),
        (PreviewReason::Unsupported, MediaKind::Document) => t.tr(
            "Document preview is not available in this pane.",
            "暂不支持在此面板内联预览文档。",
        ),
    };
    let mut parts = vec![media.mime_type.to_string()];
    if let Some((w, h)) = media.dimensions {
        parts.push(format!("{w} × {h}"));
    }
    let size_text = if let Some(limit) = media.limit
        && media.reason == PreviewReason::TooLarge
    {
        if t.zh {
            format!(
                "{}（压缩上限 {}）",
                format_bytes(media.size),
                format_bytes(limit)
            )
        } else {
            format!(
                "{} (limit {})",
                format_bytes(media.size),
                format_bytes(limit)
            )
        }
    } else {
        format_bytes(media.size)
    };
    parts.push(size_text);
    (title, parts.join(" · "))
}

pub(crate) fn stage(this: &Workbench, index: usize, t: Theme, cx: &mut Context<Workbench>) -> Div {
    let local_actions = supports_local_file_actions(this, index);
    let ui = &this.panes.files.per_project[index];
    let ws = &this.live_files.projects[&index];
    let Some(active) = ui.active_tab.and_then(|i| ui.tabs.get(i)) else {
        return empty(
            t.tr(
                "Select a file to inspect or edit",
                "选择一个文件开始查看或编辑",
            ),
            t,
        )
        .when(!ui.rail_open, |d| {
            d.child(
                pane_btn(
                    "live-show-files",
                    Some("FolderOpenIcon"),
                    t.tr("Show file list", "展开文件列表"),
                    false,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.panes.files.per_project[index].rail_open = true;
                    cx.notify();
                })),
            )
        });
    };
    let path = &active.path;
    let doc = ws.documents.get(path);
    let dirty = doc.is_some_and(Document::dirty);
    let saving = ws.saving(path);
    let text = if let Some(Document::Text(doc)) = doc {
        Some(doc)
    } else {
        None
    };
    let image = if let Some(Document::Image(doc)) = doc {
        Some(doc)
    } else {
        None
    };
    let markdown = is_markdown_path(path) && text.is_some_and(|doc| doc.size <= 64 * 1024);
    let preview = markdown && active.view_mode == DocViewMode::Preview;
    let disabled = ws.busy()
        || text
            .is_some_and(|doc| doc.error == Some(Failure::Conflict) || doc.disk_status.is_some());
    let copied = ui.copied_path.as_ref() == Some(path);
    let revealing = ws.revealing();
    let copy = path.clone();
    let reveal_path = path.clone();
    let reveal_mgr_path = path.clone();
    let mention_path = path.clone();
    let can_ref = can_reference_in_chat(this, index);
    let valid_ref_path = relative_path("", path).as_deref() == Some(path.as_str())
        && ws
            .tree
            .as_ref()
            .is_none_or(|tree| !matches!(tree.kind(path), Some(Kind::Folder | Kind::External)));
    let has_line_ref = !preview
        && text
            .and_then(|doc| active_editor_line_range(&doc.editor, cx))
            .is_some();
    let ref_enabled = can_ref.is_some() && valid_ref_path;
    let ref_label = if has_line_ref {
        t.tr("Reference line in chat", "引用行到聊天")
    } else {
        t.tr("Reference in chat", "引用到聊天")
    };
    let save_path = path.clone();
    let reload = path.clone();
    let zoom_out_path = path.clone();
    let zoom_reset_path = path.clone();
    let zoom_in_path = path.clone();
    let copy_img_path = path.clone();
    let zoom_label: SharedString = image
        .and_then(|img| img.zoom_pct)
        .map(|pct| SharedString::from(format!("{pct}%")))
        .unwrap_or_else(|| SharedString::from(t.tr("Fit", "适应")));

    let header = row()
        .flex_none()
        .h(px(34.))
        .w_full()
        .px(px(6.))
        .gap(px(3.))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .child(
            div()
                .id("live-copy-path")
                .role(Role::Button)
                .aria_label(t.tr("Copy path", "复制路径"))
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(4.))
                .py(px(4.))
                .px(px(5.))
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .tooltip({
                    let label = path.clone();
                    move |window, cx| Tooltip::new(label.clone()).build(window, cx)
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                    this.panes.files.per_project[index].copied_path = Some(copy.clone());
                    this.notice(this.theme.tr("Path copied", "已复制路径"), cx);
                    cx.notify();
                }))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_family(MONO_FONT)
                        .text_size(px(11.5))
                        .text_color(t.c("text-secondary"))
                        .child(path.clone()),
                )
                .child(icon(
                    if copied { "Tick02Icon" } else { "Copy01Icon" },
                    12.,
                    t.c("text-tertiary"),
                )),
        )
        .child(
            tool(
                "live-reveal-tree",
                "Gps01Icon",
                t.tr("Reveal in file tree", "在文件树中定位"),
                false,
                false,
                t,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                reveal_in_tree(this, index, &reveal_path, window, cx);
            })),
        )
        .when(local_actions && valid_ref_path, |d| {
            d.child(
                tool(
                    "live-stage-reveal-manager",
                    "FolderOpenIcon",
                    show_in_file_manager_label(t),
                    false,
                    revealing,
                    t,
                )
                .when(!revealing, |d| {
                    d.on_click(cx.listener(move |this, _, _, cx| {
                        reveal_in_file_manager(this, index, reveal_mgr_path.clone(), cx);
                    }))
                }),
            )
        })
        .child(
            tool(
                "live-mention-file",
                "AtIcon",
                ref_label,
                false,
                !ref_enabled,
                t,
            )
            .when_some(can_ref.filter(|_| valid_ref_path), |d, (owner, ws_root)| {
                d.on_click(cx.listener(move |this, _, window, cx| {
                    let lines = if !preview {
                        this.live_files
                            .projects
                            .get(&index)
                            .and_then(|ws| ws.documents.get(&mention_path))
                            .and_then(|doc| match doc {
                                Document::Text(text) => active_editor_line_range(&text.editor, cx),
                                _ => None,
                            })
                    } else {
                        None
                    };
                    reference_in_chat(
                        this,
                        index,
                        crate::composer::mentions::FileMentionRequest {
                            session: owner,
                            workspace: &ws_root,
                            path: &mention_path,
                            folder: false,
                            lines,
                        },
                        window,
                        cx,
                    );
                }))
            }),
        )
        .when(image.is_some(), |d| {
            d.child(
                tool(
                    "live-img-zoom-out",
                    "MinusSignIcon",
                    t.tr("Zoom out", "缩小"),
                    false,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(ws) = this.live_files.projects.get_mut(&index)
                        && let Some(Document::Image(img)) = ws.documents.get_mut(&zoom_out_path)
                    {
                        img.step_zoom(false);
                        cx.notify();
                    }
                })),
            )
            .child(
                div()
                    .id("live-img-zoom-reset")
                    .role(Role::Button)
                    .aria_label(t.tr("Reset zoom", "重置缩放"))
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.border_1().border_color(t.c("focus-ring-color")))
                    .px(px(5.))
                    .py(px(2.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .font_family(MONO_FONT)
                    .text_size(px(11.))
                    .text_color(t.c("text-secondary"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(ws) = this.live_files.projects.get_mut(&index)
                            && let Some(Document::Image(img)) =
                                ws.documents.get_mut(&zoom_reset_path)
                        {
                            img.reset_zoom();
                            cx.notify();
                        }
                    }))
                    .child(zoom_label.clone()),
            )
            .child(
                tool(
                    "live-img-zoom-in",
                    "PlusSignIcon",
                    t.tr("Zoom in", "放大"),
                    false,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(ws) = this.live_files.projects.get_mut(&index)
                        && let Some(Document::Image(img)) = ws.documents.get_mut(&zoom_in_path)
                    {
                        img.step_zoom(true);
                        cx.notify();
                    }
                })),
            )
            .child(
                tool(
                    "live-img-copy",
                    "Copy01Icon",
                    t.tr("Copy image", "复制图片"),
                    false,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(ws) = this.live_files.projects.get(&index)
                        && let Some(Document::Image(img)) = ws.documents.get(&copy_img_path)
                    {
                        let item = ClipboardItem {
                            entries: vec![ClipboardEntry::Image(img.gpui_image())],
                        };
                        cx.write_to_clipboard(item);
                        this.notice(this.theme.tr("Image copied", "已复制图片"), cx);
                    }
                })),
            )
        })
        .when(markdown, |d| {
            d.child(
                tool(
                    "live-source",
                    if preview { "CodeIcon" } else { "ViewIcon" },
                    if preview {
                        t.tr("Edit", "编辑")
                    } else {
                        t.tr("Preview", "预览")
                    },
                    preview,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let ui = &mut this.panes.files.per_project[index];
                    if let Some(tab) = ui.active_tab.and_then(|i| ui.tabs.get_mut(i)) {
                        tab.view_mode = if preview {
                            DocViewMode::Code
                        } else {
                            DocViewMode::Preview
                        };
                    }
                    cx.notify();
                })),
            )
        })
        .when(!preview && text.is_some(), |d| {
            d.child(
                tool(
                    "live-wrap",
                    "TextWrapIcon",
                    t.tr("Wrap lines", "自动换行"),
                    ui.soft_wrap,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    let ui = &mut this.panes.files.per_project[index];
                    ui.soft_wrap = !ui.soft_wrap;
                    for doc in this.live_files.projects[&index].documents.values() {
                        if let Document::Text(text) = doc {
                            text.editor.update(cx, |state, cx| {
                                state.set_soft_wrap(ui.soft_wrap, window, cx)
                            });
                        }
                    }
                    cx.notify();
                })),
            )
        })
        .child(
            tool(
                "live-reload",
                if dirty { "Undo02Icon" } else { "RefreshIcon" },
                if dirty {
                    t.tr("Discard edits and reload", "放弃修改并重新加载")
                } else {
                    t.tr("Reload", "重新加载")
                },
                false,
                saving,
                t,
            )
            .when(!saving, |d| {
                d.on_click(cx.listener(move |this, _, _, cx| {
                    if this.file_project_index() != Some(index) {
                        return;
                    }
                    let ws = this.live_files.projects.entry(index).or_default();
                    if ws.saving(&reload) {
                        return;
                    }
                    if ws.dirty_under(&reload) {
                        ws.confirm = Some(Confirm::Discard {
                            path: reload.clone(),
                            close: false,
                        });
                    } else {
                        ws.forget(&reload);
                    }
                    cx.notify();
                }))
            }),
        )
        .when(dirty || saving, |d| {
            d.child(
                pane_btn(
                    "live-save",
                    Some("FloppyDiskIcon"),
                    if saving {
                        t.tr("Saving…", "正在保存…")
                    } else {
                        t.tr("Save", "保存")
                    },
                    true,
                    disabled,
                    t,
                )
                .role(Role::Button)
                .aria_label(t.tr("Save", "保存"))
                .when(!disabled, |d| {
                    d.on_click(cx.listener(move |this, _, _, cx| {
                        save(this, index, &save_path, cx);
                    }))
                }),
            )
        });
    let key_path = path.clone();
    let mut stage = col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .h_full()
        .overflow_hidden()
        .bg(t.c("bg-surface"))
        .child(header)
        .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
            if crate::keys::matches_binding(&event.keystroke, "Mod+S") {
                cx.stop_propagation();
                save(this, index, &key_path, cx);
            }
        }));
    if let Some(Confirm::Discard {
        path: target,
        close,
    }) = &ws.confirm
        && target == path
    {
        stage = stage.child(discard(index, path.clone(), *close, t, cx));
    } else if let Some(Confirm::Overwrite {
        path: target,
        disk_version,
    }) = &ws.confirm
        && target == path
    {
        stage = stage.child(overwrite_prompt(
            index,
            path.clone(),
            disk_version.clone(),
            t,
            cx,
        ));
    }
    match doc {
        None => stage.child(empty(t.tr("Reading file…", "正在读取文件…"), t)),
        Some(Document::Failed(error)) => {
            let action_path = path.clone();
            let missing = *error == Failure::Missing;
            stage.child(
                empty_with_icon("Alert02Icon", t.c("danger"), error.message(t), t).child(
                    pane_btn(
                        if missing {
                            "live-doc-close"
                        } else {
                            "live-doc-retry"
                        },
                        Some(if missing {
                            "Cancel01Icon"
                        } else {
                            "RefreshIcon"
                        }),
                        if missing {
                            t.tr("Close tab", "关闭标签")
                        } else {
                            t.tr("Retry", "重试")
                        },
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if missing {
                            if let Some(idx) = this.panes.files.per_project[index]
                                .tabs
                                .iter()
                                .position(|tab| tab.path == action_path)
                            {
                                close_tab(this, index, idx, window, cx);
                            }
                        } else {
                            this.live_files
                                .projects
                                .entry(index)
                                .or_default()
                                .forget(&action_path);
                            cx.notify();
                        }
                    })),
                ),
            )
        }
        Some(Document::Image(img)) => {
            let (disp_w, disp_h) = image_display_size(img.dimensions, img.zoom_pct);
            let meta = format!(
                "{} · {} × {} · {}",
                img.format_label(),
                img.dimensions.0,
                img.dimensions.1,
                format_bytes(img.size)
            );
            stage
                .child(
                    div()
                        .id(("live-image-body", index))
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .overflow_y_scrollbar()
                        .bg(t.c("bg-code-block"))
                        .child(
                            div()
                                .w_full()
                                .min_h_full()
                                .p(px(16.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    div()
                                        .p(px(8.))
                                        .rounded(px(8.))
                                        .bg(t.c("bg-surface"))
                                        .border_1()
                                        .border_color(t.c("border-subtle"))
                                        .child(
                                            gpui::img(img.image.clone())
                                                .w(px(disp_w))
                                                .h(px(disp_h))
                                                .object_fit(ObjectFit::Contain),
                                        ),
                                ),
                        ),
                )
                .child(
                    row()
                        .flex_none()
                        .h(px(24.))
                        .w_full()
                        .px(px(10.))
                        .gap(px(8.))
                        .border_t_1()
                        .border_color(t.c("border-subtle"))
                        .text_size(px(11.))
                        .text_color(t.c("text-tertiary"))
                        .child(div().min_w_0().flex_1().truncate().child(meta))
                        .child(zoom_label),
                )
        }
        Some(Document::Media(media)) => {
            let (title, meta) = media_summary(media, t);
            let glyph = match media.media_kind {
                MediaKind::Image => "Image01Icon",
                MediaKind::Audio | MediaKind::Video | MediaKind::Document => "File01Icon",
            };
            stage.child(
                empty_with_icon(glyph, t.c("text-disabled"), title, t)
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(meta),
                    )
                    .when(local_actions && valid_ref_path, |d| {
                        d.child(reveal_doc_button(index, path.clone(), revealing, t, cx))
                    }),
            )
        }
        Some(Document::Binary(size)) => stage.child(
            empty_with_icon(
                "File01Icon",
                t.c("text-disabled"),
                t.tr(
                    "Binary file. No text preview.",
                    "二进制文件，无法预览文本。",
                ),
                t,
            )
            .child(format_bytes(*size))
            .when(local_actions && valid_ref_path, |d| {
                d.child(reveal_doc_button(index, path.clone(), revealing, t, cx))
            }),
        ),
        Some(Document::TooLarge { size, limit }) => {
            let detail = match limit {
                Some(limit) if t.zh => {
                    format!("{}（上限 {}）", format_bytes(*size), format_bytes(*limit))
                }
                Some(limit) => format!("{} (limit {})", format_bytes(*size), format_bytes(*limit)),
                None => format_bytes(*size),
            };
            stage.child(
                empty_with_icon(
                    "File01Icon",
                    t.c("text-disabled"),
                    t.tr("This file is too large to preview.", "文件过大，无法预览。"),
                    t,
                )
                .child(detail)
                .when(local_actions && valid_ref_path, |d| {
                    d.child(reveal_doc_button(index, path.clone(), revealing, t, cx))
                }),
            )
        }
        Some(Document::Text(text)) => {
            if text.error == Some(Failure::Conflict) || text.disk_status.is_some() {
                let copy_edits_path = path.clone();
                let reload_conflict_path = path.clone();
                let keep_path = path.clone();
                let probe_path = path.clone();
                let overwrite_target = text
                    .disk_status
                    .as_ref()
                    .and_then(DiskStatus::overwrite_version)
                    .filter(|_| {
                        !saving
                            && !ws.busy()
                            && text.dirty
                            && text.version.is_some()
                            && !text.redacted
                    })
                    .map(str::to_owned);
                let show_retry_probe =
                    matches!(text.disk_status, None | Some(DiskStatus::ProbeFailed(_)))
                        && text.dirty
                        && !saving
                        && !ws.probing(path);
                let banner_msg: SharedString = match &text.disk_status {
                    Some(DiskStatus::Probing) => t
                        .tr("Checking disk version…", "正在检查磁盘版本…")
                        .into(),
                    Some(DiskStatus::Changed { disk_version, size }) => {
                        let short = short_version(disk_version);
                        let sz = format_bytes(*size);
                        if t.zh {
                            format!(
                                "磁盘文件已更改（版本 {short} · {sz}）。可重新加载，或确认保留你的修改。"
                            )
                            .into()
                        } else {
                            format!(
                                "Changed on disk ({short} · {sz}). Reload or confirm to keep your edits."
                            )
                            .into()
                        }
                    }
                    Some(DiskStatus::ReadOnly { redacted: true }) => t
                        .tr(
                            "Changed on disk and now contains hidden secrets (read-only). Copy your edits.",
                            "磁盘文件已更改且含敏感内容（只读），禁止覆盖，请先复制你的修改。",
                        )
                        .into(),
                    Some(DiskStatus::ReadOnly { redacted: false }) => t
                        .tr(
                            "Changed on disk and is now read-only. Copy your edits before reloading.",
                            "磁盘文件已变为只读，无法覆盖，请先复制你的修改。",
                        )
                        .into(),
                    Some(DiskStatus::NonText) => t
                        .tr(
                            "Changed on disk to a binary or oversized file. Copy your edits.",
                            "磁盘文件已变为二进制或超大文件，无法覆盖，请先复制你的修改。",
                        )
                        .into(),
                    Some(DiskStatus::Missing) => t
                        .tr(
                            "File was removed on disk. Copy your edits before closing.",
                            "磁盘文件已被移除，无法覆盖，请先复制你的修改。",
                        )
                        .into(),
                    Some(DiskStatus::ProbeFailed(_)) => t
                        .tr(
                            "Could not check disk version. Copy your edits or retry check.",
                            "无法检查磁盘版本，请先复制修改或重新检查。",
                        )
                        .into(),
                    None => Failure::Conflict.message(t).into(),
                };
                stage = stage.child(
                    col()
                        .w_full()
                        .flex_none()
                        .px(px(10.))
                        .py(px(7.))
                        .gap(px(6.))
                        .bg(t.c("bg-subtle"))
                        .border_b_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            row()
                                .w_full()
                                .gap(px(6.))
                                .child(icon("Alert02Icon", 13., t.c("warning")))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(12.))
                                        .text_color(t.c("text-primary"))
                                        .child(banner_msg),
                                ),
                        )
                        .child(
                            row()
                                .flex_wrap()
                                .gap(px(6.))
                                .when_some(overwrite_target, |d, disk_version| {
                                    d.child(
                                        pane_btn(
                                            "live-conflict-keep",
                                            Some("FloppyDiskIcon"),
                                            t.tr("Keep my edits…", "保留我的修改…"),
                                            true,
                                            false,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                if this.file_project_index() != Some(index) {
                                                    return;
                                                }
                                                let ws = this
                                                    .live_files
                                                    .projects
                                                    .entry(index)
                                                    .or_default();
                                                if ws.busy() {
                                                    return;
                                                }
                                                ws.confirm = Some(Confirm::Overwrite {
                                                    path: keep_path.clone(),
                                                    disk_version: disk_version.clone(),
                                                });
                                                cx.notify();
                                            }),
                                        ),
                                    )
                                })
                                .when(show_retry_probe, |d| {
                                    d.child(
                                        pane_btn(
                                            "live-conflict-probe",
                                            Some("RefreshIcon"),
                                            t.tr("Check disk", "检查磁盘"),
                                            false,
                                            false,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                retry_probe(this, index, &probe_path, cx);
                                            }),
                                        ),
                                    )
                                })
                                .child(
                                    pane_btn(
                                        "live-copy-edits",
                                        Some("Copy01Icon"),
                                        t.tr("Copy my edits", "复制我的修改"),
                                        false,
                                        false,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            if let Some(ws) = this.live_files.projects.get(&index)
                                                && let Some(Document::Text(doc)) =
                                                    ws.documents.get(&copy_edits_path)
                                            {
                                                let content =
                                                    doc.editor.read(cx).value().to_string();
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    content,
                                                ));
                                                this.notice(
                                                    this.theme.tr(
                                                        "Edits copied to clipboard",
                                                        "已复制修改内容到剪贴板",
                                                    ),
                                                    cx,
                                                );
                                            }
                                        },
                                    )),
                                )
                                .child(
                                    pane_btn(
                                        "live-conflict-reload",
                                        Some("RotateClockwiseIcon"),
                                        t.tr("Reload from disk", "从磁盘重新加载"),
                                        false,
                                        false,
                                        t,
                                    )
                                    .text_color(t.c("danger"))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            if this.file_project_index() != Some(index) {
                                                return;
                                            }
                                            let ws =
                                                this.live_files.projects.entry(index).or_default();
                                            ws.confirm = Some(Confirm::Discard {
                                                path: reload_conflict_path.clone(),
                                                close: false,
                                            });
                                            cx.notify();
                                        },
                                    )),
                                ),
                        ),
                );
            } else if let Some(error) = text.error {
                stage = stage.child(hint(error.message(t), t, true));
            }
            if text.redacted {
                stage = stage.child(hint(
                    t.tr(
                        "Sensitive values hidden. Read-only.",
                        "已隐藏敏感内容，仅供阅读。",
                    ),
                    t,
                    false,
                ));
            }
            let body = if preview {
                let content = if text.dirty {
                    text.editor.read(cx).value()
                } else {
                    text.baseline.clone()
                };
                let image_root = local_actions
                    .then(|| std::path::PathBuf::from(&this.panes.projects[index].key));
                let image_dir = image_root
                    .as_deref()
                    .and_then(|root| root.join(path).parent().map(std::path::Path::to_path_buf));
                let scope = preview_scope(index, path);
                div()
                    .id(("live-markdown", index))
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .bg(t.c("bg-surface"))
                    .overflow_y_scrollbar()
                    .child(render_file_preview(
                        &content,
                        FilePreviewOptions {
                            scope,
                            body_font: this.settings.prose_family(),
                            mono_font: this.settings.code_family(),
                            image_directory: image_dir.as_deref(),
                            image_root: image_root.as_deref(),
                        },
                        t,
                        cx,
                    ))
                    .into_any_element()
            } else {
                let gutter = GutterStyle::default()
                    .with_gap(px(10.))
                    .with_line_number_font_family(this.settings.code_family())
                    .with_line_number_font_size(px(this.settings.code_px() - 1.))
                    .with_line_number_color(crate::settings::themes::syntax_color(
                        t,
                        "gutter",
                        "syntax-comment",
                    ))
                    .with_active_line_number_color(t.c("text-primary"));
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .bg(t.c("bg-code-block"))
                    .child(
                        Editor::new(&text.editor)
                            .readonly(text.version.is_none() || (ws.busy() && !saving))
                            .gutter_style(gutter)
                            .with_size(Size::Small)
                            .appearance(false)
                            .bordered(false)
                            .font(this.settings.code_font())
                            .text_size(px(this.settings.code_px()))
                            .text_color(crate::settings::themes::syntax_color(
                                t,
                                "editor",
                                "text-primary",
                            ))
                            .size_full(),
                    )
                    .into_any_element()
            };
            let status = if text.version.is_none() {
                t.tr("Read-only", "只读")
            } else if saving {
                t.tr("Saving…", "正在保存…")
            } else if dirty {
                t.tr("Unsaved changes", "有未保存的更改")
            } else {
                "UTF-8"
            };
            stage.child(body).child(
                row()
                    .flex_none()
                    .h(px(24.))
                    .w_full()
                    .px(px(10.))
                    .gap(px(8.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .text_size(px(11.))
                    .text_color(t.c("text-tertiary"))
                    .child(div().min_w_0().flex_1().truncate().child(format!(
                        "{} · {}",
                        infer_language(path),
                        format_bytes(text.size)
                    )))
                    .child(status),
            )
        }
    }
}

fn discard(index: usize, path: String, close: bool, t: Theme, cx: &mut Context<Workbench>) -> Div {
    col().w_full().flex_none().px(px(8.)).py(px(6.)).gap(px(5.))
        .bg(t.c("bg-subtle")).text_size(px(12.)).text_color(t.c("text-primary"))
        .child(t.tr("Discard your unsaved changes?", "放弃未保存的更改？"))
        .child(row().gap(px(6.))
            .child(cancel(index, t, cx))
            .child(pane_btn("live-discard", None, t.tr("Discard", "放弃更改"), false, false, t)
                .role(Role::Button).aria_label(t.tr("Discard", "放弃更改"))
                .text_color(t.c("danger")).on_click(cx.listener(move |this, _, window, cx| {
                    if this.file_project_index() != Some(index) {
                        return;
                    }
                    let ws = this.live_files.projects.entry(index).or_default();
                    if ws.busy() || !matches!(&ws.confirm, Some(Confirm::Discard { path: target, .. }) if *target == path) {
                        return;
                    }
                    ws.confirm = None;
                    ws.forget(&path);
                    if close && let Some(idx) = this.panes.files.per_project[index].tabs.iter().position(|tab| tab.path == path) {
                        close_tab(this, index, idx, window, cx);
                    }
                    cx.notify();
                }))))
}

fn overwrite_prompt(
    index: usize,
    path: String,
    disk_version: String,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let short = short_version(&disk_version).to_owned();
    let prompt_text = if t.zh {
        format!("确认用你的修改覆盖磁盘版本 {short}？外部修改将被替换；若磁盘再次变化将拒绝写入。")
    } else {
        format!(
            "Overwrite disk version {short} with your edits? External changes will be replaced; further disk changes will block the write."
        )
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
        .child(prompt_text)
        .child(
            row().gap(px(6.)).child(cancel(index, t, cx)).child(
                pane_btn(
                    "live-overwrite-confirm",
                    Some("FloppyDiskIcon"),
                    t.tr("Overwrite file", "确认覆盖"),
                    true,
                    false,
                    t,
                )
                .role(Role::Button)
                .aria_label(t.tr("Overwrite file", "确认覆盖"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    overwrite_confirmed(this, index, &path, &disk_version, cx);
                })),
            ),
        )
}

fn cancel(index: usize, t: Theme, cx: &mut Context<Workbench>) -> Stateful<Div> {
    pane_btn("live-cancel", None, t.tr("Cancel", "取消"), false, false, t).on_click(cx.listener(
        move |this, _, _, cx| {
            let ws = this.live_files.projects.entry(index).or_default();
            ws.cancel_delete();
            ws.confirm = None;
            cx.notify();
        },
    ))
}

struct DeletePrompt {
    path: String,
    permanently: bool,
    allow_local: bool,
    busy: bool,
}

fn delete_prompt(index: usize, prompt: DeletePrompt, t: Theme, cx: &mut Context<Workbench>) -> Div {
    let DeletePrompt {
        path,
        permanently,
        allow_local,
        busy,
    } = prompt;
    let name = file_name(&path);
    let title: SharedString = if permanently {
        if t.zh {
            format!("永久删除“{name}”？").into()
        } else {
            format!("Permanently delete “{name}”?").into()
        }
    } else if t.zh {
        format!("删除“{name}”？").into()
    } else {
        format!("Delete “{name}”?").into()
    };
    let description = if permanently {
        t.tr(
            "This item and its contents will be deleted permanently. This cannot be undone.",
            "将永久删除此项及其全部内容，此操作无法撤销。",
        )
    } else {
        to_trash_description(t)
    };
    let confirm_label = if permanently {
        t.tr("Delete permanently", "永久删除")
    } else {
        move_to_trash_label(t)
    };
    let confirm_path = path.clone();
    let switch_path = path.clone();
    let tip_path = path.clone();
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
        .child(
            div()
                .id("live-delete-path")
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
                .tooltip(move |window, cx| Tooltip::new(tip_path.clone()).build(window, cx))
                .child(path),
        )
        .child(
            row()
                .w_full()
                .flex_wrap()
                .gap(px(5.))
                .child(cancel(index, t, cx))
                .child(
                    pane_btn("live-delete-confirm", None, confirm_label, false, busy, t)
                        .role(Role::Button)
                        .aria_label(confirm_label)
                        .text_color(t.c("danger"))
                        .when(permanently, |d| d.border_color(t.c("danger")))
                        .when(!busy, |d| {
                            d.on_click(cx.listener(move |this, _, _, cx| {
                                confirm_delete(this, index, confirm_path.clone(), permanently, cx);
                            }))
                        }),
                )
                .when(!permanently && allow_local, |d| {
                    let switch_label = t.tr("Delete permanently…", "改为永久删除…");
                    d.child(
                        pane_btn(
                            "live-delete-permanent-switch",
                            None,
                            switch_label,
                            false,
                            busy,
                            t,
                        )
                        .role(Role::Button)
                        .aria_label(switch_label)
                        .text_color(t.c("text-secondary"))
                        .when(!busy, |d| {
                            d.on_click(cx.listener(move |this, _, _, cx| {
                                request_delete_prepare(this, index, switch_path.clone(), true, cx);
                            }))
                        }),
                    )
                }),
        )
}

#[derive(Clone, Copy)]
enum Tool {
    File,
    Folder,
    Duplicate,
    Copy,
    Cut,
    Paste,
    CopyPath,
    Rename,
    Delete,
    Refresh,
    Collapse,
    Ignored,
}

fn activate(
    this: &mut Workbench,
    index: usize,
    tool: Tool,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let local_actions = supports_local_file_actions(this, index);
    let ui = &mut this.panes.files.per_project[index];
    let ws = this.live_files.projects.entry(index).or_default();
    if ws.busy() {
        return;
    }
    ws.error = None;
    ws.cancel_delete();
    ws.confirm = None;
    ui.tree_edit = None;
    let selected = ui.selected_path.clone().unwrap_or_default();
    let kind = ws.tree.as_ref().and_then(|tree| tree.kind(&selected));
    let parent = match kind {
        Some(Kind::Folder) => selected.clone(),
        Some(Kind::File) => parent_folder(&selected).to_owned(),
        _ => String::new(),
    };
    let valid_entry = kind.is_some() && kind != Some(Kind::External);
    match tool {
        Tool::Refresh => ws.reset_tree(),
        Tool::Collapse => {
            ui.expanded_folders.clear();
            ui.selected_path = None;
        }
        Tool::Ignored => {
            ui.show_ignored = !ui.show_ignored;
            ui.selected_path = None;
        }
        Tool::Duplicate if valid_entry => {
            if ws.dirty_under(&selected) {
                ws.error = Some(Failure::Dirty);
            } else {
                let folder = parent_folder(&selected).to_owned();
                this.files_request(
                    index,
                    Action::Copy {
                        folder: folder.clone(),
                    },
                    json!({"action": "copy", "paths": [selected], "folder": folder}),
                    cx,
                );
            }
        }
        Tool::Copy if valid_entry => {
            set_clipboard(this, index, selected, false, cx);
            return;
        }
        Tool::Cut if valid_entry => {
            set_clipboard(this, index, selected, true, cx);
            return;
        }
        Tool::Paste => {
            paste_clipboard(this, index, parent, cx);
            return;
        }
        Tool::CopyPath if valid_entry => {
            cx.write_to_clipboard(ClipboardItem::new_string(selected));
            this.notice(this.theme.tr("Relative path copied", "已复制相对路径"), cx);
            return;
        }
        Tool::Delete if valid_entry => {
            request_delete_prepare(this, index, selected, !local_actions, cx);
            return;
        }
        Tool::File | Tool::Folder | Tool::Rename => {
            let name = if matches!(tool, Tool::Rename) {
                if !valid_entry {
                    return;
                }
                ui.tree_edit = Some(TreeEditKind::Rename {
                    path: selected.clone(),
                });
                file_name(&selected).to_owned()
            } else {
                ui.tree_edit = Some(if matches!(tool, Tool::File) {
                    TreeEditKind::NewFile { folder: parent }
                } else {
                    TreeEditKind::NewFolder { folder: parent }
                });
                String::new()
            };
            if let Some(input) = &ui.draft_input {
                input.update(cx, |s, cx| {
                    s.set_value(name, window, cx);
                    s.focus(window, cx);
                });
            }
        }
        Tool::Duplicate | Tool::Copy | Tool::Cut | Tool::CopyPath | Tool::Delete => {}
    }
    cx.notify();
}

fn render_search_results(
    ws: &Workspace,
    index: usize,
    raw_query: &str,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let trimmed = raw_query.trim();
    if trimmed.is_empty() {
        return hint(
            t.tr(
                "Type to search file contents.",
                "输入关键词以搜索文件内容。",
            ),
            t,
            false,
        );
    }
    match &ws.search.status {
        SearchStatus::Idle | SearchStatus::Searching => {
            hint(t.tr("Searching…", "正在搜索…"), t, false)
        }
        SearchStatus::Failed(error) => col()
            .w_full()
            .px(px(6.))
            .gap(px(4.))
            .child(hint(error.message(t), t, true))
            .child(
                div().px(px(4.)).child(
                    pane_btn(
                        "live-search-retry",
                        Some("RefreshIcon"),
                        t.tr("Retry", "重试"),
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        schedule_search(this, index, true, cx);
                    })),
                ),
            ),
        SearchStatus::Ready {
            rows,
            match_count,
            truncated,
        } => {
            if rows.is_empty() {
                let msg = if t.zh {
                    format!("未找到包含“{}”的内容。", ws.search.query)
                } else {
                    format!("No matches for “{}”.", ws.search.query)
                };
                return hint(msg, t, false);
            }
            let rows = rows.clone();
            let query = ws.search.query.clone();
            let active_hit = ws.search.active_hit;
            let weak = cx.weak_entity();
            let list = uniform_list(
                ("live-search-list", index),
                rows.len(),
                move |range, _, _| {
                    range
                        .map(|i| match &rows[i] {
                            SearchRow::File { path, count } => {
                                let label = path.clone();
                                div()
                                    .id(("live-search-file", i))
                                    .w_full()
                                    .h(px(26.))
                                    .flex()
                                    .items_center()
                                    .px(px(6.))
                                    .gap(px(5.))
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .tooltip({
                                        let tip = label.clone();
                                        move |window, cx| {
                                            Tooltip::new(tip.clone()).build(window, cx)
                                        }
                                    })
                                    .child(file_kind_icon(&label, t))
                                    .child(div().min_w_0().flex_1().truncate().child(label))
                                    .child(
                                        div()
                                            .flex_none()
                                            .px(px(4.))
                                            .rounded(px(4.))
                                            .bg(t.c("bg-subtle"))
                                            .font_family(MONO_FONT)
                                            .text_size(px(10.5))
                                            .text_color(t.c("text-tertiary"))
                                            .child(count.to_string()),
                                    )
                            }
                            SearchRow::Line { path, line, text } => {
                                let open_path = path.clone();
                                let line_no = *line;
                                let trimmed_line = text.trim();
                                let snippet: AnyElement = if let Some((before, hit, after)) =
                                    split_highlight(trimmed_line, &query)
                                {
                                    row()
                                        .min_w_0()
                                        .flex_1()
                                        .overflow_hidden()
                                        .font_family(MONO_FONT)
                                        .text_size(px(11.5))
                                        .text_color(t.c("text-secondary"))
                                        .when(!before.is_empty(), |d| d.child(before.to_owned()))
                                        .child(
                                            div()
                                                .px(px(2.))
                                                .rounded(px(2.))
                                                .bg(t.c("mark"))
                                                .text_color(t.c("text-primary"))
                                                .child(hit.to_owned()),
                                        )
                                        .when(!after.is_empty(), |d| d.child(after.to_owned()))
                                        .into_any_element()
                                } else {
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .truncate()
                                        .font_family(MONO_FONT)
                                        .text_size(px(11.5))
                                        .text_color(t.c("text-secondary"))
                                        .child(trimmed_line.to_owned())
                                        .into_any_element()
                                };
                                let weak = weak.clone();
                                let tip = text.clone();
                                let is_active_hit = active_hit == Some(i);
                                div()
                                    .id(("live-search-hit", i))
                                    .role(Role::Button)
                                    .aria_label(format!("{path}:{line_no}"))
                                    .w_full()
                                    .h(px(26.))
                                    .flex()
                                    .items_center()
                                    .pl(px(10.))
                                    .pr(px(6.))
                                    .gap(px(6.))
                                    .rounded(px(5.))
                                    .cursor_pointer()
                                    .when(is_active_hit, |d| d.bg(t.c("bg-selected")))
                                    .when(!is_active_hit, |d| d.hover(|s| s.bg(t.c("bg-hover"))))
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(tip.clone()).build(window, cx)
                                    })
                                    .on_click(move |event, window, cx| {
                                        _ = weak.update(cx, |this, cx| {
                                            if let Some(ws) =
                                                this.live_files.projects.get_mut(&index)
                                            {
                                                ws.search.active_hit = Some(i);
                                            }
                                            this.open_live_file_at_line(
                                                &open_path,
                                                line_no,
                                                is_double_click(event),
                                                window,
                                                cx,
                                            );
                                        });
                                    })
                                    .child(
                                        div()
                                            .flex_none()
                                            .w(px(32.))
                                            .font_family(MONO_FONT)
                                            .text_size(px(11.))
                                            .text_color(t.c("text-disabled"))
                                            .child(format!("{line_no:>3}")),
                                    )
                                    .child(snippet)
                            }
                        })
                        .collect::<Vec<_>>()
                },
            )
            .track_scroll(&ws.search.scroll)
            .w_full()
            .h_full();
            let mut body = col()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(div().flex_1().min_h_0().w_full().px(px(4.)).child(list));
            if *truncated {
                let more = if t.zh {
                    format!("仅显示前 {match_count} 条匹配结果。")
                } else {
                    format!("Showing first {match_count} matches.")
                };
                body = body.child(hint(more, t, false));
            }
            body
        }
    }
}

pub(crate) fn rail(
    this: &mut Workbench,
    index: usize,
    width: f32,
    wide: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let can_ref = can_reference_in_chat(this, index);
    let local_actions = supports_local_file_actions(this, index);
    let ui = &this.panes.files.per_project[index];
    let ws = this.live_files.projects.entry(index).or_default();
    let selected_path = ui.selected_path.clone();
    let selected = selected_path
        .as_deref()
        .and_then(|path| ws.tree.as_ref()?.kind(path));
    let valid_selection = selected.is_some() && selected != Some(Kind::External);
    let clipboard = ws.clipboard.clone();
    let search_mode = ui.search_mode;
    let busy = ws.busy();
    let revealing = ws.revealing();

    let mut header = row()
        .flex_none()
        .w_full()
        .h(px(32.))
        .px(px(5.))
        .gap(px(1.))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .pl(px(4.))
                .truncate()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-primary"))
                .child(t.tr("Files", "文件")),
        );
    for (action, id, glyph, label, disabled) in [
        (
            Tool::File,
            "live-new-file",
            "FileAddIcon",
            t.tr("New file", "新建文件"),
            false,
        ),
        (
            Tool::Folder,
            "live-new-folder",
            "FolderAddIcon",
            t.tr("New folder", "新建文件夹"),
            false,
        ),
        (
            Tool::Refresh,
            "live-refresh",
            "RefreshIcon",
            t.tr("Refresh", "刷新"),
            false,
        ),
        (
            Tool::Collapse,
            "live-collapse",
            "MinusSignSquareIcon",
            t.tr("Collapse all", "全部折叠"),
            false,
        ),
        (
            Tool::Ignored,
            "live-ignored",
            "ViewIcon",
            t.tr("Show ignored files", "显示被忽略的文件"),
            false,
        ),
    ] {
        let disabled = disabled || busy;
        header = header.child(
            tool(
                id,
                glyph,
                label,
                matches!(action, Tool::Ignored) && ui.show_ignored,
                disabled,
                t,
            )
            .when(!disabled, |d| {
                d.on_click(cx.listener(move |this, _, window, cx| {
                    activate(this, index, action, window, cx);
                }))
            }),
        );
    }
    if !wide {
        header = header.child(
            tool(
                "live-rail-close",
                "Cancel01Icon",
                t.tr("Close file list", "收起文件列表"),
                false,
                false,
                t,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.panes.files.per_project[index].rail_open = false;
                cx.notify();
            })),
        );
    }

    let mut rail = col()
        .w(px(width))
        .h_full()
        .flex_none()
        .min_h_0()
        .overflow_hidden()
        .bg(t.c("bg-app"))
        .child(header);

    let raw_query = ui
        .search_input
        .as_ref()
        .map(|input| input.read(cx).value().to_string())
        .unwrap_or_default();
    let query = raw_query.trim().to_lowercase();

    if search_mode == SearchMode::File
        && let Some(tree) = &ws.tree
    {
        if ws.visible.as_ref().is_none_or(|visible| {
            visible.expanded != ui.expanded_folders
                || visible.query != query
                || visible.show_ignored != ui.show_ignored
        }) {
            let (built, total) = rows(tree, ui, &ws.folder_errors, &query);
            ws.filter_total = total;
            ws.filter_cursor = if built.is_empty() {
                0
            } else {
                ws.filter_cursor.min(built.len() - 1)
            };
            ws.visible = Some(Visible {
                expanded: ui.expanded_folders.clone(),
                query: query.clone(),
                show_ignored: ui.show_ignored,
                rows: built.into(),
            });
        } else if let Some(visible) = &ws.visible {
            ws.filter_cursor = if visible.rows.is_empty() {
                0
            } else {
                ws.filter_cursor.min(visible.rows.len() - 1)
            };
        }
    }

    let count_badge: Option<(String, bool)> = match search_mode {
        SearchMode::File if !query.is_empty() && ws.tree.is_some() => {
            if ws.filter_total == 0 {
                Some(("0".to_owned(), true))
            } else {
                Some((
                    format!("{}/{}", ws.filter_cursor + 1, ws.filter_total),
                    false,
                ))
            }
        }
        SearchMode::Content => {
            if let Some((cur, total, truncated)) = ws.search.hit_position() {
                Some((
                    if truncated {
                        format!("{cur}/{total}+")
                    } else {
                        format!("{cur}/{total}")
                    },
                    false,
                ))
            } else if matches!(ws.search.status, SearchStatus::Ready { match_count: 0, .. })
                && !raw_query.trim().is_empty()
            {
                Some(("0".to_owned(), true))
            } else {
                None
            }
        }
        _ => None,
    };

    if let Some(input) = &ui.search_input {
        let clear = input.clone();
        let key_input = input.clone();
        let file_input = input.clone();
        let content_input = input.clone();
        rail = rail.child(
            row()
                .w_full()
                .flex_none()
                .p(px(6.))
                .gap(px(4.))
                .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    handle_search_keydown(this, index, &key_input, event, window, cx);
                }))
                .child(
                    row()
                        .min_w_0()
                        .flex_1()
                        .h(px(28.))
                        .pl(px(6.))
                        .pr(px(3.))
                        .gap(px(4.))
                        .rounded(px(7.))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .bg(t.c("bg-surface"))
                        .child(icon("Search01Icon", 13., t.c("text-tertiary")))
                        .child(
                            div().flex_1().min_w_0().child(
                                Input::new(input)
                                    .with_size(Size::XSmall)
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false)
                                    .text_size(px(12.))
                                    .text_color(t.c("text-primary")),
                            ),
                        )
                        .when_some(count_badge, |d, (label, empty_hit)| {
                            d.child(
                                div()
                                    .flex_none()
                                    .px(px(3.))
                                    .font_family(MONO_FONT)
                                    .text_size(px(10.5))
                                    .text_color(t.c(if empty_hit {
                                        "danger"
                                    } else {
                                        "text-tertiary"
                                    }))
                                    .child(label),
                            )
                        })
                        .when(!raw_query.is_empty(), |d| {
                            d.child(
                                icon_tool_btn("live-clear", "Cancel01Icon", false, false, t)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        clear.update(cx, |s, cx| s.set_value("", window, cx));
                                        let ws = this.live_files.projects.entry(index).or_default();
                                        ws.cancel_searches();
                                        ws.search.clear();
                                        ws.filter_cursor = 0;
                                        ws.filter_total = 0;
                                        cx.notify();
                                    })),
                            )
                        })
                        .child(
                            row()
                                .flex_none()
                                .p(px(1.5))
                                .gap(px(1.))
                                .rounded(px(5.))
                                .bg(t.c("bg-hover"))
                                .child(mode_chip(
                                    "live-mode-file",
                                    t.tr("Files", "文件"),
                                    search_mode == SearchMode::File,
                                    t,
                                    cx.listener(move |this, _, window, cx| {
                                        this.panes.files.per_project[index].search_mode =
                                            SearchMode::File;
                                        let pl = this.theme.tr(
                                            "Filter files, or ? for content…",
                                            "筛选文件名，或输入 ? 搜内容…",
                                        );
                                        file_input.update(cx, |s, cx| {
                                            s.set_placeholder(pl, window, cx);
                                            s.focus(window, cx);
                                        });
                                        cx.notify();
                                    }),
                                ))
                                .child(mode_chip(
                                    "live-mode-content",
                                    t.tr("Content", "内容"),
                                    search_mode == SearchMode::Content,
                                    t,
                                    cx.listener(move |this, _, window, cx| {
                                        this.panes.files.per_project[index].search_mode =
                                            SearchMode::Content;
                                        let pl =
                                            this.theme.tr("Search in files…", "在文件内容中搜索…");
                                        content_input.update(cx, |s, cx| {
                                            s.set_placeholder(pl, window, cx);
                                            s.focus(window, cx);
                                        });
                                        schedule_search(this, index, true, cx);
                                    }),
                                )),
                        ),
                ),
        );
    }

    // Contextual selection and file-clipboard bar keeps narrow drawers clean while
    // exposing local reveal, duplicate, copy/cut/paste, relative path copy, rename and delete.
    if search_mode == SearchMode::File && (valid_selection || clipboard.is_some()) {
        let mut bar = col()
            .flex_none()
            .w_full()
            .min_w_0()
            .px(px(6.))
            .pb(px(4.))
            .gap(px(3.));
        if valid_selection && let Some(sel) = selected_path.as_deref() {
            let is_folder = selected == Some(Kind::Folder);
            let sel_tip = sel.to_owned();
            let sel_reveal = sel.to_owned();
            let delete_label = if local_actions {
                move_to_trash_action_label(t)
            } else {
                t.tr("Delete permanently…", "永久删除…")
            };
            bar = bar.child(
                col()
                    .w_full()
                    .min_w_0()
                    .px(px(6.))
                    .py(px(4.))
                    .gap(px(4.))
                    .rounded(px(6.))
                    .bg(t.c("bg-subtle"))
                    .child(
                        row()
                            .w_full()
                            .min_w_0()
                            .gap(px(5.))
                            .child(if is_folder {
                                icon("Folder01Icon", 13., t.c("text-secondary"))
                                    .for_path(sel, true, false)
                            } else {
                                file_kind_icon(sel, t)
                            })
                            .child(
                                div()
                                    .id("live-selection-name")
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.))
                                    .text_color(t.c("text-secondary"))
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(sel_tip.clone()).build(window, cx)
                                    })
                                    .child(file_name(sel).to_owned()),
                            ),
                    )
                    .child(
                        row()
                            .w_full()
                            .flex_wrap()
                            .gap(px(2.))
                            .when(local_actions, |d| {
                                d.child(
                                    tool(
                                        "live-reveal-manager",
                                        "FolderOpenIcon",
                                        show_in_file_manager_label(t),
                                        false,
                                        revealing,
                                        t,
                                    )
                                    .when(!revealing, |d| {
                                        d.on_click(cx.listener(move |this, _, _, cx| {
                                            reveal_in_file_manager(
                                                this,
                                                index,
                                                sel_reveal.clone(),
                                                cx,
                                            );
                                        }))
                                    }),
                                )
                            })
                            .child(
                                tool(
                                    "live-duplicate",
                                    "Copy01Icon",
                                    t.tr("Duplicate", "创建副本"),
                                    false,
                                    busy,
                                    t,
                                )
                                .when(!busy, |d| {
                                    d.on_click(cx.listener(move |this, _, window, cx| {
                                        activate(this, index, Tool::Duplicate, window, cx);
                                    }))
                                }),
                            )
                            .child(
                                tool(
                                    "live-cut",
                                    "Scissor01Icon",
                                    t.tr("Cut", "剪切"),
                                    clipboard.as_ref().is_some_and(|c| c.cut && c.path == sel),
                                    busy,
                                    t,
                                )
                                .when(!busy, |d| {
                                    d.on_click(cx.listener(move |this, _, window, cx| {
                                        activate(this, index, Tool::Cut, window, cx);
                                    }))
                                }),
                            )
                            .child(
                                tool(
                                    "live-copy-item",
                                    "FilePasteIcon",
                                    t.tr("Copy for paste", "复制待粘贴"),
                                    clipboard.as_ref().is_some_and(|c| !c.cut && c.path == sel),
                                    busy,
                                    t,
                                )
                                .when(!busy, |d| {
                                    d.on_click(cx.listener(move |this, _, window, cx| {
                                        activate(this, index, Tool::Copy, window, cx);
                                    }))
                                }),
                            )
                            .child({
                                let sel_path = sel.to_owned();
                                let label = if is_folder {
                                    t.tr("Reference folder in chat", "引用文件夹到聊天")
                                } else {
                                    t.tr("Reference file in chat", "引用文件到聊天")
                                };
                                tool(
                                    "live-mention-item",
                                    "AtIcon",
                                    label,
                                    false,
                                    can_ref.is_none(),
                                    t,
                                )
                                .when_some(
                                    can_ref,
                                    |d, (owner, ws_root)| {
                                        d.on_click(cx.listener(move |this, _, window, cx| {
                                            reference_in_chat(
                                                this,
                                                index,
                                                crate::composer::mentions::FileMentionRequest {
                                                    session: owner,
                                                    workspace: &ws_root,
                                                    path: &sel_path,
                                                    folder: is_folder,
                                                    lines: None,
                                                },
                                                window,
                                                cx,
                                            );
                                        }))
                                    },
                                )
                            })
                            .child(
                                tool(
                                    "live-copy-rel",
                                    "Link01Icon",
                                    t.tr("Copy relative path", "复制相对路径"),
                                    false,
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        activate(this, index, Tool::CopyPath, window, cx);
                                    },
                                )),
                            )
                            .child(
                                tool(
                                    "live-rename",
                                    "PencilEdit02Icon",
                                    t.tr("Rename", "重命名"),
                                    false,
                                    busy,
                                    t,
                                )
                                .when(!busy, |d| {
                                    d.on_click(cx.listener(move |this, _, window, cx| {
                                        activate(this, index, Tool::Rename, window, cx);
                                    }))
                                }),
                            )
                            .child(
                                tool("live-delete", "Delete02Icon", delete_label, false, busy, t)
                                    .when(!busy, |d| {
                                        d.on_click(cx.listener(move |this, _, window, cx| {
                                            activate(this, index, Tool::Delete, window, cx);
                                        }))
                                    }),
                            ),
                    ),
            );
        }
        if let Some(clip) = &clipboard {
            let clip_label = match (t.zh, clip.cut) {
                (true, true) => format!("待移动：{}", file_name(&clip.path)),
                (true, false) => format!("待粘贴：{}", file_name(&clip.path)),
                (false, true) => format!("Cut: {}", file_name(&clip.path)),
                (false, false) => format!("Copied: {}", file_name(&clip.path)),
            };
            bar = bar.child(
                row()
                    .w_full()
                    .min_w_0()
                    .px(px(6.))
                    .py(px(3.))
                    .gap(px(4.))
                    .rounded(px(6.))
                    .bg(t.c("bg-subtle"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(t.c("text-secondary"))
                            .child(clip_label),
                    )
                    .child(
                        pane_btn(
                            "live-paste",
                            Some("FilePasteIcon"),
                            t.tr("Paste", "粘贴"),
                            true,
                            busy,
                            t,
                        )
                        .when(!busy, |d| {
                            d.on_click(cx.listener(move |this, _, window, cx| {
                                activate(this, index, Tool::Paste, window, cx);
                            }))
                        }),
                    )
                    .child(
                        tool(
                            "live-clipboard-clear",
                            "Cancel01Icon",
                            t.tr("Clear clipboard", "清空剪贴板"),
                            false,
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.live_files.projects.entry(index).or_default().clipboard = None;
                            cx.notify();
                        })),
                    ),
            );
        }
        rail = rail.child(bar);
    }

    if let (Some(edit), Some(input)) = (&ui.tree_edit, &ui.draft_input) {
        let folder = match edit {
            TreeEditKind::NewFile { folder } | TreeEditKind::NewFolder { folder } => folder,
            TreeEditKind::Rename { path } => parent_folder(path),
        };
        let draft_key_input = input.clone();
        rail = rail.child(
            col()
                .flex_none()
                .w_full()
                .px(px(6.))
                .pb(px(4.))
                .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    handle_draft_keydown(this, index, &draft_key_input, event, window, cx);
                }))
                .child(
                    div()
                        .w_full()
                        .truncate()
                        .text_size(px(11.))
                        .text_color(t.c("text-tertiary"))
                        .child(format!("/{folder}")),
                )
                .child(render_draft_row(
                    0,
                    matches!(edit, TreeEditKind::NewFolder { .. }),
                    input,
                    index,
                    t,
                    cx,
                )),
        );
    }
    if let Some(Confirm::Delete {
        path, permanently, ..
    }) = &ws.confirm
    {
        rail = rail.child(delete_prompt(
            index,
            DeletePrompt {
                path: path.clone(),
                permanently: *permanently,
                allow_local: local_actions,
                busy,
            },
            t,
            cx,
        ));
    }
    if let Some(error) = ws.error {
        rail = rail.child(hint(error.message(t), t, true));
    }
    if let Some(status) = working_status_label(ws, busy, t) {
        rail = rail.child(hint(status, t, false));
    }
    if search_mode == SearchMode::Content {
        return rail.child(render_search_results(ws, index, &raw_query, t, cx));
    }
    let Some(tree) = &ws.tree else {
        return if let Some(error) = ws.tree_error {
            rail.child(hint(error.message(t), t, true)).child(
                div().px(px(10.)).child(
                    pane_btn(
                        "live-tree-retry",
                        Some("RefreshIcon"),
                        t.tr("Retry", "重试"),
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        activate(this, index, Tool::Refresh, window, cx)
                    })),
                ),
            )
        } else {
            rail.child(hint(t.tr("Loading files…", "正在读取目录…"), t, false))
        };
    };
    let rows = ws
        .visible
        .as_ref()
        .expect("visible rows initialized")
        .rows
        .clone();
    if query.is_empty()
        && let Some(target) = ws.pending_reveal.take()
        && let Some(pos) = rows
            .iter()
            .position(|item| item.entry.path.as_ref() == target)
    {
        ws.scroll.scroll_to_item(pos, ScrollStrategy::Center);
    }
    if tree.truncated {
        rail = rail.child(hint(
            t.tr("Some entries were omitted.", "部分条目未显示。"),
            t,
            false,
        ));
    }
    if rows.is_empty() {
        return rail.child(hint(
            if query.is_empty() {
                t.tr("No files to show.", "暂无可显示的文件。")
            } else {
                t.tr("No matching files.", "没有匹配的文件。")
            },
            t,
            false,
        ));
    }
    let weak = cx.weak_entity();
    let selected = ui.selected_path.clone();
    let filtered = !query.is_empty();
    let filter_cursor = ws.filter_cursor;
    let list = uniform_list(("live-file-list", index), rows.len(), move |range, _, _| {
        range
            .map(|i| {
                let item = &rows[i];
                let entry = &item.entry;
                let path = entry.path.clone();
                let label = if filtered {
                    path.clone()
                } else {
                    SharedString::from(file_name(&path).to_owned())
                };
                let active = if filtered {
                    i == filter_cursor
                } else {
                    selected.as_deref() == Some(&*path)
                };
                let node = entry.kind;
                let weak = weak.clone();
                let retry = item.note == Some(Note::Retry);
                div()
                    .id(("live-file", i))
                    .when(node != Kind::External, |d| {
                        d.role(Role::Button).aria_label(path.clone())
                    })
                    .w_full()
                    .h(px(27.))
                    .flex()
                    .items_center()
                    .pl(px(5. + (item.depth.min(8) as f32) * 13.))
                    .pr(px(5.))
                    .gap(px(4.))
                    .rounded(px(6.))
                    .text_size(px(12.))
                    .text_color(t.c(if entry.ignored {
                        "text-tertiary"
                    } else {
                        "text-primary"
                    }))
                    .when(active, |d| d.bg(t.c("bg-selected")))
                    .when(!active, |d| d.hover(|s| s.bg(t.c("bg-hover"))))
                    .when(node != Kind::External, |d| d.cursor_pointer())
                    .when(node == Kind::Folder, |d| {
                        d.child(crate::ui::chevron(
                            SharedString::from(format!("live-folder-chev:{path}")),
                            item.expanded,
                            12.,
                            t.c("text-tertiary"),
                            t,
                        ))
                        .child(
                            icon(
                                if item.expanded {
                                    "FolderOpenIcon"
                                } else {
                                    "Folder01Icon"
                                },
                                14.,
                                t.c("text-secondary"),
                            )
                            .for_path(&path, true, item.expanded),
                        )
                    })
                    .when(node == Kind::File, |d| {
                        d.child(div().w(px(12.))).child(file_kind_icon(&path, t))
                    })
                    .when(node == Kind::External, |d| {
                        d.child(icon("Link01Icon", 13., t.c("text-disabled")))
                    })
                    .child(div().min_w_0().flex_1().truncate().child(label))
                    .when_some(item.note, |d, note| {
                        let label = match note {
                            Note::Outside => t.tr("Outside project", "项目外"),
                            Note::Retry => t.tr("Failed · Retry", "失败 · 重试"),
                            Note::Loading => t.tr("Loading…", "载入中…"),
                            Note::Empty => t.tr("Empty", "空目录"),
                        };
                        d.child(
                            div()
                                .text_size(px(10.5))
                                .text_color(t.c(if retry { "danger" } else { "text-tertiary" }))
                                .child(label),
                        )
                    })
                    .tooltip({
                        let label = path.clone();
                        move |window, cx| Tooltip::new(label.clone()).build(window, cx)
                    })
                    .on_click(move |event, window, cx| {
                        _ = weak.update(cx, |this, cx| {
                            if this.file_project_index() != Some(index) {
                                return;
                            }
                            match node {
                                Kind::File => {
                                    this.open_live_file(&path, is_double_click(event), cx);
                                    this.focus.focus(window, cx);
                                }
                                Kind::Folder => {
                                    let ui = &mut this.panes.files.per_project[index];
                                    let ws = this.live_files.projects.entry(index).or_default();
                                    ws.cancel_delete();
                                    ws.confirm = None;
                                    ws.error = None;
                                    ui.tree_edit = None;
                                    ui.selected_path = Some(path.to_string());
                                    if retry {
                                        ws.folder_errors.remove(&*path);
                                        ws.visible = None;
                                    } else if !ui.expanded_folders.remove(&*path) {
                                        ui.expanded_folders.insert(path.to_string());
                                    }
                                    cx.notify();
                                }
                                Kind::External => {}
                            }
                        });
                    })
            })
            .collect::<Vec<_>>()
    })
    .track_scroll(&ws.scroll)
    .w_full()
    .h_full();
    rail.child(div().flex_1().min_h_0().w_full().px(px(4.)).child(list))
}

fn rows(
    tree: &Tree,
    ui: &ProjectFilesUi,
    folder_errors: &HashMap<String, Failure>,
    query: &str,
) -> (Vec<Row>, usize) {
    if !query.is_empty() {
        let (ranked, total) = tree.filter_ranked(query, ui.show_ignored, LIVE_FILTER_LIMIT);
        let mapped = ranked
            .into_iter()
            .map(|entry| Row {
                entry,
                depth: 0,
                expanded: false,
                note: None,
            })
            .collect();
        return (mapped, total);
    }
    let mut out = Vec::new();
    let mut stack = Vec::new();
    if let Some(root) = tree.children.get("") {
        stack.extend(root.iter().rev().map(|e| (e, 0)));
    }
    while let Some((entry, depth)) = stack.pop() {
        if entry.ignored && !ui.show_ignored {
            continue;
        }
        let path = &*entry.path;
        let expanded = entry.kind == Kind::Folder && ui.expanded_folders.contains(path);
        let retry = expanded && folder_errors.contains_key(path);
        let note = if entry.kind == Kind::External {
            Some(Note::Outside)
        } else if retry {
            Some(Note::Retry)
        } else if expanded && tree.lazy.contains(path) && !tree.children.contains_key(path) {
            Some(Note::Loading)
        } else if expanded && tree.children.get(path).is_none_or(Vec::is_empty) {
            Some(Note::Empty)
        } else {
            None
        };
        out.push(Row {
            entry: entry.clone(),
            depth,
            expanded,
            note,
        });
        if expanded && let Some(children) = tree.children.get(path) {
            stack.extend(children.iter().rev().map(|e| (e, depth + 1)));
        }
    }
    (out, 0)
}
