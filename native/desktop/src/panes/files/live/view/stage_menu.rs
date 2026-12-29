use super::*;
use crate::files_live::TextEncoding;
use gpui::{Anchor, Bounds, MouseDownEvent, Pixels, anchored, deferred, point};
use std::cell::Cell;

pub(super) fn trigger(
    index: usize,
    menu: StageMenu,
    ws: &Workspace,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let (id, glyph, label) = match menu {
        StageMenu::More => (
            "live-stage-more",
            "MoreHorizontalIcon",
            t.tr("More", "更多"),
        ),
        StageMenu::Document => (
            "live-stage-document",
            "ArrowDown01Icon",
            t.tr("File actions", "文件操作"),
        ),
        StageMenu::Editors => (
            "live-stage-editors",
            "CodeIcon",
            t.tr("Open in editor", "在编辑器中打开"),
        ),
    };
    let open = ws.stage_menu_open && ws.stage_menu == menu;
    let bounds = Rc::new(Cell::new(Bounds::default()));
    let anchor = bounds.clone();
    div()
        .flex_none()
        .on_children_prepainted(move |rects, _, _| {
            if let Some(rect) = rects.first() {
                bounds.set(*rect);
                #[cfg(feature = "visual-tests")]
                crate::visual_tests::record_target(id, *rect);
            }
        })
        .child(
            tool(id, glyph, label, open, false, t)
                .aria_expanded(open)
                .when(menu == StageMenu::Document && !open, |d| {
                    d.opacity(0.)
                        .group_hover("stage-path", |s| s.opacity(1.))
                        .focus_visible(|s| s.opacity(1.))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    let ws = this.live_files.projects.entry(index).or_default();
                    ws.hover.dismiss();
                    ws.stage_menu_open = !open;
                    ws.stage_menu = menu;
                    ws.stage_menu_anchor = anchor.get();
                    ws.encoding_menu_open = false;
                    ws.preview_menu_open = false;
                    ws.editors_menu_open = !open && menu == StageMenu::Editors;
                    if ws.editors_menu_open {
                        actions::request_editors_list(this, index, false, cx);
                    }
                    cx.notify();
                })),
        )
}

fn close(this: &mut Workbench, index: usize, cx: &mut Context<Workbench>) {
    if let Some(ws) = this.live_files.projects.get_mut(&index) {
        ws.close_stage_menu();
        cx.notify();
    }
}

impl Workbench {
    pub(crate) fn dismiss_file_stage_menu(&mut self, held: bool, cx: &mut Context<Self>) -> bool {
        let Some(index) = self.file_project_index() else {
            return false;
        };
        let ui = &self.panes.files.per_project[index];
        if ui
            .active_tab
            .and_then(|i| ui.tabs.get(i))
            .is_none_or(|tab| tab.view_mode == DocViewMode::Diff)
        {
            return false;
        }
        let Some(ws) = self
            .live_files
            .projects
            .get_mut(&index)
            .filter(|ws| ws.stage_menu_open)
        else {
            return false;
        };
        if !held {
            if ws.encoding_menu_open {
                ws.encoding_menu_open = false;
            } else {
                ws.close_stage_menu();
            }
            cx.notify();
        }
        true
    }
}

fn card(id: &'static str, width: f32, height: f32, t: Theme) -> Stateful<Div> {
    col()
        .id(id)
        .role(Role::Menu)
        .w(px(width * t.ui_scale()))
        .max_h(px(height))
        .p(px(5.))
        .rounded(px(11.))
        .bg(t.c("popover"))
        .border_1()
        .border_color(t.c("border-default"))
        .shadow(crate::sidebar::popover_shadows(t))
        .text_size(px(t.ui))
        .text_color(t.c("text-primary"))
        .occlude()
        .overflow_y_scroll()
}

fn item(
    id: &'static str,
    glyph: Option<&'static str>,
    label: &'static str,
    disabled: bool,
    t: Theme,
) -> Stateful<Div> {
    crate::ui::test_target(row(), id)
        .id(id)
        .role(Role::MenuItem)
        .aria_label(label)
        .w_full()
        .flex_none()
        .h(px(32. * t.ui_scale()))
        .px(px(8.))
        .gap(px(8.))
        .rounded(px(6.))
        .when(disabled, |d| d.opacity(0.4))
        .when(!disabled, |d| {
            d.cursor_pointer()
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.bg(t.c("bg-selected")))
                .hover(|s| s.bg(t.c("bg-hover")))
        })
        .when_some(glyph, |d, icon_name| {
            d.child(icon(icon_name, 16. * t.ui_scale(), t.c("text-secondary")))
        })
        .child(div().min_w_0().flex_1().truncate().child(label))
}

