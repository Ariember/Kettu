//! Blocked apps are edited on the selected computer. Only the local picker sees paths.
use super::{
    SectionId, SubPage,
    controls::{
        card, first_group_head, nav_row, primary_btn_small, row_label, secondary_btn, setting_row,
        subpage_header,
    },
    host_os_mark,
};
use crate::{
    Workbench,
    actions::Overlay,
    ui::{Theme, col, icon, row},
};
use gpui::{
    Context, Div, Entity, PathPromptOptions, Stateful, Subscription, Window, div, prelude::*, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use serde_json::json;

pub(super) const KEY: &str = "computer-use.blocked-apps";
const ROW: &str = "perm-cua-blocked-apps";

pub(super) struct Entry {
    pub id: String,
    pub name: String,
    pub token: String,
}

pub(super) struct View {
    pub entries: Vec<Entry>,
    pub pending: bool,
    pub failed: bool,
    pub supported: bool,
}

impl View {
    fn contains(&self, id: &str) -> bool {
        self.entries.iter().any(|e| e.id.to_lowercase() == id)
    }

    fn editable(&self) -> bool {
        self.supported && !self.pending && !self.failed
    }
}

pub(super) struct Editor {
    pub(super) id: Entity<InputState>,
    pub(super) name: Entity<InputState>,
    _listeners: Vec<Subscription>,
    host: Option<String>,
    submitted: Option<String>,
    picking: bool,
}

fn executable_name(path: &std::path::Path) -> Option<(String, String)> {
    let file = path.file_name()?.to_str()?;
    if !path.extension()?.to_str()?.eq_ignore_ascii_case("exe") {
        return None;
    }
    Some((file.to_lowercase(), path.file_stem()?.to_str()?.to_owned()))
}

fn input(t: Theme, field: &Entity<InputState>, disabled: bool) -> Div {
    row()
        .min_w(px(126.))
        .flex_1()
        .h(px(32.))
        .px(px(9.))
        .rounded(px(8.))
        .bg(t.c("shell-card"))
        .border(px(0.5))
        .border_color(t.c("shell-line-strong"))
        .child(
            Input::new(field)
                .disabled(disabled)
                .appearance(false)
                .bordered(false)
                .focus_bordered(false)
                .px_0()
                .py_0()
                .w_full()
                .text_size(px(t.ui))
                .text_color(t.c("shell-ink")),
        )
}

impl Workbench {
    pub(crate) fn blocked_apps_link(
        &self,
        count: usize,
        first: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let state = self.settings.row_state();
        let title = t.setting("computer.groups.blockedApps");
        let meta = if count == 0 {
            t.setting("permissions.alwaysAllow.none").to_owned()
        } else {
            count.to_string()
        };
        let link = nav_row(
            t,
            (ROW, true, state.narrow),
            Some(icon("Shield01Icon", 18., t.c("shell-muted")).into_any_element()),
            (
                title,
                Some(t.setting("computer.blockedApps.pageDescription")),
            ),
            Some(&meta),
            cx,
            |this, _, cx| {
                this.settings.subpage = Some(SubPage::BlockedApps);
                this.settings.scroll_epoch += 1;
                cx.notify();
            },
        );
        state.apply(link, ROW, t, first, title)
    }

    fn blocked_apps_view(&self) -> View {
        if let Some(scope) = &self.settings.host_scope {
            return scope.blocked_apps();
        }
        let state = &self.live_settings.preferences;
        let entries = state
            .permissions
            .iter()
            .flat_map(|s| &s.blocked_apps)
            .map(|app| Entry {
                id: app.id.clone(),
                name: app.name.clone(),
                token: app.id.clone(),
            })
            .collect();
        View {
            entries,
            pending: state.permission_request.is_some(),
            failed: state.permission_failed,
            supported: self.live.is_some()
                && !self.is_remote_workspace()
                && state.permissions.is_some(),
        }
    }

    fn ensure_blocked_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let t = self.theme;
        let host = self.settings.host_scope.as_ref().map(|s| s.id.clone());
        let mark = self
            .settings
            .host_scope
            .as_ref()
            .map_or_else(host_os_mark, |s| s.mark);
        let placeholder = t.setting(match mark {
            "AppleMark" => "computer.blockedApps.idPlaceholderMac",
            "LinuxMark" => "computer.blockedApps.idPlaceholderLinux",
            _ => "computer.blockedApps.idPlaceholderWin",
        });
        let name_placeholder = t.setting("computer.blockedApps.namePlaceholder");
        if let Some(editor) = &self.settings.blocked_editor
            && editor.host == host
        {
            editor.id.update(cx, |input, cx| {
                input.set_placeholder(placeholder, window, cx)
            });
            editor.name.update(cx, |input, cx| {
                input.set_placeholder(name_placeholder, window, cx)
            });
            return;
        }
        let mut make = |text: &'static str| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(text)
                    .validate(|v, _| v.encode_utf16().count() <= 512)
            })
        };
        let id = make(placeholder);
        let name = make(name_placeholder);
        let mut listeners = Vec::new();
        for field in [&id, &name] {
            listeners.push(cx.subscribe_in(
                field,
                window,
                |this, field, event: &InputEvent, _, cx| {
                    if field.read(cx).is_composing() {
                        return;
                    }
                    match event {
                        InputEvent::Change => cx.notify(),
                        InputEvent::PressEnter { .. } => this.submit_blocked_app(cx),
                        _ => {}
                    }
                },
            ));
        }
        self.settings.blocked_editor = Some(Editor {
            id,
            name,
            _listeners: listeners,
            host,
            submitted: None,
            picking: false,
        });
    }

    fn blocked_page_open(&self) -> bool {
        self.overlay == Some(Overlay::Settings)
            && self.settings.section == SectionId::Permissions
            && self.settings.subpage == Some(SubPage::BlockedApps)
            && self.settings.search_query().is_empty()
    }

    fn submit_blocked_app(&mut self, cx: &mut Context<Self>) {
        if !self.blocked_page_open() {
            return;
        }
        let Some(editor) = self.settings.blocked_editor.as_ref() else {
            return;
        };
        if editor.picking || editor.host != self.settings.host_scope.as_ref().map(|s| s.id.clone())
        {
            return;
        }
        let id = editor.id.read(cx).value().trim().to_lowercase();
        let name = editor.name.read(cx).value().trim().to_owned();
        let view = self.blocked_apps_view();
        if !view.editable() || id.is_empty() || view.contains(&id) {
            return;
        }
        if !valid_id(&id) {
            self.notice(
                self.theme.tr(
                    "Enter an application identifier, without a path.",
                    "请输入应用标识，不要包含路径。",
                ),
                cx,
            );
            return;
        }
        if let Some(editor) = &mut self.settings.blocked_editor {
            editor.submitted = Some(id.clone());
        }
        self.change_blocked_app(None, &id, &name, cx);
    }

    fn change_blocked_app(
        &mut self,
        target: Option<&str>,
        id: &str,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        if !self.blocked_page_open() || !self.blocked_apps_view().editable() {
            return;
        }
        if self.settings.host_scope.is_some() {
            self.change_scoped_block(target, id, name, cx);
        } else {
            let request = if target.is_some() {
                json!({"action":"unblockComputerApp","id":id})
            } else {
                json!({"action":"blockComputerApp","id":id,"name":name})
            };
            self.request_permission_change(request, cx);
        }
    }

    fn pick_blocked_app(&mut self, cx: &mut Context<Self>) {
        if self.settings.host_scope.is_some() || !self.blocked_apps_view().editable() {
            return;
        }
        let Some(editor) = &mut self.settings.blocked_editor else {
            return;
        };
        if editor.picking {
            return;
        }
        editor.picking = true;
        let owner = editor.id.entity_id();
        cx.notify();
        let dialog = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let result = dialog.await;
            let _ = this.update(cx, |this, cx| {
                let Some(editor) = this
                    .settings
                    .blocked_editor
                    .as_mut()
                    .filter(|e| e.id.entity_id() == owner)
                else {
                    return;
                };
                editor.picking = false;
                cx.notify();
                if !this.blocked_page_open() || this.settings.host_scope.is_some() {
                    return;
                }
                let t = this.theme;
                let (id, name) = match result {
                    Ok(Ok(None)) => return,
                    Ok(Ok(Some(paths))) if paths.len() == 1 => {
                        let Some(app) = executable_name(&paths[0]) else {
                            this.notice(
                                t.tr(
                                    "Choose a Windows executable (.exe).",
                                    "请选择 Windows 可执行文件（.exe）。",
                                ),
                                cx,
                            );
                            return;
                        };
                        app
                    }
                    _ => {
                        this.notice(t.tr("Could not choose an app.", "无法选择应用。"), cx);
                        return;
                    }
                };
                if this.blocked_apps_view().contains(&id) {
                    this.notice(t.setting("computer.blockedApps.alreadyBlocked"), cx);
                    return;
                }
                this.change_blocked_app(None, &id, &name, cx);
            });
        })
        .detach();
    }

    pub(super) fn render_blocked_apps(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let view = self.blocked_apps_view();
        let remote = self.settings.host_scope.is_some();
        self.ensure_blocked_editor(window, cx);
        let editor = self
            .settings
            .blocked_editor
            .as_mut()
            .expect("editor initialized");
        if !view.pending
            && let Some(id) = editor.submitted.take()
            && !view.failed
            && view.contains(&id)
            && editor.id.read(cx).value().trim().to_lowercase() == id
        {
            editor
                .id
                .update(cx, |field, cx| field.set_value("", window, cx));
            editor
                .name
                .update(cx, |field, cx| field.set_value("", window, cx));
        }
        let disabled = !view.editable() || editor.picking;
        let id_field = editor.id.clone();
        let name_field = editor.name.clone();
        let id = id_field.read(cx).value().trim().to_lowercase();
        let duplicate = view.contains(&id);
        let ready = !disabled && !id.is_empty() && !duplicate;
        let state = self.settings.row_state();
        let title = t.setting("computer.groups.blockedApps");
        let mut page = col().child(subpage_header(
            t,
            "back-from-blocked-apps",
            t.setting("sections.permissions"),
            title,
            t.setting("computer.blockedApps.pageDescription"),
            cx,
            |this, window, cx| {
                this.settings.blocked_editor = None;
                this.settings.subpage = None;
                this.settings.scroll_epoch += 1;
                this.settings.focus_active_nav(window, cx);
                cx.notify();
            },
        ));
        let pick = (!remote && view.supported).then(|| {
            secondary_btn(
                t,
                "blocked-app-pick",
                t.setting("computer.blockedApps.choose"),
                None,
                cx,
                move |this, _, cx| {
                    if !disabled {
                        this.pick_blocked_app(cx);
                    }
                },
            )
            .when(disabled, |el| {
                el.opacity(0.5).cursor_default().tab_stop(false)
            })
            .into_any_element()
        });
        page = page.child(first_group_head(
            t,
            title,
            Some(view.entries.len()),
            pick,
            None,
        ));
        if view.failed {
            page = page.child(
                row()
                    .gap(px(8.))
                    .child(row_label(
                        t,
                        t.setting("computer.permission.unavailableGeneric"),
                        None,
                    ))
                    .child(secondary_btn(
                        t,
                        "blocked-app-retry",
                        t.setting("projectConfig.retry"),
                        None,
                        cx,
                        |this, _, cx| {
                            this.request_permission_change(
                                json!({"action":"desktopPermissions"}),
                                cx,
                            )
                        },
                    )),
            );
        }
        let mut list = card(t, false);
        let form = view.supported || self.live.is_none();
        if form {
            let add = primary_btn_small(
                t,
                "blocked-app-add",
                t.setting("computer.blockedApps.add"),
                ready,
                cx,
                |this, _, cx| this.submit_blocked_app(cx),
            );
            let line = if state.narrow {
                col().items_start()
            } else {
                row().flex_wrap()
            };
            let controls = line
                .w_full()
                .gap(px(8.))
                .child(
                    input(t, &id_field, disabled).when(state.narrow, |el| el.flex_none().w_full()),
                )
                .child(
                    input(t, &name_field, disabled)
                        .when(state.narrow, |el| el.flex_none().w_full()),
                )
                .child(add);
            let editor = col()
                .id("blocked-app-editor")
                .gap(px(6.))
                .p(px(12.))
                .child(controls)
                .when(duplicate, |el| {
                    el.child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("danger"))
                            .child(t.setting("computer.blockedApps.alreadyBlocked")),
                    )
                });
            list = list.child(state.apply(editor, ROW, t, true, title));
        } else if !view.failed {
            let message = if remote {
                t.setting("computer.blockedApps.olderGeneric")
            } else if view.pending {
                t.tr("Loading settings…", "正在读取设置…")
            } else {
                t.setting("computer.permission.unavailableGeneric")
            };
            list = list.child(setting_row(t, ROW, state, true, message, None, div()));
        }
        if view.entries.is_empty() && form {
            list = list.child(setting_row(
                t,
                "blocked-apps-empty",
                state,
                false,
                t.setting("computer.blockedApps.none"),
                Some(t.setting("computer.blockedApps.emptyHint")),
                div(),
            ));
        }
        for (index, app) in view.entries.into_iter().enumerate() {
            let token = app.token.clone();
            let id = app.id.clone();
            let info = row()
                .flex_1()
                .min_w_0()
                .gap(px(10.))
                .child(icon("BrowserIcon", 20., t.c("shell-muted")))
                .child(row_label(t, &app.name, Some(&app.id)));
            let line = if state.narrow {
                col().items_start()
            } else {
                row().justify_between()
            };
            let line = line
                .id(("blocked-app", index))
                .gap(px(10.))
                .px(px(14.))
                .py(px(10.))
                .child(info.when(state.narrow, |el| el.w_full().flex_none()))
                .when(view.supported, |line| {
                    line.child(
                        secondary_btn(
                            t,
                            ("blocked-app-remove", index),
                            t.setting("computer.allowedApps.remove"),
                            None,
                            cx,
                            move |this, window, cx| {
                                if !disabled {
                                    this.settings.focus_active_nav(window, cx);
                                    this.change_blocked_app(Some(&token), &id, "", cx);
                                }
                            },
                        )
                        .when(disabled, |el| {
                            el.opacity(0.5).cursor_default().tab_stop(false)
                        }),
                    )
                });
            list = list.child(state.apply_item(line, ROW, t, false, &app.name, &app.token));
        }
        page.child(list).child(
            div()
                .mt(px(10.))
                .text_size(px(t.ui - 0.5))
                .line_height(px(18.))
                .text_color(t.c("shell-muted"))
                .child(t.setting("computer.blockedApps.builtinNote")),
        )
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && !id.contains(['/', '\\', ':']) && !id.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_picker_passes_only_the_executable_basename() {
        let app = executable_name(std::path::Path::new("private-folder/工作笔记.EXE"));
        assert_eq!(app, Some(("工作笔记.exe".into(), "工作笔记".into())));
        assert!(executable_name(std::path::Path::new("app.exe.lnk")).is_none());
        assert!(!valid_id(r"C:\private\app.exe"));
        assert!(valid_id("com.example.bank"));
    }
}
