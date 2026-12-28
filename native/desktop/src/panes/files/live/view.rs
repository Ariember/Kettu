use super::*;
use crate::files_live::{
    ChangeStatus, DiskKind, Entry, ImageSurface, ImageViewport, MediaDoc, MediaKind, Note,
    OfficeArtifactFormat, PreviewReason, RailScope, Row, SearchRow, SearchStatus, TreeMoveDrag,
    TruncationNotice, Visible, image_surface, is_html_path, is_large_html_preview, is_svg_path,
    office_artifact_format, split_all_highlights, truncation_notice, visible_search_rows,
};
use gpui::{
    ClipboardEntry, Div, ExternalPaths, KeyDownEvent, ObjectFit, Role, ScrollStrategy, Stateful,
    uniform_list,
};
use gpui_component::tooltip::Tooltip;
use std::cell::OnceCell;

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
            Self::HostUpdateRequired => t.tr(
                "Update the paired host to move multiple files.",
                "请更新配对宿主后再移动多个文件。",
            ),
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

pub(super) fn show_in_file_manager_label(t: Theme) -> &'static str {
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
    label: impl Into<SharedString>,
    active: bool,
    disabled: bool,
    t: Theme,
) -> Stateful<Div> {
    let label: SharedString = label.into();
    let tip = label.clone();
    icon_tool_btn(id, glyph, active, disabled, t)
        .role(Role::Button)
        .aria_label(label)
        .when(!disabled, |d| {
            d.focusable()
                .tab_stop(true)
                .focus_visible(|s| s.border_1().border_color(t.c("focus-ring-color")))
        })
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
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
    let dock = review_view::review_dock(this, index, t, cx);
    let Some(active) = ui.active_tab.and_then(|i| ui.tabs.get(i)) else {
        let empty_stage = empty(
            t.tr(
                "Select a file to inspect or edit",
                "选择一个文件开始查看或编辑",
            ),
            t,
        )
        .on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
            actions::enqueue_external_paths(this, index, String::new(), paths.paths().to_vec(), cx);
        }))
        .child(
            row()
                .gap(px(6.))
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
                })
                .child(
                    pane_btn(
                        "live-empty-import",
                        Some("FileUploadIcon"),
                        t.tr("Import files", "导入文件"),
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        actions::prompt_import_files(this, index, String::new(), cx);
                    })),
                ),
        );
        return col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .overflow_hidden()
            .child(empty_stage)
            .when_some(dock, |d, dock| d.child(dock));
    };
    if active.view_mode == DocViewMode::Diff {
        return diff_view::diff_stage(this, index, &active.path, t, cx);
    }
    let path = &active.path;
    let doc = ws.documents.get(path);
    let dirty = doc.is_some_and(Document::dirty);
    let saving = ws.saving(path);
    let changing_encoding = ws.changing_encoding(path);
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
    let project_root = this
        .panes
        .projects
        .get(index)
        .map(|p| p.key.clone())
        .unwrap_or_default();
    let parsed_tab = crate::files_live::parse_root_file_tab_id(&project_root, path);
    let is_secondary_tab = parsed_tab.is_external;
    let rel_path_owned = parsed_tab.path.to_owned();
    let display_path = crate::files_live::root_file_display_path(&project_root, path);
    let is_agent_tab = ws.agent_tabs.contains(path);
    let change_status = (!is_agent_tab && !is_secondary_tab)
        .then(|| ws.changes.status_of(path))
        .flatten();
    let has_diff = !is_agent_tab && !is_secondary_tab && ws.changes.get(path).is_some();
    let is_html = !is_agent_tab && !is_secondary_tab && is_html_path(&rel_path_owned);
    let is_svg = is_svg_path(&rel_path_owned) && text.is_some();
    let svg_source = ws.svg_source;
    let is_mermaid =
        is_mermaid_path(&rel_path_owned) && text.is_some_and(|doc| doc.size <= 64 * 1024);
    let markdown =
        is_markdown_path(&rel_path_owned) && text.is_some_and(|doc| doc.size <= 64 * 1024);
    let preview = (markdown || is_mermaid) && active.view_mode == DocViewMode::Preview;
    let conflict_state = ws.conflicts.get(path);
    let has_conflict = conflict_state.is_some_and(|c| c.changed_on_disk)
        || text
            .is_some_and(|doc| doc.error == Some(Failure::Conflict) || doc.disk_status.is_some());
    let disabled = ws.busy_any() || has_conflict;
    let copied = ui.copied_path.as_ref() == Some(&display_path);
    let revealing = ws.revealing();
    let copy = display_path.clone();
    let reveal_path = path.clone();
    let reveal_mgr_path = path.clone();
    let open_app_path = path.clone();
    let attach_stage_path = path.clone();
    let html_preview_path = path.clone();
    let diff_path = path.clone();
    let history_stage_path = path.clone();
    let comment_stage_path = path.clone();
    let mention_path = rel_path_owned.clone();
    let history_open = ws.history.open && ws.history.tab_id == *path;
    let comment_open = ws
        .reviews
        .composer
        .as_ref()
        .is_some_and(|c| c.tab_id == *path);
    let review_count = ws.reviews.count_for_tab(path);
    let can_ref = can_reference_in_chat(this, index);
    let valid_ref_path = !is_agent_tab
        && relative_path("", &rel_path_owned).as_deref() == Some(rel_path_owned.as_str())
        && (is_secondary_tab
            || ws.tree.as_ref().is_none_or(|tree| {
                !matches!(
                    tree.kind(&rel_path_owned),
                    Some(Kind::Folder | Kind::External)
                )
            }));
    let can_attach = valid_ref_path && can_ref.is_some();
    let has_line_ref = !preview
        && text
            .and_then(|doc| active_editor_line_range(&doc.editor, cx))
            .is_some();
    let ref_enabled = can_ref.is_some() && valid_ref_path && !is_secondary_tab;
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
    let current_zoom = ws
        .image_viewports
        .get(path)
        .and_then(|vp| vp.zoom_pct)
        .or_else(|| image.and_then(|img| img.zoom_pct));
    let zoom_label: SharedString = current_zoom
        .map(|pct| SharedString::from(format!("{pct}%")))
        .unwrap_or_else(|| SharedString::from(t.tr("Fit", "适应")));
    let more_open = ws.stage_menu_open;
    let encoding_open = ws.encoding_menu_open;
    let preview_menu_open = ws.preview_menu_open;
    let current_enc = ws.operations.encodings.get(path);
    let active_session_id = this
        .sessions
        .get(this.active)
        .and_then(|s| s.live.session_key())
        .map(str::to_owned);
    let ext_key = crate::files_live::preview_extension_key(&rel_path_owned);
    let preview_entries = crate::files_live::match_file_preview_entries(
        this.plugin_slots("file.preview"),
        &rel_path_owned,
        is_agent_tab,
        doc.is_some(),
    );
    let is_binary_doc = matches!(doc, Some(Document::Binary { .. }));
    let chosen_preview_key = this
        .live_files
        .plugin_slots
        .preview_choices
        .get(&ext_key)
        .map(String::as_str);
    let shown_plugin_preview = crate::files_live::resolve_file_preview_choice(
        &preview_entries,
        chosen_preview_key,
        is_binary_doc,
    )
    .cloned();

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
                    let label = display_path.clone();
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
                        .child(display_path.clone()),
                )
                .child(icon(
                    if copied { "Tick02Icon" } else { "Copy01Icon" },
                    12.,
                    t.c("text-tertiary"),
                )),
        )
        .when_some(change_status, |d, status| {
            d.child(diff_view::live_change_badge(status, t))
        })
        .when(has_diff, |d| {
            d.child(
                tool(
                    "live-show-changes",
                    "GitCompareIcon",
                    t.tr("Show changes", "看改动"),
                    false,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    actions::open_diff_for_file(this, index, &diff_path, cx);
                })),
            )
        })
        .when(valid_ref_path, |d| {
            d.child(
                tool(
                    "live-stage-history",
                    "GitCommitIcon",
                    t.tr("File Git history", "单文件 Git 历史"),
                    history_open,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    actions::toggle_file_history(this, index, &history_stage_path, cx);
                })),
            )
        })
        .when(text.is_some() && valid_ref_path, |d| {
            let comment_tip = if review_count > 0 {
                if t.zh {
                    format!("添加行批注（已有 {review_count} 条）")
                } else {
                    format!("Add line comment ({review_count} pending)")
                }
            } else {
                t.tr("Add line comment", "添加行批注").to_owned()
            };
            d.child(
                tool(
                    "live-stage-comment",
                    "Comment01Icon",
                    comment_tip,
                    comment_open || review_count > 0,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    let range_and_text = this
                        .live_files
                        .projects
                        .get(&index)
                        .and_then(|ws| ws.documents.get(&comment_stage_path))
                        .and_then(|doc| match doc {
                            Document::Text(t_doc) => {
                                let source = if t_doc.dirty {
                                    t_doc.editor.read(cx).value().to_string()
                                } else {
                                    t_doc.baseline.to_string()
                                };
                                let (start, end) = active_editor_line_range(&t_doc.editor, cx)
                                    .unwrap_or_else(|| {
                                        let st = t_doc.editor.read(cx);
                                        let rope = st.text();
                                        let offset = st.selected_range().start.min(rope.len());
                                        let line = rope.offset_to_position(offset).line + 1;
                                        (line, line)
                                    });
                                crate::files_live::extract_lines_text(&source, start, end)
                            }
                            _ => None,
                        });
                    if let Some((start, end, excerpt)) = range_and_text {
                        review_view::open_review_composer(
                            this,
                            index,
                            review_view::ReviewTarget {
                                tab_id: comment_stage_path.clone(),
                                lines: start..=end,
                                text: excerpt,
                            },
                            window,
                            cx,
                        );
                    }
                })),
            )
        })
        .when(is_html && valid_ref_path, |d| {
            d.child(
                tool(
                    "live-html-preview",
                    "Globe02Icon",
                    t.tr("Preview HTML", "预览 HTML"),
                    false,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    actions::open_html_preview(this, index, html_preview_path.clone(), cx);
                })),
            )
        })
        .when(is_svg, |d| {
            d.child(
                tool(
                    "live-svg-toggle",
                    if svg_source { "ViewIcon" } else { "CodeIcon" },
                    if svg_source {
                        t.tr("Preview SVG", "预览 SVG")
                    } else {
                        t.tr("Edit SVG source", "编辑 SVG 源码")
                    },
                    !svg_source,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let ws = this.live_files.projects.entry(index).or_default();
                    ws.svg_source = !ws.svg_source;
                    cx.notify();
                })),
            )
        })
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
            .child(
                tool(
                    "live-stage-open-default",
                    "LinkSquare02Icon",
                    t.tr("Open with default app", "使用默认应用打开"),
                    false,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    actions::open_in_default_app(this, index, open_app_path.clone(), cx);
                })),
            )
        })
        .when(can_attach, |row_d| {
            row_d.child(
                tool(
                    "live-stage-attach",
                    "Attachment01Icon",
                    t.tr("Attach to chat", "附加到聊天"),
                    false,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    actions::attach_project_file_to_chat(
                        this,
                        index,
                        attach_stage_path.clone(),
                        cx,
                    );
                })),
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
                    if let Some(ws) = this.live_files.projects.get_mut(&index) {
                        if let Some(Document::Image(img)) = ws.documents.get_mut(&zoom_out_path) {
                            img.step_zoom(false);
                        }
                        ws.image_viewports
                            .entry(zoom_out_path.clone())
                            .or_default()
                            .step_zoom(false);
                        cx.notify();
                    }
                })),
            )
            .child(
                div()
                    .id("live-img-zoom-reset")
                    .role(Role::Button)
                    .aria_label(t.tr("Toggle fit / 100%", "切换适应 / 100%"))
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
                        if let Some(ws) = this.live_files.projects.get_mut(&index) {
                            let vp = ws
                                .image_viewports
                                .entry(zoom_reset_path.clone())
                                .or_default();
                            vp.toggle_actual_size();
                            let next_zoom = vp.zoom_pct;
                            if let Some(Document::Image(img)) =
                                ws.documents.get_mut(&zoom_reset_path)
                            {
                                img.zoom_pct = next_zoom;
                            }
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
                    if let Some(ws) = this.live_files.projects.get_mut(&index) {
                        if let Some(Document::Image(img)) = ws.documents.get_mut(&zoom_in_path) {
                            img.step_zoom(true);
                        }
                        ws.image_viewports
                            .entry(zoom_in_path.clone())
                            .or_default()
                            .step_zoom(true);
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
        .when(markdown || is_mermaid, |d| {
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
                    if preview
                        && let Some(ws) = this.live_files.projects.get_mut(&index)
                        && ws.markdown_find.open
                    {
                        ws.markdown_find.close_state();
                    }
                    cx.notify();
                })),
            )
        })
        .when(!preview && text.is_some(), |d| {
            let find_path = path.clone();
            let search_open = text.is_some_and(|doc| doc.editor.read(cx).search_session().open);
            d.child(
                tool(
                    "live-editor-find",
                    "Search01Icon",
                    t.tr("Find in file", "在文件中查找"),
                    search_open,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    if let Some(Document::Text(text)) = this
                        .live_files
                        .projects
                        .get(&index)
                        .and_then(|ws| ws.documents.get(&find_path))
                    {
                        let editor = text.editor.clone();
                        editor.update(cx, |state, cx| {
                            if state.search_session().open {
                                state.close_search(cx);
                                state.focus(window, cx);
                            } else {
                                state.open_search(false, cx);
                            }
                        });
                        cx.notify();
                    }
                })),
            )
            .child(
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
        })
        .when(!preview_entries.is_empty(), |d| {
            d.child(media_view::preview_choice_trigger(
                index,
                shown_plugin_preview.as_ref(),
                preview_menu_open,
                t,
                cx,
            ))
        })
        .child(
            tool(
                "live-stage-more",
                "MoreHorizontalIcon",
                t.tr("More actions & encoding", "更多操作与编码"),
                more_open,
                false,
                t,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                let ws = this.live_files.projects.entry(index).or_default();
                ws.stage_menu_open = !ws.stage_menu_open;
                if ws.stage_menu_open {
                    ws.preview_menu_open = false;
                }
                if !ws.stage_menu_open {
                    ws.encoding_menu_open = false;
                }
                cx.notify();
            })),
        );
    let key_path = path.clone();
    let drop_folder = parent_folder(path).to_owned();
    let mut stage = col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .h_full()
        .overflow_hidden()
        .bg(t.c("bg-surface"))
        .child(header)
        .on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
            actions::enqueue_external_paths(
                this,
                index,
                drop_folder.clone(),
                paths.paths().to_vec(),
                cx,
            );
        }))
        .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
            handle_stage_keydown(this, index, &key_path, preview, event, window, cx);
        }));
    if is_agent_tab {
        stage = stage.child(media_view::agent_file_banner(t));
    }
    if let Some(history_strip) = history_view::history_panel(this, index, path, t, cx) {
        stage = stage.child(history_strip);
    }
    if let Some(review_pop) = review_view::review_composer_card(this, index, path, t, cx) {
        stage = stage.child(review_pop);
    }
    if preview_menu_open && !preview_entries.is_empty() {
        stage = stage.child(media_view::preview_choice_menu(
            media_view::FilePreviewMenuCtx {
                index,
                ext_key: ext_key.clone(),
                entries: preview_entries,
                shown_key: shown_plugin_preview.as_ref().map(|e| e.key.clone()),
            },
            t,
            cx,
        ));
    }
    if more_open {
        stage = stage.child(diff_view::stage_more_panel(
            index,
            path.clone(),
            project_root.clone(),
            local_actions && valid_ref_path,
            dirty || saving || changing_encoding,
            current_enc,
            encoding_open,
            false,
            t,
            cx,
        ));
    }
    if ws.operations.unsaved_close.current.as_deref() == Some(path.as_str()) {
        stage = stage.child(diff_view::unsaved_close_banner(index, path.clone(), t, cx));
    } else if let Some(Confirm::Discard {
        path: target,
        close,
    }) = &ws.confirm
        && target == path
    {
        stage = stage.child(discard(index, path.clone(), *close, t, cx));
    }
    if let Some(doc_text) = text
        && is_large_html_preview(path, doc_text.size)
        && !ws.html_large_dismissed.contains(path)
    {
        stage = stage.child(diff_view::large_html_banner(
            index,
            path.clone(),
            doc_text.size,
            t,
            cx,
        ));
    }
    if !is_agent_tab
        && text.is_some()
        && office_artifact_format(path) == Some(OfficeArtifactFormat::Csv)
    {
        stage = stage.child(media_view::office_open_bar(
            index,
            path.clone(),
            OfficeArtifactFormat::Csv,
            t,
            cx,
        ));
    }
    if let Some(plugin_entry) = shown_plugin_preview {
        return stage
            .child(media_view::plugin_file_preview_stage(
                media_view::FilePreviewStageCtx {
                    row: this.active,
                    project_root,
                    path: path.clone(),
                    session_id: active_session_id,
                    entry: plugin_entry,
                    revision: crate::files_live::file_preview_revision(doc),
                    size: crate::files_live::document_byte_size(doc),
                    is_text: text.is_some(),
                },
                t,
                cx,
            ))
            .when_some(dock, |d, dock| d.child(dock));
    }
    if !is_agent_tab && let Some(kind) = doc.and_then(crate::files_live::viewer::Kind::for_document)
    {
        let active_viewer = this
            .live_files
            .viewer
            .as_ref()
            .filter(|v| v.id == this.active && v.path == *path);
        let label = match (active_viewer.is_some(), kind) {
            (true, _) => t.tr("Close preview", "关闭预览"),
            (false, crate::files_live::viewer::Kind::Pdf) => {
                t.tr("View PDF pages", "查看 PDF 页面")
            }
            (false, _) => t.tr("Open player", "打开播放器"),
        };
        let target = path.clone();
        let close = active_viewer.is_some();
        stage = stage.child(
            row()
                .w_full()
                .justify_end()
                .flex_none()
                .px(px(10.))
                .py(px(6.))
                .child(
                    pane_btn(
                        "live-file-viewer",
                        Some(if close {
                            "Cancel01Icon"
                        } else if kind == crate::files_live::viewer::Kind::Pdf {
                            "File01Icon"
                        } else {
                            "PlayIcon"
                        }),
                        label,
                        !close,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if close {
                            this.live_files.viewer = None;
                            cx.notify();
                        } else {
                            this.open_file_viewer(index, target.clone(), kind, cx);
                        }
                    })),
                ),
        );
        if let Some(viewer) = active_viewer {
            #[cfg(windows)]
            if let Some(guard) = viewer.guard.as_ref() {
                return stage
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .overflow_hidden()
                            .child(guard.surface().element(t)),
                    )
                    .when_some(dock, |d, dock| d.child(dock));
            }
            let message = if viewer.guard.is_some() {
                t.tr("Preview open in a separate window", "预览已在独立窗口打开")
            } else {
                t.tr("Opening preview…", "正在打开预览…")
            };
            return stage
                .child(empty(message, t))
                .when_some(dock, |d, dock| d.child(dock));
        }
    }
    let stage = match doc {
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
            let vp = ws
                .image_viewports
                .get(path)
                .copied()
                .unwrap_or(ImageViewport {
                    zoom_pct: img.zoom_pct,
                    pan_x: 0.0,
                    pan_y: 0.0,
                });
            let (disp_w, disp_h) = vp.display_size(img.dimensions, (568.0, 428.0));
            let surface = image_surface(path);
            let toggle_img_path = path.clone();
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
                                        .id("live-image-surface")
                                        .p(px(8.))
                                        .rounded(px(8.))
                                        .cursor_pointer()
                                        .bg(t.c(match surface {
                                            ImageSurface::Canvas => "bg-surface",
                                            ImageSurface::Checkerboard => "bg-subtle",
                                        }))
                                        .border_1()
                                        .border_color(t.c("border-subtle"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(ws) =
                                                this.live_files.projects.get_mut(&index)
                                            {
                                                let entry = ws
                                                    .image_viewports
                                                    .entry(toggle_img_path.clone())
                                                    .or_default();
                                                entry.toggle_actual_size();
                                                let next_zoom = entry.zoom_pct;
                                                if let Some(Document::Image(doc)) =
                                                    ws.documents.get_mut(&toggle_img_path)
                                                {
                                                    doc.zoom_pct = next_zoom;
                                                }
                                                cx.notify();
                                            }
                                        }))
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
        Some(Document::Audio(audio)) => stage.child(media_view::audio_stage(
            index,
            path,
            audio,
            local_actions && valid_ref_path,
            can_attach,
            t,
            cx,
        )),
        Some(Document::Video(video)) => stage.child(media_view::video_stage(
            index,
            path,
            video,
            local_actions && valid_ref_path,
            can_attach,
            t,
            cx,
        )),
        Some(Document::Pdf(pdf)) => stage.child(media_view::pdf_stage(
            index,
            path,
            pdf,
            local_actions && valid_ref_path,
            can_attach,
            t,
            cx,
        )),
        Some(Document::Office(office)) => stage.child(media_view::office_stage(
            index,
            path,
            office,
            local_actions && valid_ref_path,
            can_attach,
            t,
            cx,
        )),
        Some(Document::Media(media)) => {
            let (title, meta) = if !is_agent_tab
                && let Some(kind) = doc.and_then(crate::files_live::viewer::Kind::for_document)
            {
                let title = match kind {
                    crate::files_live::viewer::Kind::Pdf => t.tr(
                        "Open the page viewer to read this PDF.",
                        "打开页面预览以阅读此 PDF。",
                    ),
                    _ => t.tr(
                        "Open the player to play or seek through this file.",
                        "打开播放器即可播放或拖动进度条。",
                    ),
                };
                (
                    title,
                    format!("{} · {}", media.mime_type, format_bytes(media.size)),
                )
            } else {
                media_summary(media, t)
            };
            let glyph = match media.media_kind {
                MediaKind::Image => "Image01Icon",
                MediaKind::Audio | MediaKind::Video | MediaKind::Document => "File01Icon",
            };
            let open_media_path = path.clone();
            let attach_media_path = path.clone();
            stage.child(
                empty_with_icon(glyph, t.c("text-disabled"), title, t)
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(meta),
                    )
                    .when(local_actions && valid_ref_path, |d| {
                        d.child(
                            row()
                                .flex_wrap()
                                .gap(px(6.))
                                .child(reveal_doc_button(index, path.clone(), revealing, t, cx))
                                .child(
                                    pane_btn(
                                        "live-doc-open-app",
                                        Some("LinkSquare02Icon"),
                                        t.tr("Open with default app", "使用默认应用打开"),
                                        false,
                                        false,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            actions::open_in_default_app(
                                                this,
                                                index,
                                                open_media_path.clone(),
                                                cx,
                                            );
                                        },
                                    )),
                                ),
                        )
                    })
                    .when(can_attach, |d| {
                        d.child(
                            pane_btn(
                                "live-doc-attach",
                                Some("Attachment01Icon"),
                                t.tr("Attach to chat", "附加到聊天"),
                                false,
                                false,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    actions::attach_project_file_to_chat(
                                        this,
                                        index,
                                        attach_media_path.clone(),
                                        cx,
                                    );
                                },
                            )),
                        )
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
            if has_conflict {
                let copy_edits_path = path.clone();
                let save_copy_path = path.clone();
                let reload_conflict_path = path.clone();
                let keep_path = path.clone();
                let probe_path = path.clone();
                let is_directory_conflict =
                    conflict_state.is_some_and(|c| c.disk_kind == Some(DiskKind::Directory));
                let saving_copy = conflict_state.is_some_and(|c| c.saving_copy);
                let can_keep_mine = !saving
                    && !ws.busy_any()
                    && text.dirty
                    && text.version.is_some()
                    && !text.redacted
                    && (conflict_state
                        .is_some_and(crate::files_live::ConflictState::can_keep_mine)
                        || text
                            .disk_status
                            .as_ref()
                            .and_then(DiskStatus::overwrite_version)
                            .is_some());
                let show_retry_probe =
                    matches!(text.disk_status, None | Some(DiskStatus::ProbeFailed(_)))
                        && !is_directory_conflict
                        && text.dirty
                        && !saving
                        && !ws.probing(path);
                let banner_msg: SharedString = if is_directory_conflict {
                    t.tr(
                        "This file was replaced by a folder on disk. Save a copy or discard your edits.",
                        "此文件在磁盘上已被同名文件夹替换，请另存副本或放弃更改。",
                    )
                    .into()
                } else {
                    match &text.disk_status {
                        Some(DiskStatus::Probing) => t
                            .tr("Checking disk version…", "正在检查磁盘版本…")
                            .into(),
                        Some(DiskStatus::Changed { disk_version, size }) => {
                            let short = short_version(disk_version);
                            let sz = format_bytes(*size);
                            if t.zh {
                                format!(
                                    "磁盘文件已更改（版本 {short} · {sz}）。可重新载入或保留我的修改。"
                                )
                                .into()
                            } else {
                                format!(
                                    "Changed on disk ({short} · {sz}). Reload or keep your edits."
                                )
                                .into()
                            }
                        }
                        Some(DiskStatus::ReadOnly { redacted: true }) => t
                            .tr(
                                "Changed on disk and now contains hidden secrets (read-only). Save a copy or reload.",
                                "磁盘文件已更改且含敏感内容（只读），无法直接覆盖，可另存副本或重新载入。",
                            )
                            .into(),
                        Some(DiskStatus::ReadOnly { redacted: false }) => t
                            .tr(
                                "Changed on disk and is now read-only. Save a copy or reload.",
                                "磁盘文件已变为只读，无法直接覆盖，可另存副本或重新载入。",
                            )
                            .into(),
                        Some(DiskStatus::NonText) => match conflict_state.and_then(|c| c.disk_kind) {
                            Some(DiskKind::Binary) if can_keep_mine => t
                                .tr(
                                    "Changed on disk to a binary file. Reload or keep your edits.",
                                    "磁盘文件已变为二进制文件。可重新载入或保留我的修改。",
                                )
                                .into(),
                            Some(DiskKind::TooLarge) if can_keep_mine => t
                                .tr(
                                    "Changed on disk to a file too large to edit. Reload or keep your edits.",
                                    "磁盘文件已变得过大。可重新载入或保留我的修改。",
                                )
                                .into(),
                            Some(DiskKind::Binary) => t
                                .tr(
                                    "Changed on disk to a binary file. Save a copy or reload.",
                                    "磁盘文件已变为二进制文件，无法校验覆盖，可另存副本或重新载入。",
                                )
                                .into(),
                            Some(DiskKind::TooLarge) => t
                                .tr(
                                    "Changed on disk to an oversized file. Save a copy or reload.",
                                    "磁盘文件已变得过大，无法校验覆盖，可另存副本或重新载入。",
                                )
                                .into(),
                            _ => t
                                .tr(
                                    "Changed on disk to a binary or oversized file. Save a copy or reload.",
                                    "磁盘文件已变为二进制或超大文件。可另存副本或重新载入。",
                                )
                                .into(),
                        },
                        Some(DiskStatus::Missing) => t
                            .tr(
                                "File was removed on disk. Save a copy or copy your edits.",
                                "磁盘文件已被移除，可另存副本或复制修改内容。",
                            )
                            .into(),
                        Some(DiskStatus::ProbeFailed(_)) => t
                            .tr(
                                "Could not check disk version. Save a copy, copy edits, or retry check.",
                                "无法检查磁盘版本，可另存副本、复制修改或重新检查。",
                            )
                            .into(),
                        None => Failure::Conflict.message(t).into(),
                    }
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
                                .when(can_keep_mine, |d| {
                                    d.child(
                                        pane_btn(
                                            "live-conflict-keep",
                                            Some("FloppyDiskIcon"),
                                            t.tr("Keep mine", "保留我的"),
                                            true,
                                            false,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                actions::keep_mine_and_save(
                                                    this, index, &keep_path, cx,
                                                );
                                            }),
                                        ),
                                    )
                                })
                                .when(!text.redacted, |d| {
                                    d.child(
                                        pane_btn(
                                            "live-conflict-save-copy",
                                            Some("Copy01Icon"),
                                            if saving_copy {
                                                t.tr("Saving copy…", "正在另存副本…")
                                            } else {
                                                t.tr("Save as copy", "另存副本")
                                            },
                                            !can_keep_mine,
                                            saving_copy || ws.busy_any(),
                                            t,
                                        )
                                        .when(
                                            !saving_copy && !ws.busy_any(),
                                            |b| {
                                                b.on_click(cx.listener(move |this, _, _, cx| {
                                                    actions::save_edits_as_copy(
                                                        this,
                                                        index,
                                                        &save_copy_path,
                                                        cx,
                                                    );
                                                }))
                                            },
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
                                        t.tr("Copy edits", "复制修改"),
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
                                        if is_directory_conflict {
                                            t.tr("Discard edits", "放弃更改")
                                        } else {
                                            t.tr("Reload", "重新载入")
                                        },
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
                                            ws.confirm = None;
                                            ws.forget(&reload_conflict_path);
                                            cx.notify();
                                        },
                                    )),
                                ),
                        ),
                );
            } else if let Some(error) = text.error {
                stage = stage.child(hint(error.message(t), t, true));
            }
            let body = if preview {
                let content = if text.dirty {
                    text.editor.read(cx).value()
                } else {
                    text.baseline.clone()
                };
                let scope = preview_scope(index, path);
                if is_mermaid {
                    div()
                        .id(("live-mermaid", index))
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .bg(t.c("bg-surface"))
                        .overflow_y_scrollbar()
                        .child(crate::panes::markdown::render_mermaid_file_preview(
                            &content,
                            scope,
                            file_name(&rel_path_owned),
                            this.settings.prose_family(),
                            this.settings.code_family(),
                            t,
                            cx,
                        ))
                        .into_any_element()
                } else {
                    let image_root = local_actions
                        .then(|| std::path::PathBuf::from(&this.panes.projects[index].key));
                    let image_dir = image_root.as_deref().and_then(|root| {
                        root.join(path).parent().map(std::path::Path::to_path_buf)
                    });
                    let find_bar =
                        markdown_find::render_markdown_find_bar(this, index, path, &content, t, cx);
                    let scroll_ctrl = ws.markdown_find.scroll_controller().clone();
                    let preview_el = crate::panes::markdown::render_file_preview_scrollable(
                        &content,
                        FilePreviewOptions {
                            scope,
                            body_font: this.settings.prose_family(),
                            mono_font: this.settings.code_family(),
                            image_directory: image_dir.as_deref(),
                            image_root: image_root.as_deref(),
                        },
                        &scroll_ctrl,
                        t,
                        cx,
                    );
                    col()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .bg(t.c("bg-surface"))
                        .when_some(find_bar, |el, bar| el.child(bar))
                        .child(
                            div()
                                .id(("live-markdown", index))
                                .relative()
                                .flex_1()
                                .min_h_0()
                                .w_full()
                                .overflow_hidden()
                                .child(preview_el)
                                .child(crate::ui::scrollbar(
                                    "live-markdown-sb",
                                    scroll_ctrl.scroll_handle(),
                                    t,
                                )),
                        )
                        .into_any_element()
                }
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
                    .when_some(ui.editor_focus.clone(), |d, handle| d.track_focus(&handle))
                    .child(
                        Editor::new(&text.editor)
                            .readonly(
                                text.version.is_none()
                                    || changing_encoding
                                    || (ws.busy() && !saving),
                            )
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
            let enc_label = current_enc
                .and_then(|e| e.used)
                .map(|enc| enc.display_name())
                .unwrap_or("UTF-8");
            let status = if text.redacted {
                t.tr("Masked · Read-only", "已脱敏 · 只读")
            } else if text.version.is_none() {
                t.tr("Read-only", "只读")
            } else if saving {
                t.tr("Saving…", "正在保存…")
            } else if dirty {
                t.tr("Unsaved changes", "有未保存的更改")
            } else {
                enc_label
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
                        infer_language(&rel_path_owned),
                        format_bytes(text.size)
                    )))
                    .child(status),
            )
        }
    };
    stage.when_some(dock, |d, dock| d.child(dock))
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
    Import,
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