pub(super) struct Target<'a> {
    pub index: usize,
    pub path: &'a str,
    pub valid_path: bool,
    pub local: bool,
    pub can_attach: bool,
    pub editing: bool,
}

pub(super) fn overlay(
    this: &Workbench,
    target: Target<'_>,
    window: &Window,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let index = target.index;
    let ws = &this.live_files.projects[&index];
    let trigger = ws.stage_menu_anchor;
    let sub = Rc::new(Cell::new(None::<Bounds<Pixels>>));
    let outside = sub.clone();
    let height = (window.viewport_size().height.as_f32() - 56.).max(100.);
    let mut main = card("live-stage-popup", 224., height, t).on_mouse_down_out(cx.listener(
        move |this, event: &MouseDownEvent, _, cx| {
            if !trigger.contains(&event.position)
                && !outside.get().is_some_and(|b| b.contains(&event.position))
            {
                close(this, index, cx);
            }
        },
    ));
    let mut flyout = None;
    match ws.stage_menu {
        StageMenu::Editors => {
            main = main.child(context_menu::render_editors_inline_list(
                this,
                index,
                target.path.to_owned(),
                "stage-editor",
                false,
                t,
                cx,
            ));
        }
        StageMenu::Document => {
            main = document_menu(main, this, &target, t, cx);
        }
        StageMenu::More => {
            let root = &this.panes.projects[index].key;
            let path = target.path;
            let parsed = crate::files_live::parse_root_file_tab_id(root, path);
            let agent = ws.agent_tabs.contains(path);
            let absolute = if agent {
                path.to_owned()
            } else {
                diff_view::join_project_path(parsed.root, parsed.path)
            };
            let relative = parsed.path.to_owned();
            let enc = ws.operations.encodings.get(path);
            let show_encoding = !agent
                && (enc.is_some() || matches!(ws.documents.get(path), Some(Document::Text(_))));
            let disabled = ws.saving(path)
                || ws.changing_encoding(path)
                || ws.documents.get(path).is_some_and(Document::dirty);
            let reveal = path.to_owned();
            main = main
                .child(copy_item(index, absolute, false, t, cx))
                .when(!agent, |d| d.child(copy_item(index, relative, true, t, cx)))
                .when(target.local, |d| {
                    d.child(
                        item(
                            "live-more-reveal",
                            Some("FolderOpenIcon"),
                            show_in_file_manager_label(t),
                            ws.revealing(),
                            t,
                        )
                        .when(!ws.revealing(), |d| {
                            d.on_click(cx.listener(move |this, _, _, cx| {
                                close(this, index, cx);
                                reveal_in_file_manager(this, index, reveal.clone(), cx);
                            }))
                        })
                        .on_hover(cx.listener(
                            move |this, hover, _, cx| {
                                if *hover {
                                    hide_encoding(this, index, cx);
                                }
                            },
                        )),
                    )
                });
            if show_encoding {
                let open = ws.encoding_menu_open && !disabled;
                let row_bounds = Rc::new(Cell::new(Bounds::default()));
                let hover_bounds = row_bounds.clone();
                let click_bounds = row_bounds.clone();
                let row = item(
                    "live-more-encoding-toggle",
                    Some("TextFontIcon"),
                    t.tr("Encoding", "编码"),
                    disabled,
                    t,
                )
                .aria_expanded(open)
                .when(open, |d| d.bg(t.c("bg-selected")))
                .child(icon("ArrowRight01Icon", 13., t.c("text-secondary")))
                .when(!disabled, |d| {
                    d.on_hover(cx.listener(move |this, hover, _, cx| {
                        if *hover {
                            show_encoding_menu(this, index, hover_bounds.get(), cx);
                        }
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        show_encoding_menu(this, index, click_bounds.get(), cx);
                    }))
                });
                main = main.child(
                    div()
                        .flex_none()
                        .w_full()
                        .on_children_prepainted(move |rects, _, _| {
                            if let Some(rect) = rects.first() {
                                row_bounds.set(*rect);
                            }
                        })
                        .child(row),
                );
                if open {
                    flyout = Some(
                        anchored()
                            .attach(ws.encoding_anchor, Anchor::TopRight)
                            .offset(point(px(8.), px(-6.)))
                            .snap_to_window_with_margin(px(8.))
                            .child(
                                div()
                                    .on_children_prepainted(move |rects, _, _| {
                                        sub.set(rects.first().copied())
                                    })
                                    .child(encoding_menu(index, path, enc, height, t, cx)),
                            ),
                    );
                }
            }
        }
    }
    let popup = anchored()
        .anchor(Anchor::TopRight)
        .attach(trigger, Anchor::BottomRight)
        .offset(point(px(0.), px(4.)))
        .snap_to_window_with_margin(px(8.))
        .child(main);
    deferred(div().absolute().child(popup).children(flyout))
        .with_priority(120)
        .into_any_element()
}

