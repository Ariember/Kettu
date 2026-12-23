//! Right-click context menus for the live Files pane:
//! - File tree rows (files, folders, multi-selection, multi-root) and empty root area
//! - File tabs (active or non-active tabs, supporting mention / copy paths / batch close)
//! - Inline "Open in editor" submenu on local workspaces.

use super::*;
use crate::files_live::{
    FilesContextMenu, is_html_path, parse_root_file_tab_id, root_file_display_path,
};
use gpui::{
    Anchor, AnyElement, Div, ElementId, MouseButton, Pixels, Point, Role, Stateful, anchored,
    deferred,
};

pub(in crate::panes::files) fn open_tree_context_menu(
    this: &mut Workbench,
    index: usize,
    target: Option<String>,
    is_folder: bool,
    root: Option<String>,
    position: Point<Pixels>,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let local_actions = supports_local_file_actions(this, index);
    {
        let ws = this.live_files.projects.entry(index).or_default();
        ws.hover.dismiss();
        ws.stage_menu_open = false;
        ws.encoding_menu_open = false;
        ws.preview_menu_open = false;
        if let Some(ref path) = target
            && root.is_none()
            && !ws.operations.selection.contains(path)
        {
            ws.operations.selection.clear();
            this.panes.files.per_project[index].selected_path = Some(path.clone());
        }
        ws.context_menu = Some(FilesContextMenu::Tree {
            target,
            is_folder,
            root,
            position,
            editors_open: false,
        });
    }
    if local_actions {
        actions::request_editors_list(this, index, false, cx);
    }
    cx.notify();
}

pub(in crate::panes::files) fn open_tab_context_menu(
    this: &mut Workbench,
    index: usize,
    tab_index: usize,
    path: String,
    position: Point<Pixels>,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let ws = this.live_files.projects.entry(index).or_default();
    ws.hover.dismiss();
    ws.stage_menu_open = false;
    ws.encoding_menu_open = false;
    ws.preview_menu_open = false;
    ws.context_menu = Some(FilesContextMenu::Tab {
        tab_index,
        path,
        position,
    });
    cx.notify();
}

pub(super) fn dismiss_context_menu(
    this: &mut Workbench,
    index: usize,
    cx: &mut Context<Workbench>,
) {
    if let Some(ws) = this.live_files.projects.get_mut(&index)
        && ws.context_menu.take().is_some()
    {
        cx.notify();
    }
}

fn menu_item(
    id: impl Into<ElementId>,
    glyph: Option<&'static str>,
    label: impl Into<SharedString>,
    destructive: bool,
    disabled: bool,
    t: Theme,
) -> Stateful<Div> {
    let fg = if disabled {
        t.c("text-disabled")
    } else if destructive {
        t.c("danger")
    } else {
        t.c("text-primary")
    };
    let icon_color = if disabled {
        t.c("text-disabled")
    } else if destructive {
        t.c("danger")
    } else {
        t.c("text-secondary")
    };
    row()
        .id(id)
        .role(Role::MenuItem)
        .w_full()
        .h(px(28.))
        .px(px(8.))
        .gap(px(8.))
        .rounded(px(6.))
        .text_size(px(12.))
        .text_color(fg)
        .when(!disabled, |d| {
            d.cursor_pointer().hover(|s| {
                s.bg(if destructive {
                    t.c("danger").opacity(0.12)
                } else {
                    t.c("bg-hover")
                })
            })
        })
        .when_some(glyph, |d, g| d.child(icon(g, 14., icon_color)))
        .child(div().min_w_0().flex_1().truncate().child(label.into()))
}

fn menu_sep(t: Theme) -> Div {
    div().w_full().h(px(1.)).my(px(3.)).bg(t.c("border-subtle"))
}

