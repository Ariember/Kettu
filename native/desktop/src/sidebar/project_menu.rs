//! Upstream-aligned project and "No project" row menu (`project-menu.tsx` + `project-menu.ts`).
//!
//! Renders the compact `MenuWhat` header (project name + computer location), five grouped sections
//! separated by inset hairlines, and right-opening submenus for Move to group, Open with, and Open
//! in editor.
use super::*;
use crate::ui::test_target;
use gpui::{Anchor, Anchored, Bounds, ClipboardItem, ElementId, MouseDownEvent, Pixels, Point};
use std::{cell::Cell, path::Path, rc::Rc};

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Menu {
    pub project: String,
    trigger: Trigger,
    submenu: Option<(Branch, Bounds<Pixels>)>,
    editor_submenu: Option<Bounds<Pixels>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Trigger {
    Button(Bounds<Pixels>),
    Point(Point<Pixels>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Branch {
    Group,
    OpenWith,
}

impl Menu {
    pub(super) fn from_button(project: String, anchor: Bounds<Pixels>) -> Self {
        Self {
            project,
            trigger: Trigger::Button(anchor),
            submenu: None,
            editor_submenu: None,
        }
    }

    pub(super) fn from_point(project: String, pos: Point<Pixels>) -> Self {
        Self {
            project,
            trigger: Trigger::Point(pos),
            submenu: None,
            editor_submenu: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProjectMenuItem {
    NewSession,
    NewRoutine,
    Pin,
    Group,
    OpenWith,
    ImportSessions,
    ArchiveFinished,
    ShowArchived,
    Settings,
    ChangeFolder,
    Archive,
    Remove,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProjectOpenWithItem {
    OpenInTerminal,
    ShowInFileManager,
    CopyPath,
    OpenInEditor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NoProjectMenuItem {
    NewSession,
    Pin,
    ImportSessions,
    ArchiveFinished,
    ShowArchived,
}

#[derive(Clone, Copy, Debug, Default)]
struct ProjectMenuContext {
    can_pin: bool,
    can_group: bool,
    can_import: bool,
    finished_count: usize,
    can_settings: bool,
    can_change_folder: bool,
    can_archive: bool,
    can_remove: bool,
    gone: bool,
    away: bool,
    pin_pending: bool,
    write_busy: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct NoProjectMenuContext {
    can_pin: bool,
    can_import: bool,
    finished_count: usize,
}

fn project_menu_groups(ctx: ProjectMenuContext) -> Vec<Vec<ProjectMenuItem>> {
    use ProjectMenuItem as I;
    let mut groups: Vec<Vec<I>> = Vec::with_capacity(5);
    groups.push(vec![I::NewSession, I::NewRoutine]);

    let mut organize = Vec::with_capacity(2);
    if ctx.can_pin {
        organize.push(I::Pin);
    }
    if ctx.can_group {
        organize.push(I::Group);
    }
    if !organize.is_empty() {
        groups.push(organize);
    }

    let mut io = Vec::with_capacity(2);
    io.push(I::OpenWith);
    if ctx.can_import {
        io.push(I::ImportSessions);
    }
    groups.push(io);

    let mut archive = Vec::with_capacity(2);
    if ctx.finished_count > 0 {
        archive.push(I::ArchiveFinished);
    }
    archive.push(I::ShowArchived);
    groups.push(archive);

    let mut manage = Vec::with_capacity(4);
    if ctx.can_settings {
        manage.push(I::Settings);
    }
    if ctx.can_change_folder {
        manage.push(I::ChangeFolder);
    }
    if ctx.can_archive {
        manage.push(I::Archive);
    }
    if ctx.can_remove {
        manage.push(I::Remove);
    }
    if !manage.is_empty() {
        groups.push(manage);
    }
    groups
}

fn project_open_with_items(
    revealable: bool,
    terminal: bool,
    open_in_editor: bool,
) -> Vec<ProjectOpenWithItem> {
    use ProjectOpenWithItem as O;
    let mut items = Vec::with_capacity(4);
    if terminal {
        items.push(O::OpenInTerminal);
    }
    if revealable {
        items.push(O::ShowInFileManager);
    }
    items.push(O::CopyPath);
    if open_in_editor {
        items.push(O::OpenInEditor);
    }
    items
}

fn no_project_menu_groups(ctx: NoProjectMenuContext) -> Vec<Vec<NoProjectMenuItem>> {
    use NoProjectMenuItem as N;
    let mut groups: Vec<Vec<N>> = Vec::with_capacity(3);
    let mut first = vec![N::NewSession];
    if ctx.can_pin {
        first.push(N::Pin);
    }
    groups.push(first);
    if ctx.can_import {
        groups.push(vec![N::ImportSessions]);
    }
    let mut third = Vec::with_capacity(2);
    if ctx.finished_count > 0 {
        third.push(N::ArchiveFinished);
    }
    third.push(N::ShowArchived);
    groups.push(third);
    groups
}

fn is_project_item_disabled(item: ProjectMenuItem, ctx: ProjectMenuContext) -> bool {
    use ProjectMenuItem as I;
    match item {
        // Copying the path inside Open with always works, so its trigger stays enabled.
        I::OpenWith => false,
        I::NewSession | I::NewRoutine | I::ImportSessions => ctx.gone || ctx.away,
        // A missing folder is what Change folder is for.
        I::ChangeFolder => ctx.away || ctx.write_busy,
        I::Pin => ctx.away || ctx.pin_pending,
        I::Group | I::Settings | I::Archive | I::Remove => ctx.away || ctx.write_busy,
        I::ArchiveFinished | I::ShowArchived => ctx.away,
    }
}

fn is_open_with_disabled(item: ProjectOpenWithItem, gone: bool, away: bool) -> bool {
    match item {
        ProjectOpenWithItem::CopyPath => false,
        ProjectOpenWithItem::OpenInTerminal
        | ProjectOpenWithItem::ShowInFileManager
        | ProjectOpenWithItem::OpenInEditor => gone || away,
    }
}

fn project_copy_path_text(primary: &str, folders: &[String]) -> String {
    if folders.is_empty() {
        primary.to_owned()
    } else {
        folders.join("\n")
    }
}

fn file_manager_show_label(t: Theme) -> &'static str {
    if cfg!(target_os = "macos") {
        t.tr("Show in Finder", "在访达中显示")
    } else if cfg!(windows) {
        t.tr("Show in Explorer", "在资源管理器中显示")
    } else {
        t.tr("Show in the file manager", "在文件管理器中显示")
    }
}

fn show_in_fm_shortcut() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌥⌘R"
    } else {
        "Alt+Ctrl+R"
    }
}

fn copy_path_shortcut() -> &'static str {
    if cfg!(target_os = "macos") {
        "⇧⌘C"
    } else {
        "Shift+Ctrl+C"
    }
}

fn menu_inset_divider(t: Theme) -> Div {
    div().w_full().flex_shrink_0().px(px(8.)).my(px(5.)).child(
        div()
            .w_full()
            .h(px(1.))
            .bg(t.c("border-subtle"))
            .opacity(0.7),
    )
}

fn menu_what_row(name: String, where_label: String, t: Theme) -> Div {
    let scale = t.ui_scale();
    row()
        .w_full()
        .flex_shrink_0()
        .h(px((26. * scale).round().max(22.)))
        .px(px(8.))
        .pt(px(2.))
        .gap(px(12.))
        .text_size(px((12. * scale).round().max(11.)))
        .text_color(t.c("shell-faint"))
        .child(div().min_w_0().flex_1().truncate().child(name))
        .child(div().ml_auto().flex_shrink_0().child(where_label))
}

fn kettu_menu_row(
    id: impl Into<ElementId>,
    glyph: Option<&'static str>,
    label: impl Into<SharedString>,
    enabled: bool,
    destructive: bool,
    t: Theme,
) -> Stateful<Div> {
    let scale = t.ui_scale();
    let label_str: SharedString = label.into();
    let fg = if destructive {
        t.c("danger")
    } else {
        t.c("shell-ink")
    };
    row()
        .id(id)
        .role(Role::MenuItem)
        .aria_label(label_str.clone())
        .relative()
        .w_full()
        .flex_shrink_0()
        .h(px((30. * scale).round().max(24.)))
        .px(px(8.))
        .gap(px(10.))
        .rounded(crate::ui::menu_item_radius())
        .text_size(px(t.ui))
        .text_color(fg)
        .when(!enabled, |el| el.opacity(0.4))
        .when(enabled, |el| {
            el.cursor_pointer()
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.bg(t.c("shell-select")))
                .hover(move |s| s.bg(t.c("shell-hover")).text_color(fg))
        })
        .when_some(glyph, |el, name| {
            el.child(
                row()
                    .size(px(16.))
                    .justify_center()
                    .flex_shrink_0()
                    .child(icon(name, 16., t.c("shell-muted"))),
            )
        })
        .child(div().flex_1().min_w_0().truncate().child(label_str))
}

fn shortcut_hint(text: impl Into<SharedString>, t: Theme) -> Div {
    let scale = t.ui_scale();
    div()
        .ml_auto()
        .pl(px(12.))
        .flex_shrink_0()
        .text_size(px((12. * scale).round().max(11.)))
        .text_color(t.c("shell-faint"))
        .child(text.into())
}

impl Workbench {
    fn project_menu_where_label(&self) -> String {
        let t = self.theme;
        if !self.is_remote_workspace() {
            return t.tr("This computer", "本机").to_owned();
        }
        let host = self.current_computer_label();
        if t.zh {
            format!("在 {host} 上")
        } else {
            format!("On {host}")
        }
    }

    fn set_project_submenu(
        &mut self,
        next: Option<(Branch, Bounds<Pixels>)>,
        cx: &mut Context<Self>,
    ) {
        let Some(SidebarPopup::Project(menu)) = &mut self.sidebar.popup else {
            return;
        };
        let opening_open_with = matches!(next, Some((Branch::OpenWith, _)))
            && !matches!(menu.submenu, Some((Branch::OpenWith, _)));
        if menu.submenu != next || menu.editor_submenu.is_some() {
            menu.submenu = next;
            menu.editor_submenu = None;
            if opening_open_with {
                self.request_project_editors_list(false, cx);
            }
            cx.notify();
        }
    }

    fn set_project_editor_submenu(&mut self, next: Option<Bounds<Pixels>>, cx: &mut Context<Self>) {
        let Some(SidebarPopup::Project(menu)) = &mut self.sidebar.popup else {
            return;
        };
        if menu.editor_submenu != next {
            menu.editor_submenu = next;
            if next.is_some() {
                self.request_project_editors_list(false, cx);
            }
            cx.notify();
        }
    }

    fn copy_project_path(&mut self, project_path: &str, cx: &mut Context<Self>) {
        let folders = self
            .live
            .as_ref()
            .map(|live| live.project_folders(project_path))
            .unwrap_or_default();
        let text = project_copy_path_text(project_path, &folders);
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.notice(self.theme.tr("Path copied", "已复制路径"), cx);
    }

    pub(super) fn render_project_menu(
        &self,
        menu: Menu,
        viewport_height: Pixels,
        cx: &mut Context<Self>,
    ) -> Anchored {
        let t = self.theme;
        let scale = t.ui_scale().max(1.);
        let project_key = menu.project.clone();
        let is_scratch = project_key.trim().is_empty();
        let where_label = self.project_menu_where_label();
        let new_session_shortcut = self.settings.shortcuts.label("newSession");
        let scrollable = |panel: Stateful<Div>| {
            panel
                .max_h((viewport_height - px(16.)).max(px(1.)))
                .overflow_y_scroll()
        };

        let sub_bounds = Rc::new(Cell::new(None::<Bounds<Pixels>>));
        let editor_bounds = Rc::new(Cell::new(None::<Bounds<Pixels>>));
        let outside_sub = sub_bounds.clone();
        let outside_editor = editor_bounds.clone();
        let trigger_btn = match menu.trigger {
            Trigger::Button(bounds) => Some(bounds),
            Trigger::Point(_) => None,
        };

        let mut main = scrollable(popup_card("popup-project-menu", (224. * scale).round(), t))
            .bg(t.c("popover"))
            .role(Role::Menu)
            .when(menu.submenu.is_some(), |el| {
                el.on_scroll(cx.listener(|this, _, _, cx| this.set_project_submenu(None, cx)))
            })
            .aria_label(if is_scratch {
                t.tr("No project", "无项目")
            } else {
                t.tr("Project options", "项目操作")
            })
            .on_mouse_down_out(cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                let in_trigger = trigger_btn.is_some_and(|b| b.contains(&event.position));
                let in_sub = outside_sub
                    .get()
                    .is_some_and(|b| b.contains(&event.position));
                let in_editor = outside_editor
                    .get()
                    .is_some_and(|b| b.contains(&event.position));
                if !in_trigger && !in_sub && !in_editor && this.close_sidebar_popups(cx) {
                    cx.notify();
                }
            }));

        if is_scratch {
            main = self.populate_no_project_menu(main, &where_label, &new_session_shortcut, cx);
            return attach_project_menu(menu.trigger, main);
        }

        let live_ref = self.live.as_ref();
        let live_project = live_ref.and_then(|live| live.project(&project_key));
        let display_name = live_project
            .map(|p| p.name.clone())
            .unwrap_or_else(|| project_display_name(&project_key, t).to_owned());
        let has_handle = live_project.and_then(|p| p.handle()).is_some();
        let away = live_ref.is_some() && !self.services_ready();
        let gone = live_project.is_some_and(|p| p.missing);
        let pin_pending = live_ref.is_some_and(|live| live.project_pin_pending(&project_key));
        let write_busy = live_ref.is_some() && self.sidebar.projects.meta.has_pending_write();
        let finished_count = self.project_finished_archivable_count(&project_key);
        let can_pin = if live_ref.is_some() {
            live_project.is_some_and(|p| p.supports_pin())
        } else {
            true
        };
        let revealable = !self.is_remote_workspace() && live_ref.is_some();
        let ctx = ProjectMenuContext {
            can_pin,
            can_group: has_handle,
            can_import: live_ref.is_some(),
            finished_count,
            can_settings: has_handle,
            can_change_folder: has_handle,
            can_archive: has_handle,
            can_remove: has_handle,
            gone,
            away,
            pin_pending,
            write_busy,
        };
        let groups = project_menu_groups(ctx);
        let active_branch = menu.submenu.map(|(b, _)| b);
        let plugin_items = self.render_project_plugin_menu_items(&project_key, cx);
        let is_pinned = self.project_is_pinned(&project_key);
        let pin_target = live_ref.and_then(|live| live.project_pin_target(&project_key));
        let folder_changing = self.sidebar.projects.folder_change.is_in_progress();

        main = main.child(menu_what_row(display_name, where_label, t));

        let last_group_ix = groups.len().saturating_sub(1);
        let mut plugin_slot = (!plugin_items.is_empty()).then_some(plugin_items);
        for (group_ix, group) in groups.iter().enumerate() {
            if group_ix == last_group_ix
                && let Some(items) = plugin_slot.take()
            {
                main = main.children(items);
            }
            if group_ix > 0 {
                main = main.child(menu_inset_divider(t));
            }
            for &item in group {
                let disabled = is_project_item_disabled(item, ctx);
                main = main.child(self.render_project_menu_row(
                    item,
                    &project_key,
                    !disabled,
                    is_pinned,
                    pin_target.clone(),
                    finished_count,
                    folder_changing,
                    &new_session_shortcut,
                    active_branch,
                    cx,
                ));
            }
        }

        let mut popup = attach_project_menu(menu.trigger, main);
        if let Some((branch, anchor)) = menu.submenu {
            #[cfg(feature = "visual-tests")]
            let sub_target = match branch {
                Branch::Group => "proj-group-submenu",
                Branch::OpenWith => "proj-open-with-submenu",
            };
            let sub = match branch {
                Branch::Group => self.render_project_group_submenu(&project_key, scale, cx),
                Branch::OpenWith => self.render_project_open_with_submenu(
                    &project_key,
                    revealable,
                    gone,
                    away,
                    menu.editor_submenu.is_some(),
                    scale,
                    cx,
                ),
            };
            let track_sub = sub_bounds.clone();
            popup = popup.child(
                anchored()
                    .attach(anchor, Anchor::TopRight)
                    .offset(point(px(7.), px(-5.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        div()
                            .on_children_prepainted(move |rects, _, _| {
                                let rect = rects.first().copied();
                                track_sub.set(rect);
                                #[cfg(feature = "visual-tests")]
                                if let Some(rect) = rect {
                                    crate::visual_tests::record_target(sub_target, rect);
                                }
                            })
                            .child(scrollable(sub)),
                    ),
            );

            if branch == Branch::OpenWith
                && let Some(ed_anchor) = menu.editor_submenu
            {
                let editor_panel = self.render_project_editor_submenu(&project_key, scale, cx);
                let track_ed = editor_bounds.clone();
                popup = popup.child(
                    anchored()
                        .attach(ed_anchor, Anchor::TopRight)
                        .offset(point(px(7.), px(-5.)))
                        .snap_to_window_with_margin(px(8.))
                        .child(
                            div()
                                .on_children_prepainted(move |rects, _, _| {
                                    let rect = rects.first().copied();
                                    track_ed.set(rect);
                                    #[cfg(feature = "visual-tests")]
                                    if let Some(rect) = rect {
                                        crate::visual_tests::record_target(
                                            "proj-editor-submenu",
                                            rect,
                                        );
                                    }
                                })
                                .child(scrollable(editor_panel)),
                        ),
                );
            }
        }
        popup
    }

    fn populate_no_project_menu(
        &self,
        mut main: Stateful<Div>,
        where_label: &str,
        new_session_shortcut: &str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let live = self.live.is_some();
        let away = live && !self.services_ready();
        let finished_count = self.project_finished_archivable_count("");
        let groups = no_project_menu_groups(NoProjectMenuContext {
            can_pin: false,
            can_import: live,
            finished_count,
        });
        main = main.child(menu_what_row(
            t.tr("No project", "无项目").to_owned(),
            where_label.to_owned(),
            t,
        ));
        for (group_ix, group) in groups.iter().enumerate() {
            if group_ix > 0 {
                main = main.child(menu_inset_divider(t));
            }
            for &item in group {
                let enabled = !away;
                let row_el = match item {
                    NoProjectMenuItem::NewSession => kettu_menu_row(
                        "proj-menu-new",
                        Some("PencilEdit02Icon"),
                        t.tr("New session", "新建会话"),
                        enabled,
                        false,
                        t,
                    )
                    .when(!new_session_shortcut.is_empty(), |el| {
                        el.child(shortcut_hint(new_session_shortcut.to_owned(), t))
                    })
                    .when(enabled, |el| {
                        el.on_click(cx.listener(|this, _, window, cx| {
                            this.close_sidebar_popups(cx);
                            this.remember_live_project(None, cx);
                            this.new_session(None, window, cx);
                        }))
                    }),
                    NoProjectMenuItem::Pin => kettu_menu_row(
                        "proj-menu-pin",
                        Some("PinIcon"),
                        t.tr("Pin", "置顶"),
                        enabled,
                        false,
                        t,
                    ),
                    NoProjectMenuItem::ImportSessions => kettu_menu_row(
                        "proj-menu-import-sessions",
                        Some("InboxDownloadIcon"),
                        t.tr("Import sessions…", "导入会话…"),
                        enabled,
                        false,
                        t,
                    )
                    .when(enabled, |el| {
                        el.on_click(cx.listener(|this, _, window, cx| {
                            this.close_sidebar_popups(cx);
                            this.open_migration_cli_sessions(None, true, window, cx);
                        }))
                    }),
                    NoProjectMenuItem::ArchiveFinished => kettu_menu_row(
                        "proj-menu-archive-finished",
                        Some("Archive03Icon"),
                        t.tr("Archive finished sessions", "归档已完成会话"),
                        enabled,
                        false,
                        t,
                    )
                    .child(shortcut_hint(finished_count.to_string(), t))
                    .when(enabled, |el| {
                        el.on_click(cx.listener(|this, _, window, cx| {
                            this.close_sidebar_popups(cx);
                            this.archive_finished_sessions_in_project("", window, cx);
                        }))
                    }),
                    NoProjectMenuItem::ShowArchived => kettu_menu_row(
                        "proj-menu-show-archived",
                        Some("ViewIcon"),
                        t.tr("Show archived", "显示已归档"),
                        enabled,
                        false,
                        t,
                    )
                    .when(enabled, |el| {
                        el.on_click(cx.listener(|this, _, window, cx| {
                            this.close_sidebar_popups(cx);
                            this.open_archived_for_project(None, window, cx);
                        }))
                    }),
                };
                main = main.child(row_el);
            }
        }
        main
    }

    #[allow(clippy::too_many_arguments)]
    fn render_project_menu_row(
        &self,
        item: ProjectMenuItem,
        project_key: &str,
        enabled: bool,
        is_pinned: bool,
        pin_target: Option<crate::host::live::projects::PinTarget>,
        finished_count: usize,
        folder_changing: bool,
        new_session_shortcut: &str,
        active_branch: Option<Branch>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let proj = project_key.to_owned();
        let branch = match item {
            ProjectMenuItem::Group => Some(Branch::Group),
            ProjectMenuItem::OpenWith => Some(Branch::OpenWith),
            _ => None,
        };
        let bounds = Rc::new(Cell::new(Bounds::default()));
        let anchor_rec = bounds.clone();
        let hover_bounds = bounds.clone();
        let click_bounds = bounds.clone();

        let (id, glyph, label, destructive) = match item {
            ProjectMenuItem::NewSession => (
                "proj-menu-new",
                "PencilEdit02Icon",
                t.tr("New session", "新建会话"),
                false,
            ),
            ProjectMenuItem::NewRoutine => (
                "proj-menu-new-routine",
                "Clock01Icon",
                t.tr("New Routine…", "新建定时任务…"),
                false,
            ),
            ProjectMenuItem::Pin => (
                "proj-menu-pin",
                if is_pinned { "PinOffIcon" } else { "PinIcon" },
                if is_pinned {
                    t.tr("Unpin", "取消置顶")
                } else {
                    t.tr("Pin", "置顶")
                },
                false,
            ),
            ProjectMenuItem::Group => (
                "proj-menu-group",
                "FolderTransferIcon",
                t.tr("Move to group", "移入分组"),
                false,
            ),
            ProjectMenuItem::OpenWith => (
                "proj-menu-open-with",
                "SquareArrowUpRightIcon",
                t.tr("Open with", "打开方式"),
                false,
            ),
            ProjectMenuItem::ImportSessions => (
                "proj-menu-import-sessions",
                "InboxDownloadIcon",
                t.tr("Import sessions…", "导入会话…"),
                false,
            ),
            ProjectMenuItem::ArchiveFinished => (
                "proj-menu-archive-finished",
                "Archive03Icon",
                t.tr("Archive finished sessions", "归档已完成会话"),
                false,
            ),
            ProjectMenuItem::ShowArchived => (
                "proj-menu-show-archived",
                "ViewIcon",
                t.tr("Show archived", "显示已归档"),
                false,
            ),
            ProjectMenuItem::Settings => (
                "proj-menu-settings",
                "Settings02Icon",
                t.tr("Project settings…", "项目设置…"),
                false,
            ),
            ProjectMenuItem::ChangeFolder => (
                "proj-menu-change-folder",
                "FolderEditIcon",
                if folder_changing {
                    t.tr("Changing folder…", "正在更换文件夹…")
                } else {
                    t.tr("Change folder…", "更换文件夹…")
                },
                false,
            ),
            ProjectMenuItem::Archive => (
                "proj-menu-archive",
                "Archive03Icon",
                t.tr("Archive project", "归档项目"),
                false,
            ),
            ProjectMenuItem::Remove => (
                "proj-menu-remove",
                "Delete02Icon",
                t.tr("Remove project…", "移除项目…"),
                true,
            ),
        };

        let mut row_el = kettu_menu_row(id, Some(glyph), label, enabled, destructive, t).on_hover(
            cx.listener(move |this, &over, _, cx| {
                if over {
                    let next = if enabled {
                        branch.map(|b| (b, hover_bounds.get()))
                    } else {
                        None
                    };
                    this.set_project_submenu(next, cx);
                }
            }),
        );

        if item == ProjectMenuItem::NewSession && !new_session_shortcut.is_empty() {
            row_el = row_el.child(shortcut_hint(new_session_shortcut.to_owned(), t));
        } else if item == ProjectMenuItem::ArchiveFinished {
            row_el = row_el.child(shortcut_hint(finished_count.to_string(), t));
        } else if let Some(b) = branch {
            let expanded = active_branch == Some(b);
            row_el = row_el
                .aria_expanded(expanded)
                .when(expanded, |el| el.bg(t.c("shell-select")))
                .child(div().ml_auto().flex_shrink_0().child(icon(
                    "ArrowRight01Icon",
                    13.5,
                    t.c("shell-faint"),
                )));
        }

        if enabled {
            row_el = row_el.on_click(cx.listener(move |this, _, window, cx| {
                if let Some(b) = branch {
                    this.set_project_submenu(Some((b, click_bounds.get())), cx);
                    return;
                }
                this.close_sidebar_popups(cx);
                match item {
                    ProjectMenuItem::NewSession => {
                        this.remember_live_project(Some(proj.clone()), cx);
                        this.new_session(Some(proj.clone()), window, cx);
                    }
                    ProjectMenuItem::NewRoutine => {
                        this.open_new_routine_for_project(proj.clone(), window, cx);
                    }
                    ProjectMenuItem::Pin => {
                        if let Some(target) = &pin_target {
                            this.change_project_pin(target, cx);
                        } else if this.live.is_none() {
                            this.sidebar.toggle_project_pinned(&proj);
                        }
                        cx.notify();
                    }
                    ProjectMenuItem::ImportSessions => {
                        this.open_migration_cli_sessions(Some(proj.clone()), false, window, cx);
                    }
                    ProjectMenuItem::ArchiveFinished => {
                        this.archive_finished_sessions_in_project(&proj, window, cx);
                    }
                    ProjectMenuItem::ShowArchived => {
                        this.open_archived_for_project(Some(proj.clone()), window, cx);
                    }
                    ProjectMenuItem::Settings => {
                        this.open_edit_project_dialog(proj.clone(), window, cx);
                    }
                    ProjectMenuItem::ChangeFolder => {
                        this.pick_project_change_folder(proj.clone(), window, cx);
                    }
                    ProjectMenuItem::Archive => {
                        this.request_archive_live_project(&proj, cx);
                    }
                    ProjectMenuItem::Remove => {
                        this.open_project_remove_confirm(proj.clone(), window, cx);
                    }
                    ProjectMenuItem::Group | ProjectMenuItem::OpenWith => {}
                }
            }));
        }

        div()
            .w_full()
            .flex_shrink_0()
            .on_children_prepainted(move |rects, _, _| {
                if let Some(&rect) = rects.first() {
                    anchor_rec.set(rect);
                    #[cfg(feature = "visual-tests")]
                    crate::visual_tests::record_target(id, rect);
                }
            })
            .child(row_el)
    }

    fn render_project_group_submenu(
        &self,
        project_key: &str,
        scale: f32,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let meta = &self.sidebar.projects.meta;
        let current_group = meta.group_id_of(project_key).map(str::to_owned);
        let in_valid_group = current_group
            .as_deref()
            .is_some_and(|gid| meta.groups.iter().any(|g| g.id == gid));

        let mut panel = popup_card("proj-group-submenu", (192. * scale).round(), t)
            .bg(t.c("popover"))
            .role(Role::Menu)
            .aria_label(t.tr("Move to group", "移入分组"));

        if !meta.groups.is_empty() {
            for (idx, group) in meta.groups.iter().enumerate() {
                let checked = current_group.as_deref() == Some(group.id.as_str());
                let path = project_key.to_owned();
                let gid = group.id.clone();
                let row_el = kettu_menu_row(
                    ("proj-group-opt", idx),
                    None,
                    group.name.clone(),
                    true,
                    false,
                    t,
                )
                .aria_selected(checked)
                .when(checked, |el| {
                    el.child(div().ml_auto().flex_shrink_0().child(icon(
                        "Tick02Icon",
                        13.,
                        t.c("shell-ink"),
                    )))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.close_sidebar_popups(cx);
                    if !checked {
                        this.move_live_project(&path, None, Some(Some(&gid)), cx);
                    }
                }));
                panel = panel.child(row_el);
            }
            panel = panel.child(menu_inset_divider(t));
        }

        if in_valid_group {
            let path = project_key.to_owned();
            panel = panel.child(
                kettu_menu_row(
                    "proj-group-remove",
                    Some("FolderMinusIcon"),
                    t.tr("Remove from group", "移出分组"),
                    true,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.close_sidebar_popups(cx);
                    this.move_live_project(&path, None, Some(None), cx);
                })),
            );
        }

        let path_new = project_key.to_owned();
        panel.child(
            kettu_menu_row(
                "proj-group-new",
                Some("Add01Icon"),
                t.tr("New group…", "新建分组…"),
                true,
                false,
                t,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_create_group_editor(Some(path_new.clone()), window, cx);
            })),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_project_open_with_submenu(
        &self,
        project_key: &str,
        revealable: bool,
        gone: bool,
        away: bool,
        editor_open: bool,
        scale: f32,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let show_editor = revealable && !gone && !away && self.services_ready();
        let items = project_open_with_items(revealable, true, show_editor);
        let last_editor = self
            .live_files
            .editors
            .last_editor_name()
            .map(str::to_owned);

        let mut panel = popup_card("proj-open-with-submenu", (236. * scale).round(), t)
            .bg(t.c("popover"))
            .role(Role::Menu)
            .aria_label(t.tr("Open with", "打开方式"));

        for item in items {
            let enabled = !is_open_with_disabled(item, gone, away);
            let proj = project_key.to_owned();
            match item {
                ProjectOpenWithItem::OpenInTerminal => {
                    panel = panel.child(
                        kettu_menu_row(
                            "proj-open-terminal",
                            Some("ComputerTerminal01Icon"),
                            t.tr("Open in terminal", "在终端中打开"),
                            enabled,
                            false,
                            t,
                        )
                        .on_hover(cx.listener(|this, &over, _, cx| {
                            if over {
                                this.set_project_editor_submenu(None, cx);
                            }
                        }))
                        .when(enabled, |el| {
                            el.on_click(cx.listener(move |this, _, window, cx| {
                                this.open_project_pane(&proj, Pane::Terminal, window, cx);
                            }))
                        }),
                    );
                }
                ProjectOpenWithItem::ShowInFileManager => {
                    panel = panel.child(
                        kettu_menu_row(
                            "proj-open-fm",
                            Some("Folder01Icon"),
                            file_manager_show_label(t),
                            enabled,
                            false,
                            t,
                        )
                        .child(shortcut_hint(show_in_fm_shortcut(), t))
                        .on_hover(cx.listener(|this, &over, _, cx| {
                            if over {
                                this.set_project_editor_submenu(None, cx);
                            }
                        }))
                        .when(enabled, |el| {
                            el.on_click(cx.listener(move |this, _, _, cx| {
                                this.close_sidebar_popups(cx);
                                cx.reveal_path(Path::new(&proj));
                                cx.notify();
                            }))
                        }),
                    );
                }
                ProjectOpenWithItem::CopyPath => {
                    panel = panel.child(
                        kettu_menu_row(
                            "proj-open-copy-path",
                            Some("Copy01Icon"),
                            t.tr("Copy path", "复制路径"),
                            enabled,
                            false,
                            t,
                        )
                        .child(shortcut_hint(copy_path_shortcut(), t))
                        .on_hover(cx.listener(|this, &over, _, cx| {
                            if over {
                                this.set_project_editor_submenu(None, cx);
                            }
                        }))
                        .when(enabled, |el| {
                            el.on_click(cx.listener(move |this, _, _, cx| {
                                this.close_sidebar_popups(cx);
                                this.copy_project_path(&proj, cx);
                            }))
                        }),
                    );
                }
                ProjectOpenWithItem::OpenInEditor => {
                    let bounds = Rc::new(Cell::new(Bounds::default()));
                    let rec = bounds.clone();
                    let hov = bounds.clone();
                    let clk = bounds.clone();
                    let mut row_el = kettu_menu_row(
                        "proj-open-editor",
                        Some("CodeIcon"),
                        t.tr("Open in editor", "在编辑器中打开"),
                        enabled,
                        false,
                        t,
                    )
                    .aria_expanded(editor_open)
                    .when(editor_open, |el| el.bg(t.c("shell-select")))
                    .on_hover(cx.listener(move |this, &over, _, cx| {
                        if over && enabled {
                            this.set_project_editor_submenu(Some(hov.get()), cx);
                        }
                    }))
                    .when(enabled, |el| {
                        el.on_click(cx.listener(move |this, _, _, cx| {
                            this.set_project_editor_submenu(Some(clk.get()), cx);
                        }))
                    });
                    row_el = row_el.child(
                        row()
                            .ml_auto()
                            .gap(px(4.))
                            .flex_shrink_0()
                            .when_some(last_editor.clone(), |el, name| {
                                el.child(
                                    div()
                                        .max_w(px(88.))
                                        .truncate()
                                        .text_size(px((11.5 * scale).round()))
                                        .text_color(t.c("shell-faint"))
                                        .child(name),
                                )
                            })
                            .child(icon("ArrowRight01Icon", 13.5, t.c("shell-faint"))),
                    );
                    panel = panel.child(
                        div()
                            .w_full()
                            .flex_shrink_0()
                            .on_children_prepainted(move |rects, _, _| {
                                if let Some(&rect) = rects.first() {
                                    rec.set(rect);
                                    #[cfg(feature = "visual-tests")]
                                    crate::visual_tests::record_target("proj-open-editor", rect);
                                }
                            })
                            .child(row_el),
                    );
                }
            }
        }
        panel
    }

    fn render_project_editor_submenu(
        &self,
        project_key: &str,
        scale: f32,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let state = &self.live_files.editors;
        let mut panel = popup_card("proj-editor-submenu", (204. * scale).round(), t)
            .bg(t.c("popover"))
            .role(Role::Menu)
            .aria_label(t.tr("Open in editor", "在编辑器中打开"));

        if state.loading && !state.loaded {
            panel = panel.child(kettu_menu_row(
                "proj-editor-loading",
                None,
                t.tr("Finding editors…", "正在查找编辑器…"),
                false,
                false,
                t,
            ));
        } else if state.editors.is_empty() {
            panel = panel.child(kettu_menu_row(
                "proj-editor-empty",
                None,
                t.tr("No editors found", "未找到编辑器"),
                false,
                false,
                t,
            ));
        } else {
            let last_id = state.last.as_deref();
            for (idx, editor) in state.editors.iter().enumerate() {
                let checked = last_id == Some(editor.id.as_str());
                let ed_id = editor.id.clone();
                let proj = project_key.to_owned();
                panel = panel.child(
                    kettu_menu_row(
                        ("proj-editor-opt", idx),
                        Some("ComputerIcon"),
                        editor.name.clone(),
                        true,
                        false,
                        t,
                    )
                    .when(checked, |el| {
                        el.child(div().ml_auto().flex_shrink_0().child(icon(
                            "Tick02Icon",
                            12.5,
                            t.c("shell-ink"),
                        )))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.close_sidebar_popups(cx);
                        this.open_project_in_editor(&proj, &ed_id, cx);
                    })),
                );
            }
        }

        let proj_choose = project_key.to_owned();
        panel.child(menu_inset_divider(t)).child(
            kettu_menu_row(
                "proj-editor-choose",
                Some("FolderOpenIcon"),
                t.tr("Choose app…", "选择应用…"),
                true,
                false,
                t,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.close_sidebar_popups(cx);
                this.choose_project_editor_app(proj_choose.clone(), cx);
            })),
        )
    }
}

