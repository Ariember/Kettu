use super::*;
use crate::files_live::{
    FILE_HOVER_CLOSE_DELAY_MS, FILE_HOVER_OPEN_DELAY_MS, HoverEntry, HoverTarget,
    root_file_display_path, root_file_tab_id,
};
use gpui::{Div, Role, Stateful};
use std::time::Duration;

fn hover_suppressed(this: &Workbench, index: usize) -> bool {
    let ui = &this.panes.files.per_project[index];
    if ui.tree_edit.is_some() {
        return true;
    }
    this.live_files.projects.get(&index).is_some_and(|ws| {
        ws.confirm.is_some()
            || ws.operations.direct_delete.is_some()
            || ws.stage_menu_open
            || ws.preview_menu_open
            || ws.reviews.composer.is_some()
    })
}

pub(in crate::panes::files) fn schedule_hover_open(
    this: &mut Workbench,
    index: usize,
    target: HoverTarget,
    cx: &mut Context<Workbench>,
) {
    if this.file_project_index() != Some(index) || hover_suppressed(this, index) {
        return;
    }
    let generation = {
        let ws = this.live_files.projects.entry(index).or_default();
        if ws.hover.active.as_ref() == Some(&target) {
            return;
        }
        ws.hover.pending = Some(target.clone());
        ws.hover.bump_generation()
    };
    cx.spawn(async move |this, cx| {
        cx.background_executor()
            .timer(Duration::from_millis(FILE_HOVER_OPEN_DELAY_MS))
            .await;
        _ = this.update(cx, |this, cx| {
            if this.file_project_index() != Some(index) || hover_suppressed(this, index) {
                return;
            }
            let needs_fetch = {
                let Some(ws) = this.live_files.projects.get_mut(&index) else {
                    return;
                };
                if ws.hover.generation != generation || ws.hover.pending.as_ref() != Some(&target) {
                    return;
                }
                ws.hover.active = Some(target.clone());
                let key = target.cache_key();
                if ws.hover.get(&key).is_none() {
                    ws.hover.insert(key, HoverEntry::Loading);
                    true
                } else {
                    false
                }
            };
            if needs_fetch {
                actions::request_hover_preview(this, index, &target, cx);
            }
            cx.notify();
        });
    })
    .detach();
}

pub(in crate::panes::files) fn schedule_hover_close(
    this: &mut Workbench,
    index: usize,
    cx: &mut Context<Workbench>,
) {
    let generation = {
        let Some(ws) = this.live_files.projects.get_mut(&index) else {
            return;
        };
        ws.hover.pending = None;
        ws.hover.bump_generation()
    };
    cx.spawn(async move |this, cx| {
        cx.background_executor()
            .timer(Duration::from_millis(FILE_HOVER_CLOSE_DELAY_MS))
            .await;
        _ = this.update(cx, |this, cx| {
            let Some(ws) = this.live_files.projects.get_mut(&index) else {
                return;
            };
            if ws.hover.generation == generation && !ws.hover.pointer_in_card {
                ws.hover.active = None;
                cx.notify();
            }
        });
    })
    .detach();
}

