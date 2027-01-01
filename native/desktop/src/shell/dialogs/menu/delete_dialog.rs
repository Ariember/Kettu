//! Confirmation dialog for single- and multi-session deletion (`DeleteSessionDialog`),
//! surfacing uncommitted git changes, live worktrees, sub-sessions, running work,
//! fail-closed unverified warnings, and an "Archive instead" alternative.

use gpui::{
    AnyElement, BoxShadow, Context, Div, FontWeight, KeyDownEvent, MouseButton, Role, Window, div,
    point, prelude::*, px,
};

use crate::{
    Workbench,
    host::live::sessions::delete::{
        DeleteDialogState, DeleteFolderStake, DeleteWorktreeChoice, RunningWorkItem,
    },
    keys::matches_binding,
    ui::{Theme, col, icon, row},
};

fn dialog_shadow(t: Theme) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: gpui::black().opacity(if t.dark { 0.45 } else { 0.14 }),
        offset: point(px(0.), px(8.)),
        blur_radius: px(24.),
        spread_radius: px(0.),
        inset: false,
    }]
}

fn folder_warning_text(folder: &DeleteFolderStake, t: Theme) -> Option<String> {
    let name = &folder.folder_name;
    match (folder.files, folder.branch.as_deref(), folder.is_worktree) {
        (None, Some(branch), true) => Some(if t.zh {
            format!("无法检查工作树 {name}（分支 {branch}）中的未提交文件。")
        } else {
            format!("Could not check uncommitted files in worktree {name} ({branch}).")
        }),
        (None, _, _) => Some(if t.zh {
            format!("无法读取 {name} 中的未提交文件。")
        } else {
            format!("Could not check uncommitted files in {name}.")
        }),
        (Some(0), Some(branch), _) => Some(if t.zh {
            format!("工作树 {name}（分支 {branch}）")
        } else {
            format!("Worktree {name} (branch {branch})")
        }),
        (Some(0), None, _) => None,
        (Some(n), Some(branch), _) => Some(if t.zh {
            format!("工作树 {name}（分支 {branch}）中有 {n} 个未提交文件。")
        } else if n == 1 {
            format!("1 uncommitted file in worktree {name} ({branch}).")
        } else {
            format!("{n} uncommitted files in worktree {name} ({branch}).")
        }),
        (Some(n), None, true) => Some(if t.zh {
            format!("工作树 {name} 中有 {n} 个未提交文件。")
        } else if n == 1 {
            format!("1 uncommitted file in worktree {name}.")
        } else {
            format!("{n} uncommitted files in worktree {name}.")
        }),
        (Some(n), None, false) => Some(if t.zh {
            format!("{name} 中有 {n} 个未提交文件。")
        } else if n == 1 {
            format!("1 uncommitted file in {name}.")
        } else {
            format!("{n} uncommitted files in {name}.")
        }),
    }
}

fn running_work_label(item: &RunningWorkItem, t: Theme) -> String {
    let target = if item.name.trim().is_empty() {
        t.tr("Session", "会话")
    } else {
        item.name.as_str()
    };
    match item.kind.as_str() {
        "queued" => {
            let count = item.count;
            if t.zh {
                format!("排队中的消息（{count}）：{target}")
            } else {
                format!("Queued messages ({count}): {target}")
            }
        }
        "interrupted" => {
            if t.zh {
                format!("已中断的回复：{target}")
            } else {
                format!("Interrupted turn: {target}")
            }
        }
        "turn" => {
            if t.zh {
                format!("进行中的回复：{target}")
            } else {
                format!("Active turn: {target}")
            }
        }
        "waiting" => {
            let count = item.count.max(1);
            if t.zh {
                format!("待审批请求（{count}）：{target}")
            } else {
                format!("Pending approval ({count}): {target}")
            }
        }
        "command" => {
            if t.zh {
                format!("运行中的命令：{target}")
            } else {
                format!("Running command: {target}")
            }
        }
        "task" => {
            if t.zh {
                format!("后台任务：{target}")
            } else {
                format!("Background task: {target}")
            }
        }
        "subagent" => {
            if t.zh {
                format!("运行中的子智能体：{target}")
            } else {
                format!("Subagent: {target}")
            }
        }
        "scheduled" => {
            let count = item.count.max(1);
            if t.zh {
                format!("计划任务（{count}）：{target}")
            } else {
                format!("Scheduled job ({count}): {target}")
            }
        }
        _ => {
            if t.zh {
                format!("后台工作：{target}")
            } else {
                format!("Background work: {target}")
            }
        }
    }
}

