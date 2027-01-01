//! The live account belongs to the desktop profile. No browser URLs or tokens
//! cross the pipe. A session row only routes the reply to the original request.
mod avatar;
mod collections;
mod comparison;
mod menu;
mod search;
mod sync;
mod sync_view;
mod takeover;
mod view;

#[cfg(test)]
use crate::host::live::Availability;
use crate::{Workbench, settings::SubPage};
use gpui::{Context, Window};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

pub(super) const ACCOUNT_MASK: &str = "••••••••";
// Match the upstream window-focus cooldown across the two automatic refresh entry points.
const REFRESH_INTERVAL: Duration = Duration::from_secs(10 * 60);

#[derive(Default)]
pub(crate) struct State {
    snapshot: Option<Snapshot>,
    avatar: avatar::Avatar,
    pending: Option<Pending>,
    failed: bool,
    revealed_name: bool,
    revealed_email: bool,
    refresh_epoch: Option<usize>,
    last_refresh: Option<Instant>,
    cloud_prompt: bool,
    turn_off_after: Option<u32>,
    sync: sync::SyncState,
    takeovers: std::collections::HashMap<u32, takeover::Takeover>,
    backends: sync_view::backends::Picker,
}

struct Pending {
    id: usize,
    project: String,
    token: u32,
    action: Action,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Action {
    Profile,
    Status,
    Refresh,
    SignIn,
    Cancel,
    SignOut,
    Manage,
    Devices,
    Points,
}

#[derive(Deserialize)]
struct Snapshot {
    revision: u64,
    cloud: bool,
    #[serde(default, rename = "hideAccount")]
    hide_account: bool,
    account: Account,
    problem: Option<Problem>,
    #[cfg(test)]
    agents: Option<Vec<Agent>>,
}

#[derive(Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
enum Account {
    SignedOut {
        reason: Option<String>,
        failure: Option<String>,
        #[serde(default, rename = "manageDevices")]
        manage_devices: bool,
    },
    SigningIn,
    Saving,
    SignedIn(Profile),
    Unavailable,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Profile {
    name: Option<String>,
    avatar: Option<String>,
    email: String,
    subscription: String,
    plan: Option<String>,
    devices: Option<u64>,
    max_devices: Option<u64>,
    storage_bytes: Option<u64>,
    max_storage_bytes: Option<u64>,
    points: Option<u64>,
    plain_text: bool,
    refresh_problem: Option<String>,
}

impl Profile {
    fn label(&self) -> &str {
        self.name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.email)
    }
}

#[cfg(test)]
#[derive(Deserialize)]
struct Agent {
    state: Availability,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Problem {
    Refresh,
    Storage,
    Revoke,
}

impl State {
    pub(crate) fn greeting_name(&self) -> Option<&str> {
        let snapshot = self.snapshot.as_ref()?;
        let Account::SignedIn(profile) = &snapshot.account else {
            return None;
        };
        if !snapshot.cloud || snapshot.hide_account {
            return None;
        }
        profile
            .name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty() && !name.chars().any(char::is_control))
    }

    fn account(&self) -> Option<&Account> {
        self.snapshot.as_ref().map(|s| &s.account)
    }

    fn pending(&self) -> Option<Action> {
        self.pending.as_ref().map(|p| p.action)
    }

    fn matches_pending(&self, id: usize, token: u32) -> bool {
        token != 0
            && self
                .pending
                .as_ref()
                .is_some_and(|p| p.token == token && p.id == id)
    }

    // Turn cloud off only after the confirmed sign-out has cleared the
    // durable account. A failed write or obsolete reply must leave it on.
    fn finish_turn_off(&mut self, token: u32) -> bool {
        if token == 0 || self.turn_off_after != Some(token) {
            return false;
        }
        self.turn_off_after = None;
        !self.failed && matches!(self.account(), Some(Account::SignedOut { .. }))
    }

    fn needs_load(&self) -> bool {
        self.pending.is_none() && self.snapshot.is_none() && !self.failed
    }