pub(in crate::panes::files) fn hover_preview_overlay(
    this: &Workbench,
    index: usize,
    pane_width: f32,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Option<Stateful<Div>> {
    if hover_suppressed(this, index) {
        return None;
    }
    let ws = this.live_files.projects.get(&index)?;
    let target = ws.hover.active.as_ref()?.clone();
    let key = target.cache_key();
    let entry = ws.hover.get(&key).cloned().unwrap_or(HoverEntry::Loading);
    let primary = this
        .panes
        .projects
        .get(index)
        .map(|p| p.key.as_str())
        .unwrap_or("");
    let tab_id = match &target.root {
        Some(root) => root_file_tab_id(primary, root, &target.path),
        None => target.path.clone(),
    };
    let display = root_file_display_path(primary, &tab_id);
    let range_suffix = target.range.map(|(s, e)| {
        if e > s {
            format!(":L{s}-{e}")
        } else {
            format!(":L{s}")
        }
    });
    let card_w = (pane_width - 20.0).clamp(240.0, 420.0);
    let open_tab_id = tab_id.clone();
    let open_is_folder = target.is_folder;
    let open_root = target.root.clone();
    let open_rel = target.path.clone();
    let open_line = target.range.map(|(s, _)| s);
    let retry_target = target.clone();

    let body: AnyElement = match entry {
        HoverEntry::Loading => div()
            .px(px(10.))
            .py(px(12.))
            .text_size(px(11.5))
            .text_color(t.c("text-tertiary"))
            .child(t.tr("Loading preview…", "正在加载预览…"))
            .into_any_element(),
        HoverEntry::Text {
            slice,
            size,
            redacted,
        } => {
            if slice.empty {
                div()
                    .px(px(10.))
                    .py(px(12.))
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Empty file", "空文件"))
                    .into_any_element()
            } else {
                let mut code = col()
                    .w_full()
                    .py(px(4.))
                    .font_family(MONO_FONT)
                    .text_size(px(11.));
                if redacted {
                    code = code.child(
                        div()
                            .px(px(8.))
                            .py(px(3.))
                            .bg(t.c("warning").opacity(0.14))
                            .text_size(px(10.5))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr("Sensitive values hidden", "已隐藏敏感内容")),
                    );
                }
                if slice.truncated_before {
                    code = code.child(
                        div()
                            .px(px(8.))
                            .py(px(2.))
                            .text_size(px(10.))
                            .text_color(t.c("text-tertiary"))
                            .child(if t.zh {
                                format!("… 已省略前 {} 行", slice.start_line - 1)
                            } else {
                                format!("… {} earlier line(s) omitted", slice.start_line - 1)
                            }),
                    );
                }
                for line in slice.lines {
                    let highlighted = slice
                        .highlight
                        .is_some_and(|(s, e)| line.number >= s && line.number <= e);
                    code = code.child(
                        row()
                            .w_full()
                            .px(px(6.))
                            .py(px(1.))
                            .gap(px(8.))
                            .when(highlighted, |r| r.bg(t.c("control-on").opacity(0.14)))
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(32.))
                                    .text_right()
                                    .text_color(t.c("text-tertiary"))
                                    .child(format!("{}", line.number)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(t.c("text-primary"))
                                    .child(line.text),
                            ),
                    );
                }
                if slice.truncated_after || slice.truncated {
                    code = code.child(
                        div()
                            .px(px(8.))
                            .py(px(3.))
                            .text_size(px(10.))
                            .text_color(t.c("text-tertiary"))
                            .child(if t.zh {
                                format!(
                                    "显示第 {}-{} / {} 行 · {}",
                                    slice.start_line,
                                    slice.end_line,
                                    slice.total_lines,
                                    format_bytes(size),
                                )
                            } else {
                                format!(
                                    "Lines {}-{} of {} · {}",
                                    slice.start_line,
                                    slice.end_line,
                                    slice.total_lines,
                                    format_bytes(size),
                                )
                            }),
                    );
                }
                div()
                    .id(("live-hover-code", index))
                    .w_full()
                    .max_h(px(260.))
                    .bg(t.c("bg-code-block"))
                    .overflow_y_scrollbar()
                    .child(code)
                    .into_any_element()
            }
        }
        HoverEntry::Folder { entries, truncated } => {
            if entries.is_empty() {
                div()
                    .px(px(10.))
                    .py(px(12.))
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Empty folder", "空文件夹"))
                    .into_any_element()
            } else {
                let mut list = col().w_full().p(px(4.)).gap(px(1.));
                for (i, (child_path, is_dir)) in entries.into_iter().enumerate() {
                    let click_root = target.root.clone();
                    let click_path = child_path.clone();
                    let child_name = file_name(&child_path).to_owned();
                    list = list.child(
                        row()
                            .id(("live-hover-dir-item", i))
                            .w_full()
                            .px(px(6.))
                            .py(px(3.))
                            .gap(px(5.))
                            .rounded(px(5.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Some(ws) = this.live_files.projects.get_mut(&index) {
                                    ws.hover.dismiss();
                                }
                                if is_dir {
                                    if let Some(root) = click_root.as_deref() {
                                        let ws = this.live_files.projects.entry(index).or_default();
                                        ws.multi_root.expanded_roots.insert(root.to_owned());
                                        ws.multi_root
                                            .secondary_expanded
                                            .entry(root.to_owned())
                                            .or_default()
                                            .insert(click_path.clone());
                                    } else {
                                        let ui = &mut this.panes.files.per_project[index];
                                        ui.expanded_folders.extend(ancestor_folders(&click_path));
                                        ui.expanded_folders.insert(click_path.clone());
                                        ui.selected_path = Some(click_path.clone());
                                    }
                                    cx.notify();
                                } else {
                                    let p = this
                                        .panes
                                        .projects
                                        .get(index)
                                        .map(|pr| pr.key.as_str())
                                        .unwrap_or("");
                                    let next_tab = match click_root.as_deref() {
                                        Some(r) => root_file_tab_id(p, r, &click_path),
                                        None => click_path.clone(),
                                    };
                                    actions::open_tab_at_line(
                                        this, index, &next_tab, 1, false, window, cx,
                                    );
                                }
                            }))
                            .child(if is_dir {
                                icon("Folder01Icon", 13., t.c("text-secondary"))
                            } else {
                                file_kind_icon(&child_path, t)
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-primary"))
                                    .child(child_name),
                            ),
                    );
                }
                if truncated {
                    list = list.child(
                        div()
                            .px(px(6.))
                            .py(px(3.))
                            .text_size(px(10.5))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("More entries omitted…", "更多条目已省略…")),
                    );
                }
                div()
                    .id(("live-hover-dir", index))
                    .w_full()
                    .max_h(px(240.))
                    .overflow_y_scrollbar()
                    .child(list)
                    .into_any_element()
            }
        }
        HoverEntry::Binary { size } => div()
            .px(px(10.))
            .py(px(12.))
            .text_size(px(11.5))
            .text_color(t.c("text-secondary"))
            .child(if t.zh {
                format!("二进制文件 · {}", format_bytes(size))
            } else {
                format!("Binary file · {}", format_bytes(size))
            })
            .into_any_element(),
        HoverEntry::TooLarge { size, limit } => div()
            .px(px(10.))
            .py(px(12.))
            .text_size(px(11.5))
            .text_color(t.c("text-secondary"))
            .child(match limit {
                Some(lim) if t.zh => {
                    format!(
                        "文件过大（{} / 上限 {}）",
                        format_bytes(size),
                        format_bytes(lim)
                    )
                }
                Some(lim) => {
                    format!(
                        "File too large ({} / limit {})",
                        format_bytes(size),
                        format_bytes(lim)
                    )
                }
                None => format_bytes(size),
            })
            .into_any_element(),
        HoverEntry::Failed(err) => row()
            .w_full()
            .px(px(10.))
            .py(px(10.))
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(11.5))
                    .text_color(t.c("danger"))
                    .child(err.message(t)),
            )
            .child(
                pane_btn(
                    "live-hover-retry",
                    Some("RefreshIcon"),
                    t.tr("Retry", "重试"),
                    false,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(ws) = this.live_files.projects.get_mut(&index) {
                        ws.hover
                            .insert(retry_target.cache_key(), HoverEntry::Loading);
                    }
                    actions::request_hover_preview(this, index, &retry_target, cx);
                    cx.notify();
                })),
            )
            .into_any_element(),
    };

    Some(
        div()
            .id(("live-hover-card", index))
            .absolute()
            .left(px(10.))
            .bottom(px(10.))
            .w(px(card_w))
            .rounded(px(8.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .shadow_md()
            .overflow_hidden()
            .on_hover(cx.listener(move |this, &over, _, cx| {
                if let Some(ws) = this.live_files.projects.get_mut(&index) {
                    ws.hover.pointer_in_card = over;
                    if over {
                        ws.hover.bump_generation();
                    }
                }
                if !over {
                    schedule_hover_close(this, index, cx);
                }
            }))
            .child(
                col()
                    .w_full()
                    .child(
                        row()
                            .w_full()
                            .h(px(30.))
                            .px(px(8.))
                            .gap(px(5.))
                            .bg(t.c("bg-subtle"))
                            .border_b_1()
                            .border_color(t.c("border-subtle"))
                            .child(if target.is_folder {
                                icon("Folder01Icon", 13., t.c("text-secondary"))
                            } else {
                                file_kind_icon(&target.path, t)
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.))
                                    .text_color(t.c("text-primary"))
                                    .child(match range_suffix {
                                        Some(suf) => format!("{display}{suf}"),
                                        None => display,
                                    }),
                            )
                            .child(
                                icon_tool_btn(
                                    "live-hover-open",
                                    "ArrowUpRight01Icon",
                                    false,
                                    false,
                                    t,
                                )
                                .role(Role::Button)
                                .aria_label(t.tr("Open", "打开"))
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        if let Some(ws) = this.live_files.projects.get_mut(&index) {
                                            ws.hover.dismiss();
                                        }
                                        if open_is_folder {
                                            if let Some(root) = open_root.as_deref() {
                                                let ws = this
                                                    .live_files
                                                    .projects
                                                    .entry(index)
                                                    .or_default();
                                                ws.multi_root
                                                    .expanded_roots
                                                    .insert(root.to_owned());
                                                ws.multi_root
                                                    .secondary_expanded
                                                    .entry(root.to_owned())
                                                    .or_default()
                                                    .insert(open_rel.clone());
                                            } else {
                                                let ui = &mut this.panes.files.per_project[index];
                                                ui.expanded_folders
                                                    .extend(ancestor_folders(&open_rel));
                                                ui.expanded_folders.insert(open_rel.clone());
                                                ui.selected_path = Some(open_rel.clone());
                                            }
                                            cx.notify();
                                        } else {
                                            actions::open_tab_at_line(
                                                this,
                                                index,
                                                &open_tab_id,
                                                open_line.unwrap_or(1),
                                                true,
                                                window,
                                                cx,
                                            );
                                        }
                                    },
                                )),
                            )
                            .child(
                                icon_tool_btn("live-hover-close", "Cancel01Icon", false, false, t)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(ws) = this.live_files.projects.get_mut(&index) {
                                            ws.hover.dismiss();
                                        }
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(body),
            ),
    )
}
