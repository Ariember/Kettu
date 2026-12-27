use super::*;
impl Workbench {
    fn focused_code_editor(&self, window: &Window, cx: &gpui::App) -> Option<Entity<EditorState>> {
        self.live_files.projects.values().find_map(|ws| {
            ws.documents.values().find_map(|doc| match doc {
                Document::Text(text)
                    if text.editor.read(cx).focus_handle(cx).is_focused(window) =>
                {
                    Some(text.editor.clone())
                }
                _ => None,
            })
        })
    }

    pub(crate) fn code_editor_has_focus(&self, window: &Window, cx: &gpui::App) -> bool {
        self.focused_code_editor(window, cx).is_some()
    }

    pub(crate) fn close_focused_code_editor_search(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(editor) = self.focused_code_editor(window, cx) else {
            return false;
        };
        if !editor.read(cx).search_session().is_active() {
            return false;
        }
        editor.update(cx, |state, cx| {
            state.close_search(cx);
            state.focus(window, cx);
        });
        true
    }
}

use gpui::{Focusable as _, KeyDownEvent, ScrollStrategy};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::panes::files) enum BatchCloseKind {
    Others,
    Right,
}

#[derive(Debug, PartialEq, Eq)]
struct BatchClosePlan {
    close_indices: Vec<usize>,
    skipped_dirty: Vec<String>,
    skipped_saving: Vec<String>,
}

/// Computes which tabs can be closed safely in descending index order while never closing
/// any tab with unsaved edits or an in-flight save.
fn plan_batch_close(
    tabs: &[String],
    anchor: usize,
    kind: BatchCloseKind,
    is_dirty: impl Fn(&str) -> bool,
    is_saving: impl Fn(&str) -> bool,
) -> BatchClosePlan {
    let mut close_indices = Vec::new();
    let mut skipped_dirty = Vec::new();
    let mut skipped_saving = Vec::new();
    if anchor >= tabs.len() {
        return BatchClosePlan {
            close_indices,
            skipped_dirty,
            skipped_saving,
        };
    }
    for (idx, path) in tabs.iter().enumerate() {
        let targeted = match kind {
            BatchCloseKind::Others => idx != anchor,
            BatchCloseKind::Right => idx > anchor,
        };
        if !targeted {
            continue;
        }
        if is_saving(path) {
            skipped_saving.push(path.clone());
        } else if is_dirty(path) {
            skipped_dirty.push(path.clone());
        } else {
            close_indices.push(idx);
        }
    }
    close_indices.sort_unstable_by(|a, b| b.cmp(a));
    BatchClosePlan {
        close_indices,
        skipped_dirty,
        skipped_saving,
    }
}

fn step_filter_cursor(len: usize, current: usize, forward: bool) -> usize {
    if len == 0 {
        return 0;
    }
    let clamped = current.min(len - 1);
    if forward {
        (clamped + 1) % len
    } else {
        (clamped + len - 1) % len
    }
}

fn format_skipped_notice(skipped: &[String], zh: bool) -> String {
    let names: Vec<&str> = skipped.iter().take(2).map(|p| file_name(p)).collect();
    let count = skipped.len();
    let more = count.saturating_sub(names.len());
    if zh {
        let list = names.join("、");
        if more > 0 {
            format!("已跳过 {count} 个未保存或正在保存的文件：{list} 等")
        } else {
            format!("已跳过 {count} 个未保存或正在保存的文件：{list}")
        }
    } else {
        let list = names.join(", ");
        if more > 0 {
            format!("Skipped {count} unsaved/saving files: {list} (+{more} more)")
        } else if count == 1 {
            format!("Skipped 1 unsaved/saving file: {list}")
        } else {
            format!("Skipped {count} unsaved/saving files: {list}")
        }
    }
}