pub(super) fn start_new_entry(
    this: &mut Workbench,
    index: usize,
    folder: String,
    directory: bool,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let ui = &mut this.panes.files.per_project[index];
    ui.tree_edit = Some(if directory {
        TreeEditKind::NewFolder { folder }
    } else {
        TreeEditKind::NewFile { folder }
    });
    if let Some(input) = &ui.draft_input {
        input.update(cx, |state, cx| {
            state.set_value(String::new(), window, cx);
            state.focus(window, cx);
        });
    }
    cx.notify();
}

pub(super) fn start_rename(
    this: &mut Workbench,
    index: usize,
    path: String,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let ui = &mut this.panes.files.per_project[index];
    ui.selected_path = Some(path.clone());
    ui.tree_edit = Some(TreeEditKind::Rename { path: path.clone() });
    let name = file_name(&path).to_owned();
    if let Some(input) = &ui.draft_input {
        input.update(cx, |s, cx| {
            s.set_value(name, window, cx);
            s.focus(window, cx);
        });
    }
    cx.notify();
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
    let ui = &mut this.panes.files.per_project[index];
    let ws = this.live_files.projects.entry(index).or_default();
    if ws.busy_any() {
        return;
    }
    ws.error = None;
    ws.cancel_delete();
    ws.confirm = None;
    ws.operations.direct_delete = None;
    ui.tree_edit = None;
    let selected = ui.selected_path.clone().unwrap_or_default();
    let kind = ws.tree.as_ref().and_then(|tree| tree.kind(&selected));
    let parent = match kind {
        Some(Kind::Folder) => selected.clone(),
        Some(Kind::File) => parent_folder(&selected).to_owned(),
        _ => String::new(),
    };
    let valid_entry = kind.is_some() && kind != Some(Kind::External);
    let selection_paths = actions::active_selection_paths(this, index);
    let has_targets = !selection_paths.is_empty();
    match tool {
        Tool::Refresh => {
            let ws = this.live_files.projects.entry(index).or_default();
            ws.reset_tree();
            ws.changes_loaded = false;
        }
        Tool::Import => {
            actions::prompt_import_files(this, index, parent, cx);
            return;
        }
        Tool::Collapse => {
            let ui = &mut this.panes.files.per_project[index];
            ui.expanded_folders.clear();
            ui.selected_path = None;
            ui.tree_anchor = None;
            this.live_files
                .projects
                .entry(index)
                .or_default()
                .operations
                .selection
                .clear();
        }
        Tool::Ignored => {
            let ui = &mut this.panes.files.per_project[index];
            ui.show_ignored = !ui.show_ignored;
            ui.selected_path = None;
            ui.tree_anchor = None;
            if let Some(ws) = this.live_files.projects.get_mut(&index) {
                ws.operations.selection.clear();
            }
        }
        Tool::Duplicate if valid_entry => {
            let ws = this.live_files.projects.entry(index).or_default();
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
        Tool::Copy if has_targets => {
            actions::set_batch_clipboard(this, index, selection_paths, false, cx);
            return;
        }
        Tool::Cut if has_targets => {
            actions::set_batch_clipboard(this, index, selection_paths, true, cx);
            return;
        }
        Tool::Paste => {
            actions::paste_batch_clipboard(this, index, parent, cx);
            return;
        }
        Tool::CopyPath if has_targets => {
            let text = selection_paths.join("\n");
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            this.notice(this.theme.tr("Relative path copied", "已复制相对路径"), cx);
            return;
        }
        Tool::Delete if has_targets => {
            actions::prompt_direct_delete(this, index, selection_paths, cx);
            return;
        }
        Tool::File | Tool::Folder => {
            return start_new_entry(
                this,
                index,
                parent,
                matches!(tool, Tool::Folder),
                window,
                cx,
            );
        }
        Tool::Rename => {
            if valid_entry {
                start_rename(this, index, selected, window, cx);
            }
            return;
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
                let mut empty_col = col().w_full().child(hint(msg, t, false));
                if truncation_notice(*match_count, *truncated) == Some(TruncationNotice::Incomplete)
                {
                    empty_col = empty_col.child(hint(
                        t.tr(
                            "Some files were skipped; results may be incomplete.",
                            "部分文件未被搜索，结果可能不完整。",
                        ),
                        t,
                        false,
                    ));
                }
                return empty_col;
            }
            let visible_indices = Rc::new(visible_search_rows(rows, &ws.collapsed_search_files));
            let collapsed_snapshot = ws.collapsed_search_files.clone();
            let rows = rows.clone();
            let query = ws.search.query.clone();
            let active_hit = ws.search.active_hit;
            let weak = cx.weak_entity();
            let list = uniform_list(
                ("live-search-list", index),
                visible_indices.len(),
                move |range, _, _| {
                    range
                        .map(|vis_i| {
                            let i = visible_indices[vis_i];
                            match &rows[i] {
                                SearchRow::File { path, count } => {
                                    let label = path.clone();
                                    let toggle_path = path.to_string();
                                    let collapsed = collapsed_snapshot.contains(path.as_ref());
                                    let weak = weak.clone();
                                    div()
                                        .id(("live-search-file", i))
                                        .w_full()
                                        .h(px(26.))
                                        .flex()
                                        .items_center()
                                        .px(px(6.))
                                        .gap(px(5.))
                                        .rounded(px(5.))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(t.c("bg-hover")))
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-primary"))
                                        .tooltip({
                                            let tip = label.clone();
                                            move |window, cx| {
                                                Tooltip::new(tip.clone()).build(window, cx)
                                            }
                                        })
                                        .on_click(move |_, _, cx| {
                                            _ = weak.update(cx, |this, cx| {
                                                let ws = this
                                                    .live_files
                                                    .projects
                                                    .entry(index)
                                                    .or_default();
                                                if !ws.collapsed_search_files.remove(&toggle_path) {
                                                    ws.collapsed_search_files
                                                        .insert(toggle_path.clone());
                                                }
                                                cx.notify();
                                            });
                                        })
                                        .child(crate::ui::chevron(
                                            SharedString::from(format!("live-search-chev:{label}")),
                                            !collapsed,
                                            11.,
                                            t.c("text-tertiary"),
                                            t,
                                        ))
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
                                    let spans = split_all_highlights(trimmed_line, &query);
                                    let mut snippet_row = row()
                                        .min_w_0()
                                        .flex_1()
                                        .overflow_hidden()
                                        .font_family(MONO_FONT)
                                        .text_size(px(11.5))
                                        .text_color(t.c("text-secondary"));
                                    for (seg, matched) in spans {
                                        if matched {
                                            snippet_row = snippet_row.child(
                                                div()
                                                    .px(px(2.))
                                                    .rounded(px(2.))
                                                    .bg(t.c("mark"))
                                                    .text_color(t.c("text-primary"))
                                                    .child(seg.to_owned()),
                                            );
                                        } else {
                                            snippet_row = snippet_row.child(seg.to_owned());
                                        }
                                    }
                                    let snippet = snippet_row.into_any_element();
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
                                        .when(!is_active_hit, |d| {
                                            d.hover(|s| s.bg(t.c("bg-hover")))
                                        })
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
            match truncation_notice(*match_count, *truncated) {
                Some(TruncationNotice::Limit) => {
                    let more = if t.zh {
                        format!("仅显示前 {match_count} 条匹配结果。")
                    } else {
                        format!("Showing first {match_count} matches.")
                    };
                    body = body.child(hint(more, t, false));
                }
                Some(TruncationNotice::Incomplete) => {
                    body = body.child(hint(
                        t.tr(
                            "Some files were skipped; results may be incomplete.",
                            "部分文件未被搜索，结果可能不完整。",
                        ),
                        t,
                        false,
                    ));
                }
                None => {}
            }
            body
        }
    }
}

struct TreeDragGhost {
    theme: Theme,
    label: SharedString,
}

// GPUI needs one owned drag value per row. Share the snapshot for this list
// only, and skip building it until a selected row is actually rendered.
fn selected_tree_drag(
    snapshot: &OnceCell<TreeMoveDrag>,
    workspace: Option<&Workspace>,
    index: usize,
    project: &SharedString,
    path: &str,
) -> Option<TreeMoveDrag> {
    let ws = workspace?;
    let selection = &ws.operations.selection;
    if !selection.contains(path) {
        return None;
    }
    let tree = ws.tree.as_ref()?;
    let drag = snapshot.get_or_init(|| TreeMoveDrag {
        index,
        workspace: project.clone(),
        paths: selection.iter().cloned().collect(),
        folders: selection
            .iter()
            .map(|p| tree.kind(p) == Some(Kind::Folder))
            .collect(),
        tab_from_idx: None,
    });
    Some(drag.clone())
}

fn tree_drag_label(drag: &TreeMoveDrag, zh: bool) -> SharedString {
    match &*drag.paths {
        [path] => SharedString::new(file_name(path)),
        paths if zh => format!("{} 个项目", paths.len()).into(),
        paths => format!("{} items", paths.len()).into(),
    }
}

impl gpui::Render for TreeDragGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
        let t = self.theme;
        row()
            .px(px(8.))
            .py(px(4.))
            .rounded(px(6.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .text_size(px(11.5))
            .text_color(t.c("text-primary"))
            .child(self.label.clone())
    }
}

fn render_changed_files_list(
    ws: &Workspace,
    index: usize,
    query: &str,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let items: Vec<_> = ws
        .changes
        .files
        .iter()
        .filter(|file| {
            query.is_empty()
                || file.path.to_ascii_lowercase().contains(query)
                || file
                    .old_path
                    .as_ref()
                    .is_some_and(|old| old.to_ascii_lowercase().contains(query))
        })
        .cloned()
        .collect();
    if items.is_empty() {
        return col()
            .flex_1()
            .min_h_0()
            .w_full()
            .p(px(10.))
            .gap(px(8.))
            .child(hint(
                if query.is_empty() {
                    t.tr("No uncommitted changes.", "当前无未提交改动。")
                } else {
                    t.tr("No matching changed files.", "没有匹配的改动文件。")
                },
                t,
                false,
            ))
            .when(query.is_empty(), |d| {
                d.child(
                    pane_btn(
                        "live-scope-back-all",
                        Some("Folder01Icon"),
                        t.tr("Show all files", "返回全部文件"),
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_files
                            .projects
                            .entry(index)
                            .or_default()
                            .rail_scope = RailScope::All;
                        cx.notify();
                    })),
                )
            });
    }
    let mut list = col().w_full().px(px(4.)).py(px(2.)).gap(px(2.));
    for (row_idx, file) in items.into_iter().enumerate() {
        let diff_path = file.path.to_string();
        let open_path = file.path.to_string();
        let hover_path = file.path.to_string();
        let is_deleted = file.status == ChangeStatus::Deleted;
        let base = file_name(&diff_path).to_owned();
        let parent = parent_folder(&diff_path).to_owned();
        let insertions = file.insertions.unwrap_or(0);
        let deletions = file.deletions.unwrap_or(0);
        let has_counts = insertions > 0 || deletions > 0;
        list = list.child(
            row()
                .id(("live-changed-file", row_idx))
                .role(Role::Button)
                .aria_label(diff_path.clone())
                .w_full()
                .min_w_0()
                .px(px(6.))
                .py(px(4.))
                .gap(px(5.))
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .when(!is_deleted, |r| {
                    r.on_hover(cx.listener(move |this, &over, _, cx| {
                        if over {
                            hover_view::schedule_hover_open(
                                this,
                                index,
                                crate::files_live::HoverTarget {
                                    root: None,
                                    path: hover_path.clone(),
                                    is_folder: false,
                                    range: None,
                                },
                                cx,
                            );
                        } else {
                            hover_view::schedule_hover_close(this, index, cx);
                        }
                    }))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    actions::open_diff_for_file(this, index, &diff_path, cx);
                }))
                .child(diff_view::live_change_badge(file.status, t))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .w_full()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(t.c(if is_deleted {
                                    "text-tertiary"
                                } else {
                                    "text-primary"
                                }))
                                .child(base),
                        )
                        .when(!parent.is_empty(), |d| {
                            d.child(
                                div()
                                    .w_full()
                                    .truncate()
                                    .font_family(MONO_FONT)
                                    .text_size(px(10.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(parent),
                            )
                        }),
                )
                .when(has_counts, |d| {
                    d.child(
                        row()
                            .flex_none()
                            .gap(px(3.))
                            .font_family(MONO_FONT)
                            .text_size(px(10.5))
                            .when(insertions > 0, |r| {
                                r.child(
                                    div()
                                        .text_color(t.c("success"))
                                        .child(format!("+{insertions}")),
                                )
                            })
                            .when(deletions > 0, |r| {
                                r.child(
                                    div()
                                        .text_color(t.c("danger"))
                                        .child(format!("-{deletions}")),
                                )
                            }),
                    )
                })
                .when(!is_deleted, |d| {
                    d.child(
                        icon_tool_btn(
                            ("live-changed-open", row_idx),
                            "File01Icon",
                            false,
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.open_live_file(&open_path, true, cx);
                        })),
                    )
                }),
        );
    }
    div().flex_1().min_h_0().w_full().child(
        div()
            .id(("live-changed-scroll", index))
            .size_full()
            .overflow_y_scrollbar()
            .child(list),
    )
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
    let multi_count = ws.operations.selection.len();
    let batch_clipboard = ws.operations.batch_clipboard.clone();
    let clipboard = ws.clipboard.clone();
    let search_mode = ui.search_mode;
    let rail_scope = ws.rail_scope;
    let changed_count = ws.changes.files.len();
    let busy = ws.busy_any();
    let revealing = ws.revealing();
    let upload_progress = ws.upload.progress_label(t.zh);
    let upload_ask = ws.upload.asking().cloned();
    let direct_delete = ws.operations.direct_delete.clone();
    let link_target = ws.operations.link_target.clone();
    let outside_focus = ws.outside_focus.clone();
    let drop_target_folder = match selected {
        Some(Kind::Folder) => selected_path.clone().unwrap_or_default(),
        Some(Kind::File) => selected_path
            .as_deref()
            .map(parent_folder)
            .unwrap_or_default()
            .to_owned(),
        _ => String::new(),
    };

    let mut header = row()
        .flex_none()
        .w_full()
        .h(px(32.))
        .px(px(5.))
        .gap(px(1.))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .drag_over::<TreeMoveDrag>(move |s, drag, _, _| {
            if drag.index == index && drag.tab_from_idx.is_none() {
                s.bg(t.c("control-on-tint"))
            } else {
                s
            }
        })
        .on_drop(cx.listener(move |this, drag: &TreeMoveDrag, _, cx| {
            if drag.index == index && drag.tab_from_idx.is_none() {
                cx.stop_propagation();
                actions::move_paths_to_folder(
                    this,
                    index,
                    drag.paths.to_vec(),
                    String::new(),
                    None,
                    cx,
                );
            }
        }))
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
            Tool::Import,
            "live-import-files",
            "FileUploadIcon",
            t.tr("Import files", "导入文件"),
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
        .on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
            actions::enqueue_external_paths(
                this,
                index,
                drop_target_folder.clone(),
                paths.paths().to_vec(),
                cx,
            );
        }))
        .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
            handle_rail_keydown(this, index, event, window, cx);
        }))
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

    // Rail scope toggle (All files vs Changed files), matching upstream files-panel RailScope.
    if search_mode == SearchMode::File && (changed_count > 0 || rail_scope == RailScope::Changed) {
        let changed_label = if t.zh {
            format!("已更改 ({changed_count})")
        } else {
            format!("Changed ({changed_count})")
        };
        rail = rail.child(
            row()
                .flex_none()
                .w_full()
                .px(px(6.))
                .pb(px(4.))
                .gap(px(4.))
                .child(
                    row()
                        .w_full()
                        .p(px(2.))
                        .gap(px(2.))
                        .rounded(px(6.))
                        .bg(t.c("bg-subtle"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            div()
                                .id("live-scope-all")
                                .flex_1()
                                .h(px(22.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(4.))
                                .cursor_pointer()
                                .text_size(px(11.))
                                .when(rail_scope == RailScope::All, |d| {
                                    d.bg(t.c("bg-surface"))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-primary"))
                                })
                                .when(rail_scope != RailScope::All, |d| {
                                    d.text_color(t.c("text-secondary"))
                                        .hover(|s| s.text_color(t.c("text-primary")))
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.live_files
                                        .projects
                                        .entry(index)
                                        .or_default()
                                        .rail_scope = RailScope::All;
                                    cx.notify();
                                }))
                                .child(t.tr("All files", "全部文件")),
                        )
                        .child(
                            div()
                                .id("live-scope-changed")
                                .flex_1()
                                .h(px(22.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(4.))
                                .cursor_pointer()
                                .text_size(px(11.))
                                .when(rail_scope == RailScope::Changed, |d| {
                                    d.bg(t.c("bg-surface"))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-primary"))
                                })
                                .when(rail_scope != RailScope::Changed, |d| {
                                    d.text_color(t.c("text-secondary"))
                                        .hover(|s| s.text_color(t.c("text-primary")))
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.live_files
                                        .projects
                                        .entry(index)
                                        .or_default()
                                        .rail_scope = RailScope::Changed;
                                    cx.notify();
                                }))
                                .child(changed_label),
                        ),
                ),
        );
    }

    // Contextual selection and file-clipboard bar keeps narrow drawers clean while
    // exposing multi-select, local reveal, duplicate, copy/cut/paste, path copy, rename and delete.
    if search_mode == SearchMode::File
        && rail_scope == RailScope::All
        && (valid_selection || multi_count > 0 || batch_clipboard.is_some() || clipboard.is_some())
    {
        let mut bar = col()
            .flex_none()
            .w_full()
            .min_w_0()
            .px(px(6.))
            .pb(px(4.))
            .gap(px(3.));
        if multi_count > 1 {
            let count_label = if t.zh {
                format!("已选 {multi_count} 项")
            } else {
                format!("{multi_count} items selected")
            };
            bar = bar.child(
                row()
                    .w_full()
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
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(count_label),
                    )
                    .child(
                        tool(
                            "live-multi-cut",
                            "Scissor01Icon",
                            t.tr("Cut", "剪切"),
                            false,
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
                            "live-multi-copy",
                            "FilePasteIcon",
                            t.tr("Copy", "复制"),
                            false,
                            busy,
                            t,
                        )
                        .when(!busy, |d| {
                            d.on_click(cx.listener(move |this, _, window, cx| {
                                activate(this, index, Tool::Copy, window, cx);
                            }))
                        }),
                    )
                    .child(
                        tool(
                            "live-multi-delete",
                            "Delete02Icon",
                            t.tr("Delete selected", "删除所选"),
                            false,
                            busy,
                            t,
                        )
                        .when(!busy, |d| {
                            d.on_click(cx.listener(move |this, _, window, cx| {
                                activate(this, index, Tool::Delete, window, cx);
                            }))
                        }),
                    )
                    .child(
                        tool(
                            "live-multi-clear",
                            "Cancel01Icon",
                            t.tr("Clear selection", "取消多选"),
                            false,
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.live_files
                                .projects
                                .entry(index)
                                .or_default()
                                .operations
                                .selection
                                .clear();
                            cx.notify();
                        })),
                    ),
            );
        } else if valid_selection && let Some(sel) = selected_path.as_deref() {
            let is_folder = selected == Some(Kind::Folder);
            let has_ref = can_ref.is_some();
            let sel_tip = sel.to_owned();
            let sel_reveal = sel.to_owned();
            let delete_label = move_to_trash_action_label(t);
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
                                tool("live-mention-item", "AtIcon", label, false, !has_ref, t)
                                    .when_some(can_ref, |d, (owner, ws_root)| {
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
                                    })
                            })
                            .when(has_ref, |d| {
                                let sel_attach = sel.to_owned();
                                d.child(
                                    tool(
                                        "live-attach-item",
                                        "Attachment01Icon",
                                        t.tr("Attach to chat", "附加到聊天"),
                                        false,
                                        busy,
                                        t,
                                    )
                                    .when(!busy, |b| {
                                        b.on_click(cx.listener(move |this, _, _, cx| {
                                            actions::attach_project_file_to_chat(
                                                this,
                                                index,
                                                sel_attach.clone(),
                                                cx,
                                            );
                                        }))
                                    }),
                                )
                            })
                            .child({
                                let term_dir = if is_folder {
                                    sel.to_owned()
                                } else {
                                    parent_folder(sel).to_owned()
                                };
                                tool(
                                    "live-open-terminal-here",
                                    "ComputerTerminal01Icon",
                                    t.tr("Open terminal here", "在此打开终端"),
                                    false,
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        actions::open_terminal_in_folder(
                                            this, index, &term_dir, window, cx,
                                        );
                                    },
                                ))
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
        let clip_summary: Option<String> = if let Some(clip) = &batch_clipboard {
            let count = clip.paths.len();
            Some(if count == 1 {
                let base = file_name(&clip.paths[0]);
                match (t.zh, clip.cut) {
                    (true, true) => format!("待移动：{base}"),
                    (true, false) => format!("待粘贴：{base}"),
                    (false, true) => format!("Cut: {base}"),
                    (false, false) => format!("Copied: {base}"),
                }
            } else {
                match (t.zh, clip.cut) {
                    (true, true) => format!("待移动：{count} 项"),
                    (true, false) => format!("待粘贴：{count} 项"),
                    (false, true) => format!("Cut: {count} items"),
                    (false, false) => format!("Copied: {count} items"),
                }
            })
        } else {
            clipboard.as_ref().map(|clip| match (t.zh, clip.cut) {
                (true, true) => format!("待移动：{}", file_name(&clip.path)),
                (true, false) => format!("待粘贴：{}", file_name(&clip.path)),
                (false, true) => format!("Cut: {}", file_name(&clip.path)),
                (false, false) => format!("Copied: {}", file_name(&clip.path)),
            })
        };
        if let Some(clip_label) = clip_summary {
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
                            let ws = this.live_files.projects.entry(index).or_default();
                            ws.clipboard = None;
                            ws.operations.batch_clipboard = None;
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
    if let Some(label) = upload_progress {
        rail = rail.child(
            row()
                .w_full()
                .flex_none()
                .px(px(8.))
                .py(px(5.))
                .gap(px(6.))
                .bg(t.c("bg-subtle"))
                .border_b_1()
                .border_color(t.c("border-subtle"))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(11.5))
                        .text_color(t.c("text-secondary"))
                        .child(label),
                )
                .child(
                    pane_btn(
                        "live-upload-cancel",
                        None,
                        t.tr("Stop", "停止"),
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(summary) = this
                            .live_files
                            .projects
                            .entry(index)
                            .or_default()
                            .upload
                            .stop()
                        {
                            this.notice(summary.notice(this.theme.zh), cx);
                        }
                        cx.notify();
                    })),
                ),
        );
    }
    if let Some(ask) = &upload_ask {
        rail = rail.child(diff_view::upload_conflict_banner(index, ask, t, cx));
    }
    if let Some(prompt) = &direct_delete {
        rail = rail.child(diff_view::direct_delete_banner(index, prompt, busy, t, cx));
    } else if let Some(Confirm::Delete {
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
    if let Some(link) = &link_target
        && let Some(banner) = diff_view::link_target_banner(index, link, t, cx)
    {
        rail = rail.child(banner);
    }
    if let Some(outside) = &outside_focus {
        rail = rail.child(media_view::outside_focus_banner(
            index,
            outside,
            local_actions,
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
    if rail_scope == RailScope::Changed {
        return rail.child(render_changed_files_list(ws, index, &query, t, cx));
    }
    if ws.multi_root.is_multi() {
        let primary_root = this
            .panes
            .projects
            .get(index)
            .map(|p| p.key.as_str())
            .unwrap_or("");
        return rail.child(render_multi_root_tree(
            ws,
            ui,
            index,
            primary_root,
            &query,
            t,
            cx,
        ));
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
    let ext_links = tree.visible_external_symlinks(ui.show_ignored);
    if !ext_links.is_empty() {
        let notice_open = ws.external_notice_open;
        let (preview_links, overflow) = Tree::format_external_symlink_preview(&ext_links, 5);
        let summary_label = if t.zh {
            format!("{} 个指向项目外的符号链接未展开", ext_links.len())
        } else {
            format!("{} external symlink(s) not expanded", ext_links.len())
        };
        let mut notice_col = col()
            .w_full()
            .flex_none()
            .px(px(8.))
            .py(px(4.))
            .gap(px(3.))
            .bg(t.c("bg-subtle"))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(
                row()
                    .id("live-ext-links-toggle")
                    .w_full()
                    .gap(px(5.))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let ws = this.live_files.projects.entry(index).or_default();
                        ws.external_notice_open = !ws.external_notice_open;
                        cx.notify();
                    }))
                    .child(icon("Link01Icon", 12., t.c("text-tertiary")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(t.c("text-tertiary"))
                            .child(summary_label),
                    ),
            );
        if notice_open {
            for link in preview_links {
                notice_col = notice_col.child(
                    div()
                        .pl(px(16.))
                        .truncate()
                        .font_family(MONO_FONT)
                        .text_size(px(10.5))
                        .text_color(t.c("text-secondary"))
                        .child(link),
                );
            }
            if overflow > 0 {
                notice_col = notice_col.child(
                    div()
                        .pl(px(16.))
                        .text_size(px(10.5))
                        .text_color(t.c("text-tertiary"))
                        .child(if t.zh {
                            format!("另有 {overflow} 项")
                        } else {
                            format!("+{overflow} more")
                        }),
                );
            }
        }
        rail = rail.child(notice_col);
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
    let workbench = cx.entity();
    let drag_workspace = this
        .panes
        .projects
        .get(index)
        .map(|p| SharedString::new(&p.key))
        .unwrap_or_default();
    let selection_drag = OnceCell::new();
    let selected = ui.selected_path.clone();
    let current = ui
        .active_tab
        .and_then(|i| ui.tabs.get(i))
        .map(|tab| tab.path.clone());
    let focus = ui.tree_focus.clone();
    let filtered = !query.is_empty();
    let filter_cursor = ws.filter_cursor;
    let list_id = ("live-file-list", index);
    let list = uniform_list(list_id, rows.len(), move |range, window, cx| {
        let workspace = workbench.read(cx).live_files.projects.get(&index);
        let keyboard = window.last_input_was_keyboard()
            && focus.as_ref().is_some_and(|f| f.is_focused(window));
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
                let multi_drag =
                    selected_tree_drag(&selection_drag, workspace, index, &drag_workspace, &path);
                let cursor = if filtered {
                    i == filter_cursor
                } else {
                    selected.as_deref() == Some(&*path)
                };
                let chosen = cursor || multi_drag.is_some();
                let open = current.as_deref() == Some(&*path);
                let cut =
                    workspace.is_some_and(|ws| {
                        ws.operations.batch_clipboard.as_ref().is_some_and(|clip| {
                            clip.cut && clip.paths.iter().any(|p| inside(&path, p))
                        }) || ws
                            .clipboard
                            .as_ref()
                            .is_some_and(|clip| clip.cut && inside(&path, &clip.path))
                    });
                let change_status = tree_change_status(workspace, entry, true);
                let node = entry.kind;
                let weak = workbench.downgrade();
                let retry = item.note == Some(Note::Retry);
                let line = div();
                #[cfg(feature = "visual-tests")]
                let line = crate::ui::test_target(line, &format!("live-file-row-{i}"));
                line.id(("live-file", i))
                    .role(Role::TreeItem)
                    .aria_label(path.clone())
                    .aria_selected(chosen)
                    .when(node == Kind::Folder, |d| d.aria_expanded(item.expanded))
                    .w_full()
                    .h(px(tree_input::ROW_HEIGHT * t.ui_scale()))
                    .flex()
                    .items_center()
                    .pl(px(8. + (item.depth.min(8) as f32) * 13.))
                    .pr(px(6.))
                    .gap(px(6.))
                    .rounded(px(7.))
                    .text_size(px(12.5 * t.ui_scale()))
                    .text_color(t.c(if entry.ignored {
                        "text-disabled"
                    } else {
                        "text-primary"
                    }))
                    .when(chosen || open, |d| {
                        d.bg(t.c(if chosen && open {
                            "bg-selected"
                        } else {
                            "bg-hover"
                        }))
                    })
                    .when(keyboard && cursor, |d| {
                        d.shadow(vec![
                            gpui::BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color"))
                                .spread_radius(px(1.5))
                                .inset(),
                        ])
                    })
                    .when(!chosen && !open, |d| d.hover(|s| s.bg(t.c("bg-hover"))))
                    .when(cut, |d| d.opacity(0.5))
                    .cursor_pointer()
                    .when(node != Kind::External, |d| {
                        let hover_path = path.to_string();
                        let hover_is_folder = node == Kind::Folder;
                        let w_hover = weak.clone();
                        let menu = weak.clone();
                        let menu_path = path.to_string();
                        d.on_mouse_down(gpui::MouseButton::Right, move |event, _, cx| {
                            cx.stop_propagation();
                            _ = menu.update(cx, |this, cx| {
                                context_menu::open_tree_context_menu(
                                    this,
                                    index,
                                    Some(menu_path.clone()),
                                    hover_is_folder,
                                    None,
                                    event.position,
                                    cx,
                                )
                            });
                        })
                        .on_hover(move |&over, _, cx| {
                            _ = w_hover.update(cx, |this, cx| {
                                if over {
                                    hover_view::schedule_hover_open(
                                        this,
                                        index,
                                        crate::files_live::HoverTarget {
                                            root: None,
                                            path: hover_path.clone(),
                                            is_folder: hover_is_folder,
                                            range: None,
                                        },
                                        cx,
                                    );
                                } else {
                                    hover_view::schedule_hover_close(this, index, cx);
                                }
                            });
                        })
                        .on_drag(
                            multi_drag.unwrap_or_else(|| TreeMoveDrag {
                                index,
                                workspace: drag_workspace.clone(),
                                paths: [path.to_string()].into(),
                                folders: [node == Kind::Folder].into(),
                                tab_from_idx: None,
                            }),
                            move |drag, _, _, cx| {
                                cx.new(|_| TreeDragGhost {
                                    theme: t,
                                    label: tree_drag_label(drag, t.zh),
                                })
                            },
                        )
                    })
                    .when(node == Kind::Folder, |d| {
                        let check_dir = path.to_string();
                        let move_dir = path.to_string();
                        let ext_dir = path.to_string();
                        let w_move = weak.clone();
                        let w_ext = weak.clone();
                        d.drag_over::<TreeMoveDrag>(move |s, drag, _, _| {
                            if drag.index == index
                                && drag.tab_from_idx.is_none()
                                && crate::files_live::find_self_contained_batch_target(
                                    &drag.paths,
                                    &check_dir,
                                )
                                .is_none()
                            {
                                s.bg(t.c("control-on-tint"))
                            } else {
                                s
                            }
                        })
                        .on_drop(move |drag: &TreeMoveDrag, _, cx| {
                            if drag.index == index && drag.tab_from_idx.is_none() {
                                cx.stop_propagation();
                                _ = w_move.update(cx, |this, cx| {
                                    actions::move_paths_to_folder(
                                        this,
                                        index,
                                        drag.paths.to_vec(),
                                        move_dir.clone(),
                                        None,
                                        cx,
                                    );
                                });
                            }
                        })
                        .drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(t.c("control-on-tint")))
                        .on_drop(move |external: &ExternalPaths, _, cx| {
                            cx.stop_propagation();
                            _ = w_ext.update(cx, |this, cx| {
                                actions::enqueue_external_paths(
                                    this,
                                    index,
                                    ext_dir.clone(),
                                    external.paths().to_vec(),
                                    cx,
                                );
                            });
                        })
                        .child(crate::ui::chevron(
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
                    .when_some(change_status, |d, status| {
                        d.child(diff_view::live_change_badge(status, t))
                    })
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
                            tree_input::click(this, index, i, &path, event, window, cx);
                        });
                    })
            })
            .collect::<Vec<_>>()
    })
    .track_scroll(&ws.scroll)
    .w_full()
    .h_full();
    rail.child(
        div()
            .id(("live-file-tree", index))
            .role(Role::Tree)
            .aria_label(t.tr("Project files", "项目文件"))
            .when_some(ui.tree_focus.as_ref(), |el, handle| el.track_focus(handle))
            .flex_1()
            .min_h_0()
            .w_full()
            .px(px(4.))
            .child(list),
    )
}

fn tree_change_status(
    workspace: Option<&Workspace>,
    entry: &Entry,
    is_primary: bool,
) -> Option<ChangeStatus> {
    if !is_primary || entry.kind != Kind::File {
        return None;
    }
    workspace?.changes.status_of(&entry.path)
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
        } else if expanded
            && (tree.lazy.contains(path) || tree.partial_folders.contains(path))
            && !tree.children.contains_key(path)
        {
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

fn render_multi_root_tree(
    ws: &Workspace,
    ui: &ProjectFilesUi,
    index: usize,
    primary_root: &str,
    query: &str,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    use crate::files_live::{HoverTarget, MultiRootBuildCtx, MultiRootRow, root_file_tab_id};
    let (items, _total) = ws.multi_root.build_rows(&MultiRootBuildCtx {
        primary_root,
        primary_tree: ws.tree.as_ref(),
        primary_expanded: &ui.expanded_folders,
        primary_folder_errors: &ws.folder_errors,
        show_ignored: ui.show_ignored,
        query,
        limit: LIVE_FILTER_LIMIT,
    });
    if items.is_empty() {
        return div().flex_1().min_h_0().w_full().child(hint(
            if query.is_empty() {
                t.tr("No files to show.", "暂无可显示的文件。")
            } else {
                t.tr("No matching files.", "没有匹配的文件。")
            },
            t,
            false,
        ));
    }
    let rows_rc: Rc<[MultiRootRow]> = items.into();
    let workbench = cx.entity();
    let primary_owned = SharedString::new(primary_root);
    let selected = ui.selected_path.clone();
    let filtered = !query.is_empty();
    let list = uniform_list(
        ("live-multi-root-list", index),
        rows_rc.len(),
        move |range, _, cx| {
            let workspace = workbench.read(cx).live_files.projects.get(&index);
            let weak = workbench.downgrade();
            range
                .map(|i| match &rows_rc[i] {
                    MultiRootRow::RootHeader {
                        root,
                        expanded,
                        loading,
                        error,
                    } => {
                        let root_path = root.path.clone();
                        let root_name = root.name.clone();
                        let root_hint = root.hint.clone();
                        let is_primary = root.is_primary;
                        let is_expanded = *expanded;
                        let is_loading = *loading;
                        let has_err = error.is_some();
                        let w_click = weak.clone();
                        let w_term = weak.clone();
                        row()
                            .id(("live-mroot-head", i))
                            .role(Role::Button)
                            .aria_label(root.label.clone())
                            .w_full()
                            .h(px(28.))
                            .px(px(5.))
                            .gap(px(5.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(move |_, _, cx| {
                                _ = w_click.update(cx, |this, cx| {
                                    let ws = this.live_files.projects.entry(index).or_default();
                                    if has_err {
                                        ws.multi_root.secondary_errors.remove(&root_path);
                                        ws.multi_root.expanded_roots.insert(root_path.clone());
                                    } else {
                                        ws.multi_root.toggle_root(&root_path);
                                    }
                                    cx.notify();
                                });
                            })
                            .child(crate::ui::chevron(
                                SharedString::from(format!("live-mroot-chev:{i}")),
                                is_expanded,
                                12.,
                                t.c("text-tertiary"),
                                t,
                            ))
                            .child(icon(
                                if is_expanded {
                                    "FolderOpenIcon"
                                } else {
                                    "Folder01Icon"
                                },
                                14.,
                                t.c(if is_primary {
                                    "control-on"
                                } else {
                                    "text-secondary"
                                }),
                            ))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(root_name),
                            )
                            .when_some(root_hint, |r, hint_text| {
                                r.child(
                                    div()
                                        .flex_none()
                                        .px(px(4.))
                                        .rounded(px(4.))
                                        .bg(t.c("bg-subtle"))
                                        .font_family(MONO_FONT)
                                        .text_size(px(10.))
                                        .text_color(t.c("text-tertiary"))
                                        .child(hint_text),
                                )
                            })
                            .when(is_loading, |r| {
                                r.child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(t.c("text-tertiary"))
                                        .child(t.tr("Loading…", "载入中…")),
                                )
                            })
                            .when(has_err, |r| {
                                r.child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(t.c("danger"))
                                        .child(t.tr("Retry", "重试")),
                                )
                            })
                            .when(is_primary, |r| {
                                r.child(
                                    icon_tool_btn(
                                        ("live-mroot-term", i),
                                        "ComputerTerminal01Icon",
                                        false,
                                        false,
                                        t,
                                    )
                                    .on_click(
                                        move |_, window, cx| {
                                            cx.stop_propagation();
                                            _ = w_term.update(cx, |this, cx| {
                                                actions::open_terminal_in_folder(
                                                    this, index, "", window, cx,
                                                );
                                            });
                                        },
                                    ),
                                )
                            })
                            .into_any_element()
                    }
                    MultiRootRow::Entry {
                        root,
                        entry,
                        depth,
                        expanded,
                        note,
                    } => {
                        let rel = entry.path.clone();
                        let tab_id = root_file_tab_id(&primary_owned, &root.path, &rel);
                        let active = selected.as_deref() == Some(tab_id.as_str());
                        let is_primary = root.is_primary;
                        let root_path = root.path.clone();
                        let node = entry.kind;
                        let retry = *note == Some(Note::Retry);
                        let label: SharedString = if filtered {
                            format!("{}/{}", root.label, rel).into()
                        } else {
                            file_name(&rel).to_owned().into()
                        };
                        let change_status = tree_change_status(workspace, entry, is_primary);
                        let w_click = weak.clone();
                        let w_hover = weak.clone();
                        let hover_root = (!is_primary).then(|| root_path.clone());
                        let hover_rel = rel.to_string();
                        let menu = weak.clone();
                        let menu_rel = hover_rel.clone();
                        let menu_root = hover_root.clone();
                        row()
                            .id(("live-mroot-entry", i))
                            .on_mouse_down(gpui::MouseButton::Right, move |event, _, cx| {
                                cx.stop_propagation();
                                _ = menu.update(cx, |this, cx| {
                                    context_menu::open_tree_context_menu(
                                        this,
                                        index,
                                        Some(menu_rel.clone()),
                                        node == Kind::Folder,
                                        menu_root.clone(),
                                        event.position,
                                        cx,
                                    )
                                });
                            })
                            .role(Role::Button)
                            .aria_label(tab_id.clone())
                            .w_full()
                            .h(px(27.))
                            .pl(px(5. + ((*depth).min(8) as f32) * 13.))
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
                            .cursor_pointer()
                            .when(node != Kind::External, |d| {
                                let drag_rel = rel.to_string();
                                let drag_ws = primary_owned.clone();
                                d.on_hover(move |&over, _, cx| {
                                    _ = w_hover.update(cx, |this, cx| {
                                        if over {
                                            hover_view::schedule_hover_open(
                                                this,
                                                index,
                                                HoverTarget {
                                                    root: hover_root.clone(),
                                                    path: hover_rel.clone(),
                                                    is_folder: node == Kind::Folder,
                                                    range: None,
                                                },
                                                cx,
                                            );
                                        } else {
                                            hover_view::schedule_hover_close(this, index, cx);
                                        }
                                    });
                                })
                                .when(is_primary, |d| {
                                    d.on_drag(
                                        TreeMoveDrag {
                                            index,
                                            workspace: drag_ws,
                                            paths: [drag_rel].into(),
                                            folders: [node == Kind::Folder].into(),
                                            tab_from_idx: None,
                                        },
                                        move |drag, _, _, cx| {
                                            cx.new(|_| TreeDragGhost {
                                                theme: t,
                                                label: tree_drag_label(drag, t.zh),
                                            })
                                        },
                                    )
                                })
                            })
                            .when(node == Kind::Folder, |d| {
                                d.child(crate::ui::chevron(
                                    SharedString::from(format!("live-mroot-dir:{i}")),
                                    *expanded,
                                    12.,
                                    t.c("text-tertiary"),
                                    t,
                                ))
                                .child(
                                    icon(
                                        if *expanded {
                                            "FolderOpenIcon"
                                        } else {
                                            "Folder01Icon"
                                        },
                                        14.,
                                        t.c("text-secondary"),
                                    )
                                    .for_path(&rel, true, *expanded),
                                )
                            })
                            .when(node == Kind::File, |d| {
                                d.child(div().w(px(12.))).child(file_kind_icon(&rel, t))
                            })
                            .when(node == Kind::External, |d| {
                                d.child(icon("Link01Icon", 13., t.c("text-disabled")))
                            })
                            .child(div().min_w_0().flex_1().truncate().child(label))
                            .when_some(change_status, |d, status| {
                                d.child(diff_view::live_change_badge(status, t))
                            })
                            .when_some(*note, |d, n| {
                                let text = match n {
                                    Note::Outside => t.tr("Outside project", "项目外"),
                                    Note::Retry => t.tr("Failed · Retry", "失败 · 重试"),
                                    Note::Loading => t.tr("Loading…", "载入中…"),
                                    Note::Empty => t.tr("Empty", "空目录"),
                                };
                                d.child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(t.c(if retry {
                                            "danger"
                                        } else {
                                            "text-tertiary"
                                        }))
                                        .child(text),
                                )
                            })
                            .on_click(move |event, window, cx| {
                                _ = w_click.update(cx, |this, cx| {
                                    if this.file_project_index() != Some(index) {
                                        return;
                                    }
                                    match node {
                                        Kind::File => {
                                            actions::open_tab_at_line(
                                                this,
                                                index,
                                                &tab_id,
                                                1,
                                                is_double_click(event),
                                                window,
                                                cx,
                                            );
                                        }
                                        Kind::Folder => {
                                            let ui = &mut this.panes.files.per_project[index];
                                            let ws =
                                                this.live_files.projects.entry(index).or_default();
                                            ui.selected_path = Some(tab_id.clone());
                                            if is_primary {
                                                if retry {
                                                    ws.folder_errors.remove(rel.as_ref());
                                                    ws.visible = None;
                                                } else if !ui.expanded_folders.remove(rel.as_ref())
                                                {
                                                    ui.expanded_folders.insert(rel.to_string());
                                                }
                                            } else if retry {
                                                if let Some(errs) = ws
                                                    .multi_root
                                                    .secondary_folder_errors
                                                    .get_mut(&root_path)
                                                {
                                                    errs.remove(rel.as_ref());
                                                }
                                            } else {
                                                ws.multi_root
                                                    .toggle_secondary_folder(&root_path, &rel);
                                            }
                                            cx.notify();
                                        }
                                        Kind::External => {
                                            actions::inspect_link_target(
                                                this,
                                                index,
                                                tab_id.clone(),
                                                cx,
                                            );
                                        }
                                    }
                                });
                            })
                            .into_any_element()
                    }
                })
                .collect::<Vec<_>>()
        },
    )
    .track_scroll(&ws.scroll)
    .w_full()
    .h_full();
    div().flex_1().min_h_0().w_full().px(px(4.)).child(list)
}

