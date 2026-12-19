//! Persistent account-scoped switches are distinct from the one-run extras in
//! the manual confirmation. Turning a grant off never authorizes another run.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Choice {
    Master,
    Relay,
    AutoTrust,
    ExecutableGate,
    Settings,
    Client,
    Layout,
    Usage,
    Terminal,
    Collection(Collection),
}

impl Choice {
    fn value(self, p: &SyncPreferences) -> bool {
        match self {
            Self::Master => p.enabled,
            Self::Relay => p.relay_push,
            Self::AutoTrust => p.auto_trust_handoff.unwrap_or(false),
            Self::ExecutableGate => p.executable_gate.unwrap_or(true),
            Self::Settings => p.settings,
            Self::Client => p.client_prefs,
            Self::Layout => p.layout,
            Self::Usage => p.usage,
            Self::Terminal => p.terminal,
            Self::Collection(key) => p.collections.has(key),
        }
    }
    fn toggled(self, mut p: SyncPreferences) -> SyncPreferences {
        match self {
            Self::Master => p.enabled = !p.enabled,
            Self::Relay => p.relay_push = !p.relay_push,
            Self::AutoTrust => p.auto_trust_handoff = Some(!self.value(&p)),
            Self::ExecutableGate => p.executable_gate = Some(!self.value(&p)),
            Self::Settings => p.settings = !p.settings,
            Self::Client => p.client_prefs = !p.client_prefs,
            Self::Layout => p.layout = !p.layout,
            Self::Usage => p.usage = !p.usage,
            Self::Terminal => p.terminal = !p.terminal,
            Self::Collection(key) => p.collections.toggle(key),
        }
        if !p.settings {
            p.layout = false;
            p.terminal = false;
            if !p.client_prefs {
                p.usage = false;
            }
        }
        p
    }
    fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Master => t.setting("sync.status.masterName"),
            Self::Relay => t.setting("sync.backend.relayPushName"),
            Self::AutoTrust => t.setting("sync.crypto.autoTrustHandoffName"),
            Self::ExecutableGate => t.setting("sync.crypto.executableGateName"),
            Self::Settings => t.setting("sync.core.settings.name"),
            Self::Client => t.setting("sync.core.clientPrefs.name"),
            Self::Layout => t.tr(
                "App icon, sidebar pins and page order",
                "应用图标、侧边栏置顶位置与页面顺序",
            ),
            Self::Usage => t.tr("Usage display", "用量显示"),
            Self::Terminal => t.tr("Terminal font size", "终端字号"),
            Self::Collection(key) => key.name(t),
        }
    }
    fn id(self) -> &'static str {
        match self {
            Self::Master => "sync-enabled",
            Self::Relay => "sync-peer-push",
            Self::AutoTrust => "auto-trust-handoff",
            Self::ExecutableGate => "require-executable-gate",
            Self::Settings => "sync-general",
            Self::Client => "sync-client",
            Self::Layout => "sync-layout",
            Self::Usage => "sync-usage",
            Self::Terminal => "sync-terminal",
            Self::Collection(key) => key.row(),
        }
    }
}

pub(super) fn starter_choices(
    t: Theme,
    selection: super::super::sync::Starter,
    cx: &mut Context<Workbench>,
) -> Div {
    let mut panel = col().gap(px(8.));
    for (choice, value) in [
        (Choice::Settings, selection.settings),
        (Choice::Client, selection.client_prefs),
        (Choice::Collection(Collection::Themes), selection.themes),
    ] {
        let mut next = selection;
        match choice {
            Choice::Settings => next.settings = !value,
            Choice::Client => next.client_prefs = !value,
            _ if selection.offers_themes => next.themes = !value,
            _ => continue,
        }
        panel = panel.child(
            row()
                .gap(px(12.))
                .justify_between()
                .child(
                    div()
                        .text_size(px(t.ui))
                        .text_color(t.c("shell-strong"))
                        .child(choice.label(t)),
                )
                .child(capture_control(
                    choice.id(),
                    switch_btn(
                        t,
                        choice.id(),
                        value,
                        !next.valid(),
                        cx,
                        move |this, _, cx| this.edit_fresh_scope(selection, next, cx),
                    )
                    .aria_label(choice.label(t)),
                )),
        );
    }
    panel.child(row().child(ghost_btn(
        t,
        "sync-key-only",
        t.tr("Only create a key", "仅创建密钥"),
        cx,
        |this, window, cx| this.stage_live_sync_confirm(SyncConfirm::Create, window, cx),
    )))
}

pub(super) fn description(t: Theme, p: SyncPreferences) -> Div {
    let labels = [
        Choice::Settings,
        Choice::Client,
        Choice::Layout,
        Choice::Usage,
        Choice::Terminal,
        Choice::Relay,
        Choice::AutoTrust,
        Choice::ExecutableGate,
    ]
    .into_iter()
    .chain(Collection::ALL.into_iter().map(Choice::Collection))
    .filter(|domain| domain.value(&p))
    .map(|domain| domain.label(t))
    .collect::<Vec<_>>();
    div()
        .text_size(px(t.ui - 1.))
        .text_color(t.c("shell-strong"))
        .child(labels.join(if t.zh { "、" } else { ", " }))
}

