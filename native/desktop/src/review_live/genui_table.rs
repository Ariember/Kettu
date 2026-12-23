use std::cmp::Ordering;
use std::collections::HashSet;

use gpui::{
    Context, Div, FontWeight, InteractiveElement as _, MouseButton, ParentElement as _, Role,
    StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _, px,
};

use crate::{
    Workbench,
    ui::{col, icon, row},
};

use super::{
    State,
    genui::{
        GenUiCard, GenUiDraft, GenUiScalar, GenUiTabScope, GenUiTable, GenUiTableColumn,
        GenUiTableRow, GenUiTableSelectable, GenUiValue,
    },
    view::{RenderOpts, note_editor},
};

pub(crate) fn table_selected_ids(table: &GenUiTable, draft: Option<&GenUiDraft>) -> Vec<String> {
    if table.selectable == GenUiTableSelectable::None {
        return Vec::new();
    }
    let Some(bind_key) = table.bind_selection.as_deref() else {
        return Vec::new();
    };
    let effective = draft
        .and_then(|d| d.values.get(bind_key))
        .or(table.value.as_ref());
    match effective {
        Some(GenUiValue::List(items)) => items.clone(),
        Some(GenUiValue::String(s)) if !s.is_empty() => vec![s.clone()],
        _ => Vec::new(),
    }
}

pub(crate) fn effective_table_value(
    table: &GenUiTable,
    draft: Option<&GenUiDraft>,
) -> Option<GenUiValue> {
    if table.selectable == GenUiTableSelectable::None {
        return None;
    }
    let bind_key = table.bind_selection.as_deref()?;
    if let Some(v) = draft.and_then(|d| d.values.get(bind_key)) {
        return Some(v.clone());
    }
    if let Some(v) = table.value.as_ref() {
        return Some(v.clone());
    }
    Some(match table.selectable {
        GenUiTableSelectable::Multi => GenUiValue::List(Vec::new()),
        _ => GenUiValue::String(String::new()),
    })
}

pub(crate) fn toggle_table_row_value(
    selectable: GenUiTableSelectable,
    current_ids: &[String],
    row_id: &str,
) -> GenUiValue {
    match selectable {
        GenUiTableSelectable::Single => {
            if current_ids.iter().any(|id| id == row_id) {
                GenUiValue::String(String::new())
            } else {
                GenUiValue::String(row_id.to_owned())
            }
        }
        GenUiTableSelectable::Multi => {
            let mut next = current_ids.to_vec();
            if let Some(pos) = next.iter().position(|id| id == row_id) {
                next.remove(pos);
            } else {
                next.push(row_id.to_owned());
            }
            GenUiValue::List(next)
        }
        GenUiTableSelectable::None | GenUiTableSelectable::Unknown => GenUiValue::Null,
    }
}

pub(crate) fn toggle_all_visible_rows(
    current_ids: &[String],
    visible_ids: &[String],
) -> Vec<String> {
    let selected_set: HashSet<&str> = current_ids.iter().map(String::as_str).collect();
    let all_selected = !visible_ids.is_empty()
        && visible_ids
            .iter()
            .all(|id| selected_set.contains(id.as_str()));
    let visible_set: HashSet<&str> = visible_ids.iter().map(String::as_str).collect();
    if all_selected {
        current_ids
            .iter()
            .filter(|id| !visible_set.contains(id.as_str()))
            .cloned()
            .collect()
    } else {
        let mut next = current_ids.to_vec();
        let mut seen: HashSet<String> = next.iter().cloned().collect();
        for id in visible_ids {
            if seen.insert(id.clone()) {
                next.push(id.clone());
            }
        }
        next
    }
}

