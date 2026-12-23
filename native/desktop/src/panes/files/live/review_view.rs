use super::*;
use crate::files_live::{
    FileReviewItem, QUOTE_LIMIT, ReviewComposer, extract_lines_text, format_file_reviews_prompt,
    line_ref, parse_root_file_tab_id,
};
use gpui::{Div, KeyDownEvent, Role};
use gpui_component::tooltip::Tooltip;

pub(super) fn ensure_review_input(
    this: &mut Workbench,
    index: usize,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Entity<InputState> {
    let ui = &mut this.panes.files.per_project[index];
    if let Some(input) = &ui.review_input {
        return input.clone();
    }
    let placeholder = this.theme.tr(
        "Add a review note for these lines…",
        "为选中代码行添加评审批注…",
    );
    let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
    ui.review_input = Some(input.clone());
    input
}

pub(super) struct ReviewTarget {
    pub tab_id: String,
    pub lines: std::ops::RangeInclusive<u32>,
    pub text: String,
}

pub(super) fn open_review_composer(
    this: &mut Workbench,
    index: usize,
    target: ReviewTarget,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let ReviewTarget {
        tab_id,
        lines,
        text,
    } = target;
    let start_line = *lines.start();
    let end_line = (*lines.end()).max(start_line);
    let primary = this
        .panes
        .projects
        .get(index)
        .map(|p| p.key.clone())
        .unwrap_or_default();
    let parsed = parse_root_file_tab_id(&primary, &tab_id);
    let root = parsed.is_external.then(|| parsed.root.to_owned());
    let path = parsed.path.to_owned();
    let input = ensure_review_input(this, index, window, cx);
    let ws = this.live_files.projects.entry(index).or_default();
    ws.hover.dismiss();
    ws.stage_menu_open = false;
    ws.preview_menu_open = false;
    ws.reviews.editing_id = None;
    let draft = ws.reviews.open_composer(ReviewComposer {
        tab_id,
        root,
        path,
        start_line,
        end_line: end_line.max(start_line),
        text,
    });
    input.update(cx, |s, cx| {
        s.set_value(draft, window, cx);
        s.focus(window, cx);
    });
    cx.notify();
}

fn adjust_composer_range(
    this: &mut Workbench,
    index: usize,
    start_delta: i32,
    end_delta: i32,
    cx: &mut Context<Workbench>,
) {
    let current_body = this.panes.files.per_project[index]
        .review_input
        .as_ref()
        .map(|inp| inp.read(cx).value().to_string())
        .unwrap_or_default();
    let Some(ws) = this.live_files.projects.get_mut(&index) else {
        return;
    };
    let Some(comp) = ws.reviews.composer.clone() else {
        return;
    };
    let source = match ws.documents.get(&comp.tab_id) {
        Some(Document::Text(doc)) => {
            if doc.dirty {
                doc.editor.read(cx).value().to_string()
            } else {
                doc.baseline.to_string()
            }
        }
        _ => return,
    };
    let next_start = (comp.start_line as i32 + start_delta).max(1) as u32;
    let next_end = (comp.end_line as i32 + end_delta).max(next_start as i32) as u32;
    let Some((lo, hi, excerpt)) = extract_lines_text(&source, next_start, next_end) else {
        return;
    };
    ws.reviews
        .set_draft(&comp.tab_id, comp.start_line, comp.end_line, String::new());
    ws.reviews.set_draft(&comp.tab_id, lo, hi, current_body);
    ws.reviews.composer = Some(ReviewComposer {
        start_line: lo,
        end_line: hi,
        text: excerpt,
        ..comp
    });
    cx.notify();
}

pub(super) fn dismiss_review_composer(
    this: &mut Workbench,
    index: usize,
    clear_draft: bool,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let body = this.panes.files.per_project[index]
        .review_input
        .as_ref()
        .map(|inp| inp.read(cx).value().to_string())
        .unwrap_or_default();
    if let Some(ws) = this.live_files.projects.get_mut(&index)
        && let Some(comp) = ws.reviews.composer.take()
    {
        if clear_draft {
            ws.reviews
                .clear_draft(&comp.tab_id, comp.start_line, comp.end_line);
        } else {
            ws.reviews
                .set_draft(&comp.tab_id, comp.start_line, comp.end_line, body);
        }
    }
    if clear_draft && let Some(input) = this.panes.files.per_project[index].review_input.clone() {
        input.update(cx, |s, cx| s.set_value("", window, cx));
    }
    this.focus.focus(window, cx);
    cx.notify();
}

pub(super) fn submit_review_composer(
    this: &mut Workbench,
    index: usize,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let Some(input) = this.panes.files.per_project[index].review_input.clone() else {
        return;
    };
    let comment = input.read(cx).value().to_string();
    if comment.trim().is_empty() {
        return;
    }
    let project_path = this
        .panes
        .projects
        .get(index)
        .map(|p| p.key.clone())
        .unwrap_or_default();
    if let Some(ws) = this.live_files.projects.get_mut(&index)
        && let Some(comp) = ws.reviews.composer.take()
    {
        ws.reviews.add_item(project_path, comp, comment);
    }
    input.update(cx, |s, cx| s.set_value("", window, cx));
    this.focus.focus(window, cx);
    cx.notify();
}

fn handle_review_composer_keydown(
    this: &mut Workbench,
    index: usize,
    input: &Entity<InputState>,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    if input.read(cx).is_composing() {
        return;
    }
    let key = event.keystroke.key.as_str();
    let mods = &event.keystroke.modifiers;
    if key == "escape" {
        cx.stop_propagation();
        dismiss_review_composer(this, index, false, window, cx);
        return;
    }
    if key == "enter" && (mods.secondary(cx) || mods.control) && !mods.alt {
        cx.stop_propagation();
        submit_review_composer(this, index, window, cx);
    }
}

pub(super) fn review_composer_card(
    this: &Workbench,
    index: usize,
    active_tab_id: &str,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    let ws = this.live_files.projects.get(&index)?;
    let comp = ws.reviews.composer.as_ref()?;
    if comp.tab_id != active_tab_id {
        return None;
    }
    let input = this.panes.files.per_project[index].review_input.as_ref()?;
    let input_for_key = input.clone();
    let body_empty = input.read(cx).value().trim().is_empty();
    let chars = comp.text.chars().count();
    let is_summary = chars > QUOTE_LIMIT;
    let target_label = line_ref(file_name(&comp.path), comp.start_line, comp.end_line);
    let mode_badge = if is_summary {
        if t.zh {
            format!("摘要模式 · {chars} 字")
        } else {
            format!("Summary · {chars} chars")
        }
    } else if t.zh {
        format!("代码片段 · {chars} 字")
    } else {
        format!("Code · {chars} chars")
    };
    let shortcut = if cfg!(target_os = "macos") {
        "⌘↵"
    } else {
        "Ctrl+↵"
    };

    Some(
        col()
            .w_full()
            .flex_none()
            .px(px(10.))
            .py(px(8.))
            .gap(px(6.))
            .bg(t.c("bg-subtle"))
            .border_b_1()
            .border_color(t.c("border-default"))
            .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                handle_review_composer_keydown(this, index, &input_for_key, event, window, cx);
            }))
            .child(
                row()
                    .w_full()
                    .gap(px(6.))
                    .child(icon("Comment01Icon", 13., t.c("control-on")))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .font_family(MONO_FONT)
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(target_label),
                    )
                    .child(
                        row()
                            .flex_none()
                            .gap(px(2.))
                            .child(
                                icon_tool_btn(
                                    "live-review-start-up",
                                    "ArrowUp01Icon",
                                    false,
                                    comp.start_line <= 1,
                                    t,
                                )
                                .tooltip(move |w, cx| {
                                    Tooltip::new(t.tr("Expand start line up", "向上扩展起始行"))
                                        .build(w, cx)
                                })
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        adjust_composer_range(this, index, -1, 0, cx);
                                    },
                                )),
                            )
                            .child(
                                icon_tool_btn(
                                    "live-review-end-down",
                                    "ArrowDown01Icon",
                                    false,
                                    false,
                                    t,
                                )
                                .tooltip(move |w, cx| {
                                    Tooltip::new(t.tr("Expand end line down", "向下扩展结束行"))
                                        .build(w, cx)
                                })
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        adjust_composer_range(this, index, 0, 1, cx);
                                    },
                                )),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .px(px(5.))
                            .py(px(1.5))
                            .rounded(px(4.))
                            .bg(t
                                .c(if is_summary { "warning" } else { "bg-hover" })
                                .opacity(if is_summary { 0.16 } else { 1.0 }))
                            .text_size(px(10.5))
                            .text_color(t.c("text-secondary"))
                            .child(mode_badge),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .px(px(7.))
                    .py(px(3.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .bg(t.c("bg-surface"))
                    .child(
                        Input::new(input)
                            .with_size(Size::Small)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .text_size(px(12.))
                            .text_color(t.c("text-primary")),
                    ),
            )
            .child(
                row()
                    .w_full()
                    .justify_end()
                    .gap(px(6.))
                    .child(
                        pane_btn(
                            "live-review-cancel",
                            None,
                            t.tr("Cancel", "取消"),
                            false,
                            false,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                dismiss_review_composer(this, index, true, window, cx);
                            },
                        )),
                    )
                    .child(
                        pane_btn(
                            "live-review-submit",
                            Some("Comment01Icon"),
                            if t.zh {
                                format!("添加批注 ({shortcut})")
                            } else {
                                format!("Add comment ({shortcut})")
                            },
                            true,
                            body_empty,
                            t,
                        )
                        .when(!body_empty, |d| {
                            d.on_click(cx.listener(move |this, _, window, cx| {
                                submit_review_composer(this, index, window, cx);
                            }))
                        }),
                    ),
            ),
    )
}

