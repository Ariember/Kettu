use super::*;
use crate::memory_live::ProjectItem;
use gpui::{Role, Stateful};

const PROJECT_MENU: &str = "memory-project-menu";
const ADD_MENU: &str = "memory-add-project-menu";

fn header(t: Theme) -> Div {
    page_header(t, t.setting("sections.memory"), t.setting("pages.memory"))
}

fn pending(t: Theme) -> Div {
    row()
        .h(px(48.))
        .px(px(14.))
        .gap(px(8.))
        .text_size(px(t.ui))
        .text_color(t.c("shell-muted"))
        .child(icon("Loading03Icon", 14., t.c("shell-muted")))
        .child(t.setting("memory.loading"))
}

impl Workbench {
    pub(super) fn render_live_memory_bootstrap(&self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let body = if let Some(code) = &self.live_memory.overview_error {
            let retry = secondary_btn(
                t,
                "memory-overview-retry",
                t.setting("memory.retry"),
                Some("RefreshIcon"),
                cx,
                |this, _, cx| this.refresh_live_memory(cx),
            );
            error_banner(
                t,
                &t.setting("memory.loadFailed")
                    .replace("{{error}}", error_label(code, t)),
                Some(retry.into_any_element()),
            )
            .mt(px(28.))
        } else {
            card(t, true).child(pending(t))
        };
        col().child(header(t)).child(body)
    }

    pub(super) fn render_live_memory_list(
        &self,
        ov: &MemoryOverview,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let m = &self.live_memory;
        let state = self.settings.row_state();
        let busy = m.mutation_busy();
        let bot = ov.bot_enabled.unwrap_or(ov.enabled);
        let mut switches = card(t, true).child(setting_row(
            t,
            "memory-enabled",
            state,
            true,
            t.setting("memory.switch.name"),
            Some(t.setting(if ov.enabled {
                "memory.switch.on"
            } else if bot {
                "memory.switch.offBotOn"
            } else {
                "memory.switch.off"
            })),
            switch_btn(
                t,
                "sw-memory-enabled",
                ov.enabled,
                busy,
                cx,
                |this, _, cx| {
                    if let Some(overview) = &this.live_memory.overview {
                        this.confirm_set_live_memory_enabled(!overview.enabled, cx);
                    }
                },
            ),
        ));
        if ov.bot_enabled.is_some() {
            switches = switches.child(setting_row(
                t,
                "memory-bot",
                state,
                false,
                t.setting("memory.botSwitch.name"),
                Some(t.setting(if !bot {
                    "memory.botSwitch.off"
                } else if ov.enabled {
                    "memory.botSwitch.on"
                } else {
                    "memory.botSwitch.onIndependent"
                })),
                switch_btn(t, "sw-memory-bot", bot, busy, cx, move |this, _, cx| {
                    this.set_bot_memory(!bot, cx)
                }),
            ));
        }
        if ov.enabled || bot {
            switches = self.memory_provider_rows(switches, ov, cx);
        }
        let mut page = col().child(header(t)).child(switches);
        if let Some(code) = &m.overview_error {
            page = page.child(error_banner(
                t,
                &t.setting("memory.loadFailed")
                    .replace("{{error}}", error_label(code, t)),
                Some(
                    secondary_btn(
                        t,
                        "memory-overview-retry",
                        t.setting("memory.retry"),
                        Some("RefreshIcon"),
                        cx,
                        |this, _, cx| this.refresh_live_memory(cx),
                    )
                    .into_any_element(),
                ),
            ));
        }
        if let Some(code) = &m.mutation_error {
            page = page.child(error_banner(t, error_label(code, t), None));
        }
        if !m.forgotten.is_empty() {
            page = page.child(self.render_forgotten_notices(&m.forgotten, cx));
        }
        if ov.importable > 0 {
            page = page.child(self.memory_import_notice(ov, cx));
        }
        if let Some(inputs) = &m.inputs {
            let semantic = [&ov.layers.global, &ov.layers.project]
                .iter()
                .any(|status| status.is_ready() && status.capabilities.semantic_search);
            let search = row()
                .id("memory-search")
                .mt(px(36.))
                .h(px(34.))
                .px(px(10.))
                .gap(px(6.))
                .rounded(px(8.))
                .bg(t.c("shell-card"))
                .border_1()
                .border_color(t.c("border-default"))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(icon("Search01Icon", 15., t.c("shell-muted")))
                .child(
                    div().flex_1().min_w_0().child(
                        Input::new(&inputs.search)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .cleanable(true)
                            .text_size(px(t.ui))
                            .text_color(t.c("shell-ink")),
                    ),
                )
                .when(semantic, |el| {
                    el.child(status_pill(
                        t,
                        PillTone::Neutral,
                        t.setting("memory.search.semanticBadge"),
                    ))
                });
            page = page.child(state.apply(
                search,
                "memory-search",
                t,
                true,
                t.setting("memory.search.placeholder"),
            ));
        }
        if m.search_query.is_empty() || ov.layers.global.external || !m.query_items.is_empty() {
            page = page.child(self.memory_layer_panel(ov, false, cx));
        }
        page.child(self.memory_layer_panel(ov, true, cx))
    }