#[cfg(test)]
pub(crate) fn format_table_answer(
    table: &GenUiTable,
    draft: Option<&GenUiDraft>,
    zh: bool,
) -> String {
    let selected = table_selected_ids(table, draft);
    if selected.is_empty() {
        return if zh { "（无）" } else { "(none)" }.to_owned();
    }
    let first_col = table.columns.first().map(|c| c.key.as_str());
    let labels: Vec<String> = selected
        .iter()
        .map(|id| {
            table
                .rows
                .iter()
                .find(|r| r.id == *id)
                .and_then(|r| first_col.and_then(|k| r.cells.get(k)))
                .map(format_scalar)
                .filter(|s| !s.is_empty() && s != "—")
                .unwrap_or_else(|| id.clone())
        })
        .collect();
    if labels.len() <= 3 {
        labels.join(", ")
    } else if zh {
        format!("{} 等 {} 项", labels[..2].join(", "), labels.len())
    } else {
        format!("{} (+{} more)", labels[..2].join(", "), labels.len() - 2)
    }
}

pub(crate) fn format_scalar(value: &GenUiScalar) -> String {
    match value {
        GenUiScalar::String(s) => {
            if s.is_empty() {
                "—".to_owned()
            } else {
                s.clone()
            }
        }
        GenUiScalar::Number(n) => n.to_string(),
        GenUiScalar::Bool(b) => {
            if *b {
                "true".to_owned()
            } else {
                "false".to_owned()
            }
        }
        GenUiScalar::Null => "—".to_owned(),
    }
}

fn scalar_matches(cell: Option<&GenUiScalar>, target: &GenUiScalar) -> bool {
    let Some(cell) = cell else {
        return matches!(target, GenUiScalar::Null);
    };
    match (cell, target) {
        (GenUiScalar::Number(a), GenUiScalar::Number(b)) => match (a.as_f64(), b.as_f64()) {
            (Some(fa), Some(fb)) => (fa - fb).abs() < 1e-12,
            _ => a == b,
        },
        _ => cell == target,
    }
}

fn cmp_natural_str(a: &str, b: &str) -> Ordering {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let (mut i, mut j) = (0usize, 0usize);
    while i < ab.len() && j < bb.len() {
        if ab[i].is_ascii_digit() && bb[j].is_ascii_digit() {
            let i0 = i;
            while i < ab.len() && ab[i].is_ascii_digit() {
                i += 1;
            }
            let j0 = j;
            while j < bb.len() && bb[j].is_ascii_digit() {
                j += 1;
            }
            let sa = a[i0..i].trim_start_matches('0');
            let sb = b[j0..j].trim_start_matches('0');
            let ord = sa
                .len()
                .cmp(&sb.len())
                .then_with(|| sa.cmp(sb))
                .then_with(|| (i - i0).cmp(&(j - j0)));
            if ord != Ordering::Equal {
                return ord;
            }
        } else {
            let ca = ab[i].to_ascii_lowercase();
            let cb = bb[j].to_ascii_lowercase();
            let ord = ca.cmp(&cb).then_with(|| ab[i].cmp(&bb[j]));
            if ord != Ordering::Equal {
                return ord;
            }
            i += 1;
            j += 1;
        }
    }
    ab.len().cmp(&bb.len())
}

fn cmp_cell(a: Option<&GenUiScalar>, b: Option<&GenUiScalar>) -> Ordering {
    match (a, b) {
        (Some(GenUiScalar::Number(na)), Some(GenUiScalar::Number(nb))) => {
            match (na.as_f64(), nb.as_f64()) {
                (Some(fa), Some(fb)) => fa.total_cmp(&fb),
                _ => cmp_natural_str(&na.to_string(), &nb.to_string()),
            }
        }
        _ => {
            let sa = a.map(format_scalar).unwrap_or_default();
            let sb = b.map(format_scalar).unwrap_or_default();
            cmp_natural_str(&sa, &sb)
        }
    }
}

