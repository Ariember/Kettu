//! Live turn-undo trigger and preview/confirmation dialog. Reuses the turn
//! changes card's path display, file icons, and unified diff renderer.
use std::collections::HashMap;

use gpui::{
    AnyElement, Context, Div, ElementId, FontWeight, HighlightStyle, KeyDownEvent, MouseButton,
    Role, SharedString, Stateful, StyledText, deferred, div, prelude::*, px,
};
use gpui_component::{scroll::ScrollableElement as _, tooltip::Tooltip};

use super::{Turn, counts, diff, display_path, file_icon};
use crate::{
    Page, Workbench,
    session::FileChange,
    turnundo_live::{
        TurnUndoDialogState, TurnUndoPhase, UndoAction, UndoFilePreview, UndoFileStatus,
        UndoPreview, UndoReason, error_label, session_idle_for_undo,
    },
    ui::{Theme, col, dialog_shadow, elevated_card_shadow, icon, row, test_target},
};

struct RootGroup<'a> {
    root_name: Option<&'a str>,
    files: Vec<&'a UndoFilePreview>,
    conflict_count: usize,
}

fn group_files_by_root(preview: &UndoPreview) -> Vec<RootGroup<'_>> {
    let mut order: Vec<Option<&str>> = Vec::new();
    let mut by_key: HashMap<Option<&str>, RootGroup<'_>> = HashMap::new();
    for file in &preview.files {
        let key = file.root_key.as_deref();
        let group = by_key.entry(key).or_insert_with(|| {
            order.push(key);
            RootGroup {
                root_name: file.root_name.as_deref(),
                files: Vec::new(),
                conflict_count: 0,
            }
        });
        group.files.push(file);
        if file.status != UndoFileStatus::Ready {
            group.conflict_count += 1;
        }
    }
    order
        .into_iter()
        .filter_map(|key| by_key.remove(&key))
        .collect()
}

fn action_label(action: UndoAction, t: Theme) -> &'static str {
    match action {
        UndoAction::Revert => t.tr("Revert", "恢复修改"),
        UndoAction::Delete => t.tr("Delete file", "删除文件"),
        UndoAction::Restore => t.tr("Restore file", "恢复文件"),
    }
}

fn status_label(status: UndoFileStatus, t: Theme) -> &'static str {
    match status {
        UndoFileStatus::Ready => t.tr("Ready", "可撤销"),
        UndoFileStatus::Conflict => t.tr("Conflict", "冲突"),
        UndoFileStatus::Unsupported => t.tr("Cannot undo", "无法撤销"),
    }
}

fn reason_label(reason: UndoReason, t: Theme) -> &'static str {
    match reason {
        UndoReason::ContentMismatch => t.tr(
            "Current file content conflicts with later edits.",
            "当前文件内容与后续编辑存在冲突。",
        ),
        UndoReason::AmbiguousMatch => t.tr(
            "Matching lines appear multiple times and cannot be reversed unambiguously.",
            "文件中有多处相同片段，无法唯一确定撤销位置。",
        ),
        UndoReason::ModifiedAfterTurn => t.tr(
            "This newly created file was edited after the turn.",
            "这个新建文件在本轮之后又被编辑过。",
        ),
        UndoReason::FileMissing => t.tr(
            "This file no longer exists on disk.",
            "这个文件在磁盘上已不存在。",
        ),
        UndoReason::FileAlreadyExists => t.tr(
            "A file already exists at this path, so the deleted file cannot be restored.",
            "目标路径上已有同名文件，无法恢复被删文件。",
        ),
        UndoReason::MissingBeforeSnapshot => t.tr(
            "This edit does not have enough before-change history to undo safely.",
            "这次改动缺少修改前的完整记录，无法安全撤销。",
        ),
        UndoReason::ReplaceAllUnsupported => t.tr(
            "Multi-occurrence replace-all edits cannot be reversed safely.",
            "批量全文替换改动无法安全反向撤销。",
        ),
        UndoReason::BinaryOrUnreadable => t.tr(
            "This file is binary or not valid UTF-8 text.",
            "该文件为二进制文件或非有效 UTF-8 文本。",
        ),
        UndoReason::OutsideWorkspace => t.tr(
            "This path is outside the session workspace.",
            "文件路径超出当前会话工作区范围。",
        ),
        UndoReason::SymlinkNotAllowed => t.tr(
            "Symbolic links cannot be modified or deleted by turn undo.",
            "不允许通过符号链接撤销或删除文件。",
        ),
        UndoReason::DirectoryInWay => t.tr(
            "A directory exists at this path.",
            "目标路径当前是一个目录。",
        ),
        UndoReason::TooLarge => t.tr(
            "This file is too large to verify safely.",
            "文件过大，无法安全核对。",
        ),
        UndoReason::UnsupportedOperation | UndoReason::Unknown => t.tr(
            "This file operation cannot be reversed automatically.",
            "暂不支持自动撤销此类文件操作。",
        ),
    }
}

