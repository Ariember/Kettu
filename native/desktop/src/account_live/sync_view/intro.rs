//! Account sync has separate signed-out, key setup and active states.
use super::*;
use crate::Page;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Intro {
    SignedOut,
    FirstDevice,
}

pub(super) fn mode(input: &StatusViewInput<'_>, account: Option<&Account>) -> Option<Intro> {
    if input.remote
        || !input.connected
        || !input.account_loaded
        || !input.cloud
        || input.pending.is_some()
        || input.has_req_error
    {
        return None;
    }
    if !input.signed_in && matches!(account, Some(Account::SignedOut { .. })) {
        return Some(Intro::SignedOut);
    }
    if input.signed_in
        && input.snapshot.is_some_and(|s| {
            s.state == SyncHealth::NoKey
                && !s.has_key
                && s.revision > 0
                && matches!(s.problem, None | Some(SyncProblem::Key))
        })
    {
        return Some(Intro::FirstDevice);
    }
    None
}

pub(super) fn header(t: Theme, cx: &mut Context<Workbench>) -> Div {
    subpage_header(
        t,
        "back-from-live-cloud-sync",
        t.setting("sections.account"),
        t.setting("sections.sync"),
        t.setting("pages.sync"),
        cx,
        |this, window, cx| this.leave_live_cloud_sync(window, cx),
    )
}