pub(in crate::panes::files) fn context_menu_overlay(
    this: &Workbench,
    index: usize,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let menu = this
        .live_files
        .projects
        .get(&index)
        .and_then(|ws| ws.context_menu.clone())?;

    let (position, panel) = match menu {
        FilesContextMenu::Tree {
            target,
            is_folder,
            root,
            position,
            editors_open,
        } => (
            position,
            render_tree_menu(this, index, target, is_folder, root, editors_open, t, cx),
        ),
        FilesContextMenu::Tab {
            tab_index,
            path,
            position,
        } => (
            position,
            render_tab_menu(this, index, tab_index, path, t, cx),
        ),
    };

    let backdrop = div()
        .id(("files-ctx-backdrop", index))
        .absolute()
        .top(px(0.))
        .left(px(0.))
        .right(px(0.))
        .bottom(px(0.))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                dismiss_context_menu(this, index, cx);
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                dismiss_context_menu(this, index, cx);
            }),
        )
        .child(
            anchored()
                .position(position)
                .anchor(Anchor::TopLeft)
                .snap_to_window_with_margin(px(8.))
                .child(panel),
        );

    Some(deferred(backdrop).with_priority(120).into_any_element())
}

#[allow(clippy::too_many_arguments)]
fn render_tree_menu(
    this: &Workbench,
    index: usize,
    target: Option<String>,
    is_folder: bool,
    root: Option<String>,
    editors_open: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let primary_root = this
        .panes
        .projects
        .get(index)
        .map(|p| p.key.clone())
        .unwrap_or_default();
    let effective_root = root.clone().unwrap_or_else(|| primary_root.clone());
    let is_primary = root.is_none();
    let local_actions = supports_local_file_actions(this, index);
    let can_ref = can_reference_in_chat(this, index);
    let ws = this.live_files.projects.get(&index);
    let busy = ws.is_some_and(|w| w.busy_any());
    let has_clipboard =
        ws.is_some_and(|w| w.operations.batch_clipboard.is_some() || w.clipboard.is_some());

    // Resolve targets: preserve multi-selection on primary root when right-clicking a selected row.
    let targets: Vec<String> = match (&target, is_primary) {
        (Some(path), true) => {
            if let Some(w) = ws
                && w.operations.selection.len() > 1
                && w.operations.selection.contains(path)
            {
                w.operations.selection.iter().cloned().collect()
            } else {
                vec![path.clone()]
            }
        }
        (Some(path), false) => vec![path.clone()],
        (None, _) => Vec::new(),
    };
    let single_target = (targets.len() == 1).then(|| targets[0].clone());
    let single_file = (!is_folder).then(|| single_target.clone()).flatten();
    let target_folder = match (&target, is_folder) {
        (Some(path), true) => path.clone(),
        (Some(path), false) => parent_folder(path).to_owned(),
        (None, _) => String::new(),
    };

    let editor_target_tab = match (&root, &target) {
        (Some(sec_root), Some(rel)) => {
            crate::files_live::root_file_tab_id(&primary_root, sec_root, rel)
        }
        (Some(sec_root), None) => format!("{sec_root}\0"),
        (None, Some(rel)) => rel.clone(),
        (None, None) => String::new(),
    };

    let mut panel = col()
        .id(("files-tree-ctx-menu", index))
        .min_w(px(216.))
        .max_w(px(280.))
        .p(px(4.))
        .rounded(px(9.))
        .bg(t.c("bg-raised"))
        .border_1()
        .border_color(t.c("border-default"))
        .shadow_lg()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());

    if is_primary
        && let Some(ref html_path) = single_file
        && is_html_path(html_path)
    {
        let p = html_path.clone();
        panel = panel
            .child(
                menu_item(
                    "files-ctx-html-preview",
                    Some("Globe02Icon"),
                    t.tr("Preview HTML", "预览 HTML"),
                    false,
                    busy,
                    t,
                )
                .when(!busy, |d| {
                    d.on_click(cx.listener(move |this, _, _, cx| {
                        dismiss_context_menu(this, index, cx);
                        actions::open_html_preview(this, index, p.clone(), cx);
                    }))
                }),
            )
            .child(menu_sep(t));
    }

    if is_primary {
        let nf_dir = target_folder.clone();
        let nd_dir = target_folder.clone();
        let imp_dir = target_folder.clone();
        panel = panel
            .child(
                menu_item(
                    "files-ctx-new-file",
                    Some("FileAddIcon"),
                    t.tr("New file", "新建文件"),
                    false,
                    busy,
                    t,
                )
                .when(!busy, |d| {
                    d.on_click(cx.listener(move |this, _, window, cx| {
                        dismiss_context_menu(this, index, cx);
                        view::start_new_entry(this, index, nf_dir.clone(), false, window, cx);
                    }))
                }),
            )
            .child(
                menu_item(
                    "files-ctx-new-folder",
                    Some("FolderAddIcon"),
                    t.tr("New folder", "新建文件夹"),
                    false,
                    busy,
                    t,
                )
                .when(!busy, |d| {
                    d.on_click(cx.listener(move |this, _, window, cx| {
                        dismiss_context_menu(this, index, cx);
                        view::start_new_entry(this, index, nd_dir.clone(), true, window, cx);
                    }))
                }),
            )
            .child(
                menu_item(
                    "files-ctx-import",
                    Some("FileUploadIcon"),
                    t.tr("Import files…", "导入文件…"),
                    false,
                    busy,
                    t,
                )
                .when(!busy, |d| {
                    d.on_click(cx.listener(move |this, _, _, cx| {
                        dismiss_context_menu(this, index, cx);
                        actions::prompt_import_files(this, index, imp_dir.clone(), cx);
                    }))
                }),
            )
            .child(menu_sep(t));
    }

    if local_actions {
        if is_primary {
            let reveal_target = single_target.clone().unwrap_or_default();
            panel = panel.child(
                menu_item(
                    "files-ctx-reveal",
                    Some("FolderOpenIcon"),
                    view::show_in_file_manager_label(t),
                    false,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    dismiss_context_menu(this, index, cx);
                    reveal_in_file_manager(this, index, reveal_target.clone(), cx);
                })),
            );
        }
        if let Some(ref open_path) = single_file {
            let open_tab = match &root {
                Some(sec) => crate::files_live::root_file_tab_id(&primary_root, sec, open_path),
                None => open_path.clone(),
            };
            panel = panel.child(
                menu_item(
                    "files-ctx-open-default",
                    Some("LinkSquare02Icon"),
                    t.tr("Open with default app", "使用默认应用打开"),
                    false,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    dismiss_context_menu(this, index, cx);
                    actions::open_in_default_app(this, index, open_tab.clone(), cx);
                })),
            );
        }
        let last_name = this.live_files.editors.last_editor_name();
        let ed_label: SharedString = match last_name {
            Some(name) if t.zh => format!("在编辑器中打开 ({name})").into(),
            Some(name) => format!("Open in editor ({name})").into(),
            None => t.tr("Open in editor", "在编辑器中打开").into(),
        };
        panel = panel.child(
            menu_item(
                "files-ctx-open-editor-toggle",
                Some("CodeIcon"),
                ed_label,
                false,
                false,
                t,
            )
            .child(icon(
                if editors_open {
                    "ArrowDown01Icon"
                } else {
                    "ArrowRight01Icon"
                },
                12.,
                t.c("text-tertiary"),
            ))
            .on_click(cx.listener(move |this, _, _, cx| {
                let opening = {
                    let ws = this.live_files.projects.entry(index).or_default();
                    if let Some(FilesContextMenu::Tree { editors_open, .. }) = &mut ws.context_menu
                    {
                        *editors_open = !*editors_open;
                        *editors_open
                    } else {
                        false
                    }
                };
                if opening {
                    actions::request_editors_list(this, index, false, cx);
                }
                cx.notify();
            })),
        );
        if editors_open {
            panel = panel.child(render_editors_inline_list(
                this,
                index,
                editor_target_tab.clone(),
                "files-ctx-ed",
                true,
                t,
                cx,
            ));
        }
    }

    if is_primary {
        let term_dir = target_folder.clone();
        panel = panel.child(
            menu_item(
                "files-ctx-open-terminal",
                Some("ComputerTerminal01Icon"),
                t.tr("Open terminal here", "在此打开终端"),
                false,
                false,
                t,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                dismiss_context_menu(this, index, cx);
                actions::open_terminal_in_folder(this, index, &term_dir, window, cx);
            })),
        );
    }

    if !targets.is_empty() {
        if let Some((session_idx, ws_folder)) = can_ref {
            let mention_targets = targets.clone();
            let mention_is_folder = is_folder;
            let mention_root = root.clone();
            let mention_primary = primary_root.clone();
            panel = panel.child(
                menu_item(
                    "files-ctx-mention",
                    Some("AtIcon"),
                    t.tr("Mention in chat", "在聊天中提及"),
                    false,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    dismiss_context_menu(this, index, cx);
                    for p in &mention_targets {
                        let tab_id = match &mention_root {
                            Some(sec) => {
                                crate::files_live::root_file_tab_id(&mention_primary, sec, p)
                            }
                            None => p.clone(),
                        };
                        let folder_flag = if mention_targets.len() == 1 {
                            mention_is_folder
                        } else {
                            this.live_files
                                .projects
                                .get(&index)
                                .and_then(|w| w.tree.as_ref())
                                .and_then(|tree| tree.kind(p))
                                == Some(Kind::Folder)
                        };
                        let _ = this.insert_live_file_mention(
                            crate::composer::mentions::FileMentionRequest {
                                session: session_idx,
                                workspace: &ws_folder,
                                path: &tab_id,
                                folder: folder_flag,
                                lines: None,
                            },
                            window,
                            cx,
                        );
                    }
                })),
            );
        }
        if let Some(ref attach_rel) = single_file {
            let attach_tab = match &root {
                Some(sec) => crate::files_live::root_file_tab_id(&primary_root, sec, attach_rel),
                None => attach_rel.clone(),
            };
            panel = panel.child(
                menu_item(
                    "files-ctx-attach",
                    Some("Attachment01Icon"),
                    t.tr("Attach to chat", "附加到聊天"),
                    false,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    dismiss_context_menu(this, index, cx);
                    actions::attach_project_file_to_chat(this, index, attach_tab.clone(), cx);
                })),
            );
        }
    }

    if is_primary && (!targets.is_empty() || has_clipboard) {
        panel = panel.child(menu_sep(t));
        if !targets.is_empty() {
            let cut_targets = targets.clone();
            let copy_targets = targets.clone();
            panel = panel
                .child(
                    menu_item(
                        "files-ctx-cut",
                        Some("Scissor01Icon"),
                        t.tr("Cut", "剪切"),
                        false,
                        busy,
                        t,
                    )
                    .when(!busy, |d| {
                        d.on_click(cx.listener(move |this, _, _, cx| {
                            dismiss_context_menu(this, index, cx);
                            actions::set_batch_clipboard(
                                this,
                                index,
                                cut_targets.clone(),
                                true,
                                cx,
                            );
                        }))
                    }),
                )
                .child(
                    menu_item(
                        "files-ctx-copy",
                        Some("Copy01Icon"),
                        t.tr("Copy", "复制"),
                        false,
                        busy,
                        t,
                    )
                    .when(!busy, |d| {
                        d.on_click(cx.listener(move |this, _, _, cx| {
                            dismiss_context_menu(this, index, cx);
                            actions::set_batch_clipboard(
                                this,
                                index,
                                copy_targets.clone(),
                                false,
                                cx,
                            );
                        }))
                    }),
                );
        }
        if has_clipboard {
            let paste_dir = target_folder.clone();
            panel = panel.child(
                menu_item(
                    "files-ctx-paste",
                    Some("FilePasteIcon"),
                    t.tr("Paste", "粘贴"),
                    false,
                    busy,
                    t,
                )
                .when(!busy, |d| {
                    d.on_click(cx.listener(move |this, _, _, cx| {
                        dismiss_context_menu(this, index, cx);
                        actions::paste_batch_clipboard(this, index, paste_dir.clone(), cx);
                    }))
                }),
            );
        }
    }

    // Path copy actions (absolute & relative).
    panel = panel.child(menu_sep(t));
    let abs_paths: String = if targets.is_empty() {
        crate::files_live::strip_host_prefix(&effective_root).to_owned()
    } else {
        targets
            .iter()
            .map(|p| diff_view::join_project_path(&effective_root, p))
            .collect::<Vec<_>>()
            .join("\n")
    };
    panel = panel.child(
        menu_item(
            "files-ctx-copy-abs",
            Some("Link01Icon"),
            t.tr("Copy path", "复制路径"),
            false,
            false,
            t,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            dismiss_context_menu(this, index, cx);
            cx.write_to_clipboard(ClipboardItem::new_string(abs_paths.clone()));
            this.notice(this.theme.tr("Path copied", "已复制路径"), cx);
        })),
    );
    if !targets.is_empty() {
        let rel_paths: String = targets.join("\n");
        panel = panel.child(
            menu_item(
                "files-ctx-copy-rel",
                Some("Copy01Icon"),
                t.tr("Copy relative path", "复制相对路径"),
                false,
                false,
                t,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                dismiss_context_menu(this, index, cx);
                cx.write_to_clipboard(ClipboardItem::new_string(rel_paths.clone()));
                this.notice(this.theme.tr("Relative path copied", "已复制相对路径"), cx);
            })),
        );
    }

    if is_primary && !targets.is_empty() {
        panel = panel.child(menu_sep(t));
        if let Some(rename_path) = single_target {
            panel = panel.child(
                menu_item(
                    "files-ctx-rename",
                    Some("PencilEdit02Icon"),
                    t.tr("Rename", "重命名"),
                    false,
                    busy,
                    t,
                )
                .when(!busy, |d| {
                    d.on_click(cx.listener(move |this, _, window, cx| {
                        dismiss_context_menu(this, index, cx);
                        view::start_rename(this, index, rename_path.clone(), window, cx);
                    }))
                }),
            );
        }
        let del_targets = targets.clone();
        panel = panel.child(
            menu_item(
                "files-ctx-delete",
                Some("Delete02Icon"),
                t.tr("Delete", "删除"),
                true,
                busy,
                t,
            )
            .when(!busy, |d| {
                d.on_click(cx.listener(move |this, _, _, cx| {
                    dismiss_context_menu(this, index, cx);
                    actions::prompt_direct_delete(this, index, del_targets.clone(), cx);
                }))
            }),
        );
    }

    panel
}

