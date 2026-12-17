use super::*;
use crate::files_live::{Note, Row, Visible};
use gpui::{Div, KeyDownEvent, Role, Stateful, uniform_list};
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
            Self::Missing => t.tr("This item no longer exists.", "此项目已不存在。"),
            Self::Large => t.tr("This file is too large to save.", "文件过大，无法保存。"),
            Self::Disconnected => t.tr("The file service is unavailable.", "文件服务当前不可用。"),
            Self::Dirty => t.tr("Save or discard your edits first.", "请先保存或放弃修改。"),
            Self::Changed => t.tr(
                "Files changed. Check the selection and try again.",
                "文件已发生变化，请核对后重试。",
            ),
            Self::Failed => t.tr(
                "The file operation failed. Try again.",
                "文件操作失败，请重试。",
            ),
        }
    }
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
        .px(px(10.))
        .py(px(6.))
        .text_size(px(12.))
        .text_color(t.c(if error { "danger" } else { "text-tertiary" }))
        .child(label.into())
}

fn empty(label: &'static str, t: Theme) -> Div {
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
        .child(icon("Folder01Icon", 22., t.c("text-disabled")))
        .child(label)
}

pub(crate) fn stage(this: &Workbench, index: usize, t: Theme, cx: &mut Context<Workbench>) -> Div {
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
    let markdown = is_markdown_path(path) && text.is_some_and(|doc| doc.size <= 64 * 1024);
    let preview = markdown && active.view_mode == DocViewMode::Preview;
    let disabled = ws.busy() || text.is_some_and(|doc| doc.error == Some(Failure::Conflict));
    let copied = ui.copied_path.as_ref() == Some(path);
    let copy = path.clone();
    let save_path = path.clone();
    let reload = path.clone();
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
    }
    match doc {
        None => stage.child(empty(t.tr("Reading file…", "正在读取文件…"), t)),
        Some(Document::Failed(error)) => stage.child(empty(error.message(t), t)),
        Some(Document::Binary(size)) | Some(Document::TooLarge(size)) => stage.child(
            empty(
                if matches!(doc, Some(Document::Binary(_))) {
                    t.tr(
                        "Binary file. No text preview.",
                        "二进制文件，无法预览文本。",
                    )
                } else {
                    t.tr("This file is too large to preview.", "文件过大，无法预览。")
                },
                t,
            )
            .child(format_bytes(*size)),
        ),
        Some(Document::Text(text)) => {
            if let Some(error) = text.error {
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
                div()
                    .id(("live-markdown", index))
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scrollbar()
                    .child(render_markdown_document(&content, t))
                    .into_any_element()
            } else {
                let gutter = GutterStyle::default()
                    .with_gap(px(10.))
                    .with_line_number_font_family(MONO_FONT)
                    .with_line_number_font_size(px(11.5))
                    .with_line_number_color(t.c("syntax-comment"))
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
                            .font_family(MONO_FONT)
                            .text_size(px(12.5))
                            .text_color(t.c("text-primary"))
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
            this.live_files.projects.entry(index).or_default().confirm = None;
            cx.notify();
        },
    ))
}

fn delete_prompt(index: usize, path: String, t: Theme, cx: &mut Context<Workbench>) -> Div {
    col()
        .w_full()
        .flex_none()
        .gap(px(6.))
        .p(px(9.))
        .bg(t.c("bg-subtle"))
        .text_size(px(12.))
        .text_color(t.c("text-primary"))
        .child(t.tr(
            "Permanently delete this item and its contents? This cannot be undone.",
            "永久删除此项及其全部内容？此操作无法撤销。",
        ))
        .child(
            div()
                .w_full()
                .font_family(MONO_FONT)
                .text_color(t.c("danger"))
                .child(path.clone()),
        )
        .child(
            row().gap(px(4.)).child(cancel(index, t, cx)).child(
                pane_btn(
                    "live-delete-confirm",
                    None,
                    t.tr("Delete permanently", "永久删除"),
                    false,
                    false,
                    t,
                )
                .role(Role::Button)
                .aria_label(t.tr("Delete permanently", "永久删除"))
                .text_color(t.c("danger"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.file_project_index() != Some(index) {
                        return;
                    }
                    let ws = this.live_files.projects.entry(index).or_default();
                    let Some(Confirm::Delete {
                        id,
                        path: target,
                        nonce,
                    }) = ws.confirm.take()
                    else {
                        return;
                    };
                    if id != this.active
                        || target != path
                        || ws.busy()
                        || this.panes.files.per_project[index].selected_path.as_ref() != Some(&path)
                    {
                        cx.notify();
                        return;
                    }
                    if ws.dirty_under(&path) {
                        ws.error = Some(Failure::Dirty);
                        cx.notify();
                        return;
                    }
                    this.files_request(
                        index,
                        Action::Delete(path.clone()),
                        json!({"action":"delete","path":path,"nonce":nonce,"permanently":true}),
                        cx,
                    );
                })),
            ),
        )
}

