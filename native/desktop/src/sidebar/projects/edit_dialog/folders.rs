use super::*;
use crate::sidebar::projects::edit_model::matching_folder_projects;

pub(super) struct FolderPicker {
    pub(super) input: Entity<InputState>,
    pub(super) open: bool,
    cursor: usize,
    scroll: gpui::UniformListScrollHandle,
}

struct FolderChoice {
    path: String,
    name: String,
    suggested: bool,
    git: bool,
}

impl Workbench {
    pub(super) fn new_project_folder_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (FolderPicker, Subscription) {
        let placeholder = self.theme.tr("Search projects", "搜索项目");
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let sub = cx.subscribe_in(&input, window, |this, state, event: &InputEvent, _, cx| {
            let Some(d) = this
                .sidebar
                .projects
                .edit_dialog
                .as_mut()
                .filter(|d| d.picker.open)
            else {
                return;
            };
            match event {
                InputEvent::Change => {
                    d.picker.cursor = 0;
                    d.picker.scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
                    cx.notify();
                }
                InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                    let at = d.picker.cursor;
                    if let Some(item) = this.project_folder_choices(cx).get(at) {
                        this.add_project_folder_choice(&item.path, cx);
                    }
                }
                _ => {}
            }
        });
        (
            FolderPicker {
                input,
                open: false,
                cursor: 0,
                scroll: gpui::UniformListScrollHandle::new(),
            },
            sub,
        )
    }

    fn project_folder_choices(&self, cx: &Context<Self>) -> Vec<FolderChoice> {
        let Some(d) = &self.sidebar.projects.edit_dialog else {
            return Vec::new();
        };
        let Some(live) = &self.live else {
            return Vec::new();
        };
        let Some(project) = live.project(&d.path) else {
            return Vec::new();
        };
        let query = d.picker.input.read(cx).value();
        let mut choices: Vec<_> = matching_folder_projects(&live.projects, &d.folders, &query)
            .into_iter()
            .map(|other| FolderChoice {
                path: other.path.clone(),
                name: other.name.clone(),
                suggested: false,
                git: other.has_git_repository(),
            })
            .collect();
        if query.trim().is_empty() {
            choices.extend(
                available_suggested_folders(&project.suggested_folders, &d.folders)
                    .into_iter()
                    .map(|folder| FolderChoice {
                        path: folder.path,
                        name: folder.name,
                        suggested: true,
                        git: false,
                    }),
            );
        }
        choices
    }

    fn add_project_folder_choice(&mut self, path: &str, cx: &mut Context<Self>) {
        if !self
            .sidebar
            .projects
            .edit_dialog
            .as_ref()
            .is_some_and(|d| d.picker.open && !d.saving)
            || !self
                .project_folder_choices(cx)
                .iter()
                .any(|item| item.path == path)
        {
            return;
        }
        if let Some(d) = &mut self.sidebar.projects.edit_dialog {
            d.picker.open = false;
            d.typing_path = false;
        }
        self.append_edit_project_folder(path, cx);
    }

    pub(super) fn render_project_add_folder_menu(
        &self,
        dialog: &EditProjectDialogState,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let open = dialog.picker.open;
        let mut trigger = div().relative().child(
            button_base(
                "edit-proj-add-top",
                t.tr("Add folder", "添加目录"),
                Some("PlusSignIcon"),
                BtnVariant::Secondary,
                BtnSize::Xs,
                t,
            )
            .when(dialog.saving, |el| el.opacity(0.45))
            .when(!dialog.saving, |el| {
                el.on_click(cx.listener(move |this, _, window, cx| {
                    if let Some(d) = &mut this.sidebar.projects.edit_dialog {
                        d.picker.open = !open;
                        d.folder_error = None;
                        if !open {
                            d.picker.cursor = 0;
                            d.picker.scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
                            d.picker.input.update(cx, |s, cx| {
                                s.set_value(String::new(), window, cx);
                                s.focus(window, cx);
                            });
                        }
                        cx.notify();
                    }
                }))
            }),
        );
        if !open {
            return trigger;
        }
        let rows = self.project_folder_choices(cx);
        let count = rows.len();
        let selected = dialog.picker.cursor;
        let list_height = (count as f32 * 42.).min((height - 186.).clamp(42., 252.));
        let input = dialog.picker.input.clone();
        let mut surface = col()
            .id("edit-project-folder-popover")
            .w(px((width - 24.).clamp(185., 330.)))
            .p(px(6.))
            .gap(px(4.))
            .rounded(px(12.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .shadow(dialog_shadow(t))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                if let Some(d) = &mut this.sidebar.projects.edit_dialog {
                    d.picker.open = false;
                    cx.notify();
                }
            }))
            .capture_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                if count == 0 || input.read(cx).is_composing() {
                    return;
                }
                let Some(d) = &mut this.sidebar.projects.edit_dialog else {
                    return;
                };
                d.picker.cursor = match ev.keystroke.key.as_str() {
                    "down" => (d.picker.cursor + 1) % count,
                    "up" => (d.picker.cursor + count - 1) % count,
                    _ => return,
                };
                d.picker
                    .scroll
                    .scroll_to_item(d.picker.cursor, gpui::ScrollStrategy::Nearest);
                cx.notify();
                window.prevent_default();
                cx.stop_propagation();
            }))
            .child(
                row()
                    .w_full()
                    .px(px(7.))
                    .h(px(32.))
                    .gap(px(6.))
                    .child(icon("Search01Icon", 14., t.c("shell-muted")))
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&dialog.picker.input)
                                .id("edit-project-folder-search")
                                .aria_label(t.tr("Search projects", "搜索项目"))
                                .appearance(false)
                                .h(px(26.)),
                        ),
                    ),
            )
            .child(
                div()
                    .px(px(7.))
                    .text_size(px(11.))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("Other project folders", "其他项目文件夹")),
            );
        if rows.is_empty() {
            surface = surface.child(
                div()
                    .p(px(8.))
                    .text_size(px(12.))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("No matching projects", "没有匹配的项目")),
            );
        } else {
            surface = surface.child(
                gpui::uniform_list(
                    "edit-project-add-candidates",
                    count,
                    cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                        range
                            .map(|index| {
                                let item = &rows[index];
                                let path = item.path.clone();
                                let meta = this.sidebar.projects.meta.by_path.get(&path);
                                let image = this.sidebar.projects.meta.icon_images.get(&path);
                                let detail = if item.suggested {
                                    format!(".code-workspace · {}", compact_display_path(&path))
                                } else {
                                    compact_display_path(&path)
                                };
                                row()
                                    .id(("edit-project-folder-choice", index))
                                    .role(Role::Button)
                                    .aria_label(item.name.clone())
                                    .w_full()
                                    .h(px(42.))
                                    .px(px(8.))
                                    .gap(px(8.))
                                    .rounded(px(7.))
                                    .cursor_pointer()
                                    .when(index == selected, |el| el.bg(t.c("bg-selected")))
                                    .hover(|el| el.bg(t.c("bg-hover")))
                                    .child(render_project_icon_mark(
                                        meta.and_then(|m| m.icon.as_ref()),
                                        image,
                                        item.git,
                                        17.,
                                        t.c("project-folder-body"),
                                        t,
                                    ))
                                    .child(
                                        col()
                                            .min_w_0()
                                            .flex_1()
                                            .gap(px(1.))
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(12.5))
                                                    .text_color(t.c("shell-ink"))
                                                    .child(item.name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(11.))
                                                    .text_color(t.c("shell-muted"))
                                                    .child(detail),
                                            ),
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.add_project_folder_choice(&path, cx)
                                    }))
                            })
                            .collect()
                    }),
                )
                .track_scroll(&dialog.picker.scroll)
                .w_full()
                .h(px(list_height)),
            );
        }
        surface = surface.child(div().h(px(1.)).bg(t.c("border-subtle")));
        for (browse, mark, label) in [
            (
                true,
                "FolderAddIcon",
                t.tr("Choose a folder…", "选择文件夹…"),
            ),
            (false, "PencilEdit02Icon", t.tr("Enter path…", "输入路径…")),
        ] {
            if browse && self.is_remote_workspace() {
                continue;
            }
            surface = surface.child(
                row()
                    .id(("edit-project-add-method", browse as usize))
                    .role(Role::Button)
                    .aria_label(label)
                    .focusable()
                    .tab_stop(true)
                    .w_full()
                    .h(px(30.))
                    .gap(px(8.))
                    .px(px(8.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_size(px(12.5))
                    .text_color(t.c("shell-ink"))
                    .hover(|el| el.bg(t.c("bg-hover")))
                    .child(icon(mark, 14., t.c("shell-muted")))
                    .child(label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(d) = &mut this.sidebar.projects.edit_dialog {
                            d.picker.open = false;
                            if !browse {
                                d.typing_path = true;
                                d.path_input.update(cx, |s, cx| s.focus(window, cx));
                            }
                        }
                        if browse {
                            this.pick_edit_project_folder(window, cx);
                        }
                        cx.notify();
                    })),
            );
        }
        trigger = trigger.child(
            div().absolute().top_0().right_0().child(
                gpui::deferred(
                    gpui::anchored()
                        .anchor(gpui::Anchor::BottomRight)
                        .offset(gpui::point(px(0.), px(-6.)))
                        .snap_to_window_with_margin(px(8.))
                        .child(surface),
                )
                .with_priority(130),
            ),
        );
        trigger
    }
}
