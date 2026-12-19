//! Directory, navigation and inline editor in the host file browser.
use crate::{
    Workbench,
    hosts_live::{
        files::{Browser, Directory, Intent, Kind, Notice},
        view::button,
    },
    settings::controls::ghost_btn,
    ui::{Theme, col, icon, row},
    usage_live::{format_bytes_compact, format_local_date},
};
use gpui::{
    ClipboardItem, Context, Div, FontWeight, SharedString, Stateful, WeakEntity, div, prelude::*,
    px, relative, uniform_list,
};
use gpui_component::{
    input::{Input, Textarea},
    tooltip::Tooltip,
};
use std::sync::Arc;

fn tool(
    t: Theme,
    id: &'static str,
    label: &'static str,
    glyph: &'static str,
    show: bool,
) -> Stateful<Div> {
    button(t, id, label)
        .h(px(32.))
        .px(px(if show { 10. } else { 8. }))
        .gap(px(4.))
        .rounded(px(6.))
        .border_1()
        .border_color(t.c("border-default"))
        .flex_shrink_0()
        .hover(|s| s.bg(t.c("shell-hover")))
        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
        .child(icon(glyph, 14., t.c("shell-ink")))
        .when(show, |b| b.child(label))
}

pub(super) fn toolbar(
    t: Theme,
    dialog: &Browser,
    dir: &Directory,
    cx: &mut Context<Workbench>,
) -> Div {
    let hidden = dir.hidden;
    let path = dir.folder.clone();
    let display = path.clone();
    let blocked = dialog.busy();
    let toggle = t.tr(
        if hidden {
            "Hide hidden files"
        } else {
            "Show hidden files"
        },
        if hidden {
            "隐藏点文件"
        } else {
            "显示隐藏文件"
        },
    );
    row()
        .flex_wrap()
        .gap(px(6.))
        .flex_shrink_0()
        .child(
            tool(
                t,
                "files-up",
                t.tr("Parent folder", "返回上一级"),
                "ArrowUp01Icon",
                false,
            )
            .when(!dir.parent, |d| d.opacity(0.4).cursor_default())
            .when(dir.parent, |d| {
                d.on_click(
                    cx.listener(|app, _, _, cx| app.files_navigate("parent", None, false, cx)),
                )
            }),
        )
        .child(
            button(
                t,
                "files-current",
                t.tr("Copy directory path", "复制当前目录路径"),
            )
            .h(px(32.))
            .flex_1()
            .min_w(px(192.))
            .px(px(10.))
            .bg(t.c("bg-app"))
            .rounded(px(6.))
            .border_1()
            .border_color(t.c("border-default"))
            .font_family("JetBrains Mono")
            .on_click(cx.listener(move |app, _, _, cx| app.files_copy_path(path.clone(), cx)))
            .child(div().min_w_0().truncate().child(display)),
        )
        .child(
            tool(
                t,
                "files-refresh",
                t.tr("Refresh", "刷新"),
                "RefreshIcon",
                false,
            )
            .on_click(cx.listener(|app, _, _, cx| app.files_navigate("refresh", None, false, cx))),
        )
        .child(
            tool(
                t,
                "files-hidden",
                toggle,
                if hidden { "ViewOffIcon" } else { "ViewIcon" },
                false,
            )
            .when(hidden, |d| d.bg(t.c("shell-hover")))
            .on_click(cx.listener(|app, _, _, cx| app.files_navigate("refresh", None, true, cx))),
        )
        .child(
            tool(
                t,
                "files-mkdir",
                t.tr("New folder", "新建文件夹"),
                "FolderAddIcon",
                true,
            )
            .when(!dir.writable || blocked, |b| {
                b.opacity(0.4).cursor_default()
            })
            .when(dir.writable && !blocked, |b| {
                b.on_click(cx.listener(|app, _, window, cx| app.files_rename(None, window, cx)))
            }),
        )
        .child(
            tool(
                t,
                "files-upload",
                t.tr("Upload here", "上传到此目录"),
                "FileUploadIcon",
                true,
            )
            .when(!dir.writable || blocked, |b| {
                b.opacity(0.4).cursor_default()
            })
            .when(dir.writable && !blocked, |b| {
                b.on_click(cx.listener(|app, _, _, cx| app.files_pick_uploads(cx)))
            }),
        )
        .child(
            tool(
                t,
                "files-zip",
                t.tr("Download ZIP", "打包下载"),
                "Download01Icon",
                true,
            )
            .on_click(cx.listener(|app, _, _, cx| app.files_pick_destination(None, cx))),
        )
}