fn copy_item(
    index: usize,
    path: String,
    relative: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let (id, label, notice) = if relative {
        (
            "live-more-copy-rel",
            t.tr("Copy relative path", "复制相对路径"),
            t.tr("Relative path copied", "已复制相对路径"),
        )
    } else {
        (
            "live-more-copy-abs",
            t.tr("Copy path", "复制路径"),
            t.tr("Path copied", "已复制路径"),
        )
    };
    item(id, Some("Link01Icon"), label, false, t)
        .on_hover(cx.listener(move |this, hover, _, cx| {
            if *hover {
                hide_encoding(this, index, cx);
            }
        }))
        .on_click(cx.listener(move |this, _, _, cx| {
            close(this, index, cx);
            cx.write_to_clipboard(ClipboardItem::new_string(path.clone()));
            this.notice(notice, cx);
        }))
}

fn show_encoding_menu(
    this: &mut Workbench,
    index: usize,
    bounds: Bounds<Pixels>,
    cx: &mut Context<Workbench>,
) {
    if let Some(ws) = this.live_files.projects.get_mut(&index)
        && ws.stage_menu_open
        && !ws.encoding_menu_open
    {
        ws.encoding_menu_open = true;
        ws.encoding_anchor = bounds;
        cx.notify();
    }
}

fn hide_encoding(this: &mut Workbench, index: usize, cx: &mut Context<Workbench>) {
    if let Some(ws) = this.live_files.projects.get_mut(&index)
        && ws.encoding_menu_open
    {
        ws.encoding_menu_open = false;
        cx.notify();
    }
}

fn encoding_menu(
    index: usize,
    path: &str,
    enc: Option<&ShownEncoding>,
    height: f32,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let chosen = enc.and_then(|e| e.chosen);
    let recognized = enc.filter(|e| e.chosen.is_none()).and_then(|e| e.used);
    let mut list = card("live-stage-encoding", 148., height, t);
    for encoding in std::iter::once(None).chain(TextEncoding::ALL.iter().copied().map(Some)) {
        let path = path.to_owned();
        let id = encoding.map_or("live-enc-auto", TextEncoding::wire_label);
        let label = encoding.map_or_else(|| t.tr("Automatic", "自动"), TextEncoding::display_name);
        let active = encoding == chosen;
        let choice = item(id, None, label, false, t)
            .aria_selected(active)
            .when_some(
                recognized.filter(|_| encoding.is_none()),
                |d, recognized| {
                    d.child(
                        div()
                            .text_size(px(11. * t.ui_scale()))
                            .text_color(t.c("text-tertiary"))
                            .child(recognized.display_name()),
                    )
                },
            )
            .when(active, |d| {
                d.child(icon("Tick02Icon", 14., t.c("text-primary")))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                close(this, index, cx);
                if !active {
                    actions::set_file_encoding(this, index, path.clone(), encoding, false, cx);
                }
            }));
        list = list.child(choice);
        if encoding.is_none() {
            list = list.child(
                div()
                    .flex_none()
                    .w_full()
                    .h(px(1.))
                    .my(px(5.))
                    .bg(t.c("border-subtle")),
            );
        }
    }
    list
}