fn render_tab_menu(
    this: &Workbench,
    index: usize,
    tab_index: usize,
    path: String,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let tab_count = this.panes.files.per_project[index].tabs.len();
    let primary_root = this
        .panes
        .projects
        .get(index)
        .map(|p| p.key.clone())
        .unwrap_or_default();
    let is_agent = this
        .live_files
        .projects
        .get(&index)
        .is_some_and(|w| w.agent_tabs.contains(&path));
    let parsed = parse_root_file_tab_id(&primary_root, &path);
    let is_outside =
        !parsed.is_external && crate::links::local::parse_outside_target(&path).is_some();
    let can_ref = (!is_agent && !is_outside)
        .then(|| can_reference_in_chat(this, index))
        .flatten();
    let abs_path = if is_outside {
        path.clone()
    } else {
        diff_view::join_project_path(parsed.root, parsed.path)
    };
    let rel_path = root_file_display_path(&primary_root, &path);

    let mut panel = col()
        .id(("files-tab-ctx-menu", index))
        .min_w(px(192.))
        .max_w(px(260.))
        .p(px(4.))
        .rounded(px(9.))
        .bg(t.c("bg-raised"))
        .border_1()
        .border_color(t.c("border-default"))
        .shadow_lg()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());

    if let Some((session_idx, ws_folder)) = can_ref {
        let mention_path = path.clone();
        panel = panel.child(
            menu_item(
                "files-tab-ctx-mention",
                Some("AtIcon"),
                t.tr("Mention in chat", "在聊天中提及"),
                false,
                false,
                t,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                dismiss_context_menu(this, index, cx);
                let _ = this.insert_live_file_mention(
                    crate::composer::mentions::FileMentionRequest {
                        session: session_idx,
                        workspace: &ws_folder,
                        path: &mention_path,
                        folder: false,
                        lines: None,
                    },
                    window,
                    cx,
                );
            })),
        );
    }

    panel = panel.child(
        menu_item(
            "files-tab-ctx-copy-abs",
            Some("Link01Icon"),
            t.tr("Copy path", "复制路径"),
            false,
            false,
            t,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            dismiss_context_menu(this, index, cx);
            cx.write_to_clipboard(ClipboardItem::new_string(abs_path.clone()));
            this.notice(this.theme.tr("Path copied", "已复制路径"), cx);
        })),
    );
    if !is_outside {
        panel = panel.child(
            menu_item(
                "files-tab-ctx-copy-rel",
                Some("Copy01Icon"),
                t.tr("Copy relative path", "复制相对路径"),
                false,
                false,
                t,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                dismiss_context_menu(this, index, cx);
                cx.write_to_clipboard(ClipboardItem::new_string(rel_path.clone()));
                this.notice(this.theme.tr("Relative path copied", "已复制相对路径"), cx);
            })),
        );
    }

    panel = panel.child(menu_sep(t)).child(
        menu_item(
            "files-tab-ctx-close",
            Some("Cancel01Icon"),
            t.tr("Close tab", "关闭标签"),
            false,
            false,
            t,
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            dismiss_context_menu(this, index, cx);
            let _ = super::close_tab(this, index, tab_index, window, cx);
        })),
    );

    if tab_count > 1 {
        panel = panel.child(
            menu_item(
                "files-tab-ctx-close-others",
                Some("CancelCircleIcon"),
                t.tr("Close others", "关闭其他"),
                false,
                false,
                t,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                dismiss_context_menu(this, index, cx);
                close_tabs_batch(this, index, tab_index, BatchCloseKind::Others, window, cx);
            })),
        );
    }
    if tab_index + 1 < tab_count {
        panel = panel.child(
            menu_item(
                "files-tab-ctx-close-right",
                Some("ArrowRight01Icon"),
                t.tr("Close to the right", "关闭右侧"),
                false,
                false,
                t,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                dismiss_context_menu(this, index, cx);
                close_tabs_batch(this, index, tab_index, BatchCloseKind::Right, window, cx);
            })),
        );
    }

    panel
}

