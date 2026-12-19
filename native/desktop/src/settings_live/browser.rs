//! Local browser connection settings. A menu snapshot is valid only for
//! the set of profiles that the host presented at the given revision.
use crate::Workbench;
use gpui::{ClipboardItem, Context};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;
pub(crate) mod releases;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Status,
    Register,
    Test,
    Disconnect,
    Ping(usize),
    Prefer(usize),
    Update(releases::Command),
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Issue {
    Occupied,
    Registration,
    Profile,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Problem {
    NoPort,
    ConnectionFailed,
    NotAllowed,
    Timeout,
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(crate) struct Connection {
    pub(crate) connected: bool,
    pub(crate) port: Option<u16>,
    pub(crate) version: Option<String>,
    pub(crate) browser: Option<String>,
    pub(crate) problem: Option<Problem>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Installed {
    pub(crate) name: String,
    pub(crate) ready: bool,
    pub(crate) represented: bool,
    pub(crate) registered: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Profile {
    pub(crate) browser: String,
    pub(crate) name: String,
    pub(crate) extension: String,
    pub(crate) preferred: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Ping {
    pub(crate) index: usize,
    pub(crate) latency: Option<u64>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(crate) struct Snapshot {
    action: String,
    revision: u64,
    pub(crate) issue: Option<Issue>,
    pub(crate) registered: bool,
    pub(crate) direct: Connection,
    pub(crate) profiles: Vec<Profile>,
    pub(crate) installed: Vec<Installed>,
    pub(crate) ping: Option<Ping>,
    pub(crate) updates: Option<releases::Updates>,
}

fn label(text: &str) -> bool {
    !text.trim().is_empty() && text.chars().count() <= 100 && !text.contains(char::is_control)
}

impl Snapshot {
    fn parse(data: &Value, previous: u64, action: Action) -> Option<Self> {
        let s = Self::deserialize(data).ok()?;
        let direct = &s.direct;
        if s.action != "browserConnection"
            || s.updates
                .as_ref()
                .is_some_and(|u| !u.valid(s.profiles.len()))
            || s.revision <= previous
            || s.registered && s.issue.is_some()
            || !s.registered && !s.profiles.is_empty()
            || direct.port == Some(0)
            || direct.port.is_some() != direct.browser.is_some()
            || direct.browser.as_deref().is_some_and(|n| !label(n))
            || direct.connected != direct.version.is_some()
            || direct.connected && (direct.problem.is_some() || direct.port.is_none())
            || direct
                .version
                .as_deref()
                .is_some_and(|v| !label(v) || !v.bytes().all(|c| c == b'.' || c.is_ascii_digit()))
            || s.profiles.iter().filter(|p| p.preferred).count()
                != usize::from(!s.profiles.is_empty())
            || !s
                .profiles
                .iter()
                .all(|p| label(&p.browser) && label(&p.name) && label(&p.extension))
            || !s.installed.iter().all(|i| label(&i.name))
            || s.ping
                .as_ref()
                .is_some_and(|p| p.index >= s.profiles.len() || action != Action::Ping(p.index))
            || matches!(action, Action::Ping(_)) != s.ping.is_some()
            || matches!(action,Action::Prefer(index) if !s.profiles.get(index).is_some_and(|p|p.preferred))
        {
            return None;
        }
        Some(s)
    }

    fn request(&self, action: Action) -> Option<Value> {
        let command = match action {
            Action::Update(command) => {
                return self.updates.as_ref()?.request(command, self.revision);
            }
            Action::Status => "status",
            Action::Test => "test",
            Action::Disconnect if self.direct.connected => "disconnect",
            Action::Register if !self.registered => {
                return Some(
                    json!({"action":"browserConnection","command":"register","confirmed":true}),
                );
            }
            Action::Ping(index) | Action::Prefer(index) => {
                let profile = self.profiles.get(index)?;
                let command = if matches!(action, Action::Ping(_)) {
                    "ping"
                } else if profile.preferred {
                    return None;
                } else {
                    "prefer"
                };
                return Some(
                    json!({"action":"browserConnection","command":command,"index":index,"revision":self.revision}),
                );
            }
            _ => return None,
        };
        Some(json!({"action":"browserConnection","command":command}))
    }
}

#[derive(Default)]
pub(crate) struct State {
    dialog: Option<releases::Dialog>,
    pub(crate) snapshot: Snapshot,
    pub(crate) failed: bool,
    pub(crate) copied: bool,
    copy_epoch: u64,
    epoch: Option<usize>,
    dirty: bool,
    pending: Option<(u32, Action)>,
}

impl State {
    pub(crate) fn pending(&self) -> Option<Action> {
        self.pending.map(|(_, a)| a)
    }
    fn receive(&mut self, token: u32, data: &Result<Value, String>) -> bool {
        if token == 0
            && data
                .as_ref()
                .is_ok_and(|v| v["event"] == "browserConnection")
        {
            self.dirty = true;
            return true;
        }
        let Some((_, action)) = self.pending.take_if(|(k, _)| *k == token && token != 0) else {
            return false;
        };
        let next = data
            .as_ref()
            .ok()
            .and_then(|v| Snapshot::parse(v, self.snapshot.revision, action));
        self.failed = next.is_none();
        if let Some(next) = next {
            self.snapshot = next;
        }
        true
    }
}

pub(crate) const DEBUG_URL: &str = "chrome://inspect/#remote-debugging";

impl Workbench {
    pub(crate) fn ensure_browser_connection(&mut self, cx: &mut Context<Self>) {
        let state = &self.live_settings.browser_connection;
        if state.dirty || state.epoch != Some(self.settings.scroll_epoch) {
            self.request_browser_connection(Action::Status, cx)
        }
    }

    pub(crate) fn request_browser_connection(&mut self, action: Action, cx: &mut Context<Self>) {
        let state = &self.live_settings.browser_connection;
        if self.live.is_none()
            || self.is_remote_workspace()
            || !self.services_ready()
            || state.pending.is_some()
            || state.failed && action != Action::Status
        {
            return;
        }
        let Some(request) = state.snapshot.request(action) else {
            return;
        };
        let token = self.send_service("settings", self.active, request, cx);
        let state = &mut self.live_settings.browser_connection;
        state.failed = token.is_none();
        state.pending = token.map(|t| (t, action));
        state.epoch = Some(self.settings.scroll_epoch);
        state.dirty = false;
        cx.notify()
    }

    pub(super) fn receive_browser_connection(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.live_settings.browser_connection.receive(token, result) {
            return false;
        }
        cx.notify();
        true
    }

    pub(crate) fn copy_browser_debug_url(&mut self, cx: &mut Context<Self>) {
        self.copy_browser_url(DEBUG_URL, cx);
    }

    fn copy_browser_url(&mut self, url: &'static str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(url.into()));
        let state = &mut self.live_settings.browser_connection;
        state.copied = true;
        state.copy_epoch = state.copy_epoch.wrapping_add(1);
        let epoch = state.copy_epoch;
        cx.notify();
        cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            if let Some(view) = view.upgrade() {
                view.update(cx, |app, cx| {
                    let state = &mut app.live_settings.browser_connection;
                    if state.copy_epoch == epoch {
                        state.copied = false;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn session() -> Value {
        json!({"action":"browserConnection","revision":13,"registered":true,"direct":{"connected":false},
            "profiles":[{"name":"Personal","browser":"Edge","extension":"1","preferred":true},
            {"name":"Work","browser":"Chrome","extension":"2","preferred":false}],"installed":[]})
    }
    #[test]
    fn scope_browser_profile_actions_to_the_reviewed_list() {
        let snapshot = Snapshot::parse(&session(), 0, Action::Status).unwrap();
        assert_eq!(
            snapshot.request(Action::Prefer(1)),
            Some(json!({"action":"browserConnection","command":"prefer","revision":13,"index":1}))
        );
        assert!(snapshot.request(Action::Prefer(0)).is_none());
        assert!(snapshot.request(Action::Register).is_none());
        assert!(snapshot.request(Action::Ping(2)).is_none());
        assert!(snapshot.request(Action::Disconnect).is_none());
        assert!(Snapshot::parse(&session(), 13, Action::Status).is_none());
        let mut invalid = session();
        invalid["direct"]["url"] = json!("private");
        assert!(Snapshot::parse(&invalid, 0, Action::Status).is_none());
        let mut invalid = session();
        invalid["direct"]["connected"] = json!(true);
        assert!(Snapshot::parse(&invalid, 0, Action::Status).is_none());
        assert!(Snapshot::parse(&session(), 0, Action::Ping(1)).is_none());
    }
    #[test]
    fn status_events_do_not_discard_a_pending_ping() {
        let mut state = State {
            pending: Some((7, Action::Ping(1))),
            ..Default::default()
        };
        assert!(state.receive(0, &Ok(json!({"event":"browserConnection"}))));
        assert_eq!(state.pending(), Some(Action::Ping(1)));
        assert!(!state.receive(6, &Ok(session())));
        let mut result = session();
        result["ping"] = json!({"index":1,"latency":20});
        assert!(state.receive(7, &Ok(result)));
        assert_eq!(state.snapshot.ping.unwrap().latency, Some(20));
        assert!(state.dirty);
        assert!(!state.failed);
    }
}
