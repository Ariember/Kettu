//! Shared storage page. Profile operations go through the local desktop runtime.
use crate::{
    Workbench,
    settings::{
        SubPage,
        controls::{
            card, danger_btn, first_group_head, ghost_btn, group_head, nav_row, page_header,
            secondary_btn, setting_row, subpage_header, switch_btn,
        },
    },
    ui::{Theme, col, icon, row},
};
use gpui::{ClipboardItem, Context, Div, Stateful, div, prelude::*, px};
use serde_json::json;

fn file_manager(t: Theme) -> String {
    let name = if cfg!(target_os = "macos") {
        t.tr("Finder", "访达")
    } else if cfg!(windows) {
        t.tr("Explorer", "资源管理器")
    } else {
        t.tr("Files", "文件管理器")
    };
    t.setting("advanced.dataFolder.show")
        .replace("{{name}}", name)
}

fn session_folders(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let state = this.settings.row_state();
    let prefs = &this.live_settings.preferences;
    let archived = nav_row(
        t,
        ("storage-sessions", true, state.narrow),
        Some(icon("Archive01Icon", 20., t.c("shell-muted")).into_any_element()),
        (
            t.setting("sections.archived"),
            Some(t.setting("pages.archived")),
        ),
        None,
        cx,
        |this, _, cx| {
            this.settings.subpage = Some(SubPage::ArchivedSessions);
            this.settings.scroll_epoch += 1;
            if this.live.is_some() {
                this.leave_settings_archives(cx);
                if this.is_remote_workspace() {
                    this.load_archives(0, cx);
                }
                this.load_live_projects_meta(cx);
            }
            cx.notify();
        },
    );
    let scratch = prefs
        .folders
        .as_ref()
        .and_then(|paths| paths.scratch_root.as_deref());
    let busy = prefs.folder_request.is_some() || this.is_remote_workspace();
    let mut choices = row().gap(px(8.)).child(
        div()
            .max_w(px(185.))
            .truncate()
            .text_size(px(t.ui - 1.))
            .text_color(t.c("shell-muted"))
            .child(if busy && prefs.folders.is_none() {
                "…".to_owned()
            } else {
                scratch
                    .unwrap_or_else(|| t.setting("advanced.scratchRoot.default"))
                    .to_owned()
            }),
    );
    if scratch.is_some() {
        choices = choices.child(ghost_btn(
            t,
            "storage-root-reset",
            t.setting("advanced.scratchRoot.reset"),
            cx,
            |this, _, cx| {
                this.request_desktop_folders(json!({"action":"setScratchRoot","path":null}), cx);
            },
        ));
    }
    choices = choices.child(
        secondary_btn(
            t,
            "storage-root-choose",
            t.setting("advanced.scratchRoot.choose"),
            None,
            cx,
            move |this, _, cx| {
                if !busy {
                    this.pick_scratch_root(cx);
                }
            },
        )
        .when(busy, |s| s.opacity(0.5)),
    );
    col()
        .child(first_group_head(
            t,
            t.setting("storage.groups.sessions"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(state.apply(
                    archived,
                    "storage-sessions",
                    t,
                    true,
                    t.setting("sections.archived"),
                ))
                .child(
                    setting_row(
                        t,
                        "storage-scratch-root",
                        state,
                        false,
                        t.setting("advanced.scratchRoot.name"),
                        Some(t.setting("advanced.scratchRoot.description")),
                        choices,
                    )
                    .when(!state.narrow, |el| {
                        el.min_h(px(if t.zh { 72. } else { 88. }))
                    }),
                )
                .when(scratch.is_some(), |card| {
                    card.child(setting_row(
                        t,
                        "storage-scratch-session-subdirs",
                        state,
                        false,
                        t.setting("advanced.scratchSessionSubdirs.name"),
                        Some(t.setting("advanced.scratchSessionSubdirs.description")),
                        switch_btn(
                            t,
                            "scratch-session-subdirs",
                            this.settings.scratch_session_subdirs,
                            busy,
                            cx,
                            |this, _, cx| {
                                this.settings.scratch_session_subdirs =
                                    !this.settings.scratch_session_subdirs;
                                this.sync_live_settings(cx);
                                cx.notify();
                            },
                        ),
                    ))
                    .when(!this.settings.scratch_session_subdirs, |card| {
                        card.child(
                            div()
                                .px(px(16.))
                                .pb(px(12.))
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("shell-muted"))
                                .child(t.setting("advanced.scratchSessionSubdirs.directWarning")),
                        )
                    })
                }),
        )
        .when(prefs.folder_failed, |section| {
            section.child(
                row()
                    .mt(px(8.))
                    .gap(px(8.))
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("danger"))
                    .child(t.tr(
                        "Could not read or update the folder. Choose an existing, writable folder.",
                        "无法读取或更新目录，请选择已有的可写目录。",
                    ))
                    .child(ghost_btn(
                        t,
                        "storage-folder-retry",
                        t.setting("projectConfig.retry"),
                        cx,
                        |this, _, cx| {
                            this.request_desktop_folders(json!({"action":"desktopFolders"}), cx)
                        },
                    )),
            )
        })
}

