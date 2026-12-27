//! Keep focus on the list while GPUI recycles rows outside the viewport.
use super::*;
use crate::files_live::{Note, Row};
use gpui::ScrollStrategy;

pub(super) const ROW_HEIGHT: f32 = 28.;

fn position(rows: &[Row], path: Option<&str>) -> Option<usize> {
    let path = path?;
    rows.iter().position(|row| row.entry.path.as_ref() == path)
}

fn selectable(row: &Row) -> bool {
    row.entry.kind != Kind::External
}

fn choose(
    ui: &mut ProjectFilesUi,
    ws: &mut Workspace,
    rows: &[Row],
    at: usize,
    toggle: bool,
    extend: bool,
) {
    let path = &rows[at].entry.path;
    let selection = &mut ws.operations.selection;
    if toggle {
        // A plain click has an implicit single selection until the first Ctrl-click.
        if selection.is_empty()
            && let Some(i) = position(rows, ui.selected_path.as_deref())
            && selectable(&rows[i])
            && ui.tree_anchor.as_deref() == Some(rows[i].entry.path.as_ref())
        {
            selection.insert(rows[i].entry.path.to_string());
        }
        if !selection.remove(path.as_ref()) {
            selection.insert(path.to_string());
        }
        ui.tree_anchor = Some(path.clone());
        ui.selected_path = if selection.contains(path.as_ref()) {
            Some(path.to_string())
        } else {
            selection.first().cloned()
        };
    } else {
        selection.clear();
        if extend {
            let anchor = position(rows, ui.tree_anchor.as_deref()).unwrap_or(at);
            ui.tree_anchor = Some(rows[anchor].entry.path.clone());
            selection.extend(
                rows[anchor.min(at)..=anchor.max(at)]
                    .iter()
                    .filter(|row| selectable(row))
                    .map(|row| row.entry.path.to_string()),
            );
        } else {
            ui.tree_anchor = Some(path.clone());
        }
        ui.selected_path = Some(path.to_string());
    }
    ws.pending_reveal = None;
    ws.hover.dismiss();
    ws.cancel_delete();
    ws.operations.direct_delete = None;
    ws.scroll.scroll_to_item(at, ScrollStrategy::Nearest);
}

fn toggle_folder(ui: &mut ProjectFilesUi, ws: &mut Workspace, row: &Row, retry: bool) {
    let path = &row.entry.path;
    ws.confirm = None;
    ws.error = None;
    ui.tree_edit = None;
    if retry && row.note == Some(Note::Retry) {
        ws.folder_errors.remove(path.as_ref());
        ws.visible = None;
    } else if !ui.expanded_folders.remove(path.as_ref()) {
        ui.expanded_folders.insert(path.to_string());
    }
}

pub(super) fn click(
    this: &mut Workbench,
    index: usize,
    at: usize,
    path: &str,
    event: &ClickEvent,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) {
        return;
    }
    let Some(ws) = this.live_files.projects.get_mut(&index) else {
        return;
    };
    let Some(visible) = ws.visible.as_ref() else {
        return;
    };
    let rows = visible.rows.clone();
    let Some(row) = rows.get(at).filter(|row| row.entry.path.as_ref() == path) else {
        return;
    };
    let ui = &mut this.panes.files.per_project[index];
    if !selectable(row) {
        ws.hover.dismiss();
        ws.operations.selection.clear();
        ui.tree_anchor = None;
        ui.selected_path = None;
        actions::inspect_link_target(this, index, row.entry.path.to_string(), cx);
        return;
    }
    if !visible.query.is_empty() {
        ws.filter_cursor = at;
    }
    if let Some(focus) = &ui.tree_focus {
        focus.focus(window, cx);
    }
    let toggle = event.modifiers().secondary(cx) || event.modifiers().control;
    let extend = event.modifiers().shift;
    choose(ui, ws, &rows, at, toggle, extend);
    if !toggle && !extend {
        if row.entry.kind == Kind::Folder {
            toggle_folder(ui, ws, row, true);
        } else {
            open(this, index, path, is_double_click(event), window, cx);
        }
    }
    cx.notify();
}

