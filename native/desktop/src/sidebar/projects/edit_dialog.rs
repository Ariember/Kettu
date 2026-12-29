//! Project settings pages share a single draft for identity, folders and repository selection.
//! Skills and MCP switches are saved immediately through project-scoped host requests.
// Modal renderers are wired by `shell.rs` on the coordinator thread.
#![allow(dead_code)]

use crate::worktrees_live::settings::{
    SettingsOwner, SettingsState, workspace_field, worktree_fields,
};
use std::collections::HashSet;

use gpui::{
    AnyElement, AppContext as _, ClipboardItem, Context, Div, Entity, FontWeight, KeyDownEvent,
    MouseButton, PathPromptOptions, Role, SharedString, Subscription, Window, div, prelude::*, px,
};
use gpui_component::{
    input::{Input, InputEvent, InputState},
    tooltip::Tooltip,
};

use super::edit_model::{
    ProjectEditBaseline, WireDeclaredMcpServer, WireManagedMcpServer, WireProjectMcpOverview,
    available_suggested_folders, build_project_update_patch, compact_display_path,
    declared_source_file_label, ignore_repository_path, path_basename, remove_secondary_folder,
    restore_repository_path, validate_additional_folder, visible_discovered_repositories,
};
use crate::{
    Page, Workbench,
    catalog::{
        MarketKindFilter, MarketSpace, MarketSubView,
        widgets::{
            BtnSize, BtnVariant, PillTone, button_base, status_pill, text_medium, toggle_switch,
        },
    },
    host::live::projects::same_project_path,
    market_live::LiveDetailTarget,
    settings::SectionId,
    ui::{Theme, col, dialog_shadow, icon, row},
    worktrees_live::icons::{
        BUILTIN_ICONS, COLOR_SWATCHES, CURATED_EMOJIS, ProjectIcon, icon_color_hsla,
        render_project_icon_mark,
    },
};

mod folders;
mod pages;
mod skills;

use folders::FolderPicker;
use pages::ProjectPage;
pub(crate) use skills::ProjectSkills;

#[derive(Default)]
pub(crate) struct EditProjectMcpState {
    pub loading: bool,
    pub loaded: bool,
    pub overview: Option<WireProjectMcpOverview>,
    pub managed: Vec<WireManagedMcpServer>,
    pub managed_supported: bool,
    pub pinned_order: Vec<String>,
    pub initial_active: HashSet<String>,
    pub busy_ids: HashSet<String>,
    pub allowing_consent: bool,
    pub error: Option<String>,
}

impl EditProjectMcpState {
    pub(crate) fn apply_bundle(
        &mut self,
        overview: WireProjectMcpOverview,
        managed: Vec<WireManagedMcpServer>,
        managed_supported: bool,
    ) {
        if self.pinned_order.is_empty() && !managed.is_empty() {
            self.pinned_order = managed.iter().map(|s| s.id.clone()).collect();
            self.initial_active = managed
                .iter()
                .filter(|s| s.active)
                .map(|s| s.id.clone())
                .collect();
        }
        self.loading = false;
        self.loaded = true;
        self.overview = Some(overview);
        self.managed = managed;
        self.managed_supported = managed_supported;
        self.error = None;
    }

    fn active_count(&self) -> usize {
        let managed_active = self.managed.iter().filter(|s| s.active).count();
        let declared_active = self.overview.as_ref().map_or(0, |o| {
            o.declared.iter().filter(|d| d.consent == "allowed").count()
        });
        managed_active + declared_active
    }

    fn has_skipped_config(&self) -> bool {
        let Some(overview) = &self.overview else {
            return false;
        };
        matches!(
            overview.consent_status.as_deref(),
            Some("skipped" | "mixed")
        ) || overview.declared.iter().any(|d| d.consent == "skipped")
    }

    fn split_managed(&self) -> (Vec<&WireManagedMcpServer>, Vec<&WireManagedMcpServer>) {
        let mut ordered: Vec<&WireManagedMcpServer> = self.managed.iter().collect();
        if !self.pinned_order.is_empty() {
            ordered.sort_by_key(|item| {
                self.pinned_order
                    .iter()
                    .position(|id| id == &item.id)
                    .unwrap_or(usize::MAX)
            });
        }
        let known: HashSet<&str> = self.pinned_order.iter().map(String::as_str).collect();
        let mut active_group = Vec::new();
        let mut inactive_group = Vec::new();
        for item in ordered {
            let upper = if !known.is_empty() && known.contains(item.id.as_str()) {
                self.initial_active.contains(&item.id)
            } else {
                item.active
            };
            if upper {
                active_group.push(item);
            } else {
                inactive_group.push(item);
            }
        }
        (active_group, inactive_group)
    }
}

pub(crate) struct EditProjectDialogState {
    pub path: String,
    pub baseline: ProjectEditBaseline,
    pub name_input: Entity<InputState>,
    pub path_input: Entity<InputState>,
    page: ProjectPage,
    picker: FolderPicker,
    pub skills: ProjectSkills,
    pub worktrees: Option<SettingsState>,
    _subs: Vec<Subscription>,
    pub icon: Option<ProjectIcon>,
    pub icon_picker_open: bool,
    pub selected_color: Option<String>,
    pub folders: Vec<String>,
    pub ignored: Vec<String>,
    pub typing_path: bool,
    pub rescanning: bool,
    pub saving: bool,
    pub folder_error: Option<String>,
    pub submit_error: Option<String>,
    pub mcp: EditProjectMcpState,
}

fn scope_pill_label(scope: &str, t: Theme) -> &'static str {
    match scope {
        "global" => t.tr("Global", "全局"),
        "only-this" => t.tr("Only this project", "仅此项目"),
        "only-selected" => t.tr("Selected projects", "指定项目"),
        "disabled-project" => t.tr("Off here", "在此停用"),
        _ => t.tr("Disabled", "已停用"),
    }
}

fn scope_pill_tone(scope: &str) -> PillTone {
    match scope {
        "only-this" | "only-selected" => PillTone::Ok,
        _ => PillTone::Neutral,
    }
}

impl Workbench {
    pub(crate) fn edit_project_dialog_open(&self) -> bool {
        self.sidebar.projects.edit_dialog.is_some() || self.folder_change_dialog_open()
    }

    pub(crate) fn close_edit_project_dialog(&mut self, cx: &mut Context<Self>) {
        if self
            .sidebar
            .projects
            .edit_dialog
            .as_ref()
            .is_some_and(|d| d.saving)
        {
            return;
        }
        if self.sidebar.projects.edit_dialog.take().is_some() {
            cx.notify();
        }
    }

