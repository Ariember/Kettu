use super::*;
use crate::{ui::test_target, worktrees_live::folders::FolderPurpose};
use gpui::Bounds;
use rows::StatusFilter;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Menu {
    anchor: Bounds<Pixels>,
    submenu: Option<(Branch, Bounds<Pixels>)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Branch {
    Sort,
    ShowOnly,
}

#[derive(Clone, Copy)]
enum Action {
    Locate,
    Open(Branch),
    Fold(bool),
    NewGroup,
    Import,
    Sort(ProjectSortMode),
    Filter(StatusFilter),
    Clear,
    Archives,
}

#[derive(Default)]
struct FoldScope {
    projects: HashSet<String>,
    groups: HashSet<String>,
    pinned: bool,
    any_open: bool,
}

impl Workbench {
    pub(super) fn projects_tools(&self, m: Metrics, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let open = matches!(self.sidebar.popup, Some(SidebarPopup::Projects(_)));
        let filtered = !self.sidebar.project_filters.is_empty();
        let anchor = Rc::new(Cell::new(Bounds::default()));
        let trigger = anchor.clone();
        let button = |id, glyph, label| {
            icon_btn(
                id,
                m.tool_size(),
                6.,
                glyph,
                14.,
                label,
                t.c("shell-muted"),
                t.c("shell-chip"),
                t,
            )
            .tab_stop(false)
        };
        row()
            .ml_auto()
            .gap(px(2.))
            .flex_shrink_0()
            .on_children_prepainted(move |bounds, _, _| trigger.set(bounds[0]))
            .child(
                test_target(div(), "projects-more").child(
                    button(
                        "projects-more",
                        "MoreHorizontalIcon",
                        t.tr("More actions", "更多操作"),
                    )
                    .aria_expanded(open)
                    .when(open || filtered, |b| b.bg(t.c("shell-select")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.close_sidebar_popups(cx);
                        if !open {
                            this.sidebar.popup = Some(SidebarPopup::Projects(Menu {
                                anchor: anchor.get(),
                                submenu: None,
                            }));
                        }
                        cx.notify();
                    })),
                ),
            )
            .when(!self.is_remote_workspace(), |el| {
                let browse = self.live.is_some() && self.services_ready();
                let label = if browse {
                    t.tr(
                        "Open project (right-click to browse host folders)",
                        "打开项目（右键浏览主机文件夹）",
                    )
                } else {
                    t.tr("Open project", "打开项目")
                };
                el.child(
                    test_target(div(), "projects-add").child(
                        button("projects-add", "Add01Icon", label)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_sidebar_popups(cx);
                                this.prompt_open_project(window, cx);
                            }))
                            .when(browse, |b| {
                                b.on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(|this, _, window, cx| {
                                        this.close_sidebar_popups(cx);
                                        this.open_host_folder_browser(
                                            FolderPurpose::AddProject,
                                            window,
                                            cx,
                                        );
                                    }),
                                )
                            }),
                    ),
                )
            })
    }

    fn project_fold_scope(&self) -> FoldScope {
        let (ids, _, _) = rows::visible_rows(&self.sessions);
        let tasks = if self.live.is_some() && !self.is_remote_workspace() {
            self.live_tasks.sidebar_tasks()
        } else {
            Vec::new()
        };
        let hierarchy = self.sidebar.hierarchy.borrow();
        let mut projects = rows::project_rows(
            self.live.as_ref(),
            &self.sidebar.pinned_projects,
            &self.sessions,
            &ids,
            &hierarchy,
            &tasks,
        );
        let filters = &self.sidebar.project_filters;
        projects.filter(filters, &self.sessions, &hierarchy);
        let pinned = !projects.pinned_projects.is_empty()
            || !projects.pinned_sessions.is_empty()
            || tasks
                .iter()
                .any(|task| task.pinned && rows::matches_task(task, filters));
        let mut scope = FoldScope {
            pinned,
            any_open: pinned && !self.sidebar.pinned_collapsed,
            ..Default::default()
        };
        scope
            .projects
            .extend(projects.folders.keys().map(|&path| path.to_owned()));
        let meta = &self.sidebar.projects.meta;
        let partitioned = rows::partition_projects_by_group(
            &projects.unpinned_projects,
            &meta.groups,
            &meta.by_path,
        );
        // A group hidden by the current filter must keep its fold state. Nested
        // folders under closed sections do not count as visible open headings.
        for section in partitioned.grouped {
            if filters.is_empty() || !section.projects.is_empty() {
                scope.any_open |= !self
                    .sidebar
                    .projects
                    .collapsed_groups
                    .contains(&section.group.id);
                scope.groups.insert(section.group.id.clone());
            }
        }
        scope.any_open |= partitioned
            .ungrouped
            .into_iter()
            .chain(partitioned.no_project)
            .any(|key| !self.sidebar.collapsed_projects.contains(key));
        scope
    }

    fn fold_visible_projects(&mut self, collapse: bool) {
        let scope = self.project_fold_scope();
        if scope.pinned {
            self.sidebar.pinned_collapsed = collapse;
        }
        if collapse {
            self.sidebar
                .expanded_all_rows
                .retain(|key| !scope.projects.contains(key));
            self.sidebar.collapsed_projects.extend(scope.projects);
            self.sidebar.projects.collapsed_groups.extend(scope.groups);
        } else {
            self.sidebar
                .collapsed_projects
                .retain(|key| !scope.projects.contains(key));
            self.sidebar
                .projects
                .collapsed_groups
                .retain(|key| !scope.groups.contains(key));
            self.sidebar.activity_projects_collapsed = false;
        }
    }

    fn set_projects_submenu(
        &mut self,
        next: Option<(Branch, Bounds<Pixels>)>,
        cx: &mut Context<Self>,
    ) {
        if let Some(SidebarPopup::Projects(menu)) = &mut self.sidebar.popup
            && menu.submenu != next
        {
            menu.submenu = next;
            cx.notify();
        }
    }

    fn run_projects_action(
        &mut self,
        action: Action,
        anchor: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(action, Action::Open(_)) {
            self.close_sidebar_popups(cx);
        }
        match action {
            Action::Open(branch) => {
                self.set_projects_submenu(Some((branch, anchor)), cx);
                return;
            }
            Action::Locate => self.locate_active_session(cx),
            Action::Sort(mode) => {
                if self.project_sort_mode() != mode {
                    self.toggle_project_sort(cx);
                }
            }
            Action::Filter(filter) => {
                let filters = &mut self.sidebar.project_filters;
                if let Some(index) = filters.iter().position(|f| *f == filter) {
                    filters.remove(index);
                } else {
                    filters.push(filter);
                }
                self.sidebar.activity_projects_collapsed = false;
            }
            Action::Clear => self.sidebar.project_filters.clear(),
            Action::Fold(collapse) => self.fold_visible_projects(collapse),
            Action::NewGroup => {
                self.sidebar.activity_projects_collapsed = false;
                self.open_create_group_editor(None, window, cx);
            }
            Action::Import => self.open_migration_cli_sessions(None, false, window, cx),
            Action::Archives => {
                self.load_archives(0, cx);
                self.load_live_projects_meta(cx);
            }
        }
        cx.notify();
    }

    pub(super) fn projects_filter_bar(
        &self,
        empty: bool,
        m: Metrics,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let names = self
            .sidebar
            .project_filters
            .iter()
            .map(|f| f.label(t))
            .collect::<Vec<_>>()
            .join(t.tr(", ", "、"));
        row()
            .w_full()
            .h(m.row_h)
            .px(m.row_pad)
            .gap(px(4.))
            .flex_shrink_0()
            .text_size(m.text(12.))
            .text_color(t.c("shell-muted"))
            .child(div().min_w_0().flex_1().truncate().child(names))
            .when(empty, |el| el.child(t.tr("No matches", "无匹配会话")))
            .child(
                test_target(div(), "projects-clear").child(
                    icon_btn(
                        "projects-clear",
                        m.tool_size(),
                        6.,
                        "Cancel01Icon",
                        13.,
                        t.tr("Clear filter", "清除筛选"),
                        t.c("shell-muted"),
                        t.c("shell-chip"),
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar.project_filters.clear();
                        cx.notify();
                    })),
                ),
            )
    }

    pub(super) fn render_projects_menu(
        &self,
        menu: Menu,
        cx: &mut Context<Self>,
    ) -> gpui::Anchored {
        let t = self.theme;
        let local = self.live.is_some() && !self.is_remote_workspace();
        let ready = local && self.services_ready();
        let locate = self.page == Page::Chat
            && self
                .sessions
                .get(self.sidebar_session_index(self.active))
                .is_some_and(|s| s.session_available() && !s.is_draft() && s.live.source.listed());
        let collapse = self.project_fold_scope().any_open;
        let active = menu.submenu.map(|(branch, _)| branch);
        let panel = |id, width| popup_card(id, width * t.ui_scale().max(1.), t).role(Role::Menu);
        let item = |id: &'static str,
                    action: Action,
                    glyph: &'static str,
                    label: &'static str,
                    enabled: bool| {
            let branch = match action {
                Action::Open(branch) => Some(branch),
                _ => None,
            };
            let checked = match action {
                Action::Sort(mode) => Some(self.project_sort_mode() == mode),
                Action::Filter(filter) => Some(self.sidebar.project_filters.contains(&filter)),
                _ => None,
            };
            let bounds = Rc::new(Cell::new(Bounds::default()));
            let anchor = bounds.clone();
            let hover = bounds.clone();
            let main = matches!(
                action,
                Action::Open(_)
                    | Action::Locate
                    | Action::Fold(_)
                    | Action::NewGroup
                    | Action::Import
            );
            div()
                .w_full()
                .on_children_prepainted(move |rects, _, _| {
                    anchor.set(rects[0]);
                    #[cfg(feature = "visual-tests")]
                    crate::visual_tests::record_target(id, rects[0]);
                })
                .child(
                    popup_row(
                        id,
                        checked.unwrap_or(true).then_some(glyph),
                        label,
                        enabled,
                        t,
                    )
                    .when(main, |el| {
                        el.on_hover(cx.listener(move |this, &over, _, cx| {
                            if over {
                                this.set_projects_submenu(branch.map(|b| (b, hover.get())), cx);
                            }
                        }))
                    })
                    .when(enabled, |el| {
                        el.on_click(cx.listener(move |this, _, window, cx| {
                            this.run_projects_action(action, bounds.get(), window, cx);
                        }))
                    })
                    .when_some(checked, |el, checked| el.aria_selected(checked))
                    .when_some(branch, |el, branch| {
                        el.aria_expanded(active == Some(branch))
                            .when(active == Some(branch), |el| el.bg(t.c("shell-hover")))
                            .child(icon("ArrowRight01Icon", 13., t.c("shell-faint")))
                    }),
                )
        };

        let sub_bounds = Rc::new(Cell::new(None::<Bounds<Pixels>>));
        let outside = sub_bounds.clone();
        let main = panel("popup-projects", 210.)
            .aria_label(t.tr("Projects", "项目"))
            .on_mouse_down_out(cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                if !menu.anchor.contains(&event.position)
                    && !outside
                        .get()
                        .is_some_and(|rect| rect.contains(&event.position))
                    && this.close_sidebar_popups(cx)
                {
                    cx.notify();
                }
            }))
            .child(item(
                "projects-locate",
                Action::Locate,
                "Gps01Icon",
                t.tr("Locate current session", "定位当前会话"),
                locate,
            ))
            .child(menu_divider(t))
            .child(item(
                "projects-sort",
                Action::Open(Branch::Sort),
                "ArrangeByLettersAZIcon",
                t.tr("Sort", "排序"),
                true,
            ))
            .child(item(
                "projects-only",
                Action::Open(Branch::ShowOnly),
                "SlidersHorizontalIcon",
                t.tr("Show only", "只显示"),
                true,
            ))
            .child(menu_divider(t))
            .child(item(
                "projects-fold",
                Action::Fold(collapse),
                if collapse {
                    "MinusSignSquareIcon"
                } else {
                    "AddSquareIcon"
                },
                if collapse {
                    t.tr("Collapse all projects", "折叠全部项目")
                } else {
                    t.tr("Expand all projects", "展开全部项目")
                },
                true,
            ))
            .child(item(
                "projects-group",
                Action::NewGroup,
                "FolderAddIcon",
                t.tr("New project group…", "新建项目分组…"),
                ready,
            ))
            .child(menu_divider(t))
            .child(item(
                "projects-import",
                Action::Import,
                "InboxDownloadIcon",
                t.tr("Import sessions…", "导入会话…"),
                ready,
            ));
        let mut popup = anchored()
            .attach(menu.anchor, Anchor::BottomLeft)
            .offset(point(px(0.), px(4.)))
            .snap_to_window_with_margin(px(8.))
            .child(main);
        if let Some((branch, anchor)) = menu.submenu {
            let sub = match branch {
                Branch::Sort => panel("projects-sort-menu", 184.)
                    .aria_label(t.tr("Sort projects", "项目排序"))
                    .child(item(
                        "projects-manual",
                        Action::Sort(ProjectSortMode::Manual),
                        "Tick02Icon",
                        t.tr("Custom order", "自定义排序"),
                        true,
                    ))
                    .child(item(
                        "projects-recent",
                        Action::Sort(ProjectSortMode::Activity),
                        "Tick02Icon",
                        t.tr("Active & recent", "运行中与最近活跃"),
                        true,
                    )),
                Branch::ShowOnly => panel("projects-only-menu", 178.)
                    .aria_label(t.tr("Show only", "只显示"))
                    .children(
                        [
                            ("projects-running", StatusFilter::Running),
                            ("projects-waiting", StatusFilter::Waiting),
                            ("projects-unread", StatusFilter::Unread),
                        ]
                        .map(|(id, filter)| {
                            item(
                                id,
                                Action::Filter(filter),
                                "Tick02Icon",
                                filter.label(t),
                                true,
                            )
                        }),
                    )
                    .when(!self.sidebar.project_filters.is_empty(), |el| {
                        el.child(item(
                            "projects-reset",
                            Action::Clear,
                            "Cancel01Icon",
                            t.tr("Clear filter", "清除筛选"),
                            true,
                        ))
                    })
                    .when(local, |el| {
                        el.child(menu_divider(t)).child(item(
                            "projects-archives",
                            Action::Archives,
                            "Archive01Icon",
                            t.tr("Archived sessions", "已归档会话"),
                            true,
                        ))
                    }),
            };
            popup = popup.child(
                anchored()
                    .attach(anchor, Anchor::TopRight)
                    .offset(point(px(7.), px(-6.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        div()
                            .on_children_prepainted(move |rects, _, _| {
                                sub_bounds.set(rects.first().copied())
                            })
                            .child(sub),
                    ),
            );
        }
        popup
    }
}