fn warn_note(text: String, t: Theme) -> Div {
    row()
        .w_full()
        .items_start()
        .gap(px(8.))
        .px(px(10.))
        .py(px(8.))
        .rounded(px(8.))
        .bg(t.c("tone-amber").opacity(if t.dark { 0.16 } else { 0.10 }))
        .border_1()
        .border_color(t.c("tone-amber").opacity(if t.dark { 0.35 } else { 0.25 }))
        .child(
            div()
                .pt(px(1.5))
                .flex_shrink_0()
                .child(icon("Alert02Icon", 14., t.c("tone-amber"))),
        )
        .child(
            div()
                .min_w_0()
                .flex_1()
                .text_size(px(12.))
                .line_height(px(17.))
                .text_color(t.c("shell-ink"))
                .child(text),
        )
}

impl Workbench {
    /// Renders the protected session deletion confirmation dialog when open.
    /// Wire this in `shell.rs` wrapped in `crate::settings::themes::protected(...)`.
    pub(crate) fn render_session_delete_dialog(
        &self,
        w: f32,
        _h: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let dialog = self.session_delete_dialog()?;
        let t = self.theme;
        let narrow = w < 520.;
        let card_w = (w - 32.).clamp(280., 456.);

        let focus = window.use_keyed_state("session-delete-dialog-focus", cx, |window, cx| {
            let handle = cx.focus_handle();
            handle.focus(window, cx);
            handle
        });
        let focus_handle = focus.read(cx).clone();

        let title = dialog_title(dialog, t);
        let body = dialog_description(dialog, t);
        let folder_notes: Vec<String> = dialog
            .folders
            .iter()
            .filter_map(|folder| folder_warning_text(folder, t))
            .collect();
        let show_worktree_choices = dialog.has_solo_worktrees();
        let show_delete_branch = dialog.any_merged_solo_branch();
        let current_wt_choice = dialog.worktree_choice;
        let can_archive = dialog.can_archive && !dialog.is_draft;
        let inspecting = dialog.inspecting;

        let mut card = col()
            .id("session-delete-dialog")
            .role(Role::Dialog)
            .aria_label(title.clone())
            .w(px(card_w))
            .max_w_full()
            .p(px(18.))
            .gap(px(12.))
            .rounded(px(12.))
            .bg(t.c("popover"))
            .border_1()
            .border_color(t.c("border-default"))
            .shadow(dialog_shadow(t))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                row()
                    .gap(px(8.))
                    .child(icon("Delete02Icon", 16., t.c("danger")))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(px(14.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("shell-ink"))
                            .child(title),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(18.))
                    .text_color(t.c("shell-muted"))
                    .child(body),
            );