fn open(
    this: &mut Workbench,
    index: usize,
    path: &str,
    pin: bool,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    if this.open_live_file(path, pin, cx) {
        if !this.panes.files.per_project[index].rail_open {
            this.focus.focus(window, cx);
        } else if let Some(ws) = this.live_files.projects.get_mut(&index) {
            // The row is already in view. Recentring it would move the second click.
            ws.pending_reveal = None;
        }
    }
}

pub(super) fn key_down(
    this: &mut Workbench,
    index: usize,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> bool {
    let stroke = &event.keystroke;
    let all = crate::keys::matches_binding(stroke, "Mod+A");
    let mods = &stroke.modifiers;
    if !all && (mods.control || mods.platform || mods.alt) {
        return false;
    }
    let ui = &mut this.panes.files.per_project[index];
    let Some(ws) = this.live_files.projects.get_mut(&index) else {
        return false;
    };
    let Some(visible) = ws.visible.as_ref() else {
        return false;
    };
    let rows = visible.rows.clone();
    let Some(first) = rows.iter().position(selectable) else {
        return false;
    };
    let filtered = !visible.query.is_empty();
    let current = if filtered {
        Some(ws.filter_cursor).filter(|&at| at < rows.len())
    } else {
        position(&rows, ui.selected_path.as_deref())
    };
    let at = current.filter(|&i| selectable(&rows[i])).unwrap_or(first);
    let row = &rows[at];
    if all {
        choose(ui, ws, &rows, at, false, false);
        ws.operations.selection = rows
            .iter()
            .filter(|row| selectable(row))
            .map(|row| row.entry.path.to_string())
            .collect();
        return true;
    }
    let page = || {
        let state = ws.scroll.0.borrow();
        let height = state.base_handle.bounds().size.height;
        let item = state
            .last_item_size
            .map_or(px(ROW_HEIGHT * this.theme.ui_scale()), |size| {
                size.item.height
            });
        (height / item.max(px(1.))).floor().max(1.) as usize
    };
    let key = stroke.key.as_str();
    let next = match key {
        "home" => first,
        "end" => rows.iter().rposition(selectable).unwrap_or(at),
        "down" | "pagedown" => {
            let start = match current {
                Some(_) if key == "pagedown" => (at + page()).min(rows.len() - 1),
                Some(_) => at + 1,
                None => first,
            };
            // PageDown can land on an external link at the end of the tree.
            // In that case stop at the last selectable file instead of stalling.
            (start..rows.len())
                .find(|&i| selectable(&rows[i]))
                .or_else(|| (at + 1..start).rev().find(|&i| selectable(&rows[i])))
                .unwrap_or(at)
        }
        "up" | "pageup" => {
            let end = at.saturating_sub(if key == "pageup" { page() } else { 1 });
            (0..=end)
                .rev()
                .find(|&i| selectable(&rows[i]))
                .unwrap_or(at)
        }
        "left" if !row.expanded => {
            position(&rows, Some(parent_folder(&row.entry.path))).unwrap_or(at)
        }
        "right" if row.expanded && row.note != Some(Note::Retry) => {
            if rows
                .get(at + 1)
                .is_some_and(|child| child.depth > row.depth && selectable(child))
            {
                at + 1
            } else {
                at
            }
        }
        "left" | "right" | "enter" | "space" if row.entry.kind == Kind::Folder => {
            choose(ui, ws, &rows, at, false, false);
            toggle_folder(ui, ws, row, key != "left");
            return true;
        }
        "enter" | "space" if row.entry.kind == Kind::File => {
            choose(ui, ws, &rows, at, false, false);
            open(this, index, &row.entry.path, false, window, cx);
            return true;
        }
        _ => return false,
    };
    if filtered {
        ws.filter_cursor = next;
    }
    choose(ui, ws, &rows, next, false, mods.shift);
    true
}