fn data_folder_row(this: &Workbench, cx: &mut Context<Workbench>) -> Stateful<Div> {
    let t = this.theme;
    let profile = this
        .live_settings
        .preferences
        .folders
        .as_ref()
        .map(|paths| paths.profile.clone())
        .filter(|p| p.is_absolute() && this.live.is_some() && !this.is_remote_workspace());
    let mut controls = row().gap(px(6.));
    let title = profile.as_ref().map(|p| p.to_string_lossy().into_owned());
    if let Some(folder) = profile {
        let path = folder.to_string_lossy().into_owned();
        controls = controls
            .child(secondary_btn(
                t,
                "storage-open-profile",
                &file_manager(t),
                None,
                cx,
                move |_, _, cx| cx.open_with_system(&folder),
            ))
            .child(ghost_btn(
                t,
                "storage-copy-profile",
                t.setting("advanced.dataFolder.copy"),
                cx,
                move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(path.clone())),
            ));
    }
    let details = title.as_deref().unwrap_or_else(|| {
        if this.live_settings.preferences.folder_request.is_some() {
            "…"
        } else {
            t.setting("advanced.dataFolder.description")
        }
    });
    setting_row(
        t,
        "storage-data-folder",
        this.settings.row_state(),
        true,
        t.setting("advanced.dataFolder.name"),
        this.live.is_some().then_some(details),
        controls,
    )
}

fn space_extras(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    card(t, true)
        .child(data_folder_row(this, cx))
        .child(this.render_storage_migration_cache_row(false, cx))
}

impl Workbench {
    pub(crate) fn storage_preferences(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let import_group = self.render_storage_import_group(cx);
        let state = self.settings.row_state();
        let prefs = &self.live_settings.preferences;
        let scan = super::storage::render_storage_cleanup_section(self, cx);
        let disabled =
            self.live.is_none() || self.is_remote_workspace() || prefs.remove_request.is_some();
        col()
            .child(page_header(
                t,
                t.setting("sections.storage"),
                t.setting("pages.storage"),
            ))
            .child(session_folders(self, cx))
            .child(import_group)
            .child(crate::settings::usage::render_storage_usage_section(
                self, cx,
            ))
            .child(state.apply(
                scan.id("storage-scan"),
                "storage-scan",
                t,
                true,
                t.setting("advanced.storage.name"),
            ))
            .child(
                div()
                    .mt(px(10.))
                    .px(px(2.))
                    .text_size(px(t.ui - 0.5))
                    .line_height(px(18.))
                    .text_color(t.c("shell-muted"))
                    .child(t.setting("advanced.storage.safetyNote")),
            )
            .child(space_extras(self, cx))
            .child(group_head(
                t,
                t.setting("advanced.groups.danger"),
                None,
                None,
                None,
            ))
            .child(
                card(t, false)
                    .child(crate::settings::usage::render_clear_record_row(
                        self, true, cx,
                    ))
                    .child(setting_row(
                        t,
                        "storage-remove-sessions",
                        state,
                        false,
                        t.setting("advanced.removeSessions.name"),
                        Some(t.setting("advanced.removeSessions.description")),
                        danger_btn(
                            t,
                            "storage-remove-all",
                            t.setting("advanced.removeSessions.button"),
                            false,
                            cx,
                            |this, _, cx| this.review_remove_all_sessions(cx),
                        )
                        .when(disabled, |s| s.opacity(0.45)),
                    )),
            )
    }

    pub(crate) fn archive_preferences(
        &self,
        session_rows: impl gpui::IntoElement,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let state = self.settings.row_state();
        let mut page = col().child(subpage_header(
            t,
            "back-from-archived",
            t.setting("sections.storage"),
            t.setting("sections.archived"),
            t.setting("pages.archived"),
            cx,
            |this, _, cx| {
                this.leave_settings_archives(cx);
                this.settings.subpage = None;
                this.settings.scroll_epoch += 1;
                if this.live.is_some() {
                    this.refresh_admin_storage_stats(cx);
                }
                cx.notify();
            },
        ));
        let projects = &self.sidebar.projects.meta;
        if !projects.archived_projects.is_empty() {
            let mut list = card(t, false);
            for (idx, project) in projects.archived_projects.iter().enumerate() {
                let handle = project.handle.clone();
                let busy = projects.has_pending_write()
                    || self.archive_project_busy()
                    || !self.services_ready();
                let name = if project.missing {
                    format!(
                        "{} · {}",
                        project.name,
                        t.setting("archived.projectMissing")
                    )
                } else {
                    project.name.clone()
                };
                let label = if projects.unarchiving_handle(&handle) {
                    "…"
                } else {
                    t.setting("archived.restoreProject")
                };
                list = list.child(
                    row()
                        .px(px(14.))
                        .py(px(10.))
                        .gap(px(12.))
                        .when(idx > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .child(super::archive::project_toggle(
                            self,
                            idx,
                            &project.handle,
                            &project.name,
                            cx,
                        ))
                        .child(icon("Folder01Icon", 20., t.c("shell-muted")))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(t.ui))
                                        .text_color(t.c("shell-strong"))
                                        .child(name),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(t.ui - 1.))
                                        .text_color(t.c("shell-muted"))
                                        .child(project.path.clone()),
                                ),
                        )
                        .child(
                            secondary_btn(
                                t,
                                ("archived-project-restore", idx),
                                label,
                                None,
                                cx,
                                move |this, _, cx| {
                                    if !busy {
                                        this.unarchive_live_project(&handle, cx);
                                    }
                                },
                            )
                            .when(busy, |el| el.opacity(0.5)),
                        )
                        .child(super::archive::project_actions(
                            self,
                            idx,
                            &project.handle,
                            cx,
                        )),
                );
                list = list.child(super::archive::project_sessions(self, &project.handle, cx));
            }
            page = page
                .child(first_group_head(
                    t,
                    t.setting("archived.projectsHeading"),
                    Some(projects.archived_projects.len()),
                    None,
                    None,
                ))
                .child(list);
        }
        page.child(state.apply(
            col().id("storage-archives").child(session_rows),
            "storage-archives",
            t,
            true,
            t.setting("sections.archived"),
        ))
    }
}