#[cfg(test)]
mod tree_drag_tests {
    use super::{OnceCell, Rc, SharedString, Tree, Workspace, selected_tree_drag, tree_drag_label};
    use serde_json::json;

    #[test]
    fn selected_rows_share_ordered_paths_and_folder_flags() {
        let mut ws = Workspace::default();
        ws.tree = Some(
            Tree::parse(
                json!({
                    "paths": ["src/app.rs", "README.md", "other.txt"],
                    "folders": ["src"],
                    "externalSymlinks": ["external"]
                }),
                None,
            )
            .unwrap(),
        );
        ws.operations
            .selection
            .extend(["src/app.rs".into(), "src".into(), "README.md".into()]);
        let project = SharedString::new("workspace");
        let snapshot = OnceCell::new();
        let drag = |path| selected_tree_drag(&snapshot, Some(&ws), 4, &project, path);
        assert!(drag("other.txt").is_none());
        assert!(drag("external").is_none());
        assert!(snapshot.get().is_none());

        let file = drag("src/app.rs").unwrap();
        let folder = drag("src").unwrap();
        assert!(Rc::ptr_eq(&file.paths, &folder.paths));
        assert!(Rc::ptr_eq(&file.folders, &folder.folders));
        assert_eq!(file.paths.as_ref(), ["README.md", "src", "src/app.rs"]);
        assert_eq!(file.folders.as_ref(), [false, true, false]);
        assert_eq!(file.workspace, project);
        assert_eq!(file.index, 4);
        assert_eq!(file.tab_from_idx, None);
        assert_eq!(tree_drag_label(&file, false).as_str(), "3 items");
        assert_eq!(tree_drag_label(&file, true).as_str(), "3 个项目");

        ws.operations.selection.retain(|path| path == "src/app.rs");
        let next =
            selected_tree_drag(&OnceCell::new(), Some(&ws), 4, &project, "src/app.rs").unwrap();
        assert_eq!(tree_drag_label(&next, false).as_str(), "app.rs");
        assert_eq!(next.folders.as_ref(), [false]);
        assert_eq!(file.paths.len(), 3);
    }
}