pub(in crate::panes::files) fn close_tabs_batch(
    this: &mut Workbench,
    index: usize,
    anchor: usize,
    kind: BatchCloseKind,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let tab_paths: Vec<String> = this.panes.files.per_project[index]
        .tabs
        .iter()
        .map(|tab| tab.path.clone())
        .collect();
    let plan = {
        let ws = this.live_files.projects.entry(index).or_default();
        plan_batch_close(
            &tab_paths,
            anchor,
            kind,
            |path| ws.dirty_under(path),
            |path| ws.saving(path),
        )
    };
    let closed_count = plan.close_indices.len();
    if closed_count > 0 {
        let ws = this.live_files.projects.entry(index).or_default();
        let ui = &mut this.panes.files.per_project[index];
        for idx in plan.close_indices {
            if let Some(tab) = ui.tabs.get(idx) {
                let path = tab.path.clone();
                ws.forget(&path);
                close_tab_at(ui, idx);
            }
        }
        ui.selected_path = ui.active_tab.map(|i| ui.tabs[i].path.clone());
        if ui.tabs.is_empty() {
            ui.rail_open = true;
        } else {
            this.focus.focus(window, cx);
        }
    }
    let mut skipped = plan.skipped_saving;
    let dirty_to_prompt = plan.skipped_dirty;
    if !dirty_to_prompt.is_empty() {
        let ws = this.live_files.projects.entry(index).or_default();
        if let Some(first) = ws
            .operations
            .unsaved_close
            .enqueue_batch(dirty_to_prompt.clone())
            && let Some(first_idx) = this.panes.files.per_project[index]
                .tabs
                .iter()
                .position(|t| t.path == first)
        {
            this.panes.files.per_project[index].active_tab = Some(first_idx);
            this.panes.files.per_project[index].selected_path = Some(first);
        }
    }
    skipped.extend(dirty_to_prompt);
    if !skipped.is_empty() {
        let msg = format_skipped_notice(&skipped, this.theme.zh);
        this.notice(msg, cx);
    } else if closed_count == 0 {
        let msg = this.theme.tr(
            "No other clean tabs to close.",
            "没有可关闭的其他未修改标签。",
        );
        this.notice(msg, cx);
    }
    cx.notify();
}

pub(super) fn reveal_in_tree(
    this: &mut Workbench,
    index: usize,
    path: &str,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let search_input = this.panes.files.per_project[index].search_input.clone();
    let need_clear_search = search_input
        .as_ref()
        .is_some_and(|input| !input.read(cx).value().is_empty());
    let file_placeholder = this.theme.tr(
        "Filter files, or ? for content…",
        "筛选文件名，或输入 ? 搜内容…",
    );
    if let Some(input) = search_input
        && (need_clear_search
            || this.panes.files.per_project[index].search_mode != SearchMode::File)
    {
        input.update(cx, |state, cx| {
            if need_clear_search {
                state.set_value("", window, cx);
            }
            state.set_placeholder(file_placeholder, window, cx);
        });
    }
    let is_ignored = this
        .live_files
        .projects
        .get(&index)
        .and_then(|ws| ws.tree.as_ref())
        .is_some_and(|tree| tree.is_ignored(path));
    let ui = &mut this.panes.files.per_project[index];
    ui.search_mode = SearchMode::File;
    ui.rail_open = true;
    ui.expanded_folders.extend(ancestor_folders(path));
    if is_ignored {
        ui.show_ignored = true;
    }
    ui.selected_path = Some(path.to_owned());
    let ws = this.live_files.projects.entry(index).or_default();
    ws.cancel_delete();
    ws.cancel_searches();
    ws.search.clear();
    ws.visible = None;
    ws.pending_reveal = Some(path.to_owned());
    cx.notify();
}