    fn refresh_due(&self, now: Instant) -> bool {
        self.failed
            || self
                .last_refresh
                .is_none_or(|last| now.duration_since(last) >= REFRESH_INTERVAL)
    }

    fn receive(
        &mut self,
        id: usize,
        token: u32,
        project: Option<&str>,
        result: Result<Value, String>,
    ) -> bool {
        let action = if token == 0 {
            if id != 0 || (self.snapshot.is_none() && self.pending.is_none()) {
                return false;
            }
            None
        } else {
            let Some(pending) = self.pending.take_if(|p| p.token == token && p.id == id) else {
                return false;
            };
            if !matches!(
                pending.action,
                Action::Profile | Action::Status | Action::Refresh
            ) && project != Some(pending.project.as_str())
            {
                // Only a fresh read may follow a context change. Never replay a write.
                self.snapshot = None;
                self.last_refresh = None;
                self.failed = false;
                self.revealed_name = false;
                self.revealed_email = false;
                return true;
            }
            Some(pending.action)
        };
        let Some(snapshot) = result
            .ok()
            .and_then(|data| serde_json::from_value::<Snapshot>(data).ok())
        else {
            self.failed = true;
            return true;
        };
        if snapshot.revision == 0 {
            self.failed = true;
            return true;
        }
        if self
            .snapshot
            .as_ref()
            .is_some_and(|s| snapshot.revision <= s.revision)
        {
            return token != 0;
        }
        let previous_hidden = self.snapshot.as_ref().is_some_and(|s| s.hide_account);
        let previous_email = match self.account() {
            Some(Account::SignedIn(profile)) => Some(profile.email.as_str()),
            _ => None,
        };
        let next_email = match &snapshot.account {
            Account::SignedIn(profile) => Some(profile.email.as_str()),
            _ => None,
        };
        let account_changed = previous_email != next_email;
        if previous_hidden != snapshot.hide_account || account_changed {
            self.revealed_name = false;
            self.revealed_email = false;
        }
        if account_changed
            || !snapshot.cloud
            || snapshot.problem.is_some()
            || !matches!(&snapshot.account, Account::SignedIn(p) if p.refresh_problem.is_none())
        {
            self.last_refresh = None;
        } else if action == Some(Action::Refresh) {
            self.last_refresh = Some(Instant::now());
        }
        self.snapshot = Some(snapshot);
        self.failed = false;
        true
    }
}

impl Workbench {
    pub(crate) fn account_hidden(&self) -> bool {
        self.live_account
            .snapshot
            .as_ref()
            .is_some_and(|s| s.hide_account)
    }

    pub(crate) fn live_account_label(&self) -> Option<String> {
        match self.live_account.account()? {
            Account::SignedIn(profile) => Some(if self.account_hidden() {
                ACCOUNT_MASK.to_owned()
            } else {
                profile.label().to_owned()
            }),
            _ => None,
        }
    }

    pub(crate) fn live_account_loaded(&self) -> bool {
        self.live_account.snapshot.is_some() || self.live_account.failed
    }

    pub(crate) fn live_account_signed_in(&self) -> bool {
        matches!(self.live_account.account(), Some(Account::SignedIn(_)))
    }

    pub(crate) fn load_live_account(&mut self, cx: &mut Context<Self>) {
        if self.live_account.needs_load() && self.services_ready() {
            self.request_account(Action::Profile, cx);
        }
    }

    fn refresh_account_if_due(&mut self, cx: &mut Context<Self>) {
        if self.live_account.refresh_due(Instant::now()) {
            self.request_account(Action::Refresh, cx);
        }
    }

    pub(super) fn refresh_live_account_from_sync(&mut self, cx: &mut Context<Self>) {
        if self.services_ready() {
            self.request_account(Action::Status, cx);
        }
    }