#[cfg(test)]
mod tree_change_tests {
    use super::{ChangeStatus, Entry, Kind, Workspace, tree_change_status};
    use crate::files_live::ChangesIndex;
    use serde_json::json;

    fn entry(kind: Kind) -> Entry {
        Entry {
            path: "src/app.rs".into(),
            kind,
            ignored: false,
        }
    }

    #[test]
    fn only_primary_files_show_change_badges() {
        let mut ws = Workspace::default();
        ws.changes = ChangesIndex::parse(json!({
            "files": [{"path": "src/app.rs", "status": "modified"}]
        }))
        .unwrap();
        let file = entry(Kind::File);
        assert_eq!(
            tree_change_status(Some(&ws), &file, true),
            Some(ChangeStatus::Modified)
        );
        assert_eq!(tree_change_status(Some(&ws), &file, false), None);
        for kind in [Kind::Folder, Kind::External] {
            assert_eq!(tree_change_status(Some(&ws), &entry(kind), true), None);
        }
    }

    #[test]
    fn cached_rows_follow_change_index_updates() {
        let mut ws = Workspace::default();
        let file = entry(Kind::File);
        assert_eq!(tree_change_status(Some(&ws), &file, true), None);
        ws.changes = ChangesIndex::parse(json!({
            "files": [{"path": "src/app.rs", "oldPath": "src/old.rs", "status": "renamed"}]
        }))
        .unwrap();
        assert_eq!(
            tree_change_status(Some(&ws), &file, true),
            Some(ChangeStatus::Renamed)
        );
        ws.changes.clear();
        assert_eq!(tree_change_status(Some(&ws), &file, true), None);
        assert_eq!(tree_change_status(None, &file, true), None);
    }
}