fn jump_to_review_item(
    this: &mut Workbench,
    index: usize,
    item: &FileReviewItem,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let tab_id = item.tab_id();
    actions::open_tab_at_line(this, index, &tab_id, item.start_line, true, window, cx);
}

fn move_reviews_to_composer(
    this: &mut Workbench,
    index: usize,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let Some(ws) = this.live_files.projects.get_mut(&index) else {
        return;
    };
    if ws.reviews.items.is_empty() {
        return;
    }
    let count = ws.reviews.items.len();
    let prompt = format_file_reviews_prompt(&ws.reviews.items);
    ws.reviews.clear_all();
    let existing = this.composer.value(cx);
    let next = if existing.trim().is_empty() {
        prompt
    } else {
        format!("{existing}\n\n{prompt}")
    };
    let end = next.len();
    this.composer
        .set_value_with_selection(next, end..end, window, cx);
    this.composer.focus(window, cx);
    let msg = if this.theme.zh {
        format!("已将 {count} 条文件批注放入聊天输入框")
    } else {
        format!("Moved {count} review comment(s) to chat composer")
    };
    this.notice(msg, cx);
    cx.notify();
}

fn confirm_and_send_reviews(
    this: &mut Workbench,
    index: usize,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let Some((count, prompt)) = this.live_files.projects.get(&index).and_then(|ws| {
        if ws.reviews.items.is_empty() {
            None
        } else {
            Some((
                ws.reviews.items.len(),
                format_file_reviews_prompt(&ws.reviews.items),
            ))
        }
    }) else {
        return;
    };
    if this.submit_prompt_text(prompt, window, cx) {
        if let Some(ws) = this.live_files.projects.get_mut(&index) {
            ws.reviews.clear_all();
        }
        let msg = if this.theme.zh {
            format!("已直接发送 {count} 条文件批注")
        } else {
            format!("Sent {count} review comment(s)")
        };
        this.notice(msg, cx);
        cx.notify();
    } else {
        move_reviews_to_composer(this, index, window, cx);
    }
}

