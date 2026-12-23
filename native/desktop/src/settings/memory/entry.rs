use super::*;
use crate::settings::select;

const ACTIONS: &str = "memory-entry-actions";

fn layer<'a>(ov: &'a MemoryOverview, scope: &MemoryScope) -> &'a MemoryLayerStatus {
    match scope {
        MemoryScope::Global => &ov.layers.global,
        MemoryScope::Project { .. } => &ov.layers.project,
    }
}

pub(super) fn writer_icon(entry: &MemoryEntry, t: Theme) -> impl IntoElement {
    let glyph = entry
        .source_agent_id
        .as_deref()
        .map(crate::usage_live::live_agent_mark)
        .unwrap_or_else(|| {
            if entry.is_plugin_source() {
                "PuzzleIcon"
            } else {
                "UserIcon"
            }
        });
    icon(glyph, 14., t.c("shell-muted"))
}

impl Workbench {
    fn memory_article(
        &self,
        scope: &MemoryScope,
        read_only: bool,
        actions: Option<Div>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let back = row()
            .id("memory-back")
            .role(gpui::Role::Button)
            .aria_label(t.setting("sections.memory"))
            .focusable()
            .tab_stop(true)
            .cursor_pointer()
            .gap(px(6.))
            .py(px(4.))
            .px(px(8.))
            .ml(px(-8.))
            .rounded(px(6.))
            .hover(|el| el.bg(t.c("shell-hover")))
            .text_size(px(t.ui - 0.5))
            .text_color(t.c("shell-muted"))
            .child(icon("ArrowLeft01Icon", 14., t.c("shell-muted")))
            .child(t.setting("sections.memory"))
            .on_click(cx.listener(|this, _, _, cx| this.back_to_live_memory_list(cx)));
        let (glyph, name) = match scope {
            MemoryScope::Global => ("UserIcon", t.setting("memory.entry.globalTag")),
            MemoryScope::Project { project } => {
                ("Folder01Icon", self.live_memory.project_name_for(project))
            }
        };
        let mut tags = row().flex_wrap().gap(px(6.)).min_w_0().child(
            row()
                .gap(px(5.))
                .h(px(24.))
                .pl(px(8.))
                .pr(px(10.))
                .rounded_full()
                .bg(t.c("bg-subtle"))
                .text_size(px(t.ui - 1.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-text"))
                .min_w_0()
                .child(icon(glyph, 13., t.c("shell-text")))
                .child(div().truncate().child(name.to_owned())),
        );
        if let Some(ov) = &self.live_memory.overview {
            let status = layer(ov, scope);
            if status.external {
                tags = tags.child(self.memory_source_pill(ov, status, "memory-entry-source", cx));
            }
        }
        if read_only {
            tags = tags.child(status_pill(
                t,
                PillTone::Neutral,
                t.setting("memory.entry.readOnly"),
            ));
        }
        col()
            .w_full()
            .min_w_0()
            .max_w(px(720.))
            .child(row().child(back))
            .child(
                row()
                    .mt(px(6.))
                    .min_h(px(32.))
                    .justify_between()
                    .flex_wrap()
                    .gap(px(12.))
                    .child(tags)
                    .when_some(actions, |el, actions| el.child(actions)),
            )
    }

    pub(super) fn render_live_memory_detail(
        &self,
        ov: &MemoryOverview,
        args: DetailViewArgs,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let DetailViewArgs {
            scope,
            entry_id,
            entry,
            loading,
            error,
        } = args;
        let Some(entry) = entry else {
            let page = self.memory_article(&scope, false, None, cx);
            if layer(ov, &scope).is_degraded() {
                return page.child(card(t, false).mt(px(14.)).child(self.degraded_memory_panel(
                    ov,
                    matches!(scope, MemoryScope::Project { .. }),
                    cx,
                )));
            }
            if loading {
                return page.child(
                    div()
                        .mt(px(14.))
                        .text_color(t.c("shell-muted"))
                        .child(t.setting("memory.loading")),
                );
            }
            if let Some(code) = error {
                let retry = secondary_btn(
                    t,
                    "memory-entry-retry",
                    t.setting("memory.retry"),
                    Some("RefreshIcon"),
                    cx,
                    move |this, _, cx| {
                        this.request_live_memory_get(scope.clone(), entry_id.clone(), cx)
                    },
                );
                return page.child(error_banner(
                    t,
                    &t.setting("memory.loadFailed")
                        .replace("{{error}}", error_label(&code, t)),
                    Some(retry.into_any_element()),
                ));
            }
            return page.child(error_banner(t, t.setting("memory.entry.gone"), None));
        };
        let status = layer(ov, &scope);
        let can_edit = status.is_ready() && status.capabilities.update && !entry.read_only;
        let can_delete = status.is_ready() && status.capabilities.delete && !entry.read_only;
        let can_move = can_delete
            && matches!(scope, MemoryScope::Project { .. })
            && ov.layers.global.is_ready()
            && ov.layers.global.capabilities.write;
        let mut actions = row().gap(px(4.)).flex_shrink_0();
        if let Some(url) = entry.external_url.clone() {
            actions = actions.child(secondary_btn(
                t,
                "memory-open-external",
                t.setting("memory.entry.openExternally"),
                Some("ArrowUpRight01Icon"),
                cx,
                move |this, window, cx| this.request_link(&url, window, cx),
            ));
        }
        if can_edit {
            let edit_scope = scope.clone();
            let edit_entry = entry.clone();
            actions = actions.child(secondary_btn(
                t,
                "memory-edit",
                t.setting("memory.entry.edit"),
                Some("Edit02Icon"),
                cx,
                move |this, window, cx| {
                    if !this.live_memory.mutation_busy() {
                        this.open_live_memory_edit(
                            edit_scope.clone(),
                            edit_entry.as_ref().clone(),
                            window,
                            cx,
                        );
                    }
                },
            ));
        }
        if can_delete {
            let open = self.settings.open_menu == Some(ACTIONS);
            let trigger = row()
                .id(ACTIONS)
                .role(gpui::Role::Button)
                .aria_label(t.setting("memory.entry.more"))
                .aria_expanded(open)
                .focusable()
                .tab_stop(true)
                .size(px(30.))
                .justify_center()
                .rounded(px(7.))
                .cursor_pointer()
                .hover(|el| el.bg(t.c("shell-hover")))
                .child(icon("MoreHorizontalIcon", 16., t.c("shell-muted")));
            let mut more = col().child(select::trigger(trigger, ACTIONS, open, cx));
            if open {
                let mut items = Vec::new();
                if can_move && let MemoryScope::Project { project } = &scope {
                    let project = project.clone();
                    let id = entry.id.clone();
                    items.push(
                        row()
                            .id("memory-entry-move")
                            .role(gpui::Role::Button)
                            .aria_label(t.setting("memory.entry.move.button"))
                            .focusable()
                            .tab_stop(true)
                            .h(px(32.))
                            .rounded(px(6.))
                            .px(px(10.))
                            .gap(px(8.))
                            .cursor_pointer()
                            .hover(|el| el.bg(t.c("shell-hover")))
                            .text_color(t.c("shell-ink"))
                            .text_size(px(t.ui))
                            .child(icon("Globe02Icon", 14., t.c("shell-muted")))
                            .child(t.setting("memory.entry.move.button"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.settings.open_menu = None;
                                this.settings.select_anchor.restore_focus(window, cx);
                                this.confirm_move_live_memory_to_global(
                                    project.clone(),
                                    id.clone(),
                                    cx,
                                );
                            })),
                    );
                }
                let remove_scope = scope.clone();
                let id = entry.id.clone();
                let title = entry.title.clone();
                items.push(
                    row()
                        .id("memory-entry-remove")
                        .role(gpui::Role::Button)
                        .aria_label(t.setting("memory.entry.remove.button"))
                        .focusable()
                        .tab_stop(true)
                        .h(px(32.))
                        .rounded(px(6.))
                        .px(px(10.))
                        .gap(px(8.))
                        .cursor_pointer()
                        .hover(|el| el.bg(t.c("danger-tint")))
                        .text_color(t.c("danger"))
                        .text_size(px(t.ui))
                        .child(icon("Delete02Icon", 14., t.c("danger")))
                        .child(t.setting("memory.entry.remove.button"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.settings.open_menu = None;
                            this.live_memory.mutation_error = None;
                            this.live_memory.confirm_remove =
                                Some((remove_scope.clone(), id.clone(), title.clone()));
                            let focus = cx.focus_handle();
                            this.live_memory.catalog.dialog_focus = Some(focus.clone());
                            window.on_next_frame(move |window, cx| focus.focus(window, cx));
                            cx.notify();
                        })),
                );
                more = more.child(select::menu(t, ACTIONS, items, 0, cx));
            }
            actions = actions.child(more);
        }
        let page = self.memory_article(
            &scope,
            entry.read_only || (!can_edit && !can_delete),
            Some(actions),
            cx,
        );
        let when = format_memory_timestamp(entry.updated_at, t.zh);
        let key = if entry.updated_at.saturating_sub(entry.created_at) > 60_000 {
            "memory.entry.changed"
        } else {
            "memory.entry.written"
        };
        let mut metadata = row()
            .flex_wrap()
            .min_w_0()
            .mt(px(14.))
            .gap(px(6.))
            .text_size(px(t.ui - 0.5))
            .line_height(px(18.))
            .text_color(t.c("shell-muted"))
            .child(writer_icon(&entry, t))
            .child(writer_label(self, &entry, t))
            .child(div().text_color(t.c("shell-faint")).child("·"))
            .child(t.setting(key).replace("{{when}}", &when));
        if let Some(source) = entry.source_session_id.as_deref()
            && let Some((row_id, session)) = self
                .sessions
                .iter()
                .enumerate()
                .find(|(_, s)| s.session_available() && s.live.session_key() == Some(source))
        {
            let source = source.to_owned();
            metadata = metadata
                .child(div().text_color(t.c("shell-faint")).child("·"))
                .child(
                    row()
                        .id("memory-open-session")
                        .role(gpui::Role::Button)
                        .focusable()
                        .tab_stop(true)
                        .aria_label(
                            t.setting("memory.entry.openSession")
                                .replace("{{title}}", &session.title),
                        )
                        .cursor_pointer()
                        .max_w(px(320.))
                        .min_w_0()
                        .gap(px(3.))
                        .text_color(t.c("shell-text"))
                        .hover(|el| el.underline().text_color(t.c("shell-ink")))
                        .child(div().truncate().child(session.title.clone()))
                        .child(icon("ArrowUpRight01Icon", 12., t.c("shell-muted")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if this.sessions.get(row_id).is_some_and(|s| {
                                s.session_available() && s.live.session_key() == Some(&source)
                            }) {
                                this.open_session(row_id, window, cx);
                            }
                        })),
                );
        }
        let body = if entry.body.is_empty() {
            div()
                .text_size(px(t.ui))
                .text_color(t.c("shell-muted"))
                .child(t.setting("memory.entry.noBody"))
        } else {
            crate::panes::side_markdown(&entry.body, t)
        };
        page.child(
            div()
                .mt(px(14.))
                .text_size(px(22.))
                .line_height(px(30.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("shell-strong"))
                .child(entry.title.clone()),
        )
        .when(!entry.description.is_empty(), |el| {
            el.child(
                div()
                    .mt(px(6.))
                    .text_size(px(14.))
                    .line_height(px(22.))
                    .text_color(t.c("shell-text"))
                    .child(entry.description.clone()),
            )
        })
        .child(metadata)
        .when_some(self.live_memory.mutation_error.as_deref(), |el, code| {
            el.child(error_banner(t, error_label(code, t), None))
        })
        .when_some(error.as_deref(), |el, code| {
            el.child(error_banner(t, error_label(code, t), None))
        })
        .child(
            card(t, false)
                .mt(px(20.))
                .pt(px(20.))
                .px(px(24.))
                .pb(px(22.))
                .child(body),
        )
    }