pub(super) fn reload(this: &mut Workbench, index: usize, path: &str, cx: &mut Context<Workbench>) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let ws = this.live_files.projects.entry(index).or_default();
    if ws.saving(path) {
        return;
    }
    if ws.dirty_under(path) {
        ws.confirm = Some(Confirm::Discard {
            path: path.to_owned(),
            close: false,
        });
    } else {
        ws.forget(path);
    }
    cx.notify();
}

fn document_menu(
    mut main: Stateful<Div>,
    this: &Workbench,
    target: &Target<'_>,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let index = target.index;
    let ws = &this.live_files.projects[&index];
    let path = target.path;
    let root = &this.panes.projects[index].key;
    let parsed = crate::files_live::parse_root_file_tab_id(root, path);
    let add =
        |id,
         glyph,
         label,
         action: fn(&mut Workbench, usize, &str, &mut Window, &mut Context<Workbench>)| {
            let path = path.to_owned();
            item(id, Some(glyph), label, false, t).on_click(cx.listener(
                move |this, _, window, cx| {
                    close(this, index, cx);
                    action(this, index, &path, window, cx);
                },
            ))
        };
    if target.editing {
        let wrap = this.panes.files.per_project[index].soft_wrap;
        main = main
            .child(add(
                "live-editor-find",
                "Search01Icon",
                t.tr("Find in file", "在文件中查找"),
                |this, index, path, window, cx| {
                    if let Some(Document::Text(text)) =
                        this.live_files.projects[&index].documents.get(path)
                    {
                        text.editor.update(cx, |state, cx| {
                            if state.search_session().open {
                                state.close_search(cx);
                                state.focus(window, cx);
                            } else {
                                state.open_search(false, cx);
                            }
                        });
                    }
                },
            ))
            .child(
                add(
                    "live-wrap",
                    "TextWrapIcon",
                    t.tr("Wrap lines", "自动换行"),
                    |this, index, _, window, cx| {
                        let ui = &mut this.panes.files.per_project[index];
                        ui.soft_wrap = !ui.soft_wrap;
                        for doc in this.live_files.projects[&index].documents.values() {
                            if let Document::Text(text) = doc {
                                text.editor.update(cx, |state, cx| {
                                    state.set_soft_wrap(ui.soft_wrap, window, cx)
                                });
                            }
                        }
                    },
                )
                .when(wrap, |d| {
                    d.child(icon("Tick02Icon", 14., t.c("text-primary")))
                }),
            );
    }
    if !ws.saving(path) && !ws.documents.get(path).is_some_and(Document::dirty) {
        main = main.child(add(
            "live-reload",
            "RefreshIcon",
            t.tr("Reload", "重新加载"),
            |this, index, path, _, cx| {
                reload(this, index, path, cx);
            },
        ));
    }
    if target.valid_path {
        main = main
            .child(
                add(
                    "live-stage-history",
                    "GitCommitIcon",
                    t.tr("File Git history", "单文件 Git 历史"),
                    |this, index, path, _, cx| {
                        actions::toggle_file_history(this, index, path, cx);
                    },
                )
                .when(ws.history.open && ws.history.tab_id == path, |d| {
                    d.child(icon("Tick02Icon", 14., t.c("text-primary")))
                }),
            )
            .child(add(
                "live-reveal-tree",
                "Gps01Icon",
                t.tr("Reveal in file tree", "在文件树中定位"),
                |this, index, path, window, cx| {
                    reveal_in_tree(this, index, path, window, cx);
                },
            ));
    }
    if target.local {
        main = main.child(add(
            "live-more-open-app",
            "LinkSquare02Icon",
            t.tr("Open with default app", "使用默认应用打开"),
            |this, index, path, _, cx| {
                actions::open_in_default_app(this, index, path.to_owned(), cx);
            },
        ));
    }
    if target.valid_path && !parsed.is_external {
        main = main.child(add(
            "live-more-terminal",
            "ComputerTerminal01Icon",
            t.tr("Open terminal here", "在此打开终端"),
            |this, index, path, window, cx| {
                actions::open_terminal_in_folder(this, index, parent_folder(path), window, cx);
            },
        ));
    }
    if target.can_attach {
        main = main.child(add(
            "live-stage-attach",
            "Attachment01Icon",
            t.tr("Attach to chat", "附加到聊天"),
            |this, index, path, _, cx| {
                actions::attach_project_file_to_chat(this, index, path.to_owned(), cx);
            },
        ));
    }
    main
}