#[derive(Clone, Copy)]
enum Tool {
    File,
    Folder,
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
    let ui = &mut this.panes.files.per_project[index];
    let ws = this.live_files.projects.entry(index).or_default();
    if ws.busy() {
        return;
    }
    ws.error = None;
    ws.confirm = None;
    ui.tree_edit = None;
    let selected = ui.selected_path.clone().unwrap_or_default();
    let kind = ws.tree.as_ref().and_then(|tree| tree.kind(&selected));
    let parent = match kind {
        Some(Kind::Folder) => selected.clone(),
        Some(Kind::File) => parent_folder(&selected).to_owned(),
        _ => String::new(),
    };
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
        Tool::Delete if kind.is_some() && kind != Some(Kind::External) => {
            if ws.dirty_under(&selected) {
                ws.error = Some(Failure::Dirty);
            } else {
                this.files_request(
                    index,
                    Action::PrepareDelete(selected.clone()),
                    json!({"action":"prepareDelete","path":selected}),
                    cx,
                );
            }
        }
        Tool::File | Tool::Folder | Tool::Rename => {
            let name = if matches!(tool, Tool::Rename) {
                if kind.is_none() || kind == Some(Kind::External) {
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
        Tool::Delete => {}
    }
    cx.notify();
}

pub(crate) fn rail(
    this: &mut Workbench,
    index: usize,
    width: f32,
    wide: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let ui = &this.panes.files.per_project[index];
    let ws = this.live_files.projects.entry(index).or_default();
    let selected = ui
        .selected_path
        .as_deref()
        .and_then(|path| ws.tree.as_ref()?.kind(path));
    let invalid = matches!(selected, None | Some(Kind::External));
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
            Tool::Rename,
            "live-rename",
            "PencilEdit02Icon",
            t.tr("Rename", "重命名"),
            invalid,
        ),
        (
            Tool::Delete,
            "live-delete",
            "Delete02Icon",
            t.tr("Delete…", "删除…"),
            invalid,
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
        let disabled = disabled || ws.busy();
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
    let mut rail = col()
        .w(px(width))
        .h_full()
        .flex_none()
        .min_h_0()
        .overflow_hidden()
        .bg(t.c("bg-app"))
        .child(header);
    let query = ui
        .search_input
        .as_ref()
        .map(|input| input.read(cx).value().trim().to_lowercase())
        .unwrap_or_default();
    if let Some(input) = &ui.search_input {
        let clear = input.clone();
        rail = rail.child(
            row()
                .w_full()
                .flex_none()
                .p(px(6.))
                .gap(px(4.))
                .child(
                    row()
                        .min_w_0()
                        .flex_1()
                        .h(px(28.))
                        .px(px(6.))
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
                        .when(!query.is_empty(), |d| {
                            d.child(
                                icon_tool_btn("live-clear", "Cancel01Icon", false, false, t)
                                    .on_click(cx.listener(move |_, _, window, cx| {
                                        clear.update(cx, |s, cx| s.set_value("", window, cx));
                                        cx.notify();
                                    })),
                            )
                        }),
                )
                .when(!wide, |d| {
                    d.child(
                        icon_tool_btn("live-rail-close", "Cancel01Icon", false, false, t).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.panes.files.per_project[index].rail_open = false;
                                cx.notify();
                            }),
                        ),
                    )
                }),
        );
    }
    if let (Some(edit), Some(input)) = (&ui.tree_edit, &ui.draft_input) {
        let folder = match edit {
            TreeEditKind::NewFile { folder } | TreeEditKind::NewFolder { folder } => folder,
            TreeEditKind::Rename { path } => parent_folder(path),
        };
        rail = rail.child(
            col()
                .flex_none()
                .w_full()
                .px(px(6.))
                .pb(px(4.))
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
    if let Some(Confirm::Delete { path, .. }) = &ws.confirm {
        rail = rail.child(delete_prompt(index, path.clone(), t, cx));
    }
    if let Some(error) = ws.error {
        rail = rail.child(hint(error.message(t), t, true));
    }
    if ws.busy()
        && !ws
            .pending
            .values()
            .any(|p| matches!(p.action, Action::Write { .. }))
    {
        rail = rail.child(hint(t.tr("Working…", "正在处理…"), t, false));
    }
    let Some(tree) = &ws.tree else {
        return if let Some(error) = ws.tree_error {
            rail.child(hint(error.message(t), t, true)).child(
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
            )
        } else {
            rail.child(hint(t.tr("Loading files…", "正在读取目录…"), t, false))
        };
    };
    if ws.visible.as_ref().is_none_or(|visible| {
        visible.expanded != ui.expanded_folders
            || visible.query != query
            || visible.show_ignored != ui.show_ignored
    }) {
        ws.visible = Some(Visible {
            expanded: ui.expanded_folders.clone(),
            query: query.clone(),
            show_ignored: ui.show_ignored,
            rows: rows(tree, ui, ws, &query).into(),
        });
    }
    let rows = ws
        .visible
        .as_ref()
        .expect("visible rows initialized")
        .rows
        .clone();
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
                let active = selected.as_deref() == Some(&*path);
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
                        d.child(icon(
                            if item.expanded {
                                "ArrowDown01Icon"
                            } else {
                                "ArrowRight01Icon"
                            },
                            12.,
                            t.c("text-tertiary"),
                        ))
                        .child(icon(
                            if item.expanded {
                                "FolderOpenIcon"
                            } else {
                                "Folder01Icon"
                            },
                            14.,
                            t.c("text-secondary"),
                        ))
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

fn rows(tree: &Tree, ui: &ProjectFilesUi, ws: &Workspace, query: &str) -> Vec<Row> {
    if !query.is_empty() {
        return tree
            .filter(query, ui.show_ignored)
            .cloned()
            .map(|entry| Row {
                entry,
                depth: 0,
                expanded: false,
                note: None,
            })
            .collect();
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
        let retry = expanded && ws.folder_errors.contains_key(path);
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
    out
}
