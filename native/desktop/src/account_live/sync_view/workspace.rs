//! Workspace choices and revision-bound approvals. Host data never enters labels.
use super::super::collections::{Operation, Risk, Summary};
use super::*;

pub(super) fn risk_labels(t: Theme, risks: &[Risk]) -> String {
    risks
        .iter()
        .map(|risk| match risk {
            Risk::Relay => t.tr("Relay server", "中继服务器"),
            Risk::Credential => t.tr("Credential binding", "凭据绑定"),
            Risk::Webhook => t.tr("Webhook", "Webhook"),
            Risk::Forward => t.tr("Port forwarding", "端口转发"),
            Risk::Inbox => t.tr("File inbox", "文件收件箱"),
            Risk::Ssh => t.tr("SSH", "SSH"),
            Risk::Alias => t.tr("Host alias", "主机别名"),
            Risk::Executable => t.tr("Executable configuration", "可执行配置"),
        })
        .collect::<Vec<_>>()
        .join(if t.zh { "、" } else { ", " })
}

pub(super) fn label(t: Theme, choice: Decision) -> &'static str {
    match choice {
        Decision::Apply => t.tr("Apply changes", "应用变更"),
        Decision::Cancel => t.tr("Cancel", "取消"),
        Decision::Approve => t.tr("Approve", "批准"),
        Decision::Reject => t.tr("Reject", "拒绝"),
        Decision::Local => t.tr("Keep local", "保留本机"),
        Decision::Remote => t.setting("sync.dialogs.conflict.useRemote"),
        Decision::Both => t.setting("sync.dialogs.conflict.keepBoth"),
        Decision::Takeover => t.tr("Take over Bot", "接管 Bot"),
    }
}

pub(super) fn confirm_text(t: Theme, choice: Decision) -> &'static str {
    match choice {
   Decision::Approve=>t.tr("This configuration can run code on this computer. Approve only if you recognize the source and trust its content.","此配置可在本机运行代码。请仅在确认来源并信任其内容后批准。"),
   Decision::Reject=>t.tr("Discard this pending configuration without activating it on this computer.","丢弃待审批的配置，不在本机启用。"),
   Decision::Local=>t.tr("Keep your current local version. Its upload will be reviewed at the next sync.","保留当前本机版本，下次同步时再确认上传。"),
   Decision::Both=>t.tr("Keep the original local file and save the remote version as a new conflict copy. Review both before your next sync.","保留原始本机文件，将远端版本另存为新的冲突副本。请在下次同步前核对两份内容。"),
   Decision::Takeover=>t.tr("Restore this Bot here, then review the ownership change before publishing it. The previous copy pauses when the other computer syncs.","将备份中的 Bot 恢复至本机，复核后再发布接管变更。原电脑同步后将暂停原副本。"),
   Decision::Remote=>t.tr("Apply the cloud copy. Local snapshots exclude credentials. Check executable changes before continuing.","采用云端版本。请核实其中可能运行的代码。凭据不会加入本机快照。"),
   Decision::Apply=>t.tr("Apply the reviewed changes. New or edited items will require a fresh review.","只应用已复核的变更，新增或修改的项目需要重新确认。"),
   Decision::Cancel=>t.tr("Leave local and cloud copies unchanged.","保持本机和云端内容不变。"),
 }
}

pub(super) fn buttons<const N: usize>(
    t: Theme,
    revision: u64,
    index: usize,
    choices: [Decision; N],
    cx: &mut Context<Workbench>,
) -> Div {
    let mut actions = row().flex_wrap().gap(px(8.));
    for choice in choices {
        let id = match choice {
            Decision::Apply => "sync-review-apply",
            Decision::Cancel => "sync-review-cancel",
            Decision::Approve => "sync-review-approve",
            Decision::Reject => "sync-review-reject",
            Decision::Local => "sync-review-local",
            Decision::Remote => "sync-review-remote",
            Decision::Both => "sync-review-both",
            Decision::Takeover => "sync-review-takeover",
        };
        let on_select =
            move |this: &mut Workbench, window: &mut gpui::Window, cx: &mut Context<Workbench>| {
                if !this
                    .live_account
                    .sync
                    .snapshot()
                    .is_some_and(|s| s.revision == revision)
                {
                    return;
                }
                let change = SyncConfirm::Review(choice, index);
                this.stage_live_sync_confirm(change, window, cx);
                if matches!(choice, Decision::Cancel | Decision::Apply) {
                    this.confirm_live_sync_action(change, window, cx);
                }
            };
        actions = actions.child(match choice {
            Decision::Both => crate::settings::controls::primary_btn_small(
                t,
                (id, index),
                label(t, choice),
                true,
                cx,
                on_select,
            ),
            Decision::Local | Decision::Remote => crate::settings::controls::secondary_btn_small(
                t,
                (id, index),
                label(t, choice),
                None,
                cx,
                on_select,
            ),
            _ => secondary_btn(t, (id, index), label(t, choice), None, cx, on_select),
        });
    }
    actions
}

