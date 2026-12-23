//! GPUI Find bar and Workbench shortcut integration for the Files pane's rendered
//! Markdown preview (`Mod+F`), aligned with upstream `markdown-find-bar.tsx`.
use super::super::{DocViewMode, is_markdown_path};
use crate::{
    Page, Pane, Workbench,
    files_live::{
        Document, MAX_MARKDOWN_FIND_MATCHES, MarkdownPreviewFindGate,
        can_trigger_markdown_preview_find, clamp_markdown_match, find_markdown_matches,
        step_markdown_match,
    },
    keys::{FocusContext, is_ime_preedit, matches_binding},
    ui::{Theme, col, icon, row},
};
use gpui::{
    AnyElement, Context, Div, Entity, Focusable as _, FontWeight, HighlightStyle, KeyDownEvent,
    MouseButton, Role, StyledText, Window, div, prelude::*, px,
};
use gpui_component::input::{Input, InputEvent, InputState};

fn active_markdown_doc_content(
    this: &Workbench,
    index: usize,
    path: &str,
    cx: &Context<Workbench>,
) -> Option<String> {
    let ws = this.live_files.projects.get(&index)?;
    let Document::Text(text) = ws.documents.get(path)? else {
        return None;
    };
    if text.size > 64 * 1024 {
        return None;
    }
    Some(if text.dirty {
        text.editor.read(cx).value().to_string()
    } else {
        text.baseline.to_string()
    })
}

impl Workbench {
    /// Returns `(project_index, tab_path)` when the right-side Files pane is
    /// visibly rendering a Markdown preview (not Edit mode or a plugin preview).
    pub(crate) fn active_files_markdown_preview(&self) -> Option<(usize, String)> {
        if self.page != Page::Chat || self.pane != Some(Pane::Files) {
            return None;
        }
        let index = self.file_project_index()?;
        let ui = self.panes.files.per_project.get(index)?;
        let active = ui.active_tab.and_then(|i| ui.tabs.get(i))?;
        if active.view_mode != DocViewMode::Preview {
            return None;
        }
        let ws = self.live_files.projects.get(&index)?;
        let doc = ws.documents.get(&active.path);
        let Some(Document::Text(text)) = doc else {
            return None;
        };
        if text.size > 64 * 1024 {
            return None;
        }
        let project_root = self
            .panes
            .projects
            .get(index)
            .map(|p| p.key.as_str())
            .unwrap_or_default();
        let parsed = crate::files_live::parse_root_file_tab_id(project_root, &active.path);
        if !is_markdown_path(parsed.path) {
            return None;
        }
        let is_agent_tab = ws.agent_tabs.contains(&active.path);
        let ext_key = crate::files_live::preview_extension_key(parsed.path);
        let preview_entries = crate::files_live::match_file_preview_entries(
            self.plugin_slots("file.preview"),
            parsed.path,
            is_agent_tab,
            true,
        );
        let chosen_preview_key = self
            .live_files
            .plugin_slots
            .preview_choices
            .get(&ext_key)
            .map(String::as_str);
        if crate::files_live::resolve_file_preview_choice(
            &preview_entries,
            chosen_preview_key,
            false,
        )
        .is_some()
        {
            return None;
        }
        Some((index, active.path.clone()))
    }