fn framed(t: Theme) -> Div {
    col()
        .min_w_0()
        .min_h_0()
        .rounded(px(8.))
        .border_1()
        .border_color(t.c("border-default"))
        .overflow_hidden()
}

fn roots(t: Theme, dir: &Directory, narrow: bool, cx: &mut Context<Workbench>) -> Stateful<Div> {
    let mut rail = if narrow { row() } else { col() }
        .id("files-roots")
        .gap(px(4.))
        .p(px(6.))
        .rounded(px(8.))
        .border_1()
        .border_color(t.c("border-default"))
        .when(narrow, |d| {
            d.w_full().h(px(44.)).flex_shrink_0().overflow_x_scroll()
        })
        .when(!narrow, |d| {
            d.w(px(170.)).h_full().flex_shrink_0().overflow_y_scroll()
        });
    for (i, label) in dir.roots.iter().enumerate() {
        rail =
            rail.child(
                button(t, ("files-root", i), label)
                    .gap(px(6.))
                    .h(px(28.))
                    .px(px(8.))
                    .flex_shrink_0()
                    .rounded(px(5.))
                    .hover(|s| s.bg(t.c("shell-hover")))
                    .on_click(cx.listener(move |app, _, _, cx| {
                        app.files_navigate("root", Some(i), false, cx)
                    }))
                    .child(icon(
                        if i == 0 { "Home01Icon" } else { "Folder01Icon" },
                        14.,
                        t.c("shell-muted"),
                    ))
                    .child(div().min_w_0().truncate().child(label.clone())),
            );
    }
    rail
}