fn attach_project_menu(trigger: Trigger, content: Stateful<Div>) -> Anchored {
    let wrapped = test_target(div(), "popup-project-menu").child(content);
    match trigger {
        Trigger::Button(anchor) => anchored()
            .attach(anchor, Anchor::BottomLeft)
            .offset(point(px(0.), px(4.)))
            .snap_to_window_with_margin(px(8.))
            .child(wrapped),
        Trigger::Point(pos) => anchored()
            .position(pos)
            .anchor(Anchor::TopLeft)
            .snap_to_window_with_margin(px(8.))
            .child(wrapped),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_local_project_menu_matches_upstream_five_groups() {
        let groups = project_menu_groups(ProjectMenuContext {
            can_pin: true,
            can_group: true,
            can_import: true,
            finished_count: 158,
            can_settings: true,
            can_change_folder: true,
            can_archive: true,
            can_remove: true,
            gone: false,
            away: false,
            pin_pending: false,
            write_busy: false,
        });
        assert_eq!(
            groups,
            vec![
                vec![ProjectMenuItem::NewSession, ProjectMenuItem::NewRoutine],
                vec![ProjectMenuItem::Pin, ProjectMenuItem::Group],
                vec![ProjectMenuItem::OpenWith, ProjectMenuItem::ImportSessions],
                vec![
                    ProjectMenuItem::ArchiveFinished,
                    ProjectMenuItem::ShowArchived
                ],
                vec![
                    ProjectMenuItem::Settings,
                    ProjectMenuItem::ChangeFolder,
                    ProjectMenuItem::Archive,
                    ProjectMenuItem::Remove,
                ],
            ]
        );
    }

    #[test]
    fn omits_empty_groups_and_archive_finished_when_count_is_zero() {
        let groups = project_menu_groups(ProjectMenuContext {
            can_pin: false,
            can_group: false,
            can_import: true,
            finished_count: 0,
            can_settings: true,
            can_change_folder: true,
            can_archive: false,
            can_remove: true,
            ..ProjectMenuContext::default()
        });
        assert_eq!(
            groups,
            vec![
                vec![ProjectMenuItem::NewSession, ProjectMenuItem::NewRoutine],
                vec![ProjectMenuItem::OpenWith, ProjectMenuItem::ImportSessions],
                vec![ProjectMenuItem::ShowArchived],
                vec![
                    ProjectMenuItem::Settings,
                    ProjectMenuItem::ChangeFolder,
                    ProjectMenuItem::Remove,
                ],
            ]
        );
    }

    #[test]
    fn missing_folder_keeps_open_with_change_folder_and_management_enabled() {
        let ctx = ProjectMenuContext {
            gone: true,
            away: false,
            ..ProjectMenuContext::default()
        };
        assert!(is_project_item_disabled(ProjectMenuItem::NewSession, ctx));
        assert!(is_project_item_disabled(ProjectMenuItem::NewRoutine, ctx));
        assert!(is_project_item_disabled(
            ProjectMenuItem::ImportSessions,
            ctx
        ));
        assert!(!is_project_item_disabled(ProjectMenuItem::OpenWith, ctx));
        assert!(!is_project_item_disabled(
            ProjectMenuItem::ChangeFolder,
            ctx
        ));
        assert!(!is_project_item_disabled(ProjectMenuItem::Settings, ctx));
        assert!(!is_project_item_disabled(ProjectMenuItem::Archive, ctx));
        assert!(!is_project_item_disabled(ProjectMenuItem::Remove, ctx));

        assert!(!is_open_with_disabled(
            ProjectOpenWithItem::CopyPath,
            true,
            false
        ));
        assert!(is_open_with_disabled(
            ProjectOpenWithItem::OpenInTerminal,
            true,
            false
        ));
        assert!(is_open_with_disabled(
            ProjectOpenWithItem::ShowInFileManager,
            true,
            false
        ));
    }

    #[test]
    fn open_with_and_no_project_groups_match_upstream() {
        assert_eq!(
            project_open_with_items(true, true, true),
            vec![
                ProjectOpenWithItem::OpenInTerminal,
                ProjectOpenWithItem::ShowInFileManager,
                ProjectOpenWithItem::CopyPath,
                ProjectOpenWithItem::OpenInEditor,
            ]
        );
        assert_eq!(
            project_open_with_items(false, true, false),
            vec![
                ProjectOpenWithItem::OpenInTerminal,
                ProjectOpenWithItem::CopyPath,
            ]
        );
        assert_eq!(
            no_project_menu_groups(NoProjectMenuContext {
                can_pin: false,
                can_import: true,
                finished_count: 2,
            }),
            vec![
                vec![NoProjectMenuItem::NewSession],
                vec![NoProjectMenuItem::ImportSessions],
                vec![
                    NoProjectMenuItem::ArchiveFinished,
                    NoProjectMenuItem::ShowArchived
                ],
            ]
        );
        assert_eq!(
            project_copy_path_text("E:\\code\\Kettu", &[]),
            "E:\\code\\Kettu"
        );
        assert_eq!(
            project_copy_path_text(
                "E:\\code\\Kettu",
                &["E:\\code\\Kettu".into(), "E:\\code\\docs".into()]
            ),
            "E:\\code\\Kettu\nE:\\code\\docs"
        );
    }
}