pub(crate) fn filter_and_sort_rows<'a>(
    table: &'a GenUiTable,
    active_filter: Option<usize>,
    query: &str,
    sort_key: Option<&str>,
    sort_desc: bool,
) -> Vec<&'a GenUiTableRow> {
    let mut rows: Vec<&'a GenUiTableRow> = table.rows.iter().collect();

    if let Some(filter) = active_filter.and_then(|idx| table.filters.get(idx)) {
        rows.retain(|r| scalar_matches(r.cells.get(&filter.key), &filter.value));
    }

    let q = query.trim().to_lowercase();
    if !q.is_empty() {
        rows.retain(|r| {
            table.columns.iter().any(|col| {
                r.cells
                    .get(&col.key)
                    .map(format_scalar)
                    .is_some_and(|text| text.to_lowercase().contains(&q))
            })
        });
    }

    if let Some(key) = sort_key {
        rows.sort_by(|a, b| {
            let ord = cmp_cell(a.cells.get(key), b.cells.get(key));
            if sort_desc { ord.reverse() } else { ord }
        });
    }

    rows
}

fn effective_sort<'a>(
    table: &'a GenUiTable,
    view_state: Option<&'a super::GenUiTableUiState>,
) -> (Option<&'a str>, bool) {
    if let Some(vs) = view_state
        && vs.sort_initialized
    {
        return (vs.sort_key.as_deref(), vs.sort_desc);
    }
    table
        .default_sort
        .as_ref()
        .map_or((None, false), |s| (Some(s.key.as_str()), s.desc))
}

fn view_anchor_key(opts: &RenderOpts<'_>) -> String {
    opts.anchor
        .map(str::to_owned)
        .unwrap_or_else(|| format!("msg:{}", opts.msg_ix))
}

