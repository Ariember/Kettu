use super::*;
use std::collections::HashSet;

fn numbered(t: Theme, key: &str, count: usize) -> String {
    let number = if !t.zh && count == 1 { "one" } else { "other" };
    t.setting(&format!("memory.import.{key}_{number}"))
        .replace("{{count}}", &count.to_string())
}

fn writable(layer: &MemoryLayerStatus) -> bool {
    layer.is_ready() && layer.capabilities.write
}

impl Workbench {
    pub(super) fn memory_import_notice(&self, ov: &MemoryOverview, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let catalog = &self.live_memory.catalog;
        let title = if let Some(scan) = &catalog.scan {
            if scan.count() == 0 {
                return div();
            }
            let agents = scan
                .groups
                .iter()
                .map(|g| g.agent.as_str())
                .collect::<HashSet<_>>()
                .len();
            numbered(t, "found", scan.count()).replace("{{agents}}", &numbered(t, "agents", agents))
        } else {
            numbered(t, "foundSome", ov.importable)
        };
        let open = secondary_btn(
            t,
            "memory-import-button",
            t.setting("memory.import.button"),
            None,
            cx,
            |this, window, cx| {
                let need_scan = {
                    let catalog = &mut this.live_memory.catalog;
                    catalog.import_open = true;
                    catalog.global_keys.clear();
                    let focus = cx.focus_handle();
                    catalog.dialog_focus = Some(focus.clone());
                    window.on_next_frame(move |window, cx| focus.focus(window, cx));
                    catalog.scan.is_none()
                };
                if need_scan {
                    this.scan_memory_import(cx);
                }
                cx.notify();
            },
        );
        let content = if self.settings.narrow_page {
            col()
        } else {
            row().justify_between()
        };
        let notice = content
            .id("memory-import")
            .gap(px(12.))
            .p(px(12.))
            .mt(px(12.))
            .rounded(px(10.))
            .bg(t.c("shell-accent-soft"))
            .child(
                row()
                    .gap(px(10.))
                    .flex_1()
                    .min_w_0()
                    .child(icon("Notebook01Icon", 16., t.c("shell-accent")))
                    .child(
                        col()
                            .gap(px(3.))
                            .flex_1()
                            .min_w_0()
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
                                    .child(t.setting("memory.import.hint")),
                            ),
                    ),
            )
            .child(row().child(open));
        col().child(self.settings.row_state().apply(
            notice,
            "memory-import",
            t,
            true,
            t.setting("memory.import.title"),
        ))
    }

    pub(crate) fn cycle_memory_dialog(
        &self,
        backward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(focus) = self.live_memory.catalog.dialog_focus.as_ref() else {
            return false;
        };
        if !self.live_memory.dialog_open() || !self.settings.search_text.is_empty() {
            return false;
        }
        if backward {
            window.focus_prev(cx);
        } else {
            window.focus_next(cx);
        }
        if !focus.contains_focused(window, cx) {
            focus.focus(window, cx);
            window.focus_next(cx);
        }
        true
    }

    pub(crate) fn memory_dialog_overlay(
        &self,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let memory = &self.live_memory;
        if memory.confirm_remove.is_some() {
            return self.memory_delete_overlay(width, cx);
        }
        let catalog = &memory.catalog;
        let Some(ov) = &memory.overview else {
            return div();
        };
        let busy = memory.mutation_busy();
        let mut contents = col()
            .id("memory-import-scroll")
            .min_h_0()
            .overflow_y_scroll()
            .gap(px(12.))
            .text_size(px(t.ui))
            .text_color(t.c("shell-ink"))
            .px(px(20.))
            .py(px(4.));
        let mut allowed = false;
        if let Some(scan) = &catalog.scan {
            if scan.count() == 0 {
                contents = contents.child(t.setting("memory.import.nothing"));
            } else {
                let global = writable(&ov.layers.global);
                let project = writable(&ov.layers.project);
                let selected = catalog.global_keys.len();
                allowed =
                    !busy && (selected == 0 || global) && (scan.count() == selected || project);
                contents = contents.child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .child(t.setting("memory.import.sources")),
                );
                let mut groups = card(t, false).mt_0();
                for group in &scan.groups {
                    groups = groups.child(
                        row()
                            .px(px(12.))
                            .py(px(9.))
                            .gap(px(8.))
                            .justify_between()
                            .child(
                                div().flex_1().min_w_0().truncate().child(
                                    t.setting("memory.import.source")
                                        .replace("{{agent}}", &group.agent)
                                        .replace("{{project}}", &group.project),
                                ),
                            )
                            .child(div().text_color(t.c("shell-muted")).child(numbered(
                                t,
                                "entries",
                                group.count,
                            ))),
                    );
                }
                contents = contents.child(groups);
                let target_note = |status: &MemoryLayerStatus, name: &str| -> Option<String> {
                    if !status.is_ready() {
                        let reason = t.setting(match status.state {
                            MemoryLayerState::NeedsSetup => "memory.providers.states.needsSetup",
                            MemoryLayerState::Disabled => "memory.providers.states.disabled",
                            MemoryLayerState::Missing => "memory.providers.states.missing",
                            _ => "memory.providers.states.error",
                        });
                        Some(
                            t.setting("memory.import.targetUnavailable")
                                .replace("{{provider}}", name)
                                .replace("{{state}}", reason),
                        )
                    } else if !writable(status) {
                        Some(
                            t.setting("memory.import.targetReadOnly")
                                .replace("{{provider}}", name),
                        )
                    } else {
                        None
                    }
                };
                let choices = scan
                    .groups
                    .iter()
                    .flat_map(|group| group.items.iter())
                    .collect::<Vec<_>>();
                let project_provider = ov.routing.label(&ov.layers.project.backend_id, t);
                let global_provider = ov.routing.label(&ov.layers.global.backend_id, t);
                let project_note = target_note(&ov.layers.project, &project_provider);
                let global_note = target_note(&ov.layers.global, &global_provider);
                let dot_color = |status: &MemoryLayerStatus| match status.state {
                    MemoryLayerState::Ready => t.c("success"),
                    MemoryLayerState::Disabled => t.c("shell-muted"),
                    MemoryLayerState::NeedsSetup => t.c("settings-warn-ink"),
                    _ => t.c("danger"),
                };
                contents = contents.child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .child(t.setting("memory.import.targetProviders")),
                );
                let mut targets = card(t, false).mt_0().child(
                    row()
                        .px(px(12.))
                        .py(px(9.))
                        .gap(px(8.))
                        .justify_between()
                        .child(
                            row()
                                .flex_1()
                                .min_w_0()
                                .gap(px(8.))
                                .child(icon("Folder01Icon", 14., t.c("shell-muted")))
                                .child(
                                    col()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(2.))
                                        .child(t.setting("memory.providers.perLayer.projectName"))
                                        .when_some(project_note, |el, note| {
                                            el.child(
                                                div()
                                                    .text_size(px(t.ui - 1.))
                                                    .text_color(t.c("shell-muted"))
                                                    .child(note),
                                            )
                                        }),
                                ),
                        )
                        .child(
                            row()
                                .gap(px(5.))
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("shell-muted"))
                                .child(
                                    div()
                                        .size(px(6.))
                                        .rounded_full()
                                        .bg(dot_color(&ov.layers.project)),
                                )
                                .child(project_provider),
                        ),
                );
                if !choices.is_empty() {
                    targets = targets.child(
                        row()
                            .px(px(12.))
                            .py(px(9.))
                            .gap(px(8.))
                            .justify_between()
                            .border_t(px(0.5))
                            .border_color(t.c("border-subtle"))
                            .child(
                                row()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(8.))
                                    .child(icon("UserIcon", 14., t.c("shell-muted")))
                                    .child(
                                        col()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(2.))
                                            .child(
                                                t.setting("memory.providers.perLayer.globalName"),
                                            )
                                            .when_some(global_note.clone(), |el, note| {
                                                el.child(
                                                    div()
                                                        .text_size(px(t.ui - 1.))
                                                        .text_color(t.c("shell-muted"))
                                                        .child(note),
                                                )
                                            }),
                                    ),
                            )
                            .child(
                                row()
                                    .gap(px(5.))
                                    .text_size(px(t.ui - 1.))
                                    .text_color(t.c("shell-muted"))
                                    .child(
                                        div()
                                            .size(px(6.))
                                            .rounded_full()
                                            .bg(dot_color(&ov.layers.global)),
                                    )
                                    .child(global_provider),
                            ),
                    );
                }
                contents = contents.child(targets);
                if !choices.is_empty() {
                    contents = contents.child(
                        col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(t.setting("memory.import.aboutYou")),
                            )
                            .child(
                                div()
                                    .text_size(px(t.ui - 1.))
                                    .text_color(t.c("shell-muted"))
                                    .child(global_note.unwrap_or_else(|| {
                                        t.setting("memory.import.aboutYouHint").to_owned()
                                    })),
                            ),
                    );
                    let mut choices_card = card(t, false).mt_0();
                    for item in choices {
                        let index = item.index;
                        let checked = catalog.global_keys.contains(&index);
                        choices_card = choices_card.child(
                            row()
                                .id(("memory-global-choice", index))
                                .role(gpui::Role::CheckBox)
                                .aria_label(item.title.clone())
                                .aria_toggled(checked.into())
                                .py(px(10.))
                                .px(px(12.))
                                .gap(px(10.))
                                .when(global && !busy, |el| {
                                    el.cursor_pointer()
                                        .focusable()
                                        .tab_stop(true)
                                        .hover(|el| el.bg(t.c("shell-hover")))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let keys = &mut this.live_memory.catalog.global_keys;
                                            if !keys.remove(&index) {
                                                keys.insert(index);
                                            }
                                            cx.notify();
                                        }))
                                })
                                .when(!global || busy, |el| el.opacity(0.55))
                                .child(
                                    row()
                                        .size(px(16.))
                                        .justify_center()
                                        .rounded(px(4.))
                                        .border_1()
                                        .border_color(t.c("border-default"))
                                        .when(checked, |el| {
                                            el.bg(t.c("shell-accent")).child(icon(
                                                "Tick02Icon",
                                                12.,
                                                t.c("primary-foreground"),
                                            ))
                                        }),
                                )
                                .child(
                                    col()
                                        .gap(px(2.))
                                        .flex_1()
                                        .min_w_0()
                                        .child(item.title.clone())
                                        .when(!item.description.is_empty(), |el| {
                                            el.child(
                                                div()
                                                    .text_size(px(t.ui - 1.))
                                                    .text_color(t.c("shell-muted"))
                                                    .child(item.description.clone()),
                                            )
                                        }),
                                ),
                        );
                    }
                    contents = contents.child(choices_card);
                }
            }
        } else if let Some(code) = &catalog.scan_error {
            let retry = secondary_btn(
                t,
                "memory-scan-retry",
                t.setting("memory.retry"),
                Some("RefreshIcon"),
                cx,
                |this, _, cx| this.scan_memory_import(cx),
            );
            contents = contents.child(error_banner(
                t,
                &t.setting("memory.import.scanFailed")
                    .replace("{{error}}", error_label(code, t)),
                Some(retry.into_any_element()),
            ));
        } else {
            contents = contents.child(t.setting("memory.loading"));
        }
        let cancel = ghost_btn(
            t,
            "memory-import-cancel",
            t.tr("Cancel", "取消"),
            cx,
            |this, _, cx| {
                if !this.live_memory.mutation_busy() {
                    this.live_memory.catalog.close_import();
                    cx.notify();
                }
            },
        );
        let confirm = primary_btn(
            t,
            "memory-import-confirm",
            t.setting("memory.import.import"),
            None,
            cx,
            move |this, _, cx| {
                if allowed {
                    this.import_memory_records(cx);
                }
            },
        )
        .when(!allowed, |el| el.opacity(0.45).cursor_default());
        let dialog = col()
            .id("memory-import-dialog")
            .when_some(catalog.dialog_focus.as_ref(), |el, focus| {
                el.track_focus(focus)
            })
            .role(gpui::Role::Dialog)
            .aria_label(t.setting("memory.import.title"))
            .w(px((width - 32.).clamp(240., 500.)))
            .max_h(px((height - 36.).max(220.)))
            .bg(t.c("bg-app"))
            .rounded(px(16.))
            .shadow(crate::ui::dialog_shadow(t))
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                col()
                    .gap(px(6.))
                    .px(px(20.))
                    .pt(px(18.))
                    .pb(px(12.))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(px(t.ui + 3.))
                            .text_color(t.c("shell-strong"))
                            .child(t.setting("memory.import.title")),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui))
                            .text_color(t.c("shell-muted"))
                            .child(t.setting("memory.import.body")),
                    ),
            )
            .child(contents)
            .child(
                row()
                    .justify_end()
                    .px(px(20.))
                    .py(px(16.))
                    .gap(px(8.))
                    .child(cancel)
                    .child(confirm),
            );
        row()
            .absolute()
            .inset_0()
            .justify_center()
            .child(
                row()
                    .id("memory-import-backdrop")
                    .absolute()
                    .inset_0()
                    .rounded(px(16.))
                    .bg(gpui::black().opacity(0.26))
                    .occlude()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if !this.live_memory.mutation_busy() {
                            this.live_memory.catalog.close_import();
                            cx.notify();
                        }
                    })),
            )
            .child(dialog)
    }
}
