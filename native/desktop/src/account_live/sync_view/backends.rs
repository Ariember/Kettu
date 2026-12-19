//! The backend selector is local to a profile. A reviewed row index is the
//! only part of a destination that can be sent back to the host.
use super::*;
use crate::{
    Page,
    account_live::sync::AccountScope,
    settings::{
        SectionId,
        controls::{inline_select_menu_enabled, select_trigger},
    },
};
use gpui::Window;
use serde::Deserialize;
use serde_json::{Value, json};

const MENU: &str = "sync-storage-menu";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Official,
    Relay,
    Plugin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Reason {
    MissingAccessKey,
    SyncUnsupported,
    ProbeFailed,
}

impl Reason {
    fn message(self, t: Theme) -> &'static str {
        t.setting(match self {
            Self::MissingAccessKey => "sync.backend.ownRelayMissingKey",
            Self::SyncUnsupported => "sync.backend.ownRelayUnsupported",
            Self::ProbeFailed => "sync.backend.ownRelayProbeFailed",
        })
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    kind: Kind,
    name: String,
    hint: Option<String>,
    reason: Option<Reason>,
}

impl Entry {
    fn label(&self, t: Theme) -> &str {
        if self.kind == Kind::Official {
            t.setting("sync.backend.officialOption")
        } else {
            &self.name
        }
    }
    fn hint(&self, t: Theme) -> Option<&str> {
        self.reason.map(|r| r.message(t)).or(self.hint.as_deref())
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Menu {
    action: String,
    revision: u64,
    selected: Option<usize>,
    relay_push: bool,
    items: Vec<Entry>,
}

impl Menu {
    fn parse(data: &Value) -> Option<Self> {
        data.get("selected")?;
        let menu = Self::deserialize(data).ok()?;
        (menu.action == "syncBackends"
            && menu.revision > 0
            && menu.items.first()?.kind == Kind::Official
            && menu.selected.is_none_or(|i| i < menu.items.len())
            && menu.items.iter().enumerate().all(|(index, row)| {
                (row.kind == Kind::Official) == (index == 0)
                    && (row.kind == Kind::Relay || row.reason.is_none())
                    && (index == 0 || !row.name.trim().is_empty())
                    && !row.name.contains(char::is_control)
                    && row.name.len() <= 1024
                    && row
                        .hint
                        .as_ref()
                        .is_none_or(|h| h.len() <= 2048 && !h.contains('\0'))
            }))
        .then_some(menu)
    }
    fn chosen(&self) -> Option<&Entry> {
        self.selected.and_then(|i| self.items.get(i))
    }
    fn request(&self, op: Edit) -> Option<Value> {
        match op {
            Edit::Change(i)
                if self.selected != Some(i)
                    && self.items.get(i).is_some_and(|row| row.reason.is_none()) =>
            {
                Some(json!({"action":"syncBackends","index":i,"revision":self.revision}))
            }
            Edit::Relay if self.selected == Some(0) => Some(
                json!({"action":"syncBackends","relayPush":!self.relay_push,"revision":self.revision}),
            ),
            Edit::List => Some(json!({"action":"syncBackends"})),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Edit {
    List,
    Relay,
    Change(usize),
}

#[derive(Default)]
pub(in crate::account_live) struct Picker {
    owner: Option<(AccountScope, bool)>,
    epoch: Option<usize>,
    menu: Option<Menu>,
    pending: Option<(usize, u32, Edit)>,
    failed: bool,
    preview_relay: Option<bool>,
}

impl Picker {
    pub(in crate::account_live) fn external(&self) -> bool {
        self.menu
            .as_ref()
            .and_then(Menu::chosen)
            .is_some_and(|c| c.kind != Kind::Official)
    }
    pub(in crate::account_live) fn has_choices(&self) -> bool {
        self.menu
            .as_ref()
            .is_some_and(|m| m.items.len() > 1 || m.selected.is_none())
            || self.failed
    }
    pub(in crate::account_live) fn changing(&self) -> bool {
        self.pending.is_some_and(|(_, _, e)| e != Edit::List)
    }
    fn request(&self, e: Edit) -> Option<Value> {
        if self.pending.is_some() {
            return None;
        }
        if e == Edit::List {
            return Some(json!({"action":"syncBackends"}));
        }
        self.menu.as_ref()?.request(e)
    }
    fn receive(&mut self, id: usize, token: u32, result: &Result<Value, String>) -> Option<bool> {
        let (_, _, op) = self
            .pending
            .take_if(|(row, t, _)| *t != 0 && *row == id && *t == token)?;
        let next = result.as_ref().ok().and_then(Menu::parse).filter(|m| {
            self.menu
                .as_ref()
                .is_none_or(|previous| m.revision > previous.revision)
                && match op {
                    Edit::List => true,
                    Edit::Change(index) => m.selected == Some(index),
                    Edit::Relay => self
                        .menu
                        .as_ref()
                        .is_some_and(|p| p.relay_push != m.relay_push),
                }
        });
        self.failed = next.is_none();
        let next = match next {
            Some(next) => next,
            None => return Some(false),
        };
        // The initial account status already covers official storage. A
        // newly discovered external destination needs its own key status.
        let previous = self.menu.as_ref().map_or(Some(0), |m| m.selected);
        let refresh = op != Edit::List || previous != next.selected;
        self.menu = Some(next);
        Some(refresh)
    }
}

impl Workbench {
    #[cfg(feature = "visual-tests")]
    pub(crate) fn sync_storage_capture_state(&self) -> Option<(usize, bool, bool)> {
        let picker = &self.live_account.backends;
        if picker.failed || picker.pending.is_some() || self.live_account.sync.is_busy() {
            return None;
        }
        Some((
            picker.menu.as_ref()?.selected?,
            self.live_account.sync.snapshot().is_some(),
            self.settings.open_menu == Some(MENU),
        ))
    }

    pub(in crate::account_live) fn reconcile_backend_owner(&mut self) {
        let cloud = self.settings.use_kettu_cloud;
        let owner = match self.live_account.account() {
            Some(Account::SignedIn(profile)) if cloud => {
                Some((AccountScope::from_email(&profile.email), true))
            }
            Some(Account::SignedOut { .. }) => Some((AccountScope::None, cloud)),
            Some(_) if !cloud => Some((AccountScope::None, false)),
            _ => None,
        };
        let state = &mut self.live_account.backends;
        if state.owner != owner {
            *state = Picker {
                owner,
                ..Default::default()
            };
            if self.settings.open_menu == Some(MENU) {
                self.settings.open_menu = None;
            }
        }
    }

    pub(super) fn load_sync_backends(&mut self, cx: &mut Context<Self>) {
        self.reconcile_backend_owner();
        let picker = &self.live_account.backends;
        if self.live.is_some()
            && !self.is_remote_workspace()
            && self.services_ready()
            && picker.owner.is_some()
            && picker.pending.is_none()
            && picker.epoch != Some(self.settings.scroll_epoch)
        {
            self.request_backend_change(Edit::List, cx)
        }
    }

    fn request_backend_change(&mut self, op: Edit, cx: &mut Context<Self>) {
        if self.demo && op == Edit::Relay {
            let preview = &mut self.live_account.backends.preview_relay;
            *preview = Some(!preview.unwrap_or(true));
            cx.notify();
            return;
        }
        if self.live.is_none()
            || self.is_remote_workspace()
            || !self.services_ready()
            || self.live_account.backends.owner.is_none()
            || op != Edit::List && self.live_account.sync.is_busy()
        {
            return;
        }
        let Some(data) = self.live_account.backends.request(op) else {
            return;
        };
        let id = self.active;
        let token = self.send_service("account", id, data, cx);
        let state = &mut self.live_account.backends;
        state.epoch = Some(self.settings.scroll_epoch);
        state.pending = token.map(|token| (id, token, op));
        state.failed = token.is_none();
        cx.notify();
    }

    pub(in crate::account_live) fn receive_sync_backends(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(refresh) = self.live_account.backends.receive(id, token, result) else {
            return false;
        };
        if refresh {
            self.settings.open_menu = None;
            self.invalidate_live_sync(Some(window), cx);
            self.load_live_sync(cx);
        }
        cx.notify();
        true
    }

    fn manage_sync_relays(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let t = self.theme;
        ghost_btn(
            t,
            "manage-sync-relays",
            t.setting("sync.backend.manageRelay"),
            cx,
            |app, window, cx| {
                app.leave_live_cloud_sync(window, cx);
                app.settings.open_section(SectionId::Remote);
                app.flash_setting("remote-own-relay", cx);
            },
        )
    }

    fn browse_sync_plugins(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        if self.page_available(Page::Marketplace) && !self.is_remote_workspace() {
            ghost_btn(
                t,
                "sync-browse-marketplace",
                t.setting("sync.free.openMarketplace"),
                cx,
                |app, window, cx| app.open_channel_plugins(window, cx),
            )
            .into_any_element()
        } else {
            status_pill(t, PillTone::Neutral, t.tr("Unavailable", "暂不可用")).into_any_element()
        }
    }

    pub(super) fn guest_relay_action(&self, cx: &mut Context<Self>) -> Option<Div> {
        let t = self.theme;
        let menu = self.live_account.backends.menu.as_ref()?;
        let relays = menu
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.kind == Kind::Relay)
            .collect::<Vec<_>>();
        let (index, relay) = relays
            .iter()
            .find(|(_, r)| r.reason.is_none())
            .or_else(|| relays.first())
            .copied()?;
        let label = if relays.len() > 1 {
            t.setting("sync.free.useOwnRelayNamed")
                .replace("{{relay}}", &relay.name)
        } else {
            t.setting("sync.free.useOwnRelay").to_owned()
        };
        let disabled = self.live_account.backends.pending.is_some() || relay.reason.is_some();
        let btn = secondary_btn(
            t,
            "sync-free-select-relay",
            &label,
            None,
            cx,
            move |app, _, cx| {
                if !disabled {
                    app.request_backend_change(Edit::Change(index), cx);
                }
            },
        )
        .when(disabled, |el| el.opacity(0.5).cursor_default());
        Some(
            row()
                .flex_wrap()
                .gap(px(8.))
                .child(crate::ui::test_target(div(), "guest-relay").child(btn))
                .when(relay.reason.is_some(), |el| {
                    el.child(self.manage_sync_relays(cx))
                }),
        )
    }
    pub(super) fn guest_relay_issue(&self) -> Option<&'static str> {
        let menu = self.live_account.backends.menu.as_ref()?;
        let mut relays = menu.items.iter().filter(|e| e.kind == Kind::Relay);
        let first = relays.next()?;
        if relays.any(|entry| entry.reason.is_none()) {
            return None;
        }
        first.reason.map(|issue| issue.message(self.theme))
    }

    fn sync_backend_control(&self, plugins_only: bool, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let picker = &self.live_account.backends;
        let mut control = row().min_w_0().gap(px(6.)).flex_wrap();
        if picker.failed {
            return control
                .child(
                    div()
                        .text_color(t.c("danger"))
                        .text_size(px(t.ui - 1.))
                        .child(t.tr(
                            "Could not load or save the storage location.",
                            "无法读取或保存存储位置。",
                        )),
                )
                .child(secondary_btn(
                    t,
                    "sync-storage-reload",
                    t.tr("Retry", "重试"),
                    Some("RefreshIcon"),
                    cx,
                    |app, _, cx| app.request_backend_change(Edit::List, cx),
                ));
        }
        if let Some(menu) = &picker.menu {
            let rows = menu
                .items
                .iter()
                .enumerate()
                .filter(|(_, e)| !plugins_only || e.kind == Kind::Plugin)
                .map(|(i, e)| (i, e.label(t), e.hint(t)))
                .collect::<Vec<_>>();
            if !rows.is_empty() {
                let label = menu
                    .chosen()
                    .filter(|e| !plugins_only || e.kind == Kind::Plugin)
                    .map(|e| e.label(t))
                    .unwrap_or_else(|| {
                        if plugins_only {
                            t.setting("sync.free.selectPluginBackend")
                        } else {
                            t.tr("Choose storage", "选择存储位置")
                        }
                    });
                if picker.pending.is_some() || self.live_account.sync.is_busy() {
                    control = control.child(status_pill(t, PillTone::Neutral, label));
                } else {
                    control = control.child(select_trigger(
                        t,
                        MENU,
                        self.settings.open_menu,
                        None,
                        label,
                        cx,
                    ));
                    if self.settings.open_menu == Some(MENU) {
                        let revision = menu.revision;
                        control = control.child(inline_select_menu_enabled(
                            t,
                            "sync-storage-option",
                            menu.selected.unwrap_or(usize::MAX),
                            &rows,
                            |index| menu.items[index].reason.is_none(),
                            cx,
                            move |app, i, _, cx| {
                                if app
                                    .live_account
                                    .backends
                                    .menu
                                    .as_ref()
                                    .is_some_and(|m| m.revision == revision)
                                {
                                    app.request_backend_change(Edit::Change(i), cx);
                                }
                            },
                        ));
                    }
                }
            }
        } else if !plugins_only {
            control = control.child(status_pill(
                t,
                PillTone::Neutral,
                t.setting("sync.backend.officialOption"),
            ));
        }
        if plugins_only {
            control.child(self.browse_sync_plugins(cx))
        } else {
            control.child(self.manage_sync_relays(cx))
        }
    }
    pub(super) fn free_storage_group(&self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let rows = self.settings.row_state();
        let picker = &self.live_account.backends;
        // A removed plugin or relay cannot be shown as the default service.
        // Keep all alternatives available, including the way back to Cloud.
        if picker.menu.as_ref().is_some_and(|m| m.selected.is_none()) {
            return self.sync_storage_group(cx);
        }
        let relay = picker
            .menu
            .as_ref()
            .map(|m| m.relay_push)
            .or(picker.preview_relay)
            .unwrap_or(true);
        let disabled =
            picker.pending.is_some() || picker.failed || !self.demo && picker.menu.is_none();
        let count = picker.menu.as_ref().map_or(0, |m| {
            m.items.iter().filter(|e| e.kind == Kind::Plugin).count()
        });
        let desc = if count == 0 {
            t.setting("sync.free.pluginBackendDesc").to_owned()
        } else {
            t.setting(if count == 1 {
                "sync.free.pluginBackendInstalledDesc_one"
            } else {
                "sync.free.pluginBackendInstalledDesc_other"
            })
            .replace("{{count}}", &count.to_string())
        };
        card(t, false)
            .child(setting_row(
                t,
                "relay-push",
                rows,
                true,
                t.setting("sync.free.relaySyncName"),
                Some(t.setting("sync.free.relaySyncDesc")),
                switch_btn(t, "free-relay-push", relay, disabled, cx, |app, _, cx| {
                    app.request_backend_change(Edit::Relay, cx)
                }),
            ))
            .child(setting_row(
                t,
                "backend",
                rows,
                false,
                t.setting("sync.free.pluginBackendName"),
                Some(&desc),
                self.sync_backend_control(true, cx),
            ))
    }
    pub(super) fn sync_storage_group(&self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let menu = self.live_account.backends.menu.as_ref();
        let selected = menu.and_then(Menu::chosen);
        let own = selected.filter(|e| e.kind == Kind::Relay);
        let desc = match selected {
            Some(entry) if entry.reason.is_some() => entry.reason.unwrap().message(t).to_owned(),
            Some(Entry {
                kind: Kind::Relay,
                name,
                ..
            }) => t
                .setting("sync.backend.ownRelayStorageDescStateful")
                .replace("{{relay}}", name),
            Some(Entry {
                kind: Kind::Plugin, ..
            }) => t.setting("sync.backend.pluginStorageDesc").to_owned(),
            None if menu.is_some() => t
                .tr(
                    "The selected storage is no longer available. Choose another location.",
                    "所选存储位置已不可用，请重新选择。",
                )
                .to_owned(),
            _ => t.setting("sync.backend.storageDesc").to_owned(),
        };
        let controls = row()
            .flex_wrap()
            .gap(px(6.))
            .when_some(own, |el, entry| {
                el.child(if entry.reason.is_some() {
                    status_pill(
                        t,
                        PillTone::Warning,
                        t.setting("sync.backend.syncUnsupportedBadge"),
                    )
                } else {
                    status_pill(
                        t,
                        PillTone::Success,
                        t.setting("sync.backend.syncSupportedBadge"),
                    )
                })
            })
            .child(self.sync_backend_control(false, cx));
        col()
            .child(group_head(
                t,
                t.setting("sync.backend.group"),
                None,
                None,
                Some(t.setting("sync.backend.description")),
            ))
            .child(card(t, false).child(setting_row(
                t,
                "backend",
                self.settings.row_state(),
                true,
                t.setting("sync.backend.storageName"),
                Some(&desc),
                controls,
            )))
            .when(own.is_some(), |el| {
                el.child(
                    div()
                        .mt(px(10.))
                        .text_size(px(t.ui - 1.))
                        .line_height(px(18.))
                        .text_color(t.c("shell-muted"))
                        .child(t.setting("sync.backend.ownRelayStatefulNote")),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(selected: usize) -> Value {
        json!({"action":"syncBackends","selected":selected,"revision":2,"relayPush":true,"items":[
            {"kind":"official","name":""},
            {"kind":"relay","name":"Studio","reason":"missing_access_key"},
            {"kind":"plugin","name":"Example"}
        ]})
    }
    #[test]
    fn storage_choices_are_bound_to_the_reviewed_menu_and_disabled_entries_cannot_be_selected() {
        let menu = Menu::parse(&fixture(0)).unwrap();
        assert!(menu.request(Edit::Change(0)).is_none());
        assert!(menu.request(Edit::Change(1)).is_none());
        assert!(menu.request(Edit::Change(3)).is_none());
        assert_eq!(
            menu.request(Edit::Change(2)),
            Some(json!({"action":"syncBackends","index":2,"revision":2}))
        );
        assert_eq!(
            menu.request(Edit::Relay),
            Some(json!({"action":"syncBackends","relayPush":false,"revision":2}))
        );
        assert!(Menu::parse(&fixture(3)).is_none());
        let mut extra = fixture(0);
        extra["items"][1]["key"] = json!("forbidden");
        assert!(Menu::parse(&extra).is_none());
        let mut picker = Picker {
            pending: Some((4, 13, Edit::Change(2))),
            menu: Some(menu),
            ..Default::default()
        };
        assert!(picker.receive(4, 12, &Ok(fixture(2))).is_none());
        assert!(!picker.external());
        assert!(picker.changing());
        assert_eq!(picker.receive(4, 13, &Ok(fixture(2))), Some(false));
        assert!(picker.failed);
        assert!(!picker.external());
        let mut updated = fixture(2);
        updated["revision"] = json!(3);
        picker.pending = Some((4, 14, Edit::Change(2)));
        assert_eq!(picker.receive(4, 14, &Ok(updated)), Some(true));
        assert!(picker.external());
    }
}