pub(super) fn review_dock(
    this: &Workbench,
    index: usize,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    let ws = this.live_files.projects.get(&index)?;
    if ws.reviews.items.is_empty() {
        return None;
    }
    let count = ws.reviews.items.len();
    let files = ws.reviews.file_count();
    let expanded = ws.reviews.dock_expanded;
    let editing_id = ws.reviews.editing_id;
    let items = ws.reviews.items.clone();
    let edit_input = this.panes.files.per_project[index].review_input.clone();

    let summary = if t.zh {
        format!("{count} 条行批注 · {files} 个文件")
    } else {
        format!(
            "{count} {} · {files} {}",
            if count == 1 { "comment" } else { "comments" },
            if files == 1 { "file" } else { "files" },
        )
    };

    let mut dock = col()
        .w_full()
        .flex_none()
        .bg(t.c("bg-subtle"))
        .border_t_1()
        .border_color(t.c("border-default"));

    if expanded {
        let mut list = col().w_full().px(px(8.)).py(px(6.)).gap(px(4.));
        for (idx, item) in items.into_iter().enumerate() {
            let item_id = item.id;
            let jump_item = item.clone();
            let edit_text = item.comment.clone();
            let display = item.display_path();
            let short_ref = line_ref(file_name(&item.path), item.start_line, item.end_line);
            let full_ref = line_ref(&display, item.start_line, item.end_line);
            let is_editing = editing_id == Some(item_id);

            let content_el: AnyElement = if is_editing && let Some(ref inp) = edit_input {
                let inp_key = inp.clone();
                div()
                    .w_full()
                    .px(px(5.))
                    .py(px(2.))
                    .rounded(px(5.))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .bg(t.c("bg-surface"))
                    .capture_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                        if inp_key.read(cx).is_composing() {
                            return;
                        }
                        match ev.keystroke.key.as_str() {
                            "escape" => {
                                cx.stop_propagation();
                                if let Some(ws) = this.live_files.projects.get_mut(&index) {
                                    ws.reviews.editing_id = None;
                                }
                                cx.notify();
                            }
                            "enter" if !ev.keystroke.modifiers.shift => {
                                cx.stop_propagation();
                                let updated = inp_key.read(cx).value().to_string();
                                if let Some(ws) = this.live_files.projects.get_mut(&index) {
                                    ws.reviews.edit_item(item_id, updated);
                                    ws.reviews.editing_id = None;
                                }
                                inp_key.update(cx, |s, cx| s.set_value("", window, cx));
                                cx.notify();
                            }
                            _ => {}
                        }
                    }))
                    .child(
                        Input::new(inp)
                            .with_size(Size::XSmall)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .text_size(px(11.5))
                            .text_color(t.c("text-primary")),
                    )
                    .into_any_element()
            } else {
                div()
                    .id(("live-review-edit-text", idx))
                    .w_full()
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .text_color(t.c("text-primary"))
                    .hover(|s| s.text_color(t.c("control-on")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let inp = ensure_review_input(this, index, window, cx);
                        if let Some(ws) = this.live_files.projects.get_mut(&index) {
                            ws.reviews.composer = None;
                            ws.reviews.editing_id = Some(item_id);
                        }
                        inp.update(cx, |s, cx| {
                            s.set_value(edit_text.clone(), window, cx);
                            s.focus(window, cx);
                        });
                        cx.notify();
                    }))
                    .child(item.comment)
                    .into_any_element()
            };

            list = list.child(
                row()
                    .w_full()
                    .items_start()
                    .gap(px(6.))
                    .px(px(6.))
                    .py(px(4.))
                    .rounded(px(6.))
                    .bg(t.c("bg-surface"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .flex_none()
                            .w(px(18.))
                            .h(px(18.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(999.))
                            .bg(t.c("control-on").opacity(0.14))
                            .font_family(MONO_FONT)
                            .text_size(px(10.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("control-on"))
                            .child(format!("{}", idx + 1)),
                    )
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .id(("live-review-jump", idx))
                                    .role(Role::Button)
                                    .aria_label(full_ref.clone())
                                    .truncate()
                                    .cursor_pointer()
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.))
                                    .text_color(t.c("text-secondary"))
                                    .hover(|s| s.text_color(t.c("text-primary")))
                                    .tooltip(move |w, cx| {
                                        Tooltip::new(full_ref.clone()).build(w, cx)
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        jump_to_review_item(this, index, &jump_item, window, cx);
                                    }))
                                    .child(short_ref),
                            )
                            .child(content_el),
                    )
                    .child(
                        icon_tool_btn(("live-review-rm", idx), "Cancel01Icon", false, false, t)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(ws) = this.live_files.projects.get_mut(&index) {
                                    ws.reviews.remove_item(item_id);
                                }
                                cx.notify();
                            })),
                    ),
            );
        }
        dock = dock.child(
            div()
                .id(("live-review-list", index))
                .w_full()
                .max_h(px(180.))
                .overflow_y_scrollbar()
                .border_b_1()
                .border_color(t.c("border-subtle"))
                .child(list),
        );
    }

    dock = dock.child(
        row()
            .w_full()
            .px(px(8.))
            .py(px(6.))
            .gap(px(6.))
            .child(
                row()
                    .id("live-review-dock-toggle")
                    .role(Role::Button)
                    .aria_label(summary.clone())
                    .flex_1()
                    .min_w_0()
                    .gap(px(5.))
                    .px(px(5.))
                    .py(px(3.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let ws = this.live_files.projects.entry(index).or_default();
                        ws.reviews.dock_expanded = !ws.reviews.dock_expanded;
                        cx.notify();
                    }))
                    .child(icon("Comment01Icon", 13., t.c("control-on")))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(summary),
                    )
                    .child(icon(
                        if expanded {
                            "ArrowDown01Icon"
                        } else {
                            "ArrowUp01Icon"
                        },
                        12.,
                        t.c("text-tertiary"),
                    )),
            )
            .child(
                row()
                    .flex_none()
                    .gap(px(4.))
                    .child(
                        pane_btn(
                            "live-review-clear",
                            None,
                            t.tr("Clear", "清空"),
                            false,
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(ws) = this.live_files.projects.get_mut(&index) {
                                ws.reviews.clear_all();
                            }
                            cx.notify();
                        })),
                    )
                    .child(
                        icon_tool_btn("live-review-copy", "Copy01Icon", false, false, t)
                            .tooltip(move |w, cx| {
                                Tooltip::new(t.tr("Copy review prompt", "复制批注内容"))
                                    .build(w, cx)
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(ws) = this.live_files.projects.get(&index) {
                                    let prompt = format_file_reviews_prompt(&ws.reviews.items);
                                    cx.write_to_clipboard(ClipboardItem::new_string(prompt));
                                    this.notice(
                                        this.theme.tr("Review comments copied", "已复制评审批注"),
                                        cx,
                                    );
                                }
                            })),
                    )
                    .child(
                        pane_btn(
                            "live-review-to-composer",
                            None,
                            t.tr("To chat", "放入输入框"),
                            false,
                            false,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                move_reviews_to_composer(this, index, window, cx);
                            },
                        )),
                    )
                    .child(
                        pane_btn(
                            "live-review-send",
                            Some("Message01Icon"),
                            if t.zh {
                                format!("确认并发送 ({count})")
                            } else {
                                format!("Confirm & send ({count})")
                            },
                            true,
                            false,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                confirm_and_send_reviews(this, index, window, cx);
                            },
                        )),
                    ),
            ),
    );

    Some(dock)
}