fn action_button(
    t: Theme,
    id: (&'static str, usize),
    label: &'static str,
    glyph: &'static str,
) -> Stateful<Div> {
    button(t, id, label)
        .justify_center()
        .size(px(22.))
        .rounded(px(4.))
        .hover(|s| s.bg(t.c("shell-hover")))
        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
        .child(icon(glyph, 13., t.c("shell-muted")))
}

fn entry(
    t: Theme,
    folder: &Directory,
    index: usize,
    selected: bool,
    weak: WeakEntity<Workbench>,
) -> Stateful<Div> {
    let revision = folder.revision;
    let file = &folder.entries[index];
    let is_dir = file.kind == Kind::Dir;
    let glyph = match file.kind {
        Kind::File => "File01Icon",
        Kind::Dir => "Folder01Icon",
        Kind::Symlink => "Link01Icon",
    };
    let name = file.name.clone();
    let label = SharedString::from(name.clone());
    let accessible = file.readable && !file.protected;
    let target = weak.clone();
    let control = button(t, ("files-select", index), &name)
        .h_full()
        .min_w_0()
        .flex_1()
        .gap(px(6.))
        .when(!accessible, |d| d.opacity(0.55).cursor_default())
        .child(icon(glyph, 14., t.c("shell-muted")))
        .child(div().min_w_0().flex_1().truncate().child(label))
        .when(!is_dir, |d| {
            d.child(
                div()
                    .flex_shrink_0()
                    .text_color(t.c("shell-muted"))
                    .text_size(px(11.))
                    .child(format_bytes_compact(file.size)),
            )
        })
        .tooltip(move |window, cx| Tooltip::new(name.clone()).build(window, cx))
        .on_click(move |_, _, cx| {
            let _ = target.update(cx, |app, cx| app.files_select(revision, index, cx));
        });
    let mut actions = row()
        .flex_shrink_0()
        .gap(px(2.))
        .opacity(if selected { 1. } else { 0. })
        .group_hover("host-file-row", |s| s.opacity(1.));
    if accessible {
        let target = weak.clone();
        let caption = if is_dir {
            t.tr("Download as ZIP", "打包下载 (ZIP)")
        } else {
            t.tr("Download", "下载")
        };
        actions = actions.child(
            action_button(t, ("files-download", index), caption, "Download01Icon").on_click(
                move |_, _, cx| {
                    let _ = target.update(cx, |app, cx| {
                        if app.files_shows(revision) {
                            app.files_pick_destination(Some(index), cx)
                        }
                    });
                },
            ),
        );
    }
    let target = weak.clone();
    let sep = if folder.folder.starts_with('/') {
        '/'
    } else {
        '\\'
    };
    let path = format!(
        "{}{}{}",
        folder.folder.trim_end_matches(sep),
        sep,
        file.name
    );
    actions = actions.child(
        action_button(
            t,
            ("files-copy", index),
            t.tr("Copy path", "复制路径"),
            "Copy01Icon",
        )
        .on_click(move |_, _, cx| {
            let _ = target.update(cx, |app, cx| {
                if app.files_shows(revision) {
                    app.files_copy_path(path.clone(), cx)
                }
            });
        }),
    );
    if !file.protected && folder.writable {
        let target = weak.clone();
        actions = actions
            .child(
                action_button(
                    t,
                    ("files-rename", index),
                    t.tr("Rename", "重命名"),
                    "PencilEdit02Icon",
                )
                .on_click(move |_, window, cx| {
                    let _ = target.update(cx, |app, cx| {
                        if app.files_shows(revision) {
                            app.files_rename(Some(index), window, cx)
                        }
                    });
                }),
            )
            .child(
                action_button(
                    t,
                    ("files-trash", index),
                    t.tr("Delete", "删除"),
                    "Delete02Icon",
                )
                .on_click(move |_, _, cx| {
                    let _ = weak.update(cx, |app, cx| {
                        if app.files_shows(revision)
                            && let Some(dialog) = app.live_hosts.files.dialog.as_mut()
                            && dialog.can_leave_selection(cx)
                        {
                            dialog.intent = Some(Intent::Trash(index));
                            dialog.notice = None;
                            cx.notify();
                        }
                    });
                }),
            );
    }
    let line = row();
    #[cfg(feature = "visual-tests")]
    let line = crate::ui::test_target(line, &format!("files-select-{index}"));
    line.id(("host-file-row", index))
        .group("host-file-row")
        .w_full()
        .h(px(34.))
        .gap(px(6.))
        .px(px(8.))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .hover(|s| s.bg(t.c("shell-hover")))
        .when(selected, |d| d.bg(t.c("shell-hover")))
        .when(file.hidden, |d| d.text_color(t.c("shell-muted")))
        .child(control)
        .child(actions)
}

fn directory(
    t: Theme,
    dialog: &Browser,
    folder: &Arc<Directory>,
    cx: &mut Context<Workbench>,
) -> Div {
    let filter = dialog.filter.read(cx).value();
    let matches = folder.filter(filter.as_ref());
    let weak = cx.weak_entity();
    let dir = folder.clone();
    let selected = dialog.selected;
    let mut body = framed(t).flex_1().child(
        div()
            .p(px(6.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(t.c("border-default"))
            .child(
                row()
                    .h(px(28.))
                    .px(px(8.))
                    .rounded(px(4.))
                    .bg(t.c("shell-hover"))
                    .child(
                        Input::new(&dialog.filter)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .px_0()
                            .py_0()
                            .w_full()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-ink")),
                    ),
            ),
    );
    if dialog.pending.is_some_and(|(_, op)| op == "list") {
        return body.child(div().p(px(12.)).child(t.tr("Loading…", "正在加载…")));
    }
    if matches.is_empty() {
        body = body.child(
            div()
                .p(px(12.))
                .text_color(t.c("shell-muted"))
                .child(t.tr("This folder is empty.", "此目录为空。")),
        );
    } else {
        let list = uniform_list(
            ("host-files-list", folder.revision as usize),
            matches.len(),
            move |range, _, _| {
                range
                    .map(|i| {
                        let index = matches[i];
                        entry(t, &dir, index, Some(index) == selected, weak.clone())
                    })
                    .collect::<Vec<_>>()
            },
        )
        .flex_1()
        .min_h_0()
        .w_full();
        body = body.child(list);
    }
    if folder.truncated || folder.skipped > 0 {
        let note = if folder.truncated {
            t.tr(
                "Showing the first 2,000 items in this folder.",
                "当前目录条目较多，仅展示前 2,000 项。",
            )
        } else {
            t.tr(
                "Some filenames cannot be displayed safely.",
                "部分文件名无法安全显示。",
            )
        };
        body = body.child(
            div()
                .p(px(8.))
                .text_size(px(11.))
                .text_color(t.c("shell-muted"))
                .child(note),
        );
    }
    body
}

fn preview(t: Theme, dialog: &Browser, folder: &Directory, cx: &mut Context<Workbench>) -> Div {
    let body = framed(t).flex_1();
    let Some(index) = dialog.selected else {
        return body
            .items_center()
            .justify_center()
            .p(px(16.))
            .text_color(t.c("shell-muted"))
            .child(t.tr(
                "Select a file to inspect or edit it, or click a folder to open it.",
                "点击左侧文件查看或编辑内容，点击文件夹进入下级目录。",
            ));
    };
    let Some(file) = folder.entries.get(index) else {
        return body;
    };
    let mut heading = row()
        .gap(px(6.))
        .px(px(10.))
        .py(px(6.))
        .flex_shrink_0()
        .border_b_1()
        .border_color(t.c("border-default"))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_family("JetBrains Mono")
                .font_weight(FontWeight::MEDIUM)
                .child(file.name.clone()),
        );
    if dialog.dirty(cx) {
        heading = heading
            .child(ghost_btn(
                t,
                "files-reset",
                t.tr("Revert", "还原"),
                cx,
                |app, _, cx| {
                    if let Some(dialog) = app.live_hosts.files.dialog.as_mut() {
                        dialog.editor = None;
                        dialog.notice = None;
                        cx.notify();
                    }
                },
            ))
            .child(ghost_btn(
                t,
                "files-save",
                t.tr("Save", "保存"),
                cx,
                |app, _, cx| {
                    if let Some(dialog) = app.live_hosts.files.dialog.as_mut() {
                        dialog.intent = Some(Intent::Save);
                        dialog.notice = None;
                        cx.notify();
                    }
                },
            ));
    } else {
        heading = heading.child(ghost_btn(
            t,
            "files-save-as",
            t.tr("Download", "下载"),
            cx,
            move |app, _, cx| app.files_pick_destination(Some(index), cx),
        ));
    }
    let mut body = body.child(heading);
    if let Some((editor, _)) = &dialog.editor
        && let Some(preview) = &dialog.preview
    {
        if preview.redacted {
            body = body.child(div().p(px(6.)).text_color(t.c("shell-muted")).child(t.tr(
                "Sensitive values are hidden. Read-only preview.",
                "敏感值已隐藏，仅供预览。",
            )));
        }
        return body.child(
            crate::ui::test_target(div().min_h_0().flex_1(), "files-inline-editor").child(
                Textarea::new(editor)
                    .readonly(!preview.editable || preview.redacted)
                    .appearance(false)
                    .bordered(false)
                    .h(relative(1.))
                    .text_size(px(t.ui - 1.))
                    .font_family("JetBrains Mono")
                    .text_color(t.c("shell-ink")),
            ),
        );
    }
    let text = if dialog.pending.is_some() {
        t.tr("Loading…", "正在加载…")
    } else if dialog
        .preview
        .as_ref()
        .is_some_and(|p| p.format == "too-large")
    {
        t.tr("Too large to preview.", "文件过大，无法预览。")
    } else {
        t.tr("No text preview available.", "此文件不支持文本预览。")
    };
    body.child(
        col()
            .flex_1()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .p(px(12.))
            .text_color(t.c("shell-muted"))
            .child(text)
            .child(format!(
                "{} · {}",
                format_bytes_compact(file.size),
                format_local_date(file.mtime_ms as i64)
            )),
    )
}

pub(super) fn columns(
    t: Theme,
    dialog: &Browser,
    folder: &Arc<Directory>,
    narrow: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let rail = roots(t, folder, narrow, cx);
    let list = directory(t, dialog, folder, cx);
    let preview = preview(t, dialog, folder, cx);
    let body = if narrow { col() } else { row().items_stretch() };
    body.flex_1()
        .min_h_0()
        .w_full()
        .gap(px(12.))
        .child(rail)
        .child(list)
        .child(preview)
}

impl Workbench {
    fn files_shows(&self, revision: u64) -> bool {
        self.live_hosts.files.dialog.as_ref().is_some_and(|dialog| {
            self.files_current(&dialog.scope)
                && dialog
                    .folder
                    .as_ref()
                    .is_some_and(|folder| folder.revision == revision)
        })
    }
    fn files_copy_path(&mut self, path: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(path));
        if let Some(dialog) = self.live_hosts.files.dialog.as_mut() {
            dialog.notice = Some(Notice::Copied);
            cx.notify();
        }
    }
}
