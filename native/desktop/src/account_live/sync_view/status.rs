use super::*;
use crate::settings::controls::secondary_btn_small;

pub(super) fn age(t: Theme, at: i64, now: i64) -> String {
    let minutes = now.saturating_sub(at).max(0) / 60_000;
    let (key, count) = match minutes {
        0 => return t.setting("sync.age.justNow").to_owned(),
        1..=59 => ("sync.age.minutesAgo", minutes),
        60..=1439 => ("sync.age.hoursAgo", minutes / 60),
        _ => ("sync.age.daysAgo", minutes / 1440),
    };
    t.setting(key).replace("{{count}}", &count.to_string())
}

fn percent(used: u64, total: Option<u64>) -> u8 {
    let Some(total) = total.filter(|n| *n != 0 && used != 0) else {
        return 0;
    };
    ((used as f64 / total as f64) * 100.)
        .round()
        .clamp(2., 100.) as u8
}

fn format_bytes(bytes: u64) -> String {
    let mut value = bytes as f64;
    let mut unit = "B";
    for next in ["KB", "MB", "GB", "TB"] {
        if value < 1024. {
            break;
        }
        unit = next;
        value /= 1024.;
    }
    let rounded = if value >= 100. {
        value.round()
    } else {
        (value * 10.).round() / 10.
    };
    format!("{rounded} {unit}")
}

fn meter(t: Theme, used: u64, total: Option<u64>) -> Div {
    let label = match total.filter(|n| *n > 0) {
        Some(total) => format!("{} / {}", format_bytes(used), format_bytes(total)),
        None => format_bytes(used),
    };
    row()
        .gap(px(10.))
        .min_w(px(170.))
        .child(
            div()
                .flex_1()
                .min_w(px(40.))
                .h(px(5.))
                .rounded_full()
                .bg(t.c("bg-subtle"))
                .border_color(t.c("border-strong"))
                .border_1()
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .rounded_full()
                        .w(gpui::relative(f32::from(percent(used, total)) / 100.))
                        .bg(t.c("switch-on")),
                ),
        )
        .child(
            div()
                .text_size(px(t.ui - 1.))
                .text_color(t.c("shell-muted"))
                .child(label),
        )
}

impl Workbench {
    pub(super) fn quota_row(&self, snap: &SyncSnapshot) -> Option<gpui::Stateful<Div>> {
        let t = self.theme;
        let used = snap.used_bytes?;
        let desc = if let Some(stats) = snap.statistics {
            t.setting("sync.status.quotaDesc")
                .replace("{{objects}}", &stats.objects.to_string())
                .replace("{{domains}}", &stats.domains.to_string())
        } else {
            t.tr(
                "Storage reported by the vault at the last sync.",
                "上次同步时云端密文库返回的用量。",
            )
            .to_owned()
        };
        Some(setting_row(
            t,
            "live-sync-quota",
            self.settings.row_state(),
            false,
            t.setting("sync.status.quotaName"),
            Some(&desc),
            meter(t, used, snap.quota_bytes),
        ))
    }