fn conflict_title(count: usize, t: Theme) -> String {
    match (t.zh, count) {
        (true, n) => format!("有 {n} 个文件发生冲突，本次不会写入任何文件"),
        (false, 1) => "1 conflicting file — nothing will be written".to_owned(),
        (false, n) => format!("{n} conflicting files — nothing will be written"),
    }
}

fn group_meta_label(file_count: usize, conflict_count: usize, t: Theme) -> String {
    let files = match (t.zh, file_count) {
        (true, n) => format!("{n} 个文件"),
        (false, 1) => "1 file".to_owned(),
        (false, n) => format!("{n} files"),
    };
    if conflict_count == 0 {
        return files;
    }
    let conflicts = match (t.zh, conflict_count) {
        (true, n) => format!("{n} 处冲突"),
        (false, 1) => "1 conflict".to_owned(),
        (false, n) => format!("{n} conflicts"),
    };
    format!("{files} · {conflicts}")
}

fn dialog_button(
    id: impl Into<ElementId>,
    target_id: Option<&str>,
    label: SharedString,
    enabled: bool,
    t: Theme,
) -> Stateful<Div> {
    let base = match target_id {
        Some(target) => test_target(row(), target),
        None => row(),
    };
    base.id(id)
        .role(Role::Button)
        .aria_label(label)
        .rounded(px(7.))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .when(enabled, |d| {
            d.focusable()
                .tab_stop(true)
                .cursor_pointer()
                .focus_visible(|s| s.shadow(elevated_card_shadow(t, t.c("focus-ring-color"))))
        })
        .when(!enabled, |d| d.opacity(0.48))
}

fn badge(label: &'static str, bg: gpui::Hsla, fg: gpui::Hsla, t: Theme) -> Div {
    row()
        .flex_none()
        .h(px(19.))
        .px(px(6.))
        .rounded(px(5.))
        .bg(bg)
        .text_color(fg)
        .text_size(px((t.ui - 2.).max(10.5)))
        .line_height(px(15.))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .child(label)
}

fn action_badge(action: UndoAction, t: Theme) -> Div {
    let (bg, fg) = match action {
        UndoAction::Revert => (t.c("bg-subtle"), t.c("text-secondary")),
        UndoAction::Delete => (t.c("danger-tint"), t.c("danger")),
        UndoAction::Restore => (t.c("success-tint"), t.c("success")),
    };
    badge(action_label(action, t), bg, fg, t)
}

