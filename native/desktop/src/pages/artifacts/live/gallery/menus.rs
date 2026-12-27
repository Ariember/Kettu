use super::*;

enum Choice {
    FilterProject(Option<String>),
    FilterAgent(String),
    Changed,
    Reset,
    Arrange(LiveArrange),
    Import(ImportKind),
    Office(String, String),
    Permissions,
    Refresh,
    Open(String),
    Session(String),
    Rename(String, String),
    Trash(String, String),
}

impl Workbench {
    pub(super) fn gallery_agent_label<'a>(&'a self, id: &'a str) -> &'a str {
        self.live
            .as_ref()
            .and_then(|host| host.agents().iter().find(|agent| agent.id == id))
            .map_or(id, |agent| agent.name.as_str())
    }

    pub(super) fn toggle_gallery_menu(
        &mut self,
        menu: Menu,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let open = &mut self.live_artifacts.gallery.menu;
        let same = open.as_ref().is_some_and(|(current, _)| current == &menu);
        *open = (!same).then_some((menu, at));
        cx.notify();
    }

    fn apply_gallery_choice(
        &mut self,
        action: &Choice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.live_artifacts.gallery.close_menu();
        if matches!(
            action,
            Choice::Import(_) | Choice::Office(..) | Choice::Trash(..)
        ) && self.artifact_navigation_blocked(cx)
        {
            self.live_artifacts.gallery.show_header();
            return;
        }
        let state = &mut self.live_artifacts;
        match action {
            Choice::FilterProject(project) => {
                if let Some(path) = project {
                    state.gallery.no_project = false;
                    state.project_filter =
                        (state.project_filter.as_ref() != Some(path)).then(|| path.clone());
                } else {
                    state.project_filter = None;
                    state.gallery.no_project = !state.gallery.no_project;
                }
                state.gallery.show_header();
            }
            Choice::FilterAgent(agent) => {
                state.gallery.agent =
                    (state.gallery.agent.as_ref() != Some(agent)).then(|| agent.clone());
                state.gallery.show_header();
            }
            Choice::Changed => {
                state.gallery.only_changed = !state.gallery.only_changed;
                state.gallery.show_header();
            }
            Choice::Reset => self.reset_live_gallery_filters(window, cx),
            Choice::Arrange(arrange) => {
                state.arrange = *arrange;
                state.gallery.show_header();
            }
            Choice::Import(kind) => {
                let project = state.project_filter.clone();
                self.pick_and_import_live_artifact(*kind, project, cx);
            }
            Choice::Office(path, name) => {
                state.gallery.show_header();
                self.start_open_live_office_file(path.clone(), name.clone(), None, window, cx);
            }
            Choice::Permissions => {
                state.gallery.show_header();
                state.consents_open = !state.consents_open;
                if state.consents_open && !state.consents_loaded {
                    self.request_live_artifact_consents(cx);
                }
            }
            Choice::Refresh => {
                if !state.is_list_loading() {
                    self.request_live_artifacts_list(cx);
                }
            }
            Choice::Open(id) => self.open_live_artifact(id.clone(), cx),
            Choice::Session(id) => {
                if let Some(index) = self.sessions.iter().position(|s| {
                    s.session_available() && !s.archived && s.live.session_key() == Some(id)
                }) {
                    self.open_session(index, window, cx);
                }
            }
            Choice::Rename(id, title) => {
                state.gallery.show_header();
                self.start_live_artifact_rename(id.clone(), title.clone(), window, cx);
            }
            Choice::Trash(id, title) => {
                state.gallery.show_header();
                self.trash_live_artifact(id.clone(), title.clone(), cx);
            }
        }
        cx.notify();
    }