    fn memory_layer_panel(
        &self,
        ov: &MemoryOverview,
        project: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let m = &self.live_memory;
        let c = &m.catalog;
        let status = if project {
            &ov.layers.project
        } else {
            &ov.layers.global
        };
        let id = if project {
            "memory-project"
        } else {
            "memory-global"
        };
        let title = t.setting(if project {
            "memory.project.group"
        } else {
            "memory.global.group"
        });
        let loaded = if project {
            c.project_loaded
        } else {
            m.query_loaded()
        };
        let total = if project {
            if status.external {
                c.project_total.or(Some(c.projects.len()))
            } else if c.all_projects {
                Some(ov.projects.iter().map(|p| p.count).sum())
            } else {
                m.selected_project_info().map(|p| p.count)
            }
        } else if status.external {
            m.query_total.or(Some(m.query_items.len()))
        } else {
            Some(ov.global_count)
        };
        let count = total.filter(|count| *count > 0 && status.is_ready());
        let has_items = if project {
            !c.projects.is_empty()
        } else {
            !m.query_items.is_empty() || !status.external && ov.global_count > 0
        };
        let can_add =
            status.is_ready() && status.capabilities.write && (!project || !ov.projects.is_empty());
        let mut actions = row().flex_wrap().justify_end().gap(px(8.));
        if status.external {
            actions = actions.child(self.memory_source_pill(
                ov,
                status,
                if project {
                    "memory-project-source"
                } else {
                    "memory-global-source"
                },
                cx,
            ));
        }
        if project && status.is_ready() && !ov.projects.is_empty() {
            actions = actions.child(self.memory_project_picker(ov, false, cx));
        }
        if can_add && has_items {
            actions = actions.child(self.memory_add(ov, project, false, cx));
        }
        let group = group_head(t, title, count, Some(actions.into_any_element()), None);
        let mut block =
            col().child(
                self.settings
                    .row_state()
                    .apply(group.id(id), id, t, true, title),
            );
        let mut body = card(t, false);
        let error = if project {
            c.project_error.as_ref()
        } else {
            m.query_error.as_ref()
        };
        let loading = if project {
            c.loading_project()
        } else {
            m.query_loading() || m.query_loading_more()
        };
        let has_more = if project {
            c.project_more
        } else {
            m.query_has_more
        };
        let needle = m.search_query.trim();
        if status.is_degraded() {
            body = body.child(self.degraded_memory_panel(ov, project, cx));
        } else if project && ov.projects.is_empty() {
            body = body.child(self.memory_empty(ov, true, false, cx));
        } else if !loaded && error.is_none() {
            body = body.child(pending(t));
        } else if loaded && !has_items && error.is_none() {
            body = if needle.is_empty() {
                body.child(self.memory_empty(ov, project, can_add, cx))
            } else {
                body.child(
                    row()
                        .min_h(px(54.))
                        .px(px(16.))
                        .text_size(px(t.ui))
                        .text_color(t.c("shell-muted"))
                        .child(t.setting("memory.search.none").replace("{{query}}", needle)),
                )
            };
        } else {
            let short = project
                && !status.external
                && needle.is_empty()
                && !c.expanded
                && c.projects.len() > 12;
            if project {
                for (index, ProjectItem { project, entry }) in c
                    .projects
                    .iter()
                    .enumerate()
                    .take(if short { 10 } else { usize::MAX })
                {
                    body = body.child(self.memory_entry_row(
                        index,
                        MemoryScope::Project {
                            project: project.clone(),
                        },
                        entry,
                        cx,
                    ));
                }
            } else {
                for (index, entry) in m.query_items.iter().enumerate() {
                    body = body.child(self.memory_entry_row(index, MemoryScope::Global, entry, cx));
                }
            }
            if let Some(code) = error {
                let retry = secondary_btn(
                    t,
                    if project {
                        "memory-project-retry"
                    } else {
                        "memory-global-retry"
                    },
                    t.setting("memory.retry"),
                    Some("RefreshIcon"),
                    cx,
                    move |this, _, cx| {
                        if project {
                            this.request_memory_projects(loaded, cx);
                        } else {
                            this.request_live_memory_query(loaded, cx);
                        }
                    },
                );
                body = body.child(
                    error_banner(t, error_label(code, t), Some(retry.into_any_element())).mt_0(),
                );
            } else if has_more || short {
                let label = if loading {
                    t.setting("memory.loading").to_owned()
                } else if short {
                    let remaining = count.unwrap_or(c.projects.len()).saturating_sub(10);
                    let key = if !t.zh && remaining == 1 {
                        "memory.showMore_one"
                    } else {
                        "memory.showMore_other"
                    };
                    t.setting(key).replace("{{count}}", &remaining.to_string())
                } else {
                    t.setting("memory.loadMore").to_owned()
                };
                body = body.child(row().justify_center().py(px(8.)).child(ghost_btn(
                    t,
                    if project {
                        "memory-project-more"
                    } else {
                        "memory-global-more"
                    },
                    &label,
                    cx,
                    move |this, _, cx| {
                        if loading {
                            return;
                        }
                        if short {
                            this.live_memory.catalog.expanded = true;
                        }
                        if has_more {
                            if project {
                                this.request_memory_projects(true, cx);
                            } else {
                                this.request_live_memory_query(true, cx);
                            }
                        }
                        cx.notify();
                    },
                )));
            }
        }
        block = block.child(body);
        if status.external {
            block = block.child(
                div()
                    .mt(px(8.))
                    .text_size(px(t.ui - 1.))
                    .line_height(px(17.))
                    .text_color(t.c("shell-muted"))
                    .child(
                        t.setting("memory.providers.syncBoundaryNote")
                            .replace("{{provider}}", &status.backend_name),
                    ),
            );
        }
        block
    }

