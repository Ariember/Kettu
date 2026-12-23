//! Same-account computers `connectAll` batch pairing and single-relay code matching for GPUI.
//! Never initiates real pairing automatically: every pairing request requires an explicit click.

use gpui::{Context, Div, FontWeight, SharedString, div, prelude::*, px};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    PairingMode, PairingPhase, PendingKind, RelayState, Snapshot, format_confirm_code,
    pairing_failure_message, platform_icon,
    view::{
        BannerTone, PillTone, ghost_btn, primary_btn, render_banner, secondary_btn, status_pill,
    },
};
use crate::{
    Workbench,
    settings::{SectionId, SubPage, controls::card},
    ui::{col, icon, row},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ConnectAllPhase {
    Connecting,
    Confirm,
    Added,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ConnectAllEntry {
    pub(crate) candidate_id: String,
    pub(crate) name: String,
    pub(crate) platform: String,
    pub(crate) pair_id: u64,
    pub(crate) phase: ConnectAllPhase,
    #[serde(default)]
    pub(crate) confirm_code: Option<String>,
    #[serde(default)]
    pub(crate) matched: bool,
    #[serde(default)]
    pub(crate) added_host_id: Option<String>,
    #[serde(default)]
    pub(crate) added_host_name: Option<String>,
    #[serde(default)]
    pub(crate) reason: Option<String>,
}

impl ConnectAllEntry {
    pub(crate) fn in_flight(&self) -> bool {
        matches!(
            self.phase,
            ConnectAllPhase::Connecting | ConnectAllPhase::Confirm
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ConnectAllBatch {
    #[serde(default)]
    pub(crate) group_code: Option<String>,
    #[serde(default)]
    pub(crate) entries: Vec<ConnectAllEntry>,
}

impl ConnectAllBatch {
    pub(crate) fn in_flight(&self) -> bool {
        self.entries.iter().any(ConnectAllEntry::in_flight)
    }

    pub(crate) fn any_confirm_unmatched(&self) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.phase == ConnectAllPhase::Confirm && !entry.matched)
    }

    pub(crate) fn counts(&self) -> (usize, usize, usize) {
        let added = self
            .entries
            .iter()
            .filter(|entry| entry.phase == ConnectAllPhase::Added)
            .count();
        let failed = self
            .entries
            .iter()
            .filter(|entry| {
                matches!(
                    entry.phase,
                    ConnectAllPhase::Failed | ConnectAllPhase::Cancelled
                )
            })
            .count();
        (added, failed, self.entries.len())
    }
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) show_individual: bool,
}

pub(crate) fn connect_all_payload(snapshot: &Snapshot) -> Option<Value> {
    if snapshot.identity.key_failed
        || snapshot.pairing.as_ref().is_some_and(|p| p.in_flight())
        || snapshot.connect_all.as_ref().is_some_and(|b| b.in_flight())
    {
        return None;
    }
    let relay = snapshot.relay.as_ref()?;
    if !relay.enabled || relay.state != RelayState::Ready || relay.candidates.len() < 2 {
        return None;
    }
    Some(json!({
        "action": "pairRelayAll",
        "revision": snapshot.revision,
    }))
}

pub(crate) fn match_pairing_payload(pair_id: u64, matched: bool) -> Value {
    json!({
        "action": "matchPairing",
        "pairId": pair_id,
        "match": matched,
    })
}

pub(crate) fn match_pairing_all_payload(matched: bool) -> Value {
    json!({
        "action": "matchPairingAll",
        "match": matched,
    })
}

impl Workbench {
    pub(crate) fn match_single_relay_pairing(
        &mut self,
        pair_id: u64,
        matched: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live_hosts.is_busy() {
            return;
        }
        self.request_hosts(
            match_pairing_payload(pair_id, matched),
            PendingKind::Mutation(None),
            cx,
        );
    }

    pub(crate) fn start_connect_all_relay(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.is_busy() {
            return;
        }
        let Some(payload) = self
            .live_hosts
            .snapshot
            .as_ref()
            .and_then(connect_all_payload)
        else {
            return;
        };
        self.live_hosts.connect_all.show_individual = false;
        self.live_hosts.confirm_ssh = None;
        self.live_hosts.confirm_remove = None;
        self.live_hosts.last_error = None;
        self.request_hosts(payload, PendingKind::Mutation(None), cx);
    }

    pub(crate) fn match_connect_all_entry(
        &mut self,
        pair_id: u64,
        matched: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live_hosts.is_busy() {
            return;
        }
        self.request_hosts(
            match_pairing_payload(pair_id, matched),
            PendingKind::Mutation(None),
            cx,
        );
    }

    pub(crate) fn match_connect_all_group(&mut self, matched: bool, cx: &mut Context<Self>) {
        if self.live_hosts.is_busy() {
            return;
        }
        self.request_hosts(
            match_pairing_all_payload(matched),
            PendingKind::Mutation(None),
            cx,
        );
    }

    pub(crate) fn cancel_connect_all(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.is_busy() {
            return;
        }
        self.request_hosts(
            json!({ "action": "cancelPairingAll" }),
            PendingKind::Mutation(None),
            cx,
        );
    }

    pub(crate) fn dismiss_connect_all(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.is_busy() {
            return;
        }
        self.live_hosts.connect_all.show_individual = false;
        self.request_hosts(
            json!({ "action": "dismissPairingAll" }),
            PendingKind::Mutation(None),
            cx,
        );
    }

    pub(crate) fn toggle_connect_all_individual(&mut self, cx: &mut Context<Self>) {
        self.live_hosts.connect_all.show_individual = !self.live_hosts.connect_all.show_individual;
        cx.notify();
    }

    pub(crate) fn render_connect_all_button(&self, cx: &mut Context<Self>) -> Option<Div> {
        let snapshot = self.live_hosts.snapshot.as_ref()?;
        connect_all_payload(snapshot)?;
        let count = snapshot.relay.as_ref()?.candidates.len();
        let t = self.theme;
        let label = t.setting("hosts.account.connectAll");
        let aria = t
            .setting("hosts.account.connectAllLabel")
            .replace("{{count}}", &count.to_string());
        let busy = self.live_hosts.is_busy();
        Some(
            row().child(
                primary_btn(
                    t,
                    "relay-connect-all",
                    label,
                    Some("Link01Icon"),
                    cx,
                    |this, _, cx| this.start_connect_all_relay(cx),
                )
                .aria_label(SharedString::from(aria))
                .when(busy, |el| el.opacity(0.5)),
            ),
        )
    }

    pub(crate) fn render_single_relay_match_actions(&self, cx: &mut Context<Self>) -> Option<Div> {
        let pairing = self.live_hosts.snapshot.as_ref()?.pairing.as_ref()?;
        if pairing.mode != PairingMode::Relay || pairing.phase != PairingPhase::Confirm {
            return None;
        }
        let t = self.theme;
        let pair_id = pairing.pair_id;
        let busy = self.live_hosts.is_busy();
        if pairing.matched {
            return Some(
                row()
                    .gap(px(6.))
                    .child(status_pill(
                        t,
                        PillTone::Success,
                        t.setting("hosts.account.pairAll.state.matched"),
                    ))
                    .child(ghost_btn(
                        t,
                        "relay-single-cancel-matched",
                        t.tr("Cancel", "取消"),
                        cx,
                        |this, _, cx| this.cancel_host_pairing(cx),
                    )),
            );
        }
        Some(
            row()
                .gap(px(6.))
                .child(
                    primary_btn(
                        t,
                        "relay-single-codes-match",
                        t.setting("hosts.account.pair.match"),
                        Some("CheckmarkCircle02Icon"),
                        cx,
                        move |this, _, cx| this.match_single_relay_pairing(pair_id, true, cx),
                    )
                    .when(busy, |el| el.opacity(0.5)),
                )
                .child(ghost_btn(
                    t,
                    "relay-single-codes-differ",
                    t.tr("Cancel", "取消"),
                    cx,
                    move |this, _, cx| this.match_single_relay_pairing(pair_id, false, cx),
                )),
        )
    }

    pub(crate) fn render_connect_all_panel(&self, cx: &mut Context<Self>) -> Option<Div> {
        let batch = self.live_hosts.snapshot.as_ref()?.connect_all.as_ref()?;
        let t = self.theme;
        let narrow = self.settings.narrow_page;
        let busy = self.live_hosts.is_busy();
        let in_flight = batch.in_flight();
        let (added, failed, total) = batch.counts();

        let title = if in_flight {
            t.setting("hosts.account.pairAll.title")
                .replace("{{count}}", &total.to_string())
        } else if added == total && failed == 0 {
            let key = if !t.zh && added == 1 {
                "hosts.account.pairAll.added_one"
            } else {
                "hosts.account.pairAll.added_other"
            };
            t.setting(key).replace("{{count}}", &added.to_string())
        } else if added > 0 {
            t.setting("hosts.account.pairAll.partial")
                .replace("{{added}}", &added.to_string())
                .replace("{{count}}", &total.to_string())
        } else {
            t.setting("hosts.account.pairAll.none").to_owned()
        };

        let mut header_actions = row().gap(px(6.));
        if in_flight {
            if batch.group_code.is_some() && batch.any_confirm_unmatched() {
                header_actions = header_actions.child(
                    primary_btn(
                        t,
                        "connect-all-match-group",
                        t.setting("hosts.account.pair.match"),
                        Some("CheckmarkCircle02Icon"),
                        cx,
                        |this, _, cx| this.match_connect_all_group(true, cx),
                    )
                    .when(busy, |el| el.opacity(0.5)),
                );
            }
            header_actions = header_actions.child(ghost_btn(
                t,
                "connect-all-cancel",
                t.tr("Cancel", "取消"),
                cx,
                |this, _, cx| this.cancel_connect_all(cx),
            ));
        } else {
            header_actions = header_actions.child(secondary_btn(
                t,
                "connect-all-done",
                t.setting("hosts.add.done"),
                None,
                cx,
                |this, _, cx| this.dismiss_connect_all(cx),
            ));
        }

        let detail = if !in_flight {
            None
        } else if batch.group_code.is_some() {
            if batch.any_confirm_unmatched() {
                Some(t.setting("hosts.account.pairAll.check"))
            } else {
                Some(t.setting("hosts.account.pairAll.matched"))
            }
        } else {
            Some(t.setting("hosts.account.pairAll.intro"))
        };

        let group_extra = batch.group_code.as_deref().map(|code| {
            let formatted = format_confirm_code(code);
            let show_each = self.live_hosts.connect_all.show_individual;
            row()
                .mt(px(6.))
                .flex_wrap()
                .gap(px(10.))
                .child(
                    div()
                        .px(px(12.))
                        .py(px(6.))
                        .rounded(px(8.))
                        .bg(t.c("bg-app"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .font_family("JetBrains Mono")
                        .text_size(px(t.ui + 6.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("shell-strong"))
                        .child(SharedString::from(formatted)),
                )
                .child(ghost_btn(
                    t,
                    "connect-all-toggle-each",
                    if show_each {
                        t.tr("Hide individual codes", "隐藏逐台验证码")
                    } else {
                        t.setting("hosts.account.pairAll.each")
                    },
                    cx,
                    |this, _, cx| this.toggle_connect_all_individual(cx),
                ))
                .into_any_element()
        });

        let mut list = card(t, false);
        let show_codes = batch.group_code.is_none() || self.live_hosts.connect_all.show_individual;
        for (idx, entry) in batch.entries.iter().enumerate() {
            let pair_id = entry.pair_id;
            let status_text = match entry.phase {
                ConnectAllPhase::Connecting => t
                    .setting("hosts.account.pairAll.state.connecting")
                    .to_owned(),
                ConnectAllPhase::Confirm if entry.matched => {
                    t.setting("hosts.account.pairAll.state.matched").to_owned()
                }
                ConnectAllPhase::Confirm => entry
                    .confirm_code
                    .as_deref()
                    .filter(|_| show_codes)
                    .map(|code| {
                        t.setting("hosts.account.codeLabel")
                            .replace("{{code}}", &format_confirm_code(code))
                    })
                    .unwrap_or_else(|| {
                        t.setting("hosts.account.pairAll.state.connecting")
                            .to_owned()
                    }),
                ConnectAllPhase::Added => t.setting("hosts.account.pairAll.state.added").to_owned(),
                ConnectAllPhase::Failed => entry
                    .reason
                    .as_deref()
                    .map(|r| pairing_failure_message(t, r).to_owned())
                    .unwrap_or_else(|| t.setting("hosts.account.pairAll.state.failed").to_owned()),
                ConnectAllPhase::Cancelled => t.tr("Cancelled", "已取消").to_owned(),
            };

            let end = match entry.phase {
                ConnectAllPhase::Confirm if !entry.matched && show_codes => row()
                    .gap(px(6.))
                    .child(secondary_btn(
                        t,
                        ("connect-all-match-one", idx),
                        t.setting("hosts.account.pair.match"),
                        None,
                        cx,
                        move |this, _, cx| this.match_connect_all_entry(pair_id, true, cx),
                    ))
                    .into_any_element(),
                ConnectAllPhase::Added => {
                    if let Some(added_id) = entry.added_host_id.clone() {
                        secondary_btn(
                            t,
                            ("connect-all-open-added", idx),
                            t.setting("hosts.account.pairAll.state.added"),
                            None,
                            cx,
                            move |this, _, cx| {
                                this.settings.open_section(SectionId::Remote);
                                this.settings.subpage = Some(SubPage::HostDetail(added_id.clone()));
                                this.ensure_remote_devices_loaded(&added_id, cx);
                                cx.notify();
                            },
                        )
                        .into_any_element()
                    } else {
                        status_pill(
                            t,
                            PillTone::Success,
                            t.setting("hosts.account.pairAll.state.added"),
                        )
                        .into_any_element()
                    }
                }
                ConnectAllPhase::Failed => status_pill(
                    t,
                    PillTone::Warning,
                    t.setting("hosts.account.pairAll.state.failed"),
                )
                .into_any_element(),
                ConnectAllPhase::Cancelled => {
                    status_pill(t, PillTone::Neutral, t.tr("Cancelled", "已取消"))
                        .into_any_element()
                }
                ConnectAllPhase::Confirm if entry.matched => status_pill(
                    t,
                    PillTone::Accent,
                    t.setting("hosts.account.pairAll.state.matched"),
                )
                .into_any_element(),
                _ => status_pill(
                    t,
                    PillTone::Neutral,
                    t.setting("hosts.account.pairAll.state.connecting"),
                )
                .into_any_element(),
            };

            let display_name = if entry.phase == ConnectAllPhase::Added {
                entry.added_host_name.as_deref().unwrap_or(&entry.name)
            } else {
                &entry.name
            };
            list = list.child(
                row()
                    .id(SharedString::from(format!(
                        "connect-all-entry-{}",
                        entry.candidate_id
                    )))
                    .px(px(14.))
                    .py(px(9.))
                    .gap(px(10.))
                    .when(idx > 0, |el| {
                        el.border_t(px(0.5)).border_color(t.c("border-subtle"))
                    })
                    .child(icon(
                        platform_icon(&entry.platform),
                        15.,
                        t.c("shell-muted"),
                    ))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(t.ui - 0.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-strong"))
                                    .child(SharedString::from(display_name.to_owned())),
                            )
                            .child(
                                div()
                                    .text_size(px(t.ui - 1.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(SharedString::from(status_text)),
                            ),
                    )
                    .child(end),
            );
        }

        Some(
            col()
                .gap(px(8.))
                .child(render_banner(
                    t,
                    narrow,
                    BannerTone {
                        bg: t.c("shell-accent-soft"),
                        border: t.c("border-subtle"),
                        fg: t.c("control-on"),
                        glyph: "Link01Icon",
                    },
                    &title,
                    detail,
                    group_extra,
                    header_actions,
                ))
                .child(list),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connect_all_batch_deserializes_and_guards_payload_eligibility() {
        let mut snap: Snapshot = serde_json::from_value(json!({
            "revision": 5,
            "hosts": [],
            "pairing": null,
            "relay": {
                "state": "ready",
                "enabled": true,
                "candidates": [
                    { "id": "cand-1", "name": "Alpha", "platform": "darwin" },
                    { "id": "cand-2", "name": "Beta", "platform": "linux" }
                ]
            }
        }))
        .unwrap();

        assert_eq!(
            connect_all_payload(&snap),
            Some(json!({ "action": "pairRelayAll", "revision": 5 }))
        );
        assert_eq!(
            match_pairing_payload(12, true),
            json!({ "action": "matchPairing", "pairId": 12, "match": true })
        );
        assert_eq!(
            match_pairing_all_payload(true),
            json!({ "action": "matchPairingAll", "match": true })
        );

        let batch: ConnectAllBatch = serde_json::from_value(json!({
            "groupCode": "482910",
            "entries": [
                {
                    "candidateId": "cand-1",
                    "name": "Alpha",
                    "platform": "darwin",
                    "pairId": 10,
                    "phase": "confirm",
                    "confirmCode": "111222",
                    "matched": false
                },
                {
                    "candidateId": "cand-2",
                    "name": "Beta",
                    "platform": "linux",
                    "pairId": 11,
                    "phase": "added",
                    "addedHostId": "bbbb",
                    "addedHostName": "Beta"
                }
            ]
        }))
        .unwrap();
        assert!(batch.in_flight());
        assert!(batch.any_confirm_unmatched());
        assert_eq!(batch.counts(), (1, 0, 2));

        // Active connect_all suppresses starting another batch.
        snap.connect_all = Some(batch);
        assert!(connect_all_payload(&snap).is_none());
    }
}