    pub(super) fn sync_master(
        &self,
        snap: &SyncSnapshot,
        prefs: SyncPreferences,
        fallback: &'static str,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let t = self.theme;
        let sync = &self.live_account.sync;
        let busy = sync.is_busy();
        let enabled = self.services_ready()
            && sync.can_dispatch(SyncAction::SyncNow, self.live_sync_context())
            && (prefs.settings || prefs.client_prefs || !prefs.collections.empty())
            && sync.confirm().is_none()
            && !sync.restore_open();
        let label = if let Some(at) = snap.last_sync_at
            && snap.state == SyncHealth::Ready
            && !snap.relay_failed
            && prefs.enabled
            && !busy
            && sync.request_error().is_none()
            && self.services_ready()
        {
            let text = if prefs.relay_push && snap.relay_available {
                t.setting("sync.status.syncedWithRelay")
            } else {
                t.setting("sync.status.syncedCloudOnly")
            };
            text.replace("{{age}}", &age(t, at, now_ms()))
        } else {
            fallback.to_owned()
        };
        let dot = if busy {
            "shell-accent"
        } else if sync.has_error() || snap.relay_failed {
            "danger"
        } else if prefs.enabled && self.services_ready() {
            "success"
        } else {
            "shell-faint"
        };
        let row_state = self.settings.row_state();
        let title = t.setting("sync.status.masterName");
        let revision = snap.revision;
        let pro = matches!(self.live_account.account(), Some(Account::SignedIn(p))
            if p.plan.as_deref().is_some_and(|plan| plan.eq_ignore_ascii_case("pro")));
        let heading = col()
            .min_w_0()
            .when(row_state.narrow, |h| h.w_full())
            .when(!row_state.narrow, |h| h.flex_1())
            .child(
                row()
                    .gap(px(6.))
                    .flex_wrap()
                    .child(
                        div()
                            .text_size(px(t.ui))
                            .line_height(px(20.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-strong"))
                            .child(title),
                    )
                    .when(pro, |r| {
                        r.child(status_pill(
                            t,
                            PillTone::Accent,
                            t.setting("sync.badges.pro"),
                        ))
                    }),
            )
            .child(
                row()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_shrink_0()
                            .size(px(6.))
                            .rounded_full()
                            .bg(t.c(dot)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .text_size(px(t.ui - 1.))
                            .line_height(px(16.))
                            .text_color(t.c("shell-muted"))
                            .child(label),
                    ),
            );
        let key_mismatch = snap.has_key
            && matches!(
                snap.problem,
                Some(SyncProblem::Key | SyncProblem::Generation)
            );
        let buttons = row()
            .gap(px(8.))
            .flex_shrink_0()
            .when(key_mismatch && self.services_ready() && !busy, |r| {
                r.child(primary_btn(
                    t,
                    "live-sync-replace-key",
                    t.setting("sync.status.replaceKey"),
                    Some("Key01Icon"),
                    cx,
                    |this, window, cx| this.open_live_sync_restore(window, cx),
                ))
            })
            .child(
                secondary_btn_small(
                    t,
                    "live-sync-now",
                    t.setting("sync.status.syncNow"),
                    Some("RefreshIcon"),
                    cx,
                    move |this, window, cx| {
                        if enabled
                            && this
                                .live_account
                                .sync
                                .snapshot()
                                .is_some_and(|s| s.revision == revision)
                        {
                            this.dispatch_sync_now(prefs.extras(), window, cx);
                        }
                    },
                )
                .when(!enabled, |button| {
                    button.opacity(0.45).cursor_default().tab_stop(false)
                }),
            )
            .child(self.preference_control(Choice::Master, div(), cx));
        let base = if row_state.narrow {
            col().px(px(14.)).py(px(12.)).gap(px(10.))
        } else {
            row()
                .min_h(px(60.))
                .pl(px(16.))
                .pr(px(12.))
                .py(px(10.))
                .gap(px(24.))
                .justify_between()
        };
        let id = "live-sync-host-state";
        row_state.apply(
            base.id(id).child(heading).child(buttons),
            id,
            t,
            true,
            title,
        )
    }

    pub(super) fn sync_key_actions(&self, snap: &SyncSnapshot, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let revision = snap.revision;
        let enabled = self.services_ready()
            && self
                .live_account
                .sync
                .can_dispatch(SyncAction::Copy, self.live_sync_context());
        row()
            .gap(px(8.))
            .flex_wrap()
            .child(
                secondary_btn_small(
                    t,
                    "live-sync-copy",
                    t.setting("sync.dialogs.key.copyCode"),
                    Some("Key01Icon"),
                    cx,
                    move |this, window, cx| {
                        if enabled
                            && this
                                .live_account
                                .sync
                                .snapshot()
                                .is_some_and(|s| s.revision == revision)
                        {
                            this.dispatch_sync_direct(SyncAction::Copy, window, cx);
                        }
                    },
                )
                .when(!enabled, |button| {
                    button.opacity(0.45).cursor_default().tab_stop(false)
                }),
            )
            .when(snap.relay_available, |buttons| {
                buttons.child(ghost_btn(
                    t,
                    "sync-key-handoff",
                    t.setting("sync.crypto.transferToNew"),
                    cx,
                    move |this, window, cx| {
                        this.open_sync_review(DialogKind::Transfer, revision, window, cx)
                    },
                ))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quota_and_age_follow_the_electron_boundaries() {
        assert_eq!(percent(1, Some(10_000)), 2);
        assert_eq!(percent(1, None), 0);
        assert_eq!(percent(0, Some(1)), 0);
        assert_eq!(percent(10, Some(1)), 100);
        assert_eq!(format_bytes(1024 * 150 + 768), "151 KB");
        assert_eq!(format_bytes(1536), "1.5 KB");
        let t = Theme {
            zh: true,
            dark: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        assert_eq!(age(t, 0, 59_999), "刚刚");
        assert_eq!(age(t, 0, 60_000), "1 分钟前");
        assert_eq!(age(t, 0, 3_600_000), "1 小时前");
        assert_eq!(age(Theme { zh: false, ..t }, 0, 86_400_000), "1 d ago");
    }
}