    pub(crate) fn sign_in_for_publishing(&mut self, cx: &mut Context<Self>) {
        if self.is_remote_workspace() || !self.services_ready() || !self.live_settings.loaded() {
            self.notice(
                self.theme.tr(
                    "Connect to this computer to sign in.",
                    "请先连接本机再登录。",
                ),
                cx,
            );
            return;
        }
        if !self.settings.use_kettu_cloud {
            self.notice(
                self.theme.tr(
                    "Enable Kettu cloud in Account first.",
                    "请先在「账号」中开启 Kettu 云服务。",
                ),
                cx,
            );
            return;
        }
        if !self.live_account_signed_in() {
            self.request_account(Action::SignIn, cx);
        }
    }

    fn request_account(&mut self, action: Action, cx: &mut Context<Self>) {
        if let Some(pending) = self.live_account.pending()
            && !(action == Action::Cancel && pending == Action::SignIn)
        {
            return;
        }
        if action == Action::SignOut {
            self.invalidate_live_sync(None, cx);
        }
        let id = self.active;
        if let Some(token) = self.send_service("account", id, json!({"action":action}), cx) {
            self.live_account.pending = Some(Pending {
                id,
                project: self.sessions[id].project.clone(),
                token,
                action,
            });
            self.live_account.failed = false;
        } else {
            self.live_account.failed = true;
        }
        cx.notify();
    }