pub(super) fn handle_search_keydown(
    this: &mut Workbench,
    index: usize,
    input: &Entity<InputState>,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) || input.read(cx).is_composing() {
        return;
    }
    let stroke = &event.keystroke;
    if crate::keys::matches_binding(stroke, "Esc") {
        let raw = input.read(cx).value().to_string();
        let mode = this.panes.files.per_project[index].search_mode;
        if !raw.is_empty() {
            input.update(cx, |state, cx| state.set_value("", window, cx));
            let ws = this.live_files.projects.entry(index).or_default();
            ws.cancel_searches();
            ws.search.clear();
            ws.filter_cursor = 0;
            ws.filter_total = 0;
        } else if mode == SearchMode::Content {
            this.panes.files.per_project[index].search_mode = SearchMode::File;
            let pl = this.theme.tr(
                "Filter files, or ? for content…",
                "筛选文件名，或输入 ? 搜内容…",
            );
            input.update(cx, |state, cx| state.set_placeholder(pl, window, cx));
        } else {
            this.focus.focus(window, cx);
        }
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
        return;
    }
    let down = crate::keys::matches_binding(stroke, "Down");
    let up = crate::keys::matches_binding(stroke, "Up");
    if !down && !up {
        return;
    }
    let mode = this.panes.files.per_project[index].search_mode;
    match mode {
        SearchMode::File => {
            let query = input.read(cx).value().trim().to_lowercase();
            if query.is_empty() {
                return;
            }
            let show_ignored = this.panes.files.per_project[index].show_ignored;
            let Some(ws) = this.live_files.projects.get_mut(&index) else {
                return;
            };
            let len = ws
                .visible
                .as_ref()
                .filter(|v| v.query == query && v.show_ignored == show_ignored)
                .map(|v| v.rows.len())
                .unwrap_or_else(|| {
                    ws.tree.as_ref().map_or(0, |t| {
                        t.filter_ranked(&query, show_ignored, LIVE_FILTER_LIMIT)
                            .0
                            .len()
                    })
                });
            if len == 0 {
                return;
            }
            ws.filter_cursor = step_filter_cursor(len, ws.filter_cursor, down);
            ws.scroll
                .scroll_to_item(ws.filter_cursor, ScrollStrategy::Nearest);
            window.prevent_default();
            cx.stop_propagation();
            cx.notify();
        }
        SearchMode::Content => {
            let Some(ws) = this.live_files.projects.get_mut(&index) else {
                return;
            };
            if let Some((row_idx, _, _)) = ws.search.step_hit(down) {
                ws.search
                    .scroll
                    .scroll_to_item(row_idx, ScrollStrategy::Nearest);
                window.prevent_default();
                cx.stop_propagation();
                cx.notify();
            }
        }
    }
}

pub(super) fn handle_draft_keydown(
    this: &mut Workbench,
    index: usize,
    input: &Entity<InputState>,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) || input.read(cx).is_composing() {
        return;
    }
    if crate::keys::matches_binding(&event.keystroke, "Esc") {
        this.panes.files.per_project[index].tree_edit = None;
        if let Some(ws) = this.live_files.projects.get_mut(&index) {
            ws.error = None;
        }
        this.focus.focus(window, cx);
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::panes::files) enum CodeEditorSearchKey {
    Find,
    Replace,
}

/// Maps keyboard chords to embedded code editor Find (`Mod+F`) or Replace
/// (`Ctrl+H` on Windows/Linux, `Mod+Alt+F` on all platforms).
pub(in crate::panes::files) fn code_editor_search_key(
    stroke: &gpui::Keystroke,
    is_macos: bool,
) -> Option<CodeEditorSearchKey> {
    if crate::keys::matches_binding(stroke, "Mod+F") {
        return Some(CodeEditorSearchKey::Find);
    }
    if crate::keys::matches_binding(stroke, "Mod+Alt+F")
        || (!is_macos && crate::keys::matches_binding(stroke, "Mod+H"))
    {
        return Some(CodeEditorSearchKey::Replace);
    }
    None
}