fn column_flex_basis(col: &GenUiTableColumn, total_cols: usize, narrow: bool) -> f32 {
    if narrow {
        if col.numeric { 64.0 } else { 96.0 }
    } else if total_cols <= 3 {
        if col.numeric { 88.0 } else { 128.0 }
    } else if col.numeric {
        72.0
    } else {
        104.0
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_tables(
    genui: &GenUiCard,
    digest: &str,
    state: &State,
    draft: Option<&GenUiDraft>,
    interactive: bool,
    scope: &[GenUiTabScope],
    opts: &RenderOpts<'_>,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    if !genui
        .tables
        .iter()
        .any(|tbl| tbl.tab_scope.as_slice() == scope)
    {
        return None;
    }
    let t = opts.t;
    let narrow = opts.width < 460.0;
    let mut wrapper = col().w_full().min_w_0().gap(px(10.0));
    let view_anchor = view_anchor_key(opts);

    for (t_idx, table) in genui.tables.iter().enumerate() {
        if table.tab_scope.as_slice() != scope {
            continue;
        }
        let view_state = state.genui_table_view_for(opts.session_ix, &view_anchor, &table.id);
        let active_filter = view_state.and_then(|v| v.active_filter);
        let (sort_key, sort_desc) = effective_sort(table, view_state);
        let query_text = view_state
            .and_then(|v| v.search_input.as_ref())
            .map(|input| input.read(cx).value().to_string())
            .unwrap_or_default();

        let filtered = filter_and_sort_rows(table, active_filter, &query_text, sort_key, sort_desc);
        let selected_ids = table_selected_ids(table, draft);
        let selected_set: HashSet<&str> = selected_ids.iter().map(String::as_str).collect();
        let can_select = interactive
            && table.selectable != GenUiTableSelectable::None
            && table.bind_selection.is_some();

        let base_key = ((opts.session_ix as u64) << 36)
            | ((opts.msg_ix as u64) << 18)
            | ((t_idx as u64) << 12);
        let session_ix = opts.session_ix;
        let anchor_live = opts.anchor.map(str::to_owned);
        let digest_owned = digest.to_owned();
        let table_id = table.id.clone();

        let mut box_el = col()
            .w_full()
            .min_w_0()
            .rounded(px(7.0))
            .bg(t.c("bg-code-block"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .px(px(10.0))
            .py(px(9.0))
            .gap(px(7.0));

        // Title + count / selection summary strip
        let count_text = if filtered.len() != table.rows.len() {
            if t.zh {
                format!("显示 {} / {} 行", filtered.len(), table.rows.len())
            } else {
                format!("{} / {} rows", filtered.len(), table.rows.len())
            }
        } else if t.zh {
            format!("{} 行", table.rows.len())
        } else {
            format!(
                "{} row{}",
                table.rows.len(),
                if table.rows.len() == 1 { "" } else { "s" }
            )
        };
        let sel_badge = (table.selectable != GenUiTableSelectable::None
            && table.bind_selection.is_some()
            && !selected_ids.is_empty())
        .then(|| {
            if t.zh {
                format!("已选 {} 项", selected_ids.len())
            } else {
                format!("{} selected", selected_ids.len())
            }
        });

        box_el = box_el.child(
            row()
                .w_full()
                .min_w_0()
                .justify_between()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(t.ui - 0.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("thread-ink"))
                        .child(
                            table
                                .title
                                .clone()
                                .unwrap_or_else(|| t.tr("Table", "数据表").to_owned()),
                        ),
                )
                .child(
                    row()
                        .flex_none()
                        .gap(px(6.0))
                        .items_center()
                        .when_some(sel_badge, |d, badge| {
                            d.child(
                                div()
                                    .px(px(6.0))
                                    .py(px(1.0))
                                    .rounded(px(999.0))
                                    .bg(t.c("control-on-tint"))
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("control-on"))
                                    .child(badge),
                            )
                        })
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(t.c("thread-muted"))
                                .child(count_text),
                        ),
                ),
        );

        // Toolbar: search + filter chips
        if table.searchable || !table.filters.is_empty() {
            let mut toolbar = col().w_full().min_w_0().gap(px(6.0));

            if table.searchable {
                let placeholder = table
                    .search_placeholder
                    .clone()
                    .unwrap_or_else(|| t.tr("Search rows…", "搜索表格…").to_owned());
                if let Some(input) = view_state.and_then(|v| v.search_input.as_ref()) {
                    let clear_anchor = view_anchor.clone();
                    let clear_table = table_id.clone();
                    let has_query = !query_text.is_empty();
                    toolbar = toolbar.child(
                        row()
                            .w_full()
                            .min_w_0()
                            .gap(px(6.0))
                            .items_center()
                            .child(div().flex_1().min_w_0().child(note_editor(
                                input,
                                t.tr("Search table rows", "搜索表格行"),
                                opts.focused,
                                t,
                            )))
                            .when(has_query, |d| {
                                let clear_lbl = t.tr("Clear", "清空");
                                d.child(
                                    row()
                                        .id(("rv-gt-clr", base_key))
                                        .role(Role::Button)
                                        .aria_label(clear_lbl)
                                        .h(px(26.0))
                                        .px(px(7.0))
                                        .rounded(px(6.0))
                                        .bg(t.c("bg-surface"))
                                        .border_1()
                                        .border_color(t.c("border-default"))
                                        .cursor_pointer()
                                        .text_size(px(11.0))
                                        .text_color(t.c("text-secondary"))
                                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                            window.prevent_default();
                                            cx.stop_propagation();
                                        })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.clear_genui_table_search(
                                                session_ix,
                                                clear_anchor.clone(),
                                                clear_table.clone(),
                                                window,
                                                cx,
                                            );
                                        }))
                                        .child(clear_lbl),
                                )
                            }),
                    );
                } else {
                    let open_anchor = view_anchor.clone();
                    let open_table = table_id.clone();
                    let open_ph = placeholder.clone();
                    toolbar = toolbar.child(
                        row()
                            .id(("rv-gt-src", base_key))
                            .role(Role::Button)
                            .aria_label(placeholder.clone())
                            .w_full()
                            .min_w_0()
                            .h(px(28.0))
                            .px(px(8.0))
                            .gap(px(6.0))
                            .items_center()
                            .rounded(px(6.0))
                            .bg(t.c("bg-surface"))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .cursor_pointer()
                            .hover(|s| s.border_color(t.c("border-strong")))
                            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                window.prevent_default();
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.open_genui_table_search(
                                    session_ix,
                                    open_anchor.clone(),
                                    open_table.clone(),
                                    open_ph.clone(),
                                    window,
                                    cx,
                                );
                            }))
                            .child(icon("Search01Icon", 12.5, t.c("text-tertiary")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(t.ui - 1.0))
                                    .text_color(t.c("thread-muted"))
                                    .child(placeholder),
                            ),
                    );
                }
            }

            if !table.filters.is_empty() {
                let mut chips = row().w_full().min_w_0().flex_wrap().gap(px(5.0));
                let all_active = active_filter.is_none();
                let all_anchor = view_anchor.clone();
                let all_table = table_id.clone();
                let all_lbl = t.tr("All", "全部");
                chips = chips.child(
                    row()
                        .id(("rv-gt-f-all", base_key))
                        .role(Role::Button)
                        .aria_label(all_lbl)
                        .h(px(24.0))
                        .px(px(8.0))
                        .rounded(px(999.0))
                        .bg(if all_active {
                            t.c("control-on-tint")
                        } else {
                            t.c("bg-surface")
                        })
                        .border_1()
                        .border_color(if all_active {
                            t.c("control-on")
                        } else {
                            t.c("border-default")
                        })
                        .cursor_pointer()
                        .text_size(px(11.0))
                        .font_weight(if all_active {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if all_active {
                            t.c("control-on")
                        } else {
                            t.c("text-secondary")
                        })
                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.set_genui_table_filter(
                                session_ix,
                                all_anchor.clone(),
                                all_table.clone(),
                                None,
                                cx,
                            );
                        }))
                        .child(all_lbl),
                );

                for (f_idx, f) in table.filters.iter().enumerate() {
                    let is_active = active_filter == Some(f_idx);
                    let f_anchor = view_anchor.clone();
                    let f_table = table_id.clone();
                    let next_filter = if is_active { None } else { Some(f_idx) };
                    chips = chips.child(
                        row()
                            .id(("rv-gt-flt", base_key + f_idx as u64 + 1))
                            .role(Role::Button)
                            .aria_label(f.label.clone())
                            .h(px(24.0))
                            .px(px(8.0))
                            .rounded(px(999.0))
                            .bg(if is_active {
                                t.c("control-on-tint")
                            } else {
                                t.c("bg-surface")
                            })
                            .border_1()
                            .border_color(if is_active {
                                t.c("control-on")
                            } else {
                                t.c("border-default")
                            })
                            .cursor_pointer()
                            .text_size(px(11.0))
                            .font_weight(if is_active {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if is_active {
                                t.c("control-on")
                            } else {
                                t.c("text-secondary")
                            })
                            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                window.prevent_default();
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.set_genui_table_filter(
                                    session_ix,
                                    f_anchor.clone(),
                                    f_table.clone(),
                                    next_filter,
                                    cx,
                                );
                            }))
                            .child(f.label.clone()),
                    );
                }

                toolbar = toolbar.child(chips);
            }

            box_el = box_el.child(toolbar);
        }

        // Table surface: header + rows
        let mut sheet = col()
            .w_full()
            .min_w_0()
            .rounded(px(6.0))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .overflow_hidden();

        let show_sel_col =
            table.selectable != GenUiTableSelectable::None && table.bind_selection.is_some();
        let all_visible_selected = !filtered.is_empty()
            && filtered
                .iter()
                .all(|r| selected_set.contains(r.id.as_str()));

        let mut header_row = row()
            .w_full()
            .min_w_0()
            .px(px(8.0))
            .py(px(6.0))
            .gap(px(8.0))
            .items_center()
            .bg(t.c("bg-subtle"))
            .border_b_1()
            .border_color(t.c("border-default"));

        if show_sel_col {
            if table.selectable == GenUiTableSelectable::Multi {
                let all_anchor = anchor_live.clone();
                let all_digest = digest_owned.clone();
                let all_bind = table.bind_selection.clone();
                let current_ids_clone = selected_ids.clone();
                let visible_ids: Vec<String> = filtered.iter().map(|r| r.id.clone()).collect();
                header_row = header_row.child(
                    row()
                        .id(("rv-gt-selall", base_key))
                        .role(Role::Button)
                        .aria_label(t.tr("Select all rows", "全选"))
                        .flex_none()
                        .size(px(18.0))
                        .justify_center()
                        .items_center()
                        .rounded(px(4.0))
                        .bg(if all_visible_selected {
                            t.c("control-on")
                        } else {
                            t.c("bg-surface")
                        })
                        .border_1()
                        .border_color(if all_visible_selected {
                            t.c("control-on")
                        } else {
                            t.c("border-strong")
                        })
                        .when(can_select && !visible_ids.is_empty(), |b| {
                            b.cursor_pointer()
                                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    if let (Some(a), Some(bind_key)) =
                                        (all_anchor.clone(), all_bind.clone())
                                    {
                                        let next = toggle_all_visible_rows(
                                            &current_ids_clone,
                                            &visible_ids,
                                        );
                                        this.set_genui_value(
                                            session_ix,
                                            a,
                                            all_digest.clone(),
                                            bind_key,
                                            GenUiValue::List(next),
                                            cx,
                                        );
                                    }
                                }))
                        })
                        .when(all_visible_selected, |d| {
                            d.child(icon("Tick02Icon", 11.0, t.c("primary-foreground")))
                        }),
                );
            } else {
                header_row = header_row.child(div().flex_none().w(px(18.0)));
            }
        }

        let default_sort_pair = table.default_sort.as_ref().map(|s| (s.key.clone(), s.desc));
        let col_count = table.columns.len();
        for (c_idx, col_def) in table.columns.iter().enumerate() {
            let is_sorted = sort_key == Some(col_def.key.as_str());
            let indicator = if is_sorted {
                if sort_desc { " ↓" } else { " ↑" }
            } else {
                ""
            };
            let title_text = format!("{}{}", col_def.label, indicator);
            let sort_anchor = view_anchor.clone();
            let sort_table = table_id.clone();
            let col_key = col_def.key.clone();
            let def_sort = default_sort_pair.clone();
            let min_w = column_flex_basis(col_def, col_count, narrow);

            header_row = header_row.child(
                row()
                    .id(("rv-gt-col", base_key + 64 + c_idx as u64))
                    .flex_1()
                    .min_w(px(min_w.min(64.0)))
                    .when(col_def.numeric, |d| d.justify_end())
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if is_sorted {
                        t.c("text-primary")
                    } else {
                        t.c("text-tertiary")
                    })
                    .when(col_def.sortable, |b| {
                        b.role(Role::Button)
                            .aria_label(col_def.label.clone())
                            .cursor_pointer()
                            .hover(|s| s.text_color(t.c("text-primary")))
                            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                window.prevent_default();
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle_genui_table_sort(
                                    session_ix,
                                    sort_anchor.clone(),
                                    sort_table.clone(),
                                    col_key.clone(),
                                    def_sort.clone(),
                                    cx,
                                );
                            }))
                    })
                    .child(div().min_w_0().truncate().child(title_text)),
            );
        }
        sheet = sheet.child(header_row);

        if filtered.is_empty() {
            sheet = sheet.child(
                row()
                    .w_full()
                    .justify_center()
                    .py(px(14.0))
                    .px(px(10.0))
                    .text_size(px(t.ui - 1.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("No matching rows", "无匹配数据")),
            );
        } else {
            for (r_idx, table_row) in filtered.iter().enumerate() {
                let is_selected = selected_set.contains(table_row.id.as_str());
                let row_anchor = anchor_live.clone();
                let row_digest = digest_owned.clone();
                let row_bind = table.bind_selection.clone();
                let row_id_owned = table_row.id.clone();
                let selectable = table.selectable;
                let current_ids_clone = selected_ids.clone();
                let row_aria = table
                    .columns
                    .first()
                    .and_then(|c| table_row.cells.get(&c.key))
                    .map(format_scalar)
                    .unwrap_or_else(|| table_row.id.clone());

                let mut row_el = row()
                    .id(("rv-gt-row", base_key + 128 + r_idx as u64))
                    .w_full()
                    .min_w_0()
                    .px(px(8.0))
                    .py(px(7.0))
                    .gap(px(8.0))
                    .items_center()
                    .when(r_idx + 1 < filtered.len(), |d| {
                        d.border_b_1().border_color(t.c("border-subtle"))
                    })
                    .bg(if is_selected {
                        t.c("control-on-tint")
                    } else {
                        t.c("bg-surface")
                    })
                    .when(can_select, |b| {
                        b.role(Role::Button)
                            .aria_label(row_aria)
                            .cursor_pointer()
                            .hover(|s| {
                                s.bg(if is_selected {
                                    t.c("control-on-tint")
                                } else {
                                    t.c("bg-hover")
                                })
                            })
                            .when(opts.focused, |f| {
                                f.focusable().tab_stop(true).focus_visible(|s| {
                                    s.border_1().border_color(t.c("focus-ring-color"))
                                })
                            })
                            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                window.prevent_default();
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if let (Some(a), Some(bind_key)) =
                                    (row_anchor.clone(), row_bind.clone())
                                {
                                    let next = toggle_table_row_value(
                                        selectable,
                                        &current_ids_clone,
                                        &row_id_owned,
                                    );
                                    this.set_genui_value(
                                        session_ix,
                                        a,
                                        row_digest.clone(),
                                        bind_key,
                                        next,
                                        cx,
                                    );
                                }
                            }))
                    });

                if show_sel_col {
                    let indicator_box = row()
                        .flex_none()
                        .size(px(16.0))
                        .justify_center()
                        .items_center()
                        .rounded(if table.selectable == GenUiTableSelectable::Single {
                            px(999.0)
                        } else {
                            px(4.0)
                        })
                        .bg(if is_selected {
                            t.c("control-on")
                        } else {
                            t.c("bg-surface")
                        })
                        .border_1()
                        .border_color(if is_selected {
                            t.c("control-on")
                        } else {
                            t.c("border-strong")
                        })
                        .when(is_selected, |d| {
                            if table.selectable == GenUiTableSelectable::Single {
                                d.child(
                                    div()
                                        .size(px(6.0))
                                        .rounded_full()
                                        .bg(t.c("primary-foreground")),
                                )
                            } else {
                                d.child(icon("Tick02Icon", 10.5, t.c("primary-foreground")))
                            }
                        });
                    row_el = row_el.child(indicator_box);
                }

                for col_def in &table.columns {
                    let cell_text = table_row
                        .cells
                        .get(&col_def.key)
                        .map(format_scalar)
                        .unwrap_or_else(|| "—".to_owned());
                    let min_w = column_flex_basis(col_def, col_count, narrow);
                    row_el = row_el.child(
                        div()
                            .flex_1()
                            .min_w(px(min_w.min(64.0)))
                            .truncate()
                            .when(col_def.numeric, |d| d.text_right())
                            .when(col_def.numeric || col_def.mono, |d| {
                                d.font_family(opts.code_family)
                            })
                            .text_size(px(t.ui - 1.0))
                            .font_weight(if is_selected {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if is_selected {
                                t.c("thread-ink")
                            } else {
                                t.c("text-primary")
                            })
                            .child(cell_text),
                    );
                }

                sheet = sheet.child(row_el);
            }
        }

        box_el = box_el.child(sheet);
        wrapper = wrapper.child(box_el);
    }

    Some(wrapper)
}