    pub(crate) fn files_markdown_find_input_focused(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> bool {
        let Some((index, _)) = self.active_files_markdown_preview() else {
            return false;
        };
        self.live_files
            .projects
            .get(&index)
            .and_then(|ws| {
                ws.markdown_find
                    .open
                    .then_some(ws.markdown_find.input.as_ref())
            })
            .flatten()
            .is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window))
    }

    pub(crate) fn can_trigger_files_markdown_find(
        &self,
        focus: FocusContext,
        window: &Window,
        cx: &Context<Self>,
    ) -> bool {
        let has_reader = self.active_files_markdown_preview().is_some();
        let in_files_panel = self.files_markdown_find_input_focused(window, cx)
            || (self.pane == Some(Pane::Files)
                && self
                    .tab_strip
                    .focus
                    .as_ref()
                    .is_some_and(|handle| handle.contains_focused(window, cx)));
        let used_files_pane = self.pane == Some(Pane::Files)
            && (self.tab_strip.used || self.panel_covers_chat(window));
        can_trigger_markdown_preview_find(MarkdownPreviewFindGate {
            shift_key: false,
            in_code_editor: focus.in_code_editor,
            in_terminal: focus.in_terminal,
            settings_open: self.overlay == Some(crate::actions::Overlay::Settings),
            layer_open: self.overlay.is_some() || self.has_blocking_non_overlay_popup(),
            in_files_panel,
            used_files_pane,
            has_visible_markdown_reader: has_reader,
        })
    }

    fn ensure_files_markdown_find_input(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let placeholder = self.theme.tr("Find in file…", "在文件中查找…").to_owned();
        let zh = self.theme.zh;
        let existing = self
            .live_files
            .projects
            .get(&index)
            .and_then(|ws| ws.markdown_find.input.clone());
        if let Some(input) = existing {
            let needs_placeholder = self
                .live_files
                .projects
                .get(&index)
                .is_some_and(|ws| ws.markdown_find.last_zh != Some(zh));
            if needs_placeholder {
                input.update(cx, |state, cx| {
                    state.set_placeholder(placeholder, window, cx);
                });
                if let Some(ws) = self.live_files.projects.get_mut(&index) {
                    ws.markdown_find.last_zh = Some(zh);
                }
            }
            return input;
        }
        let created = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .validate(|value, _| !value.contains('\0') && value.encode_utf16().count() <= 256)
        });
        let sub = cx.subscribe_in(
            &created,
            window,
            move |this, state, event: &InputEvent, _window, cx| match event {
                InputEvent::Change => {
                    let Some((active_ix, path)) = this.active_files_markdown_preview() else {
                        return;
                    };
                    if active_ix != index {
                        return;
                    }
                    let query = state.read(cx).value().to_string();
                    let content =
                        active_markdown_doc_content(this, index, &path, cx).unwrap_or_default();
                    if let Some(ws) = this.live_files.projects.get_mut(&index)
                        && ws.markdown_find.open
                    {
                        ws.markdown_find.sync_content(&path, &content, &query, true);
                        ws.markdown_find.scroll_active_into_view(false);
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { shift, .. } if !state.read(cx).is_composing() => {
                    this.step_files_markdown_find(if *shift { -1 } else { 1 }, cx);
                }
                _ => {}
            },
        );
        let ws = self.live_files.projects.entry(index).or_default();
        ws.markdown_find.input = Some(created.clone());
        ws.markdown_find.input_sub = Some(sub);
        ws.markdown_find.last_zh = Some(zh);
        created
    }

    /// Opens or refocuses the Files Markdown preview find bar (`Mod+F`).
    pub(crate) fn open_files_markdown_find(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((index, path)) = self.active_files_markdown_preview() else {
            return false;
        };
        let content = active_markdown_doc_content(self, index, &path, cx).unwrap_or_default();
        let input = self.ensure_files_markdown_find_input(index, window, cx);
        let was_open = self
            .live_files
            .projects
            .get(&index)
            .is_some_and(|ws| ws.markdown_find.open);
        let switched = self
            .live_files
            .projects
            .get(&index)
            .is_some_and(|ws| ws.markdown_find.path.as_deref() != Some(path.as_str()));

        input.update(cx, |state, cx| {
            state.focus(window, cx);
            state.select_all(window, cx);
        });
        let query = input.read(cx).value().to_string();

        if let Some(ws) = self.live_files.projects.get_mut(&index) {
            ws.markdown_find.open = true;
            ws.markdown_find
                .sync_content(&path, &content, &query, !was_open || switched);
            ws.markdown_find.scroll_active_into_view(!was_open);
        }
        cx.notify();
        true
    }

    pub(crate) fn close_files_markdown_find(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.file_project_index() else {
            return;
        };
        let input = self.live_files.projects.get_mut(&index).and_then(|ws| {
            if !ws.markdown_find.open {
                return None;
            }
            ws.markdown_find.close_state();
            ws.markdown_find.input.clone()
        });
        let Some(input) = input else {
            return;
        };
        input.update(cx, |state, cx| state.set_value(String::new(), window, cx));
        if let Some(handle) = self.tab_strip.focus.clone() {
            handle.focus(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn step_files_markdown_find(&mut self, direction: isize, cx: &mut Context<Self>) {
        let Some((index, path)) = self.active_files_markdown_preview() else {
            return;
        };
        let content = active_markdown_doc_content(self, index, &path, cx).unwrap_or_default();
        let query = self
            .live_files
            .projects
            .get(&index)
            .and_then(|ws| ws.markdown_find.input.as_ref())
            .map(|input| input.read(cx).value().to_string())
            .unwrap_or_default();
        if let Some(ws) = self.live_files.projects.get_mut(&index) {
            if !ws.markdown_find.open {
                return;
            }
            ws.markdown_find
                .sync_content(&path, &content, &query, false);
            ws.markdown_find.active_index = step_markdown_match(
                ws.markdown_find.active_index,
                ws.markdown_find.matches.len(),
                direction,
            );
            ws.markdown_find.scroll_active_into_view(false);
        }
        cx.notify();
    }

    pub(crate) fn handle_files_markdown_find_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((index, _)) = self.active_files_markdown_preview() else {
            return false;
        };
        let open = self
            .live_files
            .projects
            .get(&index)
            .is_some_and(|ws| ws.markdown_find.open);
        if !open {
            return false;
        }
        if self.terminal_inner_focused(window, cx)
            || self.live_files.projects.values().any(|ws| {
                ws.documents.values().any(|doc| match doc {
                    Document::Text(text) => {
                        text.editor.read(cx).focus_handle(cx).is_focused(window)
                    }
                    _ => false,
                })
            })
        {
            return false;
        }
        if let Some(input) = self
            .live_files
            .projects
            .get(&index)
            .and_then(|ws| ws.markdown_find.input.as_ref())
            && input.read(cx).is_composing()
        {
            return false;
        }
        let stroke = &event.keystroke;
        if is_ime_preedit(stroke) {
            return false;
        }

        let input_focused = self.files_markdown_find_input_focused(window, cx);
        let files_active = input_focused
            || self.tab_strip.used
            || self
                .tab_strip
                .focus
                .as_ref()
                .is_some_and(|h| h.contains_focused(window, cx))
            || self.panel_covers_chat(window);
        if !files_active {
            return false;
        }

        if matches_binding(stroke, "Esc") {
            if !event.is_held {
                self.close_files_markdown_find(window, cx);
            }
            window.prevent_default();
            cx.stop_propagation();
            return true;
        }
        if matches_binding(stroke, "Mod+F") {
            if !event.is_held {
                self.open_files_markdown_find(window, cx);
            }
            window.prevent_default();
            cx.stop_propagation();
            return true;
        }
        if matches_binding(stroke, "Mod+G") || matches_binding(stroke, "F3") {
            self.step_files_markdown_find(1, cx);
            window.prevent_default();
            cx.stop_propagation();
            return true;
        }
        if matches_binding(stroke, "Mod+Shift+G") || matches_binding(stroke, "Shift+F3") {
            self.step_files_markdown_find(-1, cx);
            window.prevent_default();
            cx.stop_propagation();
            return true;
        }
        if input_focused && stroke.key.as_str() == "enter" {
            let m = stroke.modifiers;
            if !m.control && !m.platform && !m.alt {
                self.step_files_markdown_find(if m.shift { -1 } else { 1 }, cx);
                window.prevent_default();
                cx.stop_propagation();
                return true;
            }
        }
        false
    }
}

pub(super) fn render_markdown_find_bar(
    this: &Workbench,
    index: usize,
    path: &str,
    content: &str,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    let ws = this.live_files.projects.get(&index)?;
    let find = &ws.markdown_find;
    if !find.open {
        return None;
    }
    let input = find.input.as_ref()?;
    let query = input.read(cx).value().to_string();

    let (matches, capped, active_idx) = if find.path.as_deref() == Some(path) && find.query == query
    {
        (
            find.matches.clone(),
            find.capped,
            clamp_markdown_match(find.active_index, find.matches.len()),
        )
    } else if query.is_empty() {
        (Vec::new(), false, None)
    } else {
        let res = find_markdown_matches(content, &query, MAX_MARKDOWN_FIND_MATCHES);
        let idx = clamp_markdown_match(find.active_index, res.matches.len());
        (res.matches, res.capped, idx)
    };

    let total = matches.len();
    let count_label = if query.is_empty() {
        String::new()
    } else if total == 0 {
        "0 / 0".to_owned()
    } else {
        let pos = active_idx.map_or(1, |i| i + 1);
        if capped {
            format!("{pos} / {total}+")
        } else {
            format!("{pos} / {total}")
        }
    };
    let has_matches = total > 0;
    let active_match = active_idx.and_then(|i| matches.get(i));

    let nav_btn =
        |id: &'static str, icon_name: &'static str, label: &'static str, enabled: bool| {
            row()
                .id(id)
                .role(Role::Button)
                .aria_label(label)
                .size(px(22.))
                .justify_center()
                .rounded(px(5.))
                .when(enabled, |d| {
                    d.cursor_pointer().hover(|s| s.bg(t.c("bg-hover")))
                })
                .when(!enabled, |d| d.opacity(0.4))
                .child(icon(icon_name, 13., t.c("text-secondary")))
        };

    let mut bar = col()
        .w_full()
        .flex_none()
        .px(px(10.))
        .py(px(6.))
        .gap(px(4.))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .bg(t.c("bg-subtle"))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            row()
                .w_full()
                .min_w_0()
                .gap(px(6.))
                .items_center()
                .child(icon("Search01Icon", 13., t.c("text-tertiary")))
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .h(px(24.))
                        .px(px(6.))
                        .rounded(px(5.))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .bg(t.c("bg-app"))
                        .child(
                            Input::new(input)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .px_0()
                                .py_0()
                                .w_full(),
                        ),
                )
                .when(!count_label.is_empty(), |r| {
                    r.child(
                        div()
                            .flex_none()
                            .text_size(px(11.5))
                            .text_color(if total == 0 {
                                t.c("danger")
                            } else {
                                t.c("text-tertiary")
                            })
                            .child(count_label),
                    )
                })
                .child(
                    nav_btn(
                        "files-md-find-prev",
                        "ArrowUp01Icon",
                        t.tr("Previous match", "上一个匹配项"),
                        has_matches,
                    )
                    .when(has_matches, |d| {
                        d.on_click(cx.listener(|this, _, _, cx| {
                            this.step_files_markdown_find(-1, cx);
                        }))
                    }),
                )
                .child(
                    nav_btn(
                        "files-md-find-next",
                        "ArrowDown01Icon",
                        t.tr("Next match", "下一个匹配项"),
                        has_matches,
                    )
                    .when(has_matches, |d| {
                        d.on_click(cx.listener(|this, _, _, cx| {
                            this.step_files_markdown_find(1, cx);
                        }))
                    }),
                )
                .child(
                    nav_btn(
                        "files-md-find-close",
                        "Cancel01Icon",
                        t.tr("Close find", "关闭查找"),
                        true,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_files_markdown_find(window, cx);
                    })),
                ),
        );

    if let Some(m) = active_match {
        let highlight = HighlightStyle {
            background_color: Some(t.c("warning-tint")),
            color: Some(t.c("shell-ink")),
            font_weight: Some(FontWeight::SEMIBOLD),
            ..Default::default()
        };
        let snippet_el: AnyElement =
            if m.match_range.start < m.match_range.end && m.match_range.end <= m.snippet.len() {
                StyledText::new(m.snippet.clone())
                    .with_highlights([(m.match_range.clone(), highlight)])
                    .into_any_element()
            } else {
                div().child(m.snippet.clone()).into_any_element()
            };
        bar = bar.child(
            row()
                .w_full()
                .min_w_0()
                .gap(px(6.))
                .items_center()
                .text_size(px(11.5))
                .text_color(t.c("text-secondary"))
                .child(
                    div()
                        .flex_none()
                        .px(px(5.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(t.c("bg-app"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .text_color(t.c("text-tertiary"))
                        .child(format!("L{}", m.line)),
                )
                .child(div().flex_1().min_w_0().truncate().child(snippet_el)),
        );
    }

    Some(bar)
}