/// Handles in-file Find/Replace (`Mod+F`, `Mod+H`, `Mod+Alt+F`) and `Esc` close directly against
/// `EditorState`'s built-in search & replace session.
pub(in crate::panes::files) fn handle_code_editor_search_keydown(
    editor: &Entity<EditorState>,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> bool {
    let stroke = &event.keystroke;
    if let Some(action) = code_editor_search_key(stroke, cfg!(target_os = "macos")) {
        let replace_mode = action == CodeEditorSearchKey::Replace;
        editor.update(cx, |state, cx| {
            state.open_search(replace_mode, cx);
        });
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
        return true;
    }
    if crate::keys::matches_binding(stroke, "Esc") && editor.read(cx).search_session().is_active() {
        editor.update(cx, |state, cx| {
            state.close_search(cx);
            state.focus(window, cx);
        });
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
        return true;
    }
    false
}

pub(super) fn handle_stage_keydown(
    this: &mut Workbench,
    index: usize,
    path: &str,
    preview: bool,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let stroke = &event.keystroke;
    if !preview
        && let Some(editor) = this
            .live_files
            .projects
            .get(&index)
            .and_then(|ws| ws.documents.get(path))
            .and_then(|doc| match doc {
                Document::Text(text) => Some(text.editor.clone()),
                _ => None,
            })
        && handle_code_editor_search_keydown(&editor, event, window, cx)
    {
        return;
    }
    if crate::keys::matches_binding(stroke, "Mod+S") {
        cx.stop_propagation();
        save(this, index, path, cx);
        return;
    }
    if crate::keys::matches_binding(stroke, "Mod+L")
        && let Some((owner, ws_root)) = can_reference_in_chat(this, index)
    {
        let lines = if !preview {
            this.live_files
                .projects
                .get(&index)
                .and_then(|ws| ws.documents.get(path))
                .and_then(|doc| match doc {
                    Document::Text(text) => active_editor_line_range(&text.editor, cx),
                    _ => None,
                })
        } else {
            None
        };
        if reference_in_chat(
            this,
            index,
            crate::composer::mentions::FileMentionRequest {
                session: owner,
                workspace: &ws_root,
                path,
                folder: false,
                lines,
            },
            window,
            cx,
        ) {
            window.prevent_default();
            cx.stop_propagation();
        }
        return;
    }
    let is_image = this
        .live_files
        .projects
        .get(&index)
        .is_some_and(|ws| matches!(ws.documents.get(path), Some(Document::Image(_))));
    if is_image {
        if crate::keys::matches_binding(stroke, "Mod+=")
            || crate::keys::matches_binding(stroke, "Mod++")
        {
            if let Some(ws) = this.live_files.projects.get_mut(&index) {
                if let Some(Document::Image(img)) = ws.documents.get_mut(path) {
                    img.step_zoom(true);
                }
                ws.image_viewports
                    .entry(path.to_owned())
                    .or_default()
                    .step_zoom(true);
                cx.notify();
            }
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if crate::keys::matches_binding(stroke, "Mod+-") {
            if let Some(ws) = this.live_files.projects.get_mut(&index) {
                if let Some(Document::Image(img)) = ws.documents.get_mut(path) {
                    img.step_zoom(false);
                }
                ws.image_viewports
                    .entry(path.to_owned())
                    .or_default()
                    .step_zoom(false);
                cx.notify();
            }
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if crate::keys::matches_binding(stroke, "Mod+0") {
            if let Some(ws) = this.live_files.projects.get_mut(&index) {
                if let Some(Document::Image(img)) = ws.documents.get_mut(path) {
                    img.reset_zoom();
                }
                if let Some(vp) = ws.image_viewports.get_mut(path) {
                    vp.zoom_pct = None;
                    vp.pan_x = 0.0;
                    vp.pan_y = 0.0;
                }
                cx.notify();
            }
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
    }
    if crate::keys::matches_binding(stroke, "Esc")
        && let Some(ws) = this.live_files.projects.get_mut(&index)
        && (ws.stage_menu_open
            || ws.encoding_menu_open
            || ws.preview_menu_open
            || ws.history.open
            || ws.hover.active.is_some())
    {
        ws.stage_menu_open = false;
        ws.encoding_menu_open = false;
        ws.preview_menu_open = false;
        ws.history.open = false;
        ws.hover.dismiss();
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }
}

pub(super) fn handle_rail_keydown(
    this: &mut Workbench,
    index: usize,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let ui = &this.panes.files.per_project[index];
    // Never hijack typing inside search or rename/new-entry inputs.
    if ui.tree_edit.is_some()
        || crate::keys::is_ime_preedit(&event.keystroke)
        || ui
            .search_input
            .as_ref()
            .is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window))
    {
        return;
    }
    let stroke = &event.keystroke;
    let in_tree = ui.tree_focus.as_ref().is_some_and(|f| f.is_focused(window));
    if in_tree
        && !crate::keys::matches_binding(stroke, "Esc")
        && this.live_files.projects.get(&index).is_some_and(|ws| {
            ws.context_menu.is_some()
                || ws.confirm.is_some()
                || ws.operations.direct_delete.is_some()
                || ws.operations.link_target.is_some()
        })
    {
        return;
    }
    if in_tree && tree_input::key_down(this, index, event, window, cx) {
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
        return;
    }
    if crate::keys::matches_binding(stroke, "Esc") {
        if let Some(ws) = this.live_files.projects.get_mut(&index) {
            let cut = ws
                .operations
                .batch_clipboard
                .as_ref()
                .is_some_and(|clip| clip.cut)
                || ws.clipboard.as_ref().is_some_and(|clip| clip.cut);
            if cut {
                ws.operations.batch_clipboard = None;
                ws.clipboard = None;
            }
            let had = cut
                || !ws.operations.selection.is_empty()
                || ws.operations.direct_delete.is_some()
                || ws.operations.link_target.is_some()
                || ws.hover.active.is_some();
            if had {
                ws.hover.dismiss();
            }
            ws.operations.selection.clear();
            ws.operations.direct_delete = None;
            ws.operations.link_target = None;
            ws.cancel_delete();
            if had {
                window.prevent_default();
                cx.stop_propagation();
                cx.notify();
            }
        }
        return;
    }
    let targets = actions::active_selection_paths(this, index);
    if in_tree && !targets.is_empty() {
        let relative = crate::keys::matches_binding(stroke, "Mod+Alt+Shift+C");
        if relative || crate::keys::matches_binding(stroke, "Mod+Alt+C") {
            let root = &this.panes.projects[index].key;
            let text = if relative {
                targets.join("\n")
            } else {
                targets
                    .iter()
                    .map(|path| diff_view::join_project_path(root, path))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            this.notice(this.theme.tr("Path copied", "已复制路径"), cx);
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if crate::keys::matches_binding(stroke, "Mod+Alt+R")
            && supports_local_file_actions(this, index)
        {
            reveal_in_file_manager(this, index, targets[0].clone(), cx);
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
    }
    if crate::keys::matches_binding(stroke, "Mod+C") && !targets.is_empty() {
        actions::set_batch_clipboard(this, index, targets, false, cx);
        window.prevent_default();
        cx.stop_propagation();
        return;
    }
    if crate::keys::matches_binding(stroke, "Mod+X") && !targets.is_empty() {
        actions::set_batch_clipboard(this, index, targets, true, cx);
        window.prevent_default();
        cx.stop_propagation();
        return;
    }
    if crate::keys::matches_binding(stroke, "Mod+V") {
        let target_folder = target_folder_for_selection(this, index);
        actions::paste_batch_clipboard(this, index, target_folder, cx);
        window.prevent_default();
        cx.stop_propagation();
        return;
    }
    if crate::keys::matches_binding(stroke, "F2") && targets.len() == 1 {
        view::start_rename(this, index, targets[0].clone(), window, cx);
        window.prevent_default();
        cx.stop_propagation();
        return;
    }
    if (crate::keys::matches_binding(stroke, "Delete")
        || crate::keys::matches_binding(stroke, "Mod+Backspace"))
        && !targets.is_empty()
    {
        actions::prompt_direct_delete(this, index, targets, cx);
        window.prevent_default();
        cx.stop_propagation();
    }
}

fn target_folder_for_selection(this: &Workbench, index: usize) -> String {
    let selected = this.panes.files.per_project[index]
        .selected_path
        .as_deref()
        .unwrap_or_default();
    let kind = this
        .live_files
        .projects
        .get(&index)
        .and_then(|ws| ws.tree.as_ref()?.kind(selected));
    match kind {
        Some(Kind::Folder) => selected.to_owned(),
        Some(Kind::File) => parent_folder(selected).to_owned(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_close_skips_dirty_and_saving_tabs_and_removes_clean_in_descending_order() {
        let tabs: Vec<String> = ["a.rs", "b.rs", "c.rs", "d.rs", "e.rs"]
            .into_iter()
            .map(String::from)
            .collect();
        let others = plan_batch_close(
            &tabs,
            1,
            BatchCloseKind::Others,
            |p| p == "c.rs",
            |p| p == "d.rs",
        );
        assert_eq!(others.close_indices, vec![4, 0]);
        assert_eq!(others.skipped_dirty, vec!["c.rs"]);
        assert_eq!(others.skipped_saving, vec!["d.rs"]);

        let right = plan_batch_close(
            &tabs,
            1,
            BatchCloseKind::Right,
            |p| p == "c.rs",
            |p| p == "d.rs",
        );
        assert_eq!(right.close_indices, vec![4]);
        assert_eq!(right.skipped_dirty, vec!["c.rs"]);
        assert_eq!(right.skipped_saving, vec!["d.rs"]);

        // Anchor out of bounds yields empty plan safely.
        let oob = plan_batch_close(&tabs, 99, BatchCloseKind::Others, |_| false, |_| false);
        assert!(oob.close_indices.is_empty());
    }

    #[test]
    fn filter_cursor_wraps_both_directions_and_handles_empty() {
        assert_eq!(step_filter_cursor(0, 0, true), 0);
        assert_eq!(step_filter_cursor(0, 3, false), 0);
        assert_eq!(step_filter_cursor(3, 0, true), 1);
        assert_eq!(step_filter_cursor(3, 2, true), 0);
        assert_eq!(step_filter_cursor(3, 0, false), 2);
        assert_eq!(step_filter_cursor(3, 9, true), 0);
    }

    #[test]
    fn code_editor_search_shortcuts_match_find_and_replace_per_platform() {
        let mod_key = |key: &str, alt: bool, shift: bool| gpui::Keystroke {
            key: key.into(),
            modifiers: gpui::Modifiers {
                platform: cfg!(target_os = "macos"),
                control: !cfg!(target_os = "macos"),
                alt,
                shift,
                ..Default::default()
            },
            ..Default::default()
        };

        assert_eq!(
            code_editor_search_key(&mod_key("f", false, false), false),
            Some(CodeEditorSearchKey::Find)
        );
        assert_eq!(
            code_editor_search_key(&mod_key("f", false, false), true),
            Some(CodeEditorSearchKey::Find)
        );
        assert_eq!(
            code_editor_search_key(&mod_key("h", false, false), false),
            Some(CodeEditorSearchKey::Replace)
        );
        assert_eq!(
            code_editor_search_key(&mod_key("h", false, false), true),
            None
        );
        assert_eq!(
            code_editor_search_key(&mod_key("f", true, false), true),
            Some(CodeEditorSearchKey::Replace)
        );
        assert_eq!(
            code_editor_search_key(&mod_key("f", true, false), false),
            Some(CodeEditorSearchKey::Replace)
        );
        assert_eq!(
            code_editor_search_key(&mod_key("f", false, true), false),
            None
        );
    }
}