fn impact_summary(preview: &UndoPreview, t: Theme) -> Div {
    let mut strip = row()
        .w_full()
        .min_w_0()
        .flex_wrap()
        .gap(px(6.))
        .px(px(10.))
        .py(px(7.))
        .rounded(px(8.))
        .bg(t.c("bg-subtle"))
        .text_size(px((t.ui - 1.).max(11.)))
        .text_color(t.c("text-secondary"));
    let total = match (t.zh, preview.counts.total) {
        (true, n) => format!("共影响 {n} 个文件"),
        (false, 1) => "1 affected file".to_owned(),
        (false, n) => format!("{n} affected files"),
    };
    strip = strip.child(
        div()
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.c("text-primary"))
            .child(total),
    );
    if preview.counts.revert > 0 {
        let label = if t.zh {
            format!("恢复修改 {}", preview.counts.revert)
        } else {
            format!("Revert {}", preview.counts.revert)
        };
        strip = strip.child(
            div()
                .px(px(6.))
                .py(px(1.))
                .rounded(px(5.))
                .bg(t.c("bg-surface"))
                .border(px(0.5))
                .border_color(t.c("border-default"))
                .child(label),
        );
    }
    if preview.counts.delete > 0 {
        let label = if t.zh {
            format!("删除文件 {}", preview.counts.delete)
        } else {
            format!("Delete {}", preview.counts.delete)
        };
        strip = strip.child(
            div()
                .px(px(6.))
                .py(px(1.))
                .rounded(px(5.))
                .bg(t.c("danger-tint"))
                .text_color(t.c("danger"))
                .font_weight(FontWeight::MEDIUM)
                .child(label),
        );
    }
    if preview.counts.restore > 0 {
        let label = if t.zh {
            format!("恢复文件 {}", preview.counts.restore)
        } else {
            format!("Restore {}", preview.counts.restore)
        };
        strip = strip.child(
            div()
                .px(px(6.))
                .py(px(1.))
                .rounded(px(5.))
                .bg(t.c("success-tint"))
                .text_color(t.c("success"))
                .font_weight(FontWeight::MEDIUM)
                .child(label),
        );
    }
    let blocked_count = preview.counts.conflict + preview.counts.unsupported;
    if blocked_count > 0 {
        let label = if t.zh {
            format!("受阻 {blocked_count}")
        } else {
            format!("Blocked {blocked_count}")
        };
        strip = strip.child(
            div()
                .px(px(6.))
                .py(px(1.))
                .rounded(px(5.))
                .bg(t.c("danger-tint"))
                .text_color(t.c("danger"))
                .font_weight(FontWeight::MEDIUM)
                .child(label),
        );
    }
    strip
}

fn render_file_card(
    index: usize,
    file: &UndoFilePreview,
    open: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let key = file.key();
    let shown = display_path(&file.path);
    let mut name = StyledText::new(shown.clone());
    if let Some(cut) = shown.rfind(['/', '\\']) {
        name = name.with_highlights([(
            0..cut + 1,
            HighlightStyle {
                color: Some(t.c("thread-faint")),
                ..Default::default()
            },
        )]);
    }
    let blocked = file.status != UndoFileStatus::Ready;
    let tip = shown.clone();
    let toggle_key = key.clone();
    let head = dialog_button(("turn-undo-file", index), None, shown, true, t)
        .aria_expanded(open)
        .w_full()
        .min_w_0()
        .min_h(px(32.))
        .px(px(8.))
        .py(px(5.))
        .gap(px(6.))
        .hover(|s| s.bg(t.c("bg-hover")))
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            this.toggle_live_turn_undo_file(toggle_key.clone(), cx);
        }))
        .child(crate::ui::chevron(
            ("turn-undo-chev", index),
            open,
            13.,
            t.c("text-tertiary"),
            t,
        ))
        .child(file_icon(&file.path, t))
        .child(div().flex_1().min_w_0().truncate().child(name))
        .when(file.edit_count > 1, |d| {
            let label = if t.zh {
                format!("{} 次修改", file.edit_count)
            } else {
                format!("{} edits", file.edit_count)
            };
            d.child(
                div()
                    .flex_none()
                    .text_size(px((t.ui - 1.5).max(10.5)))
                    .text_color(t.c("text-tertiary"))
                    .child(label),
            )
        })
        .when(
            !blocked && (file.additions > 0 || file.deletions > 0),
            |d| {
                d.child(div().text_size(px((t.ui - 1.5).max(10.5))).child(counts(
                    file.additions,
                    file.deletions,
                    t,
                )))
            },
        )
        .child(action_badge(file.action, t))
        .when(blocked, |d| {
            d.child(badge(
                status_label(file.status, t),
                t.c("danger-tint"),
                t.c("danger"),
                t,
            ))
        });

    let mut card = col()
        .id(("turn-undo-card", index))
        .w_full()
        .min_w_0()
        .rounded(px(8.))
        .bg(t.c("bg-surface"))
        .border(px(0.5))
        .border_color(if blocked {
            t.c("danger-border")
        } else {
            t.c("border-default")
        })
        .overflow_hidden()
        .child(head);

    let details = open.then(|| {
        let mut details = col()
            .w_full()
            .min_w_0()
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-code-block"));
        if blocked {
            let reason = reason_label(file.reason.unwrap_or(UndoReason::UnsupportedOperation), t);
            details = details.child(
                div()
                    .w_full()
                    .min_w_0()
                    .px(px(12.))
                    .py(px(10.))
                    .text_size(px((t.ui - 0.5).max(11.5)))
                    .text_color(t.c("danger"))
                    .whitespace_normal()
                    .child(reason),
            );
        } else {
            if file.action == UndoAction::Delete {
                details = details.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .px(px(12.))
                        .pt(px(9.))
                        .text_size(px((t.ui - 1.).max(11.)))
                        .text_color(t.c("danger"))
                        .whitespace_normal()
                        .child(t.tr(
                            "This file was created in this turn and will be deleted.",
                            "这个文件是在本轮新建的，撤销后将被删除。",
                        )),
                );
            } else if file.action == UndoAction::Restore {
                details = details.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .px(px(12.))
                        .pt(px(9.))
                        .text_size(px((t.ui - 1.).max(11.)))
                        .text_color(t.c("success"))
                        .whitespace_normal()
                        .child(t.tr(
                            "This file was deleted in this turn and will be restored.",
                            "这个文件是在本轮删除的，撤销后将被恢复。",
                        )),
                );
            }
            let change = FileChange {
                path: file.path.clone(),
                created: file.action == UndoAction::Restore,
                additions: file.additions,
                deletions: file.deletions,
                preview: file.preview.clone(),
            };
            details = details.child(diff::preview(&change, diff::Surface::Panel, t, cx));
        }
        details.into_any_element()
    });
    card = card.child(crate::ui::disclosure_enter(
        ("turn-undo-details", index),
        open,
        t,
        details,
    ));
    card
}

