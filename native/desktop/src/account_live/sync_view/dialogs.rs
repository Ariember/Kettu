//! Sensitive sync actions are scoped to one account revision. Document
//! previews are requested explicitly and live only for the comparison.
use super::super::collections::{Documents, Item};
use super::super::comparison::{Comparison, Pair, Snippet};
use super::*;
use crate::settings::controls::ghost_btn_small;

fn heading(t: Theme, title: &'static str, description: impl Into<SharedString>) -> Div {
    col()
        .gap(px(4.))
        .flex_none()
        .child(
            div()
                .text_size(px(t.ui + 2.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("shell-strong"))
                .child(title),
        )
        .child(
            div()
                .text_size(px(t.ui))
                .line_height(px(19.))
                .text_color(t.c("shell-muted"))
                .child(description.into()),
        )
}

fn dismiss(t: Theme, label: &'static str, cx: &mut Context<Workbench>) -> gpui::Stateful<Div> {
    secondary_btn(
        t,
        "sync-dialog-close",
        label,
        None,
        cx,
        |this, window, cx| {
            this.close_sync_dialog(window, cx);
        },
    )
}

fn key_footer(t: Theme, switch_to: Option<DialogKind>, cx: &mut Context<Workbench>) -> Div {
    row()
        .flex_wrap()
        .justify_between()
        .gap(px(8.))
        .child(div().when_some(switch_to, |slot, next| {
            let restore = next == DialogKind::Restore;
            let (target, id, label) = if restore {
                (
                    "sync-restore-instead",
                    "sync-switch-restore",
                    t.setting("sync.dialogs.key.switchToRestore"),
                )
            } else {
                (
                    "sync-peer-instead",
                    "sync-switch-peer",
                    t.setting("sync.dialogs.key.switchToHandoff"),
                )
            };
            slot.child(capture_control(
                target,
                ghost_btn_small(t, id, label, cx, move |this, window, cx| {
                    if restore {
                        this.open_live_sync_restore(window, cx)
                    } else {
                        this.open_key_peers(window, cx)
                    }
                }),
            ))
        }))
        .child(dismiss(t, t.setting("sync.dialogs.key.done"), cx))
}

fn surface(t: Theme) -> Div {
    col()
        .flex_none()
        .min_w_0()
        .px(px(13.))
        .py(px(11.))
        .gap(px(8.))
        .rounded(px(10.))
        .bg(t.c("bg-subtle"))
        .border(px(0.5))
        .border_color(t.c("border-strong"))
}

fn gate_row(
    t: Theme,
    item: &Item,
    revision: u64,
    index: usize,
    selected: bool,
    cx: &mut Context<Workbench>,
) -> gpui::Stateful<Div> {
    let (kind,note)=match item.collection {
        Collection::Mcp => (t.setting("sync.dialogs.gate.kindMcp"), t.setting("sync.dialogs.gate.noteMcp")),
        Collection::Plugins => (t.setting("sync.dialogs.gate.kindPlugin"), t.tr("This plugin can run native code on this computer. Only approve it if you trust the source.","此插件可在本机运行原生代码。仅在信任其来源时批准。")),
        _ => (t.setting("sync.dialogs.gate.kindWorkflow"),t.setting("sync.dialogs.gate.noteWorkflow")),
    };
    let name = format!("{kind} · #{}", item.reference);
    let checkbox = row()
        .size(px(16.))
        .justify_center()
        .flex_none()
        .rounded(px(4.))
        .border_1()
        .border_color(t.c(if selected {
            "shell-switch-on"
        } else {
            "border-strong"
        }))
        .bg(t.c(if selected {
            "shell-switch-on"
        } else {
            "shell-card"
        }))
        .when(selected, |mark| {
            mark.child(icon("Tick02Icon", 12., t.c("on-fill")))
        });
    let label = col()
        .flex_1()
        .min_w_0()
        .gap(px(5.))
        .child(
            row()
                .flex_wrap()
                .gap(px(6.))
                .child(div().font_weight(FontWeight::SEMIBOLD).child(name.clone()))
                .child(status_pill(
                    t,
                    PillTone::Warning,
                    t.setting("sync.pending.badgeTodo"),
                )),
        )
        .child(
            div()
                .text_color(t.c("shell-muted"))
                .text_size(px(t.ui - 1.))
                .line_height(px(17.))
                .child(note),
        );
    let row = surface(t)
        .id(("sync-gate-entry", index))
        .role(gpui::Role::CheckBox)
        .aria_label(name)
        .aria_toggled(selected.into())
        .focusable()
        .tab_stop(true)
        .cursor_pointer()
        .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
        .hover(|s| s.bg(t.c("shell-hover")))
        .on_click(cx.listener(move |this, _, _, cx| this.choose_gate_item(revision, index, cx)))
        .child(
            row()
                .items_start()
                .gap(px(10.))
                .child(checkbox)
                .child(label),
        );
    #[cfg(feature = "visual-tests")]
    let row = row.relative().child(
        gpui::canvas(
            move |bounds, _, _| {
                crate::visual_tests::record_target(&format!("sync-gate-entry-{index}"), bounds);
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0(),
    );
    row
}

fn gate(
    t: Theme,
    snap: &SyncSnapshot,
    selected: u32,
    connected: bool,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    let items = &snap.workspace.as_ref()?.approvals;
    let revision = snap.revision;
    let mut body = col().gap(px(10.)).child(heading(
        t,
        t.setting("sync.dialogs.gate.title"),
        t.setting("sync.dialogs.gate.description")
            .replace("{{count}}", &items.len().to_string()),
    ));
    for (i, item) in items.iter().enumerate() {
        body = body.child(gate_row(t, item, revision, i, selected & (1 << i) != 0, cx));
    }
    let enabled = connected && selected != 0;
    let reject = secondary_btn(
        t,
        "sync-decline-selected",
        t.setting("sync.dialogs.gate.rejectSelected"),
        None,
        cx,
        move |this, window, cx| {
            if enabled {
                this.resolve_gate_items(revision, Decision::Reject, selected, window, cx);
            }
        },
    )
    .when(!enabled, |el| el.opacity(0.45).cursor_default());
    let approve = primary_btn(
        t,
        "sync-approve-selected",
        &t.setting("sync.dialogs.gate.approveSelected")
            .replace("{{count}}", &selected.count_ones().to_string()),
        None,
        cx,
        move |this, window, cx| {
            if enabled {
                this.resolve_gate_items(revision, Decision::Approve, selected, window, cx);
            }
        },
    )
    .when(!enabled, |el| el.opacity(0.45).cursor_default());
    Some(
        body.child(
            row()
                .flex_none()
                .flex_wrap()
                .mt(px(8.))
                .gap(px(8.))
                .justify_end()
                .child(reject)
                .child(div().flex_1())
                .child(dismiss(t, t.setting("sync.dialogs.gate.later"), cx))
                .child(approve),
        ),
    )
}

fn snippet_text(t: Theme, sample: Option<&Snippet>, index: usize) -> Div {
    let Some(sample) = sample else {
        return div().text_color(t.c("shell-muted")).child(t.tr(
            "This text is hidden because it may contain sensitive information.",
            "内容可能含敏感信息，已隐藏。",
        ));
    };
    // Keep untrusted document text inert. Do not parse links or Markdown.
    col()
        .min_w_0()
        .gap(px(4.))
        .child(
            div()
                .id(("sync-comparison-body", index))
                .max_h(px(180.))
                .overflow_y_scroll()
                .max_w_full()
                .font_family("JetBrains Mono")
                .line_height(px(17.))
                .text_color(t.c("text-primary"))
                .child(sample.text.clone()),
        )
        .when(sample.truncated, |el| {
            el.child(
                div()
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("Preview truncated", "仅显示部分内容")),
            )
        })
}

fn document_details(t: Theme, docs: Documents, index: usize, pair: Option<&Pair>) -> Div {
    let mut panels = row().flex_wrap().gap(px(8.)).mt(px(6.)).items_start();
    for (side, (label, bytes, lines, at, sample)) in [
        (
            t.tr("Local version", "本机版本"),
            docs.local_bytes,
            docs.local_lines,
            docs.local_at,
            pair.and_then(|p| p.local.as_ref()),
        ),
        (
            t.tr("Remote version", "远端版本"),
            docs.remote_bytes,
            docs.remote_lines,
            docs.remote_at,
            pair.and_then(|p| p.remote.as_ref()),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let body = if pair.is_some() {
            snippet_text(t, sample, index * 2 + side)
        } else {
            div().child(if t.zh {
                format!("{lines} 行 · {bytes} 字节")
            } else {
                format!("{lines} lines · {bytes} bytes")
            })
        };
        panels = panels.child(
            col()
                .min_w(px(215.))
                .max_w_full()
                .flex_1()
                .gap(px(5.))
                .py(px(9.))
                .px(px(10.))
                .bg(t.c("bg-surface"))
                .rounded(px(8.))
                .shadow(vec![
                    gpui::BoxShadow::new(px(0.), px(0.), t.c("border-strong"))
                        .spread_radius(px(0.5))
                        .inset(),
                ])
                .text_size(px(t.ui - 1.5))
                .child(
                    row()
                        .justify_between()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(div().font_weight(FontWeight::MEDIUM).child(label))
                        .child(
                            div()
                                .text_color(t.c("shell-muted"))
                                .child(format_timestamp_short(at, t)),
                        ),
                )
                .child(body),
        );
    }
    panels
}

fn conflicts(
    t: Theme,
    snap: &SyncSnapshot,
    comparison: &Comparison,
    connected: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let revision = snap.revision;
    let items = snap
        .workspace
        .as_ref()
        .map_or(&[][..], |s| s.conflicts.as_slice());
    let mut body = col().gap(px(10.)).child(heading(
        t,
        t.setting("sync.dialogs.conflict.title"),
        t.setting("sync.dialogs.conflict.description"),
    ));
    if items.is_empty() {
        body = body.child(
            div()
                .text_color(t.c("shell-muted"))
                .child(t.setting("sync.dialogs.conflict.noConflicts")),
        );
    }
    match comparison {
        Comparison::Pending { .. } => {
            body = body.child(
                div()
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("Loading local comparison…", "正在读取本机的冲突副本…")),
            )
        }
        Comparison::Failed => {
            body = body.child(div().text_color(t.c("settings-warn-ink")).child(t.tr(
                "The comparison could not be verified. Refresh sync status and compare again.",
                "无法验证对比内容，请刷新同步状态后重新对比。",
            )))
        }
        _ => {}
    }
    for (i, item) in items.iter().enumerate() {
        let label = format!("{} · #{}", item.collection.name(t), item.reference);
        let pair = comparison.pair(i);
        let (tone, badge) = match (item.documents, item.collection) {
            (Some(_), Collection::Workflows) => (
                PillTone::Warning,
                t.setting("sync.dialogs.conflict.badgeWorkflow"),
            ),
            (Some(_), Collection::CommandsRoles) => (
                PillTone::Warning,
                t.setting("sync.dialogs.conflict.badgeCommand"),
            ),
            _ => (PillTone::Neutral, t.setting("sync.pending.badgeDualCopy")),
        };
        let mut item_card =
            surface(t).child(
                row()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(icon("File02Icon", 14., t.c("shell-muted")))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(label))
                    .child(status_pill(t, tone, badge))
                    .when_some(pair, |line, pair| {
                        line.child(
                            div()
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("shell-muted"))
                                .child(t.setting("sync.dialogs.conflict.occurredAt").replace(
                                    "{{age}}",
                                    &status::age(t, pair.detected_at, now_ms()),
                                )),
                        )
                    }),
            );
        if let Some(details) = item.documents {
            item_card = item_card.child(document_details(t, details, i, pair));
        }
        if !item.risks.is_empty() {
            item_card = item_card.child(
                div()
                    .text_color(t.c("settings-warn-ink"))
                    .child(workspace::risk_labels(t, &item.risks)),
            );
        }
        if connected
            && (item.documents.is_none()
                || !matches!(comparison, Comparison::Pending { .. } | Comparison::Failed))
        {
            let buttons = if item.documents.is_some() {
                workspace::buttons(
                    t,
                    revision,
                    i,
                    [Decision::Local, Decision::Remote, Decision::Both],
                    cx,
                )
            } else {
                workspace::buttons(t, revision, i, [Decision::Local, Decision::Remote], cx)
            };
            item_card = item_card.child(buttons.justify_end());
        }
        body = body.child(item_card);
    }
    let max = MAX_BACKUPS.to_string();
    body = body.child(
        div().mt(px(8.)).font_weight(FontWeight::SEMIBOLD).child(
            t.setting("sync.dialogs.conflict.snapshotsTitle")
                .replace("{{max}}", &max),
        ),
    );
    if snap.backups.is_empty() {
        body = body.child(
            div()
                .text_color(t.c("shell-muted"))
                .child(t.setting("sync.dialogs.conflict.noSnapshots")),
        );
    }
    for (index, backup) in snap.backups.iter().enumerate() {
        let description = format!(
            "{} · {}",
            format_timestamp_short(backup.created_at, t),
            usage_size(backup.size_bytes)
        );
        body = body.child(
            surface(t).child(
                row()
                    .flex_wrap()
                    .gap(px(8.))
                    .justify_between()
                    .child(div().text_size(px(t.ui - 1.)).child(description))
                    .when(connected, |line| {
                        line.child(secondary_btn(
                            t,
                            ("sync-rollback", index),
                            t.setting("sync.dialogs.conflict.restoreSnapshot"),
                            None,
                            cx,
                            move |this, window, cx| {
                                let Some(current) = this
                                    .live_account
                                    .sync
                                    .snapshot()
                                    .filter(|s| s.revision == revision)
                                else {
                                    return;
                                };
                                let extras = current
                                    .preferences
                                    .filter(|p| !p.collections.empty())
                                    .map(|p| {
                                        let mut extras = p.extras();
                                        if !p.settings {
                                            extras.usage = false;
                                        }
                                        extras
                                    })
                                    .unwrap_or_default();
                                this.stage_live_sync_confirm(
                                    SyncConfirm::Rollback(index, extras),
                                    window,
                                    cx,
                                );
                            },
                        ))
                    }),
            ),
        );
    }
    body.child(
        row()
            .flex_none()
            .gap(px(8.))
            .flex_wrap()
            .justify_between()
            .mt(px(8.))
            .child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(
                        t.setting("sync.dialogs.conflict.snapshotCount")
                            .replace("{{count}}", &snap.backups.len().to_string())
                            .replace("{{max}}", &max),
                    ),
            )
            .child(dismiss(t, t.setting("sync.dialogs.conflict.close"), cx)),
    )
}

