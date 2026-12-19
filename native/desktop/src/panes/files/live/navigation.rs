use super::*;
use gpui::{KeyDownEvent, ScrollStrategy};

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
    skipped.extend(plan.skipped_dirty);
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
}