fn render_body(
    dialog: &TurnUndoDialogState,
    can_retry: bool,
    t: Theme,
    code_family: &'static str,
    cx: &mut Context<Workbench>,
) -> Div {
    let mut body = col()
        .w_full()
        .min_w_0()
        .gap(px(10.))
        .px(px(18.))
        .py(px(14.));

    if !dialog.stale_paths.is_empty() {
        let mut list = col().w_full().min_w_0().mt(px(4.)).gap(px(2.));
        for path in &dialog.stale_paths {
            list = list.child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_family(code_family)
                    .text_size(px((t.ui - 1.5).max(10.5)))
                    .text_color(t.c("tone-amber"))
                    .child(format!("• {}", display_path(path))),
            );
        }
        body = body.child(
            row()
                .w_full()
                .min_w_0()
                .items_start()
                .gap(px(8.))
                .px(px(11.))
                .py(px(9.))
                .rounded(px(8.))
                .bg(t.c("tone-amber-fill"))
                .border(px(0.5))
                .border_color(t.c("tone-amber-edge"))
                .child(div().pt(px(2.)).flex_none().child(icon(
                    "Alert02Icon",
                    15.,
                    t.c("tone-amber"),
                )))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("tone-amber"))
                                .whitespace_normal()
                                .child(t.tr(
                                    "Files changed after this preview opened",
                                    "预览后文件有变化，已重新核对",
                                )),
                        )
                        .child(
                            div()
                                .text_size(px((t.ui - 1.).max(11.)))
                                .text_color(t.c("text-secondary"))
                                .whitespace_normal()
                                .child(t.tr(
                                    "Nothing was written. Review the re-verified changes below before confirming again:",
                                    "为避免误覆盖，本次未写入任何文件。请核对以下已变化文件的最新状态后再确认：",
                                )),
                        )
                        .child(list),
                ),
        );
    }

    if let Some(code) = dialog.apply_error.as_deref() {
        body = body.child(
            row()
                .w_full()
                .min_w_0()
                .items_start()
                .gap(px(8.))
                .px(px(11.))
                .py(px(9.))
                .rounded(px(8.))
                .bg(t.c("danger-tint"))
                .border(px(0.5))
                .border_color(t.c("danger-border"))
                .child(
                    div()
                        .pt(px(2.))
                        .flex_none()
                        .child(icon("Alert02Icon", 15., t.c("danger"))),
                )
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("danger"))
                                .child(t.tr("Could not undo turn changes", "无法撤销本轮更改")),
                        )
                        .child(
                            div()
                                .text_size(px((t.ui - 1.).max(11.)))
                                .text_color(t.c("text-secondary"))
                                .whitespace_normal()
                                .child(error_label(code, t)),
                        ),
                ),
        );
    }

    match &dialog.phase {
        TurnUndoPhase::Loading => {
            let mut skeleton = col().w_full().gap(px(8.)).py(px(4.));
            for ratio in [0.92, 0.78, 0.85, 0.56] {
                skeleton = skeleton.child(
                    div()
                        .h(px(28.))
                        .w(gpui::relative(ratio))
                        .rounded(px(7.))
                        .bg(t.c("bg-subtle")),
                );
            }
            body = body
                .child(
                    div()
                        .text_size(px((t.ui - 0.5).max(11.5)))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Checking affected files…", "正在核对受影响文件…")),
                )
                .child(skeleton);
        }
        TurnUndoPhase::Failed(code) => {
            let retry_label = t.tr("Retry", "重试");
            body = body.child(
                col()
                    .w_full()
                    .min_w_0()
                    .gap(px(10.))
                    .px(px(12.))
                    .py(px(12.))
                    .rounded(px(8.))
                    .bg(t.c("danger-tint"))
                    .border(px(0.5))
                    .border_color(t.c("danger-border"))
                    .child(
                        row()
                            .items_start()
                            .gap(px(8.))
                            .child(div().pt(px(2.)).flex_none().child(icon(
                                "Alert02Icon",
                                15.,
                                t.c("danger"),
                            )))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(3.))
                                    .child(
                                        div()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("danger"))
                                            .child(t.tr(
                                                "Could not verify turn changes",
                                                "无法核对本轮更改",
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(px((t.ui - 1.).max(11.)))
                                            .text_color(t.c("text-secondary"))
                                            .whitespace_normal()
                                            .child(error_label(code, t)),
                                    ),
                            ),
                    )
                    .child(
                        row().justify_end().child(
                            dialog_button(
                                "turn-undo-retry",
                                Some("turn-undo-retry"),
                                retry_label.into(),
                                can_retry,
                                t,
                            )
                            .h(px(26.))
                            .px(px(10.))
                            .gap(px(5.))
                            .bg(t.c("bg-surface"))
                            .border(px(0.5))
                            .border_color(t.c("border-default"))
                            .text_size(px((t.ui - 1.).max(11.)))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .when(can_retry, |d| {
                                d.hover(|s| s.bg(t.c("bg-hover"))).on_click(cx.listener(
                                    |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.recheck_live_turn_undo(cx);
                                    },
                                ))
                            })
                            .child(icon("RefreshIcon", 13., t.c("text-secondary")))
                            .child(retry_label),
                        ),
                    ),
            );
        }
        TurnUndoPhase::Preview(preview) | TurnUndoPhase::Applying(preview) => {
            if preview.already_undone {
                body = body.child(
                    row()
                        .w_full()
                        .min_w_0()
                        .items_center()
                        .gap(px(8.))
                        .px(px(11.))
                        .py(px(9.))
                        .rounded(px(8.))
                        .bg(t.c("bg-subtle"))
                        .child(icon("InformationCircleIcon", 15., t.c("text-secondary")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_color(t.c("text-secondary"))
                                .whitespace_normal()
                                .child(t.tr(
                                    "This turn’s file changes have already been undone.",
                                    "这一轮的文件改动已经撤销过了。",
                                )),
                        ),
                );
            }

            if preview.incomplete {
                body = body.child(
                    row()
                        .w_full()
                        .min_w_0()
                        .items_start()
                        .gap(px(8.))
                        .px(px(11.))
                        .py(px(9.))
                        .rounded(px(8.))
                        .bg(t.c("danger-tint"))
                        .border(px(0.5))
                        .border_color(t.c("danger-border"))
                        .child(div().pt(px(2.)).flex_none().child(icon(
                            "Alert02Icon",
                            15.,
                            t.c("danger"),
                        )))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px((t.ui - 0.5).max(11.5)))
                                .text_color(t.c("danger"))
                                .whitespace_normal()
                                .child(t.tr(
                                    "This turn could not be completely verified. Writing is blocked for safety.",
                                    "本轮改动无法完整核验，为避免误操作已禁止写入。",
                                )),
                        ),
                );
            }

            if !preview.conflicts.is_empty() {
                let show_roots = preview.roots.len() > 1;
                let mut conflicts_list = col().w_full().min_w_0().mt(px(4.)).gap(px(4.));
                for conflict in &preview.conflicts {
                    conflicts_list = conflicts_list.child(
                        row()
                            .w_full()
                            .min_w_0()
                            .flex_wrap()
                            .gap_x(px(6.))
                            .gap_y(px(2.))
                            .text_size(px((t.ui - 1.5).max(10.5)))
                            .when_some(
                                show_roots
                                    .then_some(conflict.root_name.as_deref())
                                    .flatten(),
                                |d, root| {
                                    d.child(
                                        div()
                                            .px(px(5.))
                                            .rounded(px(4.))
                                            .bg(t.c("bg-surface"))
                                            .border(px(0.5))
                                            .border_color(t.c("border-default"))
                                            .text_color(t.c("text-secondary"))
                                            .child(root.to_owned()),
                                    )
                                },
                            )
                            .child(
                                div()
                                    .font_family(code_family)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(display_path(&conflict.path)),
                            )
                            .child(
                                div()
                                    .text_color(t.c("text-secondary"))
                                    .whitespace_normal()
                                    .child(format!("— {}", reason_label(conflict.reason, t))),
                            ),
                    );
                }
                body = body.child(
                    row()
                        .w_full()
                        .min_w_0()
                        .items_start()
                        .gap(px(8.))
                        .px(px(11.))
                        .py(px(9.))
                        .rounded(px(8.))
                        .bg(t.c("danger-tint"))
                        .border(px(0.5))
                        .border_color(t.c("danger-border"))
                        .child(div().pt(px(2.)).flex_none().child(icon(
                            "Alert02Icon",
                            15.,
                            t.c("danger"),
                        )))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("danger"))
                                        .whitespace_normal()
                                        .child(conflict_title(preview.conflicts.len(), t)),
                                )
                                .child(
                                    div()
                                        .text_size(px((t.ui - 1.).max(11.)))
                                        .text_color(t.c("text-secondary"))
                                        .whitespace_normal()
                                        .child(t.tr(
                                            "Resolve or revert later edits to these files before undoing this turn.",
                                            "请先处理这些文件上的后续改动，再撤销本轮更改。",
                                        )),
                                )
                                .child(conflicts_list),
                        ),
                );
            }

            if preview.files.is_empty() {
                body = body.child(
                    div()
                        .w_full()
                        .py(px(22.))
                        .text_center()
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr(
                            "There are no reversible file changes recorded for this turn.",
                            "这一轮没有可撤销的文件改动记录。",
                        )),
                );
            } else {
                body = body.child(impact_summary(preview, t));
                let groups = group_files_by_root(preview);
                let multi_root = preview.roots.len() > 1 || groups.len() > 1;
                let mut file_index = 0usize;
                if multi_root {
                    for group in groups {
                        let group_title = group
                            .root_name
                            .unwrap_or_else(|| t.tr("Other files", "其他文件"));
                        let meta = group_meta_label(group.files.len(), group.conflict_count, t);
                        let mut section = col().w_full().min_w_0().gap(px(6.)).child(
                            row()
                                .w_full()
                                .min_w_0()
                                .gap(px(6.))
                                .px(px(2.))
                                .text_size(px((t.ui - 1.).max(11.)))
                                .child(icon(
                                    if group.root_name.is_some() {
                                        "Book02Icon"
                                    } else {
                                        "Folder01Icon"
                                    },
                                    13.,
                                    t.c("text-tertiary"),
                                ))
                                .child(
                                    div()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-primary"))
                                        .min_w_0()
                                        .truncate()
                                        .child(group_title.to_owned()),
                                )
                                .child(
                                    div()
                                        .ml_auto()
                                        .flex_none()
                                        .text_color(if group.conflict_count > 0 {
                                            t.c("danger")
                                        } else {
                                            t.c("text-tertiary")
                                        })
                                        .child(meta),
                                ),
                        );
                        for file in group.files {
                            let open = dialog.expanded.contains(&file.key());
                            section =
                                section.child(render_file_card(file_index, file, open, t, cx));
                            file_index += 1;
                        }
                        body = body.child(section);
                    }
                } else {
                    for file in &preview.files {
                        let open = dialog.expanded.contains(&file.key());
                        body = body.child(render_file_card(file_index, file, open, t, cx));
                        file_index += 1;
                    }
                }
            }
        }
    }

    body
}