        if inspecting {
            card = card.child(
                div()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(t.c("bg-subtle"))
                    .text_size(px(12.))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "Checking uncommitted files, worktrees, and running work…",
                        "正在检查未提交文件、工作树与运行中的任务…",
                    )),
            );
        }

        for note in folder_notes {
            card = card.child(warn_note(note, t));
        }

        if !dialog.running_work.items.is_empty() {
            let mut list = col()
                .w_full()
                .gap(px(4.))
                .px(px(10.))
                .py(px(8.))
                .rounded(px(8.))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-ink"))
                        .child(t.tr("Pending or running work", "待处理或正在运行的工作")),
                );
            for item in &dialog.running_work.items {
                list = list.child(
                    div()
                        .text_size(px(11.5))
                        .line_height(px(16.))
                        .text_color(t.c("shell-muted"))
                        .child(format!("• {}", running_work_label(item, t))),
                );
            }
            card = card.child(list);
        }

        if dialog.running_work.unverified || dialog.inspect_failed {
            let msg = if dialog.running_work.items.is_empty() {
                t.tr(
                    "Could not verify whether work is still running. Deleting may stop active tasks.",
                    "未能核实是否仍有运行中的任务，删除可能会中止正在执行的工作。",
                )
            } else {
                t.tr(
                    "Some sessions could not be checked for running work. Deleting may stop additional tasks.",
                    "部分会话未能核实运行状态，删除可能会中止其他活动任务。",
                )
            };
            card = card.child(warn_note(msg.to_owned(), t));
        }

        if show_worktree_choices {
            let wt_summary: Vec<String> = dialog
                .worktrees
                .iter()
                .filter(|wt| wt.is_solo_removable())
                .map(|wt| {
                    if t.zh {
                        let status = if wt.clean_for_removal() {
                            if wt.merged {
                                "已合并且工作区干净"
                            } else {
                                "工作区干净"
                            }
                        } else {
                            "包含未提交或未推送更改"
                        };
                        format!("{}（{}，{}）", wt.folder_name, wt.branch, status)
                    } else {
                        let status = if wt.clean_for_removal() {
                            if wt.merged { "merged & clean" } else { "clean" }
                        } else {
                            "has uncommitted or unpushed work"
                        };
                        format!("{} ({}, {})", wt.folder_name, wt.branch, status)
                    }
                })
                .collect();
            let mut choices = col()
                .w_full()
                .gap(px(6.))
                .px(px(10.))
                .py(px(8.))
                .rounded(px(8.))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-ink"))
                        .child(t.tr("Worktree cleanup", "工作树处理")),
                );
            for line in wt_summary {
                choices = choices.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("shell-muted"))
                        .child(line),
                );
            }
            let mut options_row = row()
                .id("delete-worktree-choices")
                .role(Role::RadioGroup)
                .w_full()
                .flex_wrap()
                .gap(px(6.));
            let opts: Vec<(DeleteWorktreeChoice, &'static str)> = {
                let mut list = vec![
                    (
                        DeleteWorktreeChoice::None,
                        t.tr("Keep worktree", "保留工作树"),
                    ),
                    (
                        DeleteWorktreeChoice::KeepBranch,
                        t.tr("Remove folder", "移除目录"),
                    ),
                ];
                if show_delete_branch {
                    list.push((
                        DeleteWorktreeChoice::DeleteBranch,
                        t.tr("Remove folder & branch", "移除目录与分支"),
                    ));
                }
                list
            };
            for (idx, (choice, label)) in opts.into_iter().enumerate() {
                let selected = current_wt_choice == choice;
                options_row = options_row.child(
                    row()
                        .id(("delete-wt-choice", idx))
                        .role(Role::RadioButton)
                        .aria_toggled(selected.into())
                        .px(px(9.))
                        .py(px(5.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .text_size(px(11.5))
                        .border_1()
                        .when(selected, |el| {
                            el.bg(t.c("shell-select"))
                                .border_color(t.c("focus"))
                                .text_color(t.c("shell-ink"))
                                .font_weight(FontWeight::MEDIUM)
                        })
                        .when(!selected, |el| {
                            el.bg(t.c("popover"))
                                .border_color(t.c("border-default"))
                                .text_color(t.c("shell-muted"))
                                .hover(|s| s.bg(t.c("bg-hover")))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_delete_worktree_choice(choice, cx);
                        }))
                        .child(label),
                );
            }
            card = card.child(choices.child(options_row));
        }

        let cancel_btn = row()
            .id("delete-dialog-cancel")
            .role(Role::Button)
            .h(px(30.))
            .px(px(12.))
            .rounded(px(7.))
            .cursor_pointer()
            .border_1()
            .border_color(t.c("border-default"))
            .text_size(px(12.5))
            .text_color(t.c("shell-ink"))
            .hover(|s| s.bg(t.c("bg-hover")))
            .on_click(cx.listener(|this, _, _, cx| {
                this.dismiss_session_delete_dialog(cx);
            }))
            .child(t.tr("Cancel", "取消"));

        let confirm_label = if dialog.is_draft {
            t.tr("Discard draft", "放弃草稿")
        } else {
            t.tr("Delete", "删除")
        };
        let confirm_btn = crate::ui::test_target(row(), "delete-dialog-confirm")
            .id("delete-dialog-confirm")
            .role(Role::Button)
            .h(px(30.))
            .px(px(12.))
            .gap(px(6.))
            .rounded(px(7.))
            .bg(t.c("danger"))
            .text_size(px(12.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(gpui::white())
            .when(inspecting, |el| el.opacity(0.5))
            .when(!inspecting, |el| {
                el.cursor_pointer()
                    .hover(|s| s.opacity(0.9))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.confirm_session_delete(window, cx);
                    }))
            })
            .child(icon("Delete02Icon", 14., gpui::white()))
            .child(confirm_label);

        let archive_btn = can_archive.then(|| {
            row()
                .id("delete-dialog-archive")
                .role(Role::Button)
                .h(px(30.))
                .px(px(11.))
                .gap(px(6.))
                .rounded(px(7.))
                .cursor_pointer()
                .border_1()
                .border_color(t.c("border-default"))
                .text_size(px(12.5))
                .text_color(t.c("shell-ink"))
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.archive_instead_of_delete(window, cx);
                }))
                .child(icon("Archive01Icon", 14., t.c("icon-default")))
                .child(t.tr("Archive instead", "改为归档"))
        });

        let footer = if narrow {
            let mut stack = col().w_full().gap(px(8.));
            if let Some(archive) = archive_btn {
                stack = stack.child(row().w_full().justify_start().child(archive));
            }
            stack.child(
                row()
                    .w_full()
                    .justify_end()
                    .gap(px(8.))
                    .child(cancel_btn)
                    .child(confirm_btn),
            )
        } else {
            let mut bar = row().w_full().items_center().gap(px(8.));
            if let Some(archive) = archive_btn {
                bar = bar.child(archive);
            }
            bar.child(div().flex_1())
                .child(cancel_btn)
                .child(confirm_btn)
        };
        card = card.child(footer);

        Some(
            div()
                .id("session-delete-backdrop")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .p(px(16.))
                .bg(gpui::black().opacity(if t.dark { 0.55 } else { 0.25 }))
                .track_focus(&focus_handle)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.dismiss_session_delete_dialog(cx);
                    }),
                )
                .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    let stroke = &event.keystroke;
                    if matches_binding(stroke, "Esc") {
                        cx.stop_propagation();
                        window.prevent_default();
                        this.dismiss_session_delete_dialog(cx);
                    } else if matches_binding(stroke, "Enter") && !inspecting {
                        cx.stop_propagation();
                        window.prevent_default();
                        this.confirm_session_delete(window, cx);
                    }
                }))
                .child(card)
                .into_any_element(),
        )
    }
}