    fn memory_empty(
        &self,
        ov: &MemoryOverview,
        project: bool,
        write: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let (title, hint) = if !project {
            (
                t.setting("memory.empty.globalTitle").to_owned(),
                "memory.empty.globalHint",
            )
        } else if ov.projects.is_empty() {
            (
                t.setting("memory.empty.noProjectsTitle").to_owned(),
                "memory.empty.noProjectsHint",
            )
        } else if self.live_memory.catalog.all_projects {
            (
                t.setting("memory.empty.allProjectsTitle").to_owned(),
                "memory.empty.projectHint",
            )
        } else {
            (
                t.setting("memory.empty.projectTitle").replace(
                    "{{project}}",
                    self.live_memory
                        .selected_project_info()
                        .map(|p| p.name.as_str())
                        .unwrap_or_default(),
                ),
                "memory.empty.projectHint",
            )
        };
        let content = if self.settings.narrow_page {
            col().gap(px(12.))
        } else {
            row().justify_between().gap(px(24.))
        };
        content
            .px(px(16.))
            .py(px(14.))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(t.ui))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-strong"))
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .line_height(px(18.))
                            .text_color(t.c("shell-muted"))
                            .child(t.setting(hint)),
                    ),
            )
            .when(write, |el| {
                el.child(row().child(self.memory_add(ov, project, true, cx)))
            })
    }

    fn memory_add(
        &self,
        ov: &MemoryOverview,
        project: bool,
        primary: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let scope = if project {
            let Some(project) = self.live_memory.selected_project_path() else {
                return self.memory_project_picker(ov, true, cx).into_any_element();
            };
            MemoryScope::Project { project }
        } else {
            MemoryScope::Global
        };
        let id = if project {
            "memory-project-add"
        } else {
            "memory-global-add"
        };
        let add = move |this: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>| {
            this.open_live_memory_create(scope.clone(), window, cx)
        };
        if primary {
            primary_btn(t, id, t.setting("memory.add"), Some("Add01Icon"), cx, add)
                .into_any_element()
        } else {
            secondary_btn(t, id, t.setting("memory.add"), Some("Add01Icon"), cx, add)
                .into_any_element()
        }
    }

    fn memory_project_picker(
        &self,
        ov: &MemoryOverview,
        adding: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let menu = if adding { ADD_MENU } else { PROJECT_MENU };
        let selected = self.live_memory.selected_project_path();
        let label = if adding {
            t.setting("memory.add")
        } else if selected.is_none() {
            t.setting("memory.project.all")
        } else {
            self.live_memory
                .selected_project_info()
                .map_or("", |p| p.name.as_str())
        };
        let mut picker = col().child(
            select_trigger(
                t,
                menu,
                self.settings.open_menu,
                adding.then_some("Add01Icon"),
                label,
                cx,
            )
            .w(px(if adding {
                86.
            } else if self.settings.narrow_page {
                135.
            } else {
                190.
            })),
        );
        if self.settings.open_menu == Some(menu) {
            let count: usize = ov.projects.iter().map(|p| p.count).sum();
            let mut options = Vec::new();
            if !adding && count > 0 && !ov.layers.project.external {
                options.push((
                    None,
                    t.setting("memory.project.all").to_owned(),
                    count,
                    false,
                ));
            }
            options.extend(ov.projects.iter().map(|p| {
                (
                    Some(p.path.clone()),
                    p.name.clone(),
                    p.count,
                    p.count_unknown,
                )
            }));
            let hints = options
                .iter()
                .map(|(_, _, count, unknown)| {
                    (!unknown).then(|| {
                        t.setting(if !t.zh && *count == 1 {
                            "memory.project.count_one"
                        } else {
                            "memory.project.count_other"
                        })
                        .replace("{{count}}", &count.to_string())
                    })
                })
                .collect::<Vec<_>>();
            let labels = options
                .iter()
                .enumerate()
                .map(|(i, (_, name, _, _))| (i, name.as_str(), hints[i].as_deref()))
                .collect::<Vec<_>>();
            let current = if adding {
                usize::MAX
            } else {
                options
                    .iter()
                    .position(|(path, _, _, _)| path == &selected)
                    .unwrap_or(usize::MAX)
            };
            let paths = options
                .iter()
                .map(|(path, _, _, _)| path.clone())
                .collect::<Vec<_>>();
            picker = picker.child(inline_select_menu(
                t,
                menu,
                current,
                &labels,
                cx,
                move |this, index, window, cx| {
                    let path = paths[index].clone();
                    if adding {
                        if let Some(project) = path {
                            this.open_live_memory_create(
                                MemoryScope::Project { project },
                                window,
                                cx,
                            );
                        }
                    } else {
                        this.choose_memory_project(path, cx);
                    }
                },
            ));
        }
        picker
    }

    fn memory_entry_row(
        &self,
        index: usize,
        scope: MemoryScope,
        entry: &MemoryEntry,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let id = if scope == MemoryScope::Global {
            "memory-global-entry"
        } else {
            "memory-project-entry"
        };
        let mut trailing = row()
            .gap(px(6.))
            .text_size(px(t.ui - 1.))
            .text_color(t.c("shell-muted"));
        if let MemoryScope::Project { project } = &scope
            && self.live_memory.catalog.all_projects
        {
            let path = project.clone();
            let name = self.live_memory.project_name_for(project);
            trailing = trailing.child(
                row()
                    .id(("memory-focus-project", index))
                    .role(Role::Button)
                    .aria_label(
                        t.setting("memory.project.filterBy")
                            .replace("{{project}}", name),
                    )
                    .cursor_pointer()
                    .rounded(px(6.))
                    .px(px(6.))
                    .py(px(3.))
                    .gap(px(4.))
                    .max_w(px(124.))
                    .bg(t.c("bg-subtle"))
                    .hover(|el| el.bg(t.c("shell-hover")))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.choose_memory_project(Some(path.clone()), cx);
                    }))
                    .child(icon("Folder01Icon", 11., t.c("shell-muted")))
                    .child(div().truncate().child(name.to_owned())),
            );
        }
        trailing = trailing
            .child(super::entry::writer_icon(entry, t))
            .child(format_memory_timestamp(entry.updated_at, t.zh))
            .child(icon("ArrowRight01Icon", 14., t.c("shell-muted")));
        let value = entry.clone();
        let content = if self.settings.narrow_page {
            col().gap(px(5.))
        } else {
            row().justify_between().gap(px(16.))
        };
        content
            .id((id, index))
            .role(Role::Button)
            .aria_label(entry.title.clone())
            .focusable()
            .tab_stop(true)
            .cursor_pointer()
            .py(px(10.))
            .px(px(16.))
            .min_h(px(56.))
            .pl(px(18.))
            .when(index != 0, |el| {
                el.border_t(px(0.5)).border_color(t.c("border-subtle"))
            })
            .hover(|el| el.bg(t.c("shell-hover")))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_live_memory_detail(scope.clone(), value.clone(), cx)
            }))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(t.ui))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-strong"))
                            .child(entry.title.clone()),
                    )
                    .when(!entry.description.is_empty(), |el| {
                        el.child(
                            div()
                                .truncate()
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("shell-muted"))
                                .child(entry.description.clone()),
                        )
                    }),
            )
            .child(trailing)
    }

    fn render_forgotten_notices(&self, notices: &[ForgottenNotice], cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let busy_any = self.live_memory.mutation_busy();
        let mut stack = col().mt(px(12.)).gap(px(8.));
        for (idx, notice) in notices.iter().enumerate() {
            let count = notice.undos.len();
            let key = if !t.zh && count == 1 {
                "memory.forgotten_one"
            } else {
                "memory.forgotten_other"
            };
            let title = t
                .setting(key)
                .replace("{{plugin}}", &notice.plugin)
                .replace("{{count}}", &count.to_string());
            let plugin_undo = notice.plugin.clone();
            let single_undo = (count == 1).then(|| notice.undos[0].clone());
            let plugin_dismiss = notice.plugin.clone();
            let undoing = self.live_memory.is_plugin_undo_busy(&notice.plugin);
            let undo_label = if undoing {
                t.tr("Undoing…", "撤销中…")
            } else {
                t.tr("Undo", "撤销")
            };
            let undo_btn = secondary_btn(
                t,
                SharedString::from(format!("memory-forgotten-undo-{idx}")),
                undo_label,
                Some("Undo02Icon"),
                cx,
                move |this, _, cx| {
                    if !this.live_memory.mutation_busy() {
                        if let Some(undo_id) = single_undo.as_ref() {
                            this.undo_live_memory(undo_id.clone(), cx);
                        } else {
                            this.undo_forgotten_memory_plugin(plugin_undo.clone(), cx);
                        }
                    }
                },
            )
            .when(busy_any, |el| el.opacity(0.5).cursor_default());
            let dismiss_btn = row()
                .id(SharedString::from(format!(
                    "memory-forgotten-dismiss-{idx}"
                )))
                .role(Role::Button)
                .aria_label(t.tr("Dismiss", "关闭"))
                .focusable()
                .tab_stop(true)
                .size(px(28.))
                .justify_center()
                .rounded(px(7.))
                .cursor_pointer()
                .hover(|el| el.bg(t.c("shell-hover")))
                .child(icon("Cancel01Icon", 13., t.c("shell-muted")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.dismiss_forgotten_memory_plugin(&plugin_dismiss, cx);
                }));
            let container = if self.settings.narrow_page {
                col()
            } else {
                row().justify_between()
            };
            stack = stack.child(
                container
                    .gap(px(10.))
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(10.))
                    .bg(t.c("bg-subtle"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(10.))
                            .child(icon("PuzzleIcon", 15., t.c("shell-muted")))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(px(t.ui))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("shell-strong"))
                                            .child(title),
                                    )
                                    .when(count == 1 && !notice.title.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .truncate()
                                                .text_size(px(t.ui - 1.))
                                                .text_color(t.c("shell-muted"))
                                                .child(notice.title.clone()),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(6.))
                            .flex_shrink_0()
                            .child(undo_btn)
                            .child(dismiss_btn),
                    ),
            );
        }
        stack
    }
}