fn boundary(t: Theme, title: &'static str, entries: &[&'static str], narrow: bool) -> Div {
    col()
        .min_w_0()
        .when(!narrow, |el| el.flex_1())
        .py(px(12.))
        .px(px(14.))
        .rounded(px(10.))
        .border(px(0.5))
        .border_color(t.c("border-strong"))
        .bg(t.c("bg-subtle"))
        .text_size(px(t.ui - 0.5))
        .line_height(px(20.))
        .text_color(t.c("text-secondary"))
        .child(
            div()
                .mb(px(5.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("text-primary"))
                .child(title),
        )
        .children(entries.iter().map(|&text| {
            row()
                .items_start()
                .child(div().w(px(17.)).flex_shrink_0().text_center().child("•"))
                .child(div().min_w_0().flex_1().child(text))
        }))
}

fn boundaries(t: Theme, narrow: bool) -> Div {
    let list = if narrow { col() } else { row().items_stretch() };
    list.gap(px(10.))
        .child(boundary(
            t,
            t.setting("sync.onboarding.syncedTitle"),
            &[
                t.setting("sync.onboarding.syncedItem1"),
                t.setting("sync.onboarding.syncedItem2"),
                t.setting("sync.onboarding.syncedItem3"),
                t.setting("sync.onboarding.syncedItem4"),
            ],
            narrow,
        ))
        .child(boundary(
            t,
            t.setting("sync.onboarding.localOnlyTitle"),
            &[
                t.setting("sync.onboarding.localOnlyItem1"),
                t.setting("sync.onboarding.localOnlyItem2"),
                t.setting("sync.onboarding.localOnlyItem3"),
                t.setting("sync.onboarding.localOnlyItem4"),
            ],
            narrow,
        ))
}

fn heading(t: Theme, mode: Intro) -> Div {
    let (glyph, title, description) = match mode {
        Intro::SignedOut => (
            "CloudUploadIcon",
            t.setting("sync.free.signedOutTitle"),
            t.setting("sync.free.signedOutDesc"),
        ),
        Intro::FirstDevice => (
            "Shield01Icon",
            t.setting("sync.onboarding.title"),
            t.setting("sync.onboarding.description"),
        ),
    };
    row()
        .items_start()
        .gap(px(12.))
        .child(
            row()
                .justify_center()
                .size(px(34.))
                .flex_shrink_0()
                .rounded(px(9.))
                .bg(t.c("bg-subtle"))
                .border(px(0.5))
                .border_color(t.c("border-strong"))
                .child(icon(glyph, 18., t.c("text-primary"))),
        )
        .child(
            col()
                .min_w_0()
                .flex_1()
                .gap(px(3.))
                .child(
                    div()
                        .text_size(px(t.ui + 1.))
                        .line_height(px(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-primary"))
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(t.ui))
                        .line_height(px(19.))
                        .text_color(t.c("text-secondary"))
                        .child(description),
                ),
        )
}

pub(super) fn render(this: &Workbench, mode: Intro, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let rows = this.settings.row_state();
    let actions = row().flex_wrap().gap(px(8.));
    let actions = match mode {
        Intro::SignedOut => {
            let relay = this.guest_relay_action(cx);
            let missing_relay = relay.is_none();
            actions
                .child(
                    crate::ui::test_target(div(), "settings-sync-sign-in").child(primary_btn(
                        t,
                        "sync-sign-in",
                        t.setting("sync.free.signInAction"),
                        None,
                        cx,
                        |app, window, cx| app.leave_live_cloud_sync(window, cx),
                    )),
                )
                .children(relay)
                .when(this.page_available(Page::Marketplace), |el| {
                    el.child(secondary_btn(
                        t,
                        "sync-browse-plugins",
                        t.setting("sync.free.browsePlugins"),
                        None,
                        cx,
                        |app, window, cx| app.open_channel_plugins(window, cx),
                    ))
                })
                .when(missing_relay, |el| el.child(this.manage_sync_relays(cx)))
        }
        Intro::FirstDevice => actions
            .child(capture_control(
                "sync-onboard-start",
                primary_btn(
                    t,
                    "live-sync-create",
                    t.setting("sync.onboarding.startFresh"),
                    Some("Key01Icon"),
                    cx,
                    |app, window, cx| app.stage_enable_fresh(window, cx),
                ),
            ))
            .child(capture_control(
                "sync-onboard-peer",
                secondary_btn(
                    t,
                    "live-sync-request-key",
                    t.setting("sync.onboarding.handoffFromPeer"),
                    None,
                    cx,
                    |app, window, cx| app.open_key_peers(window, cx),
                ),
            ))
            .child(secondary_btn(
                t,
                "live-sync-restore",
                t.setting("sync.onboarding.restoreWithCode"),
                None,
                cx,
                |app, window, cx| app.open_live_sync_restore(window, cx),
            )),
    };
    let intro = col()
        .id("live-sync-host-state")
        .pt(px(18.))
        .px(px(18.))
        .pb(px(16.))
        .gap(px(14.))
        .child(heading(t, mode))
        .children(action_error(t, &this.live_account.sync, Target::Onboarding))
        .when(this.live_account.sync.dialog.is_none(), |el| {
            el.children(action_error(t, &this.live_account.sync, Target::Key))
        })
        .child(actions)
        .when(mode == Intro::SignedOut, |el| {
            el.when_some(this.guest_relay_issue(), |el, reason| {
                el.child(
                    div()
                        .text_color(t.c("settings-warn-ink"))
                        .text_size(px(t.ui - 1.))
                        .child(reason),
                )
            })
        })
        .when(mode == Intro::FirstDevice, |el| {
            el.child(boundaries(t, rows.narrow))
        });
    let page = col()
        .child(header(t, cx))
        .child(card(t, false).mt(px(20.)).child(rows.apply(
            intro,
            "live-sync-host-state",
            t,
            true,
            t.setting("sections.sync"),
        )));
    match mode {
        Intro::SignedOut => page
            .child(group_head(
                t,
                t.setting("sync.free.availableGroup"),
                None,
                None,
                None,
            ))
            .child(this.free_storage_group(cx)),
        Intro::FirstDevice => page
            .when(this.live_account.backends.has_choices(), |el| {
                el.child(this.sync_storage_group(cx))
            })
            .child(group_head(
                t,
                t.setting("sync.onboarding.howKeyGroup"),
                None,
                None,
                None,
            ))
            .child(
                card(t, false)
                    .child(setting_row(
                        t,
                        "sync-key-handoff",
                        rows,
                        true,
                        t.setting("sync.onboarding.way1Title"),
                        Some(t.setting("sync.onboarding.way1Desc")),
                        status_pill(t, PillTone::Neutral, t.setting("sync.onboarding.way1Badge")),
                    ))
                    .child(setting_row(
                        t,
                        "live-sync-key-state",
                        rows,
                        false,
                        t.setting("sync.onboarding.way2Title"),
                        Some(t.setting("sync.onboarding.way2Desc")),
                        status_pill(t, PillTone::Neutral, t.setting("sync.onboarding.way2Badge")),
                    )),
            ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account_live::sync::parse_sync_snapshot;

    #[test]
    fn intro_only_replaces_the_status_when_an_action_can_actually_start() {
        let signed_out = Account::SignedOut {
            reason: None,
            failure: None,
            manage_devices: false,
        };
        let mut state = StatusViewInput {
            remote: false,
            connected: true,
            account_loaded: true,
            cloud: true,
            signed_in: false,
            pending: None,
            snapshot: None,
            has_req_error: false,
        };
        assert_eq!(mode(&state, Some(&signed_out)), Some(Intro::SignedOut));
        assert_eq!(mode(&state, Some(&Account::SigningIn)), None);
        state.remote = true;
        assert_eq!(mode(&state, Some(&signed_out)), None);
        state.remote = false;
        state.cloud = false;
        assert_eq!(mode(&state, Some(&signed_out)), None);
        state.cloud = true;
        state.signed_in = true;
        let no_key = parse_sync_snapshot(serde_json::json!({
            "action":"sync", "state":"no-key", "hasKey":false,"revision":1,
        }))
        .unwrap();
        state.snapshot = Some(&no_key);
        assert_eq!(mode(&state, None), Some(Intro::FirstDevice));
        state.pending = Some(SyncAction::Create);
        assert_eq!(mode(&state, None), None);
        state.pending = None;
        let failed = SyncSnapshot {
            problem: Some(SyncProblem::VaultNotEmpty),
            ..no_key.clone()
        };
        state.snapshot = Some(&failed);
        assert_eq!(mode(&state, None), None);
        let ready = SyncSnapshot {
            state: SyncHealth::Ready,
            has_key: true,
            ..no_key.clone()
        };
        state.snapshot = Some(&ready);
        assert_eq!(mode(&state, None), None);
    }
}
