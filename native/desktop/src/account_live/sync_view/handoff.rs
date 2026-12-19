//! A peer is selected by index in the reviewed revision. Only the public
//! comparison code and the device label reach this view.
use super::*;
use crate::account_live::sync::{Direction, Transfer, TransferStatus};

impl Workbench {
    pub(super) fn handoff_panel(&self, s: &SyncSnapshot, cx: &mut Context<Self>) -> Option<Div> {
        let t = self.theme;
        let sync = &self.live_account.sync;
        let can_act = self.services_ready()
            && sync.pending_action().is_none()
            && sync.confirm().is_none()
            && !sync.restore_open();
        let rev = s.revision;
        let mut panel = col()
            .min_w_0()
            .gap(px(9.))
            .border_t(px(0.5))
            .border_color(t.c("border-subtle"))
            .px(px(16.))
            .py(px(12.))
            .text_size(px(t.ui - 1.))
            .line_height(px(18.))
            .text_color(t.c("shell-muted"));
        if let Some(transfer) = &s.handoff {
            let incoming = transfer.direction == Direction::Incoming;
            if transfer.status == TransferStatus::Pending {
                let (title, hint) = if incoming {
                    (
                        t.setting("sync.dialogs.key.incomingTitle"),
                        t.setting("sync.dialogs.key.incomingSubtitle")
                            .replace("{{via}}", &transfer.via)
                            .replace("{{device}}", &transfer.name),
                    )
                } else {
                    (
                        t.setting("sync.dialogs.key.waitingConfirm"),
                        t.setting("sync.dialogs.key.sasHintOutgoing")
                            .replace("{{device}}", &transfer.name),
                    )
                };
                panel = panel
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-strong"))
                            .child(title),
                    )
                    .child(div().child(hint))
                    .when(incoming, |el| {
                        el.child(t.setting("sync.dialogs.key.sasHintIncoming"))
                    })
                    .child(
                        div()
                            .rounded(px(8.))
                            .bg(t.c("bg-subtle"))
                            .p(px(10.))
                            .text_center()
                            .font_family("JetBrains Mono")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(20.))
                            .line_height(px(26.))
                            .text_color(t.c("shell-strong"))
                            .child(transfer.code.clone()),
                    );
                if incoming && can_act {
                    panel = panel.child(
                        row()
                            .justify_end()
                            .gap(px(8.))
                            .flex_wrap()
                            .child(ghost_btn(
                                t,
                                "sync-key-reject",
                                t.setting("sync.dialogs.key.rejectHandoff"),
                                cx,
                                move |app, _, cx| {
                                    app.dispatch_handoff(rev, Transfer::Reject, 0, cx)
                                },
                            ))
                            .child(primary_btn(
                                t,
                                "sync-key-approve",
                                t.setting("sync.dialogs.key.approveHandoff"),
                                None,
                                cx,
                                move |app, _, cx| {
                                    app.dispatch_handoff(rev, Transfer::Approve, 0, cx)
                                },
                            )),
                    );
                }
                return Some(panel);
            }
            if transfer.status == TransferStatus::Completed {
                return Some(
                    panel.child(
                        div()
                            .text_color(t.c("success"))
                            .child(t.setting("sync.dialogs.key.handoffDone")),
                    ),
                );
            }
            if !incoming {
                panel = panel.child(
                    div()
                        .text_color(t.c("settings-warn-ink"))
                        .child(t.setting("sync.dialogs.key.handoffFailed")),
                );
            }
        }
        let peers = s.handoff_peers.as_ref()?;
        panel = panel
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-strong"))
                    .child(t.setting("sync.dialogs.key.handoffFromPeerTitle")),
            )
            .child(div().child(t.setting(if peers.is_empty() {
                "sync.dialogs.key.noOnlinePeers"
            } else {
                "sync.dialogs.key.handoffFromPeerDesc"
            })));
        for (index, name) in peers.iter().enumerate() {
            panel = panel.child(
                row()
                    .w_full()
                    .gap(px(8.))
                    .flex_wrap()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_color(t.c("shell-strong"))
                            .child(name.clone()),
                    )
                    .when(can_act, |r| {
                        r.child(secondary_btn(
                            t,
                            ("sync-key-request", index),
                            t.setting("sync.dialogs.key.requestFromPeer"),
                            None,
                            cx,
                            move |app, _, cx| {
                                app.dispatch_handoff(rev, Transfer::Request, index, cx)
                            },
                        ))
                    }),
            );
        }
        Some(panel)
    }
}