/// Renders the inline list of detected external code editors + "Choose app…" button.
/// Reused by both `diff_view::stage_more_panel` and the file tree right-click context menu.
pub(super) fn render_editors_inline_list(
    this: &Workbench,
    index: usize,
    target_path: String,
    id_prefix: &'static str,
    close_ctx_on_pick: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let editors_state = &this.live_files.editors;
    let mut list = col()
        .w_full()
        .pl(px(12.))
        .pr(px(2.))
        .py(px(2.))
        .gap(px(1.))
        .border_l_1()
        .border_color(t.c("border-subtle"));

    if editors_state.loading && !editors_state.loaded {
        list = list.child(
            div()
                .px(px(8.))
                .py(px(4.))
                .text_size(px(11.5))
                .text_color(t.c("text-tertiary"))
                .child(t.tr("Finding editors…", "正在查找编辑器…")),
        );
    } else if editors_state.editors.is_empty() {
        list = list.child(
            div()
                .px(px(8.))
                .py(px(4.))
                .text_size(px(11.5))
                .text_color(t.c("text-tertiary"))
                .child(t.tr("No editors found", "未检测到已安装的编辑器")),
        );
    } else {
        let last_id = editors_state.last.as_deref();
        for (i, editor) in editors_state.editors.iter().enumerate() {
            let ed_id = editor.id.clone();
            let ed_target = target_path.clone();
            let is_last = last_id == Some(editor.id.as_str());
            list = list.child(
                menu_item(
                    (id_prefix, i),
                    Some("ComputerIcon"),
                    editor.name.clone(),
                    false,
                    false,
                    t,
                )
                .when(is_last, |d| {
                    d.child(icon("Tick02Icon", 12., t.c("control-on")))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    if close_ctx_on_pick {
                        dismiss_context_menu(this, index, cx);
                    } else if let Some(ws) = this.live_files.projects.get_mut(&index) {
                        ws.stage_menu_open = false;
                        ws.editors_menu_open = false;
                    }
                    actions::open_in_editor(this, index, ed_id.clone(), ed_target.clone(), cx);
                })),
            );
        }
    }

    let choose_target = target_path;
    list = list.child(menu_sep(t)).child(
        menu_item(
            (id_prefix, 9999usize),
            Some("FolderOpenIcon"),
            t.tr("Choose app…", "选择应用…"),
            false,
            false,
            t,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            if close_ctx_on_pick {
                dismiss_context_menu(this, index, cx);
            } else if let Some(ws) = this.live_files.projects.get_mut(&index) {
                ws.stage_menu_open = false;
                ws.editors_menu_open = false;
            }
            actions::choose_editor_app(this, index, choose_target.clone(), cx);
        })),
    );
    list
}