    /// Opens the upstream-aligned Edit Project modal dialog for an authorized live project.
    pub(crate) fn open_edit_project_dialog(
        &mut self,
        project_path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(live) = &self.live else {
            return;
        };
        let Some(project) = live.project(&project_path) else {
            return;
        };
        let path = project.path.clone();
        let supports_worktrees = project.has_git_repository() && !project.is_folder_missing(&path);
        let meta = self.sidebar.projects.meta.by_path.get(&path);
        let current_name = meta
            .map(|m| m.name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| project.name.clone());
        let folders: Vec<String> = project
            .all_folders()
            .into_iter()
            .map(str::to_owned)
            .collect();
        let icon = meta.and_then(|m| m.icon.clone());
        let selected_color = match &icon {
            Some(ProjectIcon::Icon { color, .. }) => color.clone(),
            _ => None,
        };
        let ignored = if !project.ignore_repositories.is_empty() {
            project.ignore_repositories.clone()
        } else {
            meta.map(|m| m.ignore_repositories.clone())
                .unwrap_or_default()
        };
        let default_name = path_basename(&path).to_owned();

        let name_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder(default_name);
            input.set_value(current_name.clone(), window, cx);
            input
        });
        let path_ph = self
            .theme
            .tr("Absolute path to a folder…", "输入文件夹的绝对路径…");
        let path_input = cx.new(|cx| InputState::new(window, cx).placeholder(path_ph));
        let (picker, picker_sub) = self.new_project_folder_picker(window, cx);
        let (skills, skills_sub) = self.new_project_skills_page(window, cx);

        let name_sub = cx.subscribe_in(
            &name_input,
            window,
            |this, state, event: &InputEvent, _window, cx| match event {
                InputEvent::Change => {
                    if let Some(dialog) = &mut this.sidebar.projects.edit_dialog {
                        dialog.submit_error = None;
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                    this.submit_edit_project_dialog(cx);
                }
                _ => {}
            },
        );
        let path_sub = cx.subscribe_in(
            &path_input,
            window,
            |this, state, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    if let Some(dialog) = &mut this.sidebar.projects.edit_dialog {
                        dialog.folder_error = None;
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                    this.commit_edit_project_typed_folder(window, cx);
                }
                _ => {}
            },
        );

        name_input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });

        self.sidebar.close_popups();
        self.sidebar.projects.close_editor();
        self.sidebar.projects.confirm_archive = None;
        self.sidebar.projects.edit_dialog = Some(EditProjectDialogState {
            path: path.clone(),
            baseline: ProjectEditBaseline {
                path: path.clone(),
                name: current_name,
                folders: folders.clone(),
                icon: icon.clone(),
                ignore_repositories: ignored.clone(),
            },
            name_input,
            path_input,
            page: ProjectPage::General,
            picker,
            skills,
            worktrees: supports_worktrees.then(|| {
                let mut state = SettingsState::default();
                state.reset_for(path.clone());
                state
            }),
            _subs: vec![name_sub, path_sub, picker_sub, skills_sub],
            icon,
            icon_picker_open: false,
            selected_color,
            folders,
            ignored,
            typing_path: false,
            rescanning: false,
            saving: false,
            folder_error: None,
            submit_error: None,
            mcp: EditProjectMcpState {
                loading: true,
                ..Default::default()
            },
        });

        if !self.sidebar.projects.meta.loaded && !self.sidebar.projects.meta.is_loading() {
            self.load_live_projects_meta(cx);
        }
        self.load_live_project_mcp(&path, cx);
        self.load_live_project_skills(&path, cx);
        if supports_worktrees {
            self.request_dialog_worktrees(&path, None, cx);
        }
        cx.notify();
    }

    fn append_edit_project_folder(&mut self, raw: &str, cx: &mut Context<Self>) -> bool {
        let t = self.theme;
        let Some(dialog) = &mut self.sidebar.projects.edit_dialog else {
            return false;
        };
        if dialog.saving {
            return false;
        }
        match validate_additional_folder(raw, &dialog.folders) {
            Ok(valid) => {
                dialog.folders.push(valid);
                dialog.folder_error = None;
                dialog.submit_error = None;
                cx.notify();
                true
            }
            Err(err) => {
                dialog.folder_error = Some(err.message(t));
                cx.notify();
                false
            }
        }
    }

    fn commit_edit_project_typed_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = self
            .sidebar
            .projects
            .edit_dialog
            .as_ref()
            .map(|d| d.path_input.clone())
        else {
            return;
        };
        let raw = input.read(cx).value().to_string();
        if self.append_edit_project_folder(&raw, cx) {
            input.update(cx, |state, cx| state.set_value(String::new(), window, cx));
            if let Some(dialog) = &mut self.sidebar.projects.edit_dialog {
                dialog.typing_path = false;
            }
            cx.notify();
        }
    }

    fn pick_edit_project_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project_path) = self
            .sidebar
            .projects
            .edit_dialog
            .as_ref()
            .filter(|d| !d.saving)
            .map(|d| d.path.clone())
        else {
            return;
        };
        if self.is_remote_workspace() {
            if let Some(dialog) = &mut self.sidebar.projects.edit_dialog {
                dialog.typing_path = true;
                dialog.folder_error = None;
                let path_input = dialog.path_input.clone();
                path_input.update(cx, |s, cx| s.focus(window, cx));
            }
            cx.notify();
            return;
        }
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(
                self.theme
                    .tr("Add folder to project", "添加文件夹到项目")
                    .into(),
            ),
        });
        cx.spawn(async move |this, cx| {
            let picked = match prompt.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                _ => None,
            };
            let Some(folder_path) = picked else {
                return;
            };
            let folder_str = folder_path.to_string_lossy().into_owned();
            let _ = this.update(cx, |app, cx| {
                if app
                    .sidebar
                    .projects
                    .edit_dialog
                    .as_ref()
                    .is_some_and(|d| d.path == project_path && !d.saving)
                {
                    let _ = app.append_edit_project_folder(&folder_str, cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn submit_edit_project_dialog(&mut self, cx: &mut Context<Self>) {
        if let Some(d) = &self.sidebar.projects.edit_dialog
            && !d.saving
            && let Some(state) = &d.worktrees
        {
            let changes = state.changes(cx);
            if !changes.is_empty() {
                let path = d.path.clone();
                self.request_dialog_worktrees(&path, Some(changes), cx);
                return;
            }
        }
        let Some((path, patch)) = self.sidebar.projects.edit_dialog.as_ref().and_then(|d| {
            if d.saving {
                return None;
            }
            let draft_name = d.name_input.read(cx).value().to_string();
            let patch = build_project_update_patch(
                &d.baseline,
                &draft_name,
                &d.folders,
                &d.icon,
                &d.ignored,
            );
            Some((d.path.clone(), patch))
        }) else {
            return;
        };
        if patch.is_empty() {
            self.close_edit_project_dialog(cx);
            return;
        }
        if let Some(dialog) = &mut self.sidebar.projects.edit_dialog {
            dialog.submit_error = None;
        }
        let sent = self.save_live_project_edit(&path, patch, cx);
        if let Some(dialog) = &mut self.sidebar.projects.edit_dialog {
            dialog.saving = sent;
        }
        cx.notify();
    }

    /// Renders the centered Edit Project modal overlay. Wire in `shell.rs` alongside other
    /// modal dialogs (e.g., `render_session_delete_dialog`, `render_remote_folder_picker`).
    pub(crate) fn render_edit_project_dialog(
        &mut self,
        w: f32,
        h: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if let Some(dialog) = self.render_folder_change_dialog(w, h, window, cx) {
            return Some(dialog);
        }
        if let Some(d) = &mut self.sidebar.projects.edit_dialog
            && let Some(state) = &mut d.worktrees
            && state.loaded.is_some()
        {
            state.sync_inputs(window, cx);
        }
        let dialog = self.sidebar.projects.edit_dialog.as_ref()?;
        let live = self.live.as_ref()?;
        let project = live.project(&dialog.path)?;
        let t = self.theme;
        let card_w = (w - 32.).clamp(260., 790. * t.ui_scale());
        let card_h = (h - 32.).clamp(180., 530. * t.ui_scale());
        let compact = card_w < 645. * t.ui_scale();
        let saving = dialog.saving;
        let rescanning = dialog.rescanning;
        let default_name = path_basename(&dialog.path).to_owned();
        let path_for_rescan = dialog.path.clone();
        let path_for_remove = dialog.path.clone();
        let primary_missing = project.is_folder_missing(&dialog.path);
        let primary_git = project.has_git_repository();
        let discovered =
            visible_discovered_repositories(&dialog.path, &project.repositories, &dialog.ignored);
        let added_folders: Vec<String> = dialog
            .folders
            .iter()
            .filter(|f| !same_project_path(f, &dialog.path))
            .cloned()
            .collect();
        let pages =
            ProjectPage::available(dialog.worktrees.is_some() && primary_git && !primary_missing);
        let page = dialog.page.or_general(pages);
        let folder_count = dialog.folders.len() + discovered.len();
        let navigation = self.project_settings_navigation(dialog, pages, folder_count, compact, cx);
        let name_input = dialog.name_input.clone();
        let path_input = dialog.path_input.clone();
        let typing_path = dialog.typing_path;
        let cached_icon_img = self.sidebar.projects.meta.icon_images.get(&dialog.path);

        let mut body = col()
            .id(("edit-project-body", page as usize))
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(18.))
            .py(px(12.))
            .gap(px(14.));

        if page == ProjectPage::General {
            let icon_btn_el = row()
                .id("edit-proj-icon-btn")
                .role(Role::Button)
                .aria_label(t.tr("Choose project icon", "选择项目图标"))
                .size(px(34.))
                .justify_center()
                .flex_shrink_0()
                .rounded(px(8.))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(if dialog.icon_picker_open {
                    t.c("control-on")
                } else {
                    t.c("border-default")
                })
                .cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .when(!saving, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        if let Some(d) = &mut this.sidebar.projects.edit_dialog {
                            d.icon_picker_open = !d.icon_picker_open;
                            cx.notify();
                        }
                    }))
                })
                .child(render_project_icon_mark(
                    dialog.icon.as_ref(),
                    cached_icon_img,
                    primary_git,
                    16.,
                    t.c("project-folder-body"),
                    t,
                ));

            let name_hint = if t.zh {
                format!("留空则使用文件夹名（{default_name}）。")
            } else {
                format!("Leave blank to use the folder name ({default_name}).")
            };

            let mut name_section = col()
                .w_full()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(text_medium(t.tr("Project name", "项目名称")))
                        .text_color(t.c("shell-ink"))
                        .child(t.tr("Project name", "项目名称")),
                )
                .child(
                    row().w_full().gap(px(8.)).child(icon_btn_el).child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .h(px(34.))
                            .px(px(8.))
                            .rounded(px(8.))
                            .bg(t.c("bg-surface"))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .child(
                                Input::new(&name_input)
                                    .id("edit-proj-name-input")
                                    .aria_label(t.tr("Project name", "项目名称"))
                                    .appearance(false)
                                    .h(px(26.)),
                            ),
                    ),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("shell-muted"))
                        .child(name_hint),
                );

            if dialog.icon_picker_open {
                name_section = name_section.child(self.render_edit_project_icon_strip(dialog, cx));
            }
            body = body.child(name_section);
            if let Some(state) = dialog
                .worktrees
                .as_ref()
                .filter(|s| s.loaded.is_some() && pages.contains(&ProjectPage::Worktrees))
            {
                body = body.child(workspace_field(
                    state,
                    SettingsOwner::ProjectDialog,
                    saving || !self.services_ready(),
                    t,
                    cx,
                ));
            }
            body = body.child(self.project_settings_summary(dialog, pages, folder_count, cx));
        }
        if page == ProjectPage::Folders {
            let suggestions =
                available_suggested_folders(&project.suggested_folders, &dialog.folders);
            let mut folders_card = col()
                .w_full()
                .rounded(px(10.))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-default"))
                .overflow_hidden();

            // 2a. Primary folder row
            let primary_subtitle = if !primary_git {
                format!("{} · {}", dialog.path, t.tr("Plain folder", "普通文件夹"))
            } else {
                dialog.path.clone()
            };
            folders_card = folders_card.child(
                row()
                    .w_full()
                    .px(px(12.))
                    .py(px(9.))
                    .gap(px(10.))
                    .child(icon(
                        if primary_git {
                            "GitBranchIcon"
                        } else {
                            "Folder01Icon"
                        },
                        15.,
                        t.c("shell-muted"),
                    ))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                row()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.5))
                                            .font_weight(text_medium(&default_name))
                                            .text_color(t.c("shell-ink"))
                                            .child(default_name.clone()),
                                    )
                                    .child(status_pill(
                                        t,
                                        t.tr("Primary", "主目录"),
                                        PillTone::Neutral,
                                    ))
                                    .when(primary_missing, |el| {
                                        el.child(status_pill(
                                            t,
                                            t.tr("Missing", "目录不存在"),
                                            PillTone::Bad,
                                        ))
                                    }),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(primary_subtitle),
                            ),
                    ),
            );

            // 2b. Discovered child repositories
            for (idx, item) in discovered.into_iter().enumerate() {
                let rel_for_ignore = item.relative_path.clone();
                folders_card = folders_card.child(
                    row()
                        .w_full()
                        .px(px(12.))
                        .py(px(8.))
                        .gap(px(10.))
                        .border_t_1()
                        .border_color(t.c("border-subtle"))
                        .child(icon("GitBranchIcon", 14., t.c("shell-muted")))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .child(
                                    row()
                                        .gap(px(6.))
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(12.5))
                                                .font_weight(text_medium(&item.repo.name))
                                                .text_color(t.c("shell-ink"))
                                                .child(item.repo.name),
                                        )
                                        .child(status_pill(
                                            t,
                                            t.tr("Discovered", "自动发现"),
                                            PillTone::Ok,
                                        )),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(11.5))
                                        .text_color(t.c("shell-muted"))
                                        .child(item.relative_path),
                                ),
                        )
                        .child(
                            button_base(
                                ("edit-proj-ignore", idx),
                                t.tr("Ignore", "忽略"),
                                None,
                                BtnVariant::Secondary,
                                BtnSize::Xs,
                                t,
                            )
                            .when(!saving, |btn| {
                                btn.on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(d) = &mut this.sidebar.projects.edit_dialog {
                                        d.ignored = ignore_repository_path(
                                            &d.ignored,
                                            &rel_for_ignore,
                                            &d.path,
                                        );
                                        d.submit_error = None;
                                        cx.notify();
                                    }
                                }))
                            }),
                        ),
                );
            }

            // 2c. Added secondary folders (`addedFolders`)
            for (idx, folder) in added_folders.into_iter().enumerate() {
                let label = path_basename(&folder).to_owned();
                let missing = project.is_folder_missing(&folder);
                let shared_with = live
                    .projects
                    .iter()
                    .find(|other| same_project_path(&other.path, &folder))
                    .or_else(|| {
                        live.projects.iter().find(|other| {
                            !same_project_path(&dialog.path, &other.path)
                                && other
                                    .folders
                                    .iter()
                                    .any(|path| same_project_path(path, &folder))
                        })
                    });
                let is_git = project
                    .repositories
                    .iter()
                    .any(|r| same_project_path(&r.path, &folder) && r.git);
                let compact = compact_display_path(&folder);
                let target_remove = folder.clone();
                folders_card = folders_card.child(
                    row()
                        .w_full()
                        .px(px(12.))
                        .py(px(8.))
                        .gap(px(10.))
                        .border_t_1()
                        .border_color(t.c("border-subtle"))
                        .child(icon(
                            if is_git {
                                "GitBranchIcon"
                            } else {
                                "Folder01Icon"
                            },
                            14.,
                            t.c("shell-muted"),
                        ))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .child(
                                    row()
                                        .gap(px(6.))
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(12.5))
                                                .font_weight(text_medium(&label))
                                                .text_color(t.c("shell-ink"))
                                                .child(label),
                                        )
                                        .when_some(shared_with, |el, other| {
                                            let hint = if t.zh {
                                                format!("同属 {}", other.name)
                                            } else {
                                                format!("Shared with {}", other.name)
                                            };
                                            el.child(
                                                div()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_size(px(11.))
                                                    .text_color(t.c("shell-muted"))
                                                    .child(hint),
                                            )
                                        })
                                        .when(shared_with.is_none(), |el| {
                                            el.child(status_pill(
                                                t,
                                                t.tr("Added", "已添加"),
                                                PillTone::Warn,
                                            ))
                                        })
                                        .when(missing, |el| {
                                            el.child(status_pill(
                                                t,
                                                t.tr("Missing", "目录不存在"),
                                                PillTone::Bad,
                                            ))
                                        }),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(11.5))
                                        .text_color(t.c("shell-muted"))
                                        .child(compact),
                                ),
                        )
                        .child(
                            row()
                                .id(("edit-proj-rm-folder", idx))
                                .role(Role::Button)
                                .aria_label(t.tr("Remove folder", "移除目录"))
                                .size(px(24.))
                                .justify_center()
                                .flex_shrink_0()
                                .rounded(px(6.))
                                .cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .when(!saving, |btn| {
                                    btn.on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(d) = &mut this.sidebar.projects.edit_dialog {
                                            d.folders = remove_secondary_folder(
                                                &d.folders,
                                                &d.path,
                                                &target_remove,
                                            );
                                            d.folder_error = None;
                                            d.submit_error = None;
                                            cx.notify();
                                        }
                                    }))
                                })
                                .child(icon("Cancel01Icon", 13., t.c("shell-muted"))),
                        ),
                );
            }

            // 2d. Ignored repositories
            for (idx, rel) in dialog.ignored.iter().enumerate() {
                let label = path_basename(rel).to_owned();
                let rel_for_restore = rel.clone();
                folders_card = folders_card.child(
                    row()
                        .w_full()
                        .px(px(12.))
                        .py(px(7.))
                        .gap(px(10.))
                        .bg(t.c("bg-subtle"))
                        .border_t_1()
                        .border_color(t.c("border-subtle"))
                        .child(icon("GitBranchIcon", 14., t.c("shell-faint")))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(1.))
                                .child(
                                    row()
                                        .gap(px(6.))
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(12.))
                                                .text_color(t.c("shell-faint"))
                                                .opacity(0.75)
                                                .child(label),
                                        )
                                        .child(status_pill(
                                            t,
                                            t.tr("Ignored", "已忽略"),
                                            PillTone::Neutral,
                                        )),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(11.))
                                        .text_color(t.c("shell-faint"))
                                        .child(rel.clone()),
                                ),
                        )
                        .child(
                            button_base(
                                ("edit-proj-restore", idx),
                                t.tr("Restore", "恢复"),
                                Some("Undo02Icon"),
                                BtnVariant::Secondary,
                                BtnSize::Xs,
                                t,
                            )
                            .when(!saving, |btn| {
                                btn.on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(d) = &mut this.sidebar.projects.edit_dialog {
                                        d.ignored = restore_repository_path(
                                            &d.ignored,
                                            &rel_for_restore,
                                            &d.path,
                                        );
                                        d.submit_error = None;
                                        cx.notify();
                                    }
                                }))
                            }),
                        ),
                );
            }

            // 2e. Add folder / Enter path footer inside the folders card
            let folder_footer = if typing_path {
                let add_enabled = !saving && !path_input.read(cx).value().trim().is_empty();
                row()
                    .w_full()
                    .px(px(10.))
                    .py(px(8.))
                    .gap(px(6.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .h(px(28.))
                            .px(px(6.))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .child(
                                Input::new(&path_input)
                                    .id("edit-proj-path-input")
                                    .aria_label(t.tr("Folder path", "文件夹路径"))
                                    .appearance(false)
                                    .h(px(22.)),
                            ),
                    )
                    .child(
                        button_base(
                            "edit-proj-path-add",
                            t.tr("Add", "添加"),
                            None,
                            BtnVariant::Primary,
                            BtnSize::Xs,
                            t,
                        )
                        .when(!add_enabled, |b| b.opacity(0.45))
                        .when(add_enabled, |b| {
                            b.on_click(cx.listener(|this, _, window, cx| {
                                this.commit_edit_project_typed_folder(window, cx);
                            }))
                        }),
                    )
                    .child(
                        row()
                            .id("edit-proj-path-cancel")
                            .role(Role::Button)
                            .aria_label(t.tr("Cancel", "取消"))
                            .size(px(24.))
                            .justify_center()
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(d) = &mut this.sidebar.projects.edit_dialog {
                                    d.typing_path = false;
                                    d.folder_error = None;
                                    let inp = d.path_input.clone();
                                    inp.update(cx, |s, cx| s.set_value(String::new(), window, cx));
                                    cx.notify();
                                }
                            }))
                            .child(icon("Cancel01Icon", 13., t.c("shell-muted"))),
                    )
            } else {
                let enter_input = path_input.clone();
                row()
                    .w_full()
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .id("edit-proj-pick-folder")
                            .role(Role::Button)
                            .flex_1()
                            .min_w_0()
                            .px(px(12.))
                            .py(px(8.))
                            .gap(px(8.))
                            .cursor_pointer()
                            .text_size(px(12.))
                            .text_color(t.c("shell-muted"))
                            .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("shell-ink")))
                            .when(!saving, |el| {
                                el.on_click(cx.listener(|this, _, window, cx| {
                                    this.pick_edit_project_folder(window, cx);
                                }))
                            })
                            .child(icon("FolderAddIcon", 14., t.c("shell-muted")))
                            .child(t.tr("Add folder", "添加文件夹")),
                    )
                    .when(!self.is_remote_workspace(), |el| {
                        el.child(
                            row()
                                .id("edit-proj-enter-path")
                                .role(Role::Button)
                                .flex_shrink_0()
                                .px(px(12.))
                                .py(px(8.))
                                .border_l_1()
                                .border_color(t.c("border-subtle"))
                                .cursor_pointer()
                                .text_size(px(11.5))
                                .text_color(t.c("shell-faint"))
                                .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("shell-ink")))
                                .when(!saving, |btn| {
                                    btn.on_click(cx.listener(move |this, _, window, cx| {
                                        if let Some(d) = &mut this.sidebar.projects.edit_dialog {
                                            d.typing_path = true;
                                            d.folder_error = None;
                                        }
                                        enter_input.update(cx, |s, cx| s.focus(window, cx));
                                        cx.notify();
                                    }))
                                })
                                .child(t.tr("Enter path", "输入路径")),
                        )
                    })
            };
            folders_card = folders_card.child(folder_footer);

            body = body.child(
            col()
                .w_full()
                .gap(px(6.))
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(text_medium(t.tr("Folders & repositories", "目录与仓库")))
                                .text_color(t.c("shell-ink"))
                                .child(t.tr("Folders & repositories", "目录与仓库")),
                        )
                        .child(
                            row()
                                .gap(px(6.))
                                .child(
                                    button_base(
                                        "edit-proj-rescan",
                                        if rescanning {
                                            t.tr("Rescanning…", "扫描中…")
                                        } else {
                                            t.tr("Rescan", "重新扫描")
                                        },
                                        Some("RefreshIcon"),
                                        BtnVariant::Ghost,
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .when(saving || rescanning, |b| b.opacity(0.45))
                                    .when(!saving && !rescanning, |b| {
                                        b.on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(d) = &mut this.sidebar.projects.edit_dialog
                                            {
                                                d.rescanning = true;
                                                d.submit_error = None;
                                            }
                                            this.rescan_live_project(&path_for_rescan, cx);
                                        }))
                                    }),
                                )
                                .child(self.render_project_add_folder_menu(dialog, w, h, cx)),
                        ),
                )
                .child(folders_card)
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr(
                            "Sessions, Git, Files and Terminal can work across all folders in this project.",
                            "会话、Git、文件与终端均可访问此项目下的全部源目录。",
                        )),
                ),
        );

            // 3. `.code-workspace` suggested folders (never auto-authorized)
            if !suggestions.is_empty() {
                let mut sug_card = col()
                    .w_full()
                    .rounded(px(10.))
                    .bg(t.c("bg-subtle"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .overflow_hidden();
                for (idx, item) in suggestions.into_iter().enumerate() {
                    let sug_path = item.path.clone();
                    let compact = compact_display_path(&item.path);
                    sug_card = sug_card.child(
                        row()
                            .w_full()
                            .px(px(12.))
                            .py(px(8.))
                            .gap(px(10.))
                            .when(idx > 0, |el| {
                                el.border_t_1().border_color(t.c("border-subtle"))
                            })
                            .child(icon("FolderAddIcon", 14., t.c("shell-muted")))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(1.))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.5))
                                            .font_weight(text_medium(&item.name))
                                            .text_color(t.c("shell-ink"))
                                            .child(item.name),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(11.))
                                            .text_color(t.c("shell-muted"))
                                            .child(compact),
                                    ),
                            )
                            .child(
                                button_base(
                                    ("edit-proj-add-sug", idx),
                                    t.tr("Add", "添加"),
                                    None,
                                    BtnVariant::Secondary,
                                    BtnSize::Xs,
                                    t,
                                )
                                .when(!saving, |b| {
                                    b.on_click(cx.listener(move |this, _, _, cx| {
                                        let _ = this.append_edit_project_folder(&sug_path, cx);
                                    }))
                                }),
                            ),
                    );
                }
                body = body.child(
                    col()
                        .w_full()
                        .gap(px(5.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(text_medium(t.tr(
                                    "Suggested from .code-workspace",
                                    "来自 .code-workspace 的建议目录",
                                )))
                                .text_color(t.c("shell-muted"))
                                .child(t.tr(
                                    "Suggested from .code-workspace",
                                    "来自 .code-workspace 的建议目录",
                                )),
                        )
                        .child(sug_card),
                );
            }
        }
        if page == ProjectPage::Skills {
            body = body.child(self.render_project_skills_page(dialog, cx));
        }
        if page == ProjectPage::Mcp {
            body = body.child(self.render_edit_project_mcp_section(dialog, cx));
        }
        if page == ProjectPage::Worktrees
            && let Some(state) = &dialog.worktrees
        {
            if state.unsupported {
                body = body.child(div().text_color(t.c("shell-muted")).child(t.tr(
                    "This host does not support worktree settings.",
                    "此主机不支持工作树设置。",
                )));
            } else if let Some(code) = &state.load_error {
                let path = dialog.path.clone();
                body = body.child(
                    row()
                        .gap(px(8.))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .text_color(t.c("danger"))
                                .child(super::project_error_label(code, t)),
                        )
                        .child(
                            button_base(
                                "edit-project-worktree-retry",
                                t.tr("Retry", "重试"),
                                None,
                                BtnVariant::Secondary,
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.request_dialog_worktrees(&path, None, cx)
                                },
                            )),
                        ),
                );
            } else if state.loaded.is_some() {
                body = body.child(worktree_fields(
                    state,
                    SettingsOwner::ProjectDialog,
                    saving || !self.services_ready(),
                    t,
                    cx,
                ));
            } else {
                body = body.child(
                    div()
                        .text_color(t.c("shell-muted"))
                        .child(t.tr("Loading worktree settings…", "正在载入工作树设置…")),
                );
            }
        }

        // 6. Validation / Submit error alert
        if let Some(err) = dialog
            .folder_error
            .as_deref()
            .or(dialog.submit_error.as_deref())
        {
            body = body.child(
                div()
                    .w_full()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(t.c("danger-tint"))
                    .text_size(px(12.))
                    .text_color(t.c("danger"))
                    .child(err.to_owned()),
            );
        }

        // Header + Footer + Backdrop
        let header = row()
            .w_full()
            .px(px(18.))
            .py(px(14.))
            .justify_between()
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("shell-strong"))
                    .child(page.label(t)),
            )
            .child(
                row()
                    .id("edit-proj-close")
                    .role(Role::Button)
                    .aria_label(t.tr("Close", "关闭"))
                    .size(px(26.))
                    .justify_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.close_edit_project_dialog(cx);
                    }))
                    .child(icon("Cancel01Icon", 14., t.c("shell-muted"))),
            );

        let footer = row()
            .w_full()
            .px(px(18.))
            .py(px(12.))
            .gap(px(8.))
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .child(
                button_base(
                    "edit-proj-remove",
                    t.tr("Remove project", "移除项目"),
                    Some("Delete02Icon"),
                    BtnVariant::Secondary,
                    BtnSize::Sm,
                    t,
                )
                .when(!saving, |b| {
                    b.on_click(cx.listener(move |this, _, window, cx| {
                        this.close_edit_project_dialog(cx);
                        this.open_project_remove_confirm(path_for_remove.clone(), window, cx);
                    }))
                }),
            )
            .child(div().flex_1())
            .child(
                button_base(
                    "edit-proj-cancel",
                    t.tr("Cancel", "取消"),
                    None,
                    BtnVariant::Secondary,
                    BtnSize::Sm,
                    t,
                )
                .when(!saving, |b| {
                    b.on_click(cx.listener(|this, _, _, cx| {
                        this.close_edit_project_dialog(cx);
                    }))
                }),
            )
            .child(
                button_base(
                    "edit-proj-save",
                    if saving {
                        t.tr("Saving…", "保存中…")
                    } else {
                        t.tr("Save", "保存")
                    },
                    None,
                    BtnVariant::Primary,
                    BtnSize::Sm,
                    t,
                )
                .when(saving, |b| b.opacity(0.55))
                .when(!saving, |b| {
                    b.on_click(cx.listener(|this, _, _, cx| {
                        this.submit_edit_project_dialog(cx);
                    }))
                }),
            );

        let esc_name = name_input.clone();
        let esc_path = path_input.clone();
        let esc_picker = dialog.picker.input.clone();
        let esc_branch = dialog
            .worktrees
            .as_ref()
            .and_then(|state| state.branch_input.clone());
        let esc_skills = dialog.skills.input.clone();
        let panel = col()
            .h_full()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(header.flex_shrink_0())
            .child(body)
            .child(footer.flex_shrink_0());
        let card = div()
            .flex()
            .when(compact, |d| d.flex_col())
            .id("edit-project-dialog-card")
            .role(Role::Dialog)
            .aria_label(t.tr("Project settings", "项目设置"))
            .h(px(card_h))
            .w(px(card_w))
            .rounded(px(14.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .shadow(dialog_shadow(t))
            .overflow_hidden()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .capture_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape"
                    && !esc_name.read(cx).is_composing()
                    && !esc_path.read(cx).is_composing()
                    && !esc_picker.read(cx).is_composing()
                    && !esc_skills.read(cx).is_composing()
                    && !esc_branch
                        .as_ref()
                        .is_some_and(|e| e.read(cx).is_composing())
                {
                    window.prevent_default();
                    cx.stop_propagation();
                    if let Some(d) = &mut this.sidebar.projects.edit_dialog
                        && d.picker.open
                    {
                        d.picker.open = false;
                        cx.notify();
                    } else if let Some(d) = &mut this.sidebar.projects.edit_dialog
                        && d.icon_picker_open
                    {
                        d.icon_picker_open = false;
                        cx.notify();
                    } else if let Some(d) = &mut this.sidebar.projects.edit_dialog
                        && d.typing_path
                        && d.page == ProjectPage::Folders
                    {
                        d.typing_path = false;
                        d.folder_error = None;
                        let inp = d.path_input.clone();
                        inp.update(cx, |s, cx| s.set_value(String::new(), window, cx));
                        cx.notify();
                    } else {
                        this.close_edit_project_dialog(cx);
                    }
                }
            }))
            .child(navigation)
            .child(panel);

        Some(
            div()
                .id("edit-project-dialog-backdrop")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::black().opacity(if t.dark { 0.56 } else { 0.34 }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.close_edit_project_dialog(cx);
                    }),
                )
                .child(card)
                .into_any_element(),
        )
    }

    fn render_edit_project_icon_strip(
        &self,
        dialog: &EditProjectDialogState,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let path_more = dialog.path.clone();
        let mut icon_row = row().w_full().flex_wrap().gap(px(4.));
        for &(wire, glyph, en, zh) in BUILTIN_ICONS {
            let active = matches!(
                &dialog.icon,
                Some(ProjectIcon::Icon { value, .. }) if value == wire
            );
            let color = icon_color_hsla(dialog.selected_color.as_deref(), t)
                .unwrap_or_else(|| t.c("shell-ink"));
            let wire_owned = wire.to_owned();
            icon_row = icon_row.child(
                row()
                    .id(SharedString::from(format!("ep-icon-{wire}")))
                    .role(Role::Button)
                    .aria_label(t.tr(en, zh))
                    .size(px(26.))
                    .justify_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(active, |el| {
                        el.bg(t.c("control-on-tint"))
                            .border_1()
                            .border_color(t.c("control-on"))
                    })
                    .when(!active, |el| el.hover(|s| s.bg(t.c("bg-hover"))))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(d) = &mut this.sidebar.projects.edit_dialog {
                            d.icon = Some(ProjectIcon::Icon {
                                value: wire_owned.clone(),
                                color: d.selected_color.clone(),
                            });
                            d.submit_error = None;
                            cx.notify();
                        }
                    }))
                    .child(icon(glyph, 14., color)),
            );
        }

        let mut color_row = row().w_full().flex_wrap().gap(px(5.));
        for (idx, &(color_opt, en, zh)) in COLOR_SWATCHES.iter().enumerate() {
            let active = dialog.selected_color.as_deref() == color_opt;
            let dot = icon_color_hsla(color_opt, t).unwrap_or_else(|| t.c("shell-muted"));
            let next_color = color_opt.map(str::to_owned);
            color_row = color_row.child(
                row()
                    .id(("ep-color", idx))
                    .role(Role::Button)
                    .aria_label(t.tr(en, zh))
                    .size(px(20.))
                    .justify_center()
                    .rounded_full()
                    .cursor_pointer()
                    .border_1()
                    .border_color(if active {
                        t.c("shell-strong")
                    } else {
                        t.c("border-subtle")
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(d) = &mut this.sidebar.projects.edit_dialog {
                            d.selected_color = next_color.clone();
                            if let Some(ProjectIcon::Icon { color, .. }) = &mut d.icon {
                                *color = next_color.clone();
                            }
                            d.submit_error = None;
                            cx.notify();
                        }
                    }))
                    .child(div().size(px(12.)).rounded_full().bg(dot)),
            );
        }

        let mut emoji_row = row().w_full().flex_wrap().gap(px(3.));
        for (idx, &emoji) in CURATED_EMOJIS.iter().take(12).enumerate() {
            let active =
                matches!(&dialog.icon, Some(ProjectIcon::Emoji { value }) if value == emoji);
            emoji_row = emoji_row.child(
                row()
                    .id(("ep-emoji", idx))
                    .role(Role::Button)
                    .size(px(24.))
                    .justify_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_size(px(13.))
                    .when(active, |el| el.bg(t.c("control-on-tint")))
                    .when(!active, |el| el.hover(|s| s.bg(t.c("bg-hover"))))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(d) = &mut this.sidebar.projects.edit_dialog {
                            d.icon = Some(ProjectIcon::Emoji {
                                value: emoji.to_owned(),
                            });
                            d.submit_error = None;
                            cx.notify();
                        }
                    }))
                    .child(emoji),
            );
        }

        col()
            .w_full()
            .p(px(10.))
            .gap(px(8.))
            .rounded(px(9.))
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(icon_row)
            .child(color_row)
            .child(emoji_row)
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .child(
                        button_base(
                            "ep-icon-reset",
                            t.tr("Reset to default", "恢复默认图标"),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(d) = &mut this.sidebar.projects.edit_dialog {
                                d.icon = None;
                                d.selected_color = None;
                                d.submit_error = None;
                                cx.notify();
                            }
                        })),
                    )
                    .child(
                        button_base(
                            "ep-icon-detect",
                            t.tr("Image & repo icons…", "图片与仓库图标…"),
                            Some("ArrowUpRight01Icon"),
                            BtnVariant::Ghost,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.close_edit_project_dialog(cx);
                                this.open_project_config(path_more.clone(), window, cx);
                            },
                        )),
                    ),
            )
    }

    fn render_edit_project_mcp_section(
        &self,
        dialog: &EditProjectDialogState,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mcp = &dialog.mcp;
        let saving = dialog.saving;
        let declared: &[WireDeclaredMcpServer] = mcp
            .overview
            .as_ref()
            .map_or(&[][..], |o| o.declared.as_slice());
        let total_count = mcp.managed.len() + declared.len();
        let active_count = mcp.active_count();
        let heading = if mcp.loading && !mcp.loaded {
            t.tr("MCP for this project", "此项目的 MCP").to_owned()
        } else if t.zh {
            format!("此项目的 MCP（{active_count}）")
        } else {
            format!("MCP for this project ({active_count})")
        };

        let mut card = col()
            .w_full()
            .rounded(px(10.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .overflow_hidden();

        if mcp.loading && !mcp.loaded && total_count == 0 {
            card = card.child(
                div()
                    .px(px(12.))
                    .py(px(12.))
                    .text_size(px(12.))
                    .text_color(t.c("shell-faint"))
                    .child(t.tr("Loading project MCP servers…", "正在载入项目 MCP 服务…")),
            );
        } else if total_count == 0 {
            card = card.child(
                div()
                    .px(px(12.))
                    .py(px(12.))
                    .text_size(px(12.))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "No MCP servers configured for this project yet.",
                        "此项目暂未配置 MCP 服务。",
                    )),
            );
        } else {
            let (active_group, inactive_group) = mcp.split_managed();
            let mut row_ix = 0usize;

            for item in active_group {
                card =
                    card.child(self.render_managed_mcp_row(dialog, item, row_ix > 0, row_ix, cx));
                row_ix += 1;
            }

            for entry in declared {
                let file_label = declared_source_file_label(&entry.files);
                let copy_path = entry.file_path.clone();
                let (consent_label, consent_tone) = match entry.consent.as_str() {
                    "skipped" => (t.tr("Skipped", "已跳过"), PillTone::Warn),
                    "pending" => (t.tr("Pending", "待确认"), PillTone::Warn),
                    _ => (t.tr("Read-only", "只读"), PillTone::Neutral),
                };
                let name_color = if entry.consent == "allowed" {
                    t.c("shell-ink")
                } else {
                    t.c("shell-muted")
                };
                card = card.child(
                    row()
                        .w_full()
                        .px(px(12.))
                        .py(px(8.))
                        .gap(px(8.))
                        .when(row_ix > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .child(
                            row()
                                .flex_1()
                                .min_w_0()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.5))
                                        .font_weight(text_medium(&entry.name))
                                        .text_color(name_color)
                                        .child(entry.name.clone()),
                                )
                                .child(status_pill(t, file_label, PillTone::Neutral))
                                .child(status_pill(t, consent_label, consent_tone)),
                        )
                        .when(!copy_path.is_empty(), |el| {
                            el.child(
                                button_base(
                                    ("ep-mcp-copy", row_ix),
                                    t.tr("Copy path", "复制路径"),
                                    Some("Copy01Icon"),
                                    BtnVariant::Secondary,
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copy_path.clone(),
                                        ));
                                        this.notice(
                                            this.theme
                                                .tr("Config path copied.", "已复制配置文件路径。"),
                                            cx,
                                        );
                                    },
                                )),
                            )
                        }),
                );
                row_ix += 1;
            }

            for item in inactive_group {
                card =
                    card.child(self.render_managed_mcp_row(dialog, item, row_ix > 0, row_ix, cx));
                row_ix += 1;
            }
        }

        if let Some(err) = &mcp.error {
            let retry_path = dialog.path.clone();
            card = card.child(
                row()
                    .w_full()
                    .px(px(12.))
                    .py(px(8.))
                    .gap(px(8.))
                    .justify_between()
                    .bg(t.c("danger-tint"))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(t.c("danger"))
                            .child(err.clone()),
                    )
                    .child(
                        button_base(
                            "ep-mcp-retry",
                            t.tr("Retry", "重试"),
                            Some("RefreshIcon"),
                            BtnVariant::Ghost,
                            BtnSize::Xs,
                            t,
                        )
                        .when(!saving && !mcp.loading, |b| {
                            b.on_click(cx.listener(move |this, _, _, cx| {
                                this.load_live_project_mcp(&retry_path, cx);
                            }))
                        }),
                    ),
            );
        }

        if mcp.has_skipped_config() {
            let allow_path = dialog.path.clone();
            let allowing = mcp.allowing_consent;
            card = card.child(
                row()
                    .w_full()
                    .px(px(12.))
                    .py(px(8.))
                    .gap(px(8.))
                    .justify_between()
                    .bg(t.c("settings-warn-bg"))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(11.5))
                            .text_color(t.c("settings-warn-ink"))
                            .child(t.tr(
                                "Project-declared MCP servers are currently skipped.",
                                "此项目声明的 MCP 服务当前处于跳过状态。",
                            )),
                    )
                    .child(
                        button_base(
                            "ep-mcp-allow-config",
                            if allowing {
                                t.tr("Allowing…", "允许中…")
                            } else {
                                t.tr("Allow config", "允许配置")
                            },
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .when(saving || allowing, |b| b.opacity(0.5))
                        .when(!saving && !allowing, |b| {
                            b.on_click(cx.listener(move |this, _, _, cx| {
                                this.allow_live_project_mcp_config(&allow_path, cx);
                            }))
                        }),
                    ),
            );
        }

        let show_consent_link = mcp
            .overview
            .as_ref()
            .is_some_and(|o| o.consent_status.is_some() || !o.declared.is_empty());
        card = card.child(
            row()
                .w_full()
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .child(
                    row()
                        .id("ep-mcp-open-market")
                        .role(Role::Button)
                        .flex_1()
                        .min_w_0()
                        .px(px(12.))
                        .py(px(8.))
                        .gap(px(8.))
                        .cursor_pointer()
                        .text_size(px(12.))
                        .text_color(t.c("shell-muted"))
                        .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("shell-ink")))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close_edit_project_dialog(cx);
                            this.catalog.market_space = MarketSpace::Installed;
                            this.catalog.discover_kind = MarketKindFilter::Mcp;
                            this.catalog.market_view = MarketSubView::Directory;
                            this.navigate(Page::Marketplace, window, cx);
                        }))
                        .child(icon("PlugSocketIcon", 14., t.c("shell-muted")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(t.tr("Manage all MCP servers", "管理全部 MCP 服务")),
                        )
                        .child(icon("ArrowUpRight01Icon", 12., t.c("shell-faint"))),
                )
                .when(show_consent_link && !self.is_remote_workspace(), |el| {
                    el.child(
                        row()
                            .id("ep-mcp-open-perms")
                            .role(Role::Button)
                            .flex_shrink_0()
                            .px(px(12.))
                            .py(px(8.))
                            .border_l_1()
                            .border_color(t.c("border-subtle"))
                            .cursor_pointer()
                            .text_size(px(11.5))
                            .text_color(t.c("shell-faint"))
                            .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("shell-ink")))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_edit_project_dialog(cx);
                                this.settings.open_section(SectionId::Permissions);
                                this.navigate(Page::Settings, window, cx);
                            }))
                            .child(t.tr("Permissions", "权限设置")),
                    )
                }),
        );

        col()
            .w_full()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(text_medium(&heading))
                    .text_color(t.c("shell-ink"))
                    .child(heading),
            )
            .child(card)
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "Switches adjust each MCP server's project scope rule without changing other projects.",
                        "开关会直接更新对应 MCP 服务的项目作用范围，不影响其他项目。",
                    )),
            )
    }

    fn render_managed_mcp_row(
        &self,
        dialog: &EditProjectDialogState,
        item: &WireManagedMcpServer,
        with_border: bool,
        row_ix: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let label = item
            .title
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(item.name.as_str())
            .to_owned();
        let is_busy = dialog.mcp.busy_ids.contains(&item.id);
        let can_click = !dialog.saving && !is_busy && item.can_toggle;
        let server_id_detail = item.id.clone();
        let server_id_toggle = item.id.clone();
        let project_path_toggle = dialog.path.clone();
        let next_enabled = !item.active;
        let disabled_hint = if item.plugin_disabled {
            t.tr(
                "Enable the parent plugin to use this server.",
                "请先启用所属插件以使用此服务。",
            )
        } else {
            t.tr(
                "Turn on this server globally in Marketplace first.",
                "请先在市场中全局启用此服务。",
            )
        };

        let mut sw = toggle_switch(("ep-mcp-sw", row_ix), item.active, t);
        if !can_click {
            sw = sw.opacity(0.45).cursor_default();
            if !item.can_toggle {
                sw = sw.tooltip(move |window, cx| Tooltip::new(disabled_hint).build(window, cx));
            }
        } else {
            sw = sw.on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_live_project_mcp(
                    &project_path_toggle,
                    &server_id_toggle,
                    next_enabled,
                    cx,
                );
            }));
        }

        row()
            .w_full()
            .px(px(12.))
            .py(px(8.))
            .gap(px(8.))
            .when(with_border, |el| {
                el.border_t_1().border_color(t.c("border-subtle"))
            })
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .gap(px(6.))
                    .child(
                        div()
                            .id(("ep-mcp-open", row_ix))
                            .role(Role::Button)
                            .min_w_0()
                            .truncate()
                            .cursor_pointer()
                            .text_size(px(12.5))
                            .font_weight(if item.active {
                                text_medium(&label)
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if item.active {
                                t.c("shell-ink")
                            } else {
                                t.c("shell-muted")
                            })
                            .hover(|s| s.underline())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.close_edit_project_dialog(cx);
                                this.navigate(Page::Marketplace, window, cx);
                                this.open_live_market_detail(
                                    LiveDetailTarget::InstalledMcp(server_id_detail.clone()),
                                    cx,
                                );
                            }))
                            .child(label),
                    )
                    .child(status_pill(
                        t,
                        scope_pill_label(&item.scope, t),
                        scope_pill_tone(&item.scope),
                    )),
            )
            .child(sw)
    }
}