    pub(crate) fn receive_account(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if token != 0 {
            if self.receive_bot_takeover(id, token, &result, window, cx) {
                return;
            }
            if self.receive_comparison(id, token, &result, cx) {
                return;
            }
            if self.receive_sync_backends(id, token, &result, window, cx) {
                return;
            }
            if self.live_account.sync.matches_pending(id, token) {
                self.receive_live_sync(id, token, result, window, cx);
                return;
            }
            if !self.live_account.matches_pending(id, token) {
                return;
            }
        } else if sync::is_sync_push(&result) {
            self.receive_live_sync(id, token, result, window, cx);
            return;
        }
        let project = self
            .sessions
            .get(id)
            .filter(|_| id == self.active)
            .map(|s| s.project.as_str());
        let waiting = matches!(
            self.live_account.account(),
            Some(Account::SigningIn | Account::Saving)
        );
        let account_action = token != 0
            && matches!(
                self.live_account.pending(),
                Some(Action::SignIn | Action::Cancel | Action::Manage | Action::SignOut)
            );
        if self.live_account.receive(id, token, project, result) {
            if account_action
                && self.overlay != Some(crate::actions::Overlay::Settings)
                && let Some(message) = self.account_request_issue()
            {
                self.notice(message, cx);
            }
            self.update_account_avatar(cx);
            if self.live_account.finish_turn_off(token) {
                self.set_live_cloud(false, cx);
            }
            self.reconcile_live_sync_context(Some(window), cx);
            if waiting && self.live_account_signed_in() {
                window.activate_window();
            }
            self.load_live_account(cx);
            if self.settings.subpage == Some(SubPage::CloudSync) {
                self.load_live_sync(cx);
            }
            cx.notify();
        }
    }
}

fn usage_size(bytes: u64) -> String {
    let mut value = bytes as f64;
    let mut unit = "B";
    for next in ["KB", "MB", "GB", "TB"] {
        if value < 1024. {
            break;
        }
        value /= 1024.;
        unit = next;
    }
    format!("{} {unit}", (value * 10.).round() / 10.)
}

impl Workbench {
    pub(crate) fn live_account_status_label(&self) -> &'static str {
        let t = self.theme;
        if self.live.as_ref().is_some_and(|live| live.error.is_some())
            || self.host.as_ref().is_some_and(|host| host.disconnected())
        {
            return t.tr("Host disconnected", "主机已断开");
        }
        if self.live_account.failed {
            return t.tr("Account request failed", "账号请求失败");
        }
        match self.live_account.account() {
            None => t.tr("Loading account…", "正在载入账号…"),
            Some(Account::Unavailable) => t.tr("Couldn’t read this account", "无法读取账号"),
            Some(Account::SigningIn) => t.tr("Waiting for browser", "等待浏览器"),
            Some(Account::Saving) => t.tr("Saving sign-in…", "正在保存登录信息…"),
            Some(Account::SignedIn(_)) => t.tr("Signed in", "已登录"),
            Some(Account::SignedOut {
                failure: Some(_), ..
            }) => t.tr("Sign-in failed", "未能登录"),
            Some(Account::SignedOut { .. }) => t.tr("Not signed in", "未登录"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending(action: Action) -> Pending {
        Pending {
            id: 3,
            project: "project".into(),
            token: 7,
            action,
        }
    }

    fn frame(revision: u64, state: &str) -> Result<Value, String> {
        Ok(json!({
            "revision": revision, "cloud": true, "account": {"state": state}, "agents": []
        }))
    }

    #[test]
    fn status_is_lazy_and_failures_wait_for_an_explicit_retry() {
        let mut state = State::default();
        assert!(state.needs_load());
        assert!(!state.receive(0, 0, None, frame(1, "signed-out")));
        state.pending = Some(pending(Action::Status));
        assert!(!state.needs_load());
        assert!(!state.receive(1, 7, Some("project"), frame(1, "signed-out")));
        assert!(!state.receive(3, 8, Some("project"), frame(1, "signed-out")));
        assert!(state.receive(3, 7, Some("project"), Err("request_failed".into())));
        assert!(state.failed && !state.needs_load());
        state.pending = Some(pending(Action::Status));
        assert!(state.receive(3, 7, Some("project"), frame(2, "signed-out")));
        assert!(matches!(state.account(), Some(Account::SignedOut { .. })));
        assert!(!state.failed && !state.needs_load());
    }

    #[test]
    fn desktop_account_reads_survive_a_session_change() {
        for action in [Action::Profile, Action::Status, Action::Refresh] {
            for project in [Some("other"), None] {
                let mut state = State {
                    pending: Some(pending(action)),
                    ..Default::default()
                };
                assert!(state.receive(3, 7, project, frame(1, "signed-out")));
                assert!(matches!(state.account(), Some(Account::SignedOut { .. })));
                assert!(!state.needs_load());
            }
        }
    }

    #[test]
    fn only_a_successful_refresh_for_the_same_account_is_reused() {
        let mut state = State::default();
        let profile = |revision, email: &str| {
            json!({
                "revision": revision, "cloud": true,
                "account": {
                    "state": "signed-in", "email": email,
                    "subscription": "active", "plainText": false
                }
            })
        };
        let first = "first@example.test";
        state.pending = Some(pending(Action::Profile));
        assert!(state.receive(3, 7, None, Ok(profile(1, first))));
        assert!(state.refresh_due(Instant::now()));

        state.pending = Some(pending(Action::Refresh));
        assert!(state.receive(3, 7, None, Ok(profile(2, first))));
        let checked = state.last_refresh.unwrap();
        assert!(!state.refresh_due(checked + REFRESH_INTERVAL - Duration::from_secs(1)));
        assert!(state.refresh_due(checked + REFRESH_INTERVAL));
        assert!(state.receive(0, 0, None, Ok(profile(3, first))));
        assert!(!state.refresh_due(Instant::now()));

        state.pending = Some(pending(Action::Refresh));
        let mut failed = profile(4, first);
        failed["problem"] = json!("refresh");
        assert!(state.receive(3, 7, None, Ok(failed)));
        assert!(state.refresh_due(Instant::now()));
        assert!(matches!(
            state.snapshot.as_ref().unwrap().problem,
            Some(Problem::Refresh)
        ));

        state.pending = Some(pending(Action::Refresh));
        assert!(state.receive(3, 7, None, Ok(profile(5, first))));
        assert!(!state.refresh_due(Instant::now()));
        assert!(state.receive(0, 0, None, Ok(profile(6, "second@example.test"))));
        assert!(state.refresh_due(Instant::now()));
    }

    #[test]
    fn a_changed_project_or_session_only_requests_a_fresh_read() {
        for project in [Some("other"), None] {
            let mut state = State {
                pending: Some(pending(Action::SignIn)),
                ..Default::default()
            };
            assert!(state.receive(3, 7, project, frame(1, "signing-in")));
            assert!(state.needs_load());
            assert!(state.account().is_none());
        }
    }

    #[test]
    fn a_late_login_reply_cannot_replace_a_newer_cancellation() {
        let mut state = State {
            pending: Some(pending(Action::SignIn)),
            ..Default::default()
        };
        assert!(!state.receive(1, 0, None, frame(1, "signing-in")));
        assert!(state.receive(0, 0, None, frame(1, "signing-in")));
        assert!(state.pending() == Some(Action::SignIn));
        state.pending = Some(Pending {
            token: 8,
            ..pending(Action::Cancel)
        });
        assert!(state.receive(0, 0, None, frame(3, "signed-out")));
        assert!(!state.receive(3, 7, Some("project"), frame(2, "signing-in")));
        assert!(!state.receive(0, 0, None, frame(2, "signing-in")));
        assert!(state.receive(3, 8, Some("project"), frame(4, "signed-out")));
        assert!(matches!(state.account(), Some(Account::SignedOut { .. })));
        assert!(state.pending.is_none());
    }

    #[test]
    fn browser_completion_supersedes_the_reply_that_opened_the_browser() {
        let mut state = State {
            pending: Some(pending(Action::SignIn)),
            ..Default::default()
        };
        assert!(state.receive(0, 0, None, frame(2, "saving")));
        assert!(state.receive(3, 7, Some("project"), frame(1, "signing-in")));
        assert!(matches!(state.account(), Some(Account::Saving)));
        assert!(state.pending.is_none());
        let done = json!({
            "revision": 3, "cloud": true, "agents": [
                {"id": "codex", "name": "Codex", "state": "auth_required"}
            ],
            "account": {
                "state": "signed-in", "name": " Dev ", "email": "dev@example.test",
                "subscription": "active", "plainText": false
            }
        });
        assert!(state.receive(0, 0, None, Ok(done)));
        let Some(Account::SignedIn(profile)) = state.account() else {
            panic!("missing profile")
        };
        assert_eq!(profile.label(), "Dev");
        assert_eq!(state.greeting_name(), Some("Dev"));
        state.snapshot.as_mut().unwrap().hide_account = true;
        assert_eq!(state.greeting_name(), None);
        let agents = state.snapshot.unwrap().agents.unwrap();
        assert_eq!(agents[0].state, Availability::AuthRequired);
    }

    #[test]
    fn a_cached_profile_can_have_zero_usage_and_an_unavailable_cli_list() {
        let mut state = State {
            pending: Some(pending(Action::Status)),
            ..Default::default()
        };
        let data = json!({
            "revision": 1, "cloud": false, "agents": null,
            "account": {
                "state": "signed-in", "name": "  ", "email": "dev@example.test",
                "subscription": "none", "points": 0, "storageBytes": 0, "plainText": false
            }
        });
        assert!(state.receive(3, 7, Some("project"), Ok(data)));
        assert_eq!(state.greeting_name(), None);
        state.snapshot.as_mut().unwrap().cloud = true;
        assert_eq!(state.greeting_name(), None);
        let snapshot = state.snapshot.unwrap();
        let Account::SignedIn(profile) = snapshot.account else {
            panic!("missing profile")
        };
        assert_eq!(profile.label(), "dev@example.test");
        assert_eq!(profile.points, Some(0));
        assert_eq!(profile.storage_bytes, Some(0));
        assert!(profile.plan.is_none() && snapshot.agents.is_none());
        assert_eq!(usage_size(0), "0 B");
        assert_eq!(usage_size(1536), "1.5 KB");
    }

    #[test]
    fn account_requests_have_no_dynamic_parameters() {
        for (action, name) in [
            (Action::Profile, "profile"),
            (Action::Status, "status"),
            (Action::Refresh, "refresh"),
            (Action::SignIn, "sign-in"),
            (Action::Cancel, "cancel"),
            (Action::SignOut, "sign-out"),
            (Action::Manage, "manage"),
            (Action::Devices, "devices"),
            (Action::Points, "points"),
        ] {
            assert_eq!(json!({"action": action}), json!({"action": name}));
        }
    }

    #[test]
    fn cloud_disable_waits_for_the_right_sign_out_and_never_confirms_a_failure() {
        let mut state = State {
            pending: Some(pending(Action::SignOut)),
            turn_off_after: Some(7),
            ..Default::default()
        };
        assert!(state.receive(0, 0, None, frame(1, "signed-out")));
        assert!(!state.finish_turn_off(0));
        assert!(!state.finish_turn_off(8));
        assert!(state.receive(3, 7, Some("project"), frame(2, "signed-out")));
        assert!(state.finish_turn_off(7));
        assert!(!state.finish_turn_off(7));

        state.pending = Some(pending(Action::SignOut));
        state.turn_off_after = Some(7);
        assert!(state.receive(3, 7, Some("project"), Err("request_failed".into())));
        assert!(!state.finish_turn_off(7));
        assert_eq!(state.turn_off_after, None);
    }

    #[test]
    fn account_and_sync_tokens_are_isolated_from_each_other() {
        let state = State {
            pending: Some(pending(Action::Status)),
            ..Default::default()
        };
        assert!(state.matches_pending(3, 7));
        assert!(!state.matches_pending(3, 8));
        assert!(!state.sync.matches_pending(3, 7));
        assert!(sync::is_sync_push(&Ok(json!({
            "action": "sync",
            "revision": 1,
            "state": "no-key",
            "hasKey": false
        }))));
        assert!(!sync::is_sync_push(&frame(1, "signed-in")));
    }

    #[test]
    fn hide_account_resets_temporary_reveals_when_toggled_or_switched() {
        let mut state = State {
            pending: Some(pending(Action::Status)),
            ..Default::default()
        };
        let hidden = json!({
            "revision": 1, "cloud": true, "hideAccount": true, "agents": [],
            "account": {
                "state": "signed-in", "name": "Alice", "email": "alice@example.test",
                "subscription": "active", "plainText": false
            }
        });
        assert!(state.receive(3, 7, Some("project"), Ok(hidden)));
        assert!(state.snapshot.as_ref().is_some_and(|s| s.hide_account));
        state.revealed_name = true;
        state.revealed_email = true;

        // Same hideAccount & same email preserves temporary click-to-reveal.
        let same = json!({
            "revision": 2, "cloud": true, "hideAccount": true, "agents": [],
            "account": {
                "state": "signed-in", "name": "Alice", "email": "alice@example.test",
                "subscription": "active", "plainText": false
            }
        });
        assert!(state.receive(0, 0, None, Ok(same)));
        assert!(state.revealed_name && state.revealed_email);

        // Toggling hideAccount or switching account clears temporary reveals.
        let unhidden = json!({
            "revision": 3, "cloud": true, "hideAccount": false, "agents": [],
            "account": {
                "state": "signed-in", "name": "Alice", "email": "alice@example.test",
                "subscription": "active", "plainText": false
            }
        });
        assert!(state.receive(0, 0, None, Ok(unhidden)));
        assert!(!state.revealed_name && !state.revealed_email);
        assert!(state.snapshot.as_ref().is_some_and(|s| !s.hide_account));

        state.revealed_name = true;
        let switched = json!({
            "revision": 4, "cloud": true, "hideAccount": false, "agents": [],
            "account": {
                "state": "signed-in", "name": "Bob", "email": "bob@example.test",
                "subscription": "active", "plainText": false
            }
        });
        assert!(state.receive(0, 0, None, Ok(switched)));
        assert!(!state.revealed_name);
    }
}