impl Turn {
    pub(super) fn open_undo(self, app: &mut Workbench, cx: &mut Context<Workbench>) {
        if app.live.is_none() {
            return;
        }
        if self.files(app).is_none() {
            app.notice(
                app.theme.tr(
                    "This turn no longer has changes to undo.",
                    "该轮已没有可撤销的改动。",
                ),
                cx,
            );
            return;
        }
        app.open_live_turn_undo(self.0, self.1, cx);
    }
}

impl Workbench {
    pub(crate) fn render_turn_undo_dialog(
        &self,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.live.is_none()
            || self.onboarding.is_some()
            || self.overlay.is_some()
            || self.page != Page::Chat
        {
            return None;
        }
        let session = self.sessions.get(self.active)?;
        let session_key = session.live.session_key()?;
        let dialog = self
            .live_turnundo
            .active_dialog_for(self.active, session_key)?;
        let t = self.theme;
        let ready = self.services_ready();
        let idle = session_idle_for_undo(session);
        let loading = dialog.is_loading();
        let applying = dialog.is_applying();
        let can_recheck = ready && idle && !loading && !applying;
        let can_confirm = ready && idle && dialog.can_confirm();
        let can_close = !applying;

        let title = t.tr("Undo turn changes", "撤销本轮更改");
        let description = t.tr(
            "Review the affected files and the reverse changes to be applied. If any file conflicts with later edits, nothing will be written.",
            "核对受影响的文件与将要反向应用的改动。若任何改动与后来编辑冲突，整次操作不会写入任何文件。",
        );
        let close_label = t.tr("Close", "关闭");
        let recheck_label = if loading {
            t.tr("Checking…", "正在核对…")
        } else {
            t.tr("Re-check", "重新核对")
        };
        let cancel_label = t.tr("Cancel", "取消");
        let confirm_label = if applying {
            t.tr("Undoing…", "正在撤销…")
        } else {
            t.tr("Undo changes", "确认撤销")
        };

        let header = row()
            .w_full()
            .min_w_0()
            .items_start()
            .gap(px(10.))
            .px(px(18.))
            .pt(px(16.))
            .pb(px(12.))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(4.))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(t.ui + 1.))
                            .text_color(t.c("shell-ink"))
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px((t.ui - 1.).max(11.)))
                            .line_height(px(17.))
                            .text_color(t.c("text-tertiary"))
                            .whitespace_normal()
                            .child(description),
                    ),
            )
            .child(
                dialog_button(
                    "turn-undo-close",
                    Some("turn-undo-close"),
                    close_label.into(),
                    can_close,
                    t,
                )
                .size(px(26.))
                .flex_none()
                .justify_center()
                .when(can_close, |d| {
                    d.hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.close_live_turn_undo(cx);
                        }))
                })
                .tooltip(move |window, cx| Tooltip::new(close_label).build(window, cx))
                .child(icon("Cancel01Icon", 14., t.c("text-secondary"))),
            );

        let footer = row()
            .w_full()
            .min_w_0()
            .flex_wrap()
            .gap(px(8.))
            .px(px(18.))
            .py(px(12.))
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .child(
                dialog_button(
                    "turn-undo-recheck",
                    Some("turn-undo-recheck"),
                    recheck_label.into(),
                    can_recheck,
                    t,
                )
                .h(px(28.))
                .px(px(10.))
                .gap(px(5.))
                .bg(t.c("button-outline-bg"))
                .border(px(0.5))
                .border_color(t.c("border-default"))
                .text_size(px((t.ui - 1.).max(11.)))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("button-outline-fg"))
                .whitespace_nowrap()
                .when(can_recheck, |d| {
                    d.hover(|s| s.bg(t.c("bg-subtle")))
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.recheck_live_turn_undo(cx);
                        }))
                })
                .child(icon("RefreshIcon", 13., t.c("button-outline-fg")))
                .child(recheck_label),
            )
            .child(
                row()
                    .ml_auto()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(
                        dialog_button(
                            "turn-undo-cancel",
                            Some("turn-undo-cancel"),
                            cancel_label.into(),
                            can_close,
                            t,
                        )
                        .h(px(28.))
                        .px(px(10.))
                        .bg(t.c("button-outline-bg"))
                        .border(px(0.5))
                        .border_color(t.c("border-default"))
                        .text_size(px((t.ui - 1.).max(11.)))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("button-outline-fg"))
                        .whitespace_nowrap()
                        .when(can_close, |d| {
                            d.hover(|s| s.bg(t.c("bg-subtle"))).on_click(cx.listener(
                                |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.close_live_turn_undo(cx);
                                },
                            ))
                        })
                        .child(cancel_label),
                    )
                    .child(
                        dialog_button(
                            "turn-undo-confirm",
                            Some("turn-undo-confirm"),
                            confirm_label.into(),
                            can_confirm,
                            t,
                        )
                        .h(px(28.))
                        .px(px(11.))
                        .gap(px(5.))
                        .bg(t.c("danger-tint"))
                        .border(px(0.5))
                        .border_color(t.c("danger-border"))
                        .text_size(px((t.ui - 1.).max(11.)))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("danger"))
                        .whitespace_nowrap()
                        .when(can_confirm, |d| {
                            d.hover(|s| s.bg(t.c("danger-border")))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.confirm_live_turn_undo(cx);
                                }))
                        })
                        .child(icon("ArrowTurnBackwardIcon", 13., t.c("danger")))
                        .child(confirm_label),
                    ),
            );

        let max_w = (width - 28.).clamp(300., 760.);
        let max_h = (height - 40.).clamp(280., 680.);
        let code_family = self.settings.code_family();

        let modal_base = test_target(col(), "turn-undo-dialog").id("turn-undo-dialog");
        let modal = match self.live_turnundo.focus_handle() {
            Some(focus) => modal_base.track_focus(focus),
            None => modal_base.focusable(),
        }
        .role(Role::AlertDialog)
        .aria_label(title)
        .w_full()
        .max_w(px(max_w))
        .max_h(px(max_h))
        .min_w_0()
        .min_h_0()
        .rounded(px(11.))
        .shadow(dialog_shadow(t))
        .bg(t.c("shell-card"))
        .border(px(0.5))
        .border_color(t.c("border-default"))
        .text_color(t.c("shell-ink"))
        .text_size(px(t.ui))
        .line_height(px(18.))
        .overflow_hidden()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
        .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_up(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .on_mouse_up(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.stop_propagation())
        .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
            if !crate::keys::is_ime_preedit(&ev.keystroke) && ev.keystroke.key == "escape" {
                cx.stop_propagation();
                this.close_live_turn_undo(cx);
            }
        }))
        .child(header)
        .child(
            div()
                .id("turn-undo-scroll")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scrollbar()
                .child(render_body(dialog, can_recheck, t, code_family, cx)),
        )
        .child(footer);

        let backdrop = test_target(row(), "turn-undo-backdrop")
            .id("turn-undo-backdrop")
            .absolute()
            .inset_0()
            .size_full()
            .justify_center()
            .items_center()
            .p(px(14.))
            .occlude()
            .bg(t.c("shell-scrim"))
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
            .on_mouse_move(|_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(modal);

        Some(deferred(backdrop).with_priority(190).into_any_element())
    }
}