pub(super) fn pending(
    t: Theme,
    rows: crate::settings::controls::RowState<'_>,
    snap: &SyncSnapshot,
    can_decide: bool,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    let summary = snap.workspace.as_ref()?;
    if !summary.pending() && summary.deferred == 0 {
        return None;
    }

    let mut view = col().child(group_head(
        t,
        t.setting("sync.pending.group"),
        None,
        None,
        (!summary.approvals.is_empty()).then(|| t.setting("sync.pending.description")),
    ));
    let mut contents = card(t, false);
    if !summary.changes.is_empty() {
        let title = if summary.restoring {
            t.tr("Review snapshot changes", "复核快照恢复内容")
        } else {
            t.tr("Review sync changes", "复核同步内容")
        };
        contents = contents.child(setting_row(
            t,
            "sync-changes",
            rows,
            true,
            title,
            None,
            if can_decide {
                buttons(t, snap.revision, 0, [Decision::Cancel, Decision::Apply], cx)
            } else {
                div()
            },
        ));
        for change in &summary.changes {
            let direction = match change.operation {
                Operation::Receive => t.tr("Download", "下载"),
                Operation::RemoveLocal => t.tr("Delete locally", "本机删除"),
                Operation::Send => t.tr("Upload", "上传"),
                Operation::RemoveRemote => t.tr("Delete in cloud", "云端删除"),
            };
            let mut text = format!(
                "{} · {} × {}",
                change.collection.name(t),
                direction,
                change.count
            );
            if !change.risks.is_empty() {
                text.push_str(" · ");
                text.push_str(&risk_labels(t, &change.risks));
            }
            contents = contents.child(
                div()
                    .px(px(16.))
                    .pb(px(8.))
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-ink"))
                    .child(text),
            );
        }
    }
    for (items, is_gate) in [(&summary.approvals, true), (&summary.conflicts, false)] {
        if items.is_empty() {
            continue;
        }
        let revision = snap.revision;
        let (id, title, badge, tone, button, description) = if is_gate {
            let parts = [
                (Collection::Mcp, t.setting("sync.pending.partMcp")),
                (Collection::Plugins, t.setting("sync.pending.partPlugin")),
                (
                    Collection::Workflows,
                    t.setting("sync.pending.partWorkflow"),
                ),
            ]
            .into_iter()
            .filter_map(|(key, phrase)| {
                let count = items.iter().filter(|item| item.collection == key).count();
                (count > 0).then(|| phrase.replace("{{count}}", &count.to_string()))
            })
            .collect::<Vec<_>>()
            .join(" · ");
            (
                "pending-gate",
                t.setting("sync.pending.gateTitle"),
                t.setting("sync.pending.badgeTodo"),
                PillTone::Warning,
                primary_btn(
                    t,
                    "sync-gate-open",
                    t.setting("sync.pending.reviewGate"),
                    None,
                    cx,
                    move |this, window, cx| {
                        this.open_sync_review(DialogKind::Gate, revision, window, cx);
                    },
                ),
                parts,
            )
        } else {
            let detail = t
                .setting("sync.pending.conflictSummary")
                .replace(
                    "{{title}}",
                    &format!("{} · #{}", items[0].collection.name(t), items[0].reference),
                )
                .replace("{{remote}}", t.tr("another computer", "另一台电脑"));
            (
                "pending-conflicts",
                t.setting("sync.pending.conflictTitle"),
                t.setting("sync.pending.badgeDualCopy"),
                PillTone::Neutral,
                secondary_btn(
                    t,
                    "sync-conflicts-open",
                    t.setting("sync.pending.compareConflicts"),
                    None,
                    cx,
                    move |this, window, cx| {
                        this.compare_sync_changes(revision, window, cx);
                    },
                ),
                detail,
            )
        };
        let title = title.replace("{{count}}", &items.len().to_string());
        let label = col()
            .flex_1()
            .min_w_0()
            .gap(px(2.))
            .child(
                row()
                    .gap(px(6.))
                    .flex_wrap()
                    .child(
                        div()
                            .text_size(px(t.ui))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-strong"))
                            .child(title.clone()),
                    )
                    .child(status_pill(t, tone, badge)),
            )
            .child(
                div()
                    .text_size(px(t.ui - 1.))
                    .line_height(px(17.))
                    .text_color(t.c("shell-muted"))
                    .child(description),
            );
        #[cfg(feature = "visual-tests")]
        let button = button.relative().child(
            gpui::canvas(
                move |bounds, _, _| {
                    crate::visual_tests::record_target(
                        if is_gate {
                            "sync-gate-open"
                        } else {
                            "sync-conflicts-open"
                        },
                        bounds,
                    );
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        );
        let line = if rows.narrow {
            col()
                .py(px(12.))
                .px(px(14.))
                .gap(px(10.))
                .child(label.flex_none())
                .child(row().child(button))
        } else {
            row()
                .min_h(px(60.))
                .py(px(10.))
                .pl(px(16.))
                .pr(px(12.))
                .gap(px(24.))
                .child(label)
                .child(button.flex_none())
        };
        contents = contents.child(rows.apply(
            line.id(id),
            id,
            t,
            is_gate || summary.approvals.is_empty(),
            &title,
        ));
    }
    if summary.deferred > 0 {
        let count = summary.deferred;
        contents=contents.child(info_banner(t,"InformationCircleIcon","bg-subtle","shell-muted",
      if t.zh{format!("有 {count} 项尚未应用到本机。请检查项目映射、Bot 备份模式和本机权限后再同步。")}else{format!("{count} items could not be applied yet. Check local permissions, project mappings and Bot backup mode before syncing again.")},None));
    }
    view = view.child(contents);
    Some(view)
}

impl Workbench {
    pub(super) fn collection_rows(
        &self,
        snap: &SyncSnapshot,
        optional: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let t = self.theme;
        let rows = self.settings.row_state();
        let mut items = vec![];
        let Some(settings) = snap.preferences else {
            return items;
        };
        for key in Collection::ALL
            .into_iter()
            .filter(|key| key.optional() == optional)
        {
            if key == Collection::BotPersonasBackupOnly
                && !settings.collections.has(Collection::BotPersonas)
            {
                continue;
            }

            let available = snap.workspace.as_ref().is_some_and(|s| s.supports(key));
            let note = if !available {
                t.tr(
                    "The local service for this collection is unavailable.",
                    "此同步项所需的本机服务暂不可用。",
                )
            } else {
                key.description(t)
            };
            let control = if available || settings.collections.has(key) {
                self.preference_control(Choice::Collection(key), div(), cx)
            } else {
                status_pill(t, PillTone::Neutral, t.tr("Unavailable", "不可用")).into_any_element()
            };
            items.push(
                setting_row(
                    t,
                    key.row(),
                    rows,
                    optional && items.is_empty(),
                    key.name(t),
                    Some(note),
                    control,
                )
                .into_any_element(),
            );
            if key == Collection::BotPersonasBackupOnly
                && let Some(Summary {
                    remote_bots: count,
                    bot_handles,
                    ..
                }) = &snap.workspace
                && *count > 0
            {
                let title = t
                    .setting("sync.optional.remoteBotBackups.name")
                    .replace("{{count}}", &count.to_string());
                let mut backups = col().child(setting_row(
                    t,
                    "remote-bot-backups",
                    rows,
                    false,
                    &title,
                    Some(t.setting("sync.optional.remoteBotBackups.description")),
                    status_pill(t, PillTone::Neutral, t.tr("Backed up", "已备份")),
                ));
                let revision = snap.revision;
                let available = self.services_ready()
                    && !self.live_account.sync.is_busy()
                    && self.live_account.sync.confirm().is_none();
                for (index, handle) in bot_handles.iter().enumerate() {
                    let name = t
                        .setting("sync.optional.remoteBotBackups.takeoverAction")
                        .replace("{{name}}", &format!("@{handle}"))
                        .replace(
                            "{{host}}",
                            t.setting("sync.optional.remoteBotBackups.otherHost"),
                        );
                    backups = backups.child(
                        row()
                            .px(px(16.))
                            .pb(px(10.))
                            .when(available, |row| {
                                row.child(secondary_btn(
                                    t,
                                    ("sync-takeover", index),
                                    &name,
                                    None,
                                    cx,
                                    move |this, window, cx| {
                                        if this
                                            .live_account
                                            .sync
                                            .snapshot()
                                            .is_some_and(|s| s.revision == revision)
                                        {
                                            this.stage_live_sync_confirm(
                                                SyncConfirm::Review(Decision::Takeover, index),
                                                window,
                                                cx,
                                            );
                                        }
                                    },
                                ))
                            })
                            .when(!available, |row| {
                                row.text_size(px(t.ui - 1.))
                                    .text_color(t.c("shell-muted"))
                                    .child(format!("@{handle}"))
                            }),
                    );
                }
                items.push(backups.into_any_element());
            }
        }
        items
    }
}