impl Workbench {
    pub(crate) fn sync_dialog(&self, cx: &mut Context<Self>) -> Option<Div> {
        let t = self.theme;
        let state = &self.live_account.sync;
        let dialog = state.dialog.as_ref()?;
        let snap = state.snapshot().filter(|s| s.revision == dialog.revision)?;
        let connected = self.services_ready()
            && !self.is_remote_workspace()
            && self.live_sync_context().eligible_for_actions()
            && !state.is_busy();
        let (title, width, body) = match dialog.kind {
            DialogKind::Gate => (
                t.setting("sync.dialogs.gate.title"),
                560.,
                gate(t, snap, dialog.selected, connected, cx)?,
            ),
            DialogKind::Conflicts => (
                t.setting("sync.dialogs.conflict.title"),
                610.,
                conflicts(
                    t,
                    snap,
                    if connected || self.demo {
                        &dialog.comparison
                    } else {
                        &Comparison::None
                    },
                    connected,
                    cx,
                ),
            ),
            DialogKind::Reset if snap.reset_review => (
                t.setting("sync.danger.confirmTitle"),
                420.,
                col()
                    .gap(px(16.))
                    .child(heading(
                        t,
                        t.setting("sync.danger.confirmTitle"),
                        t.setting("sync.danger.confirmDescription"),
                    ))
                    .child(
                        row()
                            .gap(px(8.))
                            .justify_end()
                            .flex_wrap()
                            .child(dismiss(t, t.setting("sync.dialogs.cancel"), cx))
                            .when(
                                self.services_ready()
                                    && state.can_dispatch(
                                        SyncAction::ResetVault,
                                        self.live_sync_context(),
                                    ),
                                |buttons| {
                                    let revision = snap.revision;
                                    buttons.child(crate::settings::controls::danger_btn(
                                        t,
                                        "sync-reset-submit",
                                        t.setting("sync.danger.confirmAction"),
                                        true,
                                        cx,
                                        move |this, window, cx| {
                                            this.request_vault_reset(revision, true, window, cx)
                                        },
                                    ))
                                },
                            ),
                    ),
            ),
            DialogKind::Reset => return None,
            DialogKind::Confirm => (
                t.setting("sections.sync"),
                440.,
                confirm_panel(t, state.confirm()?, cx),
            ),
            DialogKind::Receive => (
                t.setting("sync.dialogs.key.title"),
                560.,
                col()
                    .gap(px(14.))
                    .child(heading(
                        t,
                        t.setting("sync.dialogs.key.title"),
                        t.setting("sync.dialogs.key.description"),
                    ))
                    .when(snap.has_key, |el| {
                        el.child(info_banner(
                            t,
                            "AlertCircleIcon",
                            "settings-warn-bg",
                            "settings-warn-ink",
                            t.setting("sync.dialogs.key.receiveWarn").to_owned(),
                            None,
                        ))
                    })
                    .child(
                        surface(t).child(self.handoff_panel(snap, cx).unwrap_or_else(|| {
                            div()
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("shell-muted"))
                                .child(t.setting("sync.dialogs.key.noOnlinePeers"))
                        })),
                    )
                    .child(key_footer(
                        t,
                        ((!snap.has_key
                            || matches!(
                                snap.problem,
                                Some(SyncProblem::Key | SyncProblem::Generation)
                            ))
                            && snap.handoff.as_ref().is_none_or(|h| {
                                h.status != super::super::sync::TransferStatus::Pending
                            }))
                        .then_some(DialogKind::Restore),
                        cx,
                    )),
            ),
            DialogKind::Transfer => (
                t.setting("sync.dialogs.key.title"),
                560.,
                col()
                    .gap(px(14.))
                    .child(heading(
                        t,
                        t.setting("sync.dialogs.key.title"),
                        t.setting("sync.dialogs.key.description"),
                    ))
                    .child(
                        surface(t).child(heading(
                            t,
                            t.setting("sync.dialogs.key.handoffToNewTitle"),
                            if snap
                                .preferences
                                .is_some_and(|p| p.auto_trust_handoff == Some(true))
                            {
                                t.setting("sync.crypto.autoTrustHandoffDesc")
                            } else {
                                t.setting("sync.dialogs.key.handoffToNewDesc")
                            },
                        )),
                    )
                    .child(self.handoff_panel(snap, cx).unwrap_or_else(|| {
                        div()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-muted"))
                            .child(t.setting("sync.dialogs.key.waitingNewDeviceHint"))
                    }))
                    .child(row().justify_end().child(dismiss(
                        t,
                        t.setting("sync.dialogs.key.done"),
                        cx,
                    ))),
            ),
            DialogKind::Restore => (
                t.setting("sync.dialogs.key.title"),
                560.,
                col()
                    .gap(px(12.))
                    .child(heading(
                        t,
                        t.setting("sync.dialogs.key.title"),
                        t.setting("sync.dialogs.key.description"),
                    ))
                    .child(restore_panel(
                        t,
                        state.restore_input()?,
                        state.draft_error(),
                        cx,
                    ))
                    .child(key_footer(
                        t,
                        (!snap.has_key || snap.handoff_peers.is_some())
                            .then_some(DialogKind::Receive),
                        cx,
                    )),
            ),
        };
        let panel = col()
            .id("sync-dialog")
            .role(gpui::Role::Dialog)
            .aria_label(title)
            .track_focus(&dialog.focus)
            .w_full()
            .max_w(px(width))
            .max_h_full()
            .overflow_y_scroll()
            .p(px(20.))
            .rounded(px(14.))
            .bg(t.c("popover"))
            .shadow(crate::ui::dialog_shadow(t))
            .text_size(px(t.ui))
            .line_height(px(19.))
            .text_color(t.c("shell-strong"))
            .children(
                Target::for_dialog(dialog.kind)
                    .and_then(|target| action_error(t, state, target))
                    .map(|err| err.mb(px(10.))),
            )
            .child(body);
        Some(
            div()
                .absolute()
                .inset_0()
                .p(px(12.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(crate::settings::themes::radius("radius-modal", 12.)
                    * 4.
                    / 3.))
                .bg(gpui::black().opacity(if t.dark { 0.44 } else { 0.22 }))
                .child(
                    div()
                        .id("sync-dialog-scrim")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .on_any_mouse_down(|_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        }),
                )
                .child(panel.occlude()),
        )
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn gate_selection(&self) -> Option<u32> {
        self.live_account
            .sync
            .dialog
            .as_ref()
            .filter(|d| d.kind == DialogKind::Gate)
            .map(|d| d.selected)
    }
}