impl Workbench {
    pub(super) fn preference_control(
        &self,
        choice: Choice,
        fallback: Div,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let state = &self.live_account.sync;
        let Some(snapshot) = state.snapshot() else {
            return fallback.into_any_element();
        };
        let Some(prefs) = snapshot.preferences else {
            return fallback.into_any_element();
        };
        let on = choice.value(&prefs);
        let disabled = !self.services_ready()
            || !self.relay_push_on_remote_page()
            || state.pending_action().is_some()
            || state.confirm().is_some()
            || (matches!(choice, Choice::Relay | Choice::AutoTrust)
                && !snapshot.relay_available
                && !on)
            || (choice == Choice::Master
                && !on
                && !prefs.settings
                && !prefs.client_prefs
                && prefs.collections.empty())
            || matches!(choice,Choice::Collection(key) if !on&&!snapshot.workspace.as_ref().is_some_and(|s|s.supports(key)));
        let next = choice.toggled(prefs);
        let revision = snapshot.revision;
        switch_btn(
            t,
            (choice.id(), 0usize),
            on,
            disabled,
            cx,
            move |this, window, cx| {
                if !this
                    .live_account
                    .sync
                    .snapshot()
                    .is_some_and(|s| s.revision == revision && s.preferences == Some(prefs))
                {
                    return;
                }
                let change = SyncConfirm::Configure(next);
                this.stage_live_sync_confirm(change, window, cx);
                // Disabling approval or backup-only mode can activate executable content.
                if (on
                    && !matches!(
                        choice,
                        Choice::ExecutableGate
                            | Choice::Collection(Collection::BotPersonasBackupOnly)
                    ))
                    || choice == Choice::ExecutableGate && !on
                    || !next.enabled
                {
                    this.confirm_live_sync_action(change, window, cx);
                }
            },
        )
        .aria_label(choice.label(t))
        .into_any_element()
    }

    pub(super) fn extra_preference_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(prefs) = self
            .live_account
            .sync
            .snapshot()
            .and_then(|s| s.preferences)
        else {
            return vec![];
        };
        let t = self.theme;
        [Choice::Layout, Choice::Usage, Choice::Terminal]
            .into_iter()
            .filter(|item| prefs.settings || (prefs.client_prefs && *item == Choice::Usage))
            .map(|choice| {
                setting_row(
                    t,
                    choice.id(),
                    self.settings.row_state(),
                    false,
                    choice.label(t),
                    None,
                    self.preference_control(choice, div(), cx),
                )
                .into_any_element()
            })
            .collect()
    }

    pub(crate) fn relay_sync_preferences(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        self.prepare_account_catalog(true, cx);
        if !self.relay_push_on_remote_page() {
            return None;
        }
        let t = self.theme;
        let state = &self.live_account.sync;
        let snap = state.snapshot()?;
        let msg = if snap.relay_failed {
            t.tr("The cloud sync finished, but a paired computer missed the notice. Sync manually on that computer.", "云同步已完成，但有配对电脑未收到通知。请在该电脑上手动同步。")
        } else if !snap.relay_available {
            t.tr(
                "This local host cannot send relay notifications.",
                "当前本机宿主不支持中继推送。",
            )
        } else if !snap.preferences.is_some_and(|prefs| prefs.enabled) {
            t.tr(
                "Turn on cloud sync to exchange encrypted change notices with paired computers.",
                "开启云同步后，可与在线配对电脑交换加密变更通知。",
            )
        } else {
            t.setting("sync.backend.relayPushDesc")
        };
        let mut panel = card(t, false).child(setting_row(
            t,
            "relay-push",
            self.settings.row_state(),
            true,
            t.setting("sync.backend.relayPushName"),
            Some(msg),
            self.preference_control(
                Choice::Relay,
                status_pill(t, PillTone::Neutral, t.tr("Unavailable", "暂不可用")),
                cx,
            ),
        ));
        if let Some(err) = state.request_error() {
            panel = panel.child(info_banner(
                t,
                "AlertCircleIcon",
                "settings-warn-bg",
                "settings-warn-ink",
                request_error_message(t, err).to_owned(),
                None,
            ));
        } else if let Some(problem @ (SyncProblem::Storage | SyncProblem::Permissions)) =
            snap.problem
        {
            panel = panel.child(info_banner(
                t,
                "AlertCircleIcon",
                "settings-warn-bg",
                "settings-warn-ink",
                problem_message(t, problem).to_owned(),
                None,
            ));
        }
        Some(
            col()
                .child(group_head(t, t.setting("sections.sync"), None, None, None))
                .child(panel),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn turning_desktop_off_never_widens_a_client_only_run() {
        let settings = SyncPreferences {
            enabled: true,
            relay_push: true,
            auto_trust_handoff: None,
            executable_gate: None,
            collections: Default::default(),
            settings: true,
            client_prefs: true,
            layout: true,
            usage: true,
            terminal: true,
        };
        let client = Choice::Settings.toggled(settings);
        assert!(client.client_prefs && client.usage && client.extras().client_only);
        assert!(!client.layout && !client.terminal && !client.settings);
        let none = Choice::Client.toggled(client);
        assert!(!none.usage && !none.client_prefs);
        let again = Choice::Settings.toggled(none);
        assert!(again.settings && !again.layout && !again.usage && !again.client_prefs);
    }
}