    pub(super) fn render_live_memory_editor(
        &self,
        ov: &MemoryOverview,
        scope: MemoryScope,
        entry_id: Option<String>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let status = layer(ov, &scope);
        if status.is_degraded() {
            return self.memory_article(&scope, false, None, cx).child(
                card(t, false).mt(px(14.)).child(self.degraded_memory_panel(
                    ov,
                    matches!(scope, MemoryScope::Project { .. }),
                    cx,
                )),
            );
        }
        let writable = if entry_id.is_none() {
            status.capabilities.write
        } else {
            status.capabilities.update
        };
        if !writable {
            return self.memory_article(&scope, true, None, cx).child(
                div()
                    .mt(px(14.))
                    .text_size(px(t.ui))
                    .text_color(t.c("shell-muted"))
                    .child(t.setting("memory.errors.readOnly")),
            );
        }
        let memory = &self.live_memory;
        let page = self.memory_article(&scope, false, None, cx);
        let Some(inputs) = &memory.inputs else {
            return page;
        };
        let ready = memory.editor_ready();
        let field = |title: bool| {
            let size = if title { 22. } else { 14. };
            let input = if title {
                &inputs.title
            } else {
                &inputs.description
            };
            let label = t.setting(if title {
                "memory.editor.title"
            } else {
                "memory.editor.description"
            });
            row()
                .id(if title {
                    "memory-title-field"
                } else {
                    "memory-summary-field"
                })
                .role(gpui::Role::Group)
                .aria_label(label)
                .h(px(if title { 36. } else { 32. }))
                .px(px(5.))
                .mx(px(-10.))
                .mt(px(if title { 14. } else { 6. }))
                .rounded(px(8.))
                .border_1()
                .border_color(t.c("border-subtle"))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .when(title, |el| el.font_weight(FontWeight::SEMIBOLD))
                .child(
                    Input::new(input)
                        .appearance(false)
                        .bordered(false)
                        .focus_bordered(false)
                        .cleanable(false)
                        .text_size(px(size))
                        .text_color(t.c(if title { "shell-strong" } else { "shell-text" })),
                )
        };
        let body = card(t, false)
            .relative()
            .mt(px(20.))
            .pt(px(18.))
            .px(px(20.))
            .pb(px(20.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .absolute()
                    .top(px(10.))
                    .right(px(14.))
                    .text_size(px(t.ui - 2.))
                    .line_height(px(16.))
                    .text_color(t.c("shell-faint"))
                    .child(t.setting("memory.editor.markdown")),
            )
            .child(
                div()
                    .font(self.settings.code_font())
                    .line_height(px((self.settings.code_px() + 0.5) * 1.75))
                    .child(
                        Textarea::new(&inputs.body)
                            .appearance(false)
                            .bordered(false)
                            .h(px(242.))
                            .text_size(px(self.settings.code_px() + 0.5))
                            .text_color(t.c("shell-ink")),
                    ),
            );
        let hint = t.setting("memory.editor.keys").replace(
            "{{mod}}",
            if cfg!(target_os = "macos") {
                "⌘"
            } else {
                "Ctrl+"
            },
        );
        let save = primary_btn(
            t,
            "memory-save",
            t.setting(if entry_id.is_none() {
                "memory.add"
            } else {
                "memory.editor.save"
            }),
            None,
            cx,
            |this, _, cx| this.save_live_memory_editor(cx),
        )
        .when(!ready, |el| el.opacity(0.45).cursor_default());
        let actions = row()
            .flex_wrap()
            .mt(px(4.))
            .pt(px(14.))
            .pb(px(6.))
            .gap(px(8.))
            .justify_end()
            .child(
                div()
                    .flex_1()
                    .min_w(px(128.))
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-faint"))
                    .child(hint),
            )
            .child(ghost_btn(
                t,
                "memory-cancel",
                t.tr("Cancel", "取消"),
                cx,
                |this, _, cx| this.cancel_memory_editor(cx),
            ))
            .child(save);
        let form = col()
            .w_full()
            .id("memory-form")
            .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                let save_key = key.key == "enter" || key.key.eq_ignore_ascii_case("s");
                if save_key
                    && (key.modifiers.control || key.modifiers.platform)
                    && !key.modifiers.alt
                    && !key.modifiers.shift
                    && !crate::keys::is_ime_preedit(key)
                    && !this.live_memory.inputs.as_ref().is_some_and(|inputs| {
                        inputs.body.read(cx).is_composing()
                            || inputs.title.read(cx).is_composing()
                            || inputs.description.read(cx).is_composing()
                    })
                {
                    window.prevent_default();
                    cx.stop_propagation();
                    this.save_live_memory_editor(cx);
                }
            }))
            .child(field(true))
            .child(field(false))
            .child(body)
            .when_some(memory.editor_validation, |el, err| {
                el.child(error_banner(t, err.label(t), None))
            })
            .when_some(memory.mutation_error.as_deref(), |el, code| {
                el.child(error_banner(t, error_label(code, t), None))
            })
            .child(actions);
        page.child(form)
    }

    pub(super) fn memory_delete_overlay(&self, width: f32, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let memory = &self.live_memory;
        let Some((scope, id, title)) = memory.confirm_remove.clone() else {
            return div();
        };
        let MemoryView::Detail { entry: Some(_), .. } = &memory.view else {
            return div();
        };
        let label = t
            .setting("memory.entry.remove.title")
            .replace("{{title}}", &title);
        let dialog = col()
            .id("memory-delete-dialog")
            .role(gpui::Role::Dialog)
            .aria_label(label.clone())
            .when_some(memory.catalog.dialog_focus.as_ref(), |el, focus| {
                el.track_focus(focus)
            })
            .w(px((width - 32.).clamp(240., 440.)))
            .p(px(20.))
            .gap(px(10.))
            .rounded(px(16.))
            .bg(t.c("bg-app"))
            .shadow(crate::ui::dialog_shadow(t))
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(t.ui + 3.))
                    .text_color(t.c("shell-strong"))
                    .child(label),
            )
            .child(
                div()
                    .text_size(px(t.ui))
                    .line_height(px(20.))
                    .text_color(t.c("shell-muted"))
                    .child(t.setting("memory.entry.remove.body")),
            )
            .when_some(memory.mutation_error.as_deref(), |el, code| {
                el.child(error_banner(t, error_label(code, t), None))
            })
            .child(
                row()
                    .mt(px(10.))
                    .gap(px(8.))
                    .justify_end()
                    .child(ghost_btn(
                        t,
                        "memory-delete-cancel",
                        t.tr("Cancel", "取消"),
                        cx,
                        |this, _, cx| this.dismiss_memory_delete(cx),
                    ))
                    .child(danger_btn(
                        t,
                        "memory-delete-confirm",
                        t.setting("memory.entry.remove.confirm"),
                        true,
                        cx,
                        move |this, _, cx| {
                            this.confirm_remove_live_memory(scope.clone(), id.clone(), cx)
                        },
                    )),
            );
        row()
            .absolute()
            .inset_0()
            .justify_center()
            .child(
                row()
                    .id("memory-delete-backdrop")
                    .absolute()
                    .inset_0()
                    .rounded(px(16.))
                    .bg(gpui::black().opacity(0.26))
                    .occlude()
                    .on_click(cx.listener(|this, _, _, cx| this.dismiss_memory_delete(cx))),
            )
            .child(dialog)
    }

    pub(crate) fn dismiss_memory_delete(&mut self, cx: &mut Context<Self>) {
        if !self.live_memory.mutation_busy() {
            self.live_memory.confirm_remove = None;
            self.live_memory.catalog.dialog_focus = None;
            self.live_memory.mutation_error = None;
            cx.notify();
        }
    }
}