fn dialog_title(dialog: &DeleteDialogState, t: Theme) -> String {
    if dialog.is_draft {
        return t.tr("Discard draft?", "放弃草稿？").to_owned();
    }
    let count = dialog.targets.len();
    if count > 1 {
        if t.zh {
            format!("删除 {count} 个会话？")
        } else {
            format!("Delete {count} sessions?")
        }
    } else if t.zh {
        format!("删除“{}”？", dialog.primary_title)
    } else {
        format!("Delete “{}”?", dialog.primary_title)
    }
}

fn dialog_description(dialog: &DeleteDialogState, t: Theme) -> String {
    if dialog.is_draft {
        return t
            .tr(
                "This unsaved draft has text in the composer. Deleting it discards your unsent message.",
                "此未保存草稿包含输入框内容，删除后将丢弃未发送的消息。",
            )
            .to_owned();
    }
    let subs = dialog.descendant_count;
    if subs > 0 {
        if t.zh {
            format!("这将永久删除会话及其 {subs} 个子会话，无法撤销。")
        } else if subs == 1 {
            "This permanently deletes the session and its 1 sub-session.".to_owned()
        } else {
            format!("This permanently deletes the session and its {subs} sub-sessions.")
        }
    } else if dialog.targets.len() > 1 {
        t.tr(
            "This permanently deletes the selected sessions from Oinas.",
            "这将从 Oinas 中永久删除所选会话。",
        )
        .to_owned()
    } else {
        t.tr(
            "This permanently deletes this session from Oinas.",
            "这将从 Oinas 中永久删除此会话。",
        )
        .to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::live::sessions::delete::{DeleteWorktreeStake, RunningWorkSummary};

    fn theme(zh: bool) -> Theme {
        Theme {
            dark: false,
            zh,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }

    #[test]
    fn delete_dialog_copy_handles_draft_single_multi_subsessions_and_folder_stakes() {
        let en = theme(false);
        let zh = theme(true);

        let mut dlg = DeleteDialogState {
            targets: vec![1],
            roots: vec![1],
            primary_title: "Refactor auth".into(),
            is_draft: false,
            inspecting: false,
            descendant_count: 2,
            folders: vec![
                DeleteFolderStake {
                    folder_name: "repo".into(),
                    files: Some(0),
                    is_worktree: false,
                    branch: None,
                },
                DeleteFolderStake {
                    folder_name: "wt-auth".into(),
                    files: Some(3),
                    is_worktree: true,
                    branch: Some("kettu/auth".into()),
                },
                DeleteFolderStake {
                    folder_name: "mystery".into(),
                    files: None,
                    is_worktree: false,
                    branch: None,
                },
            ],
            running_work: RunningWorkSummary {
                items: vec![RunningWorkItem {
                    kind: "command".into(),
                    name: "cargo test".into(),
                    count: 0,
                }],
                unverified: false,
            },
            worktrees: vec![DeleteWorktreeStake {
                branch: "kettu/auth".into(),
                folder_name: "wt-auth".into(),
                exists: true,
                branch_exists: true,
                uncommitted: 0,
                unpushed: 0,
                merged: true,
                others_count: 0,
                inspect_failed: false,
            }],
            worktree_choice: DeleteWorktreeChoice::None,
            can_archive: true,
            inspect_failed: false,
        };

        assert_eq!(dialog_title(&dlg, en), "Delete “Refactor auth”?");
        assert_eq!(dialog_title(&dlg, zh), "删除“Refactor auth”？");
        assert!(dialog_description(&dlg, en).contains("2 sub-sessions"));
        assert!(dialog_description(&dlg, zh).contains("2 个子会话"));

        assert_eq!(folder_warning_text(&dlg.folders[0], en), None);
        assert!(
            folder_warning_text(&dlg.folders[1], en)
                .unwrap()
                .contains("3 uncommitted files in worktree wt-auth (kettu/auth)")
        );
        assert!(
            folder_warning_text(&dlg.folders[2], zh)
                .unwrap()
                .contains("无法读取 mystery")
        );
        assert!(running_work_label(&dlg.running_work.items[0], en).contains("cargo test"));
        dlg.folders[1].files = None;
        let queued = RunningWorkItem {
            kind: "queued".into(),
            name: "Refactor".into(),
            count: 2,
        };
        for t in [en, zh] {
            let warning = folder_warning_text(&dlg.folders[1], t).unwrap();
            assert!(warning.contains("wt-auth") && warning.contains("kettu/auth"));
            let label = running_work_label(&queued, t);
            assert!(label.contains("Refactor") && label.contains('2'));
        }

        dlg.targets = vec![1, 2, 3];
        dlg.descendant_count = 0;
        assert_eq!(dialog_title(&dlg, en), "Delete 3 sessions?");
        assert_eq!(dialog_title(&dlg, zh), "删除 3 个会话？");

        dlg.is_draft = true;
        assert_eq!(dialog_title(&dlg, en), "Discard draft?");
        assert_eq!(dialog_title(&dlg, zh), "放弃草稿？");
    }
}