    pub(super) fn render_gallery_menu(
        &self,
        gallery: &Gallery,
        height: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let t = self.theme;
        let state = &self.live_artifacts;
        let filters = &state.gallery;
        let (menu, at) = filters.menu.as_ref()?;
        let mut rows = Vec::new();
        let mut option =
            |glyph: Option<&'static str>, label: &str, checked: bool, action: Choice| {
                let fg = if matches!(action, Choice::Trash(..)) {
                    t.c("danger")
                } else {
                    t.c("shell-text")
                };
                let label = label.to_owned();
                rows.push(
                    row()
                        .when(matches!(action, Choice::Rename(..)), |r| {
                            test_target(r, "live-arts-menu-rename")
                        })
                        .when(matches!(action, Choice::Arrange(LiveArrange::Name)), |r| {
                            test_target(r, "live-arts-menu-name")
                        })
                        .when(matches!(action, Choice::Changed), |r| {
                            test_target(r, "live-arts-menu-changed")
                        })
                        .id(("live-arts-menu-choice", rows.len()))
                        .role(gpui::Role::MenuItem)
                        .aria_label(label.clone())
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(|s| s.bg(t.c("bg-selected")))
                        .flex_none()
                        .w_full()
                        .min_w_0()
                        .h(px(32. * t.ui_scale()))
                        .px(px(8.))
                        .gap(px(8.))
                        .rounded(px(7.))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.apply_gallery_choice(&action, window, cx)
                        }))
                        .when_some(glyph, |el, glyph| el.child(icon(glyph, 15., fg)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(13. * t.ui_scale()))
                                .text_color(fg)
                                .child(label),
                        )
                        .when(checked, |el| {
                            el.child(icon("Tick02Icon", 14., t.c("control-on")))
                        })
                        .into_any_element(),
                );
            };
        match menu {
            Menu::Filter => {
                if filters.only_changed
                    || filters.agent.is_some()
                    || state.project_filter.is_some()
                    || filters.no_project
                    || state.kind_filter.is_some()
                    || !gallery.query.is_empty()
                {
                    option(
                        Some("Cancel01Icon"),
                        t.tr("Clear filters", "清除筛选"),
                        false,
                        Choice::Reset,
                    );
                }
                option(
                    Some("Clock01Icon"),
                    t.tr("Updated", "有改动"),
                    filters.only_changed,
                    Choice::Changed,
                );
                let mut projects = BTreeMap::new();
                let mut agents = BTreeMap::new();
                for item in &state.items {
                    let name = item
                        .project_name
                        .as_deref()
                        .or(item.project.as_deref())
                        .unwrap_or_else(|| t.tr("No project", "无项目"));
                    projects.insert(item.project.as_ref(), name);
                    if let Some(id) = item.agent_id.as_deref().filter(|id| !id.is_empty()) {
                        agents.insert(id, self.gallery_agent_label(id));
                    }
                }
                for (project, label) in projects {
                    let active = project.map_or(filters.no_project, |p| {
                        Some(p) == state.project_filter.as_ref()
                    });
                    option(
                        Some("Folder01Icon"),
                        label,
                        active,
                        Choice::FilterProject(project.cloned()),
                    );
                }
                for (agent, name) in agents {
                    option(
                        Some(crate::ui::agents::mark(agent)),
                        name,
                        filters.agent.as_deref() == Some(agent),
                        Choice::FilterAgent(agent.to_owned()),
                    );
                }
                if self.services_ready() {
                    option(
                        Some("Shield01Icon"),
                        t.tr("Page permissions", "页面权限"),
                        state.consents_open,
                        Choice::Permissions,
                    );
                    option(
                        Some("RefreshIcon"),
                        t.tr("Refresh", "刷新"),
                        false,
                        Choice::Refresh,
                    );
                }
            }
            Menu::Arrange => {
                for mode in [
                    LiveArrange::Recent,
                    LiveArrange::ByProject,
                    LiveArrange::BySession,
                    LiveArrange::Name,
                ] {
                    option(
                        None,
                        mode.label(t),
                        mode == state.arrange,
                        Choice::Arrange(mode),
                    );
                }
            }
            Menu::Import => {
                if !self.is_remote_workspace() {
                    option(
                        Some("Upload04Icon"),
                        t.tr("Import file…", "导入文件…"),
                        false,
                        Choice::Import(ImportKind::File),
                    );
                    option(
                        Some("FolderOpenIcon"),
                        t.tr("Import folder…", "导入文件夹…"),
                        false,
                        Choice::Import(ImportKind::Folder),
                    );
                }
                for (path, name) in self.authorized_office_projects() {
                    let label = format!(
                        "{} · {name}",
                        t.tr("Open Office file…", "打开 Office 文件…")
                    );
                    option(
                        Some("File01Icon"),
                        &label,
                        false,
                        Choice::Office(path, name),
                    );
                }
            }
            Menu::Card(id) => {
                let item = state.items.iter().find(|item| &item.id == id)?;
                option(
                    Some(item.kind.icon_name()),
                    t.tr("Open", "打开"),
                    false,
                    Choice::Open(id.clone()),
                );
                if let Some(sid) = &item.session_id
                    && self.sessions.iter().any(|s| {
                        s.session_available() && !s.archived && s.live.session_key() == Some(sid)
                    })
                {
                    option(
                        Some("BubbleChatIcon"),
                        t.tr("Open session", "打开会话"),
                        false,
                        Choice::Session(sid.clone()),
                    );
                }
                if self.services_ready() && !state.is_action_busy() {
                    option(
                        Some("PencilEdit02Icon"),
                        t.tr("Rename…", "重命名…"),
                        false,
                        Choice::Rename(id.clone(), item.title.clone()),
                    );
                    option(
                        Some("Delete02Icon"),
                        t.tr("Move to trash", "移至最近删除"),
                        false,
                        Choice::Trash(id.clone(), item.title.clone()),
                    );
                }
            }
        }
        let width = match menu {
            Menu::Filter | Menu::Import => 248.,
            _ => 184.,
        };
        let mut panel = col()
            .id("live-arts-menu")
            .occlude()
            .w(px(width))
            .max_h(px((height - 32.).clamp(120., 410.)))
            .rounded(px(12.))
            .border_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-surface"))
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.live_artifacts.gallery.close_menu();
                cx.notify();
            }));
        if let Menu::Card(id) = menu {
            let item = state.items.iter().find(|item| &item.id == id)?;
            let name = item
                .project_name
                .as_deref()
                .unwrap_or_else(|| t.tr("No project", "无项目"));
            panel = panel.child(
                col()
                    .p(px(10.))
                    .gap(px(2.))
                    .text_size(px(12.))
                    .text_color(t.c("shell-muted"))
                    .child(
                        div()
                            .truncate()
                            .child(format!("{name} · {}", format_bytes_short(item.size))),
                    )
                    .when_some(state.synced_project_file(id), |el, path| {
                        el.child(div().truncate().child(path.to_owned()))
                    })
                    .when_some(state.office_file(id), |el, office| {
                        el.child(div().truncate().child(office.path.clone()))
                    })
                    .border_b_1()
                    .border_color(t.c("border-subtle")),
            );
        }
        panel = panel.child(
            col()
                .id("live-arts-menu-rows")
                .min_h_0()
                .p(px(5.))
                .overflow_y_scrollbar()
                .children(rows),
        );
        Some(
            gpui::deferred(
                gpui::anchored()
                    .position(*at + gpui::point(px(14.), px(16.)))
                    .anchor(gpui::Anchor::TopRight)
                    .snap_to_window_with_margin(px(8.))
                    .child(panel),
            )
            .with_priority(100)
            .into_any_element(),
        )
    }
}
